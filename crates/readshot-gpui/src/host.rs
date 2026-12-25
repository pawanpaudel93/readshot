//! Runs the app: one state, many windows. Messages change the state,
//! then every window builds its widgets again from it.

use std::borrow::Cow;
use std::cell::{Cell, RefCell};
use std::collections::{HashMap, VecDeque};
use std::rc::Rc;

use futures::channel::{mpsc, oneshot};
use futures::StreamExt;
use gpui::{App, AppContext as _, AsyncApp};
use raw_window_handle::{HasWindowHandle, RawWindowHandle};

use crate::element::{Element, Ui};
use crate::frame::{Draw, Root};
use crate::geometry::{Point, Size};
use crate::subscription::{HostEvent, Source, Subscription, Wait};
use crate::task::{Action, Task};
use crate::theme::{self, Base, Theme};
use crate::widget::operation::ScrollTo;
use crate::{convert, native, widget, window};

/// Something only the window system can do, asked for by a task.
pub(crate) enum HostRequest {
    Open {
        id: window::Id,
        settings: Box<window::Settings>,
        done: oneshot::Sender<window::Id>,
    },
    Close(window::Id),
    Drag(window::Id),
    Focus(window::Id),
    Size(window::Id, oneshot::Sender<Size>),
    Position(window::Id, oneshot::Sender<Option<Point>>),
    MoveTo(window::Id, Point),
    SetMode(window::Id, window::Mode),
    Passthrough(window::Id),
    Run(window::Id, Box<dyn FnOnce(&dyn HasWindowHandle) + Send>),
    FocusField(widget::Id),
    IsFieldFocused(widget::Id, oneshot::Sender<bool>),
    Scroll(widget::Id, ScrollTo),
    SystemTheme(oneshot::Sender<theme::Mode>),
    Exit,
}

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("the task runtime could not start: {0}")]
    Runtime(#[from] std::io::Error),
    #[error("no display to draw on: neither WAYLAND_DISPLAY nor DISPLAY is set")]
    NoDisplay,
    #[error("no window could be opened: {0}")]
    Window(String),
    #[error("a font could not be loaded: {0}")]
    Font(String),
}

pub type Result<T = (), E = Error> = std::result::Result<T, E>;

type View<S, M> = Box<dyn for<'a> Fn(&'a S, window::Id) -> Element<'a, M>>;

/// The app's own functions, called with its state.
struct Logic<S, M> {
    update: Box<dyn Fn(&mut S, M) -> Task<M>>,
    view: View<S, M>,
    title: Box<dyn Fn(&S, window::Id) -> String>,
    theme: Box<dyn Fn(&S, window::Id) -> Theme>,
    style: Box<dyn Fn(&S, &Theme) -> theme::Style>,
    subscription: Box<dyn Fn(&S) -> Subscription<M>>,
}

/// The app's state with what draws it: what a frame keeps hold of from
/// layout to paint.
pub(crate) struct Model<S, M> {
    state: S,
    logic: Rc<Logic<S, M>>,
    shell: std::rc::Weak<Shell<S, M>>,
}

impl<S: 'static, M: Send + 'static> Draw for Model<S, M> {
    fn view(&self, id: window::Id) -> crate::frame::Tree<'_> {
        let shell = self.shell.clone();
        crate::frame::Tree::new((self.logic.view)(&self.state, id), move |m, app| {
            if let Some(shell) = shell.upgrade() {
                shell.send(m, app);
            }
        })
    }

    fn look(&self, id: window::Id) -> (Theme, theme::Style) {
        let theme = (self.logic.theme)(&self.state, id);
        let style = (self.logic.style)(&self.state, &theme);
        (theme, style)
    }
}

struct Open {
    handle: gpui::WindowHandle<Root>,
    ui: Rc<Ui>,
    title: String,
}

type Listener<M> = Rc<dyn Fn(&HostEvent) -> Option<M>>;

struct Shell<S, M> {
    /// Changed only while no frame holds it, which is always between
    /// frames.
    model: RefCell<Option<Rc<Model<S, M>>>>,
    queue: RefCell<VecDeque<M>>,
    /// The queue will be handled before anything is drawn again.
    draining: Cell<bool>,
    windows: RefCell<HashMap<window::Id, Open>>,
    runtime: tokio::runtime::Handle,
    actions: mpsc::UnboundedSender<Action<M>>,
    timers: RefCell<HashMap<u64, gpui::Task<()>>>,
    listeners: RefCell<Vec<Listener<M>>>,
    pictures: Rc<widget::image::Pictures>,
    system_theme: Cell<theme::Mode>,
    opened_any: Cell<bool>,
    outcome: Rc<Outcome<S, M>>,
}

