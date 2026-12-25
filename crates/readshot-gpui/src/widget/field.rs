//! What the text fields share: the text being edited, its keys, the
//! mouse, the caret and the input method.

use std::cell::RefCell;
use std::ops::Range;
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

use gpui::{
    px, App, ClipboardItem, InputHandler, MouseButton, MouseDownEvent, MouseMoveEvent,
    MouseUpEvent, UTF16Selection, Window, WrappedLine,
};
use unicode_segmentation::{GraphemeCursor, UnicodeSegmentation};

use super::text::{paint_lines, row_starts, size_of, Alignment, Paragraph, Run};
use crate::convert;
use crate::element::{capture, PaintCx, Ui};
use crate::geometry::{Border, Color, Font, Padding, Point, Rectangle, Shadow, Size, Vector};
use crate::keyboard::{key::Named, Key, Modifiers};
use crate::mouse::Interaction;
use crate::widget::container::paint_box;
use crate::widget::Id;

const BLINK: Duration = Duration::from_millis(500);

/// A change to a field.
#[derive(Clone, Debug, PartialEq)]
pub enum Action {
    Edit(Edit),
    /// Moves the caret; the text between it and the anchor is selected.
    /// Both are byte offsets.
    Select {
        anchor: usize,
        caret: usize,
    },
}

impl Action {
    pub fn is_edit(&self) -> bool {
        matches!(self, Self::Edit(_))
    }
}

/// Each replaces the selection, if there is one.
#[derive(Clone, Debug, PartialEq)]
pub enum Edit {
    Insert(char),
    Paste(Arc<String>),
    Enter,
    Backspace,
    Delete,
}

/// Where a key takes the caret.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Motion {
    Left,
    Right,
    Up,
    Down,
    WordLeft,
    WordRight,
    /// The ends of the line on screen.
    Home,
    End,
    /// The ends of the text.
    Start,
    Finish,
}

/// Text with a caret and a selection.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Buffer {
    text: String,
    caret: usize,
    anchor: usize,
}

impl Buffer {
    pub fn new(text: impl Into<String>) -> Self {
        let text = text.into();
        Self {
            caret: text.len(),
            anchor: text.len(),
            text,
        }
    }

    pub fn text(&self) -> &str {
        &self.text
    }

    pub fn selection(&self) -> Range<usize> {
        self.caret.min(self.anchor)..self.caret.max(self.anchor)
    }

    /// Takes `text` as it is now, with the caret kept inside it.
    fn set_text(&mut self, text: &str) {
        if self.text != text {
            text.clone_into(&mut self.text);
            self.caret = self.boundary(self.caret);
            self.anchor = self.boundary(self.anchor);
        }
    }

    /// The nearest character boundary at or before `i`.
    fn boundary(&self, i: usize) -> usize {
        let mut i = i.min(self.text.len());
        while !self.text.is_char_boundary(i) {
            i -= 1;
        }
        i
    }

    pub fn perform(&mut self, action: &Action) {
        match action {
            Action::Select { anchor, caret } => {
                self.anchor = self.boundary(*anchor);
                self.caret = self.boundary(*caret);
            }
            Action::Edit(Edit::Insert(c)) => self.insert(c.encode_utf8(&mut [0; 4])),
            Action::Edit(Edit::Paste(s)) => self.insert(s),
            Action::Edit(Edit::Enter) => self.insert("\n"),
            Action::Edit(e @ (Edit::Backspace | Edit::Delete)) => {
                if self.caret == self.anchor {
                    self.anchor = if *e == Edit::Backspace {
                        self.before(self.caret)
                    } else {
                        self.after(self.caret)
                    };
                }
                self.insert("");
            }
        }
    }

    fn insert(&mut self, s: &str) {
        let at = self.selection();
        self.caret = at.start + s.len();
        self.anchor = self.caret;
        self.text.replace_range(at, s);
    }

    fn before(&self, i: usize) -> usize {
        GraphemeCursor::new(i, self.text.len(), true)
            .prev_boundary(&self.text, 0)
            .ok()
            .flatten()
            .unwrap_or(0)
    }

    fn after(&self, i: usize) -> usize {
        GraphemeCursor::new(i, self.text.len(), true)
            .next_boundary(&self.text, 0)
            .ok()
            .flatten()
            .unwrap_or(self.text.len())
    }

    /// Where the word before `i` starts. Punctuation counts as words, and
    /// a line break is only crossed from the start of a line.
    fn word_before(&self, i: usize) -> usize {
        let line = self.line_at(i);
        if i == line.start {
            return self.before(i);
        }
        self.text[line.start..i]
            .split_word_bound_indices()
            .rfind(|(_, w)| !w.trim().is_empty())
            .map_or(line.start, |(at, _)| line.start + at)
    }

    /// Where the word after `i` ends, by the same rules.
    fn word_after(&self, i: usize) -> usize {
        let line = self.line_at(i);
        if i == line.end {
            return self.after(i);
        }
        self.text[i..line.end]
            .split_word_bound_indices()
            .find(|(_, w)| !w.trim().is_empty())
            .map_or(line.end, |(at, w)| i + at + w.len())
    }

