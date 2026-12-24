//! Our value types to GPUI's.

use gpui::{px, Bounds, Pixels};

use crate::geometry::{self as geo, font, Background, Color, Font, Point, Radius, Rectangle};
use crate::mouse;

pub(crate) fn hsla(c: Color) -> gpui::Hsla {
    gpui::Rgba {
        r: c.r,
        g: c.g,
        b: c.b,
        a: c.a,
    }
    .into()
}

pub(crate) fn point(p: Point) -> gpui::Point<Pixels> {
    gpui::point(px(p.x), px(p.y))
}

/// Notches of a wheel. Linux and Windows count a notch as the lines of
/// text it should move, three unless the user says otherwise.
pub(crate) fn notches(lines: gpui::Point<f32>) -> Point {
    let per_notch = if cfg!(target_os = "macos") { 1.0 } else { 3.0 };
    Point::new(lines.x / per_notch, lines.y / per_notch)
}

pub(crate) fn from_point(p: gpui::Point<Pixels>) -> Point {
    Point::new(f32::from(p.x), f32::from(p.y))
}

pub(crate) fn size(s: geo::Size) -> gpui::Size<Pixels> {
    gpui::size(px(s.width), px(s.height))
}

pub(crate) fn from_size(s: gpui::Size<Pixels>) -> geo::Size {
    geo::Size::new(f32::from(s.width), f32::from(s.height))
}

pub(crate) fn bounds(r: Rectangle) -> Bounds<Pixels> {
    Bounds {
        origin: point(r.position()),
        size: size(r.size()),
    }
}

pub(crate) fn corners(r: Radius) -> gpui::Corners<Pixels> {
    gpui::Corners {
        top_left: px(r.top_left),
        top_right: px(r.top_right),
        bottom_right: px(r.bottom_right),
        bottom_left: px(r.bottom_left),
    }
}

pub(crate) fn background(b: Background) -> gpui::Background {
    match b {
        Background::Color(c) => hsla(c).into(),
        Background::Gradient(g) => gpui::linear_gradient(
            g.angle.0.to_degrees(),
            gpui::linear_color_stop(hsla(g.from), 0.0),
            gpui::linear_color_stop(hsla(g.to), 1.0),
        ),
    }
}

/// The platform's monospace font.
const MONOSPACE: &str = if cfg!(target_os = "macos") {
    "Menlo"
} else if cfg!(target_os = "windows") {
    "Consolas"
} else {
    "DejaVu Sans Mono"
};

/// The usual interface fonts of Linux desktops, best first.
const LINUX_SANS: [&str; 9] = [
    "Adwaita Sans",
    "Cantarell",
    "Ubuntu Sans",
    "Ubuntu",
    "Noto Sans",
    "Inter",
    "DejaVu Sans",
    "Liberation Sans",
    "Arial",
];

static SANS: std::sync::OnceLock<&str> = std::sync::OnceLock::new();

/// Picks the font of text that names none, out of the `installed` ones.
/// GPUI has a fallback of its own on Linux, but it loses the weight:
/// bold text would come out regular.
pub(crate) fn choose_sans(installed: &[String]) {
    if cfg!(target_os = "linux") {
        if let Some(f) = LINUX_SANS
            .into_iter()
            .find(|f| installed.iter().any(|i| i == f))
        {
            // Set by the first app of the process.
            let _ = SANS.set(f);
        }
    }
}

pub(crate) fn font(f: Font) -> gpui::Font {
    let family = match f.family {
        font::Family::SansSerif => SANS.get().copied().unwrap_or(".SystemUIFont"),
        font::Family::Monospace => MONOSPACE,
        font::Family::Name(n) => n,
    };
    gpui::Font {
        weight: match f.weight {
            font::Weight::Normal => gpui::FontWeight::NORMAL,
            font::Weight::Medium => gpui::FontWeight::MEDIUM,
            font::Weight::Semibold => gpui::FontWeight::SEMIBOLD,
            font::Weight::Bold => gpui::FontWeight::BOLD,
        },
        ..gpui::font(family)
    }
}

/// `None` leaves the shape to whatever is underneath.
pub(crate) fn cursor(i: mouse::Interaction) -> Option<gpui::CursorStyle> {
    use gpui::CursorStyle as C;
    use mouse::Interaction as I;
    Some(match i {
        I::None => return None,
        I::Idle => C::Arrow,
        I::Pointer => C::PointingHand,
        I::Grab => C::OpenHand,
        I::Grabbing | I::Move => C::ClosedHand,
        // GPUI has no invisible cursor; the app draws its own crosshair
        // where it asks for one.
        I::Crosshair | I::Hidden => C::Crosshair,
        I::Text => C::IBeam,
        I::NotAllowed => C::OperationNotAllowed,
        I::ResizingHorizontally => C::ResizeLeftRight,
        I::ResizingVertically => C::ResizeUpDown,
        I::ResizingDiagonallyUp => C::ResizeUpRightDownLeft,
        I::ResizingDiagonallyDown => C::ResizeUpLeftDownRight,
    })
}

pub(crate) fn button(b: gpui::MouseButton) -> mouse::Button {
    use gpui::{MouseButton as B, NavigationDirection as N};
    match b {
        B::Left => mouse::Button::Left,
        B::Right => mouse::Button::Right,
        B::Middle => mouse::Button::Middle,
        B::Navigate(N::Back) => mouse::Button::Back,
        B::Navigate(N::Forward) => mouse::Button::Forward,
    }
}
