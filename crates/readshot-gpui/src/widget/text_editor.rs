//! A field for many lines of text. The app keeps the [`Content`] and
//! performs on it the actions the field reports.

use std::rc::Rc;

use super::field::{apply, is_focused, Act, Buffer, Field, FieldState, KeyUse, Keys, Look};
pub use super::field::{Action, Binding, Edit, Motion};
use crate::element::{Element, LayoutCx, PaintCx, Widget};
use crate::geometry::{Background, Border, Color, Font, Length, Padding, Pixels, Rectangle, Size};
use crate::keyboard::{Event, Key, Modifiers};
use crate::layout::{expand, Limits};
use crate::theme::Theme;
use crate::widget::container::paint_box;
use crate::widget::{mix, Id};

/// The text of a [`text_editor`], with its caret.
#[derive(Clone, Debug, Default)]
pub struct Content(Buffer);

impl Content {
    /// With the caret at the end.
    pub fn with_text(text: &str) -> Self {
        Self(Buffer::new(text))
    }

    pub fn text(&self) -> String {
        self.0.text().to_owned()
    }

    pub fn perform(&mut self, action: Action) {
        self.0.perform(&action);
    }
}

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
    pub placeholder: Color,
    pub value: Color,
    pub selection: Color,
}

/// A key pressed in the focused editor.
#[derive(Clone, Debug, PartialEq)]
pub struct KeyPress {
    pub key: Key,
    pub modifiers: Modifiers,
    pub text: Option<String>,
    pub status: Status,
}

impl<M> Binding<M> {
    /// What the key does by default. `None` leaves it to the rest of the
    /// window.
    pub fn from_key_press(k: KeyPress) -> Option<Self> {
        Self::of(&k.key, k.modifiers, k.text.is_some())
    }

    /// The part of it that needs no message, or the message.
    fn split(self) -> Result<Binding<()>, M> {
        Ok(match self {
            Self::Custom(m) => return Err(m),
            Self::Insert => Binding::Insert,
            Self::Enter => Binding::Enter,
            Self::Backspace => Binding::Backspace,
            Self::Delete => Binding::Delete,
            Self::DeleteTo(m) => Binding::DeleteTo(m),
            Self::Move(m) => Binding::Move(m),
            Self::Select(m) => Binding::Select(m),
            Self::SelectAll => Binding::SelectAll,
            Self::Copy => Binding::Copy,
            Self::Cut => Binding::Cut,
            Self::Paste => Binding::Paste,
            Self::Unfocus => Binding::Unfocus,
        })
    }
}

type KeyBinding<M> = Rc<dyn Fn(KeyPress) -> Option<Binding<M>>>;

pub struct TextEditor<'a, M> {
    content: &'a Content,
    id: Option<Id>,
    placeholder: String,
    on_action: Option<Rc<dyn Fn(Action) -> M>>,
    key_binding: KeyBinding<M>,
    size: f32,
    padding: Padding,
    style: Box<dyn Fn(&Theme, Status) -> Style + 'a>,
    hitbox: Option<gpui::Hitbox>,
}

impl<'a, M> TextEditor<'a, M> {
    /// The name it is given the focus by.
    pub fn id(mut self, id: impl Into<Id>) -> Self {
        self.id = Some(id.into());
        self
    }

    pub fn placeholder(mut self, p: &str) -> Self {
        p.clone_into(&mut self.placeholder);
        self
    }

    /// Without this the editor is disabled.
    pub fn on_action(mut self, f: impl Fn(Action) -> M + 'static) -> Self {
        self.on_action = Some(Rc::new(f));
        self
    }

    pub fn key_binding(mut self, f: impl Fn(KeyPress) -> Option<Binding<M>> + 'static) -> Self {
        self.key_binding = Rc::new(f);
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

    pub fn style(mut self, f: impl Fn(&Theme, Status) -> Style + 'a) -> Self {
        self.style = Box::new(f);
        self
    }

    fn field(&self, state: Rc<std::cell::RefCell<FieldState>>, key: u64) -> Field {
        Field {
            state,
            id: self.id.clone(),
            placeholder: self.placeholder.clone(),
            font: Font::DEFAULT,
            size: self.size,
            padding: self.padding,
            multiline: true,
            key,
        }
    }
}

impl<M: 'static> Widget<M> for TextEditor<'_, M> {
    fn size(&self) -> Size<Length> {
        Size::new(Length::Fill, Length::Shrink)
    }

    fn layout(&mut self, cx: &mut LayoutCx, limits: &Limits) -> Size {
        let state = cx.state(FieldState::new);
        state.borrow_mut().buffer.clone_from(&self.content.0);
        let limits = limits.shrink(self.padding);
        // A placeholder too long for one line is cut off, so that the box
        // doesn't shrink when typing starts.
        let field = Field {
            placeholder: String::new(),
            ..self.field(state, cx.key)
        };
        let text = field.paragraph(limits.max.width);
        let content = cx.text.measure(&text);
        expand(
            limits.resolve(Length::Fill, Length::Shrink, content),
            self.padding,
        )
    }

    fn prepaint(&mut self, bounds: Rectangle, cx: &mut PaintCx<M>) {
        self.hitbox = Some(cx.control_hitbox(bounds));
    }

    fn paint(&mut self, bounds: Rectangle, cx: &mut PaintCx<M>) {
        let state = cx.state(FieldState::new);
        let hitbox = self.hitbox.take().expect("placed before it is painted");
        let over = cx.is_hovered(&hitbox);
        let status = match (
            &self.on_action,
            is_focused(cx.ui, cx.key, self.id.as_ref(), &state),
            over,
        ) {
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

        let act = self.on_action.clone().map(|on_action| -> Act {
            let (state, sender) = (state.clone(), cx.sender.clone());
            Rc::new(move |action, window, app| {
                apply(&state, &action, window);
                sender.send(on_action(action), app);
            })
        });
        let (bind, sender) = (self.key_binding.clone(), cx.sender.clone());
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
            let press = KeyPress {
                key: key.clone(),
                modifiers: *modifiers,
                text: text.clone(),
                status,
            };
            match bind(press).map(Binding::split) {
                None => KeyUse::Ignored,
                Some(Ok(b)) => run(&b, window, app),
                Some(Err(m)) => {
                    sender.send(m, app);
                    KeyUse::Used
                }
            }
        });
        self.field(state, cx.key).paint(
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

impl<'a, M: 'static> From<TextEditor<'a, M>> for Element<'a, M> {
    fn from(t: TextEditor<'a, M>) -> Self {
        Element::new(t)
    }
}

pub fn text_editor<M: 'static>(content: &Content) -> TextEditor<'_, M> {
    TextEditor {
        content,
        id: None,
        placeholder: String::new(),
        on_action: None,
        key_binding: Rc::new(Binding::from_key_press),
        size: super::text::DEFAULT_SIZE,
        padding: 5.0.into(),
        style: Box::new(|theme, _| {
            let p = theme.palette();
            Style {
                background: p.background.into(),
                border: Border {
                    color: mix(p.background, p.text, 0.4),
                    width: 1.0,
                    radius: 2.0.into(),
                },
                placeholder: mix(p.background, p.text, 0.5),
                value: p.text,
                selection: p.primary.scale_alpha(0.4),
            }
        }),
        hitbox: None,
    }
}
