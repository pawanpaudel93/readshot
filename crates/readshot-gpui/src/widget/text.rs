//! Text, plain and in runs of different color.

use std::borrow::Cow;

use gpui::{px, SharedString, TextAlign, WrappedLine};

use crate::convert;
use crate::element::{Element, LayoutCx, PaintCx, Widget};
use crate::geometry::{alignment, Color, Font, Length, Pixels, Point, Rectangle, Size};
use crate::layout::{align, Limits};
use crate::theme::Theme;

/// Line height as a multiple of the font size.
pub const LINE_HEIGHT: f32 = 1.3;

pub(crate) const DEFAULT_SIZE: f32 = 16.0;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum Wrapping {
    /// One line per line of text.
    None,
    /// Breaks between words, and inside a word longer than a line.
    #[default]
    Word,
    WordOrGlyph,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum Alignment {
    #[default]
    Default,
    Left,
    Center,
    Right,
}

impl From<alignment::Horizontal> for Alignment {
    fn from(a: alignment::Horizontal) -> Self {
        match a {
            alignment::Horizontal::Left => Self::Left,
            alignment::Horizontal::Center => Self::Center,
            alignment::Horizontal::Right => Self::Right,
        }
    }
}

impl From<crate::geometry::Alignment> for Alignment {
    fn from(a: crate::geometry::Alignment) -> Self {
        alignment::Horizontal::from(a).into()
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Style {
    /// `None` takes the color of the box the text is in.
    pub color: Option<Color>,
}

/// A stretch of text in one look.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Run {
    pub len: usize,
    pub font: Font,
    pub color: Option<Color>,
    pub background: Option<Color>,
    pub underline: bool,
}

impl Run {
    pub fn plain(len: usize, font: Font, color: Option<Color>) -> Self {
        Self {
            len,
            font,
            color,
            background: None,
            underline: false,
        }
    }
}

/// Text with everything that decides how it is broken into lines.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Paragraph {
    pub text: SharedString,
    pub runs: Vec<Run>,
    pub size: f32,
    /// Breaks lines at this width.
    pub wrap: Option<f32>,
}

impl Paragraph {
    pub fn plain(text: impl Into<SharedString>, font: Font, size: f32) -> Self {
        let text = text.into();
        Self {
            runs: vec![Run::plain(text.len(), font, None)],
            text,
            size,
            wrap: None,
        }
    }

    pub fn line_height(&self) -> f32 {
        self.size * LINE_HEIGHT
    }

    /// The lines as GPUI shapes them; `color` is for runs without one.
    pub fn shape(&self, color: Color, window: &gpui::Window) -> Vec<WrappedLine> {
        let runs: Vec<gpui::TextRun> = self
            .runs
            .iter()
            .map(|r| {
                let color = convert::hsla(r.color.unwrap_or(color));
                gpui::TextRun {
                    len: r.len,
                    font: convert::font(r.font),
                    color,
                    background_color: r.background.map(convert::hsla),
                    underline: r.underline.then_some(gpui::UnderlineStyle {
                        thickness: px(1.0),
                        color: Some(color),
                        wavy: false,
                    }),
                    strikethrough: None,
                }
            })
            .collect();
        window
            .text_system()
            .shape_text(
                self.text.clone(),
                px(self.size),
                &runs,
                self.wrap.map(px),
                None,
            )
            .map(|lines| lines.into_vec())
            .unwrap_or_else(|e| {
                tracing::warn!("text could not be shaped: {e}");
                Vec::new()
            })
    }
}

/// Knows how large text is. A trait so layout can be tested without a
/// window.
pub(crate) trait MeasureText {
    fn measure(&mut self, p: &Paragraph) -> Size;
}

pub(crate) struct WindowText<'w>(pub &'w gpui::Window);

impl MeasureText for WindowText<'_> {
    fn measure(&mut self, p: &Paragraph) -> Size {
        size_of(&p.shape(Color::BLACK, self.0), p.line_height())
    }
}

pub(crate) fn size_of(lines: &[WrappedLine], line_height: f32) -> Size {
    lines.iter().fold(Size::ZERO, |all, line| {
        let s = convert::from_size(line.size(px(line_height)));
        // GPUI gives a wrapped line all the width it was allowed.
        let width = row_starts(line)
            .map(|(_, x)| x)
            .chain([f32::from(line.unwrapped_layout.width)])
            .fold((0.0f32, 0.0), |(widest, x), next| {
                (widest.max(next - x), next)
            })
            .0
            .min(s.width);
        // Whole pixels, so a box of just this width still holds the line.
        Size::new(all.width.max(width.ceil()), all.height + s.height)
    })
}

/// Where each row of a wrapped line after the first begins: its byte, and
/// how far along the unwrapped line that is.
pub(crate) fn row_starts(line: &WrappedLine) -> impl Iterator<Item = (usize, f32)> + '_ {
    line.wrap_boundaries().iter().filter_map(|b| {
        let glyph = line.runs().get(b.run_ix)?.glyphs.get(b.glyph_ix)?;
        Some((glyph.index, glyph.position.x.into()))
    })
}

/// Draws lines from the top left of `bounds`, aligned across its width.
pub(crate) fn paint_lines(
    lines: &[WrappedLine],
    bounds: Rectangle,
    line_height: f32,
    across: Alignment,
    window: &mut gpui::Window,
    app: &mut gpui::App,
) {
    let across = match across {
        Alignment::Default | Alignment::Left => TextAlign::Left,
        Alignment::Center => TextAlign::Center,
        Alignment::Right => TextAlign::Right,
    };
    let area = Some(convert::bounds(bounds));
    let mut at = convert::point(bounds.position());
    let line_height = px(line_height);
    for line in lines {
        let drawn = line
            .paint_background(at, line_height, across, area, window, app)
            .and_then(|()| line.paint(at, line_height, across, area, window, app));
        if let Err(e) = drawn {
            tracing::warn!("text could not be drawn: {e}");
        }
        at.y += line.size(line_height).height;
    }
}

