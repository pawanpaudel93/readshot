//! Settings- and CLI-tools-window message handling, extracted from
//! `runtime.rs`. `use super::*` pulls in the runtime's full scope so
//! the moved arms compile unchanged.

use super::*;
use crate::app::{SettingsFocus, SettingsMode, SettingsPane};
use crate::permissions::PermissionStatus;

/// Every [`SettingsMsg`]: `update` hands each `Message::Settings` here.
/// Settings mutations are mostly synchronous (the apply fn is pure on
/// `Preferences`) but a hotkey change has a side-effect — the OS-level
/// chord registration must be re-issued — handled inside the
/// `SettingsMsg::Edit` arm so the side-effect lives next to the state
/// update.
pub(crate) fn handle_settings_message(state: &mut App, message: SettingsMsg) -> Task<Message> {
    match message {
        SettingsMsg::Edit(submsg) => on_settings(state, submsg),

        SettingsMsg::OpenRequested => on_open_settings(state),
        SettingsMsg::ChooseSaveFolderRequested => Task::perform(pick_settings_save_folder(), |r| {
            Message::Settings(SettingsMsg::SaveFolderPicked(r.map_err(|e| e.to_string())))
        }),
        SettingsMsg::SaveFolderPicked(result) => {
            if let Ok(Some(path)) = result {
                return update(
                    state,
                    Message::Settings(SettingsMsg::Edit(SettingsMessage::SetSaveFolder(path))),
                );
            }
            Task::none()
        }
        SettingsMsg::OpenSaveFolderRequested => {
            let folder = settings_save_folder_to_open(&state.preferences);
            Task::perform(
                async move { open_folder_path(&folder).map_err(|e| e.to_string()) },
                |a| Message::Settings(SettingsMsg::OpenSaveFolderDone(a)),
            )
        }
        SettingsMsg::OpenSaveFolderDone(result) => {
            // The folder opening is the feedback; only a failure shows,
            // on the Files pane next to Open.
            state.settings_folder_status = result.err().map(|e| {
                tracing::warn!(target: readshot_core::log::cat::PREFERENCES, "open save folder failed: {e}");
                super::history_ops::friendly_string_error_with(
                    "open the save folder",
                    &e,
                    Some("Choose another folder, or Reset to use the default."),
                )
            });
            Task::none()
        }
        SettingsMsg::StartHotkeyRecording => {
            // Recording replaces any armed Reset All / Uninstall prompt.
            state.settings_mode = SettingsMode::RecordingHotkey;
            state.settings_recording_target = crate::app::HotkeyTarget::Capture;
            state.settings_hotkey_error = None;
            state.settings_hotkey_status = None;
            state.settings_status = None;
            Task::none()
        }
        SettingsMsg::StartWindowHotkeyRecording => {
            state.settings_mode = SettingsMode::RecordingHotkey;
            state.settings_recording_target = crate::app::HotkeyTarget::WindowCapture;
            state.settings_window_hotkey_error = None;
            state.settings_status = None;
            Task::none()
        }
        SettingsMsg::HotkeyRecorded(shortcut) => on_hotkey_recorded(state, shortcut),
        SettingsMsg::HotkeyRecordingInvalid => {
            state.settings_mode = SettingsMode::RecordingHotkey;
            let error = Some(
                "That key can't be used. Combine a modifier (Command, Control, Option, or Shift) \
                 with a letter, number, arrow, or function key."
                    .to_string(),
            );
            if state.settings_recording_target == crate::app::HotkeyTarget::WindowCapture {
                state.settings_window_hotkey_error = error;
            } else {
                state.settings_hotkey_status = None;
                state.settings_hotkey_error = error;
            }
            Task::none()
        }
        SettingsMsg::HotkeyRecordingCancelled => {
            state.settings_mode.stop_recording();
            if state.settings_recording_target == crate::app::HotkeyTarget::WindowCapture {
                state.settings_window_hotkey_error = None;
            } else {
                state.settings_hotkey_error = None;
                state.settings_hotkey_status = None;
            }
            Task::none()
        }
        SettingsMsg::ResetAllRequested => {
            // Replaces hotkey recording or an armed Uninstall prompt.
            state.settings_mode = SettingsMode::ConfirmResetAll;
            state.settings_hotkey_error = None;
            state.settings_hotkey_status = None;
            state.settings_status = None;
            Task::none()
        }
        SettingsMsg::ResetAllCancelled => {
            state.settings_mode.cancel_reset_all();
            Task::none()
        }
        SettingsMsg::ResetAllConfirmed => on_reset_all_confirmed(state),
        SettingsMsg::UninstallRequested
        | SettingsMsg::UninstallCancelled
        | SettingsMsg::UninstallPurgeToggled(_) => {
            // Pure arming / cancel / checkbox transitions — handled in
            // `App::apply_settings_sync` so the state machine is unit-testable.
            state.apply_settings_sync(message);
            Task::none()
        }
        SettingsMsg::UninstallConfirmed => on_uninstall_confirmed(state),
        SettingsMsg::UninstallFinished {
            program_removed: true,
            ref failed,
            ..
        } if failed.is_empty() => {
            // Use the existing quit path so the relaunch-on-system-quit
            // safety net is disarmed before the process exits.
            quit_readshot(&state.coordinator)
        }
        // A step failed (even if the bundle went to the Trash), or the
        // program stays: Readshot stays up to say what happened.
        SettingsMsg::UninstallFinished {
            program_removed,
            purge,
            failed,
        } => enter_uninstalled(state, purge, program_removed, &failed),
        // Not while the steps still run: quitting would cut them off.
        SettingsMsg::QuitAfterUninstall if uninstall_finished(state) => {
            quit_readshot(&state.coordinator)
        }
        SettingsMsg::QuitAfterUninstall => Task::none(),
        SettingsMsg::WindowReady(id) => {
            // Belt-and-braces: window-open already records the id, but
            // readshot-gpui may hand back a different one in some platforms.
            state.settings_window_id = Some(id);
            window::gain_focus(id)
        }
        SettingsMsg::PaneSelected(pane) => on_pane_selected(state, pane),
        SettingsMsg::KeyPressed {
            window,
            key,
            modifiers,
            captured,
        } => on_settings_key_pressed(state, window, key, modifiers, captured),
    }
}

