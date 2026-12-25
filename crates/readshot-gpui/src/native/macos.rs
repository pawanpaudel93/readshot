//! AppKit. GPUI runs all of this on the main thread.

use objc2::rc::Retained;
use objc2::MainThreadMarker;
use objc2_app_kit::{NSFloatingWindowLevel, NSScreen, NSView, NSWindow, NSWindowStyleMask};
use objc2_foundation::NSPoint;
use raw_window_handle::RawWindowHandle;

use super::Handle;
use crate::geometry::Point;
use crate::window::{Level, Position, Settings};

/// macOS counts in notches.
pub(crate) fn lines_per_notch() -> Point {
    Point::new(1.0, 1.0)
}

pub(super) fn kind(_: &Settings) -> gpui::WindowKind {
    // `opened` sets the level: GPUI's pop-ups show on every Space and
    // above the menus.
    gpui::WindowKind::Normal
}

fn window(w: &Handle) -> Option<Retained<NSWindow>> {
    let RawWindowHandle::AppKit(h) = w.raw else {
        return None;
    };
    // SAFETY: `ns_view` is the view of this process's open window (see
    // `Handle`), and this is the main thread.
    let view: &NSView = unsafe { h.ns_view.cast().as_ref() };
    view.window()
}

/// The top of the main display, in AppKit's coordinates, which grow
/// upwards from its bottom left.
fn top() -> Option<f64> {
    let screens = NSScreen::screens(MainThreadMarker::new()?);
    let main = screens.firstObject()?;
    Some(main.frame().size.height)
}

pub(crate) fn opened(w: &Handle, s: &Settings, _: Option<Point>) {
    let Some(win) = window(w) else {
        return;
    };
    if !s.decorations {
        // GPUI gives a window without a title bar a hidden one, which
        // rounds its corners and keeps it below the menu bar.
        let keys = win.firstResponder();
        let mut style = NSWindowStyleMask::Borderless;
        if s.resizable {
            style |= NSWindowStyleMask::Resizable;
        }
        win.setStyleMask(style);
        // Changing the style drops the view that gets the keys.
        win.makeFirstResponder(keys.as_deref());
    }
    if s.level == Level::AlwaysOnTop {
        win.setLevel(NSFloatingWindowLevel);
    }
    if let Position::Specific(at) = s.position {
        move_to(w, at);
    }
    win.makeKeyAndOrderFront(None);
}

pub(crate) fn move_to(w: &Handle, to: Point) {
    if let (Some(win), Some(top)) = (window(w), top()) {
        win.setFrameTopLeftPoint(NSPoint::new(f64::from(to.x), top - f64::from(to.y)));
    }
}

pub(crate) fn position(w: &Handle) -> Option<Point> {
    let frame = window(w)?.frame();
    let y = top()? - frame.origin.y - frame.size.height;
    Some(Point::new(frame.origin.x as f32, y as f32))
}

pub(crate) fn set_visible(w: &Handle, visible: bool) {
    if let Some(win) = window(w) {
        if visible {
            win.makeKeyAndOrderFront(None);
        } else {
            win.orderOut(None);
        }
    }
}

pub(crate) fn pass_clicks_through(w: &Handle) {
    if let Some(win) = window(w) {
        win.setIgnoresMouseEvents(true);
    }
}

/// Where the pointer is in the window, when it is over it.
pub(crate) fn pointer(w: &Handle) -> Option<Point> {
    let win = window(w)?;
    let at = win.mouseLocationOutsideOfEventStream();
    let size = win.contentView()?.frame().size;
    let inside = (0.0..size.width).contains(&at.x) && (0.0..size.height).contains(&at.y);
    inside.then(|| Point::new(at.x as f32, (size.height - at.y) as f32))
}

/// GPUI reports the key itself on macOS.
pub(crate) fn unshifted(_: char) -> Option<char> {
    None
}
