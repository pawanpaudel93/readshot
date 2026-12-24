//! Pin window messages.
//! Moved out of `handle_editor_message`; `use super::*` keeps the
//! arms' names resolving as they did there.

use super::*;

/// Every [`PinMsg`].
pub(super) fn handle_pin_message(state: &mut App, message: PinMsg) -> Task<Message> {
    match message {
        PinMsg::Rendered {
            result,
            display_bounds,
        } => on_pin_rendered(state, result, display_bounds),
        PinMsg::WindowReady(id, handle) => on_pin_window_ready(state, id, handle),
        PinMsg::ClosePressed(id) => on_pin_close_pressed(state, id),
        PinMsg::Hovered(id, true) => on_pin_hovered(state, id),
        PinMsg::Hovered(id, false) => on_pin_unhovered(state, id),
        PinMsg::DragRequested(id) => window::drag(id),
        PinMsg::OpacityChanged(id, opacity) => on_pin_opacity_changed(state, id, opacity),
        PinMsg::LockToggled(id) => on_pin_lock_toggled(state, id),
        PinMsg::KeyPressed {
            window,
            key,
            modifiers,
        } => on_pin_key_pressed(state, window, key, modifiers),
    }
}

/// `PinMsg::WindowReady`.
pub(super) fn on_pin_window_ready(
    state: &mut App,
    id: readshot_gpui::window::Id,
    handle: readshot_gpui::widget::image::Handle,
) -> Task<Message> {
    // The eager insert above already covers most cases; this
    // re-key handles the (rare) scenario where the GUI
    // runtime hands us a different id than the one returned
    // by `window::open` synchronously. Idempotent insert.
    state
        .pins
        .entry(id)
        .or_insert_with(|| crate::app::PinState::new(handle));
    Task::none()
}

/// `PinMsg::ClosePressed`.
pub(super) fn on_pin_close_pressed(
    state: &mut App,
    id: readshot_gpui::window::Id,
) -> Task<Message> {
    state.windows.forget(id);
    state.pins.remove(&id);
    if state.hovered_pin == Some(id) {
        state.hovered_pin = None;
    }
    window::close(id)
}

/// `PinMsg::KeyPressed`.
pub(super) fn on_pin_key_pressed(
    state: &mut App,
    window: readshot_gpui::window::Id,
    key: readshot_gpui::keyboard::Key,
    modifiers: readshot_gpui::keyboard::Modifiers,
) -> Task<Message> {
    // The keyboard subscription is global; only act when the
    // focused window is actually a live pin. Copy the opacity out
    // so the immutable pin borrow is dropped before `update`
    // needs `&mut state`.
    let Some((opacity, locked)) = state.pins.get(&window).map(|pin| (pin.opacity, pin.locked))
    else {
        return Task::none();
    };
    let action = pin_key_action(&key, modifiers);
    // Locked means fixed in place and look: no nudge, no opacity, the
    // same as with the mouse. Close and unlock still work.
    if locked
        && matches!(
            action,
            Some(PinKeyAction::OpacityUp | PinKeyAction::OpacityDown | PinKeyAction::Nudge(..))
        )
    {
        return Task::none();
    }
    match action {
        Some(PinKeyAction::Close) => update(
            state,
            Message::Editor(EditorMsg::Pin(PinMsg::ClosePressed(window))),
        ),
        Some(PinKeyAction::ToggleLock) => update(
            state,
            Message::Editor(EditorMsg::Pin(PinMsg::LockToggled(window))),
        ),
        Some(PinKeyAction::OpacityUp) => {
            let next = (opacity + PIN_OPACITY_STEP).clamp(PIN_OPACITY_MIN, PIN_OPACITY_MAX);
            update(
                state,
                Message::Editor(EditorMsg::Pin(PinMsg::OpacityChanged(window, next))),
            )
        }
        Some(PinKeyAction::OpacityDown) => {
            let next = (opacity - PIN_OPACITY_STEP).clamp(PIN_OPACITY_MIN, PIN_OPACITY_MAX);
            update(
                state,
                Message::Editor(EditorMsg::Pin(PinMsg::OpacityChanged(window, next))),
            )
        }
        Some(PinKeyAction::Nudge(dx, dy)) => {
            // readshot-gpui exposes no relative move; read the current
            // logical position, then move_to the offset point.
            window::position(window).and_then(move |p| {
                window::move_to(window, readshot_gpui::Point::new(p.x + dx, p.y + dy))
            })
        }
        None => Task::none(),
    }
}

/// `PinMsg::Hovered(id, true)`.
pub(super) fn on_pin_hovered(state: &mut App, id: readshot_gpui::window::Id) -> Task<Message> {
    state.hovered_pin = Some(id);
    Task::none()
}

/// `PinMsg::Hovered(id, false)`.
pub(super) fn on_pin_unhovered(state: &mut App, id: readshot_gpui::window::Id) -> Task<Message> {
    if state.hovered_pin == Some(id) {
        state.hovered_pin = None;
    }
    Task::none()
}

/// `PinMsg::OpacityChanged`.
pub(super) fn on_pin_opacity_changed(
    state: &mut App,
    id: readshot_gpui::window::Id,
    opacity: f32,
) -> Task<Message> {
    if let Some(pin) = state.pins.get_mut(&id).filter(|pin| !pin.locked) {
        pin.opacity = opacity.clamp(0.2, 1.0);
    }
    Task::none()
}

/// `PinMsg::LockToggled`.
pub(super) fn on_pin_lock_toggled(state: &mut App, id: readshot_gpui::window::Id) -> Task<Message> {
    if let Some(pin) = state.pins.get_mut(&id) {
        pin.locked = !pin.locked;
    }
    Task::none()
}

/// `PinMsg::Rendered`: a beautified pin's image is ready.
pub(super) fn on_pin_rendered(
    state: &mut App,
    result: Result<image::RgbaImage, String>,
    display_bounds: Option<(f32, f32, f32, f32)>,
) -> Task<Message> {
    match result {
        Ok(img) => open_pin_window(state, img, display_bounds),
        Err(e) => {
            tracing::warn!(target: readshot_core::log::cat::EDITOR, "pin render failed: {e}");
            state.last_capture_status = Some(Status::new(StatusTone::Error, e));
            Task::none()
        }
    }
}
