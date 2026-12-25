//! Measures the GUI from outside: runs the real app and drives it with
//! `xdotool` on an X11 display, then prints how many messages it handled,
//! how many views it built and how much CPU its main thread used.
//!
//! ```text
//! XDG_DATA_HOME=/tmp/p/data XDG_CONFIG_HOME=/tmp/p/config XDG_RUNTIME_DIR=/tmp/p/run \
//!   xvfb-run -a -s '-screen 0 1920x1080x24' dbus-run-session -- \
//!   cargo run --release -p readshot-app --example perf_gui -- all 50 image.png
//! ```
//!
//! Arguments: scenarios (comma separated: `idle,overlay,history,editor`, or
//! `all`), how many History records to seed, and the image to open.
//! With `PERF_SHOTS=dir` it also writes a screenshot of each step.
//!
//! It refuses to run unless `XDG_DATA_HOME` is set, so it never writes into
//! a real History.

#[cfg(target_os = "linux")]
fn main() {
    bench::main();
}

#[cfg(not(target_os = "linux"))]
fn main() {
    eprintln!("perf_gui drives an X11 display and only runs on Linux");
}

#[cfg(target_os = "linux")]
mod bench {
    use std::io::Write;
    use std::process::{Command, Stdio};
    use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
    use std::sync::{Arc, Mutex};
    use std::time::{Duration, Instant};

    use readshot_app::app::{App, CaptureMsg, EditorMsg, HistoryMsg, Message, WindowKind};
    use readshot_app::runtime;
    use readshot_core::{CaptureRecord, FsHistoryStore, HistoryStore};
    use readshot_gpui::futures::channel::mpsc;
    use readshot_gpui::Task;
    use readshot_ui::editor::ToolState;

    #[derive(Default)]
    struct Stats {
        messages: AtomicU64,
        views: AtomicU64,
        view_ns: AtomicU64,
        /// When each window was built for the first time.
        first_view: Mutex<Vec<(WindowKind, readshot_gpui::window::Id, Instant)>>,
    }

    /// CPU time the main thread has used, in nanoseconds.
    fn main_cpu() -> u64 {
        let pid = std::process::id();
        std::fs::read_to_string(format!("/proc/self/task/{pid}/schedstat"))
            .ok()
            .and_then(|s| s.split(' ').next()?.parse().ok())
            .unwrap_or(0)
    }

    fn memory_mb(key: &str) -> u64 {
        std::fs::read_to_string("/proc/self/status")
            .unwrap_or_default()
            .lines()
            .find_map(|l| l.strip_prefix(key)?.split_whitespace().next()?.parse().ok())
            .map_or(0, |kb: u64| kb / 1024)
    }

    struct Driver {
        stats: Arc<Stats>,
        send: mpsc::UnboundedSender<Message>,
        shots: Option<std::path::PathBuf>,
    }

    impl Driver {
        fn send(&self, m: Message) {
            self.send.unbounded_send(m).expect("the app is running");
        }

        /// Runs `f` and prints what it cost the app.
        fn measure(&self, name: &str, events: u32, f: impl FnOnce()) {
            let s = &self.stats;
            let read = || {
                (
                    s.messages.load(Relaxed),
                    s.views.load(Relaxed),
                    s.view_ns.load(Relaxed),
                    main_cpu(),
                )
            };
            let (at, a) = (Instant::now(), read());
            f();
            let (took, b) = (at.elapsed().as_secs_f64(), read());
            let views = b.1 - a.1;
            let cpu = (b.3 - a.3) as f64 / 1e6;
            println!(
                "{name:<24} events={events:<4} msgs={:<5} views={views:<5} main_cpu={cpu:>8.1} ms \
                 ({:>5.1} ms/s) per_view={:>6.2} ms build={:>6.0} us/view",
                b.0 - a.0,
                cpu / took,
                cpu / views.max(1) as f64,
                (b.2 - a.2) as f64 / 1e3 / views.max(1) as f64,
            );
        }

        fn shot(&self, name: &str) {
            let Some(dir) = &self.shots else { return };
            std::thread::sleep(Duration::from_millis(500));
            let _ = Command::new("import")
                .args(["-window", "root"])
                .arg(dir.join(format!("{name}.png")))
                .status();
        }

        fn wait_for(&self, kind: WindowKind) -> Option<Instant> {
            for _ in 0..5000 {
                let seen = self.stats.first_view.lock().unwrap();
                if let Some((_, _, at)) = seen.iter().find(|(k, ..)| *k == kind) {
                    return Some(*at);
                }
                drop(seen);
                std::thread::sleep(Duration::from_millis(2));
            }
            println!("{kind:?} never opened");
            None
        }

