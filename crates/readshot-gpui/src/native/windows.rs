//! Win32.

use raw_window_handle::RawWindowHandle;
use windows::Win32::Foundation::{COLORREF, HWND, LPARAM, RECT, WPARAM};
use windows::Win32::UI::HiDpi::GetDpiForWindow;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    MapVirtualKeyW, ReleaseCapture, VkKeyScanW, MAPVK_VK_TO_CHAR,
};
use windows::Win32::UI::WindowsAndMessaging::{
    GetClientRect, GetWindowLongPtrW, GetWindowRect, PostMessageW, SetLayeredWindowAttributes,
    SetWindowLongPtrW, SetWindowPos, ShowWindow, SystemParametersInfoW, GWL_EXSTYLE, GWL_STYLE,
    HTCAPTION, HWND_TOPMOST, LWA_ALPHA, SC_MOVE, SPI_GETWHEELSCROLLCHARS, SPI_GETWHEELSCROLLLINES,
    SWP_FRAMECHANGED, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SWP_NOZORDER, SW_HIDE, SW_SHOW,
    SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS, WM_SYSCOMMAND, WS_EX_LAYERED, WS_EX_TRANSPARENT, WS_POPUP,
    WS_VISIBLE,
};

use super::Handle;
use crate::geometry::{Point, Size};
use crate::window::{Level, Position, Settings};

/// The user's setting, which GPUI multiplies a notch by. "One screen at a
/// time" is the largest number there is.
pub(crate) fn lines_per_notch() -> Point {
    let read = |what| {
        let mut lines = 3u32;
        // SAFETY: both settings are written as one u32, which `lines` is.
        let read = unsafe {
            SystemParametersInfoW(
                what,
                0,
                Some((&raw mut lines).cast()),
                SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS::default(),
            )
        };
        log("read the wheel setting", read);
        // Zero turns the wheel off: no lines come, and none are divided.
        lines.max(1) as f32
    };
    Point::new(read(SPI_GETWHEELSCROLLCHARS), read(SPI_GETWHEELSCROLLLINES))
}

pub(super) fn kind(_: &Settings) -> gpui::WindowKind {
    // GPUI's pop-ups are missing from Alt+Tab, the only way to a pin
    // without the mouse. `opened` keeps a window on top instead.
    gpui::WindowKind::Normal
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
    let Some(hwnd) = hwnd(w) else {
        return;
    };
    let keep = SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE;
    if !s.decorations {
        // Without a title bar GPUI still leaves room for a frame, which
        // would shift what the window shows.
        let style = (WS_POPUP | WS_VISIBLE).0 as isize;
        // SAFETY: `hwnd` is this process's open window (see `Handle`), and
        // only documented style bits are set.
        let r = unsafe {
            SetWindowLongPtrW(hwnd, GWL_STYLE, style);
            SetWindowPos(
                hwnd,
                None,
                0,
                0,
                0,
                0,
                keep | SWP_NOZORDER | SWP_FRAMECHANGED,
            )
        };
        log("remove a window's frame", r);
    }
    if s.level == Level::AlwaysOnTop {
        // SAFETY: as above.
        let r = unsafe { SetWindowPos(hwnd, Some(HWND_TOPMOST), 0, 0, 0, 0, keep) };
        log("keep a window on top", r);
    }
    if let Position::Specific(at) = s.position {
        move_to(w, at);
        // GPUI sizes a window for the main display; this one may have
        // moved to another, with a scale of its own.
        log("size a window", resize(hwnd, s.size));
    }
}

/// Makes the inside of a window `size`, at the scale of its display.
fn resize(hwnd: HWND, size: Size) -> windows::core::Result<()> {
    let (mut outer, mut inner) = (RECT::default(), RECT::default());
    // SAFETY: `hwnd` is this process's open window, and the rectangles
    // outlive the calls that fill them.
    unsafe {
        GetWindowRect(hwnd, &mut outer)?;
        GetClientRect(hwnd, &mut inner)?;
        let scale = GetDpiForWindow(hwnd) as f32 / 96.0;
        let px = |v: f32| (v * scale).round() as i32;
        SetWindowPos(
            hwnd,
            None,
            0,
            0,
            px(size.width) + (outer.right - outer.left) - inner.right,
            px(size.height) + (outer.bottom - outer.top) - inner.bottom,
            SWP_NOMOVE | SWP_NOZORDER | SWP_NOACTIVATE,
        )
    }
}

/// Lets the pointer, whose button is down, carry the window. GPUI has no
/// such call on Windows.
pub(crate) fn drag(w: &Handle) {
    let Some(hwnd) = hwnd(w) else {
        return;
    };
    let grab = WPARAM((SC_MOVE | HTCAPTION) as usize);
    // SAFETY: `hwnd` is this process's open window, on the thread that
    // made it, which is the one that holds the capture.
    let r = unsafe {
        ReleaseCapture().and_then(|()| PostMessageW(Some(hwnd), WM_SYSCOMMAND, grab, LPARAM(0)))
    };
    log("drag a window", r);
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
            // A layered window stays invisible until told how to blend.
            log(
                "let clicks through a window",
                SetLayeredWindowAttributes(hwnd, COLORREF(0), 255, LWA_ALPHA),
            );
        }
    }
}

/// The system says where the pointer is once it is over a new window.
pub(crate) fn pointer(_: &Handle) -> Option<Point> {
    None
}

/// The character of the key that types `symbol` with ⇧ held.
pub(crate) fn unshifted(symbol: char) -> Option<char> {
    const SHIFT: i16 = 1;
    let mut unit = [0; 1];
    if symbol.len_utf16() != 1 {
        return None;
    }
    symbol.encode_utf16(&mut unit);
    // SAFETY: both only read the current keyboard layout.
    unsafe {
        let found = VkKeyScanW(unit[0]);
        // -1 is "no such key"; its high byte is not just ⇧ either.
        if found >> 8 != SHIFT {
            return None;
        }
        // The high word marks an accent that waits for its letter.
        let plain = MapVirtualKeyW((found & 0xFF) as u32, MAPVK_VK_TO_CHAR) & 0xFFFF;
        char::from_u32(plain).filter(|c| *c != '\0')
    }
}
