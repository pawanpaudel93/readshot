//! The widget tree. A view function builds an [`Element`] tree for every
//! frame; the tree is laid out, places its GPUI hitboxes, then paints.
//! What a widget remembers between frames (scroll position, a caret, a
//! press) lives in the window's [`Ui`], keyed by the widget's place in
//! the tree.

use std::any::{Any, TypeId};
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;

use gpui::{App, Hitbox, HitboxBehavior, Window};

use crate::convert;
use crate::geometry::{Color, Length, Point, Rectangle, Size};
use crate::layout::Limits;
use crate::mouse::Interaction;
use crate::theme::Theme;
use crate::widget::operation::ScrollTo;
use crate::widget::text::MeasureText;
use crate::{keyboard, widget};

pub trait Widget<M> {
    /// The room this asks its parent for.
    fn size(&self) -> Size<Length>;

    fn layout(&mut self, cx: &mut LayoutCx, limits: &Limits) -> Size;

    /// Places hitboxes. `bounds` are window coordinates.
    fn prepaint(&mut self, _bounds: Rectangle, _cx: &mut PaintCx<M>) {}

    /// Draws, and listens for the frame's input.
    fn paint(&mut self, bounds: Rectangle, cx: &mut PaintCx<M>);
}

/// Something shown above the whole window: a tooltip, an open menu.
pub(crate) trait Overlay {
    fn prepaint(&mut self, cx: &mut OverlayCx);
    fn paint(&mut self, cx: &mut OverlayCx);
}

pub(crate) struct OverlayCx<'c> {
    pub window: &'c mut Window,
    pub app: &'c mut App,
    pub ui: &'c Rc<Ui>,
    pub theme: &'c Theme,
    pub viewport: Size,
}

/// A widget in the tree, with the place its parent gave it.
pub struct Element<'a, M> {
    widget: Box<dyn Widget<M> + 'a>,
    key: u64,
    size: Size,
    pub(crate) offset: Point,
}

impl<'a, M: 'static> Element<'a, M> {
    pub fn new(widget: impl Widget<M> + 'a) -> Self {
        Self {
            widget: Box::new(widget),
            key: 0,
            size: Size::ZERO,
            offset: Point::ORIGIN,
        }
    }

    pub fn as_widget(&self) -> &(dyn Widget<M> + 'a) {
        &*self.widget
    }

    /// The same widget with its messages turned into the parent's.
    pub fn map<O: 'static>(self, f: impl Fn(M) -> O + 'static) -> Element<'a, O> {
        Element::new(widget::map::Map::new(self, f))
    }

    pub(crate) fn wish(&self) -> Size<Length> {
        self.widget.size()
    }

    /// Lays the widget out as child number `index` of its parent.
    pub(crate) fn layout(&mut self, cx: &mut LayoutCx, index: usize, limits: &Limits) -> Size {
        let parent = cx.key;
        self.key = child_key(parent, index);
        cx.key = self.key;
        self.size = self.widget.layout(cx, limits);
        cx.key = parent;
        self.size
    }

    fn bounds(&self, parent: Point) -> Rectangle {
        Rectangle::new(
            Point::new(parent.x + self.offset.x, parent.y + self.offset.y),
            self.size,
        )
    }

    pub(crate) fn prepaint(&mut self, parent: Point, cx: &mut PaintCx<M>) {
        let bounds = self.bounds(parent);
        cx.key = self.key;
        self.widget.prepaint(bounds, cx);
    }

    pub(crate) fn paint(&mut self, parent: Point, cx: &mut PaintCx<M>) {
        let bounds = self.bounds(parent);
        cx.key = self.key;
        self.widget.paint(bounds, cx);
    }
}

fn child_key(parent: u64, index: usize) -> u64 {
    use std::hash::{DefaultHasher, Hash, Hasher};
    let mut h = DefaultHasher::new();
    (parent, index).hash(&mut h);
    h.finish()
}

pub struct LayoutCx<'c> {
    pub(crate) ui: &'c Ui,
    pub(crate) text: &'c mut dyn MeasureText,
    /// The key of the widget being laid out.
    pub(crate) key: u64,
}

