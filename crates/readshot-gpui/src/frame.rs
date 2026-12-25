//! One frame of one window: builds the widgets, lays them out, draws
//! them, and passes the window's input on.

use std::cell::Cell;
use std::rc::Rc;

use gpui::{
    App, Context, FocusHandle, GlobalElementId, InspectorElementId, IntoElement, KeyDownEvent,
    KeyUpEvent, LayoutId, ModifiersChangedEvent, MouseButton, MouseDownEvent, MouseExitEvent,
    MouseMoveEvent, MouseUpEvent, Pixels, PlatformInput, Render, ScrollEvent, Window,
};

use crate::element::{Element, LayoutCx, Overlay, OverlayCx, PaintCx, Sender, Ui};
use crate::event::{Event, Status};
use crate::geometry::{Border, Point, Rectangle, Shadow, Size};
use crate::host::{window_size, Host};
use crate::keyboard::{self, Modifiers};
use crate::layout::Limits;
use crate::subscription::HostEvent;
use crate::theme::{self, Theme};
use crate::widget::container::paint_box;
use crate::widget::field::KeyUse;
use crate::widget::text::WindowText;
use crate::{convert, mouse, title_bar, window};

/// The app's state as a frame needs it.
pub(crate) trait Draw {
    fn view(&self, id: window::Id) -> Tree<'_>;
    fn look(&self, id: window::Id) -> (Theme, theme::Style);
}

/// A window's widgets, whatever their messages are.
pub(crate) struct Tree<'a>(Box<dyn Widgets + 'a>);

trait Widgets {
    fn layout(&mut self, cx: &mut LayoutCx, room: Size);
    fn prepaint(&mut self, cx: Parts);
    fn paint(&mut self, cx: Parts);
}

/// A [`PaintCx`] still without its sender.
struct Parts<'c> {
    window: &'c mut Window,
    app: &'c mut App,
    ui: &'c Rc<Ui>,
    theme: &'c Theme,
    text_color: crate::Color,
    overlays: &'c mut Vec<Box<dyn Overlay>>,
    origin: Point,
}

struct Typed<'a, M> {
    root: Element<'a, M>,
    sender: Sender<M>,
}

impl<'a> Tree<'a> {
    pub fn new<M: 'static>(root: Element<'a, M>, send: impl Fn(M, &mut App) + 'static) -> Self {
        Self(Box::new(Typed {
            root,
            sender: Sender::new(send),
        }))
    }
}

impl<M: 'static> Typed<'_, M> {
    fn with(&mut self, p: Parts, f: impl FnOnce(&mut Element<'_, M>, Point, &mut PaintCx<M>)) {
        let mut cx = PaintCx {
            window: p.window,
            app: p.app,
            ui: p.ui,
            theme: p.theme,
            text_color: p.text_color,
            sender: self.sender.clone(),
            overlays: p.overlays,
            key: 0,
        };
        f(&mut self.root, p.origin, &mut cx);
    }
}

impl<M: 'static> Widgets for Typed<'_, M> {
    fn layout(&mut self, cx: &mut LayoutCx, room: Size) {
        self.root.layout(cx, 0, &Limits::exact(room));
    }

    fn prepaint(&mut self, cx: Parts) {
        self.with(cx, |root, at, cx| root.prepaint(at, cx));
    }

