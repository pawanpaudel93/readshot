//! Manual benchmark of the pixel work: flatten, effects, Beautify,
//! document steps and scroll stitching. Prints one line per case (median
//! ms, min ms, runs, a hash of the output), so two builds can be compared
//! for speed and for identical pixels.
//!
//! ```bash
//! cargo run --release -p readshot-core --example perf_compose -- \
//!     [--only SUBSTRING] [--runs N] [--image PATH]... [--scroll PATH]
//! ```
//! Without `--image` it draws its own 3840 x 2160 test image.

use std::sync::Arc;
use std::time::Instant;

use image::{Rgba as Px, RgbaImage};
use readshot_core::beautify::{self, BeautifySettings, BuiltinPreset, CanvasSize};
use readshot_core::document::{Align, DocGeometry, FlipAxis, Join, Part, Transform, ORIGINAL_PART};
use readshot_core::scroll_stitch::{place_by_overlap, stitch_scrolling, StitchConfig};
use readshot_core::{
    render, Annotation, ArrowHeads, LinePath, LineStyle, MagnifierShape, PointLike, RectLike, Rgba,
    ShapeStyle, SpotlightShape, TextStyle,
};

struct Bench {
    only: Option<String>,
    runs: usize,
}

fn hash(img: &RgbaImage) -> u64 {
    let mut h = 0xcbf2_9ce4_8422_2325u64 ^ (u64::from(img.width()) << 32);
    for c in img.as_raw().chunks(8) {
        let mut b = [0u8; 8];
        b[..c.len()].copy_from_slice(c);
        h = (h ^ u64::from_le_bytes(b))
            .wrapping_mul(0x9e37_79b9_7f4a_7c15)
            .rotate_left(29);
    }
    h
}

impl Bench {
    fn run<T>(&self, name: &str, mut work: impl FnMut() -> T, digest: impl Fn(&T) -> u64) {
        if self.only.as_ref().is_some_and(|o| !name.contains(o)) {
            return;
        }
        let digest = digest(&work()); // the warm-up run
        let mut ms: Vec<f64> = (0..self.runs)
            .map(|_| {
                let t = Instant::now();
                let out = std::hint::black_box(work());
                let ms = t.elapsed().as_secs_f64() * 1e3;
                drop(out);
                ms
            })
            .collect();
        ms.sort_by(f64::total_cmp);
        println!(
            "{name:<44} median {:>9.2} ms  min {:>9.2} ms  n {}  out {digest:016x}",
            ms[ms.len() / 2],
            ms[0],
            ms.len()
        );
    }
}

/// Text-like rows on a page: detail that a blur or a stitch has to work on.
fn synthetic(w: u32, h: u32) -> RgbaImage {
    let mut img = RgbaImage::from_pixel(w, h, Px([250, 250, 248, 255]));
    let mut seed = 0x2545_f491u32;
    for y in (0..h).filter(|y| y % 24 < 12) {
        for x in 0..w {
            if x % 7 == 0 {
                seed ^= seed << 13;
                seed ^= seed >> 17;
                seed ^= seed << 5;
            }
            if seed & 3 == 0 {
                img.put_pixel(x, y, Px([seed as u8, (seed >> 8) as u8, 60, 255]));
            }
        }
    }
    img
}

/// `img` repeated to about `w` x `h`.
fn tiled(img: &RgbaImage, w: u32, h: u32) -> RgbaImage {
    let mut out = RgbaImage::new(w, h);
    let mut y = 0;
    while y < h {
        let mut x = 0;
        while x < w {
            image::imageops::replace(&mut out, img, x.into(), y.into());
            x += img.width();
        }
        y += img.height();
    }
    out
}

const RED: Rgba = Rgba::new(0.9, 0.1, 0.1, 1.0);

fn rect_annotation(rect: RectLike) -> Annotation {
    Annotation::Rectangle {
        rect,
        color: RED,
        line_width: 4.0,
        style: ShapeStyle::default(),
    }
}

