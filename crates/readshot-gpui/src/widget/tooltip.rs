//! A label shown next to a widget the pointer rests on.

use std::cell::Cell;
use std::rc::Rc;
use std::time::{Duration, Instant};

use gpui::{MouseDownEvent, MouseMoveEvent};

use crate::element::{Element, LayoutCx, Overlay, OverlayCx, PaintCx, Sender, Widget};
use crate::geometry::{Length, Pixels, Point, Rectangle, Size};
use crate::layout::Limits;
use crate::widget::text::WindowText;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum Position {
    #[default]
    Top,
    Bottom,
    Left,
    Right,
}

pub struct Tooltip<'a, M> {
    content: Element<'a, M>,
    tip: Option<Element<'static, M>>,
    position: Position,
    gap: f32,
    delay: Duration,
    hitbox: Option<gpui::Hitbox>,
}

impl<M> Tooltip<'_, M> {
    pub fn gap(mut self, gap: impl Into<Pixels>) -> Self {
        self.gap = gap.into().0;
        self
    }

    pub fn delay(mut self, delay: Duration) -> Self {
        self.delay = delay;
        self
    }
}

/// Between a tip's edge and what it says, which the gap comes on top of.
const PADDING: f32 = 5.0;

/// When the pointer came to rest on the widget.
#[derive(Default)]
struct Resting(Cell<Option<Instant>>);

impl<M: 'static> Widget<M> for Tooltip<'_, M> {
    fn size(&self) -> Size<Length> {
        self.content.wish()
    }

    fn layout(&mut self, cx: &mut LayoutCx, limits: &Limits) -> Size {
        self.content.layout(cx, 0, limits)
    }

    fn prepaint(&mut self, bounds: Rectangle, cx: &mut PaintCx<M>) {
        let resting = cx.state(Resting::default);
        self.hitbox = Some(cx.hitbox(bounds));
        let since = resting.borrow().0.get();
        if since.is_some_and(|t| t.elapsed() >= self.delay) {
            if let Some(tip) = self.tip.take() {
                cx.overlays.push(Box::new(Tip {
                    content: tip,
                    around: bounds,
                    position: self.position,
                    gap: self.gap,
                    key: cx.key,
                    sender: cx.sender.clone(),
                    at: Point::ORIGIN,
                }));
            }
        }
        self.content.prepaint(bounds.position(), cx);
    }

    fn paint(&mut self, bounds: Rectangle, cx: &mut PaintCx<M>) {
        let resting = cx.state(Resting::default);
        let hitbox = self.hitbox.take().expect("placed before it is painted");
        let (ui, delay) = (Rc::clone(cx.ui), self.delay);
        // Something opened over the widget while the pointer rested.
        if resting.borrow().0.get().is_some() && !ui.over(&hitbox, cx.window) {
            resting.borrow().0.set(None);
            cx.window.on_next_frame(|window, _| window.refresh());
        }
        let pressed = resting.clone();
        cx.window
            .on_mouse_event(move |_: &MouseDownEvent, phase, window, _| {
                // The tip has done its job, and may cover what opens.
                if phase.capture() && pressed.borrow().0.take().is_some() {
                    window.refresh();
                }
            });
        cx.window
            .on_mouse_event(move |_: &MouseMoveEvent, phase, window, app| {
                if !phase.capture() {
                    return;
                }
                let resting = resting.borrow();
                match (ui.over(&hitbox, window), resting.0.get()) {
                    (true, None) => {
                        let since = Instant::now();
                        resting.0.set(Some(since));
                        window
                            .spawn(app, async move |cx| {
                                // A timer may wake a little early.
                                while let Some(left) = delay
                                    .checked_sub(since.elapsed())
                                    .filter(|left| !left.is_zero())
                                {
                                    cx.background_executor().timer(left).await;
                                }
                                // The window may be gone by now.
                                let _ = cx.update(|window, _| window.refresh());
                            })
                            .detach();
                    }
                    (false, Some(_)) => {
                        resting.0.set(None);
                        window.refresh();
                    }
                    _ => {}
                }
            });
        self.content.paint(bounds.position(), cx);
    }
}