/// What is left of the app once it has quit.
struct Outcome<S, M> {
    failure: RefCell<Option<Error>>,
    /// Kept so that the state is dropped, and with it the tray icon:
    /// GPUI doesn't let go of what its callbacks hold.
    shell: RefCell<Option<Rc<Shell<S, M>>>>,
}

/// What windows tell the shell, whatever the app's types are.
pub(crate) trait Host {
    fn emit(&self, event: &HostEvent, app: &mut App);
    fn draw(&self) -> Rc<dyn Draw>;
    fn title(&self, id: window::Id) -> String;
    fn system_theme_changed(&self, app: &mut App);
}

impl<S: 'static, M: Send + 'static> Host for Rc<Shell<S, M>> {
    fn emit(&self, event: &HostEvent, app: &mut App) {
        let listeners = self.listeners.borrow().clone();
        for m in listeners.iter().filter_map(|l| l(event)) {
            self.send(m, app);
        }
    }

    fn draw(&self) -> Rc<dyn Draw> {
        self.model.borrow().clone().expect("set before any window")
    }

    fn title(&self, id: window::Id) -> String {
        self.state(|s, l| (l.title)(s, id))
    }

    fn system_theme_changed(&self, app: &mut App) {
        // GPUI's answer there is Light before the desktop has said
        // anything, and when it has no preference. See `portal`.
        if !cfg!(target_os = "linux") {
            self.set_system_theme(system_theme(app), app);
        }
    }
}

impl<S: 'static, M: Send + 'static> Shell<S, M> {
    fn set_system_theme(self: &Rc<Self>, mode: theme::Mode, app: &mut App) {
        if self.system_theme.replace(mode) != mode {
            Host::emit(self, &HostEvent::ThemeChanged(mode), app);
        }
    }
}

fn system_theme(app: &App) -> theme::Mode {
    use gpui::WindowAppearance as A;
    match app.window_appearance() {
        A::Light | A::VibrantLight => theme::Mode::Light,
        A::Dark | A::VibrantDark => theme::Mode::Dark,
    }
}

impl<S: 'static, M: Send + 'static> Shell<S, M> {
    /// Handles `m` once the current event is done with.
    fn send(self: &Rc<Self>, m: M, app: &mut App) {
        self.queue.borrow_mut().push_back(m);
        if !self.draining.replace(true) {
            let shell = self.clone();
            app.defer(move |app| shell.drain(app));
        }
    }
}

impl<S: 'static, M: Send + 'static> Shell<S, M> {
    fn state<R>(&self, f: impl FnOnce(&S, &Logic<S, M>) -> R) -> R {
        let model = self.model.borrow();
        let model = model.as_ref().expect("set before any message");
        f(&model.state, &model.logic)
    }

    fn drain(self: &Rc<Self>, app: &mut App) {
        // A message sent by an update waits its turn in the same batch.
        loop {
            let Some(m) = self.queue.borrow_mut().pop_front() else {
                break;
            };
            let task = {
                let mut model = self.model.borrow_mut();
                let model = model.as_mut().expect("set before any message");
                let logic = model.logic.clone();
                let model = Rc::get_mut(model).expect("no frame is being drawn");
                (logic.update)(&mut model.state, m)
            };
            self.run(task);
        }
        self.draining.set(false);
        self.sync(app);
    }

    fn run(&self, task: Task<M>) {
        if let Some(mut stream) = task.into_stream() {
            let actions = self.actions.clone();
            self.runtime.spawn(async move {
                while let Some(a) = stream.next().await {
                    if actions.unbounded_send(a).is_err() {
                        return;
                    }
                }
            });
        }
    }