impl LayoutCx<'_> {
    pub(crate) fn state<T: 'static>(&self, init: impl FnOnce() -> T) -> Rc<RefCell<T>> {
        self.ui.state(self.key, init)
    }
}

/// Where a widget's messages go.
pub struct Sender<M>(Rc<dyn Fn(M, &mut App)>);

impl<M> Clone for Sender<M> {
    fn clone(&self) -> Self {
        Self(self.0.clone())
    }
}

impl<M: 'static> Sender<M> {
    pub(crate) fn new(f: impl Fn(M, &mut App) + 'static) -> Self {
        Self(Rc::new(f))
    }

    pub(crate) fn send(&self, m: M, cx: &mut App) {
        (self.0)(m, cx);
    }

    pub(crate) fn map<A: 'static>(&self, f: Rc<dyn Fn(A) -> M>) -> Sender<A> {
        let to = self.clone();
        Sender::new(move |a, cx| to.send(f(a), cx))
    }
}

pub struct PaintCx<'c, M> {
    pub(crate) window: &'c mut Window,
    pub(crate) app: &'c mut App,
    pub(crate) ui: &'c Rc<Ui>,
    pub(crate) theme: &'c Theme,
    /// The color of text that sets none of its own.
    pub(crate) text_color: Color,
    pub(crate) sender: Sender<M>,
    pub(crate) overlays: &'c mut Vec<Box<dyn Overlay>>,
    /// The key of the widget being painted; read it before painting a
    /// child.
    pub(crate) key: u64,
}

impl<M: 'static> PaintCx<'_, M> {
    pub(crate) fn state<T: 'static>(&self, init: impl FnOnce() -> T) -> Rc<RefCell<T>> {
        self.ui.state(self.key, init)
    }

    /// A hitbox that something underneath can still see through.
    pub(crate) fn hitbox(&mut self, bounds: Rectangle) -> Hitbox {
        self.window
            .insert_hitbox(convert::bounds(bounds), HitboxBehavior::Normal)
    }

    /// A hitbox of a control: a canvas underneath it treats the pointer
    /// as not its own while over it.
    pub(crate) fn control_hitbox(&mut self, bounds: Rectangle) -> Hitbox {
        let hitbox = self.hitbox(bounds);
        self.ui.controls.borrow_mut().push(hitbox.clone());
        hitbox
    }

    /// Whether the pointer is over `hitbox`; the window is drawn again
    /// when that changes.
    pub(crate) fn is_hovered(&mut self, hitbox: &Hitbox) -> bool {
        self.ui.watch_hover(hitbox, self.window)
    }

    pub(crate) fn cursor(&mut self, shape: Interaction, hitbox: &Hitbox) {
        if let Some(style) = convert::cursor(shape) {
            self.window.set_cursor_style(style, hitbox);
        }
    }

    /// Paints with `color` for text that has none.
    pub(crate) fn with_text_color<R>(
        &mut self,
        color: Option<Color>,
        f: impl FnOnce(&mut Self) -> R,
    ) -> R {
        let outer = self.text_color;
        self.text_color = color.unwrap_or(outer);
        let r = f(self);
        self.text_color = outer;
        r
    }

    /// Runs `f` with drawing and hitboxes cut to `bounds`.
    pub(crate) fn clipped<R>(
        &mut self,
        bounds: Rectangle,
        f: impl FnOnce(&mut PaintCx<'_, M>) -> R,
    ) -> R {
        // The mask is pushed by a closure over the window alone, so the
        // rest of the context is lent back piece by piece.
        let Self {
            window,
            app,
            ui,
            theme,
            text_color,
            sender,
            overlays,
            key,
        } = self;
        window.with_content_mask(
            Some(gpui::ContentMask {
                bounds: convert::bounds(bounds),
            }),
            |window| {
                f(&mut PaintCx {
                    window,
                    app,
                    ui,
                    theme,
                    text_color: *text_color,
                    sender: sender.clone(),
                    overlays,
                    key: *key,
                })
            },
        )
    }
}