        fn forget(&self, kind: WindowKind) {
            let mut seen = self.stats.first_view.lock().unwrap();
            seen.retain(|(k, ..)| *k != kind);
        }
    }

    fn xdo(script: &str) {
        let mut child = Command::new("xdotool")
            .arg("-")
            .stdin(Stdio::piped())
            .spawn()
            .expect("xdotool is installed");
        child
            .stdin
            .take()
            .expect("piped")
            .write_all(script.as_bytes())
            .expect("xdotool reads its script");
        child.wait().expect("xdotool ends");
    }

    /// Moves the pointer along `path`, one step each 8 ms.
    fn moves(n: u32, path: impl Fn(f32) -> (i32, i32)) -> String {
        (0..n)
            .map(|i| {
                let (x, y) = path(i as f32 / n as f32);
                format!("mousemove {x} {y} sleep 0.008\n")
            })
            .collect()
    }

    /// The window's place on screen as `(x, y, w, h)`.
    fn place(title: &str) -> (i32, i32, i32, i32) {
        let out = Command::new("xdotool")
            .args(["search", "--name", title, "getwindowgeometry", "--shell"])
            .output()
            .expect("xdotool is installed");
        let text = String::from_utf8_lossy(&out.stdout).into_owned();
        let of = |key: &str| {
            text.lines()
                .filter_map(|l| l.strip_prefix(key)?.strip_prefix('=')?.parse().ok())
                .next_back()
                .unwrap_or(0)
        };
        (of("X"), of("Y"), of("WIDTH"), of("HEIGHT"))
    }

    const SECOND: Duration = Duration::from_secs(1);

    fn idle(d: &Driver, name: &str) {
        std::thread::sleep(2 * SECOND);
        d.measure(name, 0, || std::thread::sleep(4 * SECOND));
    }

    fn overlay(d: &Driver) {
        let mut waits = Vec::new();
        for i in 0..11 {
            d.forget(WindowKind::Overlay);
            // Not in step with any timer.
            std::thread::sleep(Duration::from_millis(700 + 37 * i));
            let pressed = Instant::now();
            xdo("key ctrl+shift+x\n");
            let Some(shown) = d.wait_for(WindowKind::Overlay) else {
                return;
            };
            waits.push(shown.saturating_duration_since(pressed).as_secs_f64() * 1e3);
            std::thread::sleep(Duration::from_millis(300));
            if i < 10 {
                d.send(Message::Capture(CaptureMsg::OverlayCancelled));
            }
        }
        waits.remove(0);
        waits.sort_by(f64::total_cmp);
        println!(
            "hotkey_to_overlay        median={:.0} ms min={:.0} ms max={:.0} ms n={}",
            waits[waits.len() / 2],
            waits[0],
            waits[waits.len() - 1],
            waits.len()
        );
        d.measure("overlay_mouse_move", 300, || {
            xdo(&moves(300, |t| {
                (200 + (t * 1200.0) as i32, 300 + (t * 500.0) as i32)
            }));
        });
        d.measure("overlay_drag", 300, || {
            let path = moves(300, |t| {
                (300 + (t * 1000.0) as i32, 300 + (t * 500.0) as i32)
            });
            xdo(&format!("mousemove 300 300 mousedown 1\n{path}mouseup 1\n"));
        });
        d.shot("overlay_selected");
        d.send(Message::Capture(CaptureMsg::OverlayCancelled));
        std::thread::sleep(SECOND);
    }

