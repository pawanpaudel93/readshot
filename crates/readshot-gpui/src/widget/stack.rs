//! Widgets on top of each other.

use crate::element::{Element, LayoutCx, PaintCx, Widget};
use crate::geometry::{Length, Rectangle, Size};
use crate::layout::Limits;

/// The first child sets the size; the others are laid over it.
pub struct Stack<'a, M> {
    width: Length,
    height: Length,
    items: Vec<Element<'a, M>>,
}

impl<'a, M: 'static> Stack<'a, M> {
    pub fn new() -> Self {
        Self {
            width: Length::Shrink,
            height: Length::Shrink,
            items: Vec::new(),
        }
    }

    pub fn with_children(items: impl IntoIterator<Item = Element<'a, M>>) -> Self {
        items.into_iter().fold(Self::new(), Self::push)
    }

    pub fn push(mut self, child: impl Into<Element<'a, M>>) -> Self {
        let child = child.into();
        if self.items.is_empty() {
            let wish = child.wish();
            self.width = self.width.enclose(wish.width);
            self.height = self.height.enclose(wish.height);
        }
        self.items.push(child);
        self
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

impl<M: 'static> Default for Stack<'_, M> {
    fn default() -> Self {
        Self::new()
    }
}

impl<M: 'static> Widget<M> for Stack<'_, M> {
    fn size(&self) -> Size<Length> {
        Size::new(self.width, self.height)
    }

    fn layout(&mut self, cx: &mut LayoutCx, limits: &Limits) -> Size {
        let limits = limits.width(self.width).height(self.height);
        let mut layers = self.items.iter_mut();
        let base = layers
            .next()
            .map_or(Size::ZERO, |base| base.layout(cx, 0, &limits));
        let size = limits.resolve(self.width, self.height, base);
        let over = Limits::new(Size::ZERO, size);
        for (i, layer) in layers.enumerate() {
            layer.layout(cx, i + 1, &over);
        }
        size
    }

    fn prepaint(&mut self, bounds: Rectangle, cx: &mut PaintCx<M>) {
        for layer in &mut self.items {
            layer.prepaint(bounds.position(), cx);
        }
    }

    fn paint(&mut self, bounds: Rectangle, cx: &mut PaintCx<M>) {
        for layer in &mut self.items {
            layer.paint(bounds.position(), cx);
        }
    }
}

impl<'a, M: 'static> From<Stack<'a, M>> for Element<'a, M> {
    fn from(s: Stack<'a, M>) -> Self {
        Element::new(s)
    }
}

pub fn stack<'a, M: 'static>(items: impl IntoIterator<Item = Element<'a, M>>) -> Stack<'a, M> {
    Stack::with_children(items)
}
