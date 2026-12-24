//! Theme, popovers, Beautify sliders, Esc, zoom and status toasts.

use super::*;
use crate::editor::StatusTone as Tone;

#[test]
fn overlay_like_windows_are_always_dark() {
    for kind in [
        WindowKind::Overlay,
        WindowKind::ScrollRegion,
        WindowKind::ScrollHud,
        WindowKind::Pin,
    ] {
        assert_eq!(
            theme_mode_for(Some(kind), ThemeMode::Light),
            ThemeMode::Dark
        );
    }
    assert_eq!(
        theme_mode_for(Some(WindowKind::Editor), ThemeMode::Light),
        ThemeMode::Light
    );
    assert_eq!(theme_mode_for(None, ThemeMode::Dark), ThemeMode::Dark);
}

#[test]
fn inline_text_editor_styles_follow_the_palette() {
    for (mode, p) in [(ThemeMode::Light, &LIGHT), (ThemeMode::Dark, &DARK)] {
        let theme = readshot_theme_for(mode);
        let chrome = editor_chrome_style(&theme);
        assert_eq!(chrome.background, Some(p.float.into()), "{mode:?}");
        assert_eq!(chrome.border.color, p.border, "{mode:?}");
        let boxed = inline_text_box_style(&theme);
        assert_eq!(boxed.background, Some(p.float.into()), "{mode:?}");
        assert_eq!(boxed.border.color, p.acc, "{mode:?}");
        let ed =
            inline_text_editor_style(&theme, readshot_gpui::widget::text_editor::Status::Active);
        assert_eq!(ed.value, p.t1, "{mode:?}");
        assert_eq!(ed.placeholder, p.t3, "{mode:?}");
        assert_eq!(ed.selection, p.acc_tint, "{mode:?}");
        let disabled = disabled_text_input_style(&theme);
        assert_eq!(disabled.background, Some(p.hover.into()), "{mode:?}");
        assert_eq!(disabled.border.color, p.border, "{mode:?}");
        let track = line_width_track_style(&theme);
        assert_eq!(track.background, Some(p.hover.into()), "{mode:?}");
    }
}

#[test]
fn palette_for_reads_the_theme_name() {
    assert_eq!(
        palette_for(&readshot_theme_for(ThemeMode::Light)).bg,
        LIGHT.bg
    );
    assert_eq!(
        palette_for(&readshot_theme_for(ThemeMode::Dark)).bg,
        DARK.bg
    );
    assert_eq!(palette_for(&Theme::Dark).bg, DARK.bg);
}

#[test]
fn system_theme_message_switches_mode() {
    let mut app = build_app(Arc::new(FakePermissions::granted()));
    let _ = update(
        &mut app,
        Message::Tick(TickMsg::SystemThemeChanged(
            readshot_gpui::theme::Mode::Light,
        )),
    );
    assert_eq!(app.theme_mode, ThemeMode::Light);
    let _ = update(
        &mut app,
        Message::Tick(TickMsg::SystemThemeChanged(
            readshot_gpui::theme::Mode::Dark,
        )),
    );
    assert_eq!(app.theme_mode, ThemeMode::Dark);
    let _ = update(
        &mut app,
        Message::Tick(TickMsg::SystemThemeChanged(
            readshot_gpui::theme::Mode::Light,
        )),
    );
    let _ = update(
        &mut app,
        Message::Tick(TickMsg::SystemThemeChanged(
            readshot_gpui::theme::Mode::None,
        )),
    );
    // macOS: no tone means dark. Elsewhere `None` is "no news" (an X11
    // window opening), so the OS's last answer stands.
    let after_none = if READS_OS_THEME {
        ThemeMode::Dark
    } else {
        ThemeMode::Light
    };
    assert_eq!(app.theme_mode, after_none);
}

#[test]
fn theme_poll_tick_reads_os_mode_on_update_thread() {
    let mut app = build_app(Arc::new(FakePermissions::granted()));
    app.theme_mode = ThemeMode::Light;
    let _ = update(&mut app, Message::Tick(TickMsg::ThemePoll));
    // Off the main thread (tests) `os_theme_mode` reports Dark.
    assert_eq!(app.theme_mode, os_theme_mode());
}

#[test]
fn theme_poll_runs_only_while_a_system_themed_window_is_open() {
    let mut app = build_app(Arc::new(FakePermissions::granted()));
    assert!(!theme_poll_needed(&app));
    app.windows.register(window::Id::unique(), WindowKind::Pin);
    app.windows
        .register(window::Id::unique(), WindowKind::ScrollHud);
    assert!(!theme_poll_needed(&app));
    for kind in [
        WindowKind::Welcome,
        WindowKind::Editor,
        WindowKind::History,
        WindowKind::Settings,
    ] {
        let mut app = build_app(Arc::new(FakePermissions::granted()));
        app.windows.register(window::Id::unique(), kind);
        assert!(theme_poll_needed(&app), "{kind:?}");
    }
}

/// The poll `subscription` runs: on macOS while a system-themed window
/// is open; never off macOS, where readshot-gpui reports the OS theme itself and
/// the poll's fixed Dark would overwrite it.
#[test]
fn the_theme_poll_runs_only_on_macos() {
    let mut app = build_app(Arc::new(FakePermissions::granted()));
    assert!(!theme_poll_active(&app));
    app.windows
        .register(window::Id::unique(), WindowKind::Settings);
    assert!(theme_poll_needed(&app));
    assert_eq!(theme_poll_active(&app), cfg!(target_os = "macos"));
}

#[cfg(target_os = "macos")]
#[test]
fn opening_a_system_themed_window_reads_the_os_mode() {
    let mut app = build_app(Arc::new(FakePermissions::granted()));
    app.theme_mode = ThemeMode::Light;
    let _ = update(&mut app, Message::Settings(SettingsMsg::OpenRequested));
    // Off the main thread (tests) `os_theme_mode` reports Dark.
    assert_eq!(app.theme_mode, os_theme_mode());
    assert_eq!(app.theme_mode, ThemeMode::Dark);
}

/// Off macOS the app can't read the OS appearance, so opening a window
/// keeps the mode readshot-gpui last reported instead of forcing Dark.
#[cfg(not(target_os = "macos"))]
#[test]
fn opening_a_window_keeps_the_reported_system_mode_off_macos() {
    let mut app = build_app(Arc::new(FakePermissions::granted()));
    let _ = update(
        &mut app,
        Message::Tick(TickMsg::SystemThemeChanged(
            readshot_gpui::theme::Mode::Light,
        )),
    );
    let _ = update(&mut app, Message::Settings(SettingsMsg::OpenRequested));
    assert_eq!(app.theme_mode, ThemeMode::Light);
}

#[cfg(debug_assertions)]
#[test]
fn debug_editor_qa_session_is_clean_and_pin_ready() {
    let ed = debug_editor_qa_session();

    assert_eq!(ed.image_size(), (1040, 680));
    assert_eq!(ed.next_pin_number, 2);
    assert!(ed.model.undo_depth() > 0);
    assert!(!editor_has_unsaved_work(&ed));
    assert_eq!(ed.status_text(), Some("Editor QA fixture loaded."));
}

#[test]
fn popover_toggles_and_esc_closes_it_before_cancelling_text() {
    let mut app = build_app(Arc::new(FakePermissions::granted()));
    app.editor = Some(debug_editor_qa_session());
    let _ = update(
        &mut app,
        Message::Editor(EditorMsg::PopoverToggled(
            crate::editor::EditorPopover::Color,
        )),
    );
    assert_eq!(
        app.editor.as_ref().unwrap().popover,
        Some(crate::editor::EditorPopover::Color)
    );
    let _ = update(
        &mut app,
        Message::Editor(EditorMsg::PopoverToggled(
            crate::editor::EditorPopover::Color,
        )),
    );
    assert_eq!(app.editor.as_ref().unwrap().popover, None);
    let _ = update(
        &mut app,
        Message::Editor(EditorMsg::PopoverToggled(
            crate::editor::EditorPopover::Width,
        )),
    );
    let _ = update(&mut app, Message::Editor(EditorMsg::TextCancel));
    assert_eq!(app.editor.as_ref().unwrap().popover, None);
}

#[test]
fn plain_esc_closes_popover_instead_of_arming_discard() {
    let mut app = build_app(Arc::new(FakePermissions::granted()));
    let mut ed = debug_editor_qa_session();
    let id = readshot_gpui::window::Id::unique();
    ed.window_id = Some(id);
    app.editor = Some(ed);
    let _ = update(
        &mut app,
        Message::Editor(EditorMsg::PopoverToggled(
            crate::editor::EditorPopover::Color,
        )),
    );
    let _ = update(
        &mut app,
        Message::Editor(EditorMsg::KeyPressed {
            window: id,
            key: readshot_gpui::keyboard::Key::Named(readshot_gpui::keyboard::key::Named::Escape),
            modifiers: readshot_gpui::keyboard::Modifiers::empty(),
            status_ignored: true,
        }),
    );
    let ed = app.editor.as_ref().unwrap();
    assert_eq!(ed.popover, None);
    assert!(!ed.discard_armed());
}

#[test]
fn opening_the_color_popover_seeds_the_hex_field() {
    let mut app = build_app(Arc::new(FakePermissions::granted()));
    app.editor = Some(crate::editor::EditorSession::new(solid(32, 32)));
    let _ = update(
        &mut app,
        Message::Editor(EditorMsg::PopoverToggled(
            crate::editor::EditorPopover::Color,
        )),
    );
    let ed = app.editor.as_ref().unwrap();
    assert_eq!(ed.hex_draft, ed.model.effective_color().to_hex());
}

