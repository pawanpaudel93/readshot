//! On/off controls with a label: a switch and a checkbox.

use std::rc::Rc;

use gpui::{MouseButton, MouseDownEvent};

use super::container::paint_box;
use super::text::{paint_lines, Alignment, IntoText, Paragraph};
use super::{canvas, mix};
use crate::element::{capture, Element, LayoutCx, PaintCx, Widget};
use crate::geometry::{Border, Color, Font, Length, Pixels, Point, Rectangle, Shadow, Size};
use crate::layout::Limits;
use crate::mouse::Interaction;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Kind {
    Switch,
    Checkbox,
}

pub struct Toggle<M> {
    kind: Kind,
    on: bool,
    size: f32,
    spacing: f32,
    label: Option<Paragraph>,
    label_size: Size,
    on_toggle: Option<Rc<dyn Fn(bool) -> M>>,
    hitbox: Option<gpui::Hitbox>,
}

impl<M> Toggle<M> {
    fn new(kind: Kind, on: bool) -> Self {
        Self {
            kind,
            on,
            size: 16.0,
            spacing: 8.0,
            label: None,
            label_size: Size::ZERO,
            on_toggle: None,
            hitbox: None,
        }
    }

    pub fn label(mut self, label: impl IntoText) -> Self {
        let size = self.label.map_or(16.0, |l| l.size);
        self.label = Some(Paragraph::plain(label.into_text(), Font::DEFAULT, size));
        self
    }

    pub fn text_size(mut self, s: impl Into<Pixels>) -> Self {
        let size = s.into().0;
        self.label
            .get_or_insert_with(|| Paragraph::plain("", Font::DEFAULT, size))
            .size = size;
        self
    }

    /// The height of the switch or box.
    pub fn size(mut self, s: impl Into<Pixels>) -> Self {
        self.size = s.into().0;
        self
    }

    pub fn spacing(mut self, s: impl Into<Pixels>) -> Self {
        self.spacing = s.into().0;
        self
    }

    /// Without this the control is disabled.
    pub fn on_toggle(mut self, f: impl Fn(bool) -> M + 'static) -> Self {
        self.on_toggle = Some(Rc::new(f));
        self
    }

    pub fn on_toggle_maybe(mut self, f: Option<impl Fn(bool) -> M + 'static>) -> Self {
        self.on_toggle = f.map(|f| Rc::new(f) as _);
        self
    }

    fn mark_size(&self) -> Size {
        match self.kind {
            Kind::Switch => Size::new(self.size * 2.0, self.size),
            Kind::Checkbox => Size::new(self.size, self.size),
        }
    }
}

impl<M: 'static> Widget<M> for Toggle<M> {
    fn size(&self) -> Size<Length> {
        Size::new(Length::Shrink, Length::Shrink)
    }

    fn layout(&mut self, cx: &mut LayoutCx, limits: &Limits) -> Size {
        let mark = self.mark_size();
        let Some(label) = &mut self.label else {
            return mark;
        };
        let start = mark.width + self.spacing;
        label.wrap = limits
            .max
            .width
            .is_finite()
            .then_some((limits.max.width - start).max(1.0));
        self.label_size = cx.text.measure(label);
        Size::new(
            start + self.label_size.width,
            mark.height.max(self.label_size.height),
        )
    }

    fn prepaint(&mut self, bounds: Rectangle, cx: &mut PaintCx<M>) {
        self.hitbox = Some(if self.on_toggle.is_some() {
            cx.control_hitbox(bounds)
        } else {
            cx.hitbox(bounds)
        });
    }

    fn paint(&mut self, bounds: Rectangle, cx: &mut PaintCx<M>) {
        let hitbox = self.hitbox.take().expect("placed before it is painted");
        let enabled = self.on_toggle.is_some();
        let over = enabled && cx.is_hovered(&hitbox);
        let mark = self.mark_size();
        let mark = Rectangle::new(
            Point::new(bounds.x, bounds.center_y() - mark.height / 2.0),
            mark,
        );
        self.paint_mark(mark, enabled, over, cx);

        if let Some(label) = &self.label {
            let color = if enabled {
                cx.text_color
            } else {
                cx.text_color.scale_alpha(0.5)
            };
            let lines = label.shape(color, cx.window);
            let at = Point::new(
                mark.x + mark.width + self.spacing,
                bounds.center_y() - self.label_size.height / 2.0,
            );
            paint_lines(
                &lines,
                Rectangle::new(at, self.label_size),
                label.line_height(),
                Alignment::Left,
                cx.window,
                cx.app,
            );
        }

        if let Some(f) = self.on_toggle.clone() {
            cx.cursor(Interaction::Pointer, &hitbox);
            let (ui, sender, next) = (Rc::clone(cx.ui), cx.sender.clone(), !self.on);
            cx.window
                .on_mouse_event(move |e: &MouseDownEvent, phase, window, app| {
                    if phase.bubble() && e.button == MouseButton::Left && ui.over(&hitbox, window) {
                        sender.send(f(next), app);
                        capture(&ui, app);
                    }
                });
        }
    }
}

