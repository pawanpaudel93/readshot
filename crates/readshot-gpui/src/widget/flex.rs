//! Rows and columns.

use crate::element::{Element, LayoutCx, PaintCx, Widget};
use crate::geometry::{alignment, Alignment, Length, Padding, Pixels, Rectangle, Size};
use crate::layout::{wrap_row, Axis, Flex, Limits};

/// Shared by [`Row`] and [`Column`].
struct Children<'a, M> {
    flex: Flex,
    max_width: f32,
    /// Breaks onto new lines, this far apart.
    wrap: Option<f32>,
    clip: bool,
    items: Vec<Element<'a, M>>,
}

impl<'a, M: 'static> Children<'a, M> {
    fn new(axis: Axis) -> Self {
        Self {
            flex: Flex {
                axis,
                width: Length::Shrink,
                height: Length::Shrink,
                padding: Padding::ZERO,
                spacing: 0.0,
                align: Alignment::Start,
            },
            max_width: f32::INFINITY,
            wrap: None,
            clip: false,
            items: Vec::new(),
        }
    }

    /// A child of no width or no height leaves no gap either.
    fn push(&mut self, child: Element<'a, M>) {
        let wish = child.wish();
        if wish.width == Length::Fixed(0.0) || wish.height == Length::Fixed(0.0) {
            return;
        }
        self.flex.width = self.flex.width.enclose(wish.width);
        self.flex.height = self.flex.height.enclose(wish.height);
        self.items.push(child);
    }

    fn layout(&mut self, cx: &mut LayoutCx, limits: &Limits) -> Size {
        let limits = limits.max_width(self.max_width);
        let items = &mut self.items;
        let (size, offsets) = match self.wrap {
            Some(gap) => {
                let count = items.len();
                wrap_row(&self.flex, gap, &limits, count, |i, l| {
                    items[i].layout(cx, i, l)
                })
            }
            None => {
                let wishes: Vec<_> = items.iter().map(Element::wish).collect();
                self.flex
                    .resolve(&limits, &wishes, |i, l| items[i].layout(cx, i, l))
            }
        };
        for (item, offset) in items.iter_mut().zip(offsets) {
            item.offset = offset;
        }
        size
    }

    fn each(
        &mut self,
        bounds: Rectangle,
        cx: &mut PaintCx<M>,
        f: impl Fn(&mut Element<'a, M>, &mut PaintCx<M>),
    ) {
        let items = &mut self.items;
        if self.clip {
            cx.clipped(bounds, |cx| items.iter_mut().for_each(|i| f(i, cx)));
        } else {
            items.iter_mut().for_each(|i| f(i, cx));
        }
    }
}

macro_rules! flex_widget {
    ($name:ident, $axis:expr, $cross:ty, $align:ident) => {
        pub struct $name<'a, M>(Children<'a, M>);

        impl<'a, M: 'static> $name<'a, M> {
            pub fn new() -> Self {
                Self(Children::new($axis))
            }

            pub fn with_children(items: impl IntoIterator<Item = Element<'a, M>>) -> Self {
                Self::new().extend(items)
            }

            pub fn push(mut self, child: impl Into<Element<'a, M>>) -> Self {
                self.0.push(child.into());
                self
            }

            pub fn push_maybe(self, child: Option<impl Into<Element<'a, M>>>) -> Self {
                match child {
                    Some(c) => self.push(c),
                    None => self,
                }
            }

            pub fn extend(self, items: impl IntoIterator<Item = Element<'a, M>>) -> Self {
                items.into_iter().fold(self, Self::push)
            }

            pub fn spacing(mut self, v: impl Into<Pixels>) -> Self {
                self.0.flex.spacing = v.into().0;
                self
            }

            pub fn padding(mut self, p: impl Into<Padding>) -> Self {
                self.0.flex.padding = p.into();
                self
            }

            pub fn width(mut self, w: impl Into<Length>) -> Self {
                self.0.flex.width = w.into();
                self
            }

            pub fn height(mut self, h: impl Into<Length>) -> Self {
                self.0.flex.height = h.into();
                self
            }

            /// Cuts off what doesn't fit.
            pub fn clip(mut self, clip: bool) -> Self {
                self.0.clip = clip;
                self
            }

            /// Aligns the children across the axis.
            pub fn $align(mut self, a: impl Into<$cross>) -> Self {
                self.0.flex.align = Alignment::from(a.into());
                self
            }
        }

        impl<'a, M: 'static> Default for $name<'a, M> {
            fn default() -> Self {
                Self::new()
            }
        }

        impl<'a, M: 'static> Widget<M> for $name<'a, M> {
            fn size(&self) -> Size<Length> {
                Size::new(self.0.flex.width, self.0.flex.height)
            }

            fn layout(&mut self, cx: &mut LayoutCx, limits: &Limits) -> Size {
                self.0.layout(cx, limits)
            }

            fn prepaint(&mut self, bounds: Rectangle, cx: &mut PaintCx<M>) {
                self.0
                    .each(bounds, cx, |i, cx| i.prepaint(bounds.position(), cx));
            }

            fn paint(&mut self, bounds: Rectangle, cx: &mut PaintCx<M>) {
                self.0
                    .each(bounds, cx, |i, cx| i.paint(bounds.position(), cx));
            }
        }

        impl<'a, M: 'static> From<$name<'a, M>> for Element<'a, M> {
            fn from(w: $name<'a, M>) -> Self {
                Element::new(w)
            }
        }
    };
}

flex_widget!(Row, Axis::Horizontal, alignment::Vertical, align_y);
flex_widget!(Column, Axis::Vertical, alignment::Horizontal, align_x);

impl<'a, M: 'static> Column<'a, M> {
    pub fn max_width(mut self, w: impl Into<Pixels>) -> Self {
        self.0.max_width = w.into().0;
        self
    }
}

impl<'a, M: 'static> Row<'a, M> {
    /// Breaks onto a new line when a child doesn't fit.
    pub fn wrap(mut self) -> Wrapping<'a, M> {
        self.0.wrap = Some(self.0.flex.spacing);
        Wrapping(self)
    }
}

/// A row that wraps.
pub struct Wrapping<'a, M>(Row<'a, M>);

impl<M> Wrapping<'_, M> {
    pub fn vertical_spacing(mut self, v: impl Into<Pixels>) -> Self {
        self.0 .0.wrap = Some(v.into().0);
        self
    }
}

impl<'a, M: 'static> From<Wrapping<'a, M>> for Element<'a, M> {
    fn from(w: Wrapping<'a, M>) -> Self {
        w.0.into()
    }
}

pub fn row<'a, M: 'static>(items: impl IntoIterator<Item = Element<'a, M>>) -> Row<'a, M> {
    Row::with_children(items)
}

pub fn column<'a, M: 'static>(items: impl IntoIterator<Item = Element<'a, M>>) -> Column<'a, M> {
    Column::with_children(items)
}
