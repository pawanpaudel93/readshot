//! How long the History store takes, by step, on a generated history.
//!
//! ```text
//! cargo run --release -p readshot-core --example perf_history -- gen DIR 10000
//! cargo run --release -p readshot-core --example perf_history -- run DIR [CASE...]
//! ```
//!
//! `gen` writes N records in the store's own layout (1-5 KB of text each,
//! 60 % ASCII; every eighth is a finished redaction). `run` prints one
//! line per case: name, median ms, min ms, runs. It leaves the store as
//! it found it (what it saves, it deletes). `shrink DIR` drops all but the
//! newest 50 records. Cases: list, filter, save,
//! retention, update, text, delete, launch, mixed; all by default.

use std::fs;
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use chrono::{TimeZone, Utc};
use readshot_core::history::{record_matches_query, HistoryIndex, HistoryIndexEntry};
use readshot_core::text_lines::TextDocument;
use readshot_core::{CaptureRecord, FsHistoryStore, HistoryRetention, HistoryStore};

const RUNS: usize = 7;

/// A small deterministic generator (xorshift): the same history each time.
struct Rng(u64);

impl Rng {
    fn below(&mut self, n: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 % n as u64) as usize
    }
}

const WORDS: &[&str] = &[
    "Invoice",
    "total",
    "the",
    "Settings",
    "of",
    "account",
    "error:",
    "fn",
    "return",
    "Search",
    "and",
    "2,481.90",
    "Dashboard",
    "meeting",
    "to",
    "https://example.com/a",
    "Deploy",
    "in",
    "pull",
    "request",
    "Merge",
    "Terminal",
    "is",
    "cargo",
    "build",
    "Notes",
    "Friday",
    "client",
    "report",
    "Q3",
    "a",
    "Table",
    "column",
    "value",
];
const OTHER_WORDS: &[&str] = &["Größe", "café", "—", "日本語", "“quoted”", "İstanbul", "•"];

fn text(rng: &mut Rng) -> String {
    let len = 1024 + rng.below(4096);
    let ascii = rng.below(10) < 6;
    let mut out = String::with_capacity(len + 32);
    while out.len() < len {
        let word = if !ascii && rng.below(12) == 0 {
            OTHER_WORDS[rng.below(OTHER_WORDS.len())]
        } else {
            WORDS[rng.below(WORDS.len())]
        };
        out.push_str(word);
        out.push(if rng.below(9) == 0 { '\n' } else { ' ' });
    }
    out
}

fn png(side: u32) -> Vec<u8> {
    let img = image::RgbaImage::from_fn(side, side, |x, y| {
        image::Rgba([x as u8, y as u8, (x ^ y) as u8, 255])
    });
    readshot_core::encode_png(&img).expect("encode")
}

fn generate(root: &Path, n: usize) {
    let mut rng = Rng(0x9E37_79B9_7F4A_7C15);
    let (image, thumb) = (png(64), png(48));
    let newest = Utc.with_ymd_and_hms(2026, 6, 1, 12, 0, 0).unwrap();
    let mut records = Vec::with_capacity(n);
    for i in 0..n {
        let at = newest - chrono::Duration::minutes(47 * i as i64);
        let mut record = CaptureRecord::new(at, 2560, 1440, format!("display-{}", i % 2));
        record.ocr_text = Some(text(&mut rng));
        if i % 8 == 7 {
            record.redacted = true;
            record.redactions_complete = true;
        }
        let png_path = FsHistoryStore::png_path(&record);
        let json_path = FsHistoryStore::json_path(&record);
        fs::create_dir_all(root.join(&png_path).parent().unwrap()).unwrap();
        fs::write(root.join(&png_path), &image).unwrap();
        fs::write(root.join(FsHistoryStore::thumbnail_path(&record)), &thumb).unwrap();
        let json = serde_json::to_string_pretty(&record).unwrap();
        fs::write(root.join(&json_path), json).unwrap();
        records.push(HistoryIndexEntry {
            id: record.id,
            captured_at: at,
            png_path,
            json_path,
        });
    }
    // Saved oldest first.
    records.reverse();
    let index = HistoryIndex {
        schema_version: readshot_core::history::HISTORY_SCHEMA_VERSION,
        updated_at: Some(newest),
        records,
    };
    let json = serde_json::to_string_pretty(&index).unwrap();
    fs::write(
        root.join(readshot_core::history::HISTORY_INDEX_FILENAME),
        json,
    )
    .unwrap();
}

fn ms(d: Duration) -> f64 {
    d.as_secs_f64() * 1000.0
}

fn report(name: &str, mut times: Vec<Duration>) {
    times.sort();
    println!(
        "{name:<34} median {:>10.3} ms  min {:>10.3} ms  n={}",
        ms(times[times.len() / 2]),
        ms(times[0]),
        times.len()
    );
}