#[test]
fn hex_submit_applies_the_color_and_remembers_it() {
    let mut app = build_app(Arc::new(FakePermissions::granted()));
    app.editor = Some(crate::editor::EditorSession::new(solid(32, 32)));
    let _ = update(
        &mut app,
        Message::Editor(EditorMsg::PopoverToggled(
            crate::editor::EditorPopover::Color,
        )),
    );
    let _ = update(
        &mut app,
        Message::Editor(EditorMsg::HexChanged("#4f46e5".into())),
    );
    let _ = update(&mut app, Message::Editor(EditorMsg::HexSubmitted));
    let ed = app.editor.as_ref().unwrap();
    assert_eq!(ed.model.current_color().to_hex(), "#4F46E5");
    assert_eq!(ed.popover, None);
    assert_eq!(
        app.preferences.editor_recent_colors,
        vec!["#4F46E5".to_string()]
    );
}

#[test]
fn invalid_hex_keeps_the_popover_open_with_an_error() {
    let mut app = build_app(Arc::new(FakePermissions::granted()));
    app.editor = Some(crate::editor::EditorSession::new(solid(32, 32)));
    let before = app.editor.as_ref().unwrap().model.current_color();
    let _ = update(
        &mut app,
        Message::Editor(EditorMsg::PopoverToggled(
            crate::editor::EditorPopover::Color,
        )),
    );
    let _ = update(
        &mut app,
        Message::Editor(EditorMsg::HexChanged("#12".into())),
    );
    let _ = update(&mut app, Message::Editor(EditorMsg::HexSubmitted));
    let ed = app.editor.as_ref().unwrap();
    assert_eq!(ed.popover, Some(crate::editor::EditorPopover::Color));
    assert_eq!(ed.model.current_color(), before);
    assert!(ed.status_is_error());
}

#[test]
fn preset_colors_are_not_added_to_recent() {
    let mut app = build_app(Arc::new(FakePermissions::granted()));
    app.editor = Some(crate::editor::EditorSession::new(solid(32, 32)));
    let _ = update(
        &mut app,
        Message::Editor(EditorMsg::HexChanged(
            readshot_ui::editor::toolbar::PALETTE[4].to_hex(),
        )),
    );
    let _ = update(&mut app, Message::Editor(EditorMsg::HexSubmitted));
    assert!(app.preferences.editor_recent_colors.is_empty());
}

#[test]
fn clicking_a_recent_swatch_moves_it_to_the_front() {
    let mut app = build_app(Arc::new(FakePermissions::granted()));
    app.editor = Some(crate::editor::EditorSession::new(solid(32, 32)));
    app.remember_custom_color(readshot_core::Rgba::from_hex("#111111").unwrap());
    app.remember_custom_color(readshot_core::Rgba::from_hex("#222222").unwrap());
    assert_eq!(
        app.preferences.editor_recent_colors,
        vec!["#222222".to_string(), "#111111".to_string()]
    );
    let _ = update(
        &mut app,
        Message::Editor(EditorMsg::Toolbar(
            readshot_ui::ToolbarMessage::SelectColor(
                readshot_core::Rgba::from_hex("#111111").unwrap(),
            ),
        )),
    );
    assert_eq!(
        app.preferences.editor_recent_colors,
        vec!["#111111".to_string(), "#222222".to_string()]
    );
}

#[test]
fn hex_field_filters_to_hex_characters() {
    let mut app = build_app(Arc::new(FakePermissions::granted()));
    app.editor = Some(crate::editor::EditorSession::new(solid(32, 32)));
    let _ = update(
        &mut app,
        Message::Editor(EditorMsg::HexChanged("#4z f46e5xx99".into())),
    );
    assert_eq!(app.editor.as_ref().unwrap().hex_draft, "#4f46e5");
}

#[test]
fn esc_while_typing_in_the_hex_field_closes_the_popover() {
    // The focused text input captures Esc, so it arrives with
    // status_ignored == false and maps to EditorTextCancel.
    let mut app = build_app(Arc::new(FakePermissions::granted()));
    let mut ed = crate::editor::EditorSession::new(solid(32, 32));
    let id = readshot_gpui::window::Id::unique();
    ed.window_id = Some(id);
    app.editor = Some(ed);
    let _ = update(
        &mut app,
        Message::Editor(EditorMsg::PopoverToggled(
            crate::editor::EditorPopover::Color,
        )),
    );
    let _ = update(
        &mut app,
        Message::Editor(EditorMsg::KeyPressed {
            window: id,
            key: readshot_gpui::keyboard::Key::Named(readshot_gpui::keyboard::key::Named::Escape),
            modifiers: readshot_gpui::keyboard::Modifiers::empty(),
            status_ignored: false,
        }),
    );
    let ed = app.editor.as_ref().unwrap();
    assert_eq!(ed.popover, None);
    assert!(!ed.discard_armed());
}

#[test]
fn tool_letters_and_brackets_are_ignored_while_typing_in_the_hex_field() {
    // The focused text input captures printable keys, so they arrive
    // with status_ignored == false and must not switch tools or widths.
    let mut app = build_app(Arc::new(FakePermissions::granted()));
    let mut ed = crate::editor::EditorSession::new(solid(32, 32));
    let id = readshot_gpui::window::Id::unique();
    ed.window_id = Some(id);
    app.editor = Some(ed);
    let _ = update(
        &mut app,
        Message::Editor(EditorMsg::PopoverToggled(
            crate::editor::EditorPopover::Color,
        )),
    );
    let tool = app.editor.as_ref().unwrap().model.active_tool();
    let width = app.editor.as_ref().unwrap().model.current_line_width();
    for ch in ["i", "s", "e", "t", "1", "[", "]"] {
        let _ = update(
            &mut app,
            Message::Editor(EditorMsg::KeyPressed {
                window: id,
                key: readshot_gpui::keyboard::Key::Character(ch.into()),
                modifiers: readshot_gpui::keyboard::Modifiers::empty(),
                status_ignored: false,
            }),
        );
    }
    let ed = app.editor.as_ref().unwrap();
    assert_eq!(ed.model.active_tool(), tool);
    assert_eq!(ed.model.current_line_width(), width);
    assert_eq!(ed.popover, Some(crate::editor::EditorPopover::Color));
}

#[test]
fn cmd_z_is_ignored_while_the_color_popover_is_open() {
    let mut app = build_app(Arc::new(FakePermissions::granted()));
    let mut ed = crate::editor::EditorSession::new(solid(32, 32));
    let id = readshot_gpui::window::Id::unique();
    ed.window_id = Some(id);
    ed.model
        .commit_annotation(readshot_core::Annotation::Rectangle {
            rect: readshot_core::RectLike::new(2.0, 2.0, 10.0, 10.0),
            color: readshot_core::Rgba::OPAQUE_BLACK,
            line_width: 2.0,
            style: Default::default(),
        });
    app.editor = Some(ed);
    let cmd = readshot_gpui::keyboard::Modifiers::COMMAND;
    let press = |app: &mut App, mods| {
        let _ = update(
            app,
            Message::Editor(EditorMsg::KeyPressed {
                window: id,
                key: readshot_gpui::keyboard::Key::Character("z".into()),
                modifiers: mods,
                status_ignored: false,
            }),
        );
    };
    let _ = update(
        &mut app,
        Message::Editor(EditorMsg::PopoverToggled(
            crate::editor::EditorPopover::Color,
        )),
    );
    press(&mut app, cmd);
    assert_eq!(app.editor.as_ref().unwrap().model.annotations().len(), 1);
    press(&mut app, cmd | readshot_gpui::keyboard::Modifiers::SHIFT);
    assert_eq!(app.editor.as_ref().unwrap().model.annotations().len(), 1);
    let _ = update(&mut app, Message::Editor(EditorMsg::PopoverClosed));
    press(&mut app, cmd);
    assert_eq!(app.editor.as_ref().unwrap().model.annotations().len(), 0);
}

#[test]
fn hex_field_allows_hash_only_first() {
    let mut app = build_app(Arc::new(FakePermissions::granted()));
    app.editor = Some(crate::editor::EditorSession::new(solid(32, 32)));
    let _ = update(
        &mut app,
        Message::Editor(EditorMsg::HexChanged("#ab#cd#".into())),
    );
    assert_eq!(app.editor.as_ref().unwrap().hex_draft, "#abcd");
    let _ = update(
        &mut app,
        Message::Editor(EditorMsg::HexChanged("ab#cd".into())),
    );
    assert_eq!(app.editor.as_ref().unwrap().hex_draft, "abcd");
}

#[test]
fn picking_a_color_closes_the_color_popover() {
    let mut app = build_app(Arc::new(FakePermissions::granted()));
    app.editor = Some(debug_editor_qa_session());
    let _ = update(
        &mut app,
        Message::Editor(EditorMsg::PopoverToggled(
            crate::editor::EditorPopover::Color,
        )),
    );
    let _ = update(
        &mut app,
        Message::Editor(EditorMsg::Toolbar(
            readshot_ui::ToolbarMessage::SelectColor(readshot_ui::editor::toolbar::PALETTE[3]),
        )),
    );
    assert_eq!(app.editor.as_ref().unwrap().popover, None);
}