struct Tip<M> {
    content: Element<'static, M>,
    around: Rectangle,
    position: Position,
    gap: f32,
    key: u64,
    sender: Sender<M>,
    at: Point,
}

/// Next to `around` on the side asked for, moved to stay in the window.
fn place(around: Rectangle, tip: Size, side: Position, gap: f32, viewport: Size) -> Point {
    let middle = Point::new(
        around.center_x() - tip.width / 2.0,
        around.center_y() - tip.height / 2.0,
    );
    let p = match side {
        Position::Top => Point::new(middle.x, around.y - gap - tip.height),
        Position::Bottom => Point::new(middle.x, around.y + around.height + gap),
        Position::Left => Point::new(around.x - gap - tip.width, middle.y),
        Position::Right => Point::new(around.x + around.width + gap, middle.y),
    };
    Point::new(
        p.x.min(viewport.width - tip.width).max(0.0),
        p.y.min(viewport.height - tip.height).max(0.0),
    )
}

impl<M: 'static> Tip<M> {
    fn paint_cx<R>(
        &mut self,
        cx: &mut OverlayCx,
        f: impl FnOnce(&mut Element<'static, M>, Point, &mut PaintCx<M>) -> R,
    ) -> R {
        f(
            &mut self.content,
            self.at,
            &mut PaintCx {
                window: cx.window,
                app: cx.app,
                ui: cx.ui,
                theme: cx.theme,
                text_color: cx.theme.palette().text,
                sender: self.sender.clone(),
                overlays: &mut Vec::new(),
                key: self.key,
            },
        )
    }
}

impl<M: 'static> Overlay for Tip<M> {
    fn prepaint(&mut self, cx: &mut OverlayCx) {
        let size = self.content.layout(
            &mut LayoutCx {
                ui: cx.ui,
                text: &mut WindowText(cx.window),
                key: self.key,
            },
            usize::MAX,
            &Limits::with_compression(Size::ZERO, cx.viewport, Size::new(true, true)),
        );
        self.at = place(
            self.around,
            size,
            self.position,
            self.gap + PADDING,
            cx.viewport,
        );
        self.paint_cx(cx, |c, at, cx| c.prepaint(at, cx));
    }

    fn paint(&mut self, cx: &mut OverlayCx) {
        self.paint_cx(cx, |c, at, cx| c.paint(at, cx));
    }
}

impl<'a, M: 'static> From<Tooltip<'a, M>> for Element<'a, M> {
    fn from(t: Tooltip<'a, M>) -> Self {
        Element::new(t)
    }
}

pub fn tooltip<'a, M: 'static>(
    content: impl Into<Element<'a, M>>,
    tip: impl Into<Element<'static, M>>,
    position: Position,
) -> Tooltip<'a, M> {
    Tooltip {
        content: content.into(),
        tip: Some(tip.into()),
        position,
        gap: 0.0,
        delay: Duration::ZERO,
        hitbox: None,
    }
}

impl<'a, M: 'static> Tooltip<'a, M> {
    pub fn new(
        content: impl Into<Element<'a, M>>,
        tip: impl Into<Element<'static, M>>,
        position: Position,
    ) -> Self {
        tooltip(content, tip, position)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_tip_stays_inside_the_window() {
        let window = Size::new(200.0, 100.0);
        let button = Rectangle::new(Point::new(180.0, 0.0), Size::new(20.0, 20.0));
        let tip = Size::new(60.0, 20.0);
        assert_eq!(
            place(button, tip, Position::Bottom, 4.0, window),
            Point::new(140.0, 24.0)
        );
        assert_eq!(
            place(button, tip, Position::Top, 4.0, window),
            Point::new(140.0, 0.0)
        );
    }
}
