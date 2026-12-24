//! Sizing rules shared by every widget: a parent hands each child
//! [`Limits`] and gets back the size the child took.

use crate::geometry::{Alignment, Length, Padding, Point, Size};

/// The room a parent offers. `compress` marks the axes the parent sizes
/// from its content, where a child that would fill takes only what it
/// needs.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Limits {
    pub min: Size,
    pub max: Size,
    pub compress: Size<bool>,
}

impl Limits {
    pub const fn new(min: Size, max: Size) -> Self {
        Self::with_compression(min, max, Size::new(false, false))
    }

    pub const fn with_compression(min: Size, max: Size, compress: Size<bool>) -> Self {
        Self { min, max, compress }
    }

    /// Exactly `size`.
    pub const fn exact(size: Size) -> Self {
        Self::new(size, size)
    }

    pub fn width(mut self, width: Length) -> Self {
        match width {
            Length::Shrink => self.compress.width = true,
            Length::Fixed(w) => {
                let w = w.min(self.max.width).max(self.min.width);
                self.min.width = w;
                self.max.width = w;
                self.compress.width = false;
            }
            Length::Fill | Length::FillPortion(_) => {}
        }
        self
    }

    pub fn height(mut self, height: Length) -> Self {
        match height {
            Length::Shrink => self.compress.height = true,
            Length::Fixed(h) => {
                let h = h.min(self.max.height).max(self.min.height);
                self.min.height = h;
                self.max.height = h;
                self.compress.height = false;
            }
            Length::Fill | Length::FillPortion(_) => {}
        }
        self
    }

    pub fn max_width(mut self, w: f32) -> Self {
        self.max.width = self.max.width.min(w).max(self.min.width);
        self
    }

    pub fn max_height(mut self, h: f32) -> Self {
        self.max.height = self.max.height.min(h).max(self.min.height);
        self
    }

    pub fn shrink(self, p: Padding) -> Self {
        let less = |s: Size| {
            Size::new(
                (s.width - p.horizontal()).max(0.0),
                (s.height - p.vertical()).max(0.0),
            )
        };
        Self {
            min: less(self.min),
            max: less(self.max),
            ..self
        }
    }

    pub fn loose(self) -> Self {
        Self {
            min: Size::ZERO,
            ..self
        }
    }

    /// The size of a widget that asked for `width` × `height` and whose
    /// content needs `content`.
    pub fn resolve(&self, width: Length, height: Length, content: Size) -> Size {
        let axis = |l: Length, content: f32, min: f32, max: f32, compress: bool| match l {
            Length::Fill | Length::FillPortion(_) if !compress => max,
            Length::Fixed(v) => v.min(max).max(min),
            _ => content.min(max).max(min),
        };
        Size::new(
            axis(
                width,
                content.width,
                self.min.width,
                self.max.width,
                self.compress.width,
            ),
            axis(
                height,
                content.height,
                self.min.height,
                self.max.height,
                self.compress.height,
            ),
        )
    }
}

pub(crate) fn expand(size: Size, p: Padding) -> Size {
    Size::new(size.width + p.horizontal(), size.height + p.vertical())
}

/// `padding` cut down so that it and `inner` fit in `outer`.
pub(crate) fn fit_padding(p: Padding, inner: Size, outer: Size) -> Padding {
    let free = Size::new(
        (outer.width - inner.width).max(0.0),
        (outer.height - inner.height).max(0.0),
    );
    let left = p.left.min(free.width);
    let top = p.top.min(free.height);
    Padding {
        top,
        left,
        right: p.right.min(free.width - left),
        bottom: p.bottom.min(free.height - top),
    }
}