#[test]
fn the_beautify_hex_field_follows_the_solid_background_unless_mid_edit() {
    use readshot_core::beautify::{Background, BeautifyEdit, BuiltinPreset};
    let mut app = build_app(Arc::new(FakePermissions::granted()));
    app.editor = Some(crate::editor::EditorSession::new(solid(64, 64)));
    let hex = |app: &App| app.editor.as_ref().unwrap().beautify_hex_shown();
    // Opening the tab: seeded from the current solid background.
    let _ = update(
        &mut app,
        Message::Editor(EditorMsg::BeautifyPreset(BuiltinPreset::Soft)),
    );
    let _ = update(
        &mut app,
        Message::Editor(EditorMsg::TextPanel(TextPanelMsg::PanelTabSelected(
            crate::editor::PanelTab::Beautify,
        ))),
    );
    assert_eq!(hex(&app), "#E5EAF0");
    // Changed elsewhere (a swatch, a preset): the field follows.
    let solid_bg = |rgba| BeautifyEdit::Background(Background::Solid { rgba });
    let _ = update(
        &mut app,
        Message::Editor(EditorMsg::Beautify(BeautifyMsg::Edit(solid_bg([
            0x4f, 0x46, 0xe5, 255,
        ])))),
    );
    assert_eq!(hex(&app), "#4F46E5");
    let _ = update(
        &mut app,
        Message::Editor(EditorMsg::BeautifyPreset(BuiltinPreset::None)),
    );
    assert_eq!(hex(&app), "", "no solid background");
    // Mid-edit: a background change doesn't clobber what is typed.
    let _ = update(
        &mut app,
        Message::Editor(EditorMsg::Beautify(BeautifyMsg::HexChanged("#12".into()))),
    );
    let _ = update(
        &mut app,
        Message::Editor(EditorMsg::BeautifyPreset(BuiltinPreset::Soft)),
    );
    assert_eq!(hex(&app), "#12");
    // Applied: follows the background again.
    let _ = update(
        &mut app,
        Message::Editor(EditorMsg::Beautify(BeautifyMsg::HexChanged(
            "#123456".into(),
        ))),
    );
    let _ = update(
        &mut app,
        Message::Editor(EditorMsg::Beautify(BeautifyMsg::HexSubmitted)),
    );
    assert_eq!(hex(&app), "#123456");
    let _ = update(
        &mut app,
        Message::Editor(EditorMsg::BeautifyPreset(BuiltinPreset::Soft)),
    );
    assert_eq!(hex(&app), "#E5EAF0");
    // Reopening the tab drops an abandoned draft.
    let _ = update(
        &mut app,
        Message::Editor(EditorMsg::Beautify(BeautifyMsg::HexChanged("#9".into()))),
    );
    let _ = update(
        &mut app,
        Message::Editor(EditorMsg::TextPanel(TextPanelMsg::PanelTabSelected(
            crate::editor::PanelTab::Beautify,
        ))),
    );
    assert_eq!(hex(&app), "#E5EAF0");
}

#[test]
fn beautify_slider_drag_is_one_undo_step_and_esc_cancels_it() {
    use readshot_core::beautify::{BeautifyEdit, BuiltinPreset};
    let mut app = build_app(Arc::new(FakePermissions::granted()));
    app.editor = Some(crate::editor::EditorSession::new(solid(64, 64)));
    let _ = update(
        &mut app,
        Message::Editor(EditorMsg::BeautifyPreset(BuiltinPreset::Minimal)),
    );
    let depth = app.editor.as_ref().unwrap().model.undo_depth();
    for p in [30, 60, 90] {
        let _ = update(
            &mut app,
            Message::Editor(EditorMsg::Beautify(BeautifyMsg::SliderPreview(
                BeautifyEdit::Padding(p),
            ))),
        );
    }
    let _ = update(&mut app, Message::Editor(EditorMsg::SnapshotSliderCommit));
    let ed = app.editor.as_ref().unwrap();
    assert_eq!(ed.model.beautify().padding, 90);
    assert_eq!(ed.model.undo_depth(), depth + 1);

    let _ = update(
        &mut app,
        Message::Editor(EditorMsg::Beautify(BeautifyMsg::SliderPreview(
            BeautifyEdit::Padding(150),
        ))),
    );
    let _ = update(&mut app, Message::Editor(EditorMsg::TextCancel));
    let ed = app.editor.as_ref().unwrap();
    assert_eq!(
        ed.model.beautify().padding,
        90,
        "esc restores the value before the drag"
    );
    assert!(ed.snapshot_drag_baseline.is_none());
}

#[test]
fn a_preset_click_mid_drag_keeps_the_pre_drag_state_in_undo() {
    use readshot_core::beautify::{BeautifyEdit, BuiltinPreset};
    let mut app = build_app(Arc::new(FakePermissions::granted()));
    app.editor = Some(crate::editor::EditorSession::new(solid(64, 64)));
    let _ = update(
        &mut app,
        Message::Editor(EditorMsg::BeautifyPreset(BuiltinPreset::Minimal)),
    );
    let _ = update(
        &mut app,
        Message::Editor(EditorMsg::Beautify(BeautifyMsg::SliderPreview(
            BeautifyEdit::Padding(150),
        ))),
    );
    let _ = update(
        &mut app,
        Message::Editor(EditorMsg::BeautifyPreset(BuiltinPreset::Dark)),
    );
    let ed = app.editor.as_mut().unwrap();
    assert!(ed.snapshot_drag_baseline.is_none());
    assert_eq!(ed.model.beautify(), BuiltinPreset::Dark.settings());
    assert!(ed.model.undo());
    assert_eq!(
        ed.model.beautify(),
        BuiltinPreset::Minimal.settings(),
        "no drag value leaked into history"
    );
}

#[test]
fn undo_ends_a_slider_drag() {
    use readshot_core::beautify::{BeautifyEdit, BuiltinPreset};
    let mut app = build_app(Arc::new(FakePermissions::granted()));
    app.editor = Some(crate::editor::EditorSession::new(solid(64, 64)));
    let _ = update(
        &mut app,
        Message::Editor(EditorMsg::BeautifyPreset(BuiltinPreset::Minimal)),
    );
    let _ = update(
        &mut app,
        Message::Editor(EditorMsg::Beautify(BeautifyMsg::SliderPreview(
            BeautifyEdit::Padding(150),
        ))),
    );
    let _ = update(
        &mut app,
        Message::Editor(EditorMsg::Toolbar(readshot_ui::ToolbarMessage::Undo)),
    );
    let ed = app.editor.as_ref().unwrap();
    assert!(ed.snapshot_drag_baseline.is_none());
    assert_ne!(ed.model.beautify().padding, 150);
}

#[test]
fn undo_during_a_held_drag_cancels_only_the_drag_and_loses_nothing() {
    use readshot_core::beautify::{BeautifyEdit, BuiltinPreset};
    let mut app = build_app(Arc::new(FakePermissions::granted()));
    app.editor = Some(crate::editor::EditorSession::new(solid(64, 64)));
    let _ = update(
        &mut app,
        Message::Editor(EditorMsg::BeautifyPreset(BuiltinPreset::Dark)),
    );
    let depth = app.editor.as_ref().unwrap().model.undo_depth();
    let _ = update(
        &mut app,
        Message::Editor(EditorMsg::Beautify(BeautifyMsg::SliderPreview(
            BeautifyEdit::Padding(150),
        ))),
    );
    // The mouse is down: this is a held slider drag.
    let _ = update(
        &mut app,
        Message::Window(WindowMsg::EditorPointerButton(true, None)),
    );
    let _ = update(
        &mut app,
        Message::Editor(EditorMsg::Toolbar(readshot_ui::ToolbarMessage::Undo)),
    );
    // The slider is still held: more ticks arrive, then release.
    let _ = update(
        &mut app,
        Message::Editor(EditorMsg::Beautify(BeautifyMsg::SliderPreview(
            BeautifyEdit::Padding(160),
        ))),
    );
    let _ = update(&mut app, Message::Editor(EditorMsg::SnapshotSliderCommit));
    let ed = app.editor.as_ref().unwrap();
    assert_eq!(ed.model.beautify(), BuiltinPreset::Dark.settings());
    assert_eq!(ed.model.undo_depth(), depth, "one undo, no history step");
    assert!(!ed.snapshot_drag_cancelled);
    // The next drag works again.
    let _ = update(
        &mut app,
        Message::Editor(EditorMsg::Beautify(BeautifyMsg::SliderPreview(
            BeautifyEdit::Padding(30),
        ))),
    );
    let _ = update(&mut app, Message::Editor(EditorMsg::SnapshotSliderCommit));
    assert_eq!(app.editor.as_ref().unwrap().model.beautify().padding, 30);
}

#[test]
fn esc_during_a_held_drag_ignores_the_remaining_ticks() {
    use readshot_core::beautify::{BeautifyEdit, BuiltinPreset};
    let mut app = build_app(Arc::new(FakePermissions::granted()));
    app.editor = Some(crate::editor::EditorSession::new(solid(64, 64)));
    let _ = update(
        &mut app,
        Message::Editor(EditorMsg::BeautifyPreset(BuiltinPreset::Minimal)),
    );
    let depth = app.editor.as_ref().unwrap().model.undo_depth();
    let _ = update(
        &mut app,
        Message::Editor(EditorMsg::Beautify(BeautifyMsg::SliderPreview(
            BeautifyEdit::Padding(150),
        ))),
    );
    // The mouse is down: this is a held slider drag.
    let _ = update(
        &mut app,
        Message::Window(WindowMsg::EditorPointerButton(true, None)),
    );
    let _ = update(&mut app, Message::Editor(EditorMsg::TextCancel));
    let _ = update(
        &mut app,
        Message::Editor(EditorMsg::Beautify(BeautifyMsg::SliderPreview(
            BeautifyEdit::Padding(151),
        ))),
    );
    let _ = update(&mut app, Message::Editor(EditorMsg::SnapshotSliderCommit));
    let ed = app.editor.as_ref().unwrap();
    assert_eq!(ed.model.beautify(), BuiltinPreset::Minimal.settings());
    assert_eq!(ed.model.undo_depth(), depth);
}

