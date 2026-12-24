//! X11, over a connection of its own.

use raw_window_handle::RawWindowHandle;
use x11rb::connection::Connection;
use x11rb::errors::ReplyError;
use x11rb::protocol::shape::{self, ConnectionExt as _};
use x11rb::protocol::xproto::{
    ClientMessageEvent, ClipOrdering, ConfigureWindowAux, ConnectionExt as _, EventMask, PropMode,
};
use x11rb::rust_connection::RustConnection;
use x11rb::wrapper::ConnectionExt as _;

use super::Handle;
use crate::geometry::Point;
use crate::window::{Level, Position, Settings};

pub(super) fn kind(_: &Settings) -> gpui::WindowKind {
    // A pop-up would bypass the window manager and never get the keyboard;
    // `opened` keeps a window on top instead.
    gpui::WindowKind::Normal
}

thread_local! {
    static CONNECTION: Option<RustConnection> = RustConnection::connect(None)
        .map(|(c, _)| c)
        .map_err(|e| tracing::warn!("no X11 connection for moving windows: {e}"))
        .ok();
}

/// Runs `f` on an X11 window; does nothing on Wayland.
fn with<R>(w: &Handle, f: impl FnOnce(&RustConnection, u32) -> Result<R, ReplyError>) -> Option<R> {
    let window = match w.raw {
        RawWindowHandle::Xcb(x) => x.window.get(),
        RawWindowHandle::Xlib(x) => u32::try_from(x.window).ok()?,
        _ => return None,
    };
    CONNECTION.with(|c| {
        let c = c.as_ref()?;
        f(c, window)
            .and_then(|r| {
                c.flush()?;
                Ok(r)
            })
            .map_err(|e| tracing::warn!("an X11 window request failed: {e}"))
            .ok()
    })
}

fn place(c: &RustConnection, window: u32, at: Point, scale: f32) -> Result<(), ReplyError> {
    let px = |v: f32| (v * scale).round() as i32;
    c.configure_window(window, &ConfigureWindowAux::new().x(px(at.x)).y(px(at.y)))?
        .check()
}

/// `at` is where the window was asked to be; the window manager may not
/// have listened.
pub(crate) fn opened(w: &Handle, s: &Settings, at: Option<Point>) {
    with(w, |c, window| {
        if !s.decorations {
            // GPUI keeps the title bar when no compositor runs.
            const DECORATIONS: u32 = 1 << 1;
            let hints = c.intern_atom(false, b"_MOTIF_WM_HINTS")?.reply()?.atom;
            c.change_property32(
                PropMode::REPLACE,
                window,
                hints,
                hints,
                &[DECORATIONS, 0, 0, 0, 0],
            )?
            .check()?;
        }
        if s.level == Level::AlwaysOnTop {
            const ADD: u32 = 1;
            const FROM_APP: u32 = 1;
            let state = c.intern_atom(false, b"_NET_WM_STATE")?.reply()?.atom;
            let above = c.intern_atom(false, b"_NET_WM_STATE_ABOVE")?.reply()?.atom;
            let root = c.get_geometry(window)?.reply()?.root;
            c.send_event(
                false,
                root,
                EventMask::SUBSTRUCTURE_REDIRECT | EventMask::SUBSTRUCTURE_NOTIFY,
                ClientMessageEvent::new(32, window, state, [ADD, above, 0, FROM_APP, 0]),
            )?
            .check()?;
        }
        if let Some(at) = at.filter(|_| s.position != Position::Default) {
            place(c, window, at, w.scale)?;
        }
        if !s.decorations {
            // With a title bar it may not have fitted on the screen.
            let px = |v: f32| (v * w.scale).round() as u32;
            c.configure_window(
                window,
                &ConfigureWindowAux::new()
                    .width(px(s.size.width))
                    .height(px(s.size.height)),
            )?
            .check()?;
        }
        Ok(())
    });
}

/// Where the pointer is in the window, when it is over it.
pub(crate) fn pointer(w: &Handle) -> Option<Point> {
    with(w, |c, window| {
        let p = c.query_pointer(window)?.reply()?;
        let size = c.get_geometry(window)?.reply()?;
        let (x, y) = (i32::from(p.win_x), i32::from(p.win_y));
        let inside =
            (0..i32::from(size.width)).contains(&x) && (0..i32::from(size.height)).contains(&y);
        Ok((p.same_screen && inside).then(|| Point::new(x as f32 / w.scale, y as f32 / w.scale)))
    })?
}

pub(crate) fn move_to(w: &Handle, to: Point) {
    with(w, |c, window| place(c, window, to, w.scale));
}

pub(crate) fn position(w: &Handle) -> Option<Point> {
    with(w, |c, window| {
        let root = c.get_geometry(window)?.reply()?.root;
        let at = c.translate_coordinates(window, root, 0, 0)?.reply()?;
        Ok(Point::new(
            f32::from(at.dst_x) / w.scale,
            f32::from(at.dst_y) / w.scale,
        ))
    })
}

pub(crate) fn set_visible(w: &Handle, visible: bool) {
    with(w, |c, window| {
        if visible {
            c.map_window(window)?.check()
        } else {
            c.unmap_window(window)?.check()
        }
    });
}

pub(crate) fn pass_clicks_through(w: &Handle) {
    with(w, |c, window| {
        // An input shape with no rectangles takes no clicks.
        c.shape_rectangles(
            shape::SO::SET,
            shape::SK::INPUT,
            ClipOrdering::UNSORTED,
            window,
            0,
            0,
            &[],
        )?
        .check()
    });
}