    /// Brings timers, titles and what is on screen in line with the state.
    fn sync(self: &Rc<Self>, app: &mut App) {
        let sources = self.state(|s, l| (l.subscription)(s)).sources;
        let mut listeners = Vec::new();
        let mut timers = self.timers.borrow_mut();
        let mut before = std::mem::take(&mut *timers);
        for source in sources {
            match source {
                Source::Listen(l) => listeners.push(l),
                Source::Repeat { key, wait, tick } => {
                    let timer = before.remove(&key).unwrap_or_else(|| {
                        let shell = Rc::downgrade(self);
                        app.spawn(async move |cx: &mut AsyncApp| loop {
                            match wait {
                                Wait::Period(p) => cx.background_executor().timer(p).await,
                                Wait::Signal(s) => s.wait().await,
                            }
                            let Some(shell) = shell.upgrade() else {
                                return;
                            };
                            if let Some(m) = tick() {
                                cx.update(|app| shell.send(m, app));
                            }
                        })
                    });
                    timers.insert(key, timer);
                }
            }
        }
        drop(timers);
        // The timers nobody wants any more stop here.
        drop(before);
        *self.listeners.borrow_mut() = listeners;

        for (id, open) in self.windows.borrow_mut().iter_mut() {
            let title = self.state(|s, l| (l.title)(s, *id));
            let renamed = open.title != title;
            // A window on its way out has nothing to draw.
            let _ = open.handle.update(app, |_, w, _| {
                if renamed {
                    w.set_window_title(&title);
                }
                w.refresh();
            });
            open.title = title;
        }
    }

    fn handle(&self, id: window::Id) -> Option<gpui::WindowHandle<Root>> {
        self.windows.borrow().get(&id).map(|w| w.handle)
    }

    fn update_window<R>(
        &self,
        id: window::Id,
        cx: &mut AsyncApp,
        f: impl FnOnce(&mut gpui::Window, &mut App) -> R,
    ) -> Option<R> {
        self.handle(id)?
            .update(cx, |_, w, app| f(w, app))
            .map_err(|e| tracing::debug!("window {id:?} did not take a request: {e}"))
            .ok()
    }

    /// The system's handle and scale of a window.
    fn native(&self, id: window::Id, cx: &mut AsyncApp) -> Option<native::Handle> {
        self.update_window(id, cx, |w, _| raw_handle(w))?
    }

    fn uis(&self) -> Vec<(window::Id, Rc<Ui>)> {
        self.windows
            .borrow()
            .iter()
            .map(|(id, w)| (*id, w.ui.clone()))
            .collect()
    }
}

fn raw_handle(w: &gpui::Window) -> Option<native::Handle> {
    let raw: RawWindowHandle = HasWindowHandle::window_handle(w).ok()?.as_raw();
    Some(native::Handle {
        raw,
        scale: w.scale_factor(),
    })
}

impl<S: 'static, M: Send + 'static> Shell<S, M> {
    /// Does one request. Runs outside any GPUI update, because the system
    /// may call back into GPUI while it moves or shows a window.
    async fn perform(self: &Rc<Self>, r: HostRequest, cx: &mut AsyncApp) {
        match r {
            HostRequest::Open { id, settings, done } => {
                if self.open(id, *settings, cx).await {
                    let _ = done.send(id);
                }
            }
            HostRequest::Close(id) => {
                // GPUI takes its time to close one, and a screenshot may be
                // next.
                if let Some(w) = self.native(id, cx) {
                    native::set_visible(&w, false);
                }
                self.update_window(id, cx, |w, _| w.remove_window());
            }
            HostRequest::Drag(id) => {
                #[cfg(not(target_os = "windows"))]
                self.update_window(id, cx, |w, _| w.start_window_move());
                #[cfg(target_os = "windows")]
                {
                    if let Some(w) = self.native(id, cx) {
                        native::drag(&w);
                    }
                    // Windows keeps the button's release to itself.
                    self.update_window(id, cx, |w, app| {
                        let release = gpui::MouseUpEvent {
                            button: gpui::MouseButton::Left,
                            position: w.mouse_position(),
                            modifiers: w.modifiers(),
                            click_count: 1,
                        };
                        w.dispatch_event(gpui::PlatformInput::MouseUp(release), app);
                    });
                }
            }
            HostRequest::Focus(id) => {
                cx.update(|app| app.activate(true));
                self.update_window(id, cx, |w, _| w.activate_window());
            }
            HostRequest::Size(id, tx) => {
                let ui = self.windows.borrow().get(&id).map(|w| w.ui.clone());
                let size = self.update_window(id, cx, |w, _| {
                    let ui = ui.as_ref()?;
                    Some(crate::frame::content_size(ui, w))
                });
                if let Some(size) = size.flatten() {
                    let _ = tx.send(size);
                }
            }
            HostRequest::Position(id, tx) => {
                let at = self.native(id, cx).and_then(|w| native::position(&w));
                let _ = tx.send(at);
            }
            HostRequest::MoveTo(id, to) => {
                if let Some(w) = self.native(id, cx) {
                    native::move_to(&w, to);
                }
            }
            HostRequest::SetMode(id, mode) => {
                if let Some(w) = self.native(id, cx) {
                    native::set_visible(&w, mode == window::Mode::Windowed);
                }
            }
            HostRequest::Passthrough(id) => {
                // Wayland has its own call for this; the others ignore it.
                self.update_window(id, cx, |w, _| w.set_input_region(Some(&[])));
                if let Some(w) = self.native(id, cx) {
                    native::pass_clicks_through(&w);
                }
            }
            HostRequest::Run(id, f) => {
                if let Some(w) = self.native(id, cx) {
                    f(&w);
                }
            }
            HostRequest::FocusField(id) => {
                for (_, ui) in self.uis() {
                    ui.focus_id(id.clone());
                }
                cx.update(|app| app.refresh_windows());
            }
            HostRequest::IsFieldFocused(id, tx) => {
                let focused = self.uis().iter().any(|(_, ui)| ui.is_id_focused(&id));
                let _ = tx.send(focused);
            }
            HostRequest::Scroll(id, to) => {
                for (_, ui) in self.uis() {
                    ui.scroll_id(id.clone(), to);
                }
                cx.update(|app| app.refresh_windows());
            }
            HostRequest::SystemTheme(tx) => {
                cx.update(|app| Host::system_theme_changed(self, app));
                let _ = tx.send(self.system_theme.get());
            }
            HostRequest::Exit => cx.update(|app| app.quit()),
        }
    }

