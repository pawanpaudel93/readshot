//! Win32.

use raw_window_handle::RawWindowHandle;
use windows::Win32::Foundation::{HWND, RECT};
use windows::Win32::UI::WindowsAndMessaging::{
    GetWindowLongPtrW, GetWindowRect, SetWindowLongPtrW, SetWindowPos, ShowWindow, GWL_EXSTYLE,
    SWP_NOACTIVATE, SWP_NOSIZE, SWP_NOZORDER, SW_HIDE, SW_SHOW, WS_EX_LAYERED, WS_EX_TRANSPARENT,
};

use super::Handle;
use crate::geometry::Point;
use crate::window::{Level, Position, Settings};

pub(super) fn kind(s: &Settings) -> gpui::WindowKind {
    if s.level == Level::AlwaysOnTop {
        gpui::WindowKind::PopUp
    } else {
        gpui::WindowKind::Normal
    }
}

fn hwnd(w: &Handle) -> Option<HWND> {
    match w.raw {
        RawWindowHandle::Win32(h) => Some(HWND(h.hwnd.get() as *mut _)),
        _ => None,
    }
}

fn log(what: &str, r: windows::core::Result<()>) {
    if let Err(e) = r {
        tracing::warn!("could not {what}: {e}");
    }
}

pub(crate) fn opened(w: &Handle, s: &Settings, _: Option<Point>) {
    if let Position::Specific(at) = s.position {
        move_to(w, at);
    }
}

pub(crate) fn move_to(w: &Handle, to: Point) {
    let Some(hwnd) = hwnd(w) else {
        return;
    };
    let px = |v: f32| (v * w.scale).round() as i32;
    // SAFETY: `hwnd` is this process's open window (see `Handle`).
    let r = unsafe {
        SetWindowPos(
            hwnd,
            None,
            px(to.x),
            px(to.y),
            0,
            0,
            SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE,
        )
    };
    log("move a window", r);
}

pub(crate) fn position(w: &Handle) -> Option<Point> {
    let mut r = RECT::default();
    // SAFETY: `hwnd` is this process's open window, and `r` outlives the
    // call that fills it.
    unsafe { GetWindowRect(hwnd(w)?, &mut r) }.ok()?;
    Some(Point::new(r.left as f32 / w.scale, r.top as f32 / w.scale))
}

pub(crate) fn set_visible(w: &Handle, visible: bool) {
    if let Some(hwnd) = hwnd(w) {
        // SAFETY: `hwnd` is this process's open window. The result is
        // whether it was visible before, not an error.
        let _ = unsafe { ShowWindow(hwnd, if visible { SW_SHOW } else { SW_HIDE }) };
    }
}

pub(crate) fn pass_clicks_through(w: &Handle) {
    if let Some(hwnd) = hwnd(w) {
        let add = (WS_EX_TRANSPARENT | WS_EX_LAYERED).0 as isize;
        // SAFETY: `hwnd` is this process's open window, and only documented
        // style bits are added to the ones it has.
        unsafe {
            let style = GetWindowLongPtrW(hwnd, GWL_EXSTYLE);
            SetWindowLongPtrW(hwnd, GWL_EXSTYLE, style | add);
        }
    }
}

/// The system says where the pointer is once it is over a new window.
pub(crate) fn pointer(_: &Handle) -> Option<Point> {
    None
}
