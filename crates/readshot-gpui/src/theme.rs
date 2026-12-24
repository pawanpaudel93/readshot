//! The window theme: a name, whether it is dark, and the few colors
//! widgets fall back to when the app gives them no style.

use std::sync::Arc;

use crate::geometry::Color;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Palette {
    pub background: Color,
    pub text: Color,
    pub primary: Color,
    pub success: Color,
    pub warning: Color,
    pub danger: Color,
}

impl Palette {
    pub const LIGHT: Self = Self {
        background: Color::WHITE,
        text: Color::BLACK,
        primary: Color::from_rgb8(0x58, 0x65, 0xF2),
        success: Color::from_rgb8(0x12, 0x66, 0x4F),
        warning: Color::from_rgb8(0xB7, 0x7E, 0x33),
        danger: Color::from_rgb8(0xC3, 0x42, 0x3F),
    };

    pub const DARK: Self = Self {
        background: Color::from_rgb8(0x2B, 0x2D, 0x31),
        text: Color::from_rgb8(0xE6, 0xE6, 0xE6),
        primary: Color::from_rgb8(0x58, 0x65, 0xF2),
        success: Color::from_rgb8(0x12, 0x66, 0x4F),
        warning: Color::from_rgb8(0xFF, 0xC1, 0x4E),
        danger: Color::from_rgb8(0xC3, 0x42, 0x3F),
    };
}

/// The OS appearance; `None` when the OS doesn't say.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum Mode {
    #[default]
    None,
    Light,
    Dark,
}

/// What fills a window behind its widgets.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Style {
    pub background_color: Color,
    pub text_color: Color,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Theme {
    Light,
    Dark,
    Custom(Arc<Custom>),
}

#[derive(Clone, Debug, PartialEq)]
pub struct Custom {
    name: String,
    palette: Palette,
}

impl Theme {
    pub fn custom(name: impl Into<String>, palette: Palette) -> Self {
        Self::Custom(Arc::new(Custom {
            name: name.into(),
            palette,
        }))
    }

    pub fn palette(&self) -> Palette {
        match self {
            Self::Light => Palette::LIGHT,
            Self::Dark => Palette::DARK,
            Self::Custom(c) => c.palette,
        }
    }

    pub fn is_dark(&self) -> bool {
        let bg = self.palette().background;
        0.299 * bg.r + 0.587 * bg.g + 0.114 * bg.b < 0.5
    }
}

/// What a theme says about a whole window.
pub trait Base {
    fn base(&self) -> Style;
    fn name(&self) -> &str;
}

impl Base for Theme {
    fn base(&self) -> Style {
        let p = self.palette();
        Style {
            background_color: p.background,
            text_color: p.text,
        }
    }

    fn name(&self) -> &str {
        match self {
            Self::Light => "Light",
            Self::Dark => "Dark",
            Self::Custom(c) => &c.name,
        }
    }
}