    /// The word at a click on the character at `i`. Past the end of a line
    /// it is the last one.
    fn word_clicked(&self, i: usize) -> Range<usize> {
        let line = self.line_at(i);
        self.word_at(if i == line.end && i > line.start {
            self.before(i)
        } else {
            i
        })
    }

    /// The word, or run of spaces, around `i`.
    fn word_at(&self, i: usize) -> Range<usize> {
        self.text
            .split_word_bound_indices()
            .map(|(at, w)| at..at + w.len())
            .find(|w| w.contains(&i))
            .unwrap_or_else(|| self.word_before(self.text.len())..self.text.len())
    }

    /// The line of text around `i`, without its line break.
    fn line_at(&self, i: usize) -> Range<usize> {
        let start = self.text[..i].rfind('\n').map_or(0, |n| n + 1);
        let end = self.text[i..].find('\n').map_or(self.text.len(), |n| i + n);
        start..end
    }

    /// Where `m` leads, for the motions that need no layout.
    fn target(&self, m: Motion, selecting: bool) -> Option<usize> {
        let selection = self.selection();
        let collapse = !selecting && !selection.is_empty();
        Some(match m {
            Motion::Left if collapse => selection.start,
            Motion::Right if collapse => selection.end,
            Motion::Left => self.before(self.caret),
            Motion::Right => self.after(self.caret),
            Motion::WordLeft => self.word_before(self.caret),
            Motion::WordRight => self.word_after(self.caret),
            Motion::Start => 0,
            Motion::Finish => self.text.len(),
            Motion::Up | Motion::Down | Motion::Home | Motion::End => return None,
        })
    }
}

/// What an input method is composing: text at the caret that isn't in the
/// buffer yet.
#[derive(Clone, Debug, Default)]
struct Preedit {
    text: String,
    selected: Range<usize>,
}

/// What a drag selects.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Drag {
    Characters,
    /// Whole words, or lines, and always this one.
    Words(Range<usize>),
    Lines(Range<usize>),
}

/// A place for the caret.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Spot {
    at: usize,
    /// Where a line is broken to fit, the end of a row and the start of
    /// the next are the same place in the text: this is the end.
    row_end: bool,
}

/// Kept in the window between frames.
pub(crate) struct FieldState {
    pub buffer: Buffer,
    preedit: Option<Preedit>,
    drag: Option<Drag>,
    /// See [`Spot`].
    row_end: bool,
    /// Where across the field ↑ and ↓ keep to, past shorter lines.
    column: Option<f32>,
    /// The caret last moved then; it is drawn solid at first.
    moved: Instant,
    /// Draws the window again when the caret blinks.
    blink: Option<gpui::Task<()>>,
    /// How far it is scrolled to show the caret: a one-line field
    /// sideways, the other kind down.
    scroll: f32,
}

impl FieldState {
    pub fn new() -> Self {
        Self {
            buffer: Buffer::default(),
            preedit: None,
            drag: None,
            row_end: false,
            column: None,
            moved: Instant::now(),
            blink: None,
            scroll: 0.0,
        }
    }

    pub fn show(&mut self, text: &str) {
        self.buffer.set_text(text);
    }

    /// The text on screen: the buffer with the composed text in it, and
    /// where that is.
    fn shown(&self) -> (String, Option<Range<usize>>) {
        let text = &self.buffer.text;
        match &self.preedit {
            None => (text.clone(), None),
            Some(p) => {
                let at = self.buffer.selection();
                (
                    format!("{}{}{}", &text[..at.start], p.text, &text[at.end..]),
                    Some(at.start..at.start + p.text.len()),
                )
            }
        }
    }

    /// The selection in the text on screen.
    fn shown_selection(&self) -> Range<usize> {
        match &self.preedit {
            None => self.buffer.selection(),
            Some(p) => {
                let at = self.buffer.selection().start;
                at + p.selected.start..at + p.selected.end
            }
        }
    }

    fn shown_caret(&self) -> Spot {
        Spot {
            at: match &self.preedit {
                None => self.buffer.caret,
                Some(_) => self.shown_selection().end,
            },
            row_end: self.row_end,
        }
    }
}

fn to_utf16(text: &str, i: usize) -> usize {
    text[..i].encode_utf16().count()
}

fn from_utf16(text: &str, i: usize) -> usize {
    let mut seen = 0;
    for (at, c) in text.char_indices() {
        if seen >= i {
            return at;
        }
        seen += c.len_utf16();
    }
    text.len()
}

fn range_from_utf16(text: &str, r: Range<usize>) -> Range<usize> {
    let start = from_utf16(text, r.start);
    start..from_utf16(text, r.end).max(start)
}

/// The shaped text and where it is on screen.
#[derive(Clone)]
struct Lines {
    lines: Rc<Vec<WrappedLine>>,
    line_height: f32,
    origin: Point,
}