    fn paint(&mut self, cx: Parts) {
        self.with(cx, |root, at, cx| root.paint(at, cx));
    }
}

self_cell::self_cell!(
    /// The widgets borrow the state, so a frame keeps both until it is
    /// painted.
    struct Shown {
        owner: Rc<dyn Draw>,
        #[not_covariant]
        dependent: Tree,
    }
);

/// A window's GPUI view.
pub(crate) struct Root {
    id: window::Id,
    host: Rc<dyn Host>,
    ui: Rc<Ui>,
    focus: FocusHandle,
    exit_on_close: bool,
}

/// The size of the widgets' part of the window.
pub(crate) fn content_size(ui: &Ui, w: &Window) -> Size {
    let size = window_size(w);
    Size::new(
        size.width,
        (size.height - title_bar::height(ui, w)).max(0.0),
    )
}

impl Root {
    pub fn new(
        id: window::Id,
        host: Rc<dyn Host>,
        ui: Rc<Ui>,
        exit_on_close: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let focus = cx.focus_handle();
        window.focus(&focus, cx);
        *ui.root.borrow_mut() = Some(focus.clone());

        let last = Cell::new((content_size(&ui, window), window.scale_factor()));
        cx.observe_window_bounds(window, move |root, window, cx| {
            let now = (content_size(&root.ui, window), window.scale_factor());
            let before = last.replace(now);
            if now.0 != before.0 {
                root.emit(window::Event::Resized(now.0), cx);
            }
            if now.1 != before.1 {
                root.emit(window::Event::Rescaled(now.1), cx);
            }
            window.refresh();
        })
        .detach();
        cx.observe_window_activation(window, |root, window, cx| {
            // Nobody reports what is let go of or held in between.
            let (event, held) = if window.is_window_active() {
                (window::Event::Focused, window.modifiers().into())
            } else {
                root.ui.held_key.take();
                (window::Event::Unfocused, Modifiers::default())
            };
            let held = Event::Keyboard(keyboard::Event::ModifiersChanged(held));
            let held = HostEvent::Input(held, Status::Ignored, root.id);
            root.host.emit(&held, cx);
            root.emit(event, cx);
            window.refresh();
        })
        .detach();
        let looks = host.clone();
        window
            .observe_window_appearance(move |_, app| looks.system_theme_changed(app))
            .detach();
        let closes = host.clone();
        window.on_window_should_close(cx, move |_, app| {
            closes.emit(&HostEvent::CloseRequested(id), app);
            exit_on_close
        });
        Self {
            id,
            host,
            ui,
            focus,
            exit_on_close,
        }
    }

    fn emit(&self, event: window::Event, app: &mut App) {
        let event = HostEvent::Input(Event::Window(event), Status::Ignored, self.id);
        self.host.emit(&event, app);
    }
}

impl Render for Root {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        Frame {
            id: self.id,
            host: self.host.clone(),
            ui: self.ui.clone(),
            focus: self.focus.clone(),
            exit_on_close: self.exit_on_close,
        }
    }
}

struct Frame {
    id: window::Id,
    host: Rc<dyn Host>,
    ui: Rc<Ui>,
    focus: FocusHandle,
    exit_on_close: bool,
}

struct Placed {
    shown: Shown,
    theme: Theme,
    style: theme::Style,
    overlays: Vec<Box<dyn Overlay>>,
    origin: Point,
    bar: Option<title_bar::TitleBar>,
}

impl gpui::Element for Frame {
    type RequestLayoutState = ();
    type PrepaintState = Option<Placed>;

    fn id(&self) -> Option<gpui::ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static std::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, ()) {
        let mut style = gpui::Style::default();
        style.size.width = gpui::relative(1.0).into();
        style.size.height = gpui::relative(1.0).into();
        (window.request_layout(style, [], cx), ())
    }

    fn prepaint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        _: gpui::Bounds<Pixels>,
        (): &mut (),
        window: &mut Window,
        app: &mut App,
    ) -> Option<Placed> {
        window.set_focus_handle(&self.focus, app);
        if cfg!(windows) {
            self.notice_pointer_left(window, app);
        }
        self.ui.begin_frame();
        let draw = self.host.draw();
        let (theme, style) = draw.look(self.id);
        let mut shown = Shown::new(draw, |d| d.view(self.id));
        let mut overlays = Vec::new();
        let origin = Point::new(0.0, title_bar::height(&self.ui, window));
        let room = content_size(&self.ui, window);
        shown.with_dependent_mut(|_, tree| {
            tree.0.layout(
                &mut LayoutCx {
                    ui: &self.ui,
                    text: &mut WindowText(window),
                    key: 0,
                },
                room,
            );
            tree.0.prepaint(Parts {
                window,
                app,
                ui: &self.ui,
                theme: &theme,
                text_color: style.text_color,
                overlays: &mut overlays,
                origin,
            });
        });
        for o in &mut overlays {
            o.prepaint(&mut overlay_cx(window, app, &self.ui, &theme));
        }
        let bar = title_bar::TitleBar::place(&self.ui, window);
        Some(Placed {
            shown,
            theme,
            style,
            overlays,
            origin,
            bar,
        })
    }

    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        _: gpui::Bounds<Pixels>,
        (): &mut (),
        placed: &mut Option<Placed>,
        window: &mut Window,
        app: &mut App,
    ) {
        let Some(Placed {
            mut shown,
            theme,
            style,
            mut overlays,
            origin,
            bar,
        }) = placed.take()
        else {
            return;
        };
        paint_box(
            window,
            Rectangle::new(Point::ORIGIN, window_size(window)),
            Some(style.background_color.into()),
            Border::default(),
            Shadow::default(),
        );
        self.listen_mouse(window);
        // Before the widgets: a see-through picture is a GPUI element of
        // its own, and once one is painted GPUI adds listeners to it
        // instead of to the window's focus.
        self.listen_keys(window);
        shown.with_dependent_mut(|_, tree| {
            tree.0.paint(Parts {
                window,
                app,
                ui: &self.ui,
                theme: &theme,
                text_color: style.text_color,
                overlays: &mut Vec::new(),
                origin,
            });
        });
        // Lets go of the state before anything can change it.
        drop(shown);
        for o in &mut overlays {
            o.paint(&mut overlay_cx(window, app, &self.ui, &theme));
        }
        if let Some(bar) = bar {
            let (id, host) = (self.id, self.host.clone());
            let exits = self.exit_on_close;
            let title = self.host.title(id);
            let close = move |window: &mut Window, app: &mut App| {
                host.emit(&HostEvent::CloseRequested(id), app);
                if exits {
                    window.remove_window();
                }
            };
            bar.paint(&self.ui, style, &title, close, window, app);
        }
        self.ui.end_frame();
        let images = std::mem::take(&mut *self.ui.images.borrow_mut());
        self.ui
            .pictures
            .clone()
            .shown(self.id, images, Some(window), app);
    }
}

