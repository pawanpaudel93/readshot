//! Timings of the text passes after recognition: layout, the redaction
//! finder and masking, on synthetic positioned pages: 60 and 150 lines (a
//! screen), 1,000 and 10,000 (a very long scroll capture). Prints one line per case: name, median ms, min ms, runs.

use std::hint::black_box;
use std::time::Instant;

use readshot_core::geom::RectLike;
use readshot_core::ocr_layout::{RecognizedLine, WordBox};
use readshot_core::redact::{redaction_annotation, scan, RedactStyle};
use readshot_core::scrub::{hidden_spans, masked_layout_text};
use readshot_core::text_lines::{layout_text, TextDocument};
use readshot_core::Annotation;

const RUNS: usize = 5;

fn bench<T>(name: &str, mut f: impl FnMut() -> T) {
    black_box(f());
    let mut ms: Vec<f64> = (0..RUNS)
        .map(|_| {
            let t = Instant::now();
            black_box(f());
            t.elapsed().as_secs_f64() * 1e3
        })
        .collect();
    ms.sort_by(f64::total_cmp);
    println!(
        "{name:<44} {:>10.3} {:>10.3} {RUNS:>3}",
        ms[RUNS / 2],
        ms[0]
    );
}

/// `n` rows of eight-word lines; with `columns` 2, two prose columns
/// (which the layout emits one after the other).
fn page(n: usize, columns: usize) -> Vec<RecognizedLine> {
    let h = 1.0 / n as f32;
    let mut out = Vec::new();
    for row in 0..n {
        for col in 0..columns {
            let x0 = 0.05 + 0.5 * col as f32;
            let mut text = String::new();
            let mut words = Vec::new();
            let mut at = 0;
            for w in 0..8 {
                let word = match w {
                    3 if row % 20 == 0 => format!("user{row}@example.com"),
                    _ => format!("w{}x{}", (row * 31 + w * 7 + col) % 997, (row + w) % 13),
                };
                if w > 0 {
                    text.push(' ');
                    at += 1;
                }
                let len = word.chars().count();
                words.push(WordBox {
                    start: at,
                    end: at + len,
                    x: x0 + 0.04 * w as f32,
                    y: h * row as f32 + h * 0.1,
                    w: 0.035,
                    h: h * 0.8,
                });
                text.push_str(&word);
                at += len;
            }
            out.push(RecognizedLine {
                text,
                x: x0,
                y: h * row as f32 + h * 0.1,
                w: 0.315,
                h: h * 0.8,
                words,
            });
        }
    }
    out
}

fn cover(x: f32, y: f32, w: f32, h: f32) -> Annotation {
    redaction_annotation(RectLike::new(x, y, w, h), RedactStyle::Solid)
}

fn main() {
    println!(
        "{:<44} {:>10} {:>10} {:>3}",
        "case", "median ms", "min ms", "n"
    );
    for n in [60usize, 150, 1_000, 10_000] {
        for columns in [1usize, 2] {
            let lines = page(n, columns);
            let (w, h) = (2000u32, 30 * n as u32);
            let name = |what: &str| format!("{n} lines x{columns} {what}");
            bench(&name("layout_text"), || layout_text("", &lines));
            let doc = TextDocument::from_recognized(&lines, w, h);
            bench(&name("redact scan"), || scan(&doc));
            let one = [cover(100.0, 0.0, 60.0, 25.0)];
            let three = [5, 25, 45].map(|r| cover(330.0, 30.0 * r as f32, 60.0, 25.0));
            let block = [cover(100.0, 300.0, 700.0, 300.0)];
            let bars: Vec<Annotation> = (0..n)
                .step_by(20)
                .map(|r| cover(330.0, 30.0 * r as f32, 60.0, 25.0))
                .collect();
            let all = [cover(0.0, 0.0, w as f32, h as f32)];
            for (what, hide) in [
                ("mask, one word covered", &one[..]),
                ("mask, three words covered", &three[..]),
                ("mask, ten-line block covered", &block[..]),
                ("mask, every 20th line covered", &bars[..]),
                ("mask, whole page covered", &all[..]),
            ] {
                let spans = hidden_spans(&doc, hide).unwrap();
                // Quadratic cases on the largest page would take minutes.
                if n * columns >= 10_000 && spans.len() > 10_000 && std::env::args().len() < 2 {
                    println!("{:<44} skipped (pass any argument to run it)", name(what));
                    continue;
                }
                bench(&name(&format!("{what}: spans")), || {
                    hidden_spans(&doc, hide)
                });
                bench(&name(what), || masked_layout_text(&doc, &spans));
            }
        }
    }
}