impl Lines {
    /// Top left of the caret at a place.
    fn position(&self, Spot { at: i, row_end }: Spot) -> Point {
        let (mut start, mut y) = (0, 0.0);
        for (n, line) in self.lines.iter().enumerate() {
            if i <= start + line.len() || n + 1 == self.lines.len() {
                let i = (i - start).min(line.len());
                // GPUI gives the end of the row before.
                let row = row_starts(line).position(|(at, _)| at == i && !row_end);
                if let Some(row) = row {
                    let down = (row + 1) as f32 * self.line_height;
                    return self.origin + Vector::new(0.0, y + down);
                }
                let p = line
                    .position_for_index(i, px(self.line_height))
                    .map(convert::from_point)
                    .unwrap_or_default();
                return self.origin + Vector::new(p.x, y + p.y);
            }
            start += line.len() + 1;
            y += self.height(line);
        }
        self.origin
    }

    fn height(&self, line: &WrappedLine) -> f32 {
        (line.wrap_boundaries.len() + 1) as f32 * self.line_height
    }

    /// The place closest to a point, above and below the text too.
    fn spot(&self, to: Point) -> Spot {
        let at = self.index(to, false);
        let next_row = self.position(Spot { at, row_end: false }).y > to.y;
        Spot {
            at,
            row_end: next_row && to.y >= self.origin.y,
        }
    }

    /// The byte closest to a point, or the start of the character under
    /// it.
    fn index(&self, at: Point, under: bool) -> usize {
        let at = at - Vector::new(self.origin.x, self.origin.y);
        if at.y < 0.0 {
            return 0;
        }
        let (mut start, mut y) = (0, 0.0);
        for line in self.lines.iter() {
            let height = self.height(line);
            if at.y < y + height {
                let local = convert::point(Point::new(at.x.max(0.0), at.y - y));
                let line_height = px(self.line_height);
                let (Ok(i) | Err(i)) = if under {
                    line.index_for_position(local, line_height)
                } else {
                    line.closest_index_for_position(local, line_height)
                };
                return start + i;
            }
            start += line.len() + 1;
            y += height;
        }
        start.saturating_sub(1)
    }

    /// The boxes behind a selection, one for each line on screen.
    fn boxes(&self, range: Range<usize>) -> Vec<Rectangle> {
        if range.is_empty() {
            return Vec::new();
        }
        let spot = |at, row_end| self.position(Spot { at, row_end });
        let (from, to) = (spot(range.start, false), spot(range.end, true));
        let rows = ((to.y - from.y) / self.line_height).round() as usize;
        let right = |row: f32| {
            // The end of the row the point is on.
            let far = Point::new(f32::MAX / 4.0, row + self.line_height / 2.0);
            self.position(self.spot(far)).x
        };
        (0..=rows)
            .map(|n| {
                let y = from.y + n as f32 * self.line_height;
                let x = if n == 0 { from.x } else { self.origin.x };
                let end = if n == rows {
                    to.x
                } else {
                    right(y).max(x + 4.0)
                };
                Rectangle::new(
                    Point::new(x, y),
                    Size::new((end - x).max(0.0), self.line_height),
                )
            })
            .collect()
    }
}

pub(crate) type Act = Rc<dyn Fn(Action, &mut Window, &mut App)>;

/// What became of a key press in a field.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum KeyUse {
    Ignored,
    Used,
    /// The platform turns it into text.
    Types,
}

/// What a field does about a key press.
#[derive(Debug, PartialEq)]
pub enum Binding<M> {
    /// Types the text of the key.
    Insert,
    Enter,
    Backspace,
    Delete,
    /// Deletes from the caret to where the motion leads.
    DeleteTo(Motion),
    Move(Motion),
    Select(Motion),
    SelectAll,
    Copy,
    Cut,
    Paste,
    Unfocus,
    Custom(M),
}

impl<M> Binding<M> {
    pub(crate) fn of(key: &Key, modifiers: Modifiers, types: bool) -> Option<Self> {
        if modifiers.command() && !modifiers.alt() {
            match key.as_ref() {
                Key::Character("c") => return Some(Self::Copy),
                Key::Character("x") => return Some(Self::Cut),
                Key::Character("v") => return Some(Self::Paste),
                Key::Character("a") => return Some(Self::SelectAll),
                _ => {}
            }
        }
        let far = modifiers.macos_command();
        let Key::Named(named) = key else {
            return types.then_some(Self::Insert);
        };
        let motion = match named {
            Named::Enter => return Some(Self::Enter),
            Named::Escape => return Some(Self::Unfocus),
            Named::Backspace if far => return Some(Self::DeleteTo(Motion::Home)),
            Named::Backspace if modifiers.jump() => {
                return Some(Self::DeleteTo(Motion::WordLeft));
            }
            Named::Backspace => return Some(Self::Backspace),
            Named::Delete if far => return Some(Self::DeleteTo(Motion::End)),
            Named::Delete if modifiers.jump() => return Some(Self::DeleteTo(Motion::WordRight)),
            Named::Delete => return Some(Self::Delete),
            Named::ArrowLeft if far => Motion::Home,
            Named::ArrowRight if far => Motion::End,
            Named::ArrowUp if far => Motion::Start,
            Named::ArrowDown if far => Motion::Finish,
            Named::ArrowLeft if modifiers.jump() => Motion::WordLeft,
            Named::ArrowRight if modifiers.jump() => Motion::WordRight,
            Named::ArrowLeft => Motion::Left,
            Named::ArrowRight => Motion::Right,
            Named::ArrowUp => Motion::Up,
            Named::ArrowDown => Motion::Down,
            Named::Home if modifiers.jump() => Motion::Start,
            Named::End if modifiers.jump() => Motion::Finish,
            Named::Home => Motion::Home,
            Named::End => Motion::End,
            _ => return types.then_some(Self::Insert),
        };
        Some(if modifiers.shift() {
            Self::Select(motion)
        } else {
            Self::Move(motion)
        })
    }
}

