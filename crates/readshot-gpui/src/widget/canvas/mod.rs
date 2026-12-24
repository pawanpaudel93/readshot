//! Free drawing with its own pointer and key handling.

mod draw;

use std::cell::RefCell;
use std::rc::Rc;

use gpui::{Hitbox, MouseDownEvent, MouseExitEvent, MouseMoveEvent, MouseUpEvent};

pub use draw::{
    fill, path, Cache, Fill, Frame, Geometry, LineCap, LineDash, LineJoin, Path, Stroke, Style,
    Text,
};

use crate::convert;
use crate::element::{capture, Element, LayoutCx, PaintCx, Sender, Ui, Widget};
use crate::event;
pub use crate::event::Event;
use crate::geometry::{Length, Rectangle, Size};
use crate::layout::Limits;
use crate::mouse::{self, Cursor, Interaction};
use crate::theme::Theme;

/// What a canvas does about an event.
#[derive(Debug)]
pub struct Action<M> {
    message: Option<M>,
    status: event::Status,
}

impl<M> Action<M> {
    /// Sends `message`; the window is drawn again after it.
    pub fn publish(message: M) -> Self {
        Self {
            message: Some(message),
            status: event::Status::Ignored,
        }
    }

    /// Draws the window again: the canvas's own state changed.
    pub fn request_redraw() -> Self {
        Self {
            message: None,
            status: event::Status::Ignored,
        }
    }

    pub fn capture() -> Self {
        Self::request_redraw().and_capture()
    }

    /// Keeps the event from everything behind the canvas.
    pub fn and_capture(self) -> Self {
        Self {
            status: event::Status::Captured,
            ..self
        }
    }

    pub fn into_inner(self) -> (Option<M>, event::Status) {
        (self.message, self.status)
    }
}

/// What a [`Canvas`] draws and how it reacts.
pub trait Program<M> {
    /// Kept between frames.
    type State: Default + 'static;

    fn update(
        &self,
        _state: &mut Self::State,
        _event: &Event,
        _bounds: Rectangle,
        _cursor: Cursor,
    ) -> Option<Action<M>> {
        None
    }

    fn draw(
        &self,
        state: &Self::State,
        theme: &Theme,
        bounds: Rectangle,
        cursor: Cursor,
    ) -> Vec<Geometry>;

    fn mouse_interaction(
        &self,
        _state: &Self::State,
        _bounds: Rectangle,
        _cursor: Cursor,
    ) -> Interaction {
        Interaction::default()
    }
}

pub struct Canvas<P> {
    program: Rc<P>,
    width: Length,
    height: Length,
    hitbox: Option<(Hitbox, usize)>,
}

impl<P> Canvas<P> {
    pub fn new(program: P) -> Self {
        Self {
            program: Rc::new(program),
            width: Length::Fixed(100.0),
            height: Length::Fixed(100.0),
            hitbox: None,
        }
    }

    pub fn width(mut self, w: impl Into<Length>) -> Self {
        self.width = w.into();
        self
    }

    pub fn height(mut self, h: impl Into<Length>) -> Self {
        self.height = h.into();
        self
    }
}

/// A drawn canvas, as its event listeners see it.
struct Live<P: Program<M>, M: 'static> {
    program: Rc<P>,
    state: Rc<RefCell<P::State>>,
    ui: Rc<Ui>,
    sender: Sender<M>,
    bounds: Rectangle,
    hitbox: Hitbox,
    /// How many controls are underneath; the rest are on top.
    below: usize,
    /// The cursor shape the frame was drawn with.
    shape: Interaction,
}

impl<P: Program<M> + 'static, M: 'static> Live<P, M> {
    fn cursor(&self, window: &gpui::Window) -> Cursor {
        cursor(
            &self.ui,
            self.bounds,
            self.ui.over(&self.hitbox, window),
            self.below,
            window,
        )
    }

