//! Content larger than its box, moved by the wheel or a scrollbar.

use std::cell::RefCell;
use std::rc::Rc;

use gpui::{
    Hitbox, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, ScrollDelta, ScrollEvent,
};

use super::container::paint_box;
use super::operation::{AbsoluteOffset, ScrollTo};
use super::{mix, Id};
use crate::convert;
use crate::element::{capture, Element, LayoutCx, PaintCx, Widget};
use crate::geometry::{Border, Color, Length, Pixels, Point, Rectangle, Shadow, Size};
use crate::layout::Limits;

/// Pixels a wheel notch moves the content.
const NOTCH: f32 = 60.0;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Scrollbar {
    width: f32,
    margin: f32,
    scroller_width: f32,
}

impl Default for Scrollbar {
    fn default() -> Self {
        Self {
            width: 10.0,
            margin: 0.0,
            scroller_width: 10.0,
        }
    }
}

impl Scrollbar {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn width(mut self, w: impl Into<Pixels>) -> Self {
        self.width = w.into().0.max(0.0);
        self
    }

    pub fn margin(mut self, m: impl Into<Pixels>) -> Self {
        self.margin = m.into().0;
        self
    }

    pub fn scroller_width(mut self, w: impl Into<Pixels>) -> Self {
        self.scroller_width = w.into().0.max(0.0);
        self
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Direction {
    Vertical(Scrollbar),
    Horizontal(Scrollbar),
    Both {
        vertical: Scrollbar,
        horizontal: Scrollbar,
    },
}

impl Direction {
    fn vertical(self) -> Option<Scrollbar> {
        match self {
            Self::Vertical(b) | Self::Both { vertical: b, .. } => Some(b),
            Self::Horizontal(_) => None,
        }
    }

    fn horizontal(self) -> Option<Scrollbar> {
        match self {
            Self::Horizontal(b) | Self::Both { horizontal: b, .. } => Some(b),
            Self::Vertical(_) => None,
        }
    }
}

/// What a scrollable shows, for its `on_scroll`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Viewport {
    offset: Point,
}

impl Viewport {
    pub fn absolute_offset(&self) -> AbsoluteOffset {
        AbsoluteOffset {
            x: self.offset.x,
            y: self.offset.y,
        }
    }
}

/// How far the content is scrolled.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct Position {
    /// Distance from the start, or from the end when anchored there.
    from_anchor: Point,
    range: Size,
    anchor_end: bool,
    dragging: Option<Drag>,
    /// The offset the app was last told of.
    told: Option<Point>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct Drag {
    vertical: bool,
    /// Where on the scroller it was taken.
    grab: f32,
}

impl Position {
    fn offset(&self) -> Point {
        let x = self.from_anchor.x.clamp(0.0, self.range.width);
        let y = self.from_anchor.y.clamp(0.0, self.range.height);
        Point::new(
            x,
            if self.anchor_end {
                self.range.height - y
            } else {
                y
            },
        )
    }

    /// Whether the app has yet to hear of the offset. Nothing to scroll
    /// is no news.
    fn has_news(&self) -> bool {
        (self.range.width > 0.0 || self.range.height > 0.0) && self.told != Some(self.offset())
    }

    /// Returns whether it moved.
    fn set(&mut self, to: Point) -> bool {
        let before = self.offset();
        let to = Point::new(
            to.x.clamp(0.0, self.range.width),
            to.y.clamp(0.0, self.range.height),
        );
        self.from_anchor = Point::new(
            to.x,
            if self.anchor_end {
                self.range.height - to.y
            } else {
                to.y
            },
        );
        self.offset() != before
    }

    fn go(&mut self, to: ScrollTo) {
        let now = self.offset();
        let (x, y) = match to {
            ScrollTo::Absolute { x, y } => (x, y),
            ScrollTo::Relative { x, y } => (
                x.map(|x| x * self.range.width),
                y.map(|y| y * self.range.height),
            ),
        };
        self.set(Point::new(x.unwrap_or(now.x), y.unwrap_or(now.y)));
    }
}

/// A scrollbar on screen.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Bar {
    vertical: bool,
    /// Where a press counts.
    track: Rectangle,
    scroller: Rectangle,
    range: f32,
}

/// The scroller is never shorter than this, or it can't be taken.
const MIN_SCROLLER: f32 = 16.0;