/// Median of [`RUNS`] runs after one warm-up.
fn bench<T>(name: &str, mut f: impl FnMut() -> T) {
    let _ = f();
    let times = (0..RUNS)
        .map(|_| {
            let t = Instant::now();
            let out = f();
            let took = t.elapsed();
            drop(std::hint::black_box(out));
            took
        })
        .collect();
    report(name, times);
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let (Some(mode), Some(root)) = (args.first(), args.get(1).map(Path::new)) else {
        eprintln!("usage: perf_history gen DIR N | run DIR [CASE...] | shrink DIR");
        std::process::exit(64);
    };
    if mode == "gen" {
        return generate(
            root,
            args.get(2).and_then(|n| n.parse().ok()).unwrap_or(1000),
        );
    }
    if mode == "shrink" {
        // Destructive: switching a long history to "last 50".
        let store = FsHistoryStore::new(root);
        let t = Instant::now();
        store
            .apply_retention(HistoryRetention::Last50, Utc::now())
            .unwrap();
        println!("retention down to 50: {:.1} ms", ms(t.elapsed()));
        assert_eq!(store.list().unwrap().len(), 50);
        return;
    }
    let wanted = |case: &str| args.len() < 3 || args[2..].iter().any(|a| a == case);
    let store = FsHistoryStore::new(root);
    let started = Instant::now();
    let records = store.list().unwrap();
    println!(
        "first list: {:.3} ms, {} records, {} MB of text",
        ms(started.elapsed()),
        records.len(),
        records
            .iter()
            .filter_map(|r| r.ocr_text.as_ref())
            .map(String::len)
            .sum::<usize>()
            >> 20
    );
    if wanted("list") {
        bench("list", || store.list().unwrap());
    }
    if wanted("launch") {
        bench("sweep staging files", || store.sweep_staging());
        bench("sweep withheld images", || store.sweep_withheld());
    }
    if wanted("filter") {
        for q in ["e", "invoice", "größe", "no such words"] {
            let mut hits = 0;
            bench(&format!("filter one pass {q:?}"), || {
                hits = records
                    .iter()
                    .filter(|r| record_matches_query(r, q))
                    .count();
            });
            println!("  {hits} hits");
        }
    }
    let png = png(256);
    let thumb = readshot_core::history::thumbnail_png_from_bytes(&png);
    let mut saved = Vec::new();
    if ["save", "retention", "update", "text", "delete"]
        .iter()
        .any(|c| wanted(c))
    {
        let (mut stage, mut commit) = (Vec::new(), Vec::new());
        for _ in 0..RUNS {
            let mut record = CaptureRecord::new(Utc::now(), 256, 256, "display-0");
            record.ocr_text = Some("a few words".into());
            let t = Instant::now();
            let staged = store.stage_image(&record, &png, thumb.as_deref()).unwrap();
            stage.push(t.elapsed());
            let t = Instant::now();
            store.commit_save(&record, staged).unwrap();
            commit.push(t.elapsed());
            saved.push(record);
        }
        report("save: stage (no lock)", stage);
        report("save: commit (index lock)", commit);
    }
    if wanted("retention") {
        bench("retention, nothing to drop", || {
            store
                .apply_retention(HistoryRetention::Unlimited, Utc::now())
                .unwrap();
        });
    }
    if wanted("update") {
        bench("update (sidecar)", || store.update(&saved[0]).unwrap());
    }
    if wanted("text") {
        let doc = TextDocument::from_plain("some recognized words");
        bench("record recognized text", || {
            store.record_recognized_text(&saved[0], &doc, true).unwrap();
        });
    }
    let mut times = Vec::new();
    for record in &saved {
        let t = Instant::now();
        store.delete(record.id).unwrap();
        times.push(t.elapsed());
    }
    if !times.is_empty() {
        report("delete one", times);
    }
    if wanted("mixed") {
        mixed(&store);
    }
    assert_eq!(store.list().unwrap().len(), records.len(), "left as found");
    // Linux only: the most memory the process held.
    let status = fs::read_to_string("/proc/self/status").unwrap_or_default();
    if let Some(peak) = status.lines().find(|l| l.starts_with("VmHWM")) {
        println!("{peak}");
    }
}

/// Three readers listing as fast as they can beside one writer saving and
/// deleting: how long each takes then.
fn mixed(store: &FsHistoryStore) {
    let png = png(64);
    let stop = AtomicBool::new(false);
    let lists = AtomicUsize::new(0);
    let mut writes = Vec::new();
    let started = Instant::now();
    std::thread::scope(|s| {
        for _ in 0..3 {
            s.spawn(|| {
                while !stop.load(Ordering::Relaxed) {
                    std::hint::black_box(store.list().unwrap());
                    lists.fetch_add(1, Ordering::Relaxed);
                }
            });
        }
        for _ in 0..RUNS {
            let record = CaptureRecord::new(Utc::now(), 64, 64, "display-0");
            let t = Instant::now();
            store.save(&record, &png).unwrap();
            writes.push(t.elapsed());
            store.delete(record.id).unwrap();
        }
        stop.store(true, Ordering::Relaxed);
    });
    let took = started.elapsed();
    report("save beside 3 listing threads", writes);
    let n = lists.load(Ordering::Relaxed).max(1);
    println!(
        "  lists meanwhile: {n}, {:.3} ms each",
        ms(took) * 3.0 / n as f64
    );
}