/// The colors of a field.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Look {
    pub placeholder: Color,
    pub value: Color,
    pub selection: Color,
}

/// The parts of a field that differ between its two kinds.
pub(crate) struct Field {
    pub state: Rc<RefCell<FieldState>>,
    pub id: Option<Id>,
    pub placeholder: String,
    pub font: Font,
    pub size: f32,
    pub padding: Padding,
    /// Many lines, broken at the width of the field.
    pub multiline: bool,
    pub key: u64,
}

/// Runs a binding other than Insert, Enter and Custom.
type Run1 = Rc<dyn Fn(&Binding<()>, &mut Window, &mut App) -> KeyUse>;

/// How the kinds hand a field its keys: the runner does everything both
/// kinds do alike.
pub(crate) type Keys = Rc<dyn Fn(&crate::keyboard::Event, &Run1, &mut Window, &mut App) -> KeyUse>;

/// Takes the focus if it was asked for by name. True while focused.
pub(crate) fn is_focused(ui: &Ui, key: u64, id: Option<&Id>, state: &RefCell<FieldState>) -> bool {
    let wanted = ui
        .wanted_focus
        .borrow()
        .as_ref()
        .is_some_and(|(w, _)| Some(w) == id);
    if wanted {
        ui.wanted_focus.borrow_mut().take();
        take_focus(ui, key, id);
        let mut s = state.borrow_mut();
        let end = s.buffer.text.len();
        s.buffer.perform(&Action::Select {
            anchor: end,
            caret: end,
        });
        s.moved = Instant::now();
    }
    ui.focused.get() == Some(key)
}

fn take_focus(ui: &Ui, key: u64, id: Option<&Id>) {
    ui.unfocus();
    ui.focused.set(Some(key));
    *ui.focused_id.borrow_mut() = id.cloned();
}

impl Field {
    /// The text as it is laid out in `width`.
    pub fn paragraph(&self, width: f32) -> Paragraph {
        let state = self.state.borrow();
        let (text, marked) = state.shown();
        let mut p = Paragraph::plain(text, self.font, self.size);
        if p.text.is_empty() {
            p = Paragraph::plain(self.placeholder.clone(), self.font, self.size);
        }
        if let Some(m) = marked.filter(|m| !m.is_empty()) {
            let run = |len| Run::plain(len, self.font, None);
            p.runs = vec![
                run(m.start),
                Run {
                    underline: true,
                    ..run(m.len())
                },
                run(p.text.len() - m.end),
            ];
            p.runs.retain(|r| r.len > 0);
        }
        p.wrap = self.multiline.then_some(width.max(1.0));
        p
    }

