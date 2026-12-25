//! Readshot's widgets and windows, on [GPUI](https://www.gpui.rs).
//!
//! The app is one state, an update function that messages go through and
//! a view function per window. A view builds a tree of [`widget`]s for
//! every frame; this crate lays the tree out, draws it with GPUI and turns
//! GPUI's input into the app's messages.

// Unsafe is only for platform FFI, and each block says why it is sound.
#![deny(clippy::undocumented_unsafe_blocks)]
// Nearly all of them are one-off callback signatures.
#![allow(clippy::type_complexity)]

mod convert;
mod element;
pub mod event;
mod frame;
mod geometry;
mod host;
pub mod keyboard;
mod layout;
pub mod mouse;
mod native;
#[cfg(target_os = "linux")]
mod portal;
mod subscription;
mod task;
pub mod theme;
mod title_bar;
pub mod widget;
pub mod window;

pub use element::Element;
pub use event::Event;
pub use futures;
pub use geometry::{
    alignment, font, gradient, Alignment, Background, Border, Color, ContentFit, Font, Length,
    Padding, Pixels, Point, Radians, Radius, Rectangle, Shadow, Size, Vector,
};
pub use host::{daemon, exit, Daemon, Error, Result};
pub use subscription::{Signal, Subscription};
pub use task::Task;
pub use theme::Theme;

pub mod time {
    pub use crate::subscription::{every, poll};
}

/// The appearance the OS is set to.
pub mod system {
    pub use crate::subscription::raised;

    use crate::host::HostRequest;
    use crate::subscription::{listen, HostEvent, Subscription};
    use crate::task::{ask, Task};
    use crate::theme::Mode;

    /// Whether an X11 display answers: also in a Wayland session, where one
    /// is optional.
    #[cfg(target_os = "linux")]
    pub fn has_x11() -> bool {
        x11rb::connect(None).is_ok()
    }

    pub fn theme() -> Task<Mode> {
        ask(HostRequest::SystemTheme)
    }

    pub fn theme_changes() -> Subscription<Mode> {
        listen(|e| match e {
            HostEvent::ThemeChanged(mode) => Some(*mode),
            _ => None,
        })
    }
}

pub mod stream {
    use std::future::Future;

    use futures::channel::mpsc;
    use futures::stream::{self, Stream, StreamExt};

    /// Runs `f` and yields what it sends.
    pub fn channel<T, F: Future<Output = ()>>(
        size: usize,
        f: impl FnOnce(mpsc::Sender<T>) -> F,
    ) -> impl Stream<Item = T> {
        let (tx, rx) = mpsc::channel(size);
        let run = stream::once(f(tx)).filter_map(|()| async { None });
        stream::select(rx, run)
    }
}
