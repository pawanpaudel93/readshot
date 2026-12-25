//! PNG encoding helpers shared by GUI, CLI, MCP, OCR, and history.
//!
//! Screenshots are usually fully opaque. Encoding those bytes as RGB
//! instead of RGBA keeps output lossless while avoiding a redundant
//! alpha channel. [`encode`] makes the files people keep: small, and
//! compressed on a few threads (`png_strips`).

use std::io::Write;
use std::path::Path;

use image::codecs::png::{CompressionType, FilterType, PngEncoder};
use image::{ColorType, ImageEncoder, ImageResult, RgbaImage};

pub fn encode(img: &RgbaImage) -> ImageResult<Vec<u8>> {
    if img.width() == 0 || img.height() == 0 {
        // For the encoder's own error: a PNG can't be empty.
        return encode_fast(img);
    }
    Ok(crate::png_strips::encode(img, is_opaque(img))?)
}

/// Fast-compression encode for in-memory handoffs (e.g. feeding the
/// bytes straight into Apple Vision) where the PNG is decoded
/// immediately and never hits disk: compression ratio is irrelevant
/// there, while the encode CPU sits directly on hotkey latency.
pub fn encode_fast(img: &RgbaImage) -> ImageResult<Vec<u8>> {
    let (width, height) = img.dimensions();
    let mut out = Vec::with_capacity(width as usize * height as usize * 4);
    let encoder =
        PngEncoder::new_with_quality(&mut out, CompressionType::Fast, FilterType::Adaptive);
    if is_opaque(img) {
        let mut rgb = Vec::with_capacity(width as usize * height as usize * 3);
        for pixel in img.pixels() {
            rgb.extend_from_slice(&pixel.0[..3]);
        }
        encoder.write_image(&rgb, width, height, ColorType::Rgb8.into())?;
    } else {
        encoder.write_image(img.as_raw(), width, height, ColorType::Rgba8.into())?;
    }
    Ok(out)
}

pub fn write<W: Write>(img: &RgbaImage, mut writer: W) -> ImageResult<()> {
    writer.write_all(&encode(img)?)?;
    Ok(())
}

pub fn save(img: &RgbaImage, path: &Path) -> ImageResult<()> {
    std::fs::write(path, encode(img)?)?;
    Ok(())
}

/// In blocks, so an image with a transparent corner is known early.
fn is_opaque(img: &RgbaImage) -> bool {
    img.as_raw().chunks(4096).all(crate::render::is_opaque)
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::Rgba;

    fn png_color_type(bytes: &[u8]) -> u8 {
        bytes[25]
    }

    #[test]
    fn opaque_screenshots_encode_as_rgb_png() {
        let img = RgbaImage::from_pixel(4, 4, image::Rgba([20, 30, 40, 255]));

        let png = encode(&img).unwrap();

        assert_eq!(&png[..8], b"\x89PNG\r\n\x1a\n");
        assert_eq!(png_color_type(&png), 2);
        assert_eq!(image::load_from_memory(&png).unwrap().to_rgba8(), img);
    }

    #[test]
    fn transparent_images_keep_rgba_png() {
        let img = RgbaImage::from_pixel(4, 4, image::Rgba([20, 30, 40, 128]));

        let png = encode(&img).unwrap();

        assert_eq!(png_color_type(&png), 6);
        assert_eq!(image::load_from_memory(&png).unwrap().to_rgba8(), img);
    }

    #[test]
    fn opaque_png_is_smaller_than_default_rgba_encoder_for_ui_content() {
        let img = RgbaImage::from_fn(256, 128, |x, y| {
            let stripe = if (x / 16 + y / 16) % 2 == 0 { 220 } else { 245 };
            image::Rgba([stripe, stripe, 255, 255])
        });
        let mut default = Vec::new();
        img.write_to(
            &mut std::io::Cursor::new(&mut default),
            image::ImageFormat::Png,
        )
        .unwrap();

        let optimised = encode(&img).unwrap();

        assert!(optimised.len() < default.len());
    }

    /// Text-like content is kept unfiltered and a gradient filtered,
    /// whichever comes out smaller, and both read back unchanged.
    #[test]
    fn encode_picks_the_smaller_filter_for_the_content() {
        let hash = |a: u32, b: u32| (a * 31 + b * 57 + 7).wrapping_mul(2_654_435_761) >> 16;
        let text = RgbaImage::from_fn(640, 480, |x, y| {
            let glyph = hash(x / 9, y / 18) % 40;
            // Antialiased strokes: every glyph pixel its own shade.
            let shade = |c: u32| (hash(glyph, x % 9 + y % 18 * 9 + c * 200) % 256) as u8;
            let ink = y % 18 < 12 && x % 9 < 7;
            Rgba(if ink {
                [shade(0), shade(1), shade(2), 255]
            } else {
                [250, 251, 252, 255]
            })
        });
        let gradient = RgbaImage::from_fn(640, 480, |x, y| {
            Rgba([(x / 3) as u8, (y / 2) as u8, ((x + y) / 5) as u8, 255])
        });
        for (img, other_level, other_filter) in [
            (text, 7, FilterType::Adaptive),
            (gradient, 6, FilterType::NoFilter),
        ] {
            let png = encode(&img).unwrap();
            assert_eq!(image::load_from_memory(&png).unwrap().to_rgba8(), img);
            let mut other = Vec::new();
            img.write_with_encoder(PngEncoder::new_with_quality(
                &mut other,
                CompressionType::Level(other_level),
                other_filter,
            ))
            .unwrap();
            let other = other.len();
            assert!(
                png.len() < other,
                "{} vs {other} {other_filter:?}",
                png.len()
            );
        }
    }
}