/// Marks the event as used: nothing behind the widget gets it, and
/// event subscriptions see it as captured.
pub(crate) fn capture(ui: &Ui, cx: &mut App) {
    ui.captured.set(true);
    cx.stop_propagation();
}

struct Slot {
    state: Rc<dyn Any>,
    seen: u64,
}

/// A widget that takes keys. Returns whether it used the key.
pub(crate) type KeyHandler = Rc<dyn Fn(&keyboard::Event, &mut Window, &mut App) -> bool>;

/// The focused field's keys.
pub(crate) type FieldKeys =
    Rc<dyn Fn(&keyboard::Event, &mut Window, &mut App) -> widget::field::KeyUse>;

/// What a window remembers between frames.
#[derive(Default)]
pub struct Ui {
    slots: RefCell<HashMap<(u64, TypeId), Slot>>,
    frame: Cell<u64>,
    /// Controls placed this frame, in paint order.
    pub(crate) controls: RefCell<Vec<Hitbox>>,
    /// Hover states this frame was drawn with.
    hovers: RefCell<Vec<(Hitbox, bool)>>,
    /// Canvases listening for keys this frame.
    pub(crate) key_handlers: RefCell<Vec<KeyHandler>>,
    /// The focused text field's keys.
    pub(crate) field_handler: RefCell<Option<FieldKeys>>,
    /// What the window keeps focused in GPUI's terms; the fields share it.
    pub(crate) root: RefCell<Option<gpui::FocusHandle>>,
    /// The window asked for a title bar; the app draws one if the desktop
    /// does not.
    pub(crate) wants_title_bar: Cell<bool>,
    /// The focused text field.
    pub(crate) focused: Cell<Option<u64>>,
    /// The focused field's widget id, if it has one.
    pub(crate) focused_id: RefCell<Option<widget::Id>>,
    /// A field asked to take the focus by id: how many frames may still
    /// look for it.
    pub(crate) wanted_focus: RefCell<Option<(widget::Id, u8)>>,
    pub(crate) wanted_scroll: RefCell<HashMap<widget::Id, (ScrollTo, u8)>>,
    /// Where the pointer is, `None` when it is outside the window.
    pub(crate) pointer: Cell<Option<Point>>,
    /// The key held down.
    pub(crate) held_key: RefCell<Option<crate::keyboard::Key>>,
    /// Which mouse button a drag holds down.
    pub(crate) held_button: Cell<Option<gpui::MouseButton>>,
    /// A widget used the event being handled.
    pub(crate) captured: Cell<bool>,
    pub(crate) pictures: Rc<widget::image::Pictures>,
    /// The images drawn this frame.
    pub(crate) images: RefCell<Vec<widget::image::Id>>,
}

/// Frames a focus or scroll request waits for its widget to appear.
const WAIT_FRAMES: u8 = 2;

impl Ui {
    pub(crate) fn new(pictures: Rc<widget::image::Pictures>, wants_title_bar: bool) -> Self {
        Self {
            pictures,
            wants_title_bar: Cell::new(wants_title_bar),
            ..Self::default()
        }
    }