/// What a marked-up bug report holds: shapes, arrows, text, a pin, a
/// highlighter stroke, a small blur and a small pixelate.
fn typical() -> Vec<Annotation> {
    let p = PointLike::new;
    vec![
        rect_annotation(RectLike::new(300.0, 200.0, 700.0, 300.0)),
        Annotation::Arrow {
            a: p(1400.0, 900.0),
            b: p(1000.0, 520.0),
            color: RED,
            line_width: 6.0,
            style: LineStyle {
                path: LinePath::Straight,
                heads: ArrowHeads::End,
                dashed: false,
            },
        },
        Annotation::Text {
            content: "This button does nothing\nsince the last release".into(),
            origin: p(1420.0, 940.0),
            color: RED,
            size: 36.0,
            style: TextStyle {
                bold: true,
                pill: true,
            },
            font_family: String::new(),
        },
        Annotation::Highlighter {
            points: vec![p(320.0, 700.0), p(900.0, 700.0)],
            color: Rgba::new(1.0, 0.9, 0.1, 0.4),
            line_width: 24.0,
        },
        Annotation::NumberedPin {
            origin: p(280.0, 180.0),
            number: 1,
            color: RED,
        },
        blur(RectLike::new(1200.0, 1200.0, 400.0, 60.0), 12.0),
        pixelate(RectLike::new(1200.0, 1300.0, 400.0, 60.0), 12.0),
    ]
}

fn blur(rect: RectLike, radius: f32) -> Annotation {
    Annotation::Blur { rect, radius }
}

fn pixelate(rect: RectLike, block_size: f32) -> Annotation {
    Annotation::Pixelate { rect, block_size }
}

fn render_cases(b: &Bench, name: &str, img: &RgbaImage) {
    let (w, h) = (img.width() as f32, img.height() as f32);
    let full = RectLike::new(0.0, 0.0, w, h);
    let small = RectLike::new(500.0, 400.0, 400.0, 60.0);
    let mid = PointLike::new(w / 2.0, h / 2.0);
    let one = |what: &str, a: Annotation| {
        let model = [a];
        b.run(
            &format!("{name} render {what}"),
            || render(img, &model),
            hash,
        );
    };
    b.run(&format!("{name} render nothing"), || render(img, &[]), hash);
    b.run(
        &format!("{name} render typical set"),
        || render(img, &typical()),
        hash,
    );
    one("rectangle", rect_annotation(small));
    one("blur small r12", blur(small, 12.0));
    one("blur full r4", blur(full, 4.0));
    one("blur full r24", blur(full, 24.0));
    one("blur full r64", blur(full, 64.0));
    one("blur full r200", blur(full, 200.0));
    one("pixelate small b12", pixelate(small, 12.0));
    one("pixelate full b12", pixelate(full, 12.0));
    one(
        "spotlight",
        Annotation::Spotlight {
            rect: RectLike::new(w * 0.3, h * 0.3, w * 0.3, h * 0.3),
            shape: SpotlightShape::Ellipse,
            dim: 0.6,
        },
    );
    one(
        "magnifier",
        Annotation::Magnifier {
            source: mid,
            radius: 40.0,
            bubble: PointLike::new(mid.x + 300.0, mid.y - 200.0),
            zoom: 3.0,
            shape: MagnifierShape::Circle,
            color: RED,
        },
    );
    one(
        "crop to 1/4",
        Annotation::Crop {
            rect: RectLike::new(w * 0.25, h * 0.25, w * 0.5, h * 0.5),
        },
    );
}

fn beautify_cases(b: &Bench, name: &str, img: &RgbaImage) {
    let run = |what: &str, s: BeautifySettings| {
        b.run(
            &format!("{name} beautify {what}"),
            || beautify::render(img, &s).expect("fits"),
            hash,
        );
    };
    run("soft (shadow)", BuiltinPreset::Soft.settings());
    run("minimal", BuiltinPreset::Minimal.settings());
    run("transparent", BuiltinPreset::Transparent.settings());
    run(
        "soft social",
        BeautifySettings {
            canvas: CanvasSize::Social,
            ..BuiltinPreset::Soft.settings()
        },
    );
}