    /// Draws the text and listens. `act` is `None` for a disabled field.
    pub fn paint<M: 'static>(
        self,
        bounds: Rectangle,
        hitbox: gpui::Hitbox,
        look: Look,
        act: Option<Act>,
        keys: Keys,
        cx: &mut PaintCx<M>,
    ) {
        let focused = act.is_some() && cx.ui.focused.get() == Some(self.key);
        if !focused {
            // Windows gives a composition up without a word when the focus
            // goes; the app never got its text.
            self.state.borrow_mut().preedit = None;
        }
        let inner = Rectangle::new(
            Point::new(bounds.x + self.padding.left, bounds.y + self.padding.top),
            Size::new(
                (bounds.width - self.padding.horizontal()).max(0.0),
                (bounds.height - self.padding.vertical()).max(0.0),
            ),
        );
        let paragraph = self.paragraph(inner.width);
        let line_height = paragraph.line_height();
        let empty = self.state.borrow().shown().0.is_empty();
        let color = if empty { look.placeholder } else { look.value };
        let shaped = Rc::new(paragraph.shape(color, cx.window));
        let content = size_of(&shaped, line_height);
        let mut lines = Lines {
            lines: if empty { Rc::default() } else { shaped.clone() },
            line_height,
            origin: inner.position(),
        };

        {
            let mut s = self.state.borrow_mut();
            let caret = lines.position(s.shown_caret());
            let (caret, size, content, room) = if self.multiline {
                (caret.y - inner.y, line_height, content.height, inner.height)
            } else {
                (caret.x - inner.x, 2.0, content.width + 2.0, inner.width)
            };
            s.scroll = if focused && !empty {
                scrolled_to(s.scroll, caret, size, content, room)
            } else {
                0.0
            };
            if self.multiline {
                lines.origin.y -= s.scroll;
            } else {
                lines.origin.x -= s.scroll;
            }
        }

        let (selection, caret) = {
            let s = self.state.borrow();
            (s.shown_selection(), s.shown_caret())
        };
        let caret_box = Rectangle::new(lines.position(caret), Size::new(1.0, line_height));
        // One px more on each side holds a caret at either end.
        cx.clipped(
            Rectangle::new(
                Point::new(inner.x - 1.0, inner.y),
                Size::new(inner.width + 2.0, inner.height),
            ),
            |cx| {
                if focused {
                    for b in lines.boxes(selection.clone()) {
                        fill(cx.window, b, look.selection);
                    }
                }
                paint_lines(
                    &shaped,
                    Rectangle::new(lines.origin, Size::new(content.width, inner.height)),
                    line_height,
                    Alignment::Left,
                    cx.window,
                    cx.app,
                );
                if focused && cx.window.is_window_active() {
                    let since = self.state.borrow().moved.elapsed();
                    let phase = since.as_millis() / BLINK.as_millis();
                    if phase % 2 == 0 && selection.is_empty() {
                        fill(cx.window, caret_box, look.value);
                    }
                    let wait = BLINK * (phase as u32 + 1) - since;
                    self.state.borrow_mut().blink =
                        Some(cx.window.spawn(cx.app, async move |cx| {
                            cx.background_executor().timer(wait).await;
                            cx.update(|window, _| window.refresh()).ok();
                        }));
                } else {
                    self.state.borrow_mut().blink = None;
                }
            },
        );

        let Some(act) = act else {
            return;
        };
        cx.cursor(Interaction::Text, &hitbox);
        self.listen_mouse(hitbox, lines.clone(), act.clone(), cx);
        if focused {
            let run = self.key_runner(lines.clone(), act.clone(), Rc::clone(cx.ui));
            *cx.ui.field_handler.borrow_mut() =
                Some(Rc::new(move |e, window, app| keys(e, &run, window, app)));
            if let Some(root) = cx.ui.root.borrow().as_ref() {
                cx.window.handle_input(
                    root,
                    Ime {
                        state: self.state.clone(),
                        lines,
                        bounds: inner,
                        multiline: self.multiline,
                        act,
                    },
                    cx.app,
                );
            }
        }
    }

    fn listen_mouse<M: 'static>(
        &self,
        hitbox: gpui::Hitbox,
        lines: Lines,
        act: Act,
        cx: &mut PaintCx<M>,
    ) {
        let (ui, key, id) = (Rc::clone(cx.ui), self.key, self.id.clone());
        let (state, text, select) = (self.state.clone(), lines.clone(), act.clone());
        cx.window
            .on_mouse_event(move |e: &MouseDownEvent, phase, window, app| {
                let over = ui.over(&hitbox, window);
                if phase.capture() {
                    if !over && ui.focused.get() == Some(key) {
                        ui.unfocus();
                        window.refresh();
                    }
                    return;
                }
                if !over || e.button != MouseButton::Left {
                    return;
                }
                take_focus(&ui, key, id.as_ref());
                let spot;
                let (anchor, caret) = {
                    let mut s = state.borrow_mut();
                    s.preedit = None;
                    s.moved = Instant::now();
                    let to = convert::from_point(e.position);
                    spot = text.spot(to);
                    let i = s.buffer.boundary(spot.at);
                    let under = s.buffer.boundary(text.index(to, true));
                    s.drag = Some(match e.click_count {
                        1 => Drag::Characters,
                        2 => Drag::Words(s.buffer.word_clicked(under)),
                        _ => Drag::Lines(s.buffer.line_at(under)),
                    });
                    match &s.drag {
                        Some(Drag::Words(r) | Drag::Lines(r)) => (r.start, r.end),
                        _ if e.modifiers.shift => (s.buffer.anchor, i),
                        _ => (i, i),
                    }
                };
                select(Action::Select { anchor, caret }, window, app);
                state.borrow_mut().row_end = spot.row_end;
                window.refresh();
                capture(&ui, app);
            });

        let (ui, state) = (Rc::clone(cx.ui), self.state.clone());
        let held = state.clone();
        cx.window
            .on_mouse_event(move |e: &MouseMoveEvent, phase, window, app| {
                if !phase.capture() {
                    return;
                }
                let Some(drag) = held.borrow().drag.clone() else {
                    return;
                };
                let to = convert::from_point(e.position);
                let spot = lines.spot(to);
                let (before, select) = {
                    let s = held.borrow();
                    let b = &s.buffer;
                    let under = b.boundary(lines.index(to, true));
                    let whole = |first: Range<usize>, now: Range<usize>| {
                        if now.start < first.start {
                            (first.end, now.start)
                        } else {
                            (first.start, now.end.max(first.end))
                        }
                    };
                    let select = match drag {
                        Drag::Characters => (b.anchor, b.boundary(spot.at)),
                        Drag::Words(first) => whole(first, b.word_clicked(under)),
                        Drag::Lines(first) => whole(first, b.line_at(under)),
                    };
                    ((b.anchor, b.caret), select)
                };
                if select != before {
                    let (anchor, caret) = select;
                    act(Action::Select { anchor, caret }, window, app);
                }
                let turned = {
                    let mut s = held.borrow_mut();
                    std::mem::replace(&mut s.row_end, spot.row_end) != spot.row_end
                };
                if turned {
                    window.refresh();
                }
                capture(&ui, app);
            });
        cx.window
            .on_mouse_event(move |_: &MouseUpEvent, phase, _, _| {
                if phase.capture() {
                    state.borrow_mut().drag = None;
                }
            });
    }

    fn key_runner(&self, lines: Lines, act: Act, ui: Rc<Ui>) -> Run1 {
        let state = self.state.clone();
        let multiline = self.multiline;
        Rc::new(move |b, window, app| {
            let buffer = state.borrow().buffer.clone();
            // How the caret comes to rest, where the text alone can't say.
            let (mut row_end, mut column) = (false, None);
            let mut goto = |m: Motion, selecting: bool| {
                buffer.target(m, selecting).unwrap_or_else(|| {
                    let (caret, kept) = {
                        let s = state.borrow();
                        let caret = Spot {
                            at: buffer.caret,
                            row_end: s.row_end,
                        };
                        (caret, s.column)
                    };
                    let at = lines.position(caret);
                    let x = kept.unwrap_or(at.x);
                    let middle = at.y + lines.line_height / 2.0;
                    let end = buffer.text.len();
                    let to = match m {
                        _ if !multiline => return if m == Motion::Home { 0 } else { end },
                        Motion::Home => Point::new(lines.origin.x, middle),
                        Motion::End => Point::new(f32::MAX / 4.0, middle),
                        Motion::Up => Point::new(x, middle - lines.line_height),
                        _ => Point::new(x, middle + lines.line_height),
                    };
                    if matches!(m, Motion::Up | Motion::Down) {
                        column = Some(x);
                    }
                    let spot = lines.spot(to);
                    row_end = spot.row_end;
                    spot.at
                })
            };
            let copy = |app: &mut App| {
                let chosen = &buffer.text[buffer.selection()];
                if !chosen.is_empty() {
                    app.write_to_clipboard(ClipboardItem::new_string(chosen.to_owned()));
                }
                !chosen.is_empty()
            };
            let action = match b {
                Binding::Move(Motion::Up | Motion::Down)
                | Binding::Select(Motion::Up | Motion::Down)
                    if !multiline =>
                {
                    return KeyUse::Ignored;
                }
                Binding::Move(m) => {
                    let to = goto(*m, false);
                    Action::Select {
                        anchor: to,
                        caret: to,
                    }
                }
                Binding::Select(m) => Action::Select {
                    anchor: buffer.anchor,
                    caret: goto(*m, true),
                },
                Binding::SelectAll => Action::Select {
                    anchor: 0,
                    caret: buffer.text.len(),
                },
                Binding::Enter => Action::Edit(Edit::Enter),
                Binding::Backspace => Action::Edit(Edit::Backspace),
                Binding::Delete => Action::Edit(Edit::Delete),
                Binding::DeleteTo(m) => {
                    if buffer.selection().is_empty() {
                        let caret = goto(*m, true);
                        if caret == buffer.caret {
                            return KeyUse::Used;
                        }
                        act(
                            Action::Select {
                                anchor: buffer.anchor,
                                caret,
                            },
                            window,
                            app,
                        );
                    }
                    Action::Edit(Edit::Backspace)
                }
                Binding::Copy => {
                    copy(app);
                    return KeyUse::Used;
                }
                Binding::Cut => {
                    if !copy(app) {
                        return KeyUse::Used;
                    }
                    Action::Edit(Edit::Backspace)
                }
                Binding::Paste => {
                    let Some(text) = app.read_from_clipboard().and_then(|c| c.text()) else {
                        return KeyUse::Used;
                    };
                    Action::Edit(Edit::Paste(Arc::new(clean(&text, multiline))))
                }
                Binding::Unfocus => {
                    ui.unfocus();
                    window.refresh();
                    return KeyUse::Used;
                }
                Binding::Insert => return KeyUse::Types,
                Binding::Custom(()) => return KeyUse::Ignored,
            };
            act(action, window, app);
            let mut s = state.borrow_mut();
            (s.row_end, s.column) = (row_end, column);
            KeyUse::Used
        })
    }
}

