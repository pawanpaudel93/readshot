//! What a canvas is drawn with: shapes recorded into a [`Frame`] and
//! turned into GPUI paths when the canvas is painted.

use std::cell::RefCell;
use std::rc::Rc;

use gpui::{px, App, PathBuilder, Window};

use crate::convert;
use crate::geometry::{
    alignment, Border, Color, Font, Pixels, Point, Radius, Rectangle, Shadow, Size, Vector,
};
use crate::layout::align;
use crate::widget::container::paint_box;
use crate::widget::text::{self, paint_lines, size_of, Paragraph};

#[derive(Clone, Copy, Debug, PartialEq)]
enum Segment {
    Move(Point),
    Line(Point),
    Quadratic(Point, Point),
    Cubic(Point, Point, Point),
    Close,
}

/// A shape to fill or stroke.
#[derive(Clone, Debug, PartialEq)]
pub struct Path {
    segments: Vec<Segment>,
    /// The whole path is this box: drawn as a quad, which is sharper and
    /// cheaper.
    as_box: Option<(Rectangle, Radius)>,
}

impl Path {
    pub fn new(f: impl FnOnce(&mut path::Builder)) -> Self {
        let mut b = path::Builder {
            segments: Vec::new(),
        };
        f(&mut b);
        Self {
            segments: b.segments,
            as_box: None,
        }
    }

    pub fn line(from: Point, to: Point) -> Self {
        Self::new(|b| {
            b.move_to(from);
            b.line_to(to);
        })
    }

    pub fn rectangle(top_left: Point, size: Size) -> Self {
        Self::rounded_rectangle(top_left, size, Radius::default())
    }

    pub fn rounded_rectangle(top_left: Point, size: Size, radius: Radius) -> Self {
        Self {
            as_box: Some((Rectangle::new(top_left, size), radius)),
            ..Self::new(|b| b.rounded_rectangle(top_left, size, radius))
        }
    }

    pub fn circle(center: Point, radius: f32) -> Self {
        let corner = Point::new(center.x - radius, center.y - radius);
        let size = Size::new(radius * 2.0, radius * 2.0);
        Self {
            as_box: Some((Rectangle::new(corner, size), radius.into())),
            ..Self::new(|b| b.circle(center, radius))
        }
    }

    fn build(&self, at: Transform, mut to: PathBuilder) -> Option<gpui::Path> {
        let p = |p: Point| convert::point(at.apply(p));
        for s in &self.segments {
            match *s {
                Segment::Move(a) => to.move_to(p(a)),
                Segment::Line(a) => to.line_to(p(a)),
                Segment::Quadratic(c, a) => to.curve_to(p(a), p(c)),
                Segment::Cubic(c1, c2, a) => to.cubic_bezier_to(p(a), p(c1), p(c2)),
                Segment::Close => to.close(),
            }
        }
        to.build()
            .map_err(|e| tracing::debug!("a path could not be drawn: {e}"))
            .ok()
    }
}

pub mod path {
    use super::{Point, Radius, Segment, Size};
    use crate::geometry::Radians;

    /// Part of a circle, clockwise from the start angle.
    #[derive(Clone, Copy, Debug)]
    pub struct Arc {
        pub center: Point,
        pub radius: f32,
        pub start_angle: Radians,
        pub end_angle: Radians,
    }

    pub struct Builder {
        pub(super) segments: Vec<Segment>,
    }

    /// How far a quarter circle's control points are from its ends, as a
    /// share of the radius.
    const QUARTER: f32 = 0.552_284_8;

    impl Builder {
        pub fn move_to(&mut self, p: Point) {
            self.segments.push(Segment::Move(p));
        }

        pub fn line_to(&mut self, p: Point) {
            self.segments.push(Segment::Line(p));
        }

        pub fn quadratic_curve_to(&mut self, control: Point, to: Point) {
            self.segments.push(Segment::Quadratic(control, to));
        }

        pub fn bezier_curve_to(&mut self, control_a: Point, control_b: Point, to: Point) {
            self.segments.push(Segment::Cubic(control_a, control_b, to));
        }

        pub fn close(&mut self) {
            self.segments.push(Segment::Close);
        }

