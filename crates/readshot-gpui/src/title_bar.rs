//! The title bar and resize edges of a window whose desktop draws none:
//! some Wayland desktops, GNOME among them, leave both to the app.

use std::rc::Rc;

use gpui::{
    App, CursorStyle, Decorations, Hitbox, HitboxBehavior, MouseButton, MouseDownEvent,
    MouseUpEvent, ResizeEdge, Window,
};

use crate::convert;
use crate::element::{capture, Ui};
use crate::geometry::{Border, Font, Point, Rectangle, Shadow, Size, Vector};
use crate::host::window_size;
use crate::theme;
use crate::widget::container::paint_box;
use crate::widget::mix;
use crate::widget::text::{paint_lines, Alignment, Paragraph};

const HEIGHT: f32 = 34.0;
const BUTTON: f32 = 24.0;
/// How near an edge a press resizes.
const EDGE: f32 = 5.0;

fn is_drawn(ui: &Ui, window: &Window) -> bool {
    ui.wants_title_bar.get()
        && !window.is_fullscreen()
        && matches!(window.window_decorations(), Decorations::Client { .. })
}

/// The room the bar takes from the widgets.
pub(crate) fn height(ui: &Ui, window: &Window) -> f32 {
    if is_drawn(ui, window) {
        HEIGHT
    } else {
        0.0
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Button {
    Minimize,
    Maximize,
    Close,
}

pub(crate) struct TitleBar {
    bar: Hitbox,
    buttons: Vec<(Button, Rectangle, Hitbox)>,
    edges: Vec<(ResizeEdge, Hitbox)>,
}

/// The strips along the edges of a window, corners last so they win.
fn edges(s: Size) -> [(ResizeEdge, Rectangle); 8] {
    use ResizeEdge as E;
    let r = |x, y, w, h| Rectangle::new(Point::new(x, y), Size::new(w, h));
    let (w, h, e, c) = (s.width, s.height, EDGE, EDGE * 2.0);
    [
        (E::Top, r(0.0, 0.0, w, e)),
        (E::Bottom, r(0.0, h - e, w, e)),
        (E::Left, r(0.0, 0.0, e, h)),
        (E::Right, r(w - e, 0.0, e, h)),
        (E::TopLeft, r(0.0, 0.0, c, c)),
        (E::TopRight, r(w - c, 0.0, c, c)),
        (E::BottomLeft, r(0.0, h - c, c, c)),
        (E::BottomRight, r(w - c, h - c, c, c)),
    ]
}

impl TitleBar {
    pub fn place(ui: &Ui, window: &mut Window) -> Option<Self> {
        if !is_drawn(ui, window) {
            return None;
        }
        let size = window_size(window);
        let mut insert = |r| window.insert_hitbox(convert::bounds(r), HitboxBehavior::BlockMouse);
        let bar = insert(Rectangle::new(Point::ORIGIN, Size::new(size.width, HEIGHT)));
        let gap = (HEIGHT - BUTTON) / 2.0;
        let buttons = [Button::Close, Button::Maximize, Button::Minimize]
            .into_iter()
            .enumerate()
            .map(|(i, b)| {
                let at = Point::new(size.width - (BUTTON + gap) * (i + 1) as f32 - gap, gap);
                let r = Rectangle::new(at, Size::new(BUTTON, BUTTON));
                (b, r, insert(r))
            })
            .collect();
        let edges = edges(size).map(|(e, r)| (e, insert(r))).into();
        Some(Self {
            bar,
            buttons,
            edges,
        })
    }

    pub fn paint(
        self,
        ui: &Rc<Ui>,
        style: theme::Style,
        title: &str,
        close: impl Fn(&mut Window, &mut App) + 'static,
        window: &mut Window,
        app: &mut App,
    ) {
        let width = window_size(window).width;
        let area = Rectangle::new(Point::ORIGIN, Size::new(width, HEIGHT));
        paint_box(
            window,
            area,
            Some(mix(style.background_color, style.text_color, 0.08).into()),
            Border::default(),
            Shadow::default(),
        );
        let text = Paragraph::plain(title.to_owned(), Font::DEFAULT, 13.0);
        let lines = text.shape(style.text_color, window);
        let middle = area.y + (HEIGHT - text.line_height()) / 2.0;
        paint_lines(
            &lines,
            Rectangle::new(Point::new(0.0, middle), area.size()),
            text.line_height(),
            Alignment::Center,
            window,
            app,
        );

        let bar = self.bar;
        let held = ui.clone();
        window.on_mouse_event(move |e: &MouseDownEvent, phase, window, app| {
            if phase.bubble() && e.button == MouseButton::Left && held.over(&bar, window) {
                if e.click_count == 2 {
                    window.zoom_window();
                } else {
                    window.start_window_move();
                }
                capture(&held, app);
            }
        });

        let close = Rc::new(close);
        for (button, r, hitbox) in self.buttons {
            if ui.watch_hover(&hitbox, window) {
                paint_box(
                    window,
                    r,
                    Some(mix(style.background_color, style.text_color, 0.2).into()),
                    Border {
                        radius: (BUTTON / 2.0).into(),
                        ..Border::default()
                    },
                    Shadow::default(),
                );
            }
            paint_mark(button, r, style, window);
            let (ui, close, down) = (ui.clone(), close.clone(), hitbox.clone());
            let held = ui.clone();
            window.on_mouse_event(move |_: &MouseDownEvent, phase, window, app| {
                // Not a press on the bar underneath.
                if phase.bubble() && held.over(&down, window) {
                    capture(&held, app);
                }
            });
            window.on_mouse_event(move |e: &MouseUpEvent, phase, window, app| {
                if phase.bubble() && e.button == MouseButton::Left && ui.over(&hitbox, window) {
                    match button {
                        Button::Minimize => window.minimize_window(),
                        Button::Maximize => window.zoom_window(),
                        Button::Close => close(window, app),
                    }
                    capture(&ui, app);
                }
            });
        }

        for (edge, hitbox) in self.edges {
            use ResizeEdge as E;
            let shape = match edge {
                E::Top | E::Bottom => CursorStyle::ResizeUpDown,
                E::Left | E::Right => CursorStyle::ResizeLeftRight,
                E::TopLeft | E::BottomRight => CursorStyle::ResizeUpLeftDownRight,
                E::TopRight | E::BottomLeft => CursorStyle::ResizeUpRightDownLeft,
            };
            window.set_cursor_style(shape, &hitbox);
            let ui = ui.clone();
            window.on_mouse_event(move |e: &MouseDownEvent, phase, window, app| {
                if phase.bubble() && e.button == MouseButton::Left && ui.over(&hitbox, window) {
                    window.start_window_resize(edge);
                    capture(&ui, app);
                }
            });
        }
    }
}

fn paint_mark(button: Button, r: Rectangle, style: theme::Style, window: &mut Window) {
    let c = Point::new(r.center_x(), r.center_y());
    let at = |x: f32, y: f32| convert::point(c + Vector::new(x, y));
    let mut p = gpui::PathBuilder::stroke(gpui::px(1.3));
    match button {
        Button::Minimize => {
            p.move_to(at(-4.0, 3.5));
            p.line_to(at(4.0, 3.5));
        }
        Button::Maximize => {
            p.move_to(at(-4.0, -4.0));
            p.line_to(at(4.0, -4.0));
            p.line_to(at(4.0, 4.0));
            p.line_to(at(-4.0, 4.0));
            p.close();
        }
        Button::Close => {
            p.move_to(at(-4.0, -4.0));
            p.line_to(at(4.0, 4.0));
            p.move_to(at(4.0, -4.0));
            p.line_to(at(-4.0, 4.0));
        }
    }
    if let Ok(path) = p.build() {
        window.paint_path(path, convert::hsla(style.text_color));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn corners_win_over_the_edges_they_share() {
        let all = edges(Size::new(300.0, 200.0));
        let top = |p: Point| {
            all.iter()
                .rev()
                .find(|(_, r)| r.contains(p))
                .map(|(e, _)| *e)
        };
        assert_eq!(top(Point::new(2.0, 2.0)), Some(ResizeEdge::TopLeft));
        assert_eq!(top(Point::new(150.0, 2.0)), Some(ResizeEdge::Top));
        assert_eq!(top(Point::new(298.0, 198.0)), Some(ResizeEdge::BottomRight));
        assert_eq!(top(Point::new(150.0, 100.0)), None);
    }
}