#[test]
fn output_commits_a_key_driven_slider_preview() {
    use readshot_core::beautify::{BeautifyEdit, BuiltinPreset};
    let mut app = build_app(Arc::new(FakePermissions::granted()));
    app.editor = Some(crate::editor::EditorSession::new(solid(64, 64)));
    let _ = update(
        &mut app,
        Message::Editor(EditorMsg::BeautifyPreset(BuiltinPreset::Minimal)),
    );
    let depth = app.editor.as_ref().unwrap().model.undo_depth();
    // Arrow keys preview but never send a release.
    let _ = update(
        &mut app,
        Message::Editor(EditorMsg::Beautify(BeautifyMsg::SliderPreview(
            BeautifyEdit::Padding(25),
        ))),
    );
    let _ = update(&mut app, Message::Editor(EditorMsg::CopyImageRequested));
    let ed = app.editor.as_ref().unwrap();
    assert_eq!(
        ed.model.beautify().padding,
        25,
        "the copied output keeps the previewed value"
    );
    assert_eq!(ed.model.undo_depth(), depth + 1);
    assert!(ed.snapshot_drag_baseline.is_none());
}

#[test]
fn a_cancelled_key_or_wheel_slider_preview_never_swallows_the_next_drag() {
    use readshot_core::beautify::{BeautifyEdit, BuiltinPreset};
    // Each way a preview with no held slider can be cancelled.
    type Cancel = fn(&mut App);
    let cancels: [(&str, Cancel); 3] = [
        ("esc", |app| {
            let _ = update(app, Message::Editor(EditorMsg::TextCancel));
        }),
        ("undo", |app| {
            let _ = update(
                app,
                Message::Editor(EditorMsg::Toolbar(readshot_ui::ToolbarMessage::Undo)),
            );
        }),
        ("preset", |app| {
            let _ = update(
                app,
                Message::Editor(EditorMsg::BeautifyPreset(BuiltinPreset::Minimal)),
            );
        }),
    ];
    for (name, cancel) in cancels {
        let mut app = build_app(Arc::new(FakePermissions::granted()));
        app.editor = Some(crate::editor::EditorSession::new(solid(64, 64)));
        let _ = update(
            &mut app,
            Message::Editor(EditorMsg::BeautifyPreset(BuiltinPreset::Minimal)),
        );
        // Arrow keys (one tick) or a Ctrl+wheel burst (several): no
        // button press, no release.
        for v in [20, 21, 22] {
            let _ = update(
                &mut app,
                Message::Editor(EditorMsg::Beautify(BeautifyMsg::SliderPreview(
                    BeautifyEdit::Padding(v),
                ))),
            );
        }
        cancel(&mut app);
        let ed = app.editor.as_ref().unwrap();
        assert!(!ed.snapshot_drag_cancelled, "{name}: no held slider");
        let depth = ed.model.undo_depth();
        drag_padding(&mut app, &[40, 44]);
        let ed = app.editor.as_ref().unwrap();
        assert_eq!(ed.model.beautify().padding, 44, "{name}: the drag applies");
        assert_eq!(ed.model.undo_depth(), depth + 1, "{name}: one undo step");
    }
}

#[test]
fn a_cancelled_key_style_preview_never_swallows_the_next_drag() {
    use readshot_ui::editor::StyleMessage;
    let mut app = two_rects_first_selected();
    // An arrow key over the corner slider, then Esc.
    let _ = update(
        &mut app,
        Message::Editor(EditorMsg::StylePreview(StyleMessage::CornerRadius(6.0))),
    );
    let _ = update(&mut app, Message::Editor(EditorMsg::TextCancel));
    let ed = app.editor.as_ref().unwrap();
    assert!(!ed.style_drag_cancelled);
    let depth = ed.model.undo_depth();
    let radius = |app: &App| match &app.editor.as_ref().unwrap().model.annotations()[0] {
        Annotation::Rectangle { style, .. } => style.corner_radius,
        other => panic!("expected rectangle, got {other:?}"),
    };
    assert_eq!(radius(&app), 0.0);
    // Now a mouse drag on the same slider.
    let _ = update(
        &mut app,
        Message::Editor(EditorMsg::StylePreview(StyleMessage::CornerRadius(9.0))),
    );
    assert_eq!(radius(&app), 9.0, "the press tick previews");
    let _ = update(
        &mut app,
        Message::Window(WindowMsg::EditorPointerButton(true, None)),
    );
    let _ = update(
        &mut app,
        Message::Editor(EditorMsg::StylePreview(StyleMessage::CornerRadius(11.0))),
    );
    let _ = update(&mut app, Message::Editor(EditorMsg::StyleCommit));
    let _ = update(
        &mut app,
        Message::Window(WindowMsg::EditorPointerButton(false, None)),
    );
    assert_eq!(radius(&app), 11.0);
    assert_eq!(app.editor.as_ref().unwrap().model.undo_depth(), depth + 1);
}

#[test]
fn a_press_whose_window_loses_focus_or_closes_is_no_longer_held() {
    let mut app = build_app(Arc::new(FakePermissions::granted()));
    app.editor = Some(crate::editor::EditorSession::new(solid(16, 16)));
    let (a, b) = (
        readshot_gpui::window::Id::unique(),
        readshot_gpui::window::Id::unique(),
    );
    let held = |app: &App| app.editor.as_ref().unwrap().pointer_held;
    // Focus loss of another window leaves the press held.
    let _ = update(
        &mut app,
        Message::Window(WindowMsg::EditorPointerButton(true, Some(a))),
    );
    let _ = update(
        &mut app,
        Message::Window(WindowMsg::EditorPointerWindowUnfocused(b)),
    );
    let _ = update(&mut app, Message::Window(WindowMsg::Closed(b)));
    assert!(held(&app));
    // The press's own window losing focus: its release may never come.
    app.editor.as_mut().unwrap().snapshot_drag_cancelled = true;
    let _ = update(
        &mut app,
        Message::Window(WindowMsg::EditorPointerWindowUnfocused(a)),
    );
    assert!(!held(&app));
    assert!(!app.editor.as_ref().unwrap().snapshot_drag_cancelled);
    // …or closing before the release reaches the app.
    let _ = update(
        &mut app,
        Message::Window(WindowMsg::EditorPointerButton(true, Some(b))),
    );
    assert!(held(&app));
    let _ = update(&mut app, Message::Window(WindowMsg::Closed(b)));
    assert!(!held(&app));
    // A new editor session starts with nothing held.
    let _ = update(
        &mut app,
        Message::Window(WindowMsg::EditorPointerButton(true, Some(a))),
    );
    app.editor = Some(crate::editor::EditorSession::new(solid(16, 16)));
    assert!(!held(&app));
}

#[test]
fn a_new_press_clears_a_stale_cancelled_drag_flag() {
    let mut app = build_app(Arc::new(FakePermissions::granted()));
    let mut ed = crate::editor::EditorSession::new(solid(16, 16));
    ed.snapshot_drag_cancelled = true;
    ed.style_drag_cancelled = true;
    app.editor = Some(ed);
    let _ = update(
        &mut app,
        Message::Window(WindowMsg::EditorPointerButton(true, None)),
    );
    let ed = app.editor.as_ref().unwrap();
    assert!(ed.pointer_held);
    assert!(!ed.snapshot_drag_cancelled && !ed.style_drag_cancelled);
}

#[test]
fn picking_a_background_closes_the_narrow_panel_overlay() {
    let mut app = build_app(Arc::new(FakePermissions::granted()));
    let mut ed = crate::editor::EditorSession::new(solid(64, 64));
    ed.window_width = 800.0;
    ed.panel_overlay_open = true;
    app.editor = Some(ed);
    let _ = update(
        &mut app,
        Message::Editor(EditorMsg::Beautify(BeautifyMsg::PickBackground)),
    );
    let ed = app.editor.as_ref().unwrap();
    assert!(!ed.panel_overlay_open);
    assert!(ed.eyedropper.is_some());
}

#[test]
fn saved_presets_persist_apply_and_cap_at_twelve() {
    use readshot_core::beautify::{BuiltinPreset, MAX_SAVED_PRESETS};
    let mut app = build_app(Arc::new(FakePermissions::granted()));
    app.editor = Some(crate::editor::EditorSession::new(solid(32, 32)));
    let _ = update(
        &mut app,
        Message::Editor(EditorMsg::BeautifyPreset(BuiltinPreset::Dark)),
    );
    let _ = update(
        &mut app,
        Message::Editor(EditorMsg::Beautify(BeautifyMsg::SavePreset)),
    );
    assert_eq!(app.preferences.editor_beautify_presets.len(), 1);
    assert_eq!(app.preferences.editor_beautify_presets[0].name, "Preset 1");
    assert_eq!(
        app.preferences.editor_beautify_presets[0].settings,
        BuiltinPreset::Dark.settings()
    );
    let _ = update(
        &mut app,
        Message::Editor(EditorMsg::BeautifyPreset(BuiltinPreset::None)),
    );
    let _ = update(
        &mut app,
        Message::Editor(EditorMsg::Beautify(BeautifyMsg::SavedPresetApplied(0))),
    );
    assert_eq!(
        app.editor.as_ref().unwrap().model.beautify(),
        BuiltinPreset::Dark.settings()
    );
    for _ in 0..20 {
        let _ = update(
            &mut app,
            Message::Editor(EditorMsg::Beautify(BeautifyMsg::SavePreset)),
        );
    }
    assert_eq!(
        app.preferences.editor_beautify_presets.len(),
        MAX_SAVED_PRESETS
    );
    let first = app.preferences.editor_beautify_presets[0].clone();
    let _ = update(
        &mut app,
        Message::Editor(EditorMsg::Beautify(BeautifyMsg::DeletePreset(0))),
    );
    assert_eq!(
        app.preferences.editor_beautify_presets.len(),
        MAX_SAVED_PRESETS - 1
    );
    // Removing offers Undo, which puts the same preset back in place.
    let ed = app.editor.as_ref().unwrap();
    assert_eq!(
        ed.visible_toast_action(),
        Some(crate::editor::EditorToastAction::RestorePreset)
    );
    assert_eq!(
        ed.status_text(),
        Some(format!("Removed {}.", first.name).as_str())
    );
    let _ = update(
        &mut app,
        Message::Editor(EditorMsg::Beautify(BeautifyMsg::RestorePreset)),
    );
    assert_eq!(
        app.preferences.editor_beautify_presets.len(),
        MAX_SAVED_PRESETS
    );
    assert_eq!(app.preferences.editor_beautify_presets[0], first);
    assert_eq!(app.editor.as_ref().unwrap().visible_toast_action(), None);
    // A second Undo does nothing.
    let _ = update(
        &mut app,
        Message::Editor(EditorMsg::Beautify(BeautifyMsg::RestorePreset)),
    );
    assert_eq!(
        app.preferences.editor_beautify_presets.len(),
        MAX_SAVED_PRESETS
    );
}