impl Bar {
    fn new(
        vertical: bool,
        bar: Scrollbar,
        bounds: Rectangle,
        content: f32,
        offset: f32,
        range: f32,
    ) -> Option<Self> {
        let thick = bar.width.max(bar.scroller_width) + bar.margin * 2.0;
        if range <= 0.0 || bar.scroller_width <= 0.0 {
            return None;
        }
        let length = if vertical {
            bounds.height
        } else {
            bounds.width
        };
        let size = (length * length / content).max(MIN_SCROLLER).min(length);
        let along = (length - size) * offset / range;
        let inset = (thick - bar.scroller_width) / 2.0;
        let (track, scroller) = if vertical {
            let x = bounds.x + bounds.width - thick;
            (
                Rectangle::new(Point::new(x, bounds.y), Size::new(thick, length)),
                Rectangle::new(
                    Point::new(x + inset, bounds.y + along),
                    Size::new(bar.scroller_width, size),
                ),
            )
        } else {
            let y = bounds.y + bounds.height - thick;
            (
                Rectangle::new(Point::new(bounds.x, y), Size::new(length, thick)),
                Rectangle::new(
                    Point::new(bounds.x + along, y + inset),
                    Size::new(size, bar.scroller_width),
                ),
            )
        };
        Some(Self {
            vertical,
            track,
            scroller,
            range,
        })
    }

    fn along(&self, p: Point) -> f32 {
        if self.vertical {
            p.y
        } else {
            p.x
        }
    }

    /// Where on the scroller `p` takes it: the middle when it is beside.
    fn grab(&self, p: Point) -> f32 {
        if self.scroller.contains(p) {
            self.along(p) - self.along(self.scroller.position())
        } else {
            self.along(Point::new(self.scroller.width, self.scroller.height)) / 2.0
        }
    }

    /// The offset that puts the scroller, taken at `grab`, under `p`.
    fn offset_at(&self, p: Point, grab: f32) -> f32 {
        let track = self.along(Point::new(self.track.width, self.track.height));
        let size = self.along(Point::new(self.scroller.width, self.scroller.height));
        let free = (track - size).max(f32::EPSILON);
        let start = self.along(p) - grab - self.along(self.track.position());
        (start / free).clamp(0.0, 1.0) * self.range
    }
}

pub struct Scrollable<'a, M> {
    id: Option<Id>,
    content: Element<'a, M>,
    width: Length,
    height: Length,
    direction: Direction,
    anchor_end: bool,
    on_scroll: Option<Rc<dyn Fn(Viewport) -> M>>,
    content_size: Size,
    hitbox: Option<Hitbox>,
    bars: Vec<(Bar, Hitbox)>,
}

impl<M> Scrollable<'_, M> {
    pub fn id(mut self, id: impl Into<Id>) -> Self {
        self.id = Some(id.into());
        self
    }

    pub fn width(mut self, w: impl Into<Length>) -> Self {
        self.width = w.into();
        self
    }

    pub fn height(mut self, h: impl Into<Length>) -> Self {
        self.height = h.into();
        self
    }

    pub fn direction(mut self, d: impl Into<Direction>) -> Self {
        self.direction = d.into();
        self
    }

    /// Starts at the bottom and stays there as the content grows.
    pub fn anchor_bottom(mut self) -> Self {
        self.anchor_end = true;
        self
    }

    /// Called when the offset changes, by the user or because the content
    /// or the room for it did.
    pub fn on_scroll(mut self, f: impl Fn(Viewport) -> M + 'static) -> Self {
        self.on_scroll = Some(Rc::new(f));
        self
    }
}

impl<M: 'static> Widget<M> for Scrollable<'_, M> {
    fn size(&self) -> Size<Length> {
        Size::new(self.width, self.height)
    }

    fn layout(&mut self, cx: &mut LayoutCx, limits: &Limits) -> Size {
        let limits = limits.width(self.width).height(self.height);
        let (x, y) = (
            self.direction.horizontal().is_some(),
            self.direction.vertical().is_some(),
        );
        let room = |free: bool, max: f32| if free { f32::INFINITY } else { max };
        self.content_size = self.content.layout(
            cx,
            0,
            &Limits::with_compression(
                limits.min,
                Size::new(room(x, limits.max.width), room(y, limits.max.height)),
                Size::new(x, y),
            ),
        );
        let size = limits.resolve(self.width, self.height, self.content_size);

        let state = cx.state(Position::default);
        let mut state = state.borrow_mut();
        state.anchor_end = self.anchor_end;
        state.range = Size::new(
            if x {
                (self.content_size.width - size.width).max(0.0)
            } else {
                0.0
            },
            if y {
                (self.content_size.height - size.height).max(0.0)
            } else {
                0.0
            },
        );
        if let Some(id) = &self.id {
            if let Some((to, _)) = cx.ui.wanted_scroll.borrow_mut().remove(id) {
                state.go(to);
            }
        }
        size
    }

