//! One choice out of a menu.

use std::rc::Rc;

use gpui::{Hitbox, HitboxBehavior, MouseButton, MouseDownEvent};

use super::container::paint_box;
use super::mix;
use super::text::{paint_lines, Alignment, Paragraph};
use crate::convert;
use crate::element::{capture, Element, LayoutCx, Overlay, OverlayCx, PaintCx, Sender, Widget};
use crate::geometry::{
    Border, Color, Font, Length, Padding, Pixels, Point, Rectangle, Shadow, Size, Vector,
};
use crate::layout::{expand, Limits};
use crate::mouse::Interaction;
use crate::theme::Theme;

/// The room around the mark of an option.
const MENU_PAD: f32 = 2.0;

type OnPick<T, M> = Rc<dyn Fn(T) -> M>;

/// How a list looks.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Style {
    pub text: Color,
    pub background: Color,
    /// The open menu has it too.
    pub border: Border,
    pub menu_background: Color,
    pub menu_shadow: Shadow,
    /// The option under the pointer.
    pub hovered_text: Color,
    pub hovered_background: Color,
    /// The option picked before.
    pub picked_background: Color,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Status {
    Active,
    Hovered,
    Opened,
}

type StyleFn = Rc<dyn Fn(&Theme, Status) -> Style>;

pub struct PickList<T, M> {
    options: Vec<T>,
    selected: Option<T>,
    on_pick: OnPick<T, M>,
    text_size: f32,
    padding: Padding,
    width: Length,
    style: StyleFn,
    hitbox: Option<Hitbox>,
}

impl<T, M> PickList<T, M> {
    pub fn style(mut self, f: impl Fn(&Theme, Status) -> Style + 'static) -> Self {
        self.style = Rc::new(f);
        self
    }

    pub fn text_size(mut self, s: impl Into<Pixels>) -> Self {
        self.text_size = s.into().0;
        self
    }

    pub fn padding(mut self, p: impl Into<Padding>) -> Self {
        self.padding = p.into();
        self
    }

    pub fn width(mut self, w: impl Into<Length>) -> Self {
        self.width = w.into();
        self
    }
}

fn label(text: String, size: f32) -> Paragraph {
    Paragraph::plain(text, Font::DEFAULT, size)
}

impl<T: ToString + Clone + PartialEq + 'static, M: 'static> Widget<M> for PickList<T, M> {
    fn size(&self) -> Size<Length> {
        Size::new(self.width, Length::Shrink)
    }

    fn layout(&mut self, cx: &mut LayoutCx, limits: &Limits) -> Size {
        // As wide as the longest option, so picking one moves nothing.
        let widest = self
            .options
            .iter()
            .map(|o| cx.text.measure(&label(o.to_string(), self.text_size)).width)
            .fold(0.0, f32::max);
        let line = label(String::new(), self.text_size).line_height();
        let arrow = self.text_size + self.padding.left;
        let inner = limits.width(self.width).shrink(self.padding).resolve(
            self.width,
            Length::Shrink,
            Size::new(widest + arrow, line),
        );
        expand(inner, self.padding)
    }

    fn prepaint(&mut self, bounds: Rectangle, cx: &mut PaintCx<M>) {
        self.hitbox = Some(cx.control_hitbox(bounds));
        let open = cx.state(|| false);
        if *open.borrow() {
            cx.overlays.push(Box::new(Menu {
                options: self.options.clone(),
                selected: self.selected.clone(),
                on_pick: self.on_pick.clone(),
                text_size: self.text_size,
                padding: self.padding,
                style: self.style.clone(),
                around: bounds,
                open: open.clone(),
                sender: cx.sender.clone(),
                bounds: Rectangle::default(),
                rows: Vec::new(),
                hitbox: None,
            }));
        }
    }

    fn paint(&mut self, b: Rectangle, cx: &mut PaintCx<M>) {
        let hitbox = self.hitbox.take().expect("placed before it is painted");
        let open = cx.state(|| false);
        let over = cx.is_hovered(&hitbox);
        cx.cursor(Interaction::Pointer, &hitbox);

        let status = match (*open.borrow(), over) {
            (true, _) => Status::Opened,
            (_, true) => Status::Hovered,
            _ => Status::Active,
        };
        let style = (self.style)(cx.theme, status);
        paint_box(
            cx.window,
            b,
            Some(style.background.into()),
            style.border,
            Shadow::default(),
        );
        if let Some(s) = &self.selected {
            let text = label(s.to_string(), self.text_size);
            let lines = text.shape(style.text, cx.window);
            let at = Rectangle::new(
                Point::new(b.x + self.padding.left, b.y + self.padding.top),
                Size::new(b.width, text.line_height()),
            );
            paint_lines(
                &lines,
                at,
                text.line_height(),
                Alignment::Left,
                cx.window,
                cx.app,
            );
        }
        // The arrow.
        let half = self.text_size * 0.28;
        let tip = Point::new(
            b.x + b.width - self.padding.right - half,
            b.center_y() + half / 2.0,
        );
        let mut arrow = gpui::PathBuilder::stroke(gpui::px(1.5));
        arrow.move_to(convert::point(tip + Vector::new(-half, -half)));
        arrow.line_to(convert::point(tip));
        arrow.line_to(convert::point(tip + Vector::new(half, -half)));
        if let Ok(path) = arrow.build() {
            cx.window.paint_path(path, convert::hsla(style.text));
        }

        let ui = Rc::clone(cx.ui);
        cx.window
            .on_mouse_event(move |e: &MouseDownEvent, phase, window, app| {
                if phase.bubble() && e.button == MouseButton::Left && ui.over(&hitbox, window) {
                    let now = !*open.borrow();
                    *open.borrow_mut() = now;
                    window.refresh();
                    capture(&ui, app);
                }
            });
    }
}

