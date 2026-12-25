//! Quick Copy Text on a capture that History also keeps: both recognize
//! the same pixels at once. Prints how long until the text is there.
//!
//! ```text
//! perf_recognise MODELS_DIR IMAGE...
//! ```

#[cfg(not(target_os = "linux"))]
fn main() {
    eprintln!("perf_recognise measures the Linux engine only");
}

#[cfg(target_os = "linux")]
fn main() {
    use readshot_app::coordinator::CaptureCoordinator;
    use readshot_ocr::OCRRequest;
    use std::sync::Arc;
    use std::time::Instant;

    const RUNS: usize = 5;
    let args: Vec<String> = std::env::args().skip(1).collect();
    let Some((models, images)) = args.split_first() else {
        eprintln!("usage: perf_recognise MODELS_DIR IMAGE...");
        std::process::exit(64);
    };
    let coord = CaptureCoordinator::new(
        Arc::from(readshot_capture::default_capturer()),
        Arc::new(readshot_ocr::linux::OcrsEngine::new(models.into())),
        Arc::from(readshot_app::permissions::default_provider()),
        None,
    );
    let rt = tokio::runtime::Runtime::new().unwrap();
    println!(
        "{:<44} {:>9} {:>9} {:>3}",
        "case", "median ms", "min ms", "n"
    );
    for path in images {
        let img = image::open(path).unwrap().to_rgba8();
        let name = std::path::Path::new(path).file_stem().unwrap();
        let mut ms: Vec<f64> = (0..=RUNS)
            .map(|_| {
                let ask = |image: image::RgbaImage| {
                    let coord = coord.clone();
                    let req = OCRRequest {
                        image: image.into(),
                        languages: Vec::new(),
                        use_language_correction: true,
                    };
                    async move { coord.recognise(req).await.unwrap() }
                };
                let (copy, history) = (ask(img.clone()), ask(img.clone()));
                let t = Instant::now();
                rt.block_on(async {
                    let history = tokio::spawn(history);
                    let text = tokio::spawn(copy).await.unwrap();
                    let ms = t.elapsed().as_secs_f64() * 1e3;
                    assert_eq!(text, history.await.unwrap());
                    ms
                })
            })
            .skip(1)
            .collect();
        ms.sort_by(f64::total_cmp);
        let case = format!("{} copy text + history", name.to_string_lossy());
        println!("{case:<44} {:>9.1} {:>9.1} {RUNS:>3}", ms[RUNS / 2], ms[0]);
    }
}