        /// Starts a new line at the arc's first point.
        pub fn arc(&mut self, arc: Arc) {
            let at = |a: f32| {
                Point::new(
                    arc.center.x + arc.radius * a.cos(),
                    arc.center.y + arc.radius * a.sin(),
                )
            };
            let (start, end) = (arc.start_angle.0, arc.end_angle.0);
            let steps = ((end - start).abs() / std::f32::consts::FRAC_PI_2)
                .ceil()
                .max(1.0);
            let step = (end - start) / steps;
            let k = 4.0 / 3.0 * (step / 4.0).tan() * arc.radius;
            self.move_to(at(start));
            for i in 0..steps as u32 {
                let (a, b) = (start + step * i as f32, start + step * (i + 1) as f32);
                let (pa, pb) = (at(a), at(b));
                self.bezier_curve_to(
                    Point::new(pa.x - k * a.sin(), pa.y + k * a.cos()),
                    Point::new(pb.x + k * b.sin(), pb.y - k * b.cos()),
                    pb,
                );
            }
        }

        pub fn circle(&mut self, center: Point, radius: f32) {
            self.arc(Arc {
                center,
                radius,
                start_angle: Radians(0.0),
                end_angle: Radians(std::f32::consts::TAU),
            });
            self.close();
        }

        pub fn rectangle(&mut self, top_left: Point, size: Size) {
            self.rounded_rectangle(top_left, size, Radius::default());
        }

