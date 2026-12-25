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
/// text it should move.
pub(crate) fn notches(lines: gpui::Point<f32>) -> Point {
    let per_notch = crate::native::lines_per_notch();
    Point::new(lines.x / per_notch.x, lines.y / per_notch.y)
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

/// The corners of a box of this size. GPUI draws nothing, or a pointed
/// shape, for a radius over half a side.
pub(crate) fn corners(r: Radius, of: geo::Size) -> gpui::Corners<Pixels> {
    let most = (of.width.min(of.height) / 2.0).max(0.0);
    let fit = |r: f32| px(r.min(most));
    gpui::Corners {
        top_left: fit(r.top_left),
        top_right: fit(r.top_right),
        bottom_right: fit(r.bottom_right),
        bottom_left: fit(r.bottom_left),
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

/// The usual interface fonts of Linux desktops, best first.
const LINUX_SANS: [&str; 14] = [
    "Adwaita Sans",
    "Cantarell",
    "Ubuntu Sans",
    "Ubuntu",
    "Noto Sans",
    "Inter",
    "DejaVu Sans",
    "Liberation Sans",
    "Arial",
    "Open Sans",
    "Roboto",
    "Fira Sans",
    "Nimbus Sans",
    "FreeSans",
];

const LINUX_MONOSPACE: [&str; 3] = ["DejaVu Sans Mono", "Noto Sans Mono", "Liberation Mono"];

/// The fonts of text that names none.
struct Defaults {
    sans: &'static str,
    monospace: &'static str,
}

static DEFAULTS: std::sync::OnceLock<Defaults> = std::sync::OnceLock::new();

/// Picks the fonts of text that names none, out of the `installed` ones.
/// GPUI has fallbacks of its own on Linux, but they lose the weight (bold
/// text would come out regular), and it panics when none is installed.
/// `own` is a font the app brings along.
pub(crate) fn choose_fonts(installed: &[String], own: Option<&'static str>) {
    if cfg!(target_os = "linux") {
        // Set by the first app of the process.
        let _ = DEFAULTS.set(Defaults {
            sans: choose(&LINUX_SANS, installed, own),
            monospace: choose(&LINUX_MONOSPACE, installed, own),
        });
    }
}

/// The first `usual` font there is, else the app's own. Not just any
/// other: GPUI refuses those without Latin letters.
fn choose(usual: &[&'static str], installed: &[String], own: Option<&'static str>) -> &'static str {
    let there = |f: &&&str| installed.iter().any(|i| i == **f);
    let found = usual.iter().find(there).copied();
    found.or(own).unwrap_or(".SystemUIFont")
}

pub(crate) fn font(f: Font) -> gpui::Font {
    let family = match f.family {
        font::Family::SansSerif => DEFAULTS.get().map_or(".SystemUIFont", |d| d.sans),
        font::Family::Monospace if cfg!(target_os = "macos") => "Menlo",
        font::Family::Monospace if cfg!(target_os = "windows") => "Consolas",
        font::Family::Monospace => DEFAULTS.get().map_or(LINUX_MONOSPACE[0], |d| d.monospace),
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_corner_takes_half_the_shorter_side_at_most() {
        let pill = corners(Radius::from(999.0), geo::Size::new(180.0, 32.0));
        assert_eq!(pill, gpui::Corners::all(px(16.0)));
        let card = corners(Radius::from(8.0), geo::Size::new(180.0, 32.0));
        assert_eq!(card, gpui::Corners::all(px(8.0)));
    }

    #[test]
    fn without_a_usual_font_the_apps_own_does() {
        let pick = |f: &[&str]| {
            let installed: Vec<_> = f.iter().map(|f| (*f).to_owned()).collect();
            choose(&LINUX_SANS, &installed, Some("Own"))
        };
        assert_eq!(pick(&["Arial", "Droid Sans Fallback", "Inter"]), "Inter");
        assert_eq!(pick(&["Droid Sans Fallback"]), "Own");
    }
}