    async fn open(
        self: &Rc<Self>,
        id: window::Id,
        settings: window::Settings,
        cx: &mut AsyncApp,
    ) -> bool {
        let title = self.state(|s, l| (l.title)(s, id));
        let ui = Rc::new(Ui::new(self.pictures.clone(), settings.decorations));
        let host: Rc<dyn Host> = Rc::new(self.clone());
        let mut at = None;
        let opening = cx.update(|app| {
            let options = native::options(&settings, title.clone(), app);
            at = options
                .window_bounds
                .map(|b| convert::from_point(b.get_bounds().origin));
            let (ui, exits) = (ui.clone(), settings.exit_on_close_request);
            app.open_window(options, move |w, app| {
                app.new(|cx| Root::new(id, host, ui, exits, w, cx))
            })
        });
        let handle = match opening.await {
            Ok(h) => h,
            Err(e) => {
                tracing::error!("a window could not be opened: {e:#}");
                if self.opened_any.get() {
                    cx.update(|app| self.emit(&HostEvent::Closed(id), app));
                } else {
                    // No graphics to draw with, so the next one won't
                    // open either.
                    *self.outcome.failure.borrow_mut() = Some(Error::Window(format!("{e:#}")));
                    cx.update(|app| app.quit());
                }
                return false;
            }
        };
        self.opened_any.set(true);
        self.windows
            .borrow_mut()
            .insert(id, Open { handle, ui, title });
        if let Some(w) = self.native(id, cx) {
            native::opened(&w, &settings, at);
        }
        self.update_window(id, cx, |w, _| {
            w.activate_window();
            // Nothing reports a pointer that was there before the window.
            w.on_next_frame(|w, app| {
                if let Some(p) = raw_handle(w).and_then(|h| native::pointer(&h)) {
                    let at = gpui::MouseMoveEvent {
                        position: convert::point(p),
                        pressed_button: None,
                        modifiers: w.modifiers(),
                    };
                    w.dispatch_event(gpui::PlatformInput::MouseMove(at), app);
                }
            });
        });
        cx.update(|app| Host::system_theme_changed(self, app));
        true
    }

    fn window_closed(self: &Rc<Self>, closed: gpui::WindowId, app: &mut App) {
        let id = self
            .windows
            .borrow()
            .iter()
            .find(|(_, w)| w.handle.window_id() == closed)
            .map(|(id, _)| *id);
        if let Some(id) = id {
            self.windows.borrow_mut().remove(&id);
            self.pictures.window_closed(id, app);
            self.emit(&HostEvent::Closed(id), app);
        }
    }
}

/// How long jobs still running get to finish once the app has quit.
const LAST_JOBS: std::time::Duration = std::time::Duration::from_secs(30);

