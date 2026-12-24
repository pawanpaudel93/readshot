//! Windows: how one is opened, and requests to one that is open.

use std::sync::atomic::{AtomicU64, Ordering};

pub use raw_window_handle;
use raw_window_handle::HasWindowHandle;

use crate::geometry::{Point, Size};
use crate::host::HostRequest;
use crate::subscription::{listen, HostEvent, Subscription};
use crate::task::{ask, request, Task};

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Id(u64);

impl Id {
    pub fn unique() -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(1);
        Self(NEXT.fetch_add(1, Ordering::Relaxed))
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum Position {
    /// Where the system puts it.
    #[default]
    Default,
    Centered,
    /// From the top left of the main display, in logical px.
    Specific(Point),
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Level {
    #[default]
    Normal,
    AlwaysOnTop,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    Windowed,
    Hidden,
}

/// Settings only some systems have; the others ignore them.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PlatformSpecific {
    /// macOS: content fills the title bar, which shows only its buttons.
    pub content_under_title_bar: bool,
    /// Linux: the name the desktop groups windows by.
    pub application_id: String,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Settings {
    pub size: Size,
    pub min_size: Option<Size>,
    pub position: Position,
    pub resizable: bool,
    pub decorations: bool,
    pub transparent: bool,
    pub level: Level,
    pub closeable: bool,
    pub minimizable: bool,
    /// Whether the system's close button closes the window without the
    /// app doing it.
    pub exit_on_close_request: bool,
    pub icon: Option<Icon>,
    pub platform_specific: PlatformSpecific,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            size: Size::new(1024.0, 768.0),
            min_size: None,
            position: Position::Default,
            resizable: true,
            decorations: true,
            transparent: false,
            level: Level::Normal,
            closeable: true,
            minimizable: true,
            exit_on_close_request: true,
            icon: None,
            platform_specific: PlatformSpecific::default(),
        }
    }
}

/// A window icon in RGBA.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Icon(std::sync::Arc<image::RgbaImage>);

impl Icon {
    pub(crate) fn image(&self) -> std::sync::Arc<image::RgbaImage> {
        self.0.clone()
    }

    pub fn into_raw(self) -> (Vec<u8>, Size<u32>) {
        let (w, h) = self.0.dimensions();
        (self.0.as_raw().clone(), Size::new(w, h))
    }
}

pub mod icon {
    use super::Icon;

    #[derive(Debug, thiserror::Error)]
    pub enum Error {
        #[error("{len} bytes do not make a {width}x{height} RGBA image")]
        WrongSize { len: usize, width: u32, height: u32 },
    }

    pub fn from_rgba(rgba: Vec<u8>, width: u32, height: u32) -> Result<Icon, Error> {
        let len = rgba.len();
        image::RgbaImage::from_raw(width, height, rgba)
            .filter(|_| len == width as usize * height as usize * 4 && len > 0)
            .map(|i| Icon(i.into()))
            .ok_or(Error::WrongSize { len, width, height })
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Event {
    Resized(Size),
    /// The display scale changed.
    Rescaled(f32),
    Focused,
    Unfocused,
}

/// Opens a window. The task gives its id back once it is on screen.
pub fn open(settings: Settings) -> (Id, Task<Id>) {
    let id = Id::unique();
    let open = ask(|done| HostRequest::Open {
        id,
        settings: Box::new(settings),
        done,
    });
    (id, open)
}

pub fn close<T: Send + 'static>(id: Id) -> Task<T> {
    request(HostRequest::Close(id))
}

/// Moves the window with the pointer until its button is up.
pub fn drag<T: Send + 'static>(id: Id) -> Task<T> {
    request(HostRequest::Drag(id))
}

pub fn gain_focus<T: Send + 'static>(id: Id) -> Task<T> {
    request(HostRequest::Focus(id))
}

pub fn size(id: Id) -> Task<Size> {
    ask(|tx| HostRequest::Size(id, tx))
}

/// The top left corner, `None` where the system doesn't tell.
pub fn position(id: Id) -> Task<Option<Point>> {
    ask(|tx| HostRequest::Position(id, tx))
}

pub fn move_to<T: Send + 'static>(id: Id, to: Point) -> Task<T> {
    request(HostRequest::MoveTo(id, to))
}

pub fn set_mode<T: Send + 'static>(id: Id, mode: Mode) -> Task<T> {
    request(HostRequest::SetMode(id, mode))
}

/// Lets clicks through to whatever is behind the window.
pub fn enable_mouse_passthrough<T: Send + 'static>(id: Id) -> Task<T> {
    request(HostRequest::Passthrough(id))
}

/// Runs `f` with the system's own handle of the window.
pub fn run<T: Send + 'static>(
    id: Id,
    f: impl FnOnce(&dyn HasWindowHandle) -> T + Send + 'static,
) -> Task<T> {
    ask(|tx| {
        HostRequest::Run(
            id,
            Box::new(move |w| {
                // The receiver is gone when the app no longer cares.
                let _ = tx.send(f(w));
            }),
        )
    })
}

pub fn close_events() -> Subscription<Id> {
    listen(|e| match e {
        HostEvent::Closed(id) => Some(*id),
        _ => None,
    })
}

/// The system's close button, or its shortcut.
pub fn close_requests() -> Subscription<Id> {
    listen(|e| match e {
        HostEvent::CloseRequested(id) => Some(*id),
        _ => None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_icon_must_have_every_pixel() {
        assert!(icon::from_rgba(vec![0; 16], 2, 2).is_ok());
        assert!(icon::from_rgba(vec![0; 15], 2, 2).is_err());
        assert!(icon::from_rgba(vec![0; 20], 2, 2).is_err());
        assert!(icon::from_rgba(Vec::new(), 0, 0).is_err());
    }
}