    fn history(d: &Driver, records: usize) {
        let asked = Instant::now();
        d.send(Message::History(HistoryMsg::OpenRequested));
        if let Some(at) = d.wait_for(WindowKind::History) {
            println!(
                "history_open             {:.0} ms",
                (at - asked).as_secs_f64() * 1e3
            );
        }
        std::thread::sleep(3 * SECOND);
        d.shot("history_top");
        for _ in 0..(records / 50).min(9) {
            d.send(Message::History(HistoryMsg::ShowMore));
        }
        idle(d, "history_idle");
        let (x, y, _, h) = place("History$");
        let list = (x + 150, y + h / 2);
        d.measure("history_scroll", 200, || {
            let down = "mousedown 5 mouseup 5 sleep 0.008\n".repeat(100);
            let up = "mousedown 4 mouseup 4 sleep 0.008\n".repeat(100);
            xdo(&format!("mousemove {} {}\n{down}{up}", list.0, list.1));
        });
        d.measure("history_hover", 200, || {
            xdo(&moves(200, |t| (list.0 + (t * 600.0) as i32, list.1)));
        });
        d.send(Message::History(HistoryMsg::SearchChanged(
            "the quick".into(),
        )));
        d.shot("history_search");
        d.measure("history_search_scroll", 100, || {
            let down = "mousedown 5 mouseup 5 sleep 0.008\n".repeat(100);
            xdo(&format!("mousemove {} {}\n{down}", list.0, list.1));
        });
        d.shot("history_scrolled");
        // Few records match, so all of each other one is searched.
        d.send(Message::History(HistoryMsg::SearchChanged(String::new())));
        std::thread::sleep(SECOND);
        let query = "number 1";
        d.measure("history_type", query.len() as u32, || {
            for end in 1..=query.len() {
                d.send(Message::History(HistoryMsg::SearchChanged(
                    query[..end].into(),
                )));
                std::thread::sleep(Duration::from_millis(100));
            }
        });
        std::thread::sleep(SECOND);
        d.measure("history_rare_scroll", 200, || {
            let down = "mousedown 5 mouseup 5 sleep 0.008\n".repeat(100);
            let up = "mousedown 4 mouseup 4 sleep 0.008\n".repeat(100);
            xdo(&format!("mousemove {} {}\n{down}{up}", list.0, list.1));
        });
        d.send(Message::History(HistoryMsg::SearchChanged(String::new())));
    }

    fn editor(d: &Driver, id: readshot_core::Uuid) {
        d.send(Message::History(HistoryMsg::OpenRequested));
        d.wait_for(WindowKind::History);
        std::thread::sleep(2 * SECOND);
        let asked = Instant::now();
        d.send(Message::History(HistoryMsg::OpenInEditor(id)));
        if let Some(at) = d.wait_for(WindowKind::Editor) {
            println!(
                "editor_open              {:.0} ms",
                (at - asked).as_secs_f64() * 1e3
            );
        }
        std::thread::sleep(3 * SECOND);
        let memory = || {
            println!(
                "memory                   rss={} MB peak={} MB",
                memory_mb("VmRSS:"),
                memory_mb("VmHWM:")
            );
        };
        memory();
        d.shot("editor");
        idle(d, "editor_idle");
        let (x, y, w, h) = place("Editor$");
        let (cx, cy) = (x + w / 2, y + h / 2);
        let tool = |t| {
            d.send(Message::Editor(EditorMsg::Toolbar(
                readshot_ui::ToolbarMessage::SelectTool(t),
            )));
            // The canvas uses the tool of the last frame drawn, and a huge
            // image is still being redrawn from the step before.
            std::thread::sleep(3 * SECOND);
        };
        d.measure("editor_hover", 300, || {
            xdo(&moves(300, |t| (cx - 300 + (t * 600.0) as i32, cy - 40)));
        });
        d.measure("editor_hover_toolbar", 300, || {
            xdo(&moves(300, |t| (cx - 300 + (t * 600.0) as i32, y + 74)));
        });
        tool(ToolState::Rectangle);
        d.measure("editor_drag_rect", 300, || {
            let (l, t) = (cx - 200, cy - 100);
            let path = moves(300, |k| (l + (k * 400.0) as i32, t + (k * 200.0) as i32));
            xdo(&format!("mousemove {l} {t} mousedown 1\n{path}mouseup 1\n"));
        });
        d.shot("editor_rect");
        tool(ToolState::Pen);
        let spiral = |t: f32| {
            let (r, a) = (20.0 + 150.0 * t, t * 60.0);
            (cx + (r * a.cos()) as i32, cy + (r * a.sin()) as i32)
        };
        let (fx, fy) = spiral(0.0);
        xdo(&format!("mousemove {fx} {fy} mousedown 1\n"));
        d.measure("editor_pen_first_300", 300, || {
            xdo(&moves(300, |t| spiral(t * 0.1)));
        });
        xdo(&moves(2400, |t| spiral(0.1 + t * 0.8)).replace("0.008", "0.004"));
        d.shot("editor_pen_live");
        d.measure("editor_pen_last_300", 300, || {
            xdo(&moves(300, |t| spiral(0.9 + t * 0.1)));
        });
        xdo("mouseup 1\n");
        std::thread::sleep(SECOND);
        d.shot("editor_pen_done");
        idle(d, "editor_idle_annotated");
        memory();
    }

