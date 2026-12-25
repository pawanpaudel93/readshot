//! Timings of the Linux engine: model load, each recognition stage, warm
//! and concurrent recognitions through [`OcrsEngine`].
//!
//! ```text
//! perf_ocr MODELS_DIR stages|engine|concurrent|cold IMAGE...
//! ```
//!
//! Prints one line per case: name, median ms, min ms, runs. Text goes to
//! `$PERF_OCR_TEXT_DIR/<image>.txt` when that is set, to compare builds.

#[cfg(not(target_os = "linux"))]
fn main() {
    eprintln!("perf_ocr measures the Linux engine only");
}

#[cfg(target_os = "linux")]
fn main() {
    linux::main();
}

#[cfg(target_os = "linux")]
mod linux {
    use std::path::{Path, PathBuf};
    use std::sync::Arc;
    use std::time::Instant;

    use image::RgbaImage;
    use readshot_ocr::linux::OcrsEngine;
    use readshot_ocr::{OCREngine, OCRRequest};

    const RUNS: usize = 5;

    fn report(name: &str, mut ms: Vec<f64>) {
        ms.sort_by(f64::total_cmp);
        println!(
            "{name:<44} {:>9.1} {:>9.1} {:>3}",
            ms[ms.len() / 2],
            ms[0],
            ms.len()
        );
    }

    fn time<T>(f: impl FnOnce() -> T) -> (T, f64) {
        let t = Instant::now();
        let out = f();
        (out, t.elapsed().as_secs_f64() * 1e3)
    }

    /// Text-like bars, for a run without image files.
    fn synthetic() -> RgbaImage {
        RgbaImage::from_fn(1920, 1080, |x, y| {
            let ink = y % 30 < 14 && x % 90 < 70 && (x * 7 + y * 3) % 11 < 5;
            image::Rgba(if ink {
                [20, 20, 20, 255]
            } else {
                [250, 250, 250, 255]
            })
        })
    }

    fn images(paths: &[String]) -> Vec<(String, RgbaImage)> {
        if paths.is_empty() {
            return vec![("synthetic".into(), synthetic())];
        }
        paths
            .iter()
            .map(|p| {
                let name = Path::new(p).file_stem().unwrap().to_string_lossy();
                (name.into_owned(), image::open(p).unwrap().to_rgba8())
            })
            .collect()
    }

    fn request(img: &RgbaImage) -> OCRRequest {
        OCRRequest {
            image: img.clone().into(),
            languages: Vec::new(),
            use_language_correction: true,
        }
    }

    fn save_text(name: &str, text: &str) {
        if let Some(dir) = std::env::var_os("PERF_OCR_TEXT_DIR") {
            std::fs::write(PathBuf::from(dir).join(format!("{name}.txt")), text).unwrap();
        }
    }

    fn stages(models: &Path, images: &[(String, RgbaImage)]) {
        let load = |f: &str| rten::Model::load_file(models.join(f)).unwrap();
        let (mut det, mut rec) = (Vec::new(), Vec::new());
        for _ in 0..RUNS {
            det.push(time(|| load("text-detection.rten")).1);
            rec.push(time(|| load("text-recognition.rten")).1);
        }
        report("load detection model", det);
        report("load recognition model", rec);
        let engine = ocrs::OcrEngine::new(ocrs::OcrEngineParams {
            detection_model: Some(load("text-detection.rten")),
            recognition_model: Some(load("text-recognition.rten")),
            ..Default::default()
        })
        .unwrap();
        for (name, img) in images {
            let mut t: [Vec<f64>; 4] = Default::default();
            let mut counts = (0, 0);
            for run in 0..=RUNS {
                let source = ocrs::ImageSource::from_bytes(img.as_raw(), img.dimensions()).unwrap();
                let (input, prepare) = time(|| engine.prepare_input(source).unwrap());
                let (words, detect) = time(|| engine.detect_words(&input).unwrap());
                let (lines, find) = time(|| engine.find_text_lines(&input, &words));
                let (_, recognize) = time(|| engine.recognize_text(&input, &lines).unwrap());
                counts = (words.len(), lines.len());
                if run > 0 {
                    for (v, ms) in t.iter_mut().zip([prepare, detect, find, recognize]) {
                        v.push(ms);
                    }
                }
            }
            println!("# {name}: {} words, {} lines", counts.0, counts.1);
            for (stage, v) in ["prepare", "detect", "find lines", "recognize"]
                .iter()
                .zip(t)
            {
                report(&format!("{name} {stage}"), v);
            }
        }
    }

    pub fn main() {
        let args: Vec<String> = std::env::args().skip(1).collect();
        let (Some(models), Some(mode)) = (args.first(), args.get(1)) else {
            eprintln!("usage: perf_ocr MODELS_DIR stages|engine|concurrent|cold IMAGE...");
            std::process::exit(64);
        };
        let models = PathBuf::from(models);
        let images = images(&args[2..]);
        println!(
            "{:<44} {:>9} {:>9} {:>3}",
            "case", "median ms", "min ms", "n"
        );
        let rt = tokio::runtime::Runtime::new().unwrap();
        match mode.as_str() {
            "stages" => stages(&models, &images),
            // The first recognition of a fresh engine, model load included.
            "cold" => {
                for (name, img) in &images {
                    let ms = (0..RUNS)
                        .map(|_| {
                            let engine = OcrsEngine::new(models.clone());
                            let req = request(img);
                            time(|| rt.block_on(engine.recognise(req)).unwrap()).1
                        })
                        .collect();
                    report(&format!("{name} cold"), ms);
                }
            }
            "engine" => {
                let engine = OcrsEngine::new(models);
                for (name, img) in &images {
                    let mut ms = Vec::new();
                    for run in 0..=RUNS {
                        let req = request(img);
                        let (r, t) = time(|| rt.block_on(engine.recognise(req)).unwrap());
                        if run == 0 {
                            save_text(name, &r.text);
                        } else {
                            ms.push(t);
                        }
                    }
                    report(&format!("{name} warm"), ms);
                }
            }
            "concurrent" => {
                let engine = Arc::new(OcrsEngine::new(models));
                for (name, img) in &images {
                    for k in [1usize, 2, 4] {
                        let mut ms = Vec::new();
                        for run in 0..=RUNS {
                            let reqs: Vec<_> = (0..k).map(|_| request(img)).collect();
                            let (_, t) = time(|| {
                                rt.block_on(async {
                                    let jobs: Vec<_> = reqs
                                        .into_iter()
                                        .map(|r| {
                                            let e = Arc::clone(&engine);
                                            tokio::spawn(async move { e.recognise(r).await })
                                        })
                                        .collect();
                                    for j in jobs {
                                        j.await.unwrap().unwrap();
                                    }
                                })
                            });
                            if run > 0 {
                                ms.push(t);
                            }
                        }
                        report(&format!("{name} {k} at once"), ms);
                    }
                }
            }
            other => {
                eprintln!("unknown mode {other}");
                std::process::exit(64);
            }
        }
    }
}