#[test]
fn undo_for_a_removed_preset_outlives_a_later_status() {
    let mut app = build_app(Arc::new(FakePermissions::granted()));
    app.editor = Some(crate::editor::EditorSession::new(solid(32, 32)));
    let _ = update(
        &mut app,
        Message::Editor(EditorMsg::Beautify(BeautifyMsg::SavePreset)),
    );
    let _ = update(
        &mut app,
        Message::Editor(EditorMsg::Beautify(BeautifyMsg::DeletePreset(0))),
    );
    // A later status replaces the toast, but not the pending Undo: it
    // lasts as long as the toast would have (⌘Z still restores).
    app.editor
        .as_mut()
        .unwrap()
        .set_status(Tone::Success, "Saved.");
    let _ = update(
        &mut app,
        Message::Editor(EditorMsg::Beautify(BeautifyMsg::RestorePreset)),
    );
    assert_eq!(app.preferences.editor_beautify_presets.len(), 1);
}

#[test]
fn an_out_of_range_saved_preset_applies_clamped_and_never_panics() {
    use readshot_core::beautify::{SavedBeautifyPreset, MAX_PADDING};
    let mut app = build_app(Arc::new(FakePermissions::granted()));
    app.editor = Some(crate::editor::EditorSession::new(solid(32, 32)));
    let mut bad = SavedBeautifyPreset::default();
    bad.settings.padding = u32::MAX;
    app.preferences.editor_beautify_presets.push(bad);
    let _ = update(
        &mut app,
        Message::Editor(EditorMsg::Beautify(BeautifyMsg::SavedPresetApplied(0))),
    );
    assert_eq!(
        app.editor.as_ref().unwrap().model.beautify().padding,
        MAX_PADDING
    );
    let _ = update(
        &mut app,
        Message::Editor(EditorMsg::Beautify(BeautifyMsg::SavedPresetApplied(99))),
    );
    let _ = update(
        &mut app,
        Message::Editor(EditorMsg::Beautify(BeautifyMsg::DeletePreset(99))),
    );
}

#[test]
fn background_hex_and_eyedropper_set_a_solid_background() {
    use readshot_core::beautify::Background;
    let mut app = build_app(Arc::new(FakePermissions::granted()));
    app.editor = Some(crate::editor::EditorSession::new(solid(16, 16)));
    let _ = update(
        &mut app,
        Message::Editor(EditorMsg::Beautify(BeautifyMsg::HexChanged(
            "#102030".into(),
        ))),
    );
    let _ = update(
        &mut app,
        Message::Editor(EditorMsg::Beautify(BeautifyMsg::HexSubmitted)),
    );
    assert_eq!(
        app.editor.as_ref().unwrap().model.beautify().background,
        Background::Solid {
            rgba: [0x10, 0x20, 0x30, 255]
        }
    );
    let _ = update(
        &mut app,
        Message::Editor(EditorMsg::Beautify(BeautifyMsg::PickBackground)),
    );
    let ed = app.editor.as_ref().unwrap();
    assert_eq!(
        ed.eyedropper.as_ref().unwrap().target,
        crate::editor::EyedropperTarget::BeautifyBackground
    );
    let tool_color = ed.model.current_color();
    let _ = update(
        &mut app,
        Message::Editor(EditorMsg::Canvas(
            readshot_ui::CanvasMessage::EyedropperPick(readshot_core::PointLike::new(2.0, 2.0)),
        )),
    );
    let ed = app.editor.as_ref().unwrap();
    let px = solid(16, 16).get_pixel(2, 2).0;
    assert_eq!(
        ed.model.beautify().background,
        Background::Solid { rgba: px }
    );
    assert_eq!(
        ed.model.current_color(),
        tool_color,
        "the tool color is untouched"
    );
}

#[test]
fn title_shows_the_output_size_when_beautified() {
    use readshot_core::beautify::BuiltinPreset;
    let mut ed = crate::editor::EditorSession::new(solid(100, 50));
    assert_eq!(editor_size_label(&ed), "100\u{a0}×\u{a0}50\u{a0}px");
    ed.model.set_beautify(BuiltinPreset::Minimal.settings());
    assert_eq!(
        editor_size_label(&ed),
        "100\u{a0}×\u{a0}50 → 148\u{a0}×\u{a0}98\u{a0}px"
    );
    // The widest realistic label (a 4-digit by 5-digit capture, as a
    // long scroll capture is, beautified) fits the ≈ 232 px the title
    // row leaves at the 720 px minimum (12 px mono, 0.6 em a glyph). A
    // longer one clips, and its tooltip carries the whole value.
    let mut tall = crate::editor::EditorSession::new(solid(1440, 10000));
    tall.model.set_beautify(BuiltinPreset::Minimal.settings());
    let label = editor_size_label(&tall);
    assert_eq!(
        label.chars().filter(|c| c.is_ascii_digit()).count(),
        18,
        "{label}"
    );
    assert!(
        label.chars().count() as f32 * crate::runtime::TYPE_CAPTION * 0.6 <= 232.0,
        "{label}"
    );
    // "px" and the × never wrap away from their numbers.
    assert!(!label.contains(" px") && !label.contains(" ×") && !label.contains("× "));
}

#[test]
fn preview_metrics_fall_back_to_the_bare_image_when_output_overflows() {
    use readshot_core::beautify::BuiltinPreset;
    let w = u32::MAX - 1;
    let m = preview_metrics(
        w,
        20,
        &BuiltinPreset::Minimal.settings(),
        readshot_gpui::Size::new(800.0, 600.0),
        None,
    );
    assert_eq!(m.pad, readshot_gpui::Padding::ZERO);
    assert_eq!(m.output_w, w as f32 * m.scale);
}

#[cfg(target_os = "macos")]
#[test]
fn editor_window_draws_under_a_transparent_title_bar() {
    let ps = editor_window_settings(None).platform_specific;
    assert!(ps.content_under_title_bar);
    assert_eq!(TITLEBAR_HEIGHT, 44.0);
    assert_eq!(TITLEBAR_INSET_LEFT, 78.0);
}

#[test]
fn line_width_label_drops_needless_decimals() {
    assert_eq!(line_width_label(3.0), "3");
    assert_eq!(line_width_label(2.5), "2.5");
    assert_eq!(line_width_label(0.5), "0.5");
}

#[test]
fn text_editor_lets_escape_through_to_the_single_cancel_path() {
    // If the text editor also emitted EditorTextCancel, one press would
    // cancel twice (close the popover *and* drop the draft).
    assert!(editor_text_key_binding(escape_key_press()).is_none());
}

#[test]
fn one_esc_closes_the_popover_but_keeps_the_draft() {
    let mut app = build_app(Arc::new(FakePermissions::granted()));
    let id = editor_with_draft_and_color_popover(&mut app);
    press_escape(&mut app, id);
    let ed = app.editor.as_ref().unwrap();
    assert_eq!(ed.popover, None);
    assert_eq!(
        ed.pending_text.as_ref().map(|t| t.content.as_str()),
        Some("hello")
    );

    // With no popover open, the next Esc cancels the draft.
    press_escape(&mut app, id);
    let ed = app.editor.as_ref().expect("editor stays open");
    assert!(ed.pending_text.is_none());
    assert!(!ed.discard_armed());
}

#[test]
fn one_esc_closes_the_popover_but_keeps_the_selection() {
    let mut app = build_app(Arc::new(FakePermissions::granted()));
    let mut ed = crate::editor::EditorSession::new(solid(64, 64));
    let id = readshot_gpui::window::Id::unique();
    ed.window_id = Some(id);
    ed.model.commit_annotation(Annotation::Rectangle {
        rect: RectLike::new(0.0, 0.0, 20.0, 20.0),
        color: Rgba::OPAQUE_BLACK,
        line_width: 2.0,
        style: Default::default(),
    });
    assert_eq!(ed.model.select_at(PointLike::new(5.0, 5.0)), Some(0));
    app.editor = Some(ed);
    let _ = update(
        &mut app,
        Message::Editor(EditorMsg::PopoverToggled(
            crate::editor::EditorPopover::Color,
        )),
    );

    press_escape(&mut app, id);
    let ed = app.editor.as_ref().unwrap();
    assert_eq!(ed.popover, None);
    assert_eq!(ed.model.selected_annotation(), Some(0));

    // Next Esc clears the selection; the editor stays open.
    press_escape(&mut app, id);
    let ed = app.editor.as_ref().expect("editor stays open");
    assert_eq!(ed.model.selected_annotation(), None);
    assert!(!ed.discard_armed());
}