// The option orders below mirror `settings_view`'s pick-list arrays so
// keyboard cycling steps through the same sequence the list shows.
const RETENTIONS: [readshot_core::HistoryRetention; 4] = [
    readshot_core::HistoryRetention::Off,
    readshot_core::HistoryRetention::Last50,
    readshot_core::HistoryRetention::Last30Days,
    readshot_core::HistoryRetention::Unlimited,
];
const FORMATS: [readshot_core::ExportFormat; 3] = [
    readshot_core::ExportFormat::Png,
    readshot_core::ExportFormat::Jpeg,
    readshot_core::ExportFormat::Webp,
];

/// Widget id of the filename template field (Tab hands it the caret).
pub(crate) const SETTINGS_FILENAME_ID: &str = "settings-filename";

/// The current pane's keyboard-focusable controls, in the order they are
/// drawn (WCAG 2.4.3).
pub(crate) fn settings_focus_items(state: &App) -> Vec<SettingsFocus> {
    use SettingsFocus as F;
    match state.settings_pane {
        SettingsPane::Permissions => match state.permission_status {
            PermissionStatus::NotApplicable => Vec::new(),
            PermissionStatus::Granted => vec![F::PermissionOpen],
            PermissionStatus::Denied => {
                vec![F::PermissionRecheck, F::PermissionReset, F::PermissionOpen]
            }
        },
        SettingsPane::Capture => {
            let mut v = vec![F::HotkeyRecord, F::HotkeyReset];
            if crate::tray::WINDOW_CAPTURE_IN_MENU {
                v.extend([F::WindowHotkeyRecord, F::WindowHotkeyClear]);
            }
            v.push(F::Retention);
            v
        }
        SettingsPane::Files => vec![
            F::FolderChoose,
            F::FolderOpen,
            F::FolderReset,
            F::FilenameField,
        ],
        SettingsPane::TextRecognition => {
            let n = state.coordinator.supported_languages().len();
            (0..n).map(F::OcrLanguage).collect()
        }
        SettingsPane::Export => vec![F::Format],
        SettingsPane::Diagnostics => vec![F::DebugLogging],
        SettingsPane::App => {
            let mut v = vec![F::LaunchAtLogin];
            if state.settings_mode.is_confirming_reset_all() {
                v.extend([F::ResetConfirm, F::ResetCancel]);
            } else {
                v.push(F::ResetAll);
            }
            if state.settings_mode.uninstall_purge().is_some() {
                v.extend([F::UninstallPurge, F::UninstallConfirm, F::UninstallCancel]);
            } else {
                v.push(F::Uninstall);
            }
            v
        }
    }
}

