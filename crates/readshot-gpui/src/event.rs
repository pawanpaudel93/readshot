//! Input events in the app's own terms, and what became of them.

use crate::{keyboard, mouse, window};

#[derive(Clone, Debug, PartialEq)]
pub enum Event {
    Keyboard(keyboard::Event),
    Mouse(mouse::Event),
    Window(window::Event),
}

/// Whether a widget already used an event.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Status {
    Ignored,
    Captured,
}

pub use crate::subscription::listen_with;