/// Text from outside, with one kind of line break, or none.
fn clean(text: &str, multiline: bool) -> String {
    let text = text.replace("\r\n", "\n").replace('\r', "\n");
    text.chars()
        .filter(|c| !c.is_control() || (multiline && matches!(c, '\n' | '\t')))
        .collect()
}

/// How far to scroll from `now` so that something `size` long at `at` in
/// `content` shows in a `room` this long, moving no more than it takes.
fn scrolled_to(now: f32, at: f32, size: f32, content: f32, room: f32) -> f32 {
    now.max(at + size - room)
        .min(at)
        .clamp(0.0, (content - room).max(0.0))
}

fn fill(window: &mut Window, b: Rectangle, color: Color) {
    paint_box(
        window,
        b,
        Some(color.into()),
        Border::default(),
        Shadow::default(),
    );
}

/// Applies an action to the state right away, so a second key before the
/// next frame builds on the first.
pub(crate) fn apply(state: &RefCell<FieldState>, action: &Action, window: &mut Window) {
    let mut s = state.borrow_mut();
    s.buffer.perform(action);
    (s.row_end, s.column) = (false, None);
    s.moved = Instant::now();
    window.refresh();
}

/// The field as the platform's input method sees it.
struct Ime {
    state: Rc<RefCell<FieldState>>,
    lines: Lines,
    bounds: Rectangle,
    multiline: bool,
    act: Act,
}