/// Map a Settings key to a focus-ring command (the same keys as the
/// editor's zones): Tab / ⇧Tab or ↓ / ↑ move, ← / → change, Space / ↵
/// press. `captured`: the filename field has the caret and keeps every
/// key but Tab.
pub(crate) fn settings_focus_command(
    focused: bool,
    key: &readshot_gpui::keyboard::Key,
    m: readshot_gpui::keyboard::Modifiers,
    captured: bool,
) -> Option<FocusKey> {
    use readshot_gpui::keyboard::{key::Named, Key};
    if m.command() || m.alt() || m.control() {
        return None;
    }
    if matches!(key, Key::Named(Named::Tab)) {
        return Some(if m.shift() {
            FocusKey::Prev
        } else {
            FocusKey::Next
        });
    }
    if captured || !focused {
        return None;
    }
    match key {
        Key::Named(Named::ArrowDown) => Some(FocusKey::Next),
        Key::Named(Named::ArrowUp) => Some(FocusKey::Prev),
        Key::Named(Named::ArrowRight) => Some(FocusKey::Adjust(1)),
        Key::Named(Named::ArrowLeft) => Some(FocusKey::Adjust(-1)),
        Key::Named(Named::Enter | Named::Space) => Some(FocusKey::Activate),
        _ => None,
    }
}

fn settings_caret(item: Option<SettingsFocus>) -> Task<Message> {
    if item == Some(SettingsFocus::FilenameField) {
        readshot_gpui::widget::operation::focus(readshot_gpui::widget::Id::new(
            SETTINGS_FILENAME_ID,
        ))
    } else {
        unfocus_text_fields()
    }
}

fn settings_focus_key(
    state: &mut App,
    key: &readshot_gpui::keyboard::Key,
    m: readshot_gpui::keyboard::Modifiers,
    captured: bool,
) -> Option<Task<Message>> {
    let items = settings_focus_items(state);
    if items.is_empty() {
        return None;
    }
    let current = state
        .settings_focus
        .and_then(|f| items.iter().position(|i| *i == f));
    let cmd = settings_focus_command(current.is_some(), key, m, captured)?;
    let n = items.len();
    Some(match cmd {
        FocusKey::Next | FocusKey::Prev => {
            let next = match (current, cmd == FocusKey::Next) {
                (None, true) => 0,
                (None, false) => n - 1,
                (Some(i), true) => (i + 1) % n,
                (Some(i), false) => (i + n - 1) % n,
            };
            state.settings_focus = Some(items[next]);
            settings_caret(state.settings_focus)
        }
        FocusKey::Adjust(step) => adjust_settings_item(state, items[current?], step),
        FocusKey::Activate => activate_settings_item(state, items[current?]),
        _ => return None,
    })
}

fn pick<T: Copy + PartialEq>(all: &[T], current: T, step: i32) -> T {
    super::key_focus::cycle(all, current, step)
}

/// Change a value-like control (← / →, or its ⌘ shortcut) and say what
/// it is now, so the change is never silent (WCAG 3.2.2).
fn adjust_settings_item(state: &mut App, item: SettingsFocus, step: i32) -> Task<Message> {
    use SettingsFocus as F;
    let p = &state.preferences;
    let (msg, feedback) = match item {
        F::Retention => {
            let v = pick(&RETENTIONS, p.history_retention, step);
            (
                SettingsMessage::SetHistoryRetention(v),
                retention_feedback(v),
            )
        }
        F::Format => {
            let v = pick(&FORMATS, p.default_format, step);
            (
                SettingsMessage::SetDefaultFormat(v),
                format!("Default format: {v}"),
            )
        }
        F::LaunchAtLogin => {
            let v = !p.launch_at_login;
            (
                SettingsMessage::SetLaunchAtLogin(v),
                format!("Open at login: {}", on_off(v)),
            )
        }
        F::DebugLogging => {
            let v = !p.debug_logging;
            (
                SettingsMessage::SetDebugLogging(v),
                format!("Debug logging: {}", on_off(v)),
            )
        }
        F::OcrLanguage(_) | F::UninstallPurge => return activate_settings_item(state, item),
        _ => return Task::none(),
    };
    let task = update(state, Message::Settings(SettingsMsg::Edit(msg)));
    // Open at login can fail and snap back: announce the state it is
    // really in, and why, never the one that was asked for.
    let feedback = match (item, &state.settings_launch_at_login_error) {
        (F::LaunchAtLogin, Some(why)) => format!(
            "Open at login: {}. {why}",
            on_off(state.preferences.launch_at_login)
        ),
        _ => feedback,
    };
    state.settings_key_feedback = Some(feedback);
    task
}

/// The feedback for a retention change: a choice that prunes says so,
/// since the next capture deletes older ones for good.
pub(crate) fn retention_feedback(v: readshot_core::HistoryRetention) -> String {
    use readshot_core::HistoryRetention as R;
    match v {
        R::Last50 | R::Last30Days => {
            format!("History retention: {v}. Older captures are deleted at the next capture.")
        }
        R::Off => format!("History retention: {v}. New captures aren’t saved."),
        R::Unlimited => format!("History retention: {v}. Every capture is kept."),
    }
}