    /// Fills an empty History; the last record is `image` itself.
    fn seed(root: &std::path::Path, records: usize, image: &[u8]) -> readshot_core::Uuid {
        let store = FsHistoryStore::new(root);
        let size = image::load_from_memory(image)
            .expect("a picture")
            .into_rgba8();
        // Long ago, so ages read the same in two runs being compared.
        let start = chrono::Utc::now() - chrono::Duration::days(400);
        let small = image::RgbaImage::from_fn(320, 200, |x, y| {
            image::Rgba([(x / 2) as u8, y as u8, 120, 255])
        });
        let mut png = std::io::Cursor::new(Vec::new());
        small
            .write_to(&mut png, image::ImageFormat::Png)
            .expect("encodes");
        let text = "The quick brown fox jumps over the lazy dog. ".repeat(20);
        for i in 0..records {
            let at = start + chrono::Duration::minutes(i as i64);
            let mut r = CaptureRecord::new(at, 320, 200, "0");
            r.ocr_text = Some(format!("Capture number {i}\n{text}"));
            store.save(&r, png.get_ref()).expect("saves");
        }
        let at = start + chrono::Duration::days(1);
        let mut r = CaptureRecord::new(at, size.width(), size.height(), "0");
        r.ocr_text = Some("The big one".into());
        store.save(&r, image).expect("saves");
        r.id
    }

    pub fn main() {
        let began = Instant::now();
        assert!(
            std::env::var_os("XDG_DATA_HOME").is_some(),
            "set XDG_DATA_HOME (and XDG_CONFIG_HOME) to a scratch folder"
        );
        // Tests' switch: seeding thousands of records would wait for the disk.
        readshot_core::skip_fsync_in_this_process();
        let args: Vec<String> = std::env::args().skip(1).collect();
        let which = args.first().cloned().unwrap_or_else(|| "all".into());
        let records: usize = args.get(1).and_then(|n| n.parse().ok()).unwrap_or(50);
        let image = args.get(2).map_or_else(
            || {
                let i = image::RgbaImage::from_fn(3840, 2160, |x, y| {
                    image::Rgba([(x / 16) as u8, (y / 9) as u8, (x ^ y) as u8, 255])
                });
                let mut png = std::io::Cursor::new(Vec::new());
                i.write_to(&mut png, image::ImageFormat::Png)
                    .expect("encodes");
                png.into_inner()
            },
            |p| std::fs::read(p).expect("the image can be read"),
        );
        let wants = move |s: &str| which == "all" || which.split(',').any(|w| w == s);
        let root = runtime::default_history_root().expect("a data folder");
        let big = seed(&root, records, &image);
        drop(image);
        println!(
            "seeded {records} records in {:.1} s",
            began.elapsed().as_secs_f64()
        );

        let stats = Arc::new(Stats::default());
        let (tx, rx) = mpsc::unbounded();
        let driver = Driver {
            stats: stats.clone(),
            send: tx,
            shots: std::env::var_os("PERF_SHOTS").map(Into::into),
        };
        let boot = Instant::now();
        std::thread::spawn(move || {
            if let Some(at) = driver.wait_for(WindowKind::Welcome) {
                println!(
                    "start_to_first_view      {:.0} ms",
                    (at - boot).as_secs_f64() * 1e3
                );
            }
            if wants("idle") {
                driver.shot("welcome");
                idle(&driver, "welcome_idle");
            }
            if wants("overlay") {
                overlay(&driver);
            }
            if wants("history") {
                history(&driver, records);
            }
            if wants("editor") {
                editor(&driver, big);
            }
            std::process::exit(0);
        });

        let (updated, viewed) = (stats.clone(), stats);
        readshot_gpui::daemon(
            move || {
                let (app, first) = runtime::start();
                println!(
                    "start_fn_done            {:.0} ms",
                    boot.elapsed().as_secs_f64() * 1e3
                );
                (app, Task::batch([first, Task::stream(rx)]))
            },
            move |app: &mut App, m| {
                updated.messages.fetch_add(1, Relaxed);
                runtime::update(app, m)
            },
            move |app: &App, id| {
                let at = Instant::now();
                let view = runtime::view(app, id);
                let took = at.elapsed().as_nanos() as u64;
                viewed.view_ns.fetch_add(took, Relaxed);
                viewed.views.fetch_add(1, Relaxed);
                if let Some(kind) = app.windows.kind(id) {
                    let mut seen = viewed.first_view.lock().unwrap();
                    if !seen.iter().any(|(_, w, _)| *w == id) {
                        seen.push((kind, id, Instant::now()));
                    }
                }
                view
            },
        )
        .title(runtime::title)
        .subscription(runtime::subscription)
        .theme(runtime::theme)
        .style(runtime::style)
        .font(
            readshot_core::render::FONT_FAMILY,
            readshot_core::render::FONT_DATA,
        )
        .run()
        .expect("the app runs");
    }
}
