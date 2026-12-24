//! A value picked along a rail.

use std::ops::RangeInclusive;
use std::rc::Rc;

use gpui::{MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, ScrollDelta, ScrollEvent};

use super::container::paint_box;
use super::mix;
use crate::convert;
use crate::element::{capture, Element, LayoutCx, PaintCx, Widget};
use crate::geometry::{Border, Color, Length, Point, Rectangle, Shadow, Size};
use crate::keyboard::{self, key::Named, Key};
use crate::layout::Limits;
use crate::mouse::Interaction;

const HEIGHT: f32 = 16.0;
const HANDLE: f32 = 7.0;
const RAIL: f32 = 4.0;

/// A number a slider can pick.
pub trait Number: Copy + PartialEq + 'static {
    fn to_f64(self) -> f64;
    fn from_f64(v: f64) -> Self;
}

macro_rules! number {
    ($($t:ty),*) => {
        $(impl Number for $t {
            fn to_f64(self) -> f64 {
                f64::from(self)
            }
            fn from_f64(v: f64) -> Self {
                // Saturates, and rounds a whole-number type.
                (if (0.5f64 as $t) as f64 == 0.0 { v.round() } else { v }) as $t
            }
        })*
    };
}

number!(f32, u8, u16, u32, i32);

/// The value at `share` of the way along, on a step.
fn value_at<T: Number>(range: &RangeInclusive<T>, step: T, share: f32) -> T {
    let (lo, hi) = (range.start().to_f64(), range.end().to_f64());
    if share >= 1.0 {
        return *range.end();
    }
    let raw = lo + (hi - lo) * f64::from(share.max(0.0));
    let step = step.to_f64();
    let v = if step > 0.0 {
        lo + ((raw - lo) / step).round() * step
    } else {
        raw
    };
    T::from_f64(v.clamp(lo.min(hi), hi.max(lo)))
}

/// Where `value` is along `range`, 0 to 1.
fn share_of<T: Number>(range: &RangeInclusive<T>, value: T) -> f32 {
    let (lo, hi) = (range.start().to_f64(), range.end().to_f64());
    if hi <= lo {
        return 0.0;
    }
    ((value.to_f64() - lo) / (hi - lo)).clamp(0.0, 1.0) as f32
}

pub struct Slider<T, M> {
    range: RangeInclusive<T>,
    value: T,
    step: T,
    on_change: Rc<dyn Fn(T) -> M>,
    on_release: Option<M>,
    width: Length,
    hitbox: Option<gpui::Hitbox>,
}

impl<T, M> Slider<T, M> {
    pub fn step(mut self, step: impl Into<T>) -> Self {
        self.step = step.into();
        self
    }

    /// Sent when a drag ends.
    pub fn on_release(mut self, m: M) -> Self {
        self.on_release = Some(m);
        self
    }

    pub fn width(mut self, w: impl Into<Length>) -> Self {
        self.width = w.into();
        self
    }
}