fn on_off(v: bool) -> &'static str {
    if v {
        "On"
    } else {
        "Off"
    }
}

/// Press the focused control.
fn activate_settings_item(state: &mut App, item: SettingsFocus) -> Task<Message> {
    use SettingsFocus as F;
    let msg = match item {
        F::PermissionRecheck => Message::App(AppMsg::PermissionTick),
        F::PermissionReset => Message::App(AppMsg::ResetPermissionRequested),
        F::PermissionOpen => Message::App(AppMsg::OpenPermissionSettingsRequested),
        F::HotkeyRecord | F::WindowHotkeyRecord if state.settings_mode.is_recording_hotkey() => {
            Message::Settings(SettingsMsg::HotkeyRecordingCancelled)
        }
        F::HotkeyRecord => Message::Settings(SettingsMsg::StartHotkeyRecording),
        F::WindowHotkeyRecord => Message::Settings(SettingsMsg::StartWindowHotkeyRecording),
        F::WindowHotkeyClear => Message::Settings(SettingsMsg::Edit(
            SettingsMessage::SetWindowCaptureHotkey(String::new()),
        )),
        F::HotkeyReset => Message::Settings(SettingsMsg::Edit(SettingsMessage::SetCaptureHotkey(
            default_capture_hotkey().into(),
        ))),
        F::FolderChoose => Message::Settings(SettingsMsg::ChooseSaveFolderRequested),
        F::FolderOpen => Message::Settings(SettingsMsg::OpenSaveFolderRequested),
        F::FolderReset => Message::Settings(SettingsMsg::Edit(SettingsMessage::SetSaveFolder(
            PathBuf::new(),
        ))),
        F::FilenameField => return settings_caret(Some(item)),
        F::OcrLanguage(i) => {
            let supported = state.coordinator.supported_languages();
            let Some(lang) = supported.get(i) else {
                return Task::none();
            };
            let mut next = state.preferences.ocr_languages.clone();
            let on = !next.iter().any(|l| l == lang);
            if on {
                next.push(lang.clone());
            } else {
                next.retain(|l| l != lang);
            }
            let name = ocr_language_display_name(lang);
            let task = update(
                state,
                Message::Settings(SettingsMsg::Edit(SettingsMessage::SetOcrLanguages(next))),
            );
            state.settings_key_feedback = Some(format!("{name}: {}", on_off(on)));
            return task;
        }
        F::ResetAll => Message::Settings(SettingsMsg::ResetAllRequested),
        F::ResetConfirm => Message::Settings(SettingsMsg::ResetAllConfirmed),
        F::ResetCancel => Message::Settings(SettingsMsg::ResetAllCancelled),
        F::Uninstall => Message::Settings(SettingsMsg::UninstallRequested),
        F::UninstallPurge => Message::Settings(SettingsMsg::UninstallPurgeToggled(
            !state.settings_mode.uninstall_purge().unwrap_or(false),
        )),
        F::UninstallConfirm => Message::Settings(SettingsMsg::UninstallConfirmed),
        F::UninstallCancel => Message::Settings(SettingsMsg::UninstallCancelled),
        F::Retention | F::Format | F::LaunchAtLogin | F::DebugLogging => {
            return adjust_settings_item(state, item, 1)
        }
    };
    let task = update(state, msg);
    // An armed prompt swaps its buttons: keep the focus on the step
    // that replaced the one pressed.
    let items = settings_focus_items(state);
    if !items.contains(&item) {
        state.settings_focus = match item {
            F::ResetAll => Some(F::ResetConfirm),
            F::ResetConfirm | F::ResetCancel => Some(F::ResetAll),
            F::Uninstall => Some(F::UninstallConfirm),
            F::UninstallConfirm | F::UninstallCancel => Some(F::Uninstall),
            _ => items.first().copied(),
        }
        .filter(|f| items.contains(f));
    }
    task
}