impl InputHandler for Ime {
    fn selected_text_range(
        &mut self,
        _: bool,
        _: &mut Window,
        _: &mut App,
    ) -> Option<UTF16Selection> {
        let s = self.state.borrow();
        let (text, _) = s.shown();
        let r = s.shown_selection();
        Some(UTF16Selection {
            range: to_utf16(&text, r.start)..to_utf16(&text, r.end),
            reversed: s.preedit.is_none() && s.buffer.caret < s.buffer.anchor,
        })
    }

    fn marked_text_range(&mut self, _: &mut Window, _: &mut App) -> Option<Range<usize>> {
        let (text, marked) = self.state.borrow().shown();
        marked.map(|m| to_utf16(&text, m.start)..to_utf16(&text, m.end))
    }

    fn text_for_range(
        &mut self,
        range: Range<usize>,
        adjusted: &mut Option<Range<usize>>,
        _: &mut Window,
        _: &mut App,
    ) -> Option<String> {
        let (text, _) = self.state.borrow().shown();
        let r = range_from_utf16(&text, range);
        *adjusted = Some(to_utf16(&text, r.start)..to_utf16(&text, r.end));
        Some(text[r].to_owned())
    }

    fn replace_text_in_range(
        &mut self,
        range: Option<Range<usize>>,
        text: &str,
        window: &mut Window,
        app: &mut App,
    ) {
        let composed = self.state.borrow_mut().preedit.take().is_some();
        window.refresh();
        if let Some(r) = range.filter(|_| !composed) {
            let r = range_from_utf16(self.state.borrow().buffer.text(), r);
            (self.act)(
                Action::Select {
                    anchor: r.start,
                    caret: r.end,
                },
                window,
                app,
            );
        }
        let text = clean(text, self.multiline);
        let mut chars = text.chars();
        let edit = match (chars.next(), chars.next()) {
            // Nothing typed, or a composition given up: the selection
            // it would have replaced stays.
            (None, _) => return,
            (Some(c), None) => Edit::Insert(c),
            _ => Edit::Paste(Arc::new(text)),
        };
        (self.act)(Action::Edit(edit), window, app);
    }

    fn replace_and_mark_text_in_range(
        &mut self,
        _: Option<Range<usize>>,
        text: &str,
        selected: Option<Range<usize>>,
        window: &mut Window,
        _: &mut App,
    ) {
        let selected = selected.map_or(text.len()..text.len(), |r| range_from_utf16(text, r));
        let mut s = self.state.borrow_mut();
        s.preedit = (!text.is_empty()).then(|| Preedit {
            text: text.to_owned(),
            selected,
        });
        s.moved = Instant::now();
        window.refresh();
    }

    fn unmark_text(&mut self, window: &mut Window, app: &mut App) {
        let left = self.state.borrow_mut().preedit.take();
        if let Some(p) = left {
            (self.act)(Action::Edit(Edit::Paste(Arc::new(p.text))), window, app);
        }
    }

    fn bounds_for_range(
        &mut self,
        range: Range<usize>,
        _: &mut Window,
        _: &mut App,
    ) -> Option<gpui::Bounds<gpui::Pixels>> {
        let (text, _) = self.state.borrow().shown();
        let at = self.lines.position(Spot {
            at: from_utf16(&text, range.start),
            row_end: false,
        });
        Some(convert::bounds(Rectangle::new(
            at,
            Size::new(1.0, self.lines.line_height),
        )))
    }

    fn character_index_for_point(
        &mut self,
        point: gpui::Point<gpui::Pixels>,
        _: &mut Window,
        _: &mut App,
    ) -> Option<usize> {
        let (text, _) = self.state.borrow().shown();
        let i = self.lines.index(convert::from_point(point), false);
        Some(to_utf16(&text, i.min(text.len())))
    }

    fn element_bounds(
        &mut self,
        _: &mut Window,
        _: &mut App,
    ) -> Option<gpui::Bounds<gpui::Pixels>> {
        Some(convert::bounds(self.bounds))
    }

