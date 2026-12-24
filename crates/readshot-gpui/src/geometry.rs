//! Plain value types for layout and color: sizes, points, lengths,
//! padding, borders, shadows. No GPUI handles, so they are free to use in
//! tests and off the UI thread.

use std::ops::{Add, AddAssign, Mul, Sub};

/// A size, distance or font size in logical pixels.
#[derive(Clone, Copy, Debug, Default, PartialEq, PartialOrd)]
pub struct Pixels(pub f32);

impl From<f32> for Pixels {
    fn from(v: f32) -> Self {
        Self(v)
    }
}

impl From<u32> for Pixels {
    fn from(v: u32) -> Self {
        Self(v as f32)
    }
}

impl From<Pixels> for f32 {
    fn from(v: Pixels) -> Self {
        v.0
    }
}

/// An angle in radians.
#[derive(Clone, Copy, Debug, Default, PartialEq, PartialOrd)]
pub struct Radians(pub f32);

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct Point<T = f32> {
    pub x: T,
    pub y: T,
}

impl Point {
    pub const ORIGIN: Self = Self::new(0.0, 0.0);

    pub fn distance(self, other: Self) -> f32 {
        (self.x - other.x).hypot(self.y - other.y)
    }
}

impl<T> Point<T> {
    pub const fn new(x: T, y: T) -> Self {
        Self { x, y }
    }
}

impl<T: Add<Output = T>> Add<Vector<T>> for Point<T> {
    type Output = Self;
    fn add(self, v: Vector<T>) -> Self {
        Self::new(self.x + v.x, self.y + v.y)
    }
}

impl<T: Sub<Output = T>> Sub<Vector<T>> for Point<T> {
    type Output = Self;
    fn sub(self, v: Vector<T>) -> Self {
        Self::new(self.x - v.x, self.y - v.y)
    }
}