/// `SettingsMsg::Edit`: a Settings control changed.
fn on_settings(state: &mut App, submsg: SettingsMessage) -> Task<Message> {
    let needs_rehotkey = matches!(
        submsg,
        SettingsMessage::SetCaptureHotkey(_) | SettingsMessage::SetWindowCaptureHotkey(_)
    );
    if matches!(submsg, SettingsMessage::SetWindowCaptureHotkey(_)) {
        state.settings_window_hotkey_error = None;
    }
    let launch_at_login = match &submsg {
        SettingsMessage::SetLaunchAtLogin(v) => Some(*v),
        _ => None,
    };
    if !matches!(submsg, SettingsMessage::SetCaptureHotkey(_)) {
        state.settings_hotkey_status = None;
    }
    state.settings_mode.cancel_confirmations();
    state.update_sync(Message::Settings(SettingsMsg::Edit(submsg)));
    if needs_rehotkey {
        refresh_hotkey_registration(state);
        set_hotkey_registration_notice(state);
        sync_tray_capture_hotkey_label(state);
    }
    if let Some(enabled) = launch_at_login {
        match crate::startup::set_launch_at_login(enabled) {
            Ok(()) => state.settings_launch_at_login_error = None,
            Err(e) => {
                tracing::warn!(
                    target: readshot_core::log::cat::APP,
                    "launch-at-login update failed: {e}",
                );
                state.update_sync(Message::Settings(SettingsMsg::Edit(
                    SettingsMessage::SetLaunchAtLogin(!enabled),
                )));
                state.settings_launch_at_login_error = Some(launch_at_login_failure(enabled, &e));
            }
        }
    }
    Task::none()
}

/// What the user sees when Open at login couldn't be changed: the
/// change, the reason when it is one they can act on, and what to do.
pub(crate) fn launch_at_login_failure(enabled: bool, e: &crate::startup::StartupError) -> String {
    let action = if enabled {
        "turn on Open at login"
    } else {
        "turn off Open at login"
    };
    if matches!(e, crate::startup::StartupError::UnsupportedBundleLayout(_)) {
        return format!(
            "Couldn’t {action} — Readshot isn’t running from Readshot.app. \
             Open the installed app and try again."
        );
    }
    super::history_ops::friendly_string_error_with(
        action,
        &e.to_string(),
        Some(super::history_ops::RETRY_HINT),
    )
}

/// `SettingsMsg::OpenRequested`.
/// The uninstall's steps are done (its result is no longer Progress).
pub(crate) fn uninstall_finished(state: &App) -> bool {
    state
        .settings_uninstall_result
        .as_ref()
        .is_some_and(|r| r.tone != StatusTone::Progress)
}

fn on_open_settings(state: &mut App) -> Task<Message> {
    if state.uninstalled {
        // Only the uninstall's outcome is left to show.
        state.settings_pane = SettingsPane::App;
    }
    // The user is back in the app: notifications they turned on again
    // meanwhile end the off state, with or without a tray.
    recheck_notifications_quietly();
    // Single-instance — focus the existing window if one is
    // already up.
    if let Some(id) = state.settings_window_id {
        return window::gain_focus(id);
    }
    let (id, open_task) = window::open(settings_window_settings());
    register_window(state, id, WindowKind::Settings);
    state.settings_window_id = Some(id);
    open_task.map(|a| Message::Settings(SettingsMsg::WindowReady(a)))
}

/// `SettingsMsg::HotkeyRecorded`.
fn on_hotkey_recorded(state: &mut App, shortcut: String) -> Task<Message> {
    state.settings_mode.stop_recording();
    if state.settings_recording_target == crate::app::HotkeyTarget::WindowCapture {
        return on_window_hotkey_recorded(state, shortcut);
    }
    // Reject a chord that collides with a reserved fixed hotkey
    // (History / Settings) instead of silently disabling one of
    // them. Keep the previous capture hotkey and tell the user.
    if let Some(reserved) = capture_hotkey_conflict(&shortcut) {
        let pretty = pretty_hotkey(&shortcut);
        state.settings_hotkey_status = None;
        state.settings_hotkey_error = Some(format!(
            "{pretty} is reserved for the {reserved} shortcut. Choose a different shortcut."
        ));
        return Task::none();
    }
    // The window chord is checked both ways: taking it as the capture
    // chord would silently switch the window shortcut off.
    let window = state.preferences.window_capture_hotkey.trim();
    if !window.is_empty()
        && readshot_ui::hotkey::parse(window).ok() == readshot_ui::hotkey::parse(&shortcut).ok()
    {
        state.settings_hotkey_status = None;
        state.settings_hotkey_error = Some(format!(
            "{} is already the window capture shortcut. Choose a different shortcut.",
            pretty_hotkey(&shortcut)
        ));
        return Task::none();
    }
    state.settings_hotkey_error = None;
    update(
        state,
        Message::Settings(SettingsMsg::Edit(SettingsMessage::SetCaptureHotkey(
            shortcut,
        ))),
    )
}