#[test]
fn esc_closing_the_width_popover_cancels_a_live_width_preview() {
    let mut app = build_app(Arc::new(FakePermissions::granted()));
    let mut ed = crate::editor::EditorSession::new(solid(64, 64));
    let id = readshot_gpui::window::Id::unique();
    ed.window_id = Some(id);
    ed.model.commit_annotation(Annotation::Rectangle {
        rect: RectLike::new(0.0, 0.0, 20.0, 20.0),
        color: Rgba::OPAQUE_BLACK,
        line_width: 2.0,
        style: Default::default(),
    });
    assert_eq!(ed.model.select_at(PointLike::new(5.0, 5.0)), Some(0));
    let undo_depth = ed.model.undo_depth();
    app.editor = Some(ed);
    let _ = update(
        &mut app,
        Message::Editor(EditorMsg::PopoverToggled(
            crate::editor::EditorPopover::Width,
        )),
    );
    let _ = update(&mut app, Message::Editor(EditorMsg::LineWidthPreview(10.0)));
    assert!(app.editor.as_ref().unwrap().width_drag_baseline.is_some());
    press_escape(&mut app, id);
    let ed = app.editor.as_ref().unwrap();
    assert_eq!(ed.popover, None);
    assert!(ed.width_drag_baseline.is_none());
    assert_eq!(ed.model.undo_depth(), undo_depth);
    match &ed.model.annotations()[0] {
        Annotation::Rectangle { line_width, .. } => assert_eq!(*line_width, 2.0),
        other => panic!("expected rectangle, got {other:?}"),
    }
}

#[test]
fn zoom_and_relayout_pin_the_stage_to_the_recorded_offset() {
    // No scroll event follows a zoom or a window resize: each pins the
    // stage scrollable to the offset the editor records, so where a
    // new magnifier bubble goes matches what is on screen.
    let mut app = build_app(Arc::new(FakePermissions::granted()));
    let mut ed = crate::editor::EditorSession::new(solid(64, 64));
    let window = readshot_gpui::window::Id::unique();
    ed.window_id = Some(window);
    app.editor = Some(ed);
    for msg in [
        Message::Editor(EditorMsg::ZoomIn),
        Message::Editor(EditorMsg::ZoomOut),
        Message::Editor(EditorMsg::ZoomActual),
        Message::Editor(EditorMsg::ZoomFit),
        Message::Window(WindowMsg::EditorWindowResized(window, 900.0)),
    ] {
        let task = update(&mut app, msg.clone());
        assert!(task.units() > 0, "{msg:?} pins the stage offset");
    }
    // Another window's resize does not touch this stage.
    let task = update(
        &mut app,
        Message::Window(WindowMsg::EditorWindowResized(
            readshot_gpui::window::Id::unique(),
            900.0,
        )),
    );
    assert_eq!(task.units(), 0);
}

#[test]
fn zoom_keys_keep_the_stage_centre_on_the_same_point() {
    let mut app = build_app(Arc::new(FakePermissions::granted()));
    let ed = crate::editor::EditorSession::new_with_display_scale(solid(1000, 500), 1.0);
    ed.stage_size.set((800.0, 600.0));
    ed.stage_offset.set((100.0, 0.0));
    app.editor = Some(ed);
    app.editor.as_mut().unwrap().zoom = crate::editor::EditorZoom::Percent(1.0);
    let _ = update(&mut app, Message::Editor(EditorMsg::ZoomIn));
    let ed = app.editor.as_ref().unwrap();
    let s = crate::editor::EditorZoom::STEP;
    assert_eq!(ed.zoom, crate::editor::EditorZoom::Percent(s));
    // Document (500, 250) was at the stage centre; it still is.
    let (ox, oy) = ed.stage_offset.get();
    assert!((ox - (500.0 * s - 400.0)).abs() < 1e-3, "{ox}");
    assert!(
        (oy - (250.0 * s + (600.0 - 500.0 * s).max(0.0) / 2.0 - 300.0).max(0.0)).abs() < 1e-3,
        "{oy}"
    );
    // Before, the offset stayed (100, 0).
    assert_ne!((ox, oy), (100.0, 0.0));
}

#[test]
fn zoom_steps_from_fit_use_the_scale_rendered_at_update_time() {
    // The view can be stale after a resize (readshot-gpui relayouts without a
    // rebuild), so the step resolves the Fit scale when handled.
    let mut app = build_app(Arc::new(FakePermissions::granted()));
    let ed = crate::editor::EditorSession::new_with_display_scale(solid(64, 64), 2.0);
    ed.render_scale.set(0.4);
    app.editor = Some(ed);
    // Window grew after the last view build: fit is now 0.8.
    app.editor.as_ref().unwrap().render_scale.set(0.8);
    let _ = update(&mut app, Message::Editor(EditorMsg::ZoomIn));
    assert_eq!(
        app.editor.as_ref().unwrap().zoom,
        crate::editor::EditorZoom::Percent(0.8 * crate::editor::EditorZoom::STEP)
    );
    let _ = update(&mut app, Message::Editor(EditorMsg::ZoomFit));
    let _ = update(&mut app, Message::Editor(EditorMsg::ZoomOut));
    assert_eq!(
        app.editor.as_ref().unwrap().zoom,
        crate::editor::EditorZoom::Percent(0.8 / crate::editor::EditorZoom::STEP)
    );
}

#[test]
fn editor_chrome_layers_clear_the_stage() {
    // Hint (one caption line) ends above the image; the toast (one
    // body line + padding) ends below the image's bottom inset.
    const HINT_LINE: f32 = 18.0;
    const TOAST_HEIGHT: f32 = 34.0;
    const { assert!(EDITOR_HINT_TOP + HINT_LINE <= EDITOR_STAGE_PAD_TOP) };
    const { assert!(EDITOR_TOAST_BOTTOM + TOAST_HEIGHT <= EDITOR_STAGE_PAD_BOTTOM) };
    const { assert!(EDITOR_OPTIONS_TOP + EDITOR_OPTIONS_HEIGHT <= EDITOR_STAGE_PAD_TOP) };
    const { assert!(EDITOR_OPTIONS_TOP + EDITOR_OPTIONS_HEIGHT <= EDITOR_POPOVER_TOP) };
    assert_eq!(EDITOR_STAGE_PAD_TOP, 138.0);
}

#[test]
fn status_toast_kind_classifies_status() {
    // "Couldn’t save — the folder is read-only."
    assert_eq!(status_toast_kind(Tone::Error), ToastKind::Error);
    // "Copied image"
    assert_eq!(status_toast_kind(Tone::Success), ToastKind::Ok);
    // "Saving…"
    assert_eq!(status_toast_kind(Tone::Progress), ToastKind::Info);
    // An armed Discard.
    assert_eq!(status_toast_kind(Tone::DiscardPrompt), ToastKind::Warn);
    // A status set as a warning is never the success check, but an
    // error reads as an error.
    // "The image changed. Open Resize again."
    assert_eq!(status_toast_kind(Tone::Warning), ToastKind::Warn);
    // "Couldn’t locate 1 item."
    assert_eq!(status_toast_kind(Tone::Error), ToastKind::Error);
}

#[test]
fn refusals_and_partial_failures_toast_as_sticky_warnings() {
    let mut ed = debug_editor_qa_session();
    ed.set_status(
        Tone::Warning,
        "Enter a width and height of at least 1\u{a0}px.",
    );
    assert!(ed.status_is_warning());
    assert!(ed.status_is_sticky());
    // Any later status (or a direct write) drops the warning.
    ed.set_status(Tone::Success, "Saved.");
    assert!(!ed.status_is_warning());
    ed.set_status(Tone::Warning, "x");
    ed.status = Some(crate::editor::Status::new(Tone::Notice, "Unsaved edits"));
    assert!(!ed.status_is_warning());
    // Warnings survive the auto-dismiss tick.
    let mut app = build_app(Arc::new(FakePermissions::granted()));
    let mut ed = debug_editor_qa_session();
    ed.set_status(Tone::Warning, "The image changed. Open Resize again.");
    ed.status.as_mut().unwrap().set_at =
        std::time::Instant::now() - crate::editor::STATUS_AUTO_DISMISS * 2;
    app.editor = Some(ed);
    let _ = update(&mut app, Message::Editor(EditorMsg::StatusTick));
    assert!(app.editor.as_ref().unwrap().status.is_some());
}

#[test]
fn a_partial_redaction_status_is_a_warning() {
    let s =
        super::super::text_panel::redact_status(2, 1, readshot_core::redact::RedactStyle::Solid);
    assert!(s.contains("cover it by hand"), "{s}");
    let mut ed = debug_editor_qa_session();
    ed.set_status_with_action(
        Tone::Warning,
        s.clone(),
        crate::editor::EditorToastAction::UndoRedaction { generation: 0 },
    );
    assert_eq!(
        status_toast_kind(ed.status_tone().unwrap()),
        ToastKind::Warn
    );
}

