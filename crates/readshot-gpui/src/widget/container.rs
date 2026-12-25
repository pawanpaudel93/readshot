//! A box around one widget: padding, alignment, background and border.

use crate::convert;
use crate::element::{Element, LayoutCx, PaintCx, Widget};
use crate::geometry::{
    alignment, Alignment, Background, Border, Color, Length, Padding, Pixels, Point, Rectangle,
    Shadow, Size,
};
use crate::layout::{align, expand, fit_padding, Limits};
use crate::theme::Theme;

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Style {
    pub text_color: Option<Color>,
    pub background: Option<Background>,
    pub border: Border,
    pub shadow: Shadow,
}

/// A shadow fades out at the blur radius; GPUI's goes on well past it.
const REACH: f32 = 0.6;

fn is_opaque(b: Background) -> bool {
    match b {
        Background::Color(c) => c.a >= 1.0,
        Background::Gradient(_) => false,
    }
}

/// Everything around a box, in four pieces that don't overlap.
fn around(b: Rectangle) -> [Rectangle; 4] {
    const FAR: f32 = 1000.0;
    let piece = |x, y, width, height| Rectangle {
        x,
        y,
        width,
        height,
    };
    let (right, bottom) = (b.x + b.width, b.y + b.height);
    let wide = b.width + 2.0 * FAR;
    [
        piece(b.x - FAR, b.y - FAR, wide, FAR),
        piece(b.x - FAR, bottom, wide, FAR),
        piece(b.x - FAR, b.y, FAR, b.height),
        piece(right, b.y, FAR, b.height),
    ]
}

/// Draws a box's shadow, background and border.
pub(crate) fn paint_box(
    window: &mut gpui::Window,
    bounds: Rectangle,
    background: Option<Background>,
    border: Border,
    shadow: Shadow,
) {
    if bounds.width <= 0.0 || bounds.height <= 0.0 {
        return;
    }
    let b = convert::bounds(bounds);
    let corners = convert::corners(border.radius, bounds.size());
    if shadow.color.a > 0.0 {
        let drop = [gpui::BoxShadow {
            color: convert::hsla(shadow.color),
            offset: gpui::point(gpui::px(shadow.offset.x), gpui::px(shadow.offset.y)),
            blur_radius: gpui::px(shadow.blur_radius * REACH),
            spread_radius: gpui::px(0.0),
            inset: false,
        }];
        if background.is_some_and(is_opaque) {
            window.paint_drop_shadows(b, corners, &drop);
        } else {
            // GPUI's goes on under the box, where it would show through.
            for side in around(bounds) {
                let mask = gpui::ContentMask {
                    bounds: convert::bounds(side),
                };
                window.with_content_mask(Some(mask), |w| w.paint_drop_shadows(b, corners, &drop));
            }
        }
    }
    let bordered = border.width > 0.0 && border.color.a > 0.0;
    // Whole pixels, rounded up from a half: GPUI rounds down.
    let scale = window.scale_factor();
    let width = (border.width * scale).round().max(1.0) / scale;
    if background.is_none() && !bordered {
        return;
    }
    window.paint_quad(gpui::quad(
        b,
        corners,
        convert::background(background.unwrap_or(Color::TRANSPARENT.into())),
        gpui::px(if bordered { width } else { 0.0 }),
        convert::hsla(border.color),
        gpui::BorderStyle::Solid,
    ));
}

type StyleFn<'a> = Box<dyn Fn(&Theme) -> Style + 'a>;

pub struct Container<'a, M> {
    content: Element<'a, M>,
    width: Length,
    height: Length,
    max_width: f32,
    max_height: f32,
    padding: Padding,
    align_x: Alignment,
    align_y: Alignment,
    clip: bool,
    style: StyleFn<'a>,
}