fn overlay_cx<'c>(
    window: &'c mut Window,
    app: &'c mut App,
    ui: &'c Rc<Ui>,
    theme: &'c Theme,
) -> OverlayCx<'c> {
    let viewport = window_size(window);
    OverlayCx {
        window,
        app,
        ui,
        theme,
        viewport,
    }
}

impl Frame {
    /// On Windows GPUI redraws a window the pointer has left, but sends no
    /// event for it.
    fn notice_pointer_left(&self, window: &mut Window, app: &mut App) {
        let Some(last) = self.ui.pointer.get() else {
            return;
        };
        if window.is_window_hovered() || self.ui.held_button.get().is_some() {
            return;
        }
        let left = MouseExitEvent {
            position: convert::point(last),
            pressed_button: None,
            modifiers: window.modifiers(),
        };
        window.defer(app, move |window, app| {
            window.dispatch_event(PlatformInput::MouseExited(left), app);
        });
    }

    /// GPUI takes any release with Ctrl held for the right button's on
    /// macOS, which would leave a drag begun without Ctrl stuck.
    fn undo_ctrl_release(&self, window: &mut Window) {
        let ui = self.ui.clone();
        window.on_mouse_event(move |e: &MouseUpEvent, phase, window, app| {
            let left_held = ui.held_button.get() == Some(MouseButton::Left);
            if phase.capture() && left_held && e.button == MouseButton::Right {
                app.stop_propagation();
                let mut e = e.clone();
                e.button = MouseButton::Left;
                window.defer(app, move |window, app| {
                    window.dispatch_event(PlatformInput::MouseUp(e), app);
                });
            }
        });
    }

