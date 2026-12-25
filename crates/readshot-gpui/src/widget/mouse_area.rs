//! Pointer events over any widget, and a cover that lets none through.

use std::rc::Rc;

use gpui::{Hitbox, HitboxBehavior, MouseButton, MouseDownEvent, MouseExitEvent, MouseMoveEvent};

use crate::convert;
use crate::element::{capture, Element, LayoutCx, PaintCx, Widget};
use crate::geometry::{Length, Rectangle, Size};
use crate::layout::Limits;
use crate::mouse::Interaction;

pub struct MouseArea<'a, M> {
    content: Element<'a, M>,
    on_press: Option<M>,
    on_double_click: Option<M>,
    on_enter: Option<M>,
    on_exit: Option<M>,
    interaction: Interaction,
    hitbox: Option<Hitbox>,
}

impl<M> MouseArea<'_, M> {
    pub fn on_press(mut self, m: M) -> Self {
        self.on_press = Some(m);
        self
    }

    pub fn on_double_click(mut self, m: M) -> Self {
        self.on_double_click = Some(m);
        self
    }

    pub fn on_enter(mut self, m: M) -> Self {
        self.on_enter = Some(m);
        self
    }

    pub fn on_exit(mut self, m: M) -> Self {
        self.on_exit = Some(m);
        self
    }

    pub fn interaction(mut self, i: Interaction) -> Self {
        self.interaction = i;
        self
    }
}

impl<M: Clone + 'static> Widget<M> for MouseArea<'_, M> {
    fn size(&self) -> Size<Length> {
        self.content.wish()
    }

    fn layout(&mut self, cx: &mut LayoutCx, limits: &Limits) -> Size {
        self.content.layout(cx, 0, limits)
    }

    fn prepaint(&mut self, bounds: Rectangle, cx: &mut PaintCx<M>) {
        let presses = self.on_press.is_some() || self.on_double_click.is_some();
        self.hitbox = Some(if presses || self.interaction != Interaction::None {
            cx.control_hitbox(bounds)
        } else {
            cx.hitbox(bounds)
        });
        self.content.prepaint(bounds.position(), cx);
    }

    fn paint(&mut self, bounds: Rectangle, cx: &mut PaintCx<M>) {
        let hitbox = self.hitbox.take().expect("placed before it is painted");
        cx.cursor(self.interaction, &hitbox);

        if self.on_press.is_some() || self.on_double_click.is_some() {
            let (press, double) = (self.on_press.clone(), self.on_double_click.clone());
            let (ui, sender, hitbox) = (Rc::clone(cx.ui), cx.sender.clone(), hitbox.clone());
            cx.window
                .on_mouse_event(move |e: &MouseDownEvent, phase, window, app| {
                    if !phase.bubble() || e.button != MouseButton::Left || !ui.over(&hitbox, window)
                    {
                        return;
                    }
                    if let Some(m) = &press {
                        sender.send(m.clone(), app);
                    }
                    if let (Some(m), true) = (&double, e.click_count == 2) {
                        sender.send(m.clone(), app);
                    }
                    capture(&ui, app);
                });
        }

        if self.on_enter.is_some() || self.on_exit.is_some() {
            let over = cx.state(|| false);
            let (enter, exit, sender) = (
                self.on_enter.clone(),
                self.on_exit.clone(),
                cx.sender.clone(),
            );
            let moved = Rc::new(move |now: bool, app: &mut gpui::App| {
                if std::mem::replace(&mut *over.borrow_mut(), now) == now {
                    return;
                }
                if let Some(m) = if now { &enter } else { &exit } {
                    sender.send(m.clone(), app);
                }
            });
            // Scrolling and layout move things under a pointer at rest.
            moved(cx.ui.over(&hitbox, cx.window), cx.app);
            // The capture phase, so a widget that uses the move can't
            // hide it from this one.
            let on_leave = Rc::clone(&moved);
            let ui = Rc::clone(cx.ui);
            cx.window
                .on_mouse_event(move |_: &MouseMoveEvent, phase, window, app| {
                    if phase.capture() {
                        moved(ui.over(&hitbox, window), app);
                    }
                });
            cx.window
                .on_mouse_event(move |_: &MouseExitEvent, phase, _, app| {
                    if phase.capture() {
                        on_leave(false, app);
                    }
                });
        }

        // After its own listeners: GPUI asks the last one first, and what
        // is inside goes before the area around it.
        self.content.paint(bounds.position(), cx);
    }
}

impl<'a, M: Clone + 'static> From<MouseArea<'a, M>> for Element<'a, M> {
    fn from(a: MouseArea<'a, M>) -> Self {
        Element::new(a)
    }
}

pub fn mouse_area<'a, M: 'static>(content: impl Into<Element<'a, M>>) -> MouseArea<'a, M> {
    MouseArea {
        content: content.into(),
        on_press: None,
        on_double_click: None,
        on_enter: None,
        on_exit: None,
        interaction: Interaction::None,
        hitbox: None,
    }
}

struct Opaque<'a, M>(Element<'a, M>);

impl<M: 'static> Widget<M> for Opaque<'_, M> {
    fn size(&self) -> Size<Length> {
        self.0.wish()
    }

    fn layout(&mut self, cx: &mut LayoutCx, limits: &Limits) -> Size {
        self.0.layout(cx, 0, limits)
    }

    fn prepaint(&mut self, bounds: Rectangle, cx: &mut PaintCx<M>) {
        let hitbox = cx
            .window
            .insert_hitbox(convert::bounds(bounds), HitboxBehavior::BlockMouse);
        cx.ui.controls.borrow_mut().push(hitbox);
        self.0.prepaint(bounds.position(), cx);
    }

    fn paint(&mut self, bounds: Rectangle, cx: &mut PaintCx<M>) {
        self.0.paint(bounds.position(), cx);
    }
}

/// Keeps the pointer from everything behind `content`.
pub fn opaque<'a, M: 'static>(content: impl Into<Element<'a, M>>) -> Element<'a, M> {
    Element::new(Opaque(content.into()))
}
