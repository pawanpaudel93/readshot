//! A field for one line of text.

use std::rc::Rc;

use super::field::{apply, is_focused, Act, Binding, Field, FieldState, KeyUse, Keys, Look};
use super::text::LINE_HEIGHT;
use super::Id;
use crate::element::{Element, LayoutCx, PaintCx, Widget};
use crate::geometry::{Background, Border, Color, Font, Length, Padding, Pixels, Rectangle, Size};
use crate::keyboard::Event;
use crate::layout::{expand, Limits};
use crate::theme::Theme;
use crate::widget::container::paint_box;
use crate::widget::mix;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Status {
    Active,
    Hovered,
    Focused { is_hovered: bool },
    Disabled,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Style {
    pub background: Background,
    pub border: Border,
    pub icon: Color,
    pub placeholder: Color,
    pub value: Color,
    pub selection: Color,
}

fn default_style(theme: &Theme, status: Status) -> Style {
    let p = theme.palette();
    Style {
        background: p.background.into(),
        border: Border {
            color: match status {
                Status::Focused { .. } => p.primary,
                _ => mix(p.background, p.text, 0.4),
            },
            width: 1.0,
            radius: 2.0.into(),
        },
        icon: p.text,
        placeholder: mix(p.background, p.text, 0.5),
        value: p.text,
        selection: p.primary.scale_alpha(0.4),
    }
}

pub struct TextInput<'a, M> {
    id: Option<Id>,
    placeholder: String,
    value: String,
    on_input: Option<Rc<dyn Fn(String) -> M>>,
    on_submit: Option<M>,
    font: Font,
    size: f32,
    padding: Padding,
    width: Length,
    style: Box<dyn Fn(&Theme, Status) -> Style + 'a>,
    hitbox: Option<gpui::Hitbox>,
}

impl<'a, M> TextInput<'a, M> {
    pub fn id(mut self, id: impl Into<Id>) -> Self {
        self.id = Some(id.into());
        self
    }

    /// Without this the field is disabled.
    pub fn on_input(mut self, f: impl Fn(String) -> M + 'static) -> Self {
        self.on_input = Some(Rc::new(f));
        self
    }

    /// Sent for Enter.
    pub fn on_submit(mut self, m: M) -> Self {
        self.on_submit = Some(m);
        self
    }

    pub fn font(mut self, font: Font) -> Self {
        self.font = font;
        self
    }

    pub fn size(mut self, s: impl Into<Pixels>) -> Self {
        self.size = s.into().0;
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

    pub fn style(mut self, f: impl Fn(&Theme, Status) -> Style + 'a) -> Self {
        self.style = Box::new(f);
        self
    }
}

impl<M: Clone + 'static> Widget<M> for TextInput<'_, M> {
    fn size(&self) -> Size<Length> {
        Size::new(self.width, Length::Shrink)
    }

    fn layout(&mut self, _: &mut LayoutCx, limits: &Limits) -> Size {
        let height = self.size * LINE_HEIGHT;
        let inner = limits.width(self.width).shrink(self.padding).resolve(
            self.width,
            Length::Fixed(height),
            Size::new(0.0, height),
        );
        expand(inner, self.padding)
    }

    fn prepaint(&mut self, bounds: Rectangle, cx: &mut PaintCx<M>) {
        self.hitbox = Some(cx.control_hitbox(bounds));
    }

    fn paint(&mut self, bounds: Rectangle, cx: &mut PaintCx<M>) {
        let state = cx.state(FieldState::new);
        state.borrow_mut().show(&self.value);
        let hitbox = self.hitbox.take().expect("placed before it is painted");
        let over = cx.is_hovered(&hitbox);
        let focused = is_focused(cx.ui, cx.key, self.id.as_ref(), &state);
        let status = match (&self.on_input, focused, over) {
            (None, ..) => Status::Disabled,
            (_, true, is_hovered) => Status::Focused { is_hovered },
            (_, _, true) => Status::Hovered,
            _ => Status::Active,
        };
        let style = (self.style)(cx.theme, status);
        paint_box(
            cx.window,
            bounds,
            Some(style.background),
            style.border,
            Default::default(),
        );

        let act = self.on_input.clone().map(|on_input| -> Act {
            let (state, sender) = (state.clone(), cx.sender.clone());
            Rc::new(move |action, window, app| {
                apply(&state, &action, window);
                if action.is_edit() {
                    let text = state.borrow().buffer.text().to_owned();
                    sender.send(on_input(text), app);
                }
            })
        });
        let (submit, sender) = (self.on_submit.clone(), cx.sender.clone());
        let keys: Keys = Rc::new(move |e, run, window, app| {
            let Event::KeyPressed {
                key,
                modifiers,
                text,
                ..
            } = e
            else {
                return KeyUse::Ignored;
            };
            match Binding::of(key, *modifiers, text.is_some()) {
                None => KeyUse::Ignored,
                Some(Binding::Enter) => match &submit {
                    None => KeyUse::Ignored,
                    Some(m) => {
                        sender.send(m.clone(), app);
                        KeyUse::Used
                    }
                },
                Some(b) => run(&b, window, app),
            }
        });
        Field {
            state,
            id: self.id.clone(),
            placeholder: std::mem::take(&mut self.placeholder),
            font: self.font,
            size: self.size,
            padding: self.padding,
            multiline: false,
            key: cx.key,
        }
        .paint(
            bounds,
            hitbox,
            Look {
                placeholder: style.placeholder,
                value: style.value,
                selection: style.selection,
            },
            act,
            keys,
            cx,
        );
    }
}

impl<'a, M: Clone + 'static> From<TextInput<'a, M>> for Element<'a, M> {
    fn from(t: TextInput<'a, M>) -> Self {
        Element::new(t)
    }
}

pub fn text_input<'a, M>(placeholder: &str, value: &str) -> TextInput<'a, M> {
    TextInput {
        id: None,
        placeholder: placeholder.to_owned(),
        value: value.to_owned(),
        on_input: None,
        on_submit: None,
        font: Font::DEFAULT,
        size: super::text::DEFAULT_SIZE,
        padding: 5.0.into(),
        width: Length::Fill,
        style: Box::new(default_style),
        hitbox: None,
    }
}