impl<T: Number, M: Clone + 'static> Widget<M> for Slider<T, M> {
    fn size(&self) -> Size<Length> {
        Size::new(self.width, Length::Shrink)
    }

    fn layout(&mut self, _: &mut LayoutCx, limits: &Limits) -> Size {
        limits
            .width(self.width)
            .resolve(self.width, Length::Fixed(HEIGHT), Size::new(0.0, HEIGHT))
    }

    fn prepaint(&mut self, bounds: Rectangle, cx: &mut PaintCx<M>) {
        self.hitbox = Some(cx.control_hitbox(bounds));
    }

    fn paint(&mut self, b: Rectangle, cx: &mut PaintCx<M>) {
        // The value last sent, while a drag is on.
        let drag = cx.state(|| None::<T>);
        let hitbox = self.hitbox.take().expect("placed before it is painted");
        let dragging = drag.borrow().is_some();
        let over = cx.is_hovered(&hitbox);
        cx.cursor(
            if dragging {
                Interaction::Grabbing
            } else {
                Interaction::Grab
            },
            &hitbox,
        );

        let p = cx.theme.palette();
        let accent = if over || dragging {
            mix(p.primary, p.text, 0.15)
        } else {
            p.primary
        };
        let travel = (b.width - HANDLE * 2.0).max(0.0);
        let center = b.x + HANDLE + travel * share_of(&self.range, self.value);
        let rail = |x: f32, width: f32| {
            Rectangle::new(
                Point::new(x, b.center_y() - RAIL / 2.0),
                Size::new(width, RAIL),
            )
        };
        let mut fill = |r: Rectangle, color: Color| {
            paint_box(
                cx.window,
                r,
                Some(color.into()),
                Border {
                    radius: (r.height / 2.0).into(),
                    ..Border::default()
                },
                Shadow::default(),
            );
        };
        fill(rail(b.x, b.width), mix(p.background, p.text, 0.25));
        fill(rail(b.x, center - b.x), accent);
        fill(
            Rectangle::new(
                Point::new(center - HANDLE, b.center_y() - HANDLE),
                Size::new(HANDLE * 2.0, HANDLE * 2.0),
            ),
            accent,
        );

        let (range, step, on_change) = (self.range.clone(), self.step, self.on_change.clone());
        let (sender, last) = (cx.sender.clone(), drag.clone());
        let current = self.value;
        let pick = Rc::new(move |x: f32, app: &mut gpui::App| {
            let share = (x - b.x - HANDLE) / travel.max(f32::EPSILON);
            let value = value_at(&range, step, share);
            let before = last.borrow_mut().replace(value).unwrap_or(current);
            if value != before {
                sender.send(on_change(value), app);
            }
        });

        // Under the pointer, Ctrl or ⌘ with the wheel and the up and down
        // keys move it one step.
        let nudge = {
            let (range, step, on_change) = (self.range.clone(), self.step, self.on_change.clone());
            let (sender, ui, hitbox) = (cx.sender.clone(), Rc::clone(cx.ui), hitbox.clone());
            // Several steps may come before the next frame.
            let latest = std::cell::Cell::new(current);
            Rc::new(
                move |up: bool, window: &gpui::Window, app: &mut gpui::App| {
                    let over = ui.over(&hitbox, window);
                    if over {
                        let value = nudged(&range, step, latest.get(), up);
                        if latest.replace(value) != value {
                            sender.send(on_change(value), app);
                        }
                    }
                    over
                },
            )
        };
        let (ui, by_wheel) = (Rc::clone(cx.ui), nudge.clone());
        cx.window
            .on_mouse_event(move |e: &ScrollEvent, phase, window, app| {
                let up = match e.delta {
                    ScrollDelta::Lines(l) => l.y,
                    ScrollDelta::Pixels(p) => f32::from(p.y),
                };
                if phase.bubble()
                    && (e.modifiers.control || e.modifiers.platform)
                    && up != 0.0
                    && by_wheel(up > 0.0, window, app)
                {
                    capture(&ui, app);
                }
            });
        cx.ui
            .key_handlers
            .borrow_mut()
            .push(Rc::new(move |e, window, app| match e {
                keyboard::Event::KeyPressed {
                    key: Key::Named(k @ (Named::ArrowUp | Named::ArrowDown)),
                    ..
                } => nudge(*k == Named::ArrowUp, window, app),
                _ => false,
            }));

        let (ui, on_down) = (Rc::clone(cx.ui), pick.clone());
        cx.window
            .on_mouse_event(move |e: &MouseDownEvent, phase, window, app| {
                if phase.bubble() && e.button == MouseButton::Left && ui.over(&hitbox, window) {
                    on_down(convert::from_point(e.position).x, app);
                    window.refresh();
                    capture(&ui, app);
                }
            });
        let (ui, held) = (Rc::clone(cx.ui), drag.clone());
        cx.window
            .on_mouse_event(move |e: &MouseMoveEvent, phase, _, app| {
                if phase.capture() && held.borrow().is_some() {
                    pick(convert::from_point(e.position).x, app);
                    capture(&ui, app);
                }
            });
        let (ui, sender, release) = (Rc::clone(cx.ui), cx.sender.clone(), self.on_release.clone());
        cx.window
            .on_mouse_event(move |e: &MouseUpEvent, phase, window, app| {
                if phase.capture()
                    && e.button == MouseButton::Left
                    && drag.borrow_mut().take().is_some()
                {
                    if let Some(m) = &release {
                        sender.send(m.clone(), app);
                    }
                    window.refresh();
                    capture(&ui, app);
                }
            });
    }
}

impl<'a, T: Number, M: Clone + 'static> From<Slider<T, M>> for Element<'a, M> {
    fn from(s: Slider<T, M>) -> Self {
        Element::new(s)
    }
}

/// The step above or below `value`.
fn nudged<T: Number>(range: &RangeInclusive<T>, step: T, value: T, up: bool) -> T {
    let step = step.to_f64();
    let steps = (value.to_f64() / step).round() + if up { 1.0 } else { -1.0 };
    let (start, end) = (range.start().to_f64(), range.end().to_f64());
    T::from_f64((steps * step).min(end).max(start))
}

pub fn slider<T: Number, M>(
    range: RangeInclusive<T>,
    value: T,
    on_change: impl Fn(T) -> M + 'static,
) -> Slider<T, M> {
    Slider {
        range,
        value,
        step: T::from_f64(1.0),
        on_change: Rc::new(on_change),
        on_release: None,
        width: Length::Fill,
        hitbox: None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_position_becomes_the_nearest_step() {
        assert_eq!(value_at(&(1.0f32..=26.0), 0.5, 0.0), 1.0);
        assert_eq!(value_at(&(0.0f32..=10.0), 0.5, 0.52), 5.0);
        assert_eq!(value_at(&(0u32..=200), 4, 0.515), 104);
        // The far end is always reachable, on a step or not.
        assert_eq!(value_at(&(0u32..=10), 4, 1.0), 10);
        assert_eq!(value_at(&(0u32..=10), 4, -3.0), 0);
    }

    #[test]
    fn a_nudge_stays_on_the_steps_and_in_the_range() {
        assert_eq!(nudged(&(0u32..=200), 4, 100, true), 104);
        assert_eq!(nudged(&(0u32..=200), 4, 0, false), 0);
        assert_eq!(nudged(&(1.0f32..=26.0), 0.5, 25.8, true), 26.0);
    }

    #[test]
    fn a_value_has_its_place_on_the_rail() {
        assert_eq!(share_of(&(0u32..=200), 50), 0.25);
        assert_eq!(share_of(&(5u32..=5), 5), 0.0);
    }
}
