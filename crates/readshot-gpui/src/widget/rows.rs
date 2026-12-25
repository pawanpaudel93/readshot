//! A long column of rows of one height, of which only those on screen
//! are built.

use std::ops::Range;

use super::image::{hold, Handle};
use super::text::WindowText;
use crate::element::{Element, LayoutCx, PaintCx, Widget};
use crate::geometry::{Length, Point, Rectangle, Size};
use crate::layout::Limits;

pub struct Rows<'a, M> {
    count: usize,
    height: f32,
    spacing: f32,
    row: Box<dyn Fn(usize) -> Element<'a, M> + 'a>,
    pictures: Vec<Handle>,
    limits: Limits,
    shown: Vec<Element<'a, M>>,
}

impl<M> Rows<'_, M> {
    pub fn spacing(mut self, spacing: f32) -> Self {
        self.spacing = spacing;
        self
    }

    /// The pictures of all the rows, decoded and kept like those on
    /// screen, so a row scrolled into view never appears without its own.
    pub fn pictures(mut self, handles: impl IntoIterator<Item = Handle>) -> Self {
        self.pictures = handles.into_iter().collect();
        self
    }
}

/// The rows, each `step` below the last, that `from..to` touches.
fn touched(from: f32, to: f32, step: f32, count: usize) -> Range<usize> {
    if to <= from {
        return 0..0;
    }
    let first = ((from / step).floor().max(0.0) as usize).min(count);
    let end = ((to / step).ceil().max(0.0) as usize).min(count);
    first..end.max(first)
}

impl<M: 'static> Widget<M> for Rows<'_, M> {
    fn size(&self) -> Size<Length> {
        let gaps = self.count.saturating_sub(1) as f32 * self.spacing;
        let height = self.count as f32 * self.height + gaps;
        Size::new(Length::Fill, Length::Fixed(height))
    }

    fn layout(&mut self, _: &mut LayoutCx, limits: &Limits) -> Size {
        let wish = self.size();
        let size = limits.width(wish.width).height(wish.height).resolve(
            wish.width,
            wish.height,
            Size::ZERO,
        );
        self.limits = Limits::with_compression(
            Size::ZERO,
            Size::new(size.width, self.height),
            Size::new(false, true),
        );
        size
    }

    fn prepaint(&mut self, bounds: Rectangle, cx: &mut PaintCx<M>) {
        for handle in &self.pictures {
            hold(handle, cx.ui, cx.app);
        }
        // Where the scrollable around this cuts it off.
        let mask = cx.window.content_mask().bounds;
        let top = f32::from(mask.origin.y) - bounds.y;
        let step = self.height + self.spacing;
        let bottom = top + f32::from(mask.size.height);
        let key = cx.key;
        for i in touched(top, bottom, step, self.count) {
            let mut row = (self.row)(i);
            row.layout(
                &mut LayoutCx {
                    ui: cx.ui,
                    text: &mut WindowText(cx.window),
                    key,
                },
                i,
                &self.limits,
            );
            row.offset = Point::new(0.0, i as f32 * step);
            row.prepaint(bounds.position(), cx);
            self.shown.push(row);
        }
    }

    fn paint(&mut self, bounds: Rectangle, cx: &mut PaintCx<M>) {
        for row in &mut self.shown {
            row.paint(bounds.position(), cx);
        }
    }
}

impl<'a, M: 'static> From<Rows<'a, M>> for Element<'a, M> {
    fn from(r: Rows<'a, M>) -> Self {
        Element::new(r)
    }
}

/// `count` rows, each `height` tall whatever is in it; `row` builds one.
pub fn rows<'a, M>(
    count: usize,
    height: f32,
    row: impl Fn(usize) -> Element<'a, M> + 'a,
) -> Rows<'a, M> {
    Rows {
        count,
        height,
        spacing: 0.0,
        row: Box::new(row),
        pictures: Vec::new(),
        limits: Limits::exact(Size::ZERO),
        shown: Vec::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_row_even_partly_in_view_is_built_and_no_other() {
        // Rows of 56 with gaps of 2.
        let step = 58.0;
        assert_eq!(touched(-8.0, 100.0, step, 500), 0..2);
        assert_eq!(touched(57.9, 116.1, step, 500), 0..3);
        assert_eq!(touched(58.0, 116.0, step, 500), 1..2);
        // Past either end, or cut off altogether.
        assert_eq!(touched(28_990.0, 30_000.0, step, 500), 499..500);
        assert_eq!(touched(40_000.0, 41_000.0, step, 500), 500..500);
        assert_eq!(touched(-500.0, -10.0, step, 500), 0..0);
        assert_eq!(touched(300.0, 300.0, step, 500), 0..0);
        assert_eq!(touched(0.0, 400.0, step, 0), 0..0);
    }
}
