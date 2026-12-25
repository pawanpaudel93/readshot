//! Whole-image encode, decode and thumbnail times and sizes.
//!
//! ```text
//! cargo run --release -p readshot-core --example perf_png -- [--runs N] [--only CASE] [--concurrent N] [PNG...]
//! ```
//!
//! One line per image and case: median ms, min ms, n, output bytes.
//! Without files it uses a synthetic UI-like image. Peak memory (Linux)
//! is the whole process's, so measure it with `--only`.

use std::hint::black_box;
use std::path::PathBuf;
use std::time::Instant;

use image::{Rgba, RgbaImage};
use readshot_core::history::{thumbnail_png, thumbnail_png_from_bytes};

struct Options {
    runs: usize,
    only: Option<String>,
    concurrent: usize,
}

fn synthetic() -> RgbaImage {
    RgbaImage::from_fn(3840, 2160, |x, y| {
        if y % 24 > 6 && y % 24 < 20 && (x * 7 + y / 24 * 13) % 31 < 12 {
            Rgba([(x % 200) as u8, 60, (y % 90) as u8, 255])
        } else {
            Rgba([250, 250, 252, 255])
        }
    })
}

/// Runs `work` on `concurrent` threads at once, `runs` times after one
/// warm-up. `work` returns the size of what it made.
fn case(o: &Options, image: &str, name: &str, work: impl Fn() -> usize + Sync) {
    if o.only.as_deref().is_some_and(|only| only != name) {
        return;
    }
    let mut ms = Vec::with_capacity(o.runs);
    let mut size = 0;
    for run in 0..=o.runs {
        let start = Instant::now();
        if o.concurrent == 1 {
            size = black_box(work());
        } else {
            std::thread::scope(|s| {
                for _ in 0..o.concurrent {
                    s.spawn(|| black_box(work()));
                }
            });
        }
        if run > 0 {
            ms.push(start.elapsed().as_secs_f64() * 1e3);
        }
    }
    ms.sort_by(f64::total_cmp);
    println!(
        "{image:<12} {name:<16} median {:>8.1} ms  min {:>8.1} ms  n {}  x{}  {size} bytes",
        ms[ms.len() / 2],
        ms[0],
        ms.len(),
        o.concurrent,
    );
}

fn main() {
    let mut o = Options {
        runs: 5,
        only: None,
        concurrent: 1,
    };
    let mut files: Vec<PathBuf> = Vec::new();
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        let mut value = || args.next().expect("a value");
        match arg.as_str() {
            "--runs" => o.runs = value().parse().expect("a number"),
            "--only" => o.only = Some(value()),
            "--concurrent" => o.concurrent = value().parse().expect("a number"),
            _ => files.push(arg.into()),
        }
    }
    let mut images: Vec<(String, RgbaImage)> = files
        .iter()
        .map(|f| {
            let name = f.file_stem().unwrap_or_default().to_string_lossy();
            (name.into(), image::open(f).expect("an image").to_rgba8())
        })
        .collect();
    if images.is_empty() {
        images.push(("synthetic".into(), synthetic()));
    }
    for (name, img) in &images {
        case(&o, name, "encode", || {
            readshot_core::encode_png(img).unwrap().len()
        });
        case(&o, name, "encode_fast", || {
            readshot_core::encode_png_fast(img).unwrap().len()
        });
        case(&o, name, "thumbnail", || thumbnail_png(img).unwrap().len());
        let png = readshot_core::encode_png_fast(img).unwrap();
        case(&o, name, "decode", || {
            let back = image::load_from_memory(&png).unwrap().to_rgba8();
            back.as_raw().len()
        });
        case(&o, name, "thumb_from_png", || {
            thumbnail_png_from_bytes(&png).unwrap().len()
        });
    }
    #[cfg(target_os = "linux")]
    if let Ok(status) = std::fs::read_to_string("/proc/self/status") {
        if let Some(line) = status.lines().find(|l| l.starts_with("VmHWM")) {
            println!("{line}");
        }
    }
}