fn document_cases(b: &Bench, name: &str, img: &Arc<RgbaImage>) {
    let doc = DocGeometry::original(Arc::clone(img));
    let run =
        |what: &str, g: DocGeometry| b.run(&format!("{name} {what}"), || g.compose(), |i| hash(i));
    run("rotate 90", doc.rotated(true));
    run("rotate 180", doc.rotated(true).rotated(true));
    run("rotate 270", doc.rotated(false));
    run("flip horizontal", doc.flipped(FlipAxis::Horizontal));
    run("flip vertical", doc.flipped(FlipAxis::Vertical));
    let scale = |s: f32| doc.with_transform(Transform::default().scaled(s, s));
    run("resize to 50 %", scale(0.5));
    run("resize to 73 %", scale(0.73));
    if u64::from(img.width()) * u64::from(img.height()) < 40_000_000 {
        run("resize to 150 %", scale(1.5));
    }
    run(
        "combine two",
        doc.with_layout(20, Align::Center).with_part(Part {
            id: ORIGINAL_PART + 1,
            image: Arc::clone(img),
            join: Join::Below,
        }),
    );
}

/// A viewport scrolled down `page` by uneven steps, with a fixed header.
fn scroll_frames(page: &RgbaImage, w: u32, h: u32) -> Vec<RgbaImage> {
    let header = 80.min(h / 8);
    let steps = [137, 260, 94, 311, 188, 402, 75, 233];
    let mut frames = Vec::new();
    let mut y = 0;
    for step in steps.iter().cycle() {
        if y + h > page.height() || frames.len() == 40 {
            break;
        }
        let mut f = image::imageops::crop_imm(page, 0, y, w, h).to_image();
        for hy in 0..header {
            for x in 0..w {
                f.put_pixel(x, hy, Px([40, 44, 52, 255]));
            }
        }
        frames.push(f);
        y += step;
    }
    frames
}

fn scroll_cases(b: &Bench, page: &RgbaImage) {
    let sizes = [(1200, 900), (page.width().min(2880), 1800)];
    for (w, h) in sizes {
        let frames = scroll_frames(page, w.min(page.width()), h);
        let name = format!("scroll {}x{h}", w.min(page.width()));
        b.run(
            &format!("{name} stitch {} frames", frames.len()),
            || stitch_scrolling(&frames, StitchConfig::default()).expect("stitches"),
            hash,
        );
        let config = StitchConfig::default();
        b.run(
            &format!("{name} place one"),
            || place_by_overlap(&frames[0], &frames[1], &config),
            |dy| u64::from(dy.unwrap_or(u32::MAX)),
        );
    }
}

fn main() {
    let mut args = std::env::args().skip(1);
    let mut b = Bench {
        only: None,
        runs: 7,
    };
    let (mut images, mut page) = (Vec::new(), None);
    let load = |p: Option<String>| {
        let p = std::path::PathBuf::from(p.expect("a path follows"));
        let img = image::open(&p).expect("a readable image").to_rgba8();
        let name = p.file_stem().unwrap_or_default().to_string_lossy();
        (name.into_owned(), img)
    };
    while let Some(a) = args.next() {
        match a.as_str() {
            "--only" => b.only = args.next(),
            "--runs" => b.runs = args.next().and_then(|n| n.parse().ok()).unwrap_or(7),
            "--image" => images.push(load(args.next())),
            "--scroll" => page = Some(load(args.next()).1),
            "--huge" => {
                let img = synthetic(3840, 2160);
                images.push(("96mp".into(), tiled(&img, 12_000, 8_000)));
            }
            other => panic!("unknown argument {other}"),
        }
    }
    if images.is_empty() && page.is_none() {
        images.push(("synthetic-4k".into(), synthetic(3840, 2160)));
        page = Some(synthetic(2880, 12_000));
    }
    for (name, img) in images {
        render_cases(&b, &name, &img);
        beautify_cases(&b, &name, &img);
        document_cases(&b, &name, &Arc::new(img));
    }
    if let Some(page) = page {
        scroll_cases(&b, &page);
    }
}