    pub(crate) fn state<T: 'static>(&self, key: u64, init: impl FnOnce() -> T) -> Rc<RefCell<T>> {
        let mut slots = self.slots.borrow_mut();
        let slot = slots
            .entry((key, TypeId::of::<T>()))
            .or_insert_with(|| Slot {
                state: Rc::new(RefCell::new(init())),
                seen: 0,
            });
        slot.seen = self.frame.get();
        slot.state
            .clone()
            .downcast::<RefCell<T>>()
            .expect("a slot is keyed by the type it holds")
    }

    pub(crate) fn begin_frame(&self) {
        self.frame.set(self.frame.get() + 1);
        self.controls.borrow_mut().clear();
        self.hovers.borrow_mut().clear();
        self.key_handlers.borrow_mut().clear();
        self.field_handler.borrow_mut().take();
        self.images.borrow_mut().clear();
    }

    /// Forgets widgets that are gone, and requests nothing answered.
    pub(crate) fn end_frame(&self) {
        let frame = self.frame.get();
        // Dropping a state may run arbitrary code, so not while borrowed.
        let gone: Vec<Slot> = {
            let mut slots = self.slots.borrow_mut();
            let keys: Vec<_> = slots
                .iter()
                .filter(|(_, s)| s.seen != frame)
                .map(|(k, _)| *k)
                .collect();
            keys.iter().filter_map(|k| slots.remove(k)).collect()
        };
        drop(gone);
        if self.field_handler.borrow().is_none() {
            // The focused field is no longer on screen.
            self.focused.set(None);
            self.focused_id.borrow_mut().take();
        }
        let mut focus = self.wanted_focus.borrow_mut();
        *focus = focus
            .take()
            .and_then(|(id, left)| Some((id, left.checked_sub(1)?)));
        self.wanted_scroll
            .borrow_mut()
            .retain(|_, (_, left)| match left.checked_sub(1) {
                Some(n) => {
                    *left = n;
                    true
                }
                None => false,
            });
    }

    /// Takes the focus from every field and gives it to the one called
    /// `id`, if the window has it.
    pub(crate) fn focus_id(&self, id: widget::Id) {
        self.unfocus();
        *self.wanted_focus.borrow_mut() = Some((id, WAIT_FRAMES));
    }

    pub(crate) fn unfocus(&self) {
        self.focused.set(None);
        self.focused_id.borrow_mut().take();
        self.wanted_focus.borrow_mut().take();
    }

    pub(crate) fn is_id_focused(&self, id: &widget::Id) -> bool {
        self.focused_id.borrow().as_ref() == Some(id)
            || self
                .wanted_focus
                .borrow()
                .as_ref()
                .is_some_and(|(wanted, _)| wanted == id)
    }

    pub(crate) fn scroll_id(&self, id: widget::Id, to: ScrollTo) {
        self.wanted_scroll
            .borrow_mut()
            .insert(id, (to, WAIT_FRAMES));
    }

    /// Whether the pointer is over `hitbox` and nothing opaque is above
    /// it. GPUI's own `is_hovered` says no after any key press, which
    /// would cut short a drag that a modifier or arrow key changes.
    pub(crate) fn over(&self, hitbox: &Hitbox, window: &Window) -> bool {
        self.pointer.get().is_some() && hitbox.should_handle_scroll(window)
    }

    pub(crate) fn watch_hover(&self, hitbox: &Hitbox, window: &Window) -> bool {
        let over = self.over(hitbox, window);
        self.hovers.borrow_mut().push((hitbox.clone(), over));
        over
    }

    /// Whether what the pointer is over has changed since the frame was
    /// drawn.
    pub(crate) fn hover_changed(&self, window: &Window) -> bool {
        self.hovers
            .borrow()
            .iter()
            .any(|(h, over)| self.over(h, window) != *over)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_widgets_state_lasts_while_it_is_on_screen() {
        let ui = Ui::default();
        ui.begin_frame();
        *ui.state(7, || 1).borrow_mut() = 5;
        ui.end_frame();
        ui.begin_frame();
        assert_eq!(*ui.state(7, || 1).borrow(), 5);
        ui.end_frame();
        // One frame without it forgets it.
        ui.begin_frame();
        ui.end_frame();
        ui.begin_frame();
        assert_eq!(*ui.state(7, || 1).borrow(), 1);
    }

    #[test]
    fn focusing_a_field_that_never_appears_only_drops_the_focus() {
        let ui = Ui::default();
        ui.focused.set(Some(3));
        ui.focus_id(widget::Id::new("nowhere"));
        assert_eq!(ui.focused.get(), None);
        assert!(ui.is_id_focused(&widget::Id::new("nowhere")));
        for _ in 0..=WAIT_FRAMES {
            ui.begin_frame();
            ui.end_frame();
        }
        assert!(!ui.is_id_focused(&widget::Id::new("nowhere")));
    }
}