    /// Listens before any widget does: notes where the pointer is, and
    /// once the widgets are done tells the app what became of the event.
    fn listen_mouse(&self, window: &mut Window) {
        fn listen<E: gpui::MouseEvent>(
            frame: &Frame,
            window: &mut Window,
            read: impl Fn(&E, &Ui, &Window) -> mouse::Event + 'static,
        ) {
            let (id, host, ui) = (frame.id, frame.host.clone(), frame.ui.clone());
            window.on_mouse_event(move |e: &E, phase, window, app| {
                if !phase.capture() {
                    return;
                }
                ui.captured.set(false);
                let event = read(e, &ui, window);
                let (host, ui) = (host.clone(), ui.clone());
                window.defer(app, move |window, app| {
                    if ui.hover_changed(window) {
                        window.refresh();
                    }
                    let status = if ui.captured.get() {
                        Status::Captured
                    } else {
                        Status::Ignored
                    };
                    host.emit(&HostEvent::Input(Event::Mouse(event), status, id), app);
                });
            });
        }
        let at = |ui: &Ui, p: gpui::Point<Pixels>| {
            let p = convert::from_point(p);
            ui.pointer.set(Some(p));
            p
        };
        if cfg!(target_os = "macos") {
            self.undo_ctrl_release(window);
        }
        listen::<MouseMoveEvent>(self, window, move |e, ui, _| mouse::Event::CursorMoved {
            position: at(ui, e.position),
        });
        listen::<MouseDownEvent>(self, window, move |e, ui, _| {
            at(ui, e.position);
            ui.held_button.set(Some(e.button));
            mouse::Event::ButtonPressed(convert::button(e.button))
        });
        listen::<MouseUpEvent>(self, window, move |e, ui, _| {
            at(ui, e.position);
            ui.held_button.set(None);
            mouse::Event::ButtonReleased(convert::button(e.button))
        });
        listen::<MouseExitEvent>(self, window, |_, ui, _| {
            ui.pointer.set(None);
            mouse::Event::CursorLeft
        });
        listen::<ScrollEvent>(self, window, |e, _, _| mouse::Event::WheelScrolled {
            delta: match e.delta {
                gpui::ScrollDelta::Lines(l) => {
                    let n = convert::notches(l);
                    mouse::ScrollDelta::Lines { x: n.x, y: n.y }
                }
                gpui::ScrollDelta::Pixels(p) => mouse::ScrollDelta::Pixels {
                    x: f32::from(p.x),
                    y: f32::from(p.y),
                },
            },
        });
    }

    /// Keys go to the focused text field, then to the canvases, then to
    /// the app.
    fn listen_keys(&self, window: &mut Window) {
        let (id, host, ui) = (self.id, self.host.clone(), self.ui.clone());
        let pass = Rc::new(
            move |event: keyboard::Event, window: &mut Window, app: &mut App| -> KeyUse {
                let field = ui.field_handler.borrow().clone();
                let mut used = field.map_or(KeyUse::Ignored, |f| f(&event, window, app));
                if used == KeyUse::Ignored {
                    let canvases = ui.key_handlers.borrow().clone();
                    // The one on top first.
                    if canvases.iter().rev().any(|c| c(&event, window, app)) {
                        used = KeyUse::Used;
                    }
                }
                let status = if used == KeyUse::Ignored {
                    Status::Ignored
                } else {
                    Status::Captured
                };
                host.emit(&HostEvent::Input(Event::Keyboard(event), status, id), app);
                used
            },
        );

        let (press, ui) = (pass.clone(), self.ui.clone());
        window.on_key_event(move |e: &KeyDownEvent, phase, window, app| {
            if !phase.bubble() {
                return;
            }
            let k = &e.keystroke;
            let (key, modifiers) = keyboard::from_keystroke(k, Modifiers::from(window.modifiers()));
            // Ctrl and ⌘ make shortcuts, not text. AltGr reports Ctrl and
            // Alt but types.
            let types = !(modifiers.command() || modifiers.control() || modifiers.logo())
                || e.prefer_character_input;
            // GPUI does not tell a held key's repeats from new presses on
            // X11. Elsewhere it does, and macOS never reports the release
            // of a key let go of while ⌘ is down.
            let again = cfg!(target_os = "linux")
                && ui.held_key.replace(Some(key.clone())).as_ref() == Some(&key);
            let event = keyboard::Event::KeyPressed {
                key,
                modifiers,
                text: k
                    .key_char
                    .clone()
                    .filter(|t| types && !t.chars().any(char::is_control)),
                repeat: e.is_held || again,
            };
            let used = press(event, window, app);
            // Alt+F4, ⌘Q and the like are for the system once nobody here
            // wants them.
            let system = used == KeyUse::Ignored
                && (cfg!(windows) && modifiers.alt() || modifiers.macos_command());
            if used != KeyUse::Types && !system {
                app.stop_propagation();
            }
        });
        let (release, ui) = (pass.clone(), self.ui.clone());
        window.on_key_event(move |e: &KeyUpEvent, phase, window, app| {
            if phase.bubble() {
                let (key, modifiers) =
                    keyboard::from_keystroke(&e.keystroke, Modifiers::from(window.modifiers()));
                ui.held_key.borrow_mut().take_if(|held| *held == key);
                release(keyboard::Event::KeyReleased { key, modifiers }, window, app);
            }
        });
        window.on_modifiers_changed(move |e: &ModifiersChangedEvent, window, app| {
            pass(
                keyboard::Event::ModifiersChanged(e.modifiers.into()),
                window,
                app,
            );
        });
    }
}
