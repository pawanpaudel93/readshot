//! Readshot binary — composition root.
//!
//! This file is intentionally thin: it constructs the per-OS
//! services, builds an `App`, and hands control to the GUI daemon.
//! All testable logic lives under `lib.rs`.
//!
//! The full readshot-gpui runtime wiring (multi-window overlay spawning,
//! tray-icon thread, global-hotkey subscription, URL scheme handler)
//! is the next bit of work that lands once the GUI is exercised on
//! a real display. Until then the binary entry point is a small
//! placeholder that initialises tracing and reports its build status
//! — useful for verifying the crate links and runs through to a
//! controlled exit.

// Unsafe is only for platform FFI, and each block says why it is
// sound (AGENTS.md, "Things to avoid").
#![deny(clippy::undocumented_unsafe_blocks)]

use std::sync::Arc;

use clap::Parser;
use readshot_capture::default_capturer;
use readshot_ocr::default_engine;

use readshot_app::cli::{exit_code, parse_internal_interactive_command, Cli};
use readshot_app::runtime;
use readshot_app::url_scheme;

fn main() -> readshot_gpui::Result {
    // Emoji stamps rasterize through CoreText on macOS; every
    // path that may render a stamp gets the rasterizer. Elsewhere they
    // come from an emoji font file, found on first use.
    #[cfg(target_os = "macos")]
    {
        readshot_core::stamp::set_emoji_rasterizer(readshot_app::emoji_macos::rasterize_emoji);
    }

    // Phase D (argv path): if the binary is invoked with a
    // `readshot://...` URL as the first argument (e.g. `open
    // readshot://new` on macOS or a desktop-handler invocation on
    // Linux), parse it now and pass the result to the runtime so
    // start() can dispatch the corresponding action on boot.
    let argv: Vec<String> = std::env::args().collect();
    match parse_internal_interactive_command(&argv) {
        Ok(Some((output, show_cursor))) => {
            init_cli_logging();
            let _ = std::fs::remove_file(&output);
            runtime::set_cli_interactive_request(runtime::CliInteractiveRequest {
                output: output.clone(),
                hide_cursor: !show_cursor,
            });
            let finish = move || {
                if !output.exists() || output.metadata().map(|m| m.len()).unwrap_or(0) == 0 {
                    // 64 for a cancel, 77 for missing permission, 71 for any
                    // other failure; the parent CLI exits with the same.
                    std::process::exit(runtime::cli_interactive_exit_code());
                }
            };
            let ended = readshot_gpui::daemon(runtime::start, runtime::update, runtime::view)
                .title(runtime::title)
                .subscription(runtime::subscription)
                .theme(runtime::theme)
                .style(runtime::style)
                .font(
                    readshot_core::render::FONT_FAMILY,
                    readshot_core::render::FONT_DATA,
                )
                .on_exit(finish)
                .run();
            if let Err(e) = ended {
                eprintln!("readshot: {e}");
                std::process::exit(readshot_app::cli::INTERACTIVE_CHILD_FAILED);
            }
            return Ok(());
        }
        Ok(None) => {}
        Err(err) => {
            eprintln!("readshot: {err}");
            std::process::exit(exit_code(&err));
        }
    }
    let url_arg = argv
        .get(1)
        .filter(|a| a.starts_with("readshot://"))
        .cloned();
    // The login LaunchAgent starts us with this marker (see
    // `startup::launch_agent_plist`). It tells the runtime to settle
    // into the menu bar silently instead of popping the ready window
    // on every boot. It's a GUI launch, never a subcommand.
    let launched_at_login = argv.iter().any(|a| a == "--launched-at-login");
    // Parse CLI second. If argv[1] is a readshot:// URL or this is a
    // login launch, skip clap so the GUI path takes over after logging
    // is ready. Any subcommand routes to the headless surface and exits
    // with a stable status code.
    let cli = if url_arg.is_some() || launched_at_login {
        // Skip clap for the URL / login-marker argv — clap would reject it.
        Cli { command: None }
    } else {
        Cli::parse()
    };

    if cli.command.is_some() {
        init_cli_logging();
        let capturer = Arc::from(default_capturer());
        let ocr = Arc::from(default_engine());
        let rt = tokio::runtime::Runtime::new().expect("tokio runtime");
        let mut stdout = std::io::stdout().lock();
        let result = rt.block_on(cli.run(capturer, ocr, &mut stdout));
        if let Err(err) = result {
            tracing::warn!(
                target: readshot_core::log::cat::CLI,
                exit_code = exit_code(&err),
                "cli command failed"
            );
            eprintln!("readshot: {err}");
            std::process::exit(exit_code(&err));
        }
        return Ok(());
    }

    init_app_logging();
    // One copy per user on Windows and Linux (macOS never starts a
    // second one). A second launch leaves the first a request and exits 0.
    #[cfg(not(target_os = "macos"))]
    let _instance = match claim_single_instance(url_arg.as_deref(), launched_at_login) {
        Some(guard) => guard,
        None => return Ok(()),
    };
    if launched_at_login {
        runtime::set_launched_at_login();
    }
    if let Some(arg) = url_arg.as_deref() {
        match url_scheme::parse(arg) {
            Ok(action) => runtime::set_initial_url_action(action),
            Err(e) => eprintln!("readshot: ignoring URL `{arg}`: {e}"),
        }
    }

    // The GUI only (headless commands and --help never draw a stamp):
    // build the five-emoji cache once, off the UI thread, so the first
    // emoji stamp in the editor doesn't load a 10-25 MB emoji font
    // (NotoColorEmoji / Segoe UI Emoji) or rasterize mid-frame.
    std::thread::spawn(readshot_core::stamp::prewarm_emoji);

    tracing::info!(
        target: readshot_core::log::LOG_TARGET,
        "readshot {version} starting GUI daemon",
        version = env!("CARGO_PKG_VERSION"),
    );

    let ended = readshot_gpui::daemon(runtime::start, runtime::update, runtime::view)
        .title(runtime::title)
        .subscription(runtime::subscription)
        .theme(runtime::theme)
        // The style hook is what makes overlay windows see-through:
        // `Style::background_color` fills the window behind its widgets,
        // so a transparent one lets the desktop show through. See
        // `runtime::style`.
        .style(runtime::style)
        // Text without a font of its own is the system's: SF Pro on
        // macOS, Segoe UI on Windows, the platform sans on Linux. The
        // bundled JetBrains Mono is reserved for annotations, code
        // blocks, and measurement badges.
        .font(
            readshot_core::render::FONT_FAMILY,
            readshot_core::render::FONT_DATA,
        )
        // Links that come later go to `url_events`' own handler.
        .on_open_url(|url| {
            if let Err(e) = readshot_app::url_events::deliver_url_string(url) {
                tracing::warn!(target: readshot_core::log::cat::URL, "ignoring a launch URL: {e}");
            }
        })
        .run();
    if let Err(e) = ended {
        eprintln!("readshot: {e}");
        std::process::exit(1);
    }
    Ok(())
}