/// The window-capture recorder caught `shortcut`: refuse a chord that
/// another shortcut owns (keeping the previous one), else set it.
fn on_window_hotkey_recorded(state: &mut App, shortcut: String) -> Task<Message> {
    let candidate = Preferences {
        window_capture_hotkey: shortcut.clone(),
        ..state.preferences.clone()
    };
    if let Some(clash) = window_hotkey_conflict(&candidate) {
        state.settings_window_hotkey_error = Some(format!(
            "{} is already {clash}. Choose a different shortcut.",
            pretty_hotkey(&shortcut)
        ));
        return Task::none();
    }
    state.settings_window_hotkey_error = None;
    update(
        state,
        Message::Settings(SettingsMsg::Edit(SettingsMessage::SetWindowCaptureHotkey(
            shortcut,
        ))),
    )
}

/// `SettingsMsg::ResetAllConfirmed`.
fn on_reset_all_confirmed(state: &mut App) -> Task<Message> {
    state.settings_mode.cancel_reset_all();
    state.settings_mode.stop_recording();
    state.settings_hotkey_error = None;
    state.settings_window_hotkey_error = None;
    state.settings_hotkey_status = None;
    state.settings_status = Some("Settings reset to defaults.".to_string());
    let old_launch_at_login = state.preferences.launch_at_login;
    // Reset puts Open at login back to Off: an earlier failure no longer
    // describes it (a failing turn-off below sets it again).
    state.settings_launch_at_login_error = None;
    reset_settings_to_defaults(state);
    refresh_hotkey_registration(state);
    set_hotkey_registration_notice(state);
    sync_tray_capture_hotkey_label(state);
    if old_launch_at_login {
        if let Err(e) = crate::startup::set_launch_at_login(false) {
            tracing::warn!(
                target: readshot_core::log::cat::APP,
                "launch-at-login reset failed: {e}",
            );
            state.update_sync(Message::Settings(SettingsMsg::Edit(
                SettingsMessage::SetLaunchAtLogin(true),
            )));
            state.settings_launch_at_login_error = Some(launch_at_login_failure(false, &e));
        }
    }
    Task::none()
}

/// `SettingsMsg::UninstallConfirmed`.
fn on_uninstall_confirmed(state: &mut App) -> Task<Message> {
    // Only the armed prompt's Confirm can get here; a stray confirm
    // with nothing armed must not uninstall.
    let Some(purge) = state.settings_mode.uninstall_purge() else {
        return Task::none();
    };
    state.settings_mode = SettingsMode::Idle;
    // Build the plan on the UI thread (read-only, fast), then run
    // the I/O-heavy executor on a blocking worker so moving the
    // bundle to Trash and deleting data dirs can't stall the UI.
    let paths = crate::uninstall::default_uninstall_paths();
    let plan = crate::uninstall::plan_uninstall(&paths, purge);
    // Off in memory now; in the kept preferences file only once the
    // steps removed the entry (`record_open_at_login_off_after`, below).
    state.preferences.launch_at_login = false;
    let prefs_path = state.preferences_path.clone();
    // Inert from now, before any step runs: nothing done meanwhile can
    // write what the steps remove. Kept History first gets every
    // editor's owed writes (the flush below waits for them).
    let close_others = go_inert(state, !purge);
    if purge {
        // A History write stuck past the flush below (bounded at 5 s)
        // can still finish after the purge; it must fail, not make the
        // purged folder again.
        state.coordinator.stop_creating_history_root();
    }
    state.settings_uninstall_result =
        Some(Status::new(StatusTone::Progress, "Uninstalling Readshot…"));
    let coord = state.coordinator.clone();
    let run = Task::perform(
        async move {
            tokio::task::spawn_blocking(move || {
                // Writes queued before the confirm land now, before a
                // purge deletes their folder. The flush waits at most
                // 5 s; a write stuck longer that lands after the purge
                // can't make the folder again (`stop_creating_history_root`
                // above), so it fails instead.
                let reports = crate::uninstall::execute_after_flush(
                    || coord.flush_history_updates(),
                    &plan,
                    &crate::uninstall::RealSystem,
                );
                for report in &reports {
                    match &report.outcome {
                        Ok(status) => tracing::info!(
                            target: readshot_core::log::cat::APP,
                            "{}: {status:?}",
                            report.action.describe(),
                        ),
                        Err(e) => tracing::warn!(
                            target: readshot_core::log::cat::APP,
                            "{} failed: {e}",
                            report.action.describe(),
                        ),
                    }
                }
                if let Err(e) = crate::uninstall::record_open_at_login_off_after(
                    &reports,
                    prefs_path.as_deref(),
                    purge,
                ) {
                    tracing::warn!(target: readshot_core::log::cat::APP, "could not record Open at Login off: {e}");
                }
                (
                    crate::uninstall::failed_steps(&reports),
                    // What happened, not what was planned: a Trash step
                    // that failed leaves the program installed.
                    crate::uninstall::program_trashed(&reports),
                )
            })
            .await
            // The worker itself died: nothing says which steps ran, so
            // nothing counts as removed.
            .unwrap_or_else(|e| {
                (
                    vec![format!("The uninstall stopped unexpectedly ({e})")],
                    false,
                )
            })
        },
        move |(failed, program_removed)| {
            Message::Settings(SettingsMsg::UninstallFinished {
                program_removed,
                purge,
                failed,
            })
        },
    );
    Task::batch([close_others, run])
}