/// An app put together by [`daemon`].
pub struct Daemon<S, M> {
    start: Box<dyn FnOnce() -> (S, Task<M>)>,
    logic: Logic<S, M>,
    fonts: Vec<(&'static str, Cow<'static, [u8]>)>,
    on_exit: Option<Box<dyn FnOnce()>>,
    on_open_url: Option<Box<dyn Fn(&str)>>,
}

/// An app that runs until told to [`exit`], with or without windows.
pub fn daemon<S: 'static, M: Send + 'static>(
    start: impl FnOnce() -> (S, Task<M>) + 'static,
    update: impl Fn(&mut S, M) -> Task<M> + 'static,
    view: impl for<'a> Fn(&'a S, window::Id) -> Element<'a, M> + 'static,
) -> Daemon<S, M> {
    Daemon {
        start: Box::new(start),
        logic: Logic {
            update: Box::new(update),
            view: Box::new(view),
            title: Box::new(|_, _| String::new()),
            theme: Box::new(|_, _| Theme::Light),
            style: Box::new(|_, theme| theme.base()),
            subscription: Box::new(|_| Subscription::none()),
        },
        fonts: Vec::new(),
        on_exit: None,
        on_open_url: None,
    }
}

impl<S: 'static, M: Send + 'static> Daemon<S, M> {
    pub fn title(mut self, f: impl Fn(&S, window::Id) -> String + 'static) -> Self {
        self.logic.title = Box::new(f);
        self
    }

    pub fn subscription(mut self, f: impl Fn(&S) -> Subscription<M> + 'static) -> Self {
        self.logic.subscription = Box::new(f);
        self
    }

    pub fn theme(mut self, f: impl Fn(&S, window::Id) -> Theme + 'static) -> Self {
        self.logic.theme = Box::new(f);
        self
    }

    pub fn style(mut self, f: impl Fn(&S, &Theme) -> theme::Style + 'static) -> Self {
        self.logic.style = Box::new(f);
        self
    }

    /// Makes the font `family` available from its file. The first one also
    /// stands in for system fonts that are missing.
    pub fn font(mut self, family: &'static str, file: &'static [u8]) -> Self {
        self.fonts.push((family, Cow::Borrowed(file)));
        self
    }

    /// Runs just before the app ends. macOS ends the process itself, so
    /// nothing after [`Self::run`] is sure to run there.
    pub fn on_exit(mut self, f: impl FnOnce() + 'static) -> Self {
        self.on_exit = Some(Box::new(f));
        self
    }

    /// Takes the links macOS starts the app with. They come before the app's
    /// `start` runs.
    pub fn on_open_url(mut self, f: impl Fn(&str) + 'static) -> Self {
        self.on_open_url = Some(Box::new(f));
        self
    }

    pub fn run(self) -> Result {
        #[cfg(target_os = "linux")]
        if !["WAYLAND_DISPLAY", "WAYLAND_SOCKET", "DISPLAY"]
            .iter()
            .any(|v| std::env::var_os(v).is_some_and(|v| !v.is_empty()))
        {
            // GPUI would run on without any windows.
            return Err(Error::NoDisplay);
        }
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .build()?;
        // The app may spawn on the runtime from its update function too.
        let _inside = runtime.enter();
        let handle = runtime.handle().clone();
        let outcome = Rc::new(Outcome {
            failure: RefCell::default(),
            shell: RefCell::default(),
        });
        let out = outcome.clone();
        let app = gpui_platform::application();
        #[cfg(target_os = "macos")]
        // No Dock icon, not even while it starts.
        let app = app.with_windowing(gpui::WindowingRequest::Headless);
        if let Some(f) = self.on_open_url {
            app.on_open_urls(move |urls| urls.iter().for_each(|url| f(url)));
        }
        app.run(move |app| {
            let own = self.fonts.first().map(|(family, _)| *family);
            let files = self.fonts.into_iter().map(|(_, file)| file).collect();
            if let Err(e) = app.text_system().add_fonts(files) {
                *out.failure.borrow_mut() = Some(Error::Font(format!("{e:#}")));
                app.quit();
                return;
            }
            convert::choose_fonts(&app.text_system().all_font_names(), own);
            if cfg!(target_os = "linux") {
                // Subpixel text shows coloured edges on any screen whose
                // pixels are not laid out red, green, blue.
                app.set_text_rendering_mode(gpui::TextRenderingMode::Grayscale);
            }
            app.set_quit_mode(gpui::QuitMode::Explicit);
            app.set_cursor_hide_mode(gpui::CursorHideMode::Never);
            if cfg!(target_os = "macos") {
                // Else the first window may open behind the app in use.
                app.activate(true);
            }
            boot(self.start, self.logic, self.on_exit, handle, out, app);
        });
        if let Some(shell) = outcome.shell.take() {
            drop(shell.model.take());
        }
        drop(_inside);
        // A picture may still be on its way to a file.
        runtime.shutdown_timeout(LAST_JOBS);
        match outcome.failure.take() {
            Some(e) => Err(e),
            None => Ok(()),
        }
    }
}