    /// Holding a key repeats it, as in the rest of the app.
    fn apple_press_and_hold_enabled(&mut self) -> bool {
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(text: &str, anchor: usize, caret: usize) -> Buffer {
        Buffer {
            text: text.into(),
            caret,
            anchor,
        }
    }

    #[test]
    fn typing_replaces_the_selection() {
        let mut b = at("hello world", 0, 5);
        b.perform(&Action::Edit(Edit::Insert('J')));
        assert_eq!(b, at("J world", 1, 1));
        b.perform(&Action::Edit(Edit::Paste(Arc::new("é\n".into()))));
        assert_eq!(b, at("Jé\n world", 4, 4));
    }

    #[test]
    fn deleting_takes_whole_characters_as_seen() {
        // A family emoji is several code points but one character.
        let family = "👨‍👩‍👧";
        let mut b = at(&format!("a{family}b"), 1 + family.len(), 1 + family.len());
        b.perform(&Action::Edit(Edit::Backspace));
        assert_eq!(b, at("ab", 1, 1));
        b.perform(&Action::Edit(Edit::Delete));
        assert_eq!(b, at("a", 1, 1));
        // Nothing after the end.
        b.perform(&Action::Edit(Edit::Delete));
        assert_eq!(b, at("a", 1, 1));
    }

    #[test]
    fn arrows_collapse_a_selection_to_its_end() {
        let b = at("one two", 0, 3);
        assert_eq!(b.target(Motion::Left, false), Some(0));
        assert_eq!(b.target(Motion::Right, false), Some(3));
        assert_eq!(b.target(Motion::Right, true), Some(4));
        assert_eq!(b.target(Motion::WordRight, false), Some(7));
        assert_eq!(at("one two", 7, 7).target(Motion::WordLeft, false), Some(4));
    }

    #[test]
    fn word_motions_stop_at_punctuation_and_line_ends() {
        let left = |t: &str| at(t, t.len(), t.len()).target(Motion::WordLeft, false);
        let right = |t: &str, i| at(t, i, i).target(Motion::WordRight, false);
        assert_eq!(left("shot {date}"), Some(10));
        assert_eq!(left("error ?  "), Some(6));
        assert_eq!(left("Step 1\n- "), Some(7));
        assert_eq!(left("Step 1\n   "), Some(7), "not into the line before");
        assert_eq!(left("Step 1\n"), Some(6));
        assert_eq!(right("one\n- two", 0), Some(3));
        assert_eq!(right("one\n- two", 3), Some(4));
        assert_eq!(right("one\n- two", 4), Some(5));
        assert_eq!(right("a  \nb", 1), Some(3));
    }

    #[test]
    fn a_full_field_scrolls_just_enough_to_show_the_caret() {
        // Three lines of 17 in a room for one and a bit.
        assert_eq!(scrolled_to(0.0, 0.0, 17.0, 51.0, 22.0), 0.0);
        assert_eq!(scrolled_to(0.0, 34.0, 17.0, 51.0, 22.0), 29.0);
        assert_eq!(scrolled_to(29.0, 17.0, 17.0, 51.0, 22.0), 17.0);
        // Text that fits stays put, and a room shorter than the line
        // shows its top.
        assert_eq!(scrolled_to(9.0, 17.0, 17.0, 34.0, 60.0), 0.0);
        assert_eq!(scrolled_to(0.0, 17.0, 17.0, 51.0, 10.0), 17.0);
    }

    #[test]
    fn text_changed_by_the_app_keeps_the_caret_inside_it() {
        let mut b = at("#FF00FF", 7, 7);
        b.set_text("#é");
        assert_eq!(b, at("#é", 3, 3));
        let mut b = at("abc", 2, 2);
        b.set_text("é");
        assert_eq!(b.caret, 2);
        b.set_text("ábc");
        b.perform(&Action::Select {
            anchor: 1,
            caret: 1,
        });
        assert_eq!(b.caret, 0, "never inside a character");
    }

    #[test]
    fn words_and_lines_are_found_around_a_click() {
        let b = at("first line\nsecond one", 0, 0);
        assert_eq!(b.word_at(8), 6..10);
        assert_eq!(b.line_at(13), 11..21);
        assert_eq!(b.line_at(0), 0..10);
        assert_eq!(b.word_at(21), 18..21, "past the end takes the last word");
        assert_eq!(b.word_clicked(9), 6..10);
        assert_eq!(b.word_clicked(10), 6..10, "past the end of a line too");
    }

    #[test]
    fn composed_text_shows_at_the_caret_but_is_not_in_the_buffer() {
        let mut s = FieldState::new();
        s.buffer = at("ab", 1, 1);
        s.preedit = Some(Preedit {
            text: "にほ".into(),
            selected: 6..6,
        });
        assert_eq!(s.shown(), ("aにほb".into(), Some(1..7)));
        assert_eq!(s.shown_caret().at, 7);
        assert_eq!(s.buffer.text(), "ab");
    }

    #[test]
    fn offsets_convert_between_encodings() {
        let t = "a😀é";
        assert_eq!(to_utf16(t, 5), 3);
        assert_eq!(from_utf16(t, 3), 5);
        assert_eq!(from_utf16(t, 99), t.len());
    }

    #[test]
    fn pasted_line_breaks_become_one_kind_or_none() {
        assert_eq!(clean("a\r\nb\rc\u{7}", true), "a\nb\nc");
        assert_eq!(clean("a\r\nb", false), "ab");
    }

    #[test]
    fn keys_have_the_bindings_of_their_platform() {
        let of = |k: Key, m, types| Binding::<()>::of(&k, m, types);
        let c = |s: &str| Key::Character(s.into());
        let none = Modifiers::empty();
        assert_eq!(of(c("a"), none, true), Some(Binding::Insert));
        assert_eq!(
            of(c("a"), Modifiers::COMMAND, false),
            Some(Binding::SelectAll)
        );
        assert_eq!(of(c("k"), Modifiers::COMMAND, false), None);
        assert_eq!(
            of(Key::Named(Named::Space), none, true),
            Some(Binding::Insert)
        );
        assert_eq!(of(Key::Named(Named::Tab), none, false), None);
        assert_eq!(
            of(Key::Named(Named::ArrowLeft), Modifiers::SHIFT, false),
            Some(Binding::Select(Motion::Left))
        );
    }
}