/// A Settings uninstall left the program installed (Windows, Linux, a
/// plain binary). Readshot stays up only to say so: it goes inert for
/// the rest of the process, so nothing the uninstall removed (data,
/// preferences, the Open at Login entry) is recreated before the user
/// quits. Every other window closes without syncing to History.
///
/// With failed steps it says which, in the error tone, the way the CLI
/// counts them, and never that everything was removed.
fn enter_uninstalled(
    state: &mut App,
    purge: bool,
    program_removed: bool,
    failed: &[String],
) -> Task<Message> {
    let close_others = go_inert(state, !purge);
    state.settings_uninstall_result = Some(if failed.is_empty() {
        Status::new(
            StatusTone::Warning,
            crate::uninstall::completion_message(&[], purge),
        )
    } else {
        Status::new(
            StatusTone::Error,
            crate::uninstall::failure_message(failed, program_removed),
        )
    });
    close_others
}

/// Make Readshot inert for the rest of the process (`App::uninstalled`):
/// shortcuts released, other windows closed, Open at Login off in
/// memory. Idempotent. With `keep_history` (no purge) every open or
/// retiring editor is finished first, so what it owes History, a
/// redaction above all, is queued (and flushed before the steps run)
/// rather than dropped: a kept record never stays unredacted. Under a
/// purge they are dropped: History is about to be deleted.
fn go_inert(state: &mut App, keep_history: bool) -> Task<Message> {
    if keep_history {
        let coord = state.coordinator.clone();
        let editors: Vec<_> = state
            .editor
            .take()
            .into_iter()
            .chain(std::mem::take(&mut state.retiring_editors))
            .collect();
        for ed in editors {
            super::compose_jobs::finish_editor_now(ed, &coord);
        }
    }
    state.uninstalled = true;
    // Ends recording and disarms the Uninstall prompt.
    state.settings_mode = SettingsMode::Idle;
    state.settings_status = None;
    // System-wide shortcuts released (dropping the manager unregisters).
    state.hotkey_manager = None;
    state.hotkey_actions.clear();
    state.scroll_escape_hotkeys.clear();
    state.capture_hotkey_registered = false;
    state.window_hotkey_registered = false;
    // The entry is gone; never written back while this process lives
    // (in memory only: the preferences file may have been purged).
    state.preferences.launch_at_login = false;
    state.scroll_session = None;
    state.window_pick = None;
    state.editor = None;
    state.retiring_editors.clear();
    state.combine_capture = None;
    clear_pending_capture_state(state);
    let others: Vec<window::Id> = state
        .windows
        .iter()
        .filter_map(|(id, k)| (*k != WindowKind::Settings).then_some(*id))
        .collect();
    let mut tasks = Vec::with_capacity(others.len());
    for id in others {
        state.windows.forget(id);
        state.overlay_displays.remove(&id);
        state.pins.remove(&id);
        tasks.push(window::close(id));
    }
    state.history_window_id = None;
    state.settings_pane = SettingsPane::App;
    state.settings_focus = None;
    Task::batch(tasks)
}

/// What a key does in Settings once Readshot is uninstalled.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum InertSettingsKey {
    /// Esc / ⌘W: close Settings.
    Close,
    /// ↵: Quit Readshot (the only button left).
    Quit,
}

/// The only keys Settings answers when uninstalled; every other key
/// (⌘L would turn Open at Login back on) is ignored.
pub(crate) fn uninstalled_settings_key(
    key: &readshot_gpui::keyboard::Key,
    modifiers: readshot_gpui::keyboard::Modifiers,
) -> Option<InertSettingsKey> {
    use readshot_gpui::keyboard::{key::Named, Key};
    let bare = !modifiers.command() && !modifiers.alt() && !modifiers.control();
    match key {
        Key::Named(Named::Escape) if bare => Some(InertSettingsKey::Close),
        Key::Named(Named::Enter) if bare => Some(InertSettingsKey::Quit),
        Key::Character(c)
            if c.eq_ignore_ascii_case("w")
                && modifiers.command()
                && !modifiers.shift()
                && !modifiers.alt() =>
        {
            Some(InertSettingsKey::Close)
        }
        _ => None,
    }
}