/// Where something `size` long starts in `room`.
pub(crate) fn align(a: Alignment, size: f32, room: f32) -> f32 {
    match a {
        Alignment::Start => 0.0,
        Alignment::Center => (room - size) / 2.0,
        Alignment::End => room - size,
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Axis {
    Horizontal,
    Vertical,
}

impl Axis {
    fn main(self, s: Size) -> f32 {
        match self {
            Self::Horizontal => s.width,
            Self::Vertical => s.height,
        }
    }

    fn cross(self, s: Size) -> f32 {
        match self {
            Self::Horizontal => s.height,
            Self::Vertical => s.width,
        }
    }

    /// `(main, cross)` to `(x, y)` and back.
    fn pack<T>(self, main: T, cross: T) -> (T, T) {
        match self {
            Self::Horizontal => (main, cross),
            Self::Vertical => (cross, main),
        }
    }

    fn size(self, main: f32, cross: f32) -> Size {
        let (w, h) = self.pack(main, cross);
        Size::new(w, h)
    }
}

/// How a row or column is laid out.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Flex {
    pub axis: Axis,
    pub width: Length,
    pub height: Length,
    pub padding: Padding,
    pub spacing: f32,
    pub align: Alignment,
}

impl Flex {
    /// Lays out children whose wished sizes are `wishes`, asking
    /// `measure(i, limits)` for each one's size (sometimes only once the
    /// others are known). Returns the whole size and each child's offset.
    pub fn resolve(
        &self,
        limits: &Limits,
        wishes: &[Size<Length>],
        mut measure: impl FnMut(usize, &Limits) -> Size,
    ) -> (Size, Vec<Point>) {
        let axis = self.axis;
        let limits = limits
            .width(self.width)
            .height(self.height)
            .shrink(self.padding);
        let gaps = self.spacing * wishes.len().saturating_sub(1) as f32;
        let max_cross = axis.cross(limits.max);
        let (main_compress, cross_compress) =
            axis.pack(limits.compress.width, limits.compress.height);
        let child_compress = {
            let (w, h) = axis.pack(main_compress, false);
            Size::new(w, h)
        };
        let wishes: Vec<(Length, Length)> = wishes
            .iter()
            .map(|s| axis.pack(s.width, s.height))
            .collect();

        let mut sizes = vec![Size::ZERO; wishes.len()];
        let mut cross = if cross_compress { 0.0 } else { max_cross };
        let mut available = axis.main(limits.max) - gaps;
        let mut shares = 0u32;
        let mut deferred = false;

        // Children that know their own length; when the cross size comes
        // from the content, only those that also know their cross size.
        for (i, &(main, cross_wish)) in wishes.iter().enumerate() {
            if (main_compress || !main.is_fill()) && !(cross_compress && cross_wish.is_fill()) {
                let room = if cross_wish.is_fill() {
                    cross
                } else {
                    max_cross
                };
                let size = measure(
                    i,
                    &Limits::with_compression(
                        Size::ZERO,
                        axis.size(available, room),
                        child_compress,
                    ),
                );
                available -= axis.main(size);
                cross = cross.max(axis.cross(size));
                sizes[i] = size;
            } else {
                shares += u32::from(main.fill_factor());
                deferred |= cross_wish.is_fill();
            }
        }
        let cross_deferred = cross_compress && deferred;

        // Those that fill only the cross axis: it is known now. A fixed
        // length is only reserved, and laid out last.
        if cross_deferred {
            for (i, &(main, cross_wish)) in wishes.iter().enumerate() {
                if (main_compress || !main.is_fill()) && cross_wish.is_fill() {
                    if let Length::Fixed(len) = main {
                        available -= len;
                        continue;
                    }
                    let size = measure(
                        i,
                        &Limits::with_compression(
                            Size::ZERO,
                            axis.size(available, cross),
                            child_compress,
                        ),
                    );
                    available -= axis.main(size);
                    cross = cross.max(axis.cross(size));
                    sizes[i] = size;
                }
            }
        }

        // The rest share what is left.
        if !main_compress {
            let remaining = available.max(0.0);
            for (i, &(main, cross_wish)) in wishes.iter().enumerate() {
                if !main.is_fill() {
                    continue;
                }
                let share = remaining * f32::from(main.fill_factor()) / shares as f32;
                let share = if share.is_nan() { f32::INFINITY } else { share };
                let at_least = if share.is_infinite() { 0.0 } else { share };
                let room = if cross_wish.is_fill() {
                    cross
                } else {
                    max_cross
                };
                let size = measure(
                    i,
                    &Limits::with_compression(
                        axis.size(at_least, 0.0),
                        axis.size(share, room),
                        child_compress,
                    ),
                );
                cross = cross.max(axis.cross(size));
                sizes[i] = size;
            }
        }

        if cross_deferred {
            for (i, &(main, cross_wish)) in wishes.iter().enumerate() {
                if let (true, Length::Fixed(len)) = (cross_wish.is_fill(), main) {
                    let size = measure(i, &Limits::new(Size::ZERO, axis.size(len, cross)));
                    cross = cross.max(axis.cross(size));
                    sizes[i] = size;
                }
            }
        }

        let (start_main, start_cross) = axis.pack(self.padding.left, self.padding.top);
        let mut main = start_main;
        let mut offsets = Vec::with_capacity(sizes.len());
        for (i, size) in sizes.iter().enumerate() {
            if i > 0 {
                main += self.spacing;
            }
            let (x, y) = axis.pack(
                main,
                start_cross + align(self.align, axis.cross(*size), cross),
            );
            offsets.push(Point::new(x, y));
            main += axis.main(*size);
        }
        let content = axis.size(main - start_main, cross);
        let size = limits.resolve(self.width, self.height, content);
        (expand(size, self.padding), offsets)
    }
}

/// A row that breaks onto new lines when it runs out of width.
pub(crate) fn wrap_row(
    row: &Flex,
    vertical_spacing: f32,
    limits: &Limits,
    count: usize,
    mut measure: impl FnMut(usize, &Limits) -> Size,
) -> (Size, Vec<Point>) {
    let limits = limits
        .width(row.width)
        .height(row.height)
        .shrink(row.padding);
    let child_limits = limits.loose();
    let mut offsets: Vec<Point> = Vec::with_capacity(count);
    let mut heights: Vec<f32> = Vec::with_capacity(count);
    let mut content = Size::ZERO;
    let (mut x, mut y, mut line_height, mut line_start) = (0.0f32, 0.0f32, 0.0f32, 0);
    let settle = |offsets: &mut [Point], heights: &[f32], line_height: f32| {
        for (o, h) in offsets.iter_mut().zip(heights) {
            o.y += align(row.align, *h, line_height);
        }
    };
    for i in 0..count {
        let size = measure(i, &child_limits);
        if x != 0.0 && x + size.width > limits.max.width {
            content.width = content.width.max(x - row.spacing);
            settle(
                &mut offsets[line_start..],
                &heights[line_start..],
                line_height,
            );
            y += line_height + vertical_spacing;
            x = 0.0;
            line_height = 0.0;
            line_start = i;
        }
        line_height = line_height.max(size.height);
        offsets.push(Point::new(x + row.padding.left, y + row.padding.top));
        heights.push(size.height);
        x += size.width + row.spacing;
    }
    if x != 0.0 {
        content.width = content.width.max(x - row.spacing);
    }
    settle(
        &mut offsets[line_start..],
        &heights[line_start..],
        line_height,
    );
    content.height = y + line_height;
    (
        expand(limits.resolve(row.width, row.height, content), row.padding),
        offsets,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    const FILL: Length = Length::Fill;
    const SHRINK: Length = Length::Shrink;

    fn flex(axis: Axis, width: Length, height: Length) -> Flex {
        Flex {
            axis,
            width,
            height,
            padding: Padding::ZERO,
            spacing: 0.0,
            align: Alignment::Start,
        }
    }

    /// Lays out boxes of `(wish, content)` and returns the whole size and
    /// each box's rect as `(x, y, w, h)`.
    fn run(
        f: &Flex,
        room: Size,
        boxes: &[(Size<Length>, Size)],
    ) -> (Size, Vec<(f32, f32, f32, f32)>) {
        let wishes: Vec<_> = boxes.iter().map(|b| b.0).collect();
        let mut sizes = vec![Size::ZERO; boxes.len()];
        let (size, offsets) = f.resolve(&Limits::new(Size::ZERO, room), &wishes, |i, l| {
            let (wish, content) = boxes[i];
            sizes[i] =
                l.width(wish.width)
                    .height(wish.height)
                    .resolve(wish.width, wish.height, content);
            sizes[i]
        });
        let rects = offsets
            .iter()
            .zip(&sizes)
            .map(|(o, s)| (o.x, o.y, s.width, s.height))
            .collect();
        (size, rects)
    }

    #[test]
    fn a_filling_child_takes_what_the_others_leave() {
        let mut f = flex(Axis::Horizontal, FILL, SHRINK);
        f.spacing = 10.0;
        let (size, rects) = run(
            &f,
            Size::new(300.0, 100.0),
            &[
                (Size::new(SHRINK, SHRINK), Size::new(50.0, 20.0)),
                (Size::new(FILL, SHRINK), Size::new(5.0, 30.0)),
                (Size::new(SHRINK, SHRINK), Size::new(40.0, 20.0)),
            ],
        );
        assert_eq!(size, Size::new(300.0, 30.0));
        assert_eq!(rects[1], (60.0, 0.0, 190.0, 30.0));
        assert_eq!(rects[2].0, 260.0);
    }

    #[test]
    fn portions_split_the_room_left_by_their_share() {
        let (_, rects) = run(
            &flex(Axis::Horizontal, FILL, SHRINK),
            Size::new(400.0, 10.0),
            &[
                (Size::new(Length::FillPortion(3), SHRINK), Size::ZERO),
                (Size::new(Length::FillPortion(1), SHRINK), Size::ZERO),
            ],
        );
        assert_eq!((rects[0].2, rects[1].2), (300.0, 100.0));
    }

    /// A divider that fills the height of a content-sized row is as tall
    /// as the row's tallest other child.
    #[test]
    fn a_cross_filling_child_follows_the_tallest_sibling() {
        let (size, rects) = run(
            &flex(Axis::Horizontal, SHRINK, SHRINK),
            Size::new(400.0, 400.0),
            &[
                (Size::new(Length::Fixed(1.0), FILL), Size::ZERO),
                (Size::new(SHRINK, SHRINK), Size::new(60.0, 24.0)),
            ],
        );
        assert_eq!(size, Size::new(61.0, 24.0));
        assert_eq!(rects[0], (0.0, 0.0, 1.0, 24.0));
    }

    #[test]
    fn children_are_centered_across_the_axis() {
        let mut f = flex(Axis::Vertical, Length::Fixed(100.0), SHRINK);
        f.align = Alignment::Center;
        let (_, rects) = run(
            &f,
            Size::new(400.0, 400.0),
            &[(Size::new(SHRINK, SHRINK), Size::new(40.0, 10.0))],
        );
        assert_eq!(rects[0].0, 30.0);
    }

    #[test]
    fn a_wrapping_row_starts_a_new_line_when_full() {
        let mut f = flex(Axis::Horizontal, FILL, SHRINK);
        f.spacing = 10.0;
        let (size, offsets) = wrap_row(
            &f,
            4.0,
            &Limits::new(Size::ZERO, Size::new(100.0, 400.0)),
            3,
            |_, _| Size::new(45.0, 20.0),
        );
        assert_eq!(offsets[1], Point::new(55.0, 0.0));
        assert_eq!(offsets[2], Point::new(0.0, 24.0));
        assert_eq!(size, Size::new(100.0, 44.0));
    }

    #[test]
    fn padding_gives_way_when_there_is_no_room() {
        let p = fit_padding(
            Padding::new(10.0),
            Size::new(95.0, 10.0),
            Size::new(100.0, 100.0),
        );
        assert_eq!((p.left, p.right), (5.0, 0.0));
        assert_eq!((p.top, p.bottom), (10.0, 10.0));
    }
}
