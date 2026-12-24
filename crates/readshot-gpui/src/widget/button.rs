//! A button: runs its message when the press ends on it.

use std::rc::Rc;

use gpui::{MouseButton, MouseDownEvent, MouseUpEvent};

use super::container::paint_box;
use crate::element::{capture, Element, LayoutCx, PaintCx, Widget};
use crate::geometry::{Background, Border, Color, Length, Padding, Point, Rectangle, Shadow, Size};
use crate::layout::{expand, fit_padding, Limits};
use crate::mouse::Interaction;
use crate::theme::Theme;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Status {
    Active,
    Hovered,
    Pressed,
    Disabled,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Style {
    pub background: Option<Background>,
    pub text_color: Color,
    pub border: Border,
    pub shadow: Shadow,
}

impl Default for Style {
    fn default() -> Self {
        Self {
            background: None,
            text_color: Color::BLACK,
            border: Border::default(),
            shadow: Shadow::default(),
        }
    }
}

type StyleFn<'a> = Box<dyn Fn(&Theme, Status) -> Style + 'a>;

pub struct Button<'a, M> {
    content: Element<'a, M>,
    on_press: Option<M>,
    width: Length,
    height: Length,
    padding: Padding,
    clip: bool,
    style: StyleFn<'a>,
    hitbox: Option<gpui::Hitbox>,
}

fn default_style(theme: &Theme, status: Status) -> Style {
    let p = theme.palette();
    let fade = match status {
        Status::Active | Status::Pressed => 1.0,
        Status::Hovered => 0.9,
        Status::Disabled => 0.5,
    };
    Style {
        background: Some(p.primary.scale_alpha(fade).into()),
        text_color: Color::WHITE.scale_alpha(fade),
        ..Style::default()
    }
}

impl<'a, M: 'static> Button<'a, M> {
    pub fn new(content: impl Into<Element<'a, M>>) -> Self {
        let content = content.into();
        let wish = content.wish();
        let fluid = |l: Length| {
            if l.is_fill() {
                Length::Fill
            } else {
                Length::Shrink
            }
        };
        Self {
            width: fluid(wish.width),
            height: fluid(wish.height),
            content,
            on_press: None,
            padding: Padding {
                top: 5.0,
                bottom: 5.0,
                right: 10.0,
                left: 10.0,
            },
            clip: false,
            style: Box::new(default_style),
            hitbox: None,
        }
    }

    /// Without a message the button is disabled.
    pub fn on_press(mut self, m: M) -> Self {
        self.on_press = Some(m);
        self
    }

    pub fn on_press_maybe(mut self, m: Option<M>) -> Self {
        self.on_press = m;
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

    pub fn padding(mut self, p: impl Into<Padding>) -> Self {
        self.padding = p.into();
        self
    }

    pub fn clip(mut self, clip: bool) -> Self {
        self.clip = clip;
        self
    }

    pub fn style(mut self, f: impl Fn(&Theme, Status) -> Style + 'a) -> Self {
        self.style = Box::new(f);
        self
    }
}

impl<M: Clone + 'static> Widget<M> for Button<'_, M> {
    fn size(&self) -> Size<Length> {
        Size::new(self.width, self.height)
    }

    fn layout(&mut self, cx: &mut LayoutCx, limits: &Limits) -> Size {
        let limits = limits.width(self.width).height(self.height);
        let content = self.content.layout(cx, 0, &limits.shrink(self.padding));
        let padding = fit_padding(self.padding, content, limits.max);
        self.content.offset = Point::new(padding.left, padding.top);
        expand(
            limits
                .shrink(padding)
                .resolve(self.width, self.height, content),
            padding,
        )
    }

    fn prepaint(&mut self, bounds: Rectangle, cx: &mut PaintCx<M>) {
        self.hitbox = Some(if self.on_press.is_some() {
            cx.control_hitbox(bounds)
        } else {
            cx.hitbox(bounds)
        });
        self.content.prepaint(bounds.position(), cx);
    }

    fn paint(&mut self, bounds: Rectangle, cx: &mut PaintCx<M>) {
        let pressed = cx.state(|| false);
        let hitbox = self.hitbox.take().expect("placed before it is painted");
        let over = cx.is_hovered(&hitbox);
        let status = match (&self.on_press, over) {
            (None, _) => Status::Disabled,
            (Some(_), true) if *pressed.borrow() => Status::Pressed,
            (Some(_), true) => Status::Hovered,
            (Some(_), false) => Status::Active,
        };
        let style = (self.style)(cx.theme, status);
        paint_box(
            cx.window,
            bounds,
            style.background,
            style.border,
            style.shadow,
        );

        if let Some(message) = self.on_press.clone() {
            cx.cursor(Interaction::Pointer, &hitbox);
            let down = pressed.clone();
            let (ui, target) = (Rc::clone(cx.ui), hitbox.clone());
            cx.window
                .on_mouse_event(move |e: &MouseDownEvent, phase, window, app| {
                    if phase.bubble() && e.button == MouseButton::Left && ui.over(&target, window) {
                        *down.borrow_mut() = true;
                        window.refresh();
                        capture(&ui, app);
                    }
                });
            let (ui, sender) = (Rc::clone(cx.ui), cx.sender.clone());
            cx.window
                .on_mouse_event(move |e: &MouseUpEvent, phase, window, app| {
                    if e.button != MouseButton::Left || !*pressed.borrow() {
                        return;
                    }
                    // Ended anywhere, the press is over; only here it counts.
                    if phase.capture() {
                        if !ui.over(&hitbox, window) {
                            *pressed.borrow_mut() = false;
                            window.refresh();
                        }
                    } else if ui.over(&hitbox, window) {
                        *pressed.borrow_mut() = false;
                        window.refresh();
                        sender.send(message.clone(), app);
                        capture(&ui, app);
                    }
                });
        }

        let content = &mut self.content;
        cx.with_text_color(Some(style.text_color), |cx| {
            if self.clip {
                cx.clipped(bounds, |cx| content.paint(bounds.position(), cx));
            } else {
                content.paint(bounds.position(), cx);
            }
        });
    }
}

impl<'a, M: Clone + 'static> From<Button<'a, M>> for Element<'a, M> {
    fn from(b: Button<'a, M>) -> Self {
        Element::new(b)
    }
}

pub fn button<'a, M: 'static>(content: impl Into<Element<'a, M>>) -> Button<'a, M> {
    Button::new(content)
}