    /// Hands the program an event; whether it used it up.
    fn handle(&self, event: &Event, window: &mut gpui::Window, app: &mut gpui::App) -> bool {
        let cursor = self.cursor(window);
        let action = self
            .program
            .update(&mut self.state.borrow_mut(), event, self.bounds, cursor);
        let shape =
            self.program
                .mouse_interaction(&self.state.borrow(), self.bounds, self.cursor(window));
        if action.is_some() || shape != self.shape {
            window.refresh();
        }
        let Some((message, status)) = action.map(Action::into_inner) else {
            return false;
        };
        if let Some(m) = message {
            self.sender.send(m, app);
        }
        status == event::Status::Captured
    }

    fn handle_mouse(&self, event: mouse::Event, window: &mut gpui::Window, app: &mut gpui::App) {
        if self.handle(&Event::Mouse(event), window, app) {
            capture(&self.ui, app);
        }
    }
}

fn cursor(
    ui: &Ui,
    bounds: Rectangle,
    hovered: bool,
    below: usize,
    window: &gpui::Window,
) -> Cursor {
    let Some(p) = ui.pointer.get() else {
        return Cursor::Unavailable;
    };
    let covered = bounds.contains(p) && !hovered
        || ui
            .controls
            .borrow()
            .iter()
            .skip(below)
            .any(|c| ui.over(c, window));
    if covered {
        Cursor::Levitating(p)
    } else {
        Cursor::Available(p)
    }
}

impl<M: 'static, P: Program<M> + 'static> Widget<M> for Canvas<P> {
    fn size(&self) -> Size<Length> {
        Size::new(self.width, self.height)
    }

    fn layout(&mut self, _: &mut LayoutCx, limits: &Limits) -> Size {
        limits
            .width(self.width)
            .height(self.height)
            .resolve(self.width, self.height, Size::ZERO)
    }

    fn prepaint(&mut self, bounds: Rectangle, cx: &mut PaintCx<M>) {
        self.hitbox = Some((cx.hitbox(bounds), cx.ui.controls.borrow().len()));
    }

    fn paint(&mut self, bounds: Rectangle, cx: &mut PaintCx<M>) {
        let (hitbox, below) = self.hitbox.take().expect("placed before it is painted");
        let state = cx.state(P::State::default);
        let hovered = cx.ui.over(&hitbox, cx.window);
        let cursor = cursor(cx.ui, bounds, hovered, below, cx.window);
        let shape = self
            .program
            .mouse_interaction(&state.borrow(), bounds, cursor);
        cx.cursor(shape, &hitbox);

        let layers = self.program.draw(&state.borrow(), cx.theme, bounds, cursor);
        cx.clipped(bounds, |cx| {
            for layer in &layers {
                layer.paint(bounds.position(), cx.window, cx.app);
            }
        });

        let live = Rc::new(Live {
            program: self.program.clone(),
            state,
            ui: Rc::clone(cx.ui),
            sender: cx.sender.clone(),
            bounds,
            hitbox,
            below,
            shape,
        });
        let l = live.clone();
        cx.window
            .on_mouse_event(move |e: &MouseMoveEvent, phase, window, app| {
                if phase.bubble() {
                    let position = convert::from_point(e.position);
                    l.handle_mouse(mouse::Event::CursorMoved { position }, window, app);
                }
            });
        let l = live.clone();
        cx.window
            .on_mouse_event(move |e: &MouseDownEvent, phase, window, app| {
                if phase.bubble() {
                    let event = mouse::Event::ButtonPressed(convert::button(e.button));
                    l.handle_mouse(event, window, app);
                }
            });
        let l = live.clone();
        cx.window
            .on_mouse_event(move |e: &MouseUpEvent, phase, window, app| {
                if phase.bubble() {
                    let event = mouse::Event::ButtonReleased(convert::button(e.button));
                    l.handle_mouse(event, window, app);
                }
            });
        let l = live.clone();
        cx.window
            .on_mouse_event(move |_: &MouseExitEvent, phase, window, app| {
                if phase.bubble() {
                    l.handle_mouse(mouse::Event::CursorLeft, window, app);
                }
            });
        cx.ui
            .key_handlers
            .borrow_mut()
            .push(Rc::new(move |e, window, app| {
                live.handle(&Event::Keyboard(e.clone()), window, app)
            }));
    }
}

impl<'a, M: 'static, P: Program<M> + 'static> From<Canvas<P>> for Element<'a, M> {
    fn from(c: Canvas<P>) -> Self {
        Element::new(c)
    }
}