    fn prepaint(&mut self, bounds: Rectangle, cx: &mut PaintCx<M>) {
        let state = *cx.state(Position::default).borrow();
        let offset = state.offset();
        // Whole device pixels, so text and pictures stay sharp.
        let snap = |v: f32| f32::from(cx.window.pixel_snap(gpui::px(v)));
        let origin = Point::new(snap(bounds.x - offset.x), snap(bounds.y - offset.y));
        self.hitbox = Some(cx.hitbox(bounds));
        let content = &mut self.content;
        cx.clipped(bounds, |cx| content.prepaint(origin, cx));
        self.content.offset = Point::new(origin.x - bounds.x, origin.y - bounds.y);

        let bars = [
            self.direction.vertical().and_then(|b| {
                let content = self.content_size.height;
                Bar::new(true, b, bounds, content, offset.y, state.range.height)
            }),
            self.direction.horizontal().and_then(|b| {
                let content = self.content_size.width;
                Bar::new(false, b, bounds, content, offset.x, state.range.width)
            }),
        ];
        self.bars = bars
            .into_iter()
            .flatten()
            .map(|b| (b, cx.control_hitbox(b.track)))
            .collect();
    }

    fn paint(&mut self, bounds: Rectangle, cx: &mut PaintCx<M>) {
        let state = cx.state(Position::default);
        let hitbox = self.hitbox.take().expect("placed before it is painted");

        let notify: Rc<dyn Fn(&mut gpui::Window, &mut gpui::App)> = {
            let (state, sender) = (state.clone(), cx.sender.clone());
            let on_scroll = self.on_scroll.clone();
            Rc::new(move |window, app| {
                window.refresh();
                if let Some(f) = &on_scroll {
                    let offset = state.borrow().offset();
                    state.borrow_mut().told = Some(offset);
                    sender.send(f(Viewport { offset }), app);
                }
            })
        };
        if self.on_scroll.is_some() && state.borrow().has_news() {
            notify(cx.window, cx.app);
        }

        {
            let (ui, state, notify) = (Rc::clone(cx.ui), state.clone(), notify.clone());
            let sideways = self.direction.vertical().is_none();
            cx.window
                .on_mouse_event(move |e: &ScrollEvent, phase, window, app| {
                    if !phase.bubble() || !ui.over(&hitbox, window) {
                        return;
                    }
                    let mut by = match e.delta {
                        ScrollDelta::Pixels(p) => convert::from_point(p),
                        ScrollDelta::Lines(l) => {
                            let n = convert::notches(l);
                            Point::new(n.x * NOTCH, n.y * NOTCH)
                        }
                    };
                    // A plain wheel moves the only way there is; with ⇧ it
                    // moves sideways (macOS swaps the axes itself).
                    let swap = sideways || !cfg!(target_os = "macos") && e.modifiers.shift;
                    if swap && by.x == 0.0 {
                        by = Point::new(by.y, 0.0);
                    }
                    let moved = {
                        let mut s = state.borrow_mut();
                        let at = s.offset();
                        s.set(Point::new(at.x - by.x, at.y - by.y))
                    };
                    if moved {
                        notify(window, app);
                        capture(&ui, app);
                    }
                });
        }

        let content = &mut self.content;
        cx.clipped(bounds, |cx| {
            // `offset` already holds the scrolled place, from prepaint.
            let origin = Point::new(bounds.x + content.offset.x, bounds.y + content.offset.y);
            content.offset = Point::ORIGIN;
            content.paint(origin, cx);
        });

        let palette = cx.theme.palette();
        for (bar, hitbox) in self.bars.drain(..) {
            let dragged = matches!(state.borrow().dragging, Some(d) if d.vertical == bar.vertical);
            let over = cx.is_hovered(&hitbox);
            let color = if dragged || over {
                palette.primary
            } else {
                mix(palette.background, palette.text, 0.35)
            };
            paint_scroller(cx.window, bar.scroller, color);

            let (ui, s, n) = (Rc::clone(cx.ui), state.clone(), notify.clone());
            cx.window
                .on_mouse_event(move |e: &MouseDownEvent, phase, window, app| {
                    if !phase.bubble() || e.button != MouseButton::Left || !ui.over(&hitbox, window)
                    {
                        return;
                    }
                    let p = convert::from_point(e.position);
                    let grab = bar.grab(p);
                    s.borrow_mut().dragging = Some(Drag {
                        vertical: bar.vertical,
                        grab,
                    });
                    drag_to(&bar, p, grab, &s);
                    n(window, app);
                    capture(&ui, app);
                });
            let (ui, s, n) = (Rc::clone(cx.ui), state.clone(), notify.clone());
            cx.window
                .on_mouse_event(move |e: &MouseMoveEvent, phase, window, app| {
                    let drag = s.borrow().dragging;
                    let Some(drag) = drag.filter(|d| d.vertical == bar.vertical) else {
                        return;
                    };
                    if phase.capture() {
                        if drag_to(&bar, convert::from_point(e.position), drag.grab, &s) {
                            n(window, app);
                        }
                        capture(&ui, app);
                    }
                });
            let s = state.clone();
            cx.window
                .on_mouse_event(move |_: &MouseUpEvent, phase, window, _| {
                    if phase.capture() && s.borrow_mut().dragging.take().is_some() {
                        window.refresh();
                    }
                });
        }
    }
}