/// History and capture statuses show as the kind of the tone their
/// writer chose: notices as Info, failures as Error, outcomes as Ok,
/// the same kinds the editor's statuses show.
#[test]
fn status_toast_kind_separates_notices_from_successes() {
    let mut app = build_app(Arc::new(FakePermissions::granted()));
    app.history_root = Some(std::path::PathBuf::from("/nonexistent"));
    let kind = |app: &App| status_toast_kind(app.history_status.as_ref().unwrap().tone);
    // "Capture not found."
    let _ = update(
        &mut app,
        Message::History(HistoryMsg::Reveal(readshot_core::Uuid::new_v4())),
    );
    assert_eq!(app.history_status_text(), Some("Capture not found."));
    assert_eq!(kind(&app), ToastKind::Info);
    // "No history capture selected."
    let _ = update(&mut app, Message::History(HistoryMsg::OpenSelected));
    assert_eq!(
        app.history_status_text(),
        Some("No history capture selected.")
    );
    assert_eq!(kind(&app), ToastKind::Info);
    // "No OCR text in the visible captures."
    let _ = update(
        &mut app,
        Message::History(HistoryMsg::CopyVisibleTextRequested),
    );
    assert_eq!(
        app.history_status_text(),
        Some("No OCR text in the visible captures.")
    );
    assert_eq!(kind(&app), ToastKind::Info);
    // "Couldn’t read the history — …"
    let _ = update(
        &mut app,
        Message::History(HistoryMsg::ListLoaded(Err("permission denied".into()))),
    );
    assert!(app
        .history_status_text()
        .unwrap()
        .starts_with("Couldn’t read the history"));
    assert_eq!(kind(&app), ToastKind::Error);
    // "Copied OCR text from …"
    let _ = update(
        &mut app,
        Message::History(HistoryMsg::CopyVisibleTextDone(Ok(2))),
    );
    assert_eq!(
        app.history_status_text(),
        Some("Copied OCR text from 2 captures.")
    );
    assert_eq!(kind(&app), ToastKind::Ok);
    // The capture statuses: "Saved to …" and "Save cancelled."
    let capture_kind =
        |app: &App| status_toast_kind(app.last_capture_status.as_ref().unwrap().tone);
    let _ = update(
        &mut app,
        Message::Capture(CaptureMsg::OverlaySaveDone(Ok(Some("/tmp/x.png".into())))),
    );
    assert_eq!(capture_kind(&app), ToastKind::Ok);
    let _ = update(
        &mut app,
        Message::Capture(CaptureMsg::OverlaySaveDone(Ok(None))),
    );
    assert_eq!(app.last_capture_status_text(), Some("Save cancelled."));
    assert_eq!(capture_kind(&app), ToastKind::Info);
    // The editor's notices ("No text recognized.") show the same kind.
    assert_eq!(status_toast_kind(Tone::Notice), ToastKind::Info);
}

#[test]
fn history_status_dismissed_clears_history_status() {
    let mut app = build_app(Arc::new(FakePermissions::granted()));
    app.history_status = Some(crate::editor::Status::new(
        crate::editor::StatusTone::Error,
        "Couldn’t read history: denied",
    ));
    let _ = update(&mut app, Message::History(HistoryMsg::StatusDismissed));
    assert!(app.history_status.is_none());
}

#[test]
fn other_status_after_arming_disarms_discard() {
    let mut app = build_app(Arc::new(FakePermissions::granted()));
    let mut ed = debug_editor_qa_session();
    ed.model.commit_annotation(Annotation::Rectangle {
        rect: RectLike::new(0.0, 0.0, 20.0, 20.0),
        color: Rgba::OPAQUE_BLACK,
        line_width: 2.0,
        style: Default::default(),
    });
    app.editor = Some(ed);
    let _ = update(&mut app, Message::Editor(EditorMsg::DiscardRequested));
    let ed = app.editor.as_mut().unwrap();
    let armed = ed.discard_armed();
    assert!(armed, "dirty editor should arm");
    ed.set_status(Tone::Progress, "Copying…");
    assert!(!ed.discard_armed());
    assert_ne!(
        status_toast_kind(ed.status_tone().unwrap()),
        ToastKind::Warn
    );
    let _ = update(&mut app, Message::Editor(EditorMsg::DiscardRequested));
    let ed = app.editor.as_mut().unwrap();
    ed.set_status(Tone::Error, "Couldn’t save — disk full.");
    assert_eq!(
        status_toast_kind(ed.status_tone().unwrap()),
        ToastKind::Error
    );
}

/// Dismissing the status takes an armed Discard down with it, by design
/// (`chrome::on_status_dismissed`): an unseen prompt must not stay armed,
/// so the next close warns again instead of discarding.
#[test]
fn dismiss_disarms_discard_and_the_next_close_warns_again() {
    let mut app = build_app(Arc::new(FakePermissions::granted()));
    let mut ed = debug_editor_qa_session();
    ed.model.commit_annotation(Annotation::Rectangle {
        rect: RectLike::new(0.0, 0.0, 20.0, 20.0),
        color: Rgba::OPAQUE_BLACK,
        line_width: 2.0,
        style: Default::default(),
    });
    app.editor = Some(ed);
    let _ = update(&mut app, Message::Editor(EditorMsg::DiscardRequested));
    assert!(app.editor.as_ref().unwrap().discard_armed());
    let _ = update(&mut app, Message::Editor(EditorMsg::StatusDismissed));
    assert!(app.editor.as_ref().unwrap().status_text().is_none());
    assert!(!app.editor.as_ref().unwrap().discard_armed());
    // The next close only warns again: the editor stays.
    let _ = update(&mut app, Message::Editor(EditorMsg::DiscardRequested));
    let ed = app.editor.as_ref().expect("the editor is still open");
    assert!(ed.discard_armed());
}

/// The output handlers pick the tone of what happened, so the toast
/// kind (and whether it stays) follows the outcome, not the wording.
#[test]
fn output_handlers_choose_the_tone_of_the_outcome() {
    let mut app = build_app(Arc::new(FakePermissions::granted()));
    app.editor = Some(debug_editor_qa_session());
    let session = app.editor.as_ref().unwrap().session_id;
    let tone = |app: &App| app.editor.as_ref().unwrap().status_tone();
    let cases: Vec<(EditorMsg, Tone)> = vec![
        (
            EditorMsg::Saved {
                session,
                result: Ok(Some("/tmp/x.png".into())),
            },
            Tone::Success,
        ),
        (
            EditorMsg::Saved {
                session,
                result: Ok(None),
            },
            Tone::Notice,
        ),
        (
            EditorMsg::Saved {
                session,
                result: Err("disk full".into()),
            },
            Tone::Error,
        ),
        (
            EditorMsg::CopyImageDone {
                session,
                result: Ok(()),
            },
            Tone::Success,
        ),
        (
            EditorMsg::CopyImageDone {
                session,
                result: Err("pasteboard".into()),
            },
            Tone::Error,
        ),
        (
            EditorMsg::CopyTextDone {
                session,
                result: Ok(String::new()),
            },
            Tone::Notice,
        ),
        (
            EditorMsg::CopyTextDone {
                session,
                result: Ok("hello".into()),
            },
            Tone::Success,
        ),
        (
            EditorMsg::CopyTextDone {
                session,
                result: Err("ocr".into()),
            },
            Tone::Error,
        ),
    ];
    for (msg, want) in cases {
        let what = format!("{msg:?}");
        let _ = update(&mut app, Message::Editor(msg));
        assert_eq!(tone(&app), Some(want), "{what}");
    }
    // A save that failed stays on screen until dismissed.
    let _ = update(
        &mut app,
        Message::Editor(EditorMsg::Saved {
            session,
            result: Err("disk full".into()),
        }),
    );
    assert!(app.editor.as_ref().unwrap().status_is_sticky());
}

#[test]
fn keep_editing_disarms_discard() {
    let mut app = build_app(Arc::new(FakePermissions::granted()));
    let mut ed = debug_editor_qa_session();
    ed.arm_discard_prompt(std::time::Instant::now());
    app.editor = Some(ed);
    let _ = update(&mut app, Message::Editor(EditorMsg::DiscardDisarmed));
    let ed = app.editor.as_ref().unwrap();
    assert!(!ed.discard_armed());
    assert!(ed.status.is_none());
}

#[test]
fn dismissing_status_clears_it_and_tick_keeps_errors() {
    let mut app = build_app(Arc::new(FakePermissions::granted()));
    let mut ed = debug_editor_qa_session();
    ed.status = Some(crate::editor::Status::new(
        Tone::Error,
        "Couldn’t save — the folder is read-only.",
    ));
    ed.status.as_mut().unwrap().set_at =
        std::time::Instant::now() - std::time::Duration::from_secs(60);
    app.editor = Some(ed);
    let _ = update(&mut app, Message::Editor(EditorMsg::StatusTick));
    assert!(app.editor.as_ref().unwrap().status.is_some());
    let _ = update(&mut app, Message::Editor(EditorMsg::StatusDismissed));
    let ed = app.editor.as_ref().unwrap();
    assert!(ed.status.is_none());
    assert!(ed.status_set_at().is_none());
}

#[test]
fn popover_closed_message_clears_any_open_popover() {
    let mut app = build_app(Arc::new(FakePermissions::granted()));
    app.editor = Some(debug_editor_qa_session());
    let _ = update(
        &mut app,
        Message::Editor(EditorMsg::PopoverToggled(
            crate::editor::EditorPopover::Width,
        )),
    );
    let _ = update(
        &mut app,
        Message::Editor(EditorMsg::PopoverToggled(
            crate::editor::EditorPopover::Color,
        )),
    );
    assert_eq!(
        app.editor.as_ref().unwrap().popover,
        Some(crate::editor::EditorPopover::Color)
    );
    let _ = update(&mut app, Message::Editor(EditorMsg::PopoverClosed));
    assert_eq!(app.editor.as_ref().unwrap().popover, None);
}

#[test]
fn instructions_toast_as_info_not_success() {
    assert_eq!(
        // "Press ↵ to crop, esc to cancel."
        status_toast_kind(Tone::Info),
        ToastKind::Info
    );
    // Drawing a crop draft sets its instruction as Info.
    let mut ed = debug_editor_qa_session();
    ed.set_status(Tone::Info, "Press ↵ to crop, esc to cancel.");
    assert_eq!(ed.status_tone(), Some(Tone::Info));
    assert!(!ed.status_is_sticky());
    // A later status replaces the tone with its own.
    ed.set_status(Tone::Success, "Cropped.");
    assert_eq!(ed.status_tone(), Some(Tone::Success));
}

