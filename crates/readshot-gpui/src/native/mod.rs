//! What GPUI has no call for: moving and hiding a window, keeping it on
//! top, letting clicks through. Each system's own file does it with the
//! window's native handle; a system that can't (Wayland) does nothing.

use gpui::{App, Bounds, TitlebarOptions, WindowBackgroundAppearance, WindowBounds};
use raw_window_handle::{HandleError, HasWindowHandle, RawWindowHandle, WindowHandle};

use crate::convert;
use crate::window::{Position, Settings};

#[cfg(target_os = "linux")]
#[path = "x11.rs"]
mod system;
#[cfg(target_os = "macos")]
#[path = "macos.rs"]
mod system;
#[cfg(target_os = "windows")]
#[path = "windows.rs"]
mod system;

#[cfg(target_os = "windows")]
pub(crate) use system::drag;
pub(crate) use system::{
    lines_per_notch, move_to, opened, pass_clicks_through, pointer, position, set_visible,
    unshifted,
};

/// A window as the system knows it, taken from a live GPUI window and
/// used before anything can close it.
pub(crate) struct Handle {
    pub raw: RawWindowHandle,
    /// Windows and X11 count in device pixels, AppKit does not.
    #[cfg_attr(target_os = "macos", allow(dead_code))]
    pub scale: f32,
}

impl HasWindowHandle for Handle {
    fn window_handle(&self) -> Result<WindowHandle<'_>, HandleError> {
        // SAFETY: a `Handle` is made from an open window and used on the
        // same thread right after, before control returns to GPUI, which
        // is what closes windows.
        Ok(unsafe { WindowHandle::borrow_raw(self.raw) })
    }
}

/// The settings as GPUI takes them.
pub(crate) fn options(s: &Settings, title: String, app: &App) -> gpui::WindowOptions {
    let size = convert::size(s.size);
    let bounds = match s.position {
        // `None` lets the system choose, but GPUI then picks the size too.
        Position::Default | Position::Centered => Bounds::centered(None, size, app),
        Position::Specific(at) => Bounds {
            origin: convert::point(at),
            size,
        },
    };
    gpui::WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(bounds)),
        titlebar: s.decorations.then(|| TitlebarOptions {
            title: Some(title.into()),
            appears_transparent: cfg!(target_os = "macos")
                && s.platform_specific.content_under_title_bar,
            traffic_light_position: None,
        }),
        // Else AppKit drags the window too, from under a text field there.
        app_owns_titlebar_drag: s.platform_specific.content_under_title_bar,
        focus: true,
        // macOS shows it once it is where and what it should be.
        show: !cfg!(target_os = "macos"),
        kind: system::kind(s),
        // On Windows GPUI would take the clicks on the top edge of a window
        // without a title bar.
        is_resizable: s.resizable && (s.decorations || !cfg!(windows)),
        is_minimizable: s.minimizable,
        window_background: if s.transparent {
            WindowBackgroundAppearance::Transparent
        } else {
            WindowBackgroundAppearance::Opaque
        },
        app_id: Some(s.platform_specific.application_id.clone()).filter(|id| !id.is_empty()),
        window_min_size: s.min_size.map(convert::size),
        window_decorations: Some(if s.decorations {
            gpui::WindowDecorations::Server
        } else {
            gpui::WindowDecorations::Client
        }),
        icon: s.icon.as_ref().map(crate::window::Icon::image),
        ..Default::default()
    }
}
