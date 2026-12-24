//! Empty room.

use crate::element::{Element, LayoutCx, PaintCx, Widget};
use crate::geometry::{Length, Rectangle, Size};
use crate::layout::Limits;

#[derive(Clone, Copy, Debug)]
pub struct Space {
    width: Length,
    height: Length,
}

impl Space {
    /// Takes no room until given a width or a height.
    pub const fn new() -> Self {
        Self {
            width: Length::Shrink,
            height: Length::Shrink,
        }
    }

    pub fn width(mut self, w: impl Into<Length>) -> Self {
        self.width = w.into();
        self
    }

    pub fn height(mut self, h: impl Into<Length>) -> Self {
        self.height = h.into();
        self
    }
}

impl Default for Space {
    fn default() -> Self {
        Self::new()
    }
}

impl<M> Widget<M> for Space {
    fn size(&self) -> Size<Length> {
        Size::new(self.width, self.height)
    }

    fn layout(&mut self, _: &mut LayoutCx, limits: &Limits) -> Size {
        limits
            .width(self.width)
            .height(self.height)
            .resolve(self.width, self.height, Size::ZERO)
    }

    fn paint(&mut self, _: Rectangle, _: &mut PaintCx<M>) {}
}

/// Nothing, taking no room, for `None`.
impl<'a, M: 'static, T: Into<Element<'a, M>>> From<Option<T>> for Element<'a, M> {
    fn from(content: Option<T>) -> Self {
        content.map_or_else(|| Space::new().into(), Into::into)
    }
}

impl<'a, M: 'static> From<Space> for Element<'a, M> {
    fn from(s: Space) -> Self {
        Element::new(s)
    }
}