        pub fn rounded_rectangle(&mut self, top_left: Point, size: Size, radius: Radius) {
            let limit = (size.width.min(size.height) / 2.0).max(0.0);
            let [tl, tr, br, bl] = [
                radius.top_left,
                radius.top_right,
                radius.bottom_right,
                radius.bottom_left,
            ]
            .map(|r| r.clamp(0.0, limit));
            let (l, t) = (top_left.x, top_left.y);
            let (r, b) = (l + size.width, t + size.height);
            let k = 1.0 - QUARTER;
            let p = Point::new;
            self.move_to(p(l + tl, t));
            // Each side, then the corner that ends it.
            let sides = [
                (
                    p(r - tr, t),
                    tr,
                    p(r - tr * k, t),
                    p(r, t + tr * k),
                    p(r, t + tr),
                ),
                (
                    p(r, b - br),
                    br,
                    p(r, b - br * k),
                    p(r - br * k, b),
                    p(r - br, b),
                ),
                (
                    p(l + bl, b),
                    bl,
                    p(l + bl * k, b),
                    p(l, b - bl * k),
                    p(l, b - bl),
                ),
                (
                    p(l, t + tl),
                    tl,
                    p(l, t + tl * k),
                    p(l + tl * k, t),
                    p(l + tl, t),
                ),
            ];
            for (end, r, c1, c2, to) in sides {
                self.segments.push(Segment::Line(end));
                if r > 0.0 {
                    self.segments.push(Segment::Cubic(c1, c2, to));
                }
            }
            self.close();
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Style {
    Solid(Color),
}

impl From<Color> for Style {
    fn from(c: Color) -> Self {
        Self::Solid(c)
    }
}

impl Style {
    fn color(self) -> Color {
        let Self::Solid(c) = self;
        c
    }
}

pub mod fill {
    /// Which parts of a path that crosses itself are inside.
    #[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
    pub enum Rule {
        #[default]
        NonZero,
        /// A shape inside a shape is a hole.
        EvenOdd,
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Fill {
    pub style: Style,
    pub rule: fill::Rule,
}

impl From<Color> for Fill {
    fn from(c: Color) -> Self {
        Self {
            style: Style::Solid(c),
            rule: fill::Rule::NonZero,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum LineCap {
    #[default]
    Butt,
    Square,
    Round,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum LineJoin {
    #[default]
    Miter,
    Round,
    Bevel,
}

/// Lengths of dashes and gaps in turn; empty for a solid line.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct LineDash<'a> {
    pub segments: &'a [f32],
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Stroke<'a> {
    pub style: Style,
    pub width: f32,
    pub line_cap: LineCap,
    pub line_join: LineJoin,
    pub line_dash: LineDash<'a>,
}

impl Default for Stroke<'_> {
    fn default() -> Self {
        Self {
            style: Style::Solid(Color::BLACK),
            width: 1.0,
            line_cap: LineCap::default(),
            line_join: LineJoin::default(),
            line_dash: LineDash::default(),
        }
    }
}

impl Stroke<'_> {
    pub fn with_color(self, c: Color) -> Self {
        Self {
            style: Style::Solid(c),
            ..self
        }
    }

    pub fn with_width(self, width: f32) -> Self {
        Self { width, ..self }
    }

    pub fn with_line_cap(self, line_cap: LineCap) -> Self {
        Self { line_cap, ..self }
    }

    pub fn with_line_join(self, line_join: LineJoin) -> Self {
        Self { line_join, ..self }
    }
}

/// A line of text at a point.
#[derive(Clone, Debug, PartialEq)]
pub struct Text {
    pub content: String,
    pub position: Point,
    pub color: Color,
    pub size: Pixels,
    pub font: Font,
    /// Which part of the text is at `position`.
    pub align_x: text::Alignment,
    pub align_y: alignment::Vertical,
}

impl Default for Text {
    fn default() -> Self {
        Self {
            content: String::new(),
            position: Point::ORIGIN,
            color: Color::BLACK,
            size: Pixels(16.0),
            font: Font::DEFAULT,
            align_x: text::Alignment::Default,
            align_y: alignment::Vertical::Top,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct Transform {
    scale: f32,
    by: Vector,
}

impl Transform {
    const NONE: Self = Self {
        scale: 1.0,
        by: Vector::ZERO,
    };

    fn apply(self, p: Point) -> Point {
        Point::new(p.x * self.scale + self.by.x, p.y * self.scale + self.by.y)
    }

    fn moved(self, by: Vector) -> Self {
        Self {
            by: Vector::new(self.by.x + by.x, self.by.y + by.y),
            ..self
        }
    }
}

#[derive(Clone, Debug)]
enum Op {
    Fill(Path, Fill, Transform),
    Stroke {
        path: Path,
        color: Color,
        width: f32,
        cap: LineCap,
        join: LineJoin,
        dash: Vec<f32>,
        at: Transform,
    },
    Text(Text),
}

/// Shapes and text in drawing order, in the canvas's own coordinates.
pub struct Frame {
    size: Size,
    ops: Vec<Op>,
    at: Transform,
}

impl Frame {
    pub fn new(size: Size) -> Self {
        Self {
            size,
            ops: Vec::new(),
            at: Transform::NONE,
        }
    }

    pub fn size(&self) -> Size {
        self.size
    }

    pub fn width(&self) -> f32 {
        self.size.width
    }

    pub fn height(&self) -> f32 {
        self.size.height
    }

    /// Moves what is drawn from now on.
    pub fn translate(&mut self, by: Vector) {
        self.at = self.at.moved(by * self.at.scale);
    }

    /// Enlarges what is drawn from now on. Lines keep their width.
    pub fn scale(&mut self, k: f32) {
        self.at.scale *= k;
    }

    pub fn fill(&mut self, path: &Path, fill: impl Into<Fill>) {
        self.ops.push(Op::Fill(path.clone(), fill.into(), self.at));
    }

    pub fn fill_rectangle(&mut self, top_left: Point, size: Size, fill: impl Into<Fill>) {
        self.fill(&Path::rectangle(top_left, size), fill);
    }

    pub fn stroke<'s>(&mut self, path: &Path, stroke: impl Into<Stroke<'s>>) {
        let s = stroke.into();
        self.ops.push(Op::Stroke {
            path: path.clone(),
            color: s.style.color(),
            width: s.width,
            cap: s.line_cap,
            join: s.line_join,
            dash: s.line_dash.segments.to_vec(),
            at: self.at,
        });
    }

    pub fn fill_text(&mut self, text: impl Into<Text>) {
        let mut t = text.into();
        t.position = self.at.apply(t.position);
        t.size.0 *= self.at.scale;
        self.ops.push(Op::Text(t));
    }

    pub fn into_geometry(self) -> Geometry {
        Geometry(Rc::new(Recorded {
            ops: self.ops,
            built: RefCell::default(),
        }))
    }
}

struct Recorded {
    ops: Vec<Op>,
    /// GPUI paths of the ops, for a canvas whose top left is here on a
    /// display of this scale.
    built: RefCell<Option<((Point, f32), Vec<Built>)>>,
}

#[derive(Clone)]
enum Built {
    Path(gpui::Path, Color),
    Box {
        bounds: Rectangle,
        fill: Option<Color>,
        border: Border,
    },
    Text(Text),
}

/// A finished drawing.
#[derive(Clone)]
pub struct Geometry(Rc<Recorded>);

fn scaled_box(b: Rectangle, r: Radius, at: Transform) -> (Rectangle, Radius) {
    let o = at.apply(b.position());
    let k = at.scale;
    (
        Rectangle::new(o, Size::new(b.width * k, b.height * k)),
        Radius {
            top_left: r.top_left * k,
            top_right: r.top_right * k,
            bottom_right: r.bottom_right * k,
            bottom_left: r.bottom_left * k,
        },
    )
}

/// Whether a border of `width` inside `b` covers whole pixels. GPUI moves
/// any other to the nearest ones, off the lines drawn around it.
fn on_pixels(b: Rectangle, width: f32, scale: f32) -> bool {
    [b.x, b.y, b.x + b.width, b.y + b.height, width]
        .iter()
        .all(|v| (v * scale - (v * scale).round()).abs() < 0.02)
}

fn build(op: &Op, origin: Point, scale: f32) -> Option<Built> {
    let origin = Vector::new(origin.x, origin.y);
    match op {
        Op::Fill(path, fill, at) => {
            let color = fill.style.color();
            if color.a <= 0.0 {
                return None;
            }
            let at = at.moved(origin);
            if let Some((b, r)) = path.as_box {
                let (bounds, radius) = scaled_box(b, r, at);
                return Some(Built::Box {
                    bounds,
                    fill: Some(color),
                    border: Border {
                        radius,
                        ..Border::default()
                    },
                });
            }
            let rule = match fill.rule {
                fill::Rule::NonZero => gpui::FillRule::NonZero,
                fill::Rule::EvenOdd => gpui::FillRule::EvenOdd,
            };
            let builder = PathBuilder::fill()
                .with_style(gpui::PathStyle::Fill(gpui::FillOptions { fill_rule: rule }));
            path.build(at, builder).map(|p| Built::Path(p, color))
        }
        Op::Stroke {
            path,
            color,
            width,
            cap,
            join,
            dash,
            at,
        } => {
            if color.a <= 0.0 || *width <= 0.0 {
                return None;
            }
            let at = at.moved(origin);
            let half = width / 2.0;
            // The line is centered on the edge; a quad's border is inside it.
            let sharp = path
                .as_box
                .filter(|_| dash.is_empty())
                .map(|(b, r)| scaled_box(b, r, at))
                .filter(|(b, _)| on_pixels(b.expand(half), *width, scale));
            if let Some((bounds, r)) = sharp {
                let grow = |r: f32| if r > 0.0 { r + half } else { 0.0 };
                return Some(Built::Box {
                    bounds: bounds.expand(half),
                    fill: None,
                    border: Border {
                        color: *color,
                        width: *width,
                        radius: Radius {
                            top_left: grow(r.top_left),
                            top_right: grow(r.top_right),
                            bottom_right: grow(r.bottom_right),
                            bottom_left: grow(r.bottom_left),
                        },
                    },
                });
            }
            let mut builder = PathBuilder::stroke(px(*width)).with_style(gpui::PathStyle::Stroke(
                gpui::StrokeOptions {
                    line_width: *width,
                    line_cap: match cap {
                        LineCap::Butt => gpui::LineCap::Butt,
                        LineCap::Square => gpui::LineCap::Square,
                        LineCap::Round => gpui::LineCap::Round,
                    },
                    line_join: match join {
                        LineJoin::Miter => gpui::LineJoin::Miter,
                        LineJoin::Round => gpui::LineJoin::Round,
                        LineJoin::Bevel => gpui::LineJoin::Bevel,
                    },
                    ..Default::default()
                },
            ));
            if !dash.is_empty() {
                builder = builder.dash_array(&dash.iter().map(|d| px(*d)).collect::<Vec<_>>());
            }
            path.build(at, builder).map(|p| Built::Path(p, *color))
        }
        Op::Text(t) => {
            let mut t = t.clone();
            t.position += origin;
            Some(Built::Text(t))
        }
    }
}

impl Geometry {
    pub(crate) fn paint(&self, origin: Point, window: &mut Window, app: &mut App) {
        let mut built = self.0.built.borrow_mut();
        let place = (origin, window.scale_factor());
        if built.as_ref().is_none_or(|(at, _)| *at != place) {
            let ops = self.0.ops.iter();
            let ops = ops.filter_map(|op| build(op, origin, place.1));
            *built = Some((place, ops.collect()));
        }
        for b in built.iter().flat_map(|(_, b)| b) {
            match b {
                Built::Path(p, color) => window.paint_path(p.clone(), convert::hsla(*color)),
                Built::Box {
                    bounds,
                    fill,
                    border,
                } => paint_box(
                    window,
                    *bounds,
                    fill.map(Into::into),
                    *border,
                    Shadow::default(),
                ),
                Built::Text(t) => paint_text(t, window, app),
            }
        }
    }
}

fn paint_text(t: &Text, window: &mut Window, app: &mut App) {
    let p = Paragraph::plain(t.content.clone(), t.font, t.size.0);
    let lines = p.shape(t.color, window);
    let size = size_of(&lines, p.line_height());
    let across = match t.align_x {
        text::Alignment::Default | text::Alignment::Left => 0.0,
        text::Alignment::Center => size.width / 2.0,
        text::Alignment::Right => size.width,
    };
    let at = Point::new(
        t.position.x - across,
        t.position.y + align(t.align_y.into(), size.height, 0.0),
    );
    paint_lines(
        &lines,
        Rectangle::new(at, size),
        p.line_height(),
        t.align_x,
        window,
        app,
    );
}

/// Keeps a drawing until it is cleared or the canvas changes size.
#[derive(Default)]
pub struct Cache(RefCell<Option<(Size, Geometry)>>);

impl Cache {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn clear(&self) {
        *self.0.borrow_mut() = None;
    }

    pub fn draw(&self, size: Size, f: impl FnOnce(&mut Frame)) -> Geometry {
        if let Some((at, g)) = &*self.0.borrow() {
            if *at == size {
                return g.clone();
            }
        }
        let mut frame = Frame::new(size);
        f(&mut frame);
        let g = frame.into_geometry();
        *self.0.borrow_mut() = Some((size, g.clone()));
        g
    }
}

impl std::fmt::Debug for Cache {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Cache")
            .field("drawn", &self.0.borrow().is_some())
            .finish()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_cached_drawing_is_made_again_after_a_clear_or_a_resize() {
        let cache = Cache::new();
        let count = std::cell::Cell::new(0);
        let draw = |w: f32| {
            cache.draw(Size::new(w, 10.0), |_| count.set(count.get() + 1));
        };
        draw(10.0);
        draw(10.0);
        assert_eq!(count.get(), 1);
        draw(20.0);
        cache.clear();
        draw(20.0);
        assert_eq!(count.get(), 3);
    }

    /// Icons are drawn on a 24-unit grid scaled to their size.
    #[test]
    fn scaling_moves_points_and_keeps_line_widths() {
        let mut f = Frame::new(Size::new(48.0, 48.0));
        f.translate(Vector::new(10.0, 0.0));
        f.scale(2.0);
        f.stroke(
            &Path::rectangle(Point::new(1.0, 1.0), Size::new(4.0, 4.0)),
            Stroke::default().with_width(2.0),
        );
        let Some(Built::Box { bounds, border, .. }) = build(&f.ops[0], Point::new(100.0, 0.0), 1.0)
        else {
            panic!("a rectangle on whole pixels is drawn as a box");
        };
        assert_eq!(border.width, 2.0);
        assert_eq!(
            bounds,
            Rectangle::new(Point::new(111.0, 1.0), Size::new(10.0, 10.0))
        );
    }

    #[test]
    fn a_line_between_pixels_is_not_moved_to_them() {
        let mut f = Frame::new(Size::new(48.0, 48.0));
        f.stroke(
            &Path::rectangle(Point::new(1.0, 1.0), Size::new(4.0, 4.0)),
            Stroke::default().with_width(1.0),
        );
        let drawn = |scale| build(&f.ops[0], Point::ORIGIN, scale);
        assert!(matches!(drawn(1.0), Some(Built::Path(..))));
        assert!(matches!(drawn(2.0), Some(Built::Box { .. })));
    }

    #[test]
    fn an_arc_ends_where_it_should() {
        let p = Path::new(|b| {
            b.arc(path::Arc {
                center: Point::new(5.0, 5.0),
                radius: 2.0,
                start_angle: crate::Radians(0.0),
                end_angle: crate::Radians(std::f32::consts::PI),
            })
        });
        let Some(Segment::Cubic(_, _, end)) = p.segments.last() else {
            panic!("an arc is made of curves");
        };
        assert!(end.distance(Point::new(3.0, 5.0)) < 1e-4);
        assert_eq!(p.segments.len(), 3);
    }
}
