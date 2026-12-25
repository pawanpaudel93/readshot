//! The widgets the app's views are built from.

pub mod button;
pub mod canvas;
pub mod container;
pub mod field;
pub mod flex;
pub mod image;
pub(crate) mod map;
pub mod mouse_area;
pub mod operation;
pub mod pick_list;
pub mod pin;
pub mod responsive;
pub mod rows;
pub mod scrollable;
pub mod slider;
pub mod space;
pub mod stack;
pub mod text;
pub mod text_editor;
pub mod text_input;
pub mod toggle;
pub mod tooltip;

use std::borrow::Cow;

pub use button::{button, Button};
pub use canvas::Canvas;
pub use container::{container, Container};
pub use flex::{column, row, Column, Row};
pub use image::{image, Image};
pub use mouse_area::{mouse_area, opaque, MouseArea};
pub use pick_list::{pick_list, PickList};
pub use pin::{pin, Pin};
pub use responsive::{responsive, Responsive};
pub use rows::{rows, Rows};
pub use scrollable::{scrollable, Scrollable};
pub use slider::{slider, Slider};
pub use space::Space;
pub use stack::{stack, Stack};
pub use text::{rich_text, span, text, Text};
pub use text_editor::{text_editor, TextEditor};
pub use text_input::{text_input, TextInput};
pub use toggle::{checkbox, toggler, Toggle};
pub use tooltip::{tooltip, Tooltip};

pub use crate::{column, row, stack};

use crate::geometry::Color;

/// Names a widget so an [`operation`] can reach it.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Id(Cow<'static, str>);

impl Id {
    pub const fn new(id: &'static str) -> Self {
        Self(Cow::Borrowed(id))
    }
}

impl From<String> for Id {
    fn from(id: String) -> Self {
        Self(Cow::Owned(id))
    }
}

/// `a` with `t` of `b` in it.
pub(crate) fn mix(a: Color, b: Color, t: f32) -> Color {
    let m = |a: f32, b: f32| a + (b - a) * t;
    Color::from_rgba(m(a.r, b.r), m(a.g, b.g), m(a.b, b.b), m(a.a, b.a))
}

/// A column of the given widgets.
#[macro_export]
macro_rules! column {
    () => { $crate::widget::Column::new() };
    ($($x:expr),+ $(,)?) => {
        $crate::widget::Column::with_children([$($crate::Element::from($x)),+])
    };
}

/// A row of the given widgets.
#[macro_export]
macro_rules! row {
    () => { $crate::widget::Row::new() };
    ($($x:expr),+ $(,)?) => {
        $crate::widget::Row::with_children([$($crate::Element::from($x)),+])
    };
}

/// The given widgets on top of each other, the first at the bottom.
#[macro_export]
macro_rules! stack {
    () => { $crate::widget::Stack::new() };
    ($($x:expr),+ $(,)?) => {
        $crate::widget::Stack::with_children([$($crate::Element::from($x)),+])
    };
}
