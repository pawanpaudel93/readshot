//! Resizing and cropping with the exact output of the `image` crate, for
//! big images.
//!
//! The `image` crate filters the whole image vertically into an f32 copy
//! (four times the image's bytes), then walks that copy column by column.
//! Here each output row is filtered vertically and then horizontally on
//! its own, in one row-sized buffer: the same float operations in the
//! same order, so the same bytes, with rows that vectorise, stay in cache
//! and can be shared out between threads.

use std::ops::Range;

use image::RgbaImage;

use crate::par::for_row_bands;

/// For every output position, the input range it averages and the
/// weights of that range.
struct Taps {
    spans: Vec<(usize, Range<usize>)>,
    weights: Vec<f32>,
}

impl Taps {
    /// `image`'s own arithmetic for a filter of support 1.
    fn new(len: u32, new_len: u32) -> Self {
        let ratio = len as f32 / new_len as f32;
        let sratio = if ratio < 1.0 { 1.0 } else { ratio };
        let mut spans = Vec::with_capacity(new_len as usize);
        let mut weights = Vec::new();
        for out in 0..new_len {
            let input = (out as f32 + 0.5) * ratio;
            let left = ((input - sratio).floor() as i64).clamp(0, i64::from(len) - 1);
            let right = ((input + sratio).ceil() as i64).clamp(left + 1, i64::from(len));
            let input = input - 0.5;
            let first = weights.len();
            let mut sum = 0.0;
            for i in left as u32..right as u32 {
                let x = ((i as f32 - input) / sratio).abs();
                let w = if x < 1.0 { 1.0 - x } else { 0.0 };
                weights.push(w);
                sum += w;
            }
            for w in &mut weights[first..] {
                *w /= sum;
            }
            // A zero weight adds nothing: drop those at either end.
            let mut start = left as usize;
            while weights.len() > first + 1 && weights[weights.len() - 1] == 0.0 {
                weights.pop();
            }
            let zeros = weights[first..].iter().take_while(|w| **w == 0.0).count();
            let zeros = zeros.min(weights.len() - first - 1);
            weights.drain(first..first + zeros);
            start += zeros;
            spans.push((start, first..weights.len()));
        }
        Self { spans, weights }
    }

    fn at(&self, out: usize) -> (usize, &[f32]) {
        let (start, weights) = &self.spans[out];
        (*start, &self.weights[weights.clone()])
    }
}

/// `v` (0..=255) rounded half away from zero, like `f32::round`, in
/// operations that vectorise without SSE4.1.
fn to_u8(v: f32) -> u8 {
    let v = v.clamp(0.0, 255.0);
    let whole = v as i32;
    (whole + i32::from(v - whole as f32 >= 0.5)) as u8
}

/// `img` resized to `width` × `height`: the bytes of
/// `image::imageops::resize(img, width, height, FilterType::Triangle)`.
pub fn resize_triangle(img: &RgbaImage, width: u32, height: u32) -> RgbaImage {
    resize_rows_triangle(img, 0..img.height(), width, height)
}

/// [`resize_triangle`] of only the `rows` of `img` (clipped to it), as if
/// they were cropped out first.
pub fn resize_rows_triangle(
    img: &RgbaImage,
    rows: Range<u32>,
    width: u32,
    height: u32,
) -> RgbaImage {
    let mut out = RgbaImage::new(width, height);
    let row_bytes = img.width() as usize * 4;
    let (y0, y1) = (rows.start.min(img.height()), rows.end.min(img.height()));
    if row_bytes == 0 || y0 >= y1 || width == 0 || height == 0 {
        return out;
    }
    let src = &img.as_raw()[y0 as usize * row_bytes..y1 as usize * row_bytes];
    if (img.width(), y1 - y0) == (width, height) {
        out.copy_from_slice(src);
        return out;
    }
    let vertical = Taps::new(y1 - y0, height);
    let horizontal = Taps::new(img.width(), width);
    let pixels = (img.width() as usize * (y1 - y0) as usize).max(width as usize * height as usize);
    for_row_bands(&mut out, width as usize * 4, pixels, |first, band| {
        let mut line = vec![0.0f32; row_bytes];
        for (i, out_row) in band.chunks_exact_mut(width as usize * 4).enumerate() {
            let (top, weights) = vertical.at(first + i);
            line.fill(0.0);
            for (row, w) in src[top * row_bytes..]
                .chunks_exact(row_bytes)
                .zip(weights.iter())
            {
                for (sum, v) in line.iter_mut().zip(row) {
                    *sum += f32::from(*v) * w;
                }
            }
            let line = line.as_chunks::<4>().0;
            for (x, out) in out_row.as_chunks_mut::<4>().0.iter_mut().enumerate() {
                let (left, weights) = horizontal.at(x);
                let mut sum = [0.0f32; 4];
                for (p, w) in line[left..left + weights.len()].iter().zip(weights) {
                    for (s, v) in sum.iter_mut().zip(p) {
                        *s += v * w;
                    }
                }
                *out = sum.map(to_u8);
            }
        }
    });
    out
}

