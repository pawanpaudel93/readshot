//! Requests to a widget by its [`Id`], sent as tasks.

use super::Id;
use crate::host::HostRequest;
use crate::task::{ask, request, Task};

/// Where a scrollable goes, in px or as a share of its range.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum ScrollTo {
    Absolute { x: Option<f32>, y: Option<f32> },
    Relative { x: Option<f32>, y: Option<f32> },
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct AbsoluteOffset<T = f32> {
    pub x: T,
    pub y: T,
}

/// 0 is the start, 1 the end.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct RelativeOffset<T = f32> {
    pub x: T,
    pub y: T,
}

impl From<AbsoluteOffset> for ScrollTo {
    fn from(o: AbsoluteOffset) -> Self {
        Self::Absolute {
            x: Some(o.x),
            y: Some(o.y),
        }
    }
}

impl From<AbsoluteOffset<Option<f32>>> for ScrollTo {
    fn from(o: AbsoluteOffset<Option<f32>>) -> Self {
        Self::Absolute { x: o.x, y: o.y }
    }
}

impl From<RelativeOffset> for ScrollTo {
    fn from(o: RelativeOffset) -> Self {
        Self::Relative {
            x: Some(o.x),
            y: Some(o.y),
        }
    }
}

impl From<RelativeOffset<Option<f32>>> for ScrollTo {
    fn from(o: RelativeOffset<Option<f32>>) -> Self {
        Self::Relative { x: o.x, y: o.y }
    }
}

/// Puts the caret in the text field `id`. A name no field has takes the
/// focus from every field.
pub fn focus<T: Send + 'static>(id: impl Into<Id>) -> Task<T> {
    request(HostRequest::FocusField(id.into()))
}

pub fn is_focused(id: impl Into<Id>) -> Task<bool> {
    let id = id.into();
    ask(|tx| HostRequest::IsFieldFocused(id, tx))
}

pub fn scroll_to<T: Send + 'static>(id: impl Into<Id>, to: impl Into<ScrollTo>) -> Task<T> {
    request(HostRequest::Scroll(id.into(), to.into()))
}

pub fn snap_to<T: Send + 'static>(id: impl Into<Id>, to: impl Into<ScrollTo>) -> Task<T> {
    scroll_to(id, to)
}