type StyleFn<'a> = Box<dyn Fn(&Theme) -> Style + 'a>;

pub struct Text<'a> {
    paragraph: Paragraph,
    width: Length,
    height: Length,
    align_x: Alignment,
    align_y: alignment::Vertical,
    wrapping: Wrapping,
    style: Option<StyleFn<'a>>,
    /// The height the lines take, from layout.
    content_height: f32,
}

impl<'a> Text<'a> {
    fn from_paragraph(paragraph: Paragraph) -> Self {
        Self {
            paragraph,
            width: Length::Shrink,
            height: Length::Shrink,
            align_x: Alignment::Default,
            align_y: alignment::Vertical::Top,
            wrapping: Wrapping::Word,
            style: None,
            content_height: 0.0,
        }
    }

    pub fn size(mut self, s: impl Into<Pixels>) -> Self {
        self.paragraph.size = s.into().0;
        self
    }

    pub fn font(mut self, font: Font) -> Self {
        for r in &mut self.paragraph.runs {
            r.font = font;
        }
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

    pub fn align_x(mut self, a: impl Into<Alignment>) -> Self {
        self.align_x = a.into();
        self
    }

    pub fn align_y(mut self, a: impl Into<alignment::Vertical>) -> Self {
        self.align_y = a.into();
        self
    }

    pub fn wrapping(mut self, w: Wrapping) -> Self {
        self.wrapping = w;
        self
    }

    pub fn style(mut self, f: impl Fn(&Theme) -> Style + 'a) -> Self {
        self.style = Some(Box::new(f));
        self
    }

    pub fn color(self, c: impl Into<Color>) -> Self {
        let color = Some(c.into());
        self.style(move |_| Style { color })
    }
}

impl<M: 'static> Widget<M> for Text<'_> {
    fn size(&self) -> Size<Length> {
        Size::new(self.width, self.height)
    }

    fn layout(&mut self, cx: &mut LayoutCx, limits: &Limits) -> Size {
        let limits = limits.width(self.width).height(self.height);
        let room = limits.max.width;
        self.paragraph.wrap =
            (self.wrapping != Wrapping::None && room.is_finite()).then_some(room.max(1.0));
        let content = cx.text.measure(&self.paragraph);
        self.content_height = content.height;
        limits.resolve(self.width, self.height, content)
    }

    fn paint(&mut self, bounds: Rectangle, cx: &mut PaintCx<M>) {
        let color = self
            .style
            .as_ref()
            .and_then(|f| f(cx.theme).color)
            .unwrap_or(cx.text_color);
        let lines = self.paragraph.shape(color, cx.window);
        let top = align(self.align_y.into(), self.content_height, bounds.height);
        paint_lines(
            &lines,
            Rectangle::new(Point::new(bounds.x, bounds.y + top), bounds.size()),
            self.paragraph.line_height(),
            self.align_x,
            cx.window,
            cx.app,
        );
    }
}

impl<'a, M: 'static> From<Text<'a>> for Element<'a, M> {
    fn from(t: Text<'a>) -> Self {
        Element::new(t)
    }
}

impl<'a, M: 'static> From<&'a str> for Element<'a, M> {
    fn from(t: &'a str) -> Self {
        text(t).into()
    }
}

/// Text that can be shown: a string or a number.
pub trait IntoText {
    fn into_text(self) -> SharedString;
}

macro_rules! into_text {
    ($($t:ty => |$v:ident| $e:expr),* $(,)?) => {
        $(impl IntoText for $t {
            fn into_text(self) -> SharedString {
                let $v = self;
                $e.into()
            }
        })*
    };
}

into_text! {
    &str => |v| v.to_owned(),
    String => |v| v,
    &String => |v| v.clone(),
    Cow<'_, str> => |v| v.into_owned(),
    u8 => |v| v.to_string(),
    u32 => |v| v.to_string(),
    u64 => |v| v.to_string(),
    usize => |v| v.to_string(),
    i32 => |v| v.to_string(),
    f32 => |v| v.to_string(),
}

pub fn text<'a>(content: impl IntoText) -> Text<'a> {
    Text::from_paragraph(Paragraph::plain(
        content.into_text(),
        Font::DEFAULT,
        DEFAULT_SIZE,
    ))
}

/// Part of a [`rich_text`].
#[derive(Clone, Debug)]
pub struct Span {
    text: SharedString,
    run: Run,
}

impl Span {
    pub fn color(mut self, c: impl Into<Color>) -> Self {
        self.run.color = Some(c.into());
        self
    }

    pub fn background(mut self, c: impl Into<Color>) -> Self {
        self.run.background = Some(c.into());
        self
    }

    pub fn underline(mut self, underline: bool) -> Self {
        self.run.underline = underline;
        self
    }

    pub fn font(mut self, font: Font) -> Self {
        self.run.font = font;
        self
    }
}

pub fn span(content: impl IntoText) -> Span {
    let text = content.into_text();
    Span {
        run: Run::plain(text.len(), Font::DEFAULT, None),
        text,
    }
}

/// Spans one after the other, wrapped as one text.
pub fn rich_text<'a>(spans: impl IntoIterator<Item = Span>) -> Text<'a> {
    let mut text = String::new();
    let mut runs = Vec::new();
    for s in spans {
        text.push_str(&s.text);
        runs.push(s.run);
    }
    Text::from_paragraph(Paragraph {
        text: text.into(),
        runs,
        size: DEFAULT_SIZE,
        wrap: None,
    })
}