fn boot<S: 'static, M: Send + 'static>(
    start: Box<dyn FnOnce() -> (S, Task<M>)>,
    logic: Logic<S, M>,
    mut on_exit: Option<Box<dyn FnOnce()>>,
    runtime: tokio::runtime::Handle,
    outcome: Rc<Outcome<S, M>>,
    app: &mut App,
) {
    let (tx, mut rx) = mpsc::unbounded();
    let shell = Rc::new(Shell {
        model: RefCell::new(None),
        queue: RefCell::default(),
        draining: Cell::new(false),
        windows: RefCell::default(),
        runtime,
        actions: tx,
        timers: RefCell::default(),
        listeners: RefCell::default(),
        pictures: Rc::default(),
        system_theme: Cell::new(if cfg!(target_os = "linux") {
            theme::Mode::None
        } else {
            system_theme(app)
        }),
        opened_any: Cell::new(false),
        outcome: outcome.clone(),
    });
    *outcome.shell.borrow_mut() = Some(shell.clone());
    let (state, first) = start();
    *shell.model.borrow_mut() = Some(Rc::new(Model {
        state,
        logic: Rc::new(logic),
        shell: Rc::downgrade(&shell),
    }));

    let closed = shell.clone();
    app.on_window_closed(move |app, id| closed.window_closed(id, app))
        .detach();
    let host = shell.clone();
    app.spawn(async move |cx: &mut AsyncApp| {
        while let Some(action) = rx.next().await {
            match action {
                Action::Output(m) => cx.update(|app| host.send(m, app)),
                Action::Host(r) => {
                    if matches!(r, HostRequest::Exit) {
                        if let Some(f) = on_exit.take() {
                            f();
                        }
                    }
                    host.perform(r, cx).await;
                }
            }
        }
    })
    .detach();
    if cfg!(target_os = "macos") {
        let actions = shell.actions.clone();
        app_menu(app, move || {
            // Fails only when the app is already on its way out.
            let _ = actions.unbounded_send(Action::Host(HostRequest::Exit));
        });
    }
    #[cfg(target_os = "linux")]
    {
        let shell = shell.clone();
        app.spawn(async move |cx: &mut AsyncApp| {
            let tell = |mode| cx.update(|app| shell.set_system_theme(mode, app));
            if let Err(e) = crate::portal::watch_color_scheme(tell).await {
                tracing::debug!("the desktop does not tell its color scheme: {e}");
            }
        })
        .detach();
    }
    shell.run(first);
    shell.sync(app);
}

gpui::actions!(app_menu, [Hide, HideOthers, ShowAll, Quit]);

/// The menu every macOS app has, for its shortcuts.
fn app_menu(app: &mut App, quit: impl Fn() + 'static) {
    app.on_action(|_: &Hide, app| app.hide());
    app.on_action(|_: &HideOthers, app| app.hide_other_apps());
    app.on_action(|_: &ShowAll, app| app.unhide_other_apps());
    app.on_action(move |_: &Quit, _| quit());
    app.bind_keys([
        gpui::KeyBinding::new("cmd-h", Hide, None),
        gpui::KeyBinding::new("alt-cmd-h", HideOthers, None),
        gpui::KeyBinding::new("cmd-q", Quit, None),
    ]);
    let mut menu = gpui::Menu::new("Readshot");
    menu.items = vec![
        gpui::MenuItem::action("Hide Readshot", Hide),
        gpui::MenuItem::action("Hide Others", HideOthers),
        gpui::MenuItem::action("Show All", ShowAll),
        gpui::MenuItem::separator(),
        gpui::MenuItem::action("Quit Readshot", Quit),
    ];
    app.set_menus([menu]);
}

/// Ends the app.
pub fn exit<T: Send + 'static>() -> Task<T> {
    crate::task::request(HostRequest::Exit)
}

pub(crate) fn window_size(w: &gpui::Window) -> Size {
    convert::from_size(w.viewport_size())
}