struct Menu<T, M> {
    options: Vec<T>,
    selected: Option<T>,
    on_pick: OnPick<T, M>,
    text_size: f32,
    padding: Padding,
    style: StyleFn,
    around: Rectangle,
    open: Rc<std::cell::RefCell<bool>>,
    sender: Sender<M>,
    bounds: Rectangle,
    rows: Vec<Hitbox>,
    hitbox: Option<Hitbox>,
}

impl<T, M> Menu<T, M> {
    fn row_height(&self) -> f32 {
        label(String::new(), self.text_size).line_height() + self.padding.vertical()
    }

    fn row(&self, i: usize) -> Rectangle {
        let h = self.row_height();
        Rectangle::new(
            Point::new(self.bounds.x, self.bounds.y + h * i as f32),
            Size::new(self.bounds.width, h),
        )
    }
}

impl<T: ToString + Clone + PartialEq + 'static, M: 'static> Overlay for Menu<T, M> {
    fn prepaint(&mut self, cx: &mut OverlayCx) {
        let height = self.row_height() * self.options.len() as f32;
        let below = self.around.y + self.around.height;
        // Above when there is more room there and not enough below.
        let y = if below + height > cx.viewport.height && self.around.y > cx.viewport.height - below
        {
            (self.around.y - height).max(0.0)
        } else {
            below
        };
        self.bounds = Rectangle::new(
            Point::new(self.around.x, y),
            Size::new(self.around.width, height),
        );
        let hitbox = cx
            .window
            .insert_hitbox(convert::bounds(self.bounds), HitboxBehavior::BlockMouse);
        cx.ui.controls.borrow_mut().push(hitbox.clone());
        self.hitbox = Some(hitbox);
        self.rows = (0..self.options.len())
            .map(|i| {
                cx.window
                    .insert_hitbox(convert::bounds(self.row(i)), HitboxBehavior::Normal)
            })
            .collect();
    }

    fn paint(&mut self, cx: &mut OverlayCx) {
        let style = (self.style)(cx.theme, Status::Active);
        paint_box(
            cx.window,
            self.bounds,
            Some(style.menu_background.into()),
            style.border,
            style.menu_shadow,
        );
        for (i, option) in self.options.iter().enumerate() {
            let row = self.row(i);
            let over = cx.ui.watch_hover(&self.rows[i], cx.window);
            cx.window
                .set_cursor_style(gpui::CursorStyle::PointingHand, &self.rows[i]);
            let picked = self.selected.as_ref() == Some(option);
            if over || picked {
                paint_box(
                    cx.window,
                    row.expand(-MENU_PAD),
                    Some(
                        if over {
                            style.hovered_background
                        } else {
                            style.picked_background
                        }
                        .into(),
                    ),
                    Border {
                        radius: (style.border.radius.top_left - MENU_PAD).max(0.0).into(),
                        ..Border::default()
                    },
                    Shadow::default(),
                );
            }
            let text = label(option.to_string(), self.text_size);
            let lines = text.shape(
                if over { style.hovered_text } else { style.text },
                cx.window,
            );
            let at = Rectangle::new(
                Point::new(row.x + self.padding.left, row.y + self.padding.top),
                row.size(),
            );
            paint_lines(
                &lines,
                at,
                text.line_height(),
                Alignment::Left,
                cx.window,
                cx.app,
            );
        }

        let (ui, rows, options) = (Rc::clone(cx.ui), self.rows.clone(), self.options.clone());
        let (on_pick, sender, open) =
            (self.on_pick.clone(), self.sender.clone(), self.open.clone());
        // A press closes the menu; one on a row picks it. The capture
        // phase, so the press reaches nothing else.
        cx.window
            .on_mouse_event(move |e: &MouseDownEvent, phase, window, app| {
                if !phase.capture() {
                    return;
                }
                if e.button != MouseButton::Left {
                    capture(&ui, app);
                    return;
                }
                *open.borrow_mut() = false;
                if let Some(i) = rows.iter().position(|r| ui.over(r, window)) {
                    sender.send(on_pick(options[i].clone()), app);
                }
                window.refresh();
                capture(&ui, app);
            });
    }
}

impl<'a, T: ToString + Clone + PartialEq + 'static, M: 'static> From<PickList<T, M>>
    for Element<'a, M>
{
    fn from(p: PickList<T, M>) -> Self {
        Element::new(p)
    }
}

fn default(theme: &Theme, status: Status) -> Style {
    let p = theme.palette();
    let background = mix(p.background, p.text, 0.06);
    Style {
        text: p.text,
        background,
        border: Border {
            color: match status {
                Status::Active => mix(p.background, p.text, 0.4),
                Status::Hovered | Status::Opened => p.primary,
            },
            width: 1.0,
            radius: 5.0.into(),
        },
        menu_background: background,
        menu_shadow: Shadow {
            color: Color::BLACK.scale_alpha(0.3),
            offset: Vector::new(0.0, 2.0),
            blur_radius: 8.0,
        },
        hovered_text: Color::WHITE,
        hovered_background: p.primary,
        picked_background: p.primary.scale_alpha(0.25),
    }
}

pub fn pick_list<T: Clone, M>(
    options: impl AsRef<[T]>,
    selected: Option<T>,
    on_pick: impl Fn(T) -> M + 'static,
) -> PickList<T, M> {
    PickList {
        options: options.as_ref().to_vec(),
        selected,
        on_pick: Rc::new(on_pick),
        text_size: 16.0,
        padding: Padding {
            top: 5.0,
            right: 10.0,
            bottom: 5.0,
            left: 10.0,
        },
        width: Length::Shrink,
        style: Rc::new(default),
        hitbox: None,
    }
}
