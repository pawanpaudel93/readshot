//! Pointer events, buttons and cursor shapes.

use crate::geometry::{Point, Rectangle, Vector};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Button {
    Left,
    Right,
    Middle,
    Back,
    Forward,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum ScrollDelta {
    Lines { x: f32, y: f32 },
    Pixels { x: f32, y: f32 },
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Event {
    CursorEntered,
    CursorLeft,
    CursorMoved { position: Point },
    ButtonPressed(Button),
    ButtonReleased(Button),
    WheelScrolled { delta: ScrollDelta },
}

/// The cursor shape a widget asks for.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum Interaction {
    /// No wish: whatever is underneath decides.
    #[default]
    None,
    Hidden,
    Idle,
    Pointer,
    Grab,
    Grabbing,
    Crosshair,
    Text,
    Move,
    NotAllowed,
    ResizingHorizontally,
    ResizingVertically,
    ResizingDiagonallyUp,
    ResizingDiagonallyDown,
}

/// The pointer as a canvas sees it.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum Cursor {
    Available(Point),
    /// Over something drawn above the canvas.
    Levitating(Point),
    #[default]
    Unavailable,
}

impl Cursor {
    pub fn position(self) -> Option<Point> {
        match self {
            Self::Available(p) => Some(p),
            Self::Levitating(_) | Self::Unavailable => None,
        }
    }

    pub fn position_over(self, bounds: Rectangle) -> Option<Point> {
        self.position().filter(|p| bounds.contains(*p))
    }

    /// Position relative to the top left of `bounds`, when over it.
    pub fn position_in(self, bounds: Rectangle) -> Option<Point> {
        self.position_over(bounds)
            .map(|p| p - Vector::new(bounds.x, bounds.y))
    }

    pub fn position_from(self, origin: Point) -> Option<Point> {
        self.position().map(|p| p - Vector::new(origin.x, origin.y))
    }

    pub fn is_over(self, bounds: Rectangle) -> bool {
        self.position_over(bounds).is_some()
    }
}