/// `None` when another copy is running (it was left a request to show
/// itself or open the URL, except for a login launch, which must stay
/// silent). Any failure to take the lock just runs without one.
#[cfg(not(target_os = "macos"))]
fn claim_single_instance(
    url_arg: Option<&str>,
    launched_at_login: bool,
) -> Option<Option<readshot_app::single_instance::InstanceGuard>> {
    use readshot_app::single_instance::{acquire, lock_dir, Instance, WakeRequest};
    let request = match url_arg {
        Some(url) => Some(WakeRequest::Url(url.to_string())),
        None if launched_at_login => None,
        None => Some(WakeRequest::Reopen),
    };
    let Some(dir) = lock_dir() else {
        return Some(None);
    };
    match acquire(&dir, request.as_ref()) {
        Ok(Instance::Primary(guard)) => {
            readshot_app::single_instance::register(&guard);
            Some(Some(guard))
        }
        Ok(Instance::Secondary) => {
            tracing::info!(
                target: readshot_core::log::cat::APP,
                "Readshot is already running; left it a request and exiting"
            );
            None
        }
        Err(e) => {
            tracing::warn!(
                target: readshot_core::log::cat::APP,
                "single-instance lock unavailable, continuing without it: {e}"
            );
            Some(None)
        }
    }
}

/// Initialise tracing. We always log to stderr, and additionally to
/// `readshot.log` in the platform data folder
/// (`~/Library/Application Support/np.com.pawanpaudel.Readshot/` on
/// macOS, `ProjectDirs::data_local_dir` elsewhere) — Launch Services-launched apps lose stderr to
/// `/dev/null`, so the file fallback is what makes triage possible
/// when the user double-clicks the bundle from Finder.
fn init_app_logging() {
    init_logging(true, saved_debug_logging());
}

/// The Settings "Verbose debug logging" toggle. Read straight from the
/// preferences file because logging starts before the runtime loads
/// preferences; any read/parse problem just means "off".
fn saved_debug_logging() -> bool {
    runtime::default_preferences_path()
        .and_then(|p| readshot_core::Preferences::load(&p).ok())
        .is_some_and(|prefs| prefs.debug_logging)
}

/// Initialise quiet logging for headless CLI invocations. CLI output
/// should stay script-friendly: data goes to stdout, errors go to
/// stderr, and routine tracing stays in the log file when available.
fn init_cli_logging() {
    init_logging(false, false);
}

fn init_logging(log_to_stderr: bool, debug: bool) {
    use tracing_subscriber::fmt;
    use tracing_subscriber::layer::SubscriberExt;
    use tracing_subscriber::util::SubscriberInitExt;
    use tracing_subscriber::EnvFilter;

    // RUST_LOG still wins; otherwise the saved preference picks the level.
    let default_level = if debug { "debug" } else { "info" };
    let filter =
        || EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new(default_level));

    let stderr_layer =
        log_to_stderr.then(|| fmt::layer().with_writer(std::io::stderr).with_target(true));

    let log_path = directories::ProjectDirs::from("np.com", "pawanpaudel", "Readshot")
        .map(|d| d.data_local_dir().join("readshot.log"))
        .or_else(|| std::env::temp_dir().join("readshot.log").into());

    let file_appender = log_path.as_ref().and_then(|p| {
        if let Some(parent) = p.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(p)
            .ok()
    });

    if let Some(file) = file_appender {
        let file_layer = fmt::layer()
            .with_writer(std::sync::Mutex::new(file))
            .with_ansi(false)
            .with_target(true);
        tracing_subscriber::registry()
            .with(filter())
            .with(stderr_layer)
            .with(file_layer)
            .init();
    } else {
        tracing_subscriber::registry()
            .with(filter())
            .with(stderr_layer)
            .init();
    }
}