impl<M: 'static> Toggle<M> {
    fn paint_mark(&self, b: Rectangle, enabled: bool, over: bool, cx: &mut PaintCx<M>) {
        let p = cx.theme.palette();
        let fade = if enabled { 1.0 } else { 0.5 };
        let round = |radius: f32| Border {
            radius: radius.into(),
            ..Border::default()
        };
        match self.kind {
            Kind::Switch => {
                let track = if self.on {
                    p.primary
                } else {
                    mix(p.background, p.text, if over { 0.42 } else { 0.35 })
                };
                paint_box(
                    cx.window,
                    b,
                    Some(track.scale_alpha(fade).into()),
                    round(b.height / 2.0),
                    Shadow::default(),
                );
                let gap = (b.height * 0.1).max(1.0);
                let knob = b.height - gap * 2.0;
                let x = if self.on {
                    b.x + b.width - gap - knob
                } else {
                    b.x + gap
                };
                paint_box(
                    cx.window,
                    Rectangle::new(Point::new(x, b.y + gap), Size::new(knob, knob)),
                    Some(Color::WHITE.scale_alpha(fade).into()),
                    round(knob / 2.0),
                    Shadow::default(),
                );
            }
            Kind::Checkbox => {
                let edge = mix(p.background, p.text, if over { 0.7 } else { 0.5 });
                paint_box(
                    cx.window,
                    b,
                    Some(
                        if self.on { p.primary } else { p.background }
                            .scale_alpha(fade)
                            .into(),
                    ),
                    Border {
                        color: if self.on { p.primary } else { edge }.scale_alpha(fade),
                        width: 1.0,
                        radius: 3.0.into(),
                    },
                    Shadow::default(),
                );
                if self.on {
                    let at = |x: f32, y: f32| Point::new(b.width * x, b.height * y);
                    let mut frame = canvas::Frame::new(b.size());
                    frame.stroke(
                        &canvas::Path::new(|c| {
                            c.move_to(at(0.24, 0.52));
                            c.line_to(at(0.43, 0.70));
                            c.line_to(at(0.76, 0.32));
                        }),
                        canvas::Stroke::default()
                            .with_color(Color::WHITE)
                            .with_width((b.width * 0.12).max(1.5))
                            .with_line_cap(canvas::LineCap::Round)
                            .with_line_join(canvas::LineJoin::Round),
                    );
                    frame.into_geometry().paint(b.position(), cx.window, cx.app);
                }
            }
        }
    }
}

impl<'a, M: 'static> From<Toggle<M>> for Element<'a, M> {
    fn from(t: Toggle<M>) -> Self {
        Element::new(t)
    }
}

pub fn toggler<M>(on: bool) -> Toggle<M> {
    Toggle::new(Kind::Switch, on)
}

pub fn checkbox<M>(on: bool) -> Toggle<M> {
    Toggle::new(Kind::Checkbox, on)
}
