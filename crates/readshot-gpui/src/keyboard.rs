//! Keys and modifiers as the app's key maps read them, and their
//! translation from GPUI keystrokes.

use std::ops::{BitAnd, BitOr, BitOrAssign, Not};

/// Modifier keys held down.
#[derive(Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Modifiers(u8);

impl Modifiers {
    pub const SHIFT: Self = Self(1);
    pub const CTRL: Self = Self(1 << 1);
    pub const ALT: Self = Self(1 << 2);
    /// ⌘ on macOS, the Windows / Super key elsewhere.
    pub const LOGO: Self = Self(1 << 3);

    /// The modifier of ordinary shortcuts: ⌘ on macOS, Ctrl elsewhere.
    pub const COMMAND: Self = if cfg!(target_os = "macos") {
        Self::LOGO
    } else {
        Self::CTRL
    };

    pub const fn empty() -> Self {
        Self(0)
    }

    pub const fn is_empty(self) -> bool {
        self.0 == 0
    }

    pub const fn contains(self, o: Self) -> bool {
        self.0 & o.0 == o.0
    }

    pub const fn union(self, o: Self) -> Self {
        Self(self.0 | o.0)
    }

    pub fn insert(&mut self, o: Self) {
        *self |= o;
    }

    pub const fn shift(self) -> bool {
        self.contains(Self::SHIFT)
    }

    pub const fn control(self) -> bool {
        self.contains(Self::CTRL)
    }

    pub const fn alt(self) -> bool {
        self.contains(Self::ALT)
    }

    pub const fn logo(self) -> bool {
        self.contains(Self::LOGO)
    }

    pub const fn command(self) -> bool {
        self.contains(Self::COMMAND)
    }

    /// The modifier that moves the caret a word at a time.
    pub const fn jump(self) -> bool {
        if cfg!(target_os = "macos") {
            self.alt()
        } else {
            self.control()
        }
    }

    pub const fn macos_command(self) -> bool {
        cfg!(target_os = "macos") && self.logo()
    }
}

impl BitOr for Modifiers {
    type Output = Self;
    fn bitor(self, o: Self) -> Self {
        self.union(o)
    }
}

impl BitOrAssign for Modifiers {
    fn bitor_assign(&mut self, o: Self) {
        self.0 |= o.0;
    }
}

impl BitAnd for Modifiers {
    type Output = Self;
    fn bitand(self, o: Self) -> Self {
        Self(self.0 & o.0)
    }
}

impl Not for Modifiers {
    type Output = Self;
    fn not(self) -> Self {
        Self(!self.0 & 0b1111)
    }
}

impl std::fmt::Debug for Modifiers {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_set()
            .entries(
                [
                    (self.shift(), "SHIFT"),
                    (self.control(), "CTRL"),
                    (self.alt(), "ALT"),
                    (self.logo(), "LOGO"),
                ]
                .iter()
                .filter(|m| m.0)
                .map(|m| m.1),
            )
            .finish()
    }
}

impl From<gpui::Modifiers> for Modifiers {
    fn from(m: gpui::Modifiers) -> Self {
        [
            (m.shift, Self::SHIFT),
            (m.control, Self::CTRL),
            (m.alt, Self::ALT),
            (m.platform, Self::LOGO),
        ]
        .into_iter()
        .filter(|(held, _)| *held)
        .fold(Self::empty(), |all, (_, one)| all | one)
    }
}

/// The key pressed, without its modifiers: ⇧ with the `c` key is
/// `Character("c")`.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Key<C = String> {
    Named(key::Named),
    Character(C),
    Unidentified,
}

impl Key {
    pub fn as_ref(&self) -> Key<&str> {
        match self {
            Self::Named(n) => Key::Named(*n),
            Self::Character(c) => Key::Character(c),
            Self::Unidentified => Key::Unidentified,
        }
    }
}

pub mod key {
    macro_rules! named {
        ($($name:ident = $gpui:literal),* $(,)?) => {
            /// A key with no character of its own.
            #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
            pub enum Named { $($name),* }

            impl Named {
                /// The key GPUI calls `name`.
                pub(super) fn from_gpui(name: &str) -> Option<Self> {
                    match name {
                        $($gpui => Some(Self::$name),)*
                        _ => None,
                    }
                }
            }
        };
    }