/// `SettingsMsg::PaneSelected`.
fn on_pane_selected(state: &mut App, pane: SettingsPane) -> Task<Message> {
    // A recording armed on Capture must not keep listening once
    // its prompt is off-screen, or the next chord would silently
    // become the capture hotkey.
    if pane != SettingsPane::Capture && state.settings_mode.is_recording_hotkey() {
        let _ = update(
            state,
            Message::Settings(SettingsMsg::HotkeyRecordingCancelled),
        );
    }
    if state.settings_pane != pane {
        state.settings_focus = None;
        state.settings_key_feedback = None;
    }
    state.settings_pane = pane;
    Task::none()
}

/// `SettingsMsg::KeyPressed`: the Settings window's keys.
fn on_settings_key_pressed(
    state: &mut App,
    window: readshot_gpui::window::Id,
    key: readshot_gpui::keyboard::Key,
    modifiers: readshot_gpui::keyboard::Modifiers,
    captured: bool,
) -> Task<Message> {
    // The keyboard subscription is global to the daemon; only
    // act when the focused window is the settings window.
    if state.settings_window_id != Some(window) {
        return Task::none();
    }
    if state.uninstalled {
        return match uninstalled_settings_key(&key, modifiers) {
            Some(InertSettingsKey::Close) => {
                state.windows.forget(window);
                window::close(window)
            }
            // Not while the steps still run: quitting would cut them off.
            Some(InertSettingsKey::Quit) if uninstall_finished(state) => {
                quit_readshot(&state.coordinator)
            }
            Some(InertSettingsKey::Quit) | None => Task::none(),
        };
    }
    // Esc steps back one level: out of the filename field (which
    // has already let go of the caret), then off the focus ring,
    // and only then closes the window.
    let bare = !modifiers.command() && !modifiers.alt() && !modifiers.control();
    if bare
        && matches!(
            key,
            readshot_gpui::keyboard::Key::Named(readshot_gpui::keyboard::key::Named::Escape)
        )
    {
        if captured {
            state.settings_focus = None;
            return Task::none();
        }
        if state.settings_focus.take().is_some() {
            return Task::none();
        }
    }
    if let Some(task) = settings_focus_key(state, &key, modifiers, captured) {
        return task;
    }
    let Some(action) = settings_key_action(&key, modifiers) else {
        return Task::none();
    };
    // Show the pane that owns the setting before changing it.
    // Remember whether the App pane (with any armed destructive
    // prompt) was already on screen.
    let prompt_visible = state.settings_pane == SettingsPane::App;
    if let Some(pane) = action.owning_pane() {
        if state.settings_pane != pane {
            let _ = update(state, Message::Settings(SettingsMsg::PaneSelected(pane)));
        }
    }
    match action {
        SettingsKeyAction::Close => {
            state.windows.forget(window);
            window::close(window)
        }
        SettingsKeyAction::ToggleLaunchAtLogin
        | SettingsKeyAction::ToggleDebugLogging
        | SettingsKeyAction::CycleRetention
        | SettingsKeyAction::CycleFormat => {
            let item = match action {
                SettingsKeyAction::ToggleLaunchAtLogin => SettingsFocus::LaunchAtLogin,
                SettingsKeyAction::ToggleDebugLogging => SettingsFocus::DebugLogging,
                SettingsKeyAction::CycleRetention => SettingsFocus::Retention,
                _ => SettingsFocus::Format,
            };
            adjust_settings_item(state, item, 1)
        }
        SettingsKeyAction::RecordShortcut => {
            if state.settings_mode.is_recording_hotkey() {
                Task::none()
            } else {
                update(state, Message::Settings(SettingsMsg::StartHotkeyRecording))
            }
        }
        // Destructive: the key arms the two-stage prompt, and a
        // second press confirms. A single keypress can never wipe.
        // A confirm only proceeds when its prompt was already
        // visible; from another pane the press just shows it.
        SettingsKeyAction::ResetAll => {
            if state.settings_mode.is_confirming_reset_all() {
                if !prompt_visible {
                    return Task::none();
                }
                update(state, Message::Settings(SettingsMsg::ResetAllConfirmed))
            } else {
                update(state, Message::Settings(SettingsMsg::ResetAllRequested))
            }
        }
        SettingsKeyAction::SelectPane(pane) => {
            update(state, Message::Settings(SettingsMsg::PaneSelected(pane)))
        }
        SettingsKeyAction::Uninstall => {
            if state.settings_mode.uninstall_purge().is_some() {
                if !prompt_visible {
                    return Task::none();
                }
                update(state, Message::Settings(SettingsMsg::UninstallConfirmed))
            } else {
                update(state, Message::Settings(SettingsMsg::UninstallRequested))
            }
        }
    }
}