fn drag_to(bar: &Bar, p: Point, grab: f32, state: &RefCell<Position>) -> bool {
    let mut s = state.borrow_mut();
    let to = bar.offset_at(p, grab);
    let at = s.offset();
    s.set(if bar.vertical {
        Point::new(at.x, to)
    } else {
        Point::new(to, at.y)
    })
}

fn paint_scroller(window: &mut gpui::Window, bounds: Rectangle, color: Color) {
    paint_box(
        window,
        bounds,
        Some(color.into()),
        Border {
            radius: (bounds.width.min(bounds.height) / 2.0).into(),
            ..Border::default()
        },
        Shadow::default(),
    );
}

impl<'a, M: 'static> From<Scrollable<'a, M>> for Element<'a, M> {
    fn from(s: Scrollable<'a, M>) -> Self {
        Element::new(s)
    }
}

/// Scrolls up and down unless given another direction.
pub fn scrollable<'a, M: 'static>(content: impl Into<Element<'a, M>>) -> Scrollable<'a, M> {
    Scrollable {
        id: None,
        content: content.into(),
        width: Length::Shrink,
        height: Length::Shrink,
        direction: Direction::Vertical(Scrollbar::default()),
        anchor_end: false,
        on_scroll: None,
        content_size: Size::ZERO,
        hitbox: None,
        bars: Vec::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn position(range: f32, anchor_end: bool) -> Position {
        Position {
            range: Size::new(0.0, range),
            anchor_end,
            ..Position::default()
        }
    }

    #[test]
    fn a_place_moved_by_the_layout_is_news_and_told_once() {
        let mut p = position(100.0, false);
        p.set(Point::new(0.0, 90.0));
        p.told = Some(p.offset());
        assert!(!p.has_news());
        // More room, less to scroll.
        p.range.height = 40.0;
        assert!(p.has_news());
        p.told = Some(p.offset());
        assert!(!p.has_news());
        p.range.height = 0.0;
        assert!(!p.has_news(), "nothing to scroll");
    }

    #[test]
    fn scrolling_stops_at_the_ends() {
        let mut p = position(100.0, false);
        assert!(p.set(Point::new(0.0, 250.0)));
        assert_eq!(p.offset().y, 100.0);
        assert!(!p.set(Point::new(0.0, 300.0)));
        p.go(ScrollTo::Relative {
            x: None,
            y: Some(0.5),
        });
        assert_eq!(p.offset().y, 50.0);
        // The content got shorter: the offset follows.
        p.range.height = 20.0;
        assert_eq!(p.offset().y, 20.0);
    }

    /// The scroll-capture strip shows its newest rows as it grows.
    #[test]
    fn an_end_anchored_scrollable_stays_at_the_end() {
        let mut p = position(0.0, true);
        p.range.height = 80.0;
        assert_eq!(p.offset().y, 80.0);
        p.set(Point::new(0.0, 50.0));
        p.range.height = 100.0;
        assert_eq!(p.offset().y, 70.0);
    }

    #[test]
    fn dragging_the_scroller_to_the_end_shows_the_end() {
        let bounds = Rectangle::new(Point::new(0.0, 10.0), Size::new(100.0, 200.0));
        let bar = Bar::new(true, Scrollbar::new(), bounds, 800.0, 0.0, 600.0).expect("overflows");
        assert_eq!(bar.scroller.height, 50.0);
        let grab = bar.grab(Point::new(95.0, 20.0));
        assert_eq!(grab, 10.0);
        assert_eq!(bar.offset_at(Point::new(95.0, 20.0), grab), 0.0);
        assert_eq!(bar.offset_at(Point::new(95.0, 500.0), grab), 600.0);
        assert!(Bar::new(true, Scrollbar::new(), bounds, 100.0, 0.0, 0.0).is_none());
    }
}