    named! {
        Alt = "alt", AltGraph = "altgr", Control = "control", Fn = "fn",
        Hyper = "hyper", Meta = "meta", Shift = "shift", Super = "platform",
        Symbol = "symbol",
        Enter = "enter", Tab = "tab", Space = "space", Backspace = "backspace",
        Delete = "delete", Escape = "escape", Insert = "insert",
        ArrowDown = "down", ArrowLeft = "left", ArrowRight = "right", ArrowUp = "up",
        Home = "home", End = "end", PageUp = "pageup", PageDown = "pagedown",
        F1 = "f1", F2 = "f2", F3 = "f3", F4 = "f4", F5 = "f5", F6 = "f6",
        F7 = "f7", F8 = "f8", F9 = "f9", F10 = "f10", F11 = "f11", F12 = "f12",
        F13 = "f13", F14 = "f14", F15 = "f15", F16 = "f16", F17 = "f17", F18 = "f18",
        F19 = "f19", F20 = "f20", F21 = "f21", F22 = "f22", F23 = "f23", F24 = "f24",
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Event {
    KeyPressed {
        key: Key,
        modifiers: Modifiers,
        /// The text the press types, if any.
        text: Option<String>,
        /// Sent by a key held down.
        repeat: bool,
    },
    KeyReleased {
        key: Key,
        modifiers: Modifiers,
    },
    ModifiersChanged(Modifiers),
}

/// The key that types `symbol` with ⇧. GPUI reports ⇧ with a digit or
/// punctuation key as the shifted symbol with no ⇧, and says nothing
/// about the key itself. A digit stays one: French keyboards type them
/// with ⇧.
fn unshifted(symbol: char) -> Option<char> {
    if symbol.is_ascii_alphanumeric() {
        return None;
    }
    // Tests must not depend on the keyboard they are run with.
    let found = (!cfg!(test)).then(|| crate::native::unshifted(symbol));
    found.flatten().or_else(|| unshifted_us(symbol))
}

fn unshifted_us(symbol: char) -> Option<char> {
    const SHIFTED: &str = ")!@#$%^&*(_+{}|:\"<>?~";
    const PLAIN: &str = "0123456789-=[]\\;',./`";
    let i = SHIFTED.chars().position(|c| c == symbol)?;
    PLAIN.chars().nth(i)
}

/// GPUI spells out the number pad's symbols on Linux.
fn plain_name(key: &str) -> &str {
    match key {
        "add" => "+",
        "subtract" => "-",
        "multiply" => "*",
        "divide" => "/",
        "decimal" => ".",
        "equal" => "=",
        _ => key,
    }
}

/// `held` is what the keyboard says is down now, which keeps the ⇧ that
/// GPUI leaves out of a shifted symbol.
pub(crate) fn from_keystroke(k: &gpui::Keystroke, held: Modifiers) -> (Key, Modifiers) {
    let modifiers = Modifiers::from(k.modifiers) | (held & Modifiers::SHIFT);
    let name = match k.key.as_str() {
        // The number pad's, on Linux.
        "prior" => "pageup",
        "next" => "pagedown",
        name => name,
    };
    if let Some(named) = key::Named::from_gpui(name) {
        return (Key::Named(named), modifiers);
    }
    let mut chars = plain_name(&k.key).chars();
    let key = match (chars.next(), chars.next()) {
        (Some(c), None) => {
            let c = if modifiers.shift() {
                unshifted(c).unwrap_or(c)
            } else {
                c
            };
            Key::Character(c.to_lowercase().collect())
        }
        _ => Key::Unidentified,
    };
    (key, modifiers)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn stroke(source: &'static str) -> gpui::Keystroke {
        gpui::Keystroke::parse(source).expect("a valid keystroke")
    }

    #[test]
    fn letters_and_named_keys_keep_their_modifiers() {
        let (key, m) = from_keystroke(&stroke("ctrl-shift-c"), Modifiers::SHIFT);
        assert_eq!(key, Key::Character("c".into()));
        assert_eq!(m, Modifiers::CTRL | Modifiers::SHIFT);
        let (key, m) = from_keystroke(&stroke("alt-left"), Modifiers::ALT);
        assert_eq!(key, Key::Named(key::Named::ArrowLeft));
        assert_eq!(m, Modifiers::ALT);
    }

    #[test]
    fn the_number_pad_types_its_symbols() {
        for (name, key) in [("add", "+"), ("subtract", "-")] {
            let (got, _) = from_keystroke(&stroke(name), Modifiers::empty());
            assert_eq!(got, Key::Character(key.into()));
        }
    }

    /// Ctrl+Shift+0 (Fit to View) reaches GPUI as Ctrl+`)`.
    #[test]
    fn a_shifted_symbol_is_the_key_with_shift_held() {
        let (key, m) = from_keystroke(&stroke("ctrl-)"), Modifiers::CTRL | Modifiers::SHIFT);
        assert_eq!(key, Key::Character("0".into()));
        assert_eq!(m, Modifiers::CTRL | Modifiers::SHIFT);
        // Without ⇧ the symbol is its own key (a layout that has one).
        let (key, _) = from_keystroke(&stroke(")"), Modifiers::empty());
        assert_eq!(key, Key::Character(")".into()));
    }
}
