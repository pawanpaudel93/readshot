//! PNG encoding helpers shared by GUI, CLI, MCP, OCR, and history.
//!
//! Screenshots are usually fully opaque. Encoding those bytes as RGB
//! instead of RGBA keeps output lossless while avoiding a redundant
//! alpha channel. [`encode`] picks the row filter that suits the picture:
//! flat UI and text compress best unfiltered (repeats stay repeats),
//! photos and gradients with adaptive filtering.

use std::borrow::Cow;
use std::io::Write;
use std::path::Path;

use image::codecs::png::{CompressionType, FilterType, PngEncoder};
use image::{ColorType, ImageEncoder, ImageResult, RgbaImage};

/// Deflate levels per filter choice. Unfiltered UI content gains next to
/// nothing past 6; filtered (photographic) content still does at 7, and
/// past that a level costs far more time than the 1-2 % it saves.
const LEVEL_UNFILTERED: u8 = 6;
const LEVEL_ADAPTIVE: u8 = 7;
const LEVEL_SAMPLE: u8 = 2;

pub fn encode(img: &RgbaImage) -> ImageResult<Vec<u8>> {
    let pixels = Pixels::of(img);
    let (filter, level) = if unfiltered_is_smaller(&pixels)? {
        (FilterType::NoFilter, LEVEL_UNFILTERED)
    } else {
        (FilterType::Adaptive, LEVEL_ADAPTIVE)
    };
    encode_with(&pixels, CompressionType::Level(level), filter)
}

/// Fast-compression encode for in-memory handoffs (e.g. feeding the
/// bytes straight into Apple Vision) where the PNG is decoded
/// immediately and never hits disk: compression ratio is irrelevant
/// there, while the encode CPU sits directly on hotkey latency.
pub fn encode_fast(img: &RgbaImage) -> ImageResult<Vec<u8>> {
    encode_with(
        &Pixels::of(img),
        CompressionType::Fast,
        FilterType::Adaptive,
    )
}

pub fn write<W: Write>(img: &RgbaImage, mut writer: W) -> ImageResult<()> {
    writer.write_all(&encode(img)?)?;
    Ok(())
}

pub fn save(img: &RgbaImage, path: &Path) -> ImageResult<()> {
    std::fs::write(path, encode(img)?)?;
    Ok(())
}

/// The bytes a PNG stores for an image: RGB when it is opaque, else RGBA.
struct Pixels<'a> {
    bytes: Cow<'a, [u8]>,
    width: u32,
    height: u32,
    color: ColorType,
}

impl<'a> Pixels<'a> {
    fn of(img: &'a RgbaImage) -> Self {
        let (bytes, color) = if is_opaque(img) {
            let mut rgb = Vec::with_capacity(img.width() as usize * img.height() as usize * 3);
            for pixel in img.pixels() {
                rgb.extend_from_slice(&pixel.0[..3]);
            }
            (Cow::Owned(rgb), ColorType::Rgb8)
        } else {
            (Cow::Borrowed(img.as_raw().as_slice()), ColorType::Rgba8)
        };
        Self {
            bytes,
            width: img.width(),
            height: img.height(),
            color,
        }
    }

    /// `rows` rows from row `top` on, as an image of their own.
    fn band(&self, top: u32, rows: u32) -> Pixels<'_> {
        let stride = self.width as usize * usize::from(self.color.bytes_per_pixel());
        let start = top as usize * stride;
        Pixels {
            bytes: Cow::Borrowed(&self.bytes[start..start + rows as usize * stride]),
            height: rows,
            color: self.color,
            width: self.width,
        }
    }
}

fn encode_with(
    pixels: &Pixels<'_>,
    compression: CompressionType,
    filter: FilterType,
) -> ImageResult<Vec<u8>> {
    let mut out = Vec::with_capacity(pixels.bytes.len());
    PngEncoder::new_with_quality(&mut out, compression, filter).write_image(
        &pixels.bytes,
        pixels.width,
        pixels.height,
        pixels.color.into(),
    )?;
    Ok(out)
}

/// Whether bands spread over the image come out smaller unfiltered than
/// with adaptive filtering. A band is tall enough for lines of text to
/// repeat in it, which is what unfiltered rows gain from.
fn unfiltered_is_smaller(pixels: &Pixels<'_>) -> ImageResult<bool> {
    const BANDS: u32 = 4;
    if pixels.width == 0 || pixels.height == 0 {
        return Ok(false);
    }
    let slot = pixels.height.div_ceil(BANDS);
    let rows = (slot / 12).max(48).min(slot);
    let (mut unfiltered, mut adaptive) = (0, 0);
    for top in (0..pixels.height).step_by(slot as usize) {
        let band = pixels.band(top, rows.min(pixels.height - top));
        let sample = CompressionType::Level(LEVEL_SAMPLE);
        unfiltered += encode_with(&band, sample, FilterType::NoFilter)?.len();
        adaptive += encode_with(&band, sample, FilterType::Adaptive)?.len();
    }
    Ok(unfiltered < adaptive)
}

fn is_opaque(img: &RgbaImage) -> bool {
    // A block's alphas are combined without a branch per pixel, which the
    // compiler turns into vector code.
    img.as_raw().chunks(4096).all(|block| {
        let alphas = block.as_chunks::<4>().0.iter().map(|p| p[3]);
        alphas.fold(u8::MAX, |all, a| all & a) == u8::MAX
    })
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
            (text, LEVEL_ADAPTIVE, FilterType::Adaptive),
            (gradient, LEVEL_UNFILTERED, FilterType::NoFilter),
        ] {
            let png = encode(&img).unwrap();
            assert_eq!(image::load_from_memory(&png).unwrap().to_rgba8(), img);
            let other = encode_with(
                &Pixels::of(&img),
                CompressionType::Level(other_level),
                other_filter,
            );
            let other = other.unwrap().len();
            assert!(
                png.len() < other,
                "{} vs {other} {other_filter:?}",
                png.len()
            );
        }
    }
}
