//! End-to-end smoke test for the macOS Apple Vision OCR engine.
//!
//! Skipped unless the project is built with `--features integration`.
//! Apple Vision runs on-device with no permission prompt, but it is
//! still an OS-resident engine whose behaviour depends on the host
//! macOS runtime, so default workspace tests use fakes and the nightly
//! integration job enables this file explicitly.
//!
//! The fixture is generated programmatically by Readshot's own
//! annotation renderer (no committed binary blob). The test asserts a
//! substring match rather than exact equality because Vision's output
//! varies slightly with macOS minor versions and font rendering nuances.

#![cfg(all(target_os = "macos", feature = "integration"))]

use image::{Rgba, RgbaImage};
use readshot_core::{render, Annotation, PointLike, RectLike, Rgba as CoreRgba};
use readshot_ocr::{macos::AppleVisionEngine, OCREngine, OCRRequest};

fn render_test_image(text: &str) -> RgbaImage {
    // White background gives Vision the best contrast against black
    // text. 512×128 at 48pt fits "Hello, Readshot" comfortably with
    // padding.
    let width = 512u32;
    let height = 128u32;
    let mut base = RgbaImage::new(width, height);
    for px in base.pixels_mut() {
        *px = Rgba([255, 255, 255, 255]);
    }

    let model = vec![
        // Stroked rect just to make sure Vision isn't fooled into
        // recognising decorative shapes as text.
        Annotation::Rectangle {
            rect: RectLike::new(8.0, 8.0, (width - 16) as f32, (height - 16) as f32),
            color: CoreRgba::new(0.85, 0.85, 0.85, 1.0),
            line_width: 1.0,
            style: Default::default(),
        },
        Annotation::Text {
            content: text.to_string(),
            origin: PointLike::new(24.0, 80.0),
            color: CoreRgba::OPAQUE_BLACK,
            font_family: "system-ui".to_string(),
            size: 48.0,
            style: Default::default(),
        },
    ];
    render(&base, &model)
}

#[tokio::test]
async fn supported_languages_includes_english() {
    let engine = AppleVisionEngine::new();
    let langs = engine.supported_languages();
    assert!(
        !langs.is_empty(),
        "expected Vision to report at least one supported language"
    );
    assert!(
        langs.iter().any(|l| l.starts_with("en")),
        "expected an English variant in supported languages, got: {langs:?}"
    );
}

#[tokio::test]
async fn recognises_rendered_text() {
    let img = render_test_image("Hello, Readshot");
    let engine = AppleVisionEngine::new();
    let result = engine
        .recognise(OCRRequest {
            image: img.into(),
            languages: vec!["en-US".to_string()],
            use_language_correction: true,
        })
        .await
        .expect("Vision recognise should succeed on white-on-black input");

    let recognised = result.text.to_lowercase();
    assert!(
        recognised.contains("hello") || recognised.contains("readshot"),
        "expected recognised text to mention `hello` or `readshot`, got: {:?}",
        result.text,
    );
    assert!(
        result.average_confidence > 0.0,
        "expected positive confidence, got {}",
        result.average_confidence,
    );
}

#[tokio::test]
async fn recognises_rendered_text_with_automatic_language_detection() {
    let img = render_test_image("Hello, Readshot");
    let engine = AppleVisionEngine::new();
    let result = engine
        .recognise(OCRRequest {
            image: img.into(),
            languages: Vec::new(),
            use_language_correction: true,
        })
        .await
        .expect("Vision recognise should succeed with automatic language detection");

    let recognised = result.text.to_lowercase();
    assert!(
        recognised.contains("hello") || recognised.contains("readshot"),
        "expected recognised text to mention `hello` or `readshot`, got: {:?}",
        result.text,
    );
}

#[tokio::test]
async fn empty_white_image_returns_empty_text_not_error() {
    // No text must be a *successful* result, not an
    // error, so the MCP server can return `{ text: "" }` to agents.
    let mut blank = RgbaImage::new(64, 64);
    for px in blank.pixels_mut() {
        *px = Rgba([255, 255, 255, 255]);
    }
    let engine = AppleVisionEngine::new();
    let result = engine
        .recognise(OCRRequest {
            image: blank.into(),
            languages: vec!["en-US".to_string()],
            use_language_correction: false,
        })
        .await
        .expect("recognise on a blank image should not error");
    assert!(
        result.text.is_empty(),
        "expected empty text on blank input, got: {:?}",
        result.text
    );
}

#[tokio::test]
async fn reports_word_boxes_inside_the_line() {
    let img = render_test_image("Hello Readshot");
    let engine = AppleVisionEngine::new();
    let result = engine
        .recognise(OCRRequest {
            image: img.into(),
            languages: vec!["en-US".to_string()],
            use_language_correction: true,
        })
        .await
        .expect("Vision recognise should succeed");
    let line = result.lines.first().expect("one line");
    assert!(line.words.len() >= 2, "{line:?}");
    for pair in line.words.windows(2) {
        assert!(pair[0].end <= pair[1].start, "{line:?}");
        assert!(pair[0].x < pair[1].x, "{line:?}");
    }
    for w in &line.words {
        assert!(
            w.x >= line.x - 0.01 && w.x + w.w <= line.x + line.w + 0.01,
            "{line:?}"
        );
    }
}
