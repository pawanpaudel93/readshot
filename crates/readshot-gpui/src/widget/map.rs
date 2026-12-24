//! A widget whose messages are translated for its parent.

use std::rc::Rc;

use crate::element::{Element, LayoutCx, PaintCx, Widget};
use crate::geometry::{Length, Point, Rectangle, Size};
use crate::layout::Limits;

pub(crate) struct Map<'a, A, B> {
    inner: Element<'a, A>,
    f: Rc<dyn Fn(A) -> B>,
}

impl<'a, A, B> Map<'a, A, B> {
    pub fn new(inner: Element<'a, A>, f: impl Fn(A) -> B + 'static) -> Self {
        Self {
            inner,
            f: Rc::new(f),
        }
    }
}

impl<A: 'static, B: 'static> Map<'_, A, B> {
    fn with(&mut self, cx: &mut PaintCx<B>, f: impl FnOnce(&mut Element<A>, &mut PaintCx<A>)) {
        f(
            &mut self.inner,
            &mut PaintCx {
                window: cx.window,
                app: cx.app,
                ui: cx.ui,
                theme: cx.theme,
                text_color: cx.text_color,
                sender: cx.sender.map(self.f.clone()),
                overlays: cx.overlays,
                key: cx.key,
            },
        );
    }
}

impl<A: 'static, B: 'static> Widget<B> for Map<'_, A, B> {
    fn size(&self) -> Size<Length> {
        self.inner.wish()
    }

    fn layout(&mut self, cx: &mut LayoutCx, limits: &Limits) -> Size {
        self.inner.layout(cx, 0, limits)
    }

    fn prepaint(&mut self, bounds: Rectangle, cx: &mut PaintCx<B>) {
        self.with(cx, |inner, cx| inner.prepaint(at(bounds), cx));
    }

    fn paint(&mut self, bounds: Rectangle, cx: &mut PaintCx<B>) {
        self.with(cx, |inner, cx| inner.paint(at(bounds), cx));
    }
}

fn at(bounds: Rectangle) -> Point {
    bounds.position()
}