impl<T: Sub<Output = T>> Sub for Point<T> {
    type Output = Vector<T>;
    fn sub(self, o: Self) -> Vector<T> {
        Vector::new(self.x - o.x, self.y - o.y)
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct Vector<T = f32> {
    pub x: T,
    pub y: T,
}

impl<T> Vector<T> {
    pub const fn new(x: T, y: T) -> Self {
        Self { x, y }
    }
}

impl Vector {
    pub const ZERO: Self = Self::new(0.0, 0.0);
}

impl Mul<f32> for Vector {
    type Output = Self;
    fn mul(self, k: f32) -> Self {
        Self::new(self.x * k, self.y * k)
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct Size<T = f32> {
    pub width: T,
    pub height: T,
}

impl<T> Size<T> {
    pub const fn new(width: T, height: T) -> Self {
        Self { width, height }
    }
}

impl Size {
    pub const ZERO: Self = Self::new(0.0, 0.0);
}

impl From<(f32, f32)> for Size {
    fn from((w, h): (f32, f32)) -> Self {
        Self::new(w, h)
    }
}

impl From<(u32, u32)> for Size {
    fn from((w, h): (u32, u32)) -> Self {
        Self::new(w as f32, h as f32)
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Rectangle<T = f32> {
    pub x: T,
    pub y: T,
    pub width: T,
    pub height: T,
}

impl Rectangle {
    pub const fn new(top_left: Point, size: Size) -> Self {
        Self {
            x: top_left.x,
            y: top_left.y,
            width: size.width,
            height: size.height,
        }
    }

    pub const fn with_size(size: Size) -> Self {
        Self::new(Point::ORIGIN, size)
    }

    pub const fn position(&self) -> Point {
        Point::new(self.x, self.y)
    }

    pub const fn size(&self) -> Size {
        Size::new(self.width, self.height)
    }

    pub fn center(&self) -> Point {
        Point::new(self.x + self.width / 2.0, self.y + self.height / 2.0)
    }

    pub fn center_x(&self) -> f32 {
        self.x + self.width / 2.0
    }

    pub fn center_y(&self) -> f32 {
        self.y + self.height / 2.0
    }

    /// Left and top edges are inside, right and bottom are not.
    pub fn contains(&self, p: Point) -> bool {
        self.x <= p.x && p.x < self.x + self.width && self.y <= p.y && p.y < self.y + self.height
    }

    pub fn intersection(&self, o: &Self) -> Option<Self> {
        let x = self.x.max(o.x);
        let y = self.y.max(o.y);
        let width = (self.x + self.width).min(o.x + o.width) - x;
        let height = (self.y + self.height).min(o.y + o.height) - y;
        (width > 0.0 && height > 0.0).then_some(Self {
            x,
            y,
            width,
            height,
        })
    }

    pub fn intersects(&self, o: &Self) -> bool {
        self.intersection(o).is_some()
    }

    pub fn expand(self, by: f32) -> Self {
        Self {
            x: self.x - by,
            y: self.y - by,
            width: self.width + by * 2.0,
            height: self.height + by * 2.0,
        }
    }
}

/// How much room a widget asks for along one axis.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Length {
    /// All the room left.
    Fill,
    /// A share of the room left.
    FillPortion(u16),
    /// Only what the content needs.
    Shrink,
    Fixed(f32),
}

impl Length {
    /// The share of the left-over room this takes; 0 for none.
    pub const fn fill_factor(&self) -> u16 {
        match self {
            Self::Fill => 1,
            Self::FillPortion(n) => *n,
            Self::Shrink | Self::Fixed(_) => 0,
        }
    }

    pub const fn is_fill(&self) -> bool {
        self.fill_factor() != 0
    }

    /// The length a wrapper takes when it holds `other`: a content-sized
    /// wrapper of something that fills must fill too.
    pub const fn enclose(self, other: Self) -> Self {
        match (self, other) {
            (Self::Shrink, Self::Fill | Self::FillPortion(_)) => Self::Fill,
            _ => self,
        }
    }
}

impl From<Pixels> for Length {
    fn from(p: Pixels) -> Self {
        Self::Fixed(p.0)
    }
}

impl From<f32> for Length {
    fn from(p: f32) -> Self {
        Self::Fixed(p)
    }
}

impl From<u32> for Length {
    fn from(p: u32) -> Self {
        Self::Fixed(p as f32)
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Padding {
    pub top: f32,
    pub right: f32,
    pub bottom: f32,
    pub left: f32,
}

impl Padding {
    pub const ZERO: Self = Self::new(0.0);

    pub const fn new(p: f32) -> Self {
        Self {
            top: p,
            right: p,
            bottom: p,
            left: p,
        }
    }

    pub const fn horizontal(&self) -> f32 {
        self.left + self.right
    }

    pub const fn vertical(&self) -> f32 {
        self.top + self.bottom
    }

    pub const fn top(self, top: f32) -> Self {
        Self { top, ..self }
    }

    pub const fn right(self, right: f32) -> Self {
        Self { right, ..self }
    }

    pub const fn bottom(self, bottom: f32) -> Self {
        Self { bottom, ..self }
    }

    pub const fn left(self, left: f32) -> Self {
        Self { left, ..self }
    }
}

impl From<f32> for Padding {
    fn from(p: f32) -> Self {
        Self::new(p)
    }
}

impl From<u16> for Padding {
    fn from(p: u16) -> Self {
        Self::new(p as f32)
    }
}

impl From<[f32; 2]> for Padding {
    /// `[vertical, horizontal]`.
    fn from([v, h]: [f32; 2]) -> Self {
        Self {
            top: v,
            right: h,
            bottom: v,
            left: h,
        }
    }
}

impl From<[u16; 2]> for Padding {
    fn from([v, h]: [u16; 2]) -> Self {
        [v as f32, h as f32].into()
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum Alignment {
    #[default]
    Start,
    Center,
    End,
}

pub mod alignment {
    pub use super::Alignment;

    #[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
    pub enum Horizontal {
        #[default]
        Left,
        Center,
        Right,
    }

    #[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
    pub enum Vertical {
        #[default]
        Top,
        Center,
        Bottom,
    }

    impl From<Alignment> for Horizontal {
        fn from(a: Alignment) -> Self {
            match a {
                Alignment::Start => Self::Left,
                Alignment::Center => Self::Center,
                Alignment::End => Self::Right,
            }
        }
    }

    impl From<Alignment> for Vertical {
        fn from(a: Alignment) -> Self {
            match a {
                Alignment::Start => Self::Top,
                Alignment::Center => Self::Center,
                Alignment::End => Self::Bottom,
            }
        }
    }

    impl From<Horizontal> for Alignment {
        fn from(a: Horizontal) -> Self {
            match a {
                Horizontal::Left => Self::Start,
                Horizontal::Center => Self::Center,
                Horizontal::Right => Self::End,
            }
        }
    }

    impl From<Vertical> for Alignment {
        fn from(a: Vertical) -> Self {
            match a {
                Vertical::Top => Self::Start,
                Vertical::Center => Self::Center,
                Vertical::Bottom => Self::End,
            }
        }
    }
}

/// sRGB color, each channel 0 to 1, alpha not premultiplied.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Color {
    pub r: f32,
    pub g: f32,
    pub b: f32,
    pub a: f32,
}

impl Color {
    pub const BLACK: Self = Self::from_rgb(0.0, 0.0, 0.0);
    pub const WHITE: Self = Self::from_rgb(1.0, 1.0, 1.0);
    pub const TRANSPARENT: Self = Self::from_rgba(0.0, 0.0, 0.0, 0.0);

    pub const fn from_rgb(r: f32, g: f32, b: f32) -> Self {
        Self { r, g, b, a: 1.0 }
    }

    pub const fn from_rgba(r: f32, g: f32, b: f32, a: f32) -> Self {
        Self { r, g, b, a }
    }

    pub const fn from_rgb8(r: u8, g: u8, b: u8) -> Self {
        Self::from_rgba8(r, g, b, 1.0)
    }

    pub const fn from_rgba8(r: u8, g: u8, b: u8, a: f32) -> Self {
        Self {
            r: r as f32 / 255.0,
            g: g as f32 / 255.0,
            b: b as f32 / 255.0,
            a,
        }
    }

    pub fn into_rgba8(self) -> [u8; 4] {
        let c = |v: f32| (v.clamp(0.0, 1.0) * 255.0).round() as u8;
        [c(self.r), c(self.g), c(self.b), c(self.a)]
    }

    pub const fn scale_alpha(self, k: f32) -> Self {
        Self {
            a: self.a * k,
            ..self
        }
    }
}

/// Corner radii.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Radius {
    pub top_left: f32,
    pub top_right: f32,
    pub bottom_right: f32,
    pub bottom_left: f32,
}

impl From<f32> for Radius {
    fn from(r: f32) -> Self {
        Self {
            top_left: r,
            top_right: r,
            bottom_right: r,
            bottom_left: r,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Border {
    pub color: Color,
    pub width: f32,
    pub radius: Radius,
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Shadow {
    pub color: Color,
    pub offset: Vector,
    pub blur_radius: f32,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Background {
    Color(Color),
    Gradient(gradient::Linear),
}

impl From<Color> for Background {
    fn from(c: Color) -> Self {
        Self::Color(c)
    }
}

impl From<gradient::Linear> for Background {
    fn from(g: gradient::Linear) -> Self {
        Self::Gradient(g)
    }
}

impl Background {
    pub fn scale_alpha(self, k: f32) -> Self {
        match self {
            Self::Color(c) => Self::Color(c.scale_alpha(k)),
            Self::Gradient(g) => Self::Gradient(gradient::Linear {
                from: g.from.scale_alpha(k),
                to: g.to.scale_alpha(k),
                ..g
            }),
        }
    }
}

pub mod gradient {
    use super::{Color, Radians};

    /// Two-stop linear gradient; the angle is CSS-like (0 points up, π
    /// points down).
    #[derive(Clone, Copy, Debug, PartialEq)]
    pub struct Linear {
        pub angle: Radians,
        pub from: Color,
        pub to: Color,
    }

    impl Linear {
        pub fn new(angle: Radians) -> Self {
            Self {
                angle,
                from: Color::TRANSPARENT,
                to: Color::TRANSPARENT,
            }
        }

        /// GPUI gradients have two stops: offsets under one half set the
        /// start color, the rest the end color.
        pub fn add_stop(mut self, offset: f32, color: Color) -> Self {
            if offset < 0.5 {
                self.from = color;
            } else {
                self.to = color;
            }
            self
        }
    }
}

/// How an image is fitted into the box it is drawn in.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum ContentFit {
    /// As large as fits, keeping the aspect ratio.
    #[default]
    Contain,
    /// Covers the box, keeping the aspect ratio; the overflow is cut.
    Cover,
    /// Stretched to the box.
    Fill,
    /// The image's own size.
    None,
    /// `Contain`, but never larger than the image's own size.
    ScaleDown,
}

impl ContentFit {
    pub fn fit(&self, content: Size, bounds: Size) -> Size {
        let ratio = |f: fn(f32, f32) -> f32| {
            f(
                bounds.width / content.width.max(f32::EPSILON),
                bounds.height / content.height.max(f32::EPSILON),
            )
        };
        let scaled = |k: f32| Size::new(content.width * k, content.height * k);
        match self {
            Self::Contain => scaled(ratio(f32::min)),
            Self::Cover => scaled(ratio(f32::max)),
            Self::Fill => bounds,
            Self::None => content,
            Self::ScaleDown => scaled(ratio(f32::min).min(1.0)),
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct Font {
    pub family: font::Family,
    pub weight: font::Weight,
}

impl Font {
    /// The platform's UI font.
    pub const DEFAULT: Self = Self {
        family: font::Family::SansSerif,
        weight: font::Weight::Normal,
    };

    pub const MONOSPACE: Self = Self {
        family: font::Family::Monospace,
        weight: font::Weight::Normal,
    };

    pub const fn with_name(name: &'static str) -> Self {
        Self {
            family: font::Family::Name(name),
            weight: font::Weight::Normal,
        }
    }
}

pub mod font {
    pub use super::Font;

    #[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
    pub enum Family {
        #[default]
        SansSerif,
        Monospace,
        Name(&'static str),
    }

    #[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
    pub enum Weight {
        #[default]
        Normal,
        Medium,
        Semibold,
        Bold,
    }
}

impl AddAssign<Vector> for Point {
    fn add_assign(&mut self, v: Vector) {
        self.x += v.x;
        self.y += v.y;
    }
}

impl std::ops::Add<Vector> for Rectangle {
    type Output = Self;
    fn add(self, v: Vector) -> Self {
        Self::new(self.position() + v, self.size())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_wrapper_of_something_that_fills_fills_too() {
        assert_eq!(Length::Shrink.enclose(Length::Fill), Length::Fill);
        assert_eq!(Length::Shrink.enclose(Length::FillPortion(3)), Length::Fill);
        assert_eq!(Length::Fixed(4.0).enclose(Length::Fill), Length::Fixed(4.0));
        assert_eq!(Length::Shrink.enclose(Length::Shrink), Length::Shrink);
    }

    #[test]
    fn content_fit_keeps_the_aspect_ratio() {
        let image = Size::new(400.0, 200.0);
        let bounds = Size::new(100.0, 100.0);
        assert_eq!(
            ContentFit::Contain.fit(image, bounds),
            Size::new(100.0, 50.0)
        );
        assert_eq!(
            ContentFit::Cover.fit(image, bounds),
            Size::new(200.0, 100.0)
        );
        assert_eq!(ContentFit::Fill.fit(image, bounds), bounds);
        assert_eq!(
            ContentFit::ScaleDown.fit(Size::new(10.0, 5.0), bounds),
            Size::new(10.0, 5.0)
        );
    }

    #[test]
    fn a_rectangle_holds_its_left_and_top_edge_only() {
        let r = Rectangle::new(Point::new(10.0, 10.0), Size::new(5.0, 5.0));
        assert!(r.contains(Point::new(10.0, 10.0)));
        assert!(!r.contains(Point::new(15.0, 12.0)));
        assert_eq!(r.intersection(&r.expand(2.0)), Some(r));
    }
}