#[test]
fn warnings_can_be_dismissed_and_stop_the_status_tick() {
    assert!(toast_is_dismissable(ToastKind::Warn));
    assert!(toast_is_dismissable(ToastKind::Error));
    assert!(!toast_is_dismissable(ToastKind::Ok));
    assert!(!toast_is_dismissable(ToastKind::Info));
    let mut ed = debug_editor_qa_session();
    ed.set_status(Tone::Success, "Saved.");
    assert!(crate::editor::status_tick_needed(&ed));
    ed.set_status(
        Tone::Warning,
        "Enter a width and height of at least 1\u{a0}px.",
    );
    assert!(!crate::editor::status_tick_needed(&ed));
    ed.set_status(Tone::Error, "Couldn’t save — disk full.");
    assert!(!crate::editor::status_tick_needed(&ed));
    // An armed Discard never expires, so it needs no tick (WCAG 2.2.1).
    ed.arm_discard_prompt(std::time::Instant::now());
    assert!(!crate::editor::status_tick_needed(&ed));
    // Dismiss clears a warning like an error.
    let mut app = build_app(Arc::new(FakePermissions::granted()));
    let mut ed = debug_editor_qa_session();
    ed.set_status(Tone::Warning, "The image changed. Open Resize again.");
    app.editor = Some(ed);
    let _ = update(&mut app, Message::Editor(EditorMsg::StatusDismissed));
    assert!(app.editor.as_ref().unwrap().status.is_none());
}

/// WCAG 2.2.1: the armed Discard waits for an answer, however long.
#[test]
fn an_armed_discard_does_not_expire() {
    let mut app = build_app(Arc::new(FakePermissions::granted()));
    let mut ed = debug_editor_qa_session();
    ed.model.commit_annotation(Annotation::Rectangle {
        rect: RectLike::new(0.0, 0.0, 20.0, 20.0),
        color: Rgba::OPAQUE_BLACK,
        line_width: 2.0,
        style: Default::default(),
    });
    app.editor = Some(ed);
    let _ = update(&mut app, Message::Editor(EditorMsg::DiscardRequested));
    let ed = app.editor.as_mut().unwrap();
    let long_ago = std::time::Instant::now() - std::time::Duration::from_secs(600);
    ed.arm_discard_prompt(long_ago);
    let _ = update(&mut app, Message::Editor(EditorMsg::StatusTick));
    let ed = app.editor.as_ref().unwrap();
    assert!(ed.discard_armed(), "still armed");
    assert!(ed.status.is_some(), "the prompt is still shown");
    // The second press, ten minutes later, discards.
    let _ = update(&mut app, Message::Editor(EditorMsg::DiscardRequested));
    assert!(app.editor.is_none());
}

/// Windows / Linux: a request a later launch left is picked up on the
/// reopen tick and becomes a reopen (W5d review I1, m2).
#[test]
fn a_left_request_is_picked_up_on_the_reopen_tick() {
    use crate::single_instance::{acquire, Instance, WakeRequest};
    let dir = tempfile::tempdir().unwrap();
    let Instance::Primary(_guard) = acquire(dir.path(), None).unwrap() else {
        panic!("first copy");
    };
    let mut app = build_app(Arc::new(FakePermissions::granted()));
    // As `runtime::start` does from `single_instance::register`; given
    // per test, so tests in one process don't share a mailbox (fix1 n4).
    app.instance_mailbox = Some(dir.path().to_path_buf());
    assert_eq!(
        update(&mut app, Message::Tick(TickMsg::AppReopen)).units(),
        0,
        "nothing left yet"
    );
    assert!(matches!(
        acquire(dir.path(), Some(&WakeRequest::Reopen)).unwrap(),
        Instance::Secondary
    ));
    assert!(update(&mut app, Message::Tick(TickMsg::AppReopen)).units() > 0);
    assert_eq!(
        update(&mut app, Message::Tick(TickMsg::AppReopen)).units(),
        0,
        "taken once"
    );
}

// ===== UI-1 item 4: keyboard paths for toasts =====

/// A dirty editor in a window, nothing selected.
fn dirty_editor_window() -> (App, readshot_gpui::window::Id) {
    let mut app = build_app(Arc::new(FakePermissions::granted()));
    let mut ed = debug_editor_qa_session();
    ed.model.commit_annotation(Annotation::Rectangle {
        rect: RectLike::new(0.0, 0.0, 20.0, 20.0),
        color: Rgba::OPAQUE_BLACK,
        line_width: 2.0,
        style: Default::default(),
    });
    ed.model.clear_selection();
    let id = readshot_gpui::window::Id::unique();
    ed.window_id = Some(id);
    app.editor = Some(ed);
    (app, id)
}

fn esc(id: readshot_gpui::window::Id) -> Message {
    key_press(
        id,
        readshot_gpui::keyboard::Key::Named(readshot_gpui::keyboard::key::Named::Escape),
        false,
    )
}

/// B#3: with nothing left to cancel, esc backs out of an armed Discard
/// (as README §Accessibility promises), so the next ⌘W warns again.
#[test]
fn esc_backs_out_of_an_armed_discard() {
    let (mut app, id) = dirty_editor_window();
    let _ = update(&mut app, Message::Editor(EditorMsg::DiscardRequested));
    assert!(app.editor.as_ref().unwrap().discard_armed());
    let _ = update(&mut app, esc(id));
    let ed = app.editor.as_ref().expect("esc never discards");
    assert!(!ed.discard_armed());
    let _ = update(&mut app, Message::Editor(EditorMsg::DiscardRequested));
    assert!(
        app.editor.as_ref().expect("still open").discard_armed(),
        "the next close warns again"
    );
}

/// Esc takes down an error or warning toast, which never expires.
#[test]
fn esc_dismisses_a_sticky_editor_toast() {
    let (mut app, id) = dirty_editor_window();
    for tone in [Tone::Error, Tone::Warning] {
        app.editor
            .as_mut()
            .unwrap()
            .set_status(tone, "Couldn’t save. Try again.");
        let _ = update(&mut app, esc(id));
        assert_eq!(app.editor.as_ref().unwrap().status_text(), None, "{tone:?}");
    }
}

/// Esc with a selection deselects first; the toast stays for the next esc.
#[test]
fn esc_deselects_before_it_dismisses_a_toast() {
    let (mut app, id) = dirty_editor_window();
    let ed = app.editor.as_mut().unwrap();
    ed.model.select_at(PointLike { x: 10.0, y: 10.0 });
    assert!(ed.model.selected_annotation().is_some());
    ed.set_status(Tone::Error, "Couldn’t save. Try again.");
    let _ = update(&mut app, esc(id));
    assert!(app.editor.as_ref().unwrap().status_text().is_some());
    let _ = update(&mut app, esc(id));
    assert!(app.editor.as_ref().unwrap().status_text().is_none());
}

/// While a removed preset's Undo shows, ⌘Z is that Undo (and leaves the
/// drawing alone); the toast's button names the key.
#[test]
fn cmd_z_restores_a_removed_preset_while_its_toast_shows() {
    let (mut app, id) = dirty_editor_window();
    let _ = update(
        &mut app,
        Message::Editor(EditorMsg::Beautify(BeautifyMsg::SavePreset)),
    );
    let before = app.preferences.editor_beautify_presets.clone();
    let drawn = app.editor.as_ref().unwrap().model.annotations().len();
    let _ = update(
        &mut app,
        Message::Editor(EditorMsg::Beautify(BeautifyMsg::DeletePreset(0))),
    );
    assert!(app.preferences.editor_beautify_presets.is_empty());
    let _ = update(
        &mut app,
        key_press(
            id,
            readshot_gpui::keyboard::Key::Character("z".into()),
            true,
        ),
    );
    assert_eq!(app.preferences.editor_beautify_presets, before);
    assert_eq!(
        app.editor.as_ref().unwrap().model.annotations().len(),
        drawn,
        "the drawing is not undone"
    );
    let (_, key, _) = toast_action_parts(crate::editor::EditorToastAction::RestorePreset);
    assert_eq!(key, Some(UNDO_KEY));
}

/// Fix round 1 (review finding 2): in the editor a held ⌘Z still undoes
/// step after step, as at base; a held ⌘W still only arms Discard.
#[test]
fn a_held_cmd_z_repeats_but_a_held_cmd_w_never_discards() {
    let (mut app, id) = dirty_editor_window();
    let ev = |c: &str, repeat| {
        readshot_gpui::Event::Keyboard(readshot_gpui::keyboard::Event::KeyPressed {
            key: readshot_gpui::keyboard::Key::Character(c.into()),
            modifiers: command_modifiers(),
            text: None,
            repeat,
        })
    };
    let send = |app: &mut App, e| {
        if let Some(m) = editor_event_message(e, readshot_gpui::event::Status::Ignored, id) {
            let _ = update(app, m);
        }
    };
    let drawn = app.editor.as_ref().unwrap().model.annotations().len();
    send(&mut app, ev("z", false));
    send(&mut app, ev("z", true));
    send(&mut app, ev("z", true));
    assert_eq!(
        app.editor.as_ref().unwrap().model.annotations().len(),
        drawn - 3,
        "each repeat undid a step"
    );
    send(&mut app, ev("w", false));
    send(&mut app, ev("w", true));
    send(&mut app, ev("w", true));
    let ed = app.editor.as_ref().expect("a held ⌘W never discards");
    assert!(ed.discard_armed());
}
