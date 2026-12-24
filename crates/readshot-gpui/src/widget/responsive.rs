//! A view that depends on the room it is given.

use crate::element::{Element, LayoutCx, PaintCx, Widget};
use crate::geometry::{Length, Rectangle, Size};
use crate::layout::Limits;

type ViewFn<'a, M> = Box<dyn Fn(Size) -> Element<'a, M> + 'a>;

pub struct Responsive<'a, M> {
    view: ViewFn<'a, M>,
    width: Length,
    height: Length,
    content: Option<Element<'a, M>>,
}

impl<M> Responsive<'_, M> {
    pub fn width(mut self, w: impl Into<Length>) -> Self {
        self.width = w.into();
        self
    }

    pub fn height(mut self, h: impl Into<Length>) -> Self {
        self.height = h.into();
        self
    }
}

impl<M: 'static> Widget<M> for Responsive<'_, M> {
    fn size(&self) -> Size<Length> {
        Size::new(self.width, self.height)
    }

    fn layout(&mut self, cx: &mut LayoutCx, limits: &Limits) -> Size {
        let limits = limits.width(self.width).height(self.height);
        let content = self.content.insert((self.view)(limits.max));
        let size = content.layout(cx, 0, &limits.loose());
        limits.resolve(self.width, self.height, size)
    }

    fn prepaint(&mut self, bounds: Rectangle, cx: &mut PaintCx<M>) {
        if let Some(c) = &mut self.content {
            c.prepaint(bounds.position(), cx);
        }
    }

    fn paint(&mut self, bounds: Rectangle, cx: &mut PaintCx<M>) {
        if let Some(c) = &mut self.content {
            c.paint(bounds.position(), cx);
        }
    }
}

impl<'a, M: 'static> From<Responsive<'a, M>> for Element<'a, M> {
    fn from(r: Responsive<'a, M>) -> Self {
        Element::new(r)
    }
}

/// Builds its content once the room for it is known; fills its parent
/// unless told otherwise.
pub fn responsive<'a, M>(view: impl Fn(Size) -> Element<'a, M> + 'a) -> Responsive<'a, M> {
    Responsive {
        view: Box::new(view),
        width: Length::Fill,
        height: Length::Fill,
        content: None,
    }
}