/// The `width` × `height` pixels of `img` from (`x`, `y`), clipped to it:
/// `image::imageops::crop_imm(..).to_image()`, copied row by row instead of
/// pixel by pixel.
pub fn crop(img: &RgbaImage, x: u32, y: u32, width: u32, height: u32) -> RgbaImage {
    let (x, y) = (x.min(img.width()), y.min(img.height()));
    let (width, height) = (width.min(img.width() - x), height.min(img.height() - y));
    let mut out = RgbaImage::new(width, height);
    if width == 0 || height == 0 {
        return out;
    }
    let (row_bytes, src_bytes) = (width as usize * 4, img.width() as usize * 4);
    let src = &img.as_raw()[y as usize * src_bytes..];
    let pixels = width as usize * height as usize;
    for_row_bands(&mut out, row_bytes, pixels, |first, band| {
        let src = src[first * src_bytes..].chunks_exact(src_bytes);
        for (dst, src) in band.chunks_exact_mut(row_bytes).zip(src) {
            dst.copy_from_slice(&src[x as usize * 4..][..row_bytes]);
        }
    });
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_images::{noise, Rng};
    use image::imageops::{self, FilterType};

    #[test]
    fn it_matches_the_image_crate_byte_for_byte() {
        let mut rng = Rng::new(7);
        for _ in 0..150 {
            let img = noise(&mut rng, 90);
            let (w, h) = (rng.range(1, 200), rng.range(1, 200));
            let expected = imageops::resize(&img, w, h, FilterType::Triangle);
            assert_eq!(resize_triangle(&img, w, h), expected, "{w}x{h}");
        }
        // Large enough for several threads, a small and a large factor.
        let img = RgbaImage::from_fn(1500, 1100, |_, _| image::Rgba(rng.pixel()));
        for (w, h) in [(1499, 1101), (150, 90), (2300, 700)] {
            let expected = imageops::resize(&img, w, h, FilterType::Triangle);
            assert_eq!(resize_triangle(&img, w, h), expected, "{w}x{h}");
        }
    }

    #[test]
    fn resizing_rows_matches_resizing_their_crop() {
        let mut rng = Rng::new(8);
        for _ in 0..50 {
            let img = noise(&mut rng, 90);
            let y0 = rng.range(0, img.height() - 1);
            let y1 = rng.range(y0 + 1, img.height());
            let crop = imageops::crop_imm(&img, 0, y0, img.width(), y1 - y0).to_image();
            let expected = imageops::resize(&crop, 40, 33, FilterType::Triangle);
            assert_eq!(resize_rows_triangle(&img, y0..y1, 40, 33), expected);
        }
    }

    #[test]
    fn crop_matches_the_image_crate_inside_and_past_the_edges() {
        let mut rng = Rng::new(9);
        for _ in 0..200 {
            let img = noise(&mut rng, 40);
            let (x, y) = (rng.range(0, 45), rng.range(0, 45));
            let (w, h) = (rng.range(0, 45), rng.range(0, 45));
            let expected = imageops::crop_imm(&img, x, y, w, h).to_image();
            assert_eq!(crop(&img, x, y, w, h), expected, "{x},{y} {w}x{h}");
        }
    }

    #[test]
    fn rounding_matches_f32_round() {
        for i in 0..=255u32 * 64 {
            let v = i as f32 / 64.0;
            for v in [v, v.next_down().max(0.0), v.next_up().min(255.0)] {
                assert_eq!(to_u8(v), v.round() as u8, "{v}");
            }
        }
    }
}
