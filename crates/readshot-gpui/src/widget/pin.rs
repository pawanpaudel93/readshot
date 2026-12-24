//! A widget at a fixed place inside its parent.

use crate::element::{Element, LayoutCx, PaintCx, Widget};
use crate::geometry::{Length, Pixels, Point, Rectangle, Size};
use crate::layout::Limits;

pub struct Pin<'a, M> {
    content: Element<'a, M>,
    at: Point,
    width: Length,
    height: Length,
}

impl<M> Pin<'_, M> {
    pub fn width(mut self, w: impl Into<Length>) -> Self {
        self.width = w.into();
        self
    }

    pub fn height(mut self, h: impl Into<Length>) -> Self {
        self.height = h.into();
        self
    }

    pub fn x(mut self, x: impl Into<Pixels>) -> Self {
        self.at.x = x.into().0;
        self
    }

    pub fn y(mut self, y: impl Into<Pixels>) -> Self {
        self.at.y = y.into().0;
        self
    }
}

impl<M: 'static> Widget<M> for Pin<'_, M> {
    fn size(&self) -> Size<Length> {
        Size::new(self.width, self.height)
    }

    fn layout(&mut self, cx: &mut LayoutCx, limits: &Limits) -> Size {
        let limits = limits.width(self.width).height(self.height);
        let room = Size::new(limits.max.width - self.at.x, limits.max.height - self.at.y);
        let content = self.content.layout(cx, 0, &Limits::new(Size::ZERO, room));
        self.content.offset = self.at;
        limits.resolve(self.width, self.height, content)
    }

    fn prepaint(&mut self, bounds: Rectangle, cx: &mut PaintCx<M>) {
        self.content.prepaint(bounds.position(), cx);
    }

    fn paint(&mut self, bounds: Rectangle, cx: &mut PaintCx<M>) {
        cx.clipped(bounds, |cx| self.content.paint(bounds.position(), cx));
    }
}

impl<'a, M: 'static> From<Pin<'a, M>> for Element<'a, M> {
    fn from(p: Pin<'a, M>) -> Self {
        Element::new(p)
    }
}

pub fn pin<'a, M: 'static>(content: impl Into<Element<'a, M>>) -> Pin<'a, M> {
    Pin {
        content: content.into(),
        at: Point::ORIGIN,
        width: Length::Shrink,
        height: Length::Shrink,
    }
}
