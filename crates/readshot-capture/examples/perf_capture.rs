//! Time to cut a capture out of the display's image: the whole display
//! (what the overlay and a full-screen capture take) and a region.
//! Prints one line per case: name, median ms, min ms, runs.

use std::hint::black_box;
use std::time::Instant;

use image::RgbaImage;
use readshot_capture::crop_display_capture;
use readshot_core::geom::Rect;

const RUNS: usize = 15;

fn main() {
    println!(
        "{:<36} {:>9} {:>9} {:>3}",
        "case", "median ms", "min ms", "n"
    );
    for (name, w, h) in [("1920x1080", 1920u32, 1080u32), ("3840x2160", 3840, 2160)] {
        let full = RgbaImage::from_fn(w, h, |x, y| image::Rgba([x as u8, y as u8, 7, 255]));
        let (fw, fh) = (w as f32, h as f32);
        for (what, rect) in [
            ("whole display", Rect::from_xywh(0.0, 0.0, fw, fh).unwrap()),
            (
                "800x600 region",
                Rect::from_xywh(301.0, 203.0, 800.0, 600.0).unwrap(),
            ),
        ] {
            let mut ms: Vec<f64> = (0..=RUNS)
                .map(|_| {
                    let t = Instant::now();
                    let out = black_box(crop_display_capture(&full, fw, fh, rect, 1.0).unwrap());
                    let ms = t.elapsed().as_secs_f64() * 1e3;
                    assert_eq!(out.width(), rect.width() as u32);
                    ms
                })
                .skip(1)
                .collect();
            ms.sort_by(f64::total_cmp);
            let case = format!("{name} {what}");
            println!("{case:<36} {:>9.2} {:>9.2} {RUNS:>3}", ms[RUNS / 2], ms[0]);
        }
    }
}