impl<'a, M: 'static> Container<'a, M> {
    pub fn new(content: impl Into<Element<'a, M>>) -> Self {
        let content = content.into();
        let wish = content.wish();
        let fluid = |l: Length| {
            if l.is_fill() {
                Length::Fill
            } else {
                Length::Shrink
            }
        };
        Self {
            width: fluid(wish.width),
            height: fluid(wish.height),
            content,
            max_width: f32::INFINITY,
            max_height: f32::INFINITY,
            padding: Padding::ZERO,
            align_x: Alignment::Start,
            align_y: Alignment::Start,
            clip: false,
            style: Box::new(|_| Style::default()),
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

    pub fn max_width(mut self, w: impl Into<Pixels>) -> Self {
        self.max_width = w.into().0;
        self
    }

    pub fn max_height(mut self, h: impl Into<Pixels>) -> Self {
        self.max_height = h.into().0;
        self
    }

    pub fn padding(mut self, p: impl Into<Padding>) -> Self {
        self.padding = p.into();
        self
    }

    pub fn align_x(mut self, a: impl Into<alignment::Horizontal>) -> Self {
        self.align_x = a.into().into();
        self
    }

    pub fn align_y(mut self, a: impl Into<alignment::Vertical>) -> Self {
        self.align_y = a.into().into();
        self
    }

    pub fn center_x(self, w: impl Into<Length>) -> Self {
        self.width(w).align_x(alignment::Horizontal::Center)
    }

    pub fn center_y(self, h: impl Into<Length>) -> Self {
        self.height(h).align_y(alignment::Vertical::Center)
    }

    pub fn center(self, l: impl Into<Length>) -> Self {
        let l = l.into();
        self.center_x(l).center_y(l)
    }

    /// Cuts off what doesn't fit.
    pub fn clip(mut self, clip: bool) -> Self {
        self.clip = clip;
        self
    }

    pub fn style(mut self, f: impl Fn(&Theme) -> Style + 'a) -> Self {
        self.style = Box::new(f);
        self
    }
}

impl<M: 'static> Widget<M> for Container<'_, M> {
    fn size(&self) -> Size<Length> {
        Size::new(self.width, self.height)
    }

    fn layout(&mut self, cx: &mut LayoutCx, limits: &Limits) -> Size {
        let limits = limits
            .max_width(self.max_width)
            .max_height(self.max_height)
            .width(self.width)
            .height(self.height);
        let content = self
            .content
            .layout(cx, 0, &limits.shrink(self.padding).loose());
        let padding = fit_padding(self.padding, content, limits.max);
        let inner = limits
            .shrink(padding)
            .resolve(self.width, self.height, content);
        self.content.offset = Point::new(
            padding.left + align(self.align_x, content.width, inner.width),
            padding.top + align(self.align_y, content.height, inner.height),
        );
        expand(inner, padding)
    }

    fn prepaint(&mut self, bounds: Rectangle, cx: &mut PaintCx<M>) {
        let content = &mut self.content;
        if self.clip {
            cx.clipped(bounds, |cx| content.prepaint(bounds.position(), cx));
        } else {
            content.prepaint(bounds.position(), cx);
        }
    }

    fn paint(&mut self, bounds: Rectangle, cx: &mut PaintCx<M>) {
        let style = (self.style)(cx.theme);
        paint_box(
            cx.window,
            bounds,
            style.background,
            style.border,
            style.shadow,
        );
        let content = &mut self.content;
        cx.with_text_color(style.text_color, |cx| {
            if self.clip {
                cx.clipped(bounds, |cx| content.paint(bounds.position(), cx));
            } else {
                content.paint(bounds.position(), cx);
            }
        });
    }
}

impl<'a, M: 'static> From<Container<'a, M>> for Element<'a, M> {
    fn from(c: Container<'a, M>) -> Self {
        Element::new(c)
    }
}

pub fn container<'a, M: 'static>(content: impl Into<Element<'a, M>>) -> Container<'a, M> {
    Container::new(content)
}
