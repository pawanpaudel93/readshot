//! Per-pixel filters used by `Annotation::Blur` and `Annotation::Pixelate`.
//!
//! Both operate **in place** on a `tiny_skia::Pixmap`'s premultiplied RGBA
//! buffer and are restricted to a rectangular region. Operating in
//! pixmap-space (rather than building intermediate `image::RgbaImage`
//! buffers) keeps the renderer's draw loop allocation-free per annotation.
//!
//! ## Blur
//!
//! A three-pass box blur, which is a fast and visually-acceptable
//! Gaussian approximation. Three passes of a box of radius `r` produce a
//! curve indistinguishable from a Gaussian of σ ≈ r/√3 for everyday
//! photographic content. The implementation bounds-clamps reads so the
//! filter is safe even when the rect touches the pixmap edge.
//!
//! ## Pixelate
//!
//! Subdivide the rect into `block_size × block_size` cells, average the
//! colour of every pixel inside each cell, and replace every pixel in the
//! cell with that average. This is *secure* pixelation in the Flameshot
//! sense — the result is a single colour per block with no original
//! sub-block detail leaking through.

use tiny_skia::Pixmap;

use crate::par::for_row_bands;

/// In-place three-pass box blur restricted to the rectangle
/// `(rect_x, rect_y, rect_w, rect_h)`. The rectangle is clipped to the
/// pixmap's bounds; supplying a rect that lies entirely outside the
/// pixmap is a no-op.
pub fn blur_rect(
    pixmap: &mut Pixmap,
    rect_x: i32,
    rect_y: i32,
    rect_w: i32,
    rect_h: i32,
    radius: f32,
) {
    let pw = pixmap.width() as i32;
    let ph = pixmap.height() as i32;
    let x0 = rect_x.max(0);
    let y0 = rect_y.max(0);
    // `saturating_add`: rect dims come from `f32 as i32` (saturating), so a
    // corrupt/hand-edited history sidecar can pass i32::MAX and a plain `+`
    // would overflow (panic in debug, wrap in release).
    let x1 = rect_x.saturating_add(rect_w).min(pw);
    let y1 = rect_y.saturating_add(rect_h).min(ph);
    if x1 <= x0 || y1 <= y0 {
        return;
    }
    // Clamp the radius to the rect span. Reads are edge-clamped to the rect,
    // so any radius >= its larger dimension is visually identical; this
    // bounds the O(radius) window-seeding loop and keeps `2r+1` in range
    // when the radius is huge or non-finite (untrusted on-disk input).
    let max_r = (x1 - x0).max(y1 - y0);
    let r = if radius.is_finite() {
        (radius.round().max(1.0) as i32).min(max_r)
    } else {
        1
    };

    // Three passes of horizontal-then-vertical box blur, through a copy of
    // the rect: rows are read from one buffer and written to the other, so
    // each pass can be split into bands of rows.
    let (w, h, r) = ((x1 - x0) as usize, (y1 - y0) as usize, r as usize);
    let stride = pw as usize * 4;
    let (left, row_bytes) = (x0 as usize * 4, w * 4);
    let rows = y0 as usize * stride..y1 as usize * stride;
    let data = &mut pixmap.data_mut()[rows];
    let mut across = vec![0u8; row_bytes * h];
    let mean = Mean::new(2 * r + 1);
    for _ in 0..3 {
        let src = &*data;
        for_row_bands(&mut across, row_bytes, w * h, |first, out| {
            let src = &src[first * stride..];
            let mut out = out.chunks_exact_mut(row_bytes);
            let mut src = src.chunks_exact(stride).map(|row| &row[left..]);
            // Eight rows at a time: one row's running sum can't be
            // vectorised along the row, but eight side by side can.
            while out.len() >= ROWS_AT_ONCE {
                let (Some(from), Some(to)) = (take_rows(&mut src), take_rows(&mut out)) else {
                    break;
                };
                blur_rows(from, to, w, r, mean);
            }
            for (from, to) in src.zip(out) {
                blur_rows([from], [to], w, r, mean);
            }
        });
        let across = &across;
        for_row_bands(data, stride, w * h, |first, out| {
            let out = out
                .chunks_exact_mut(stride)
                .map(|row| &mut row[left..left + row_bytes]);
            blur_columns(across, out, row_bytes, first, h, r, mean);
        });
    }
}

// Both passes use a sliding-window running sum, so each pass is
// O(width × height) regardless of radius: stepping the window drops the
// element leaving on one side and adds the one entering on the other.
// Reads are edge-clamped to the rect (the window always holds 2r+1
// clamped samples). Every pass rounds its means down, so the order of the
// six passes is part of the result.

/// Rows [`blur_rows`] runs side by side.
const ROWS_AT_ONCE: usize = 8;

fn take_rows<T>(rows: &mut impl Iterator<Item = T>) -> Option<[T; ROWS_AT_ONCE]> {
    let mut next = || rows.next();
    Some([
        next()?,
        next()?,
        next()?,
        next()?,
        next()?,
        next()?,
        next()?,
        next()?,
    ])
}

/// Exact `sum / count` (rounded down) for sums of at most `count` bytes,
/// without a division: a multiply by a rounded reciprocal.
#[derive(Clone, Copy)]
struct Mean {
    count: usize,
    /// ⌊2¹⁶ / count⌋, for [`Self::narrow`].
    inverse: u16,
    /// ⌈2⁴⁰ / count⌉, for [`Self::wide`].
    wide_inverse: u64,
}

impl Mean {
    fn new(count: usize) -> Self {
        Self {
            count,
            inverse: ((1usize << 16) / count.max(2)) as u16,
            wide_inverse: (1u64 << 40).div_ceil(count as u64),
        }
    }

    /// Whether the largest sum, `count * 255`, fits a `u16`: every blur the
    /// editor makes (radius up to 128) does, and sums eight lanes at once.
    fn is_narrow(self) -> bool {
        self.count * 255 <= usize::from(u16::MAX)
    }

    /// The rounded-down reciprocal gives the mean or one less; the
    /// remainder says which. Needs [`Self::is_narrow`].
    #[inline(always)]
    fn narrow(self, sum: u16) -> u8 {
        let count = self.count as u16;
        let q = ((u32::from(sum) * u32::from(self.inverse)) >> 16) as u16;
        let rest = sum.wrapping_sub(q.wrapping_mul(count));
        q.wrapping_add(u16::from(rest >= count)) as u8
    }

    /// For any window a pixmap allows (`count` under 2¹⁶, sums under 2²⁴):
    /// the reciprocal's excess times the sum stays under 2⁴⁰, too little
    /// to reach the next whole number.
    #[inline(always)]
    fn wide(self, sum: u32) -> u8 {
        ((u64::from(sum) * self.wide_inverse) >> 40) as u8
    }
}

/// Horizontal pass over `N` rows of `w` pixels.
fn blur_rows<const N: usize>(
    src: [&[u8]; N],
    mut dst: [&mut [u8]; N],
    w: usize,
    r: usize,
    mean: Mean,
) {
    let src = src.map(|row| &row.as_chunks::<4>().0[..w]);
    let mut dst = dst
        .each_mut()
        .map(|row| &mut row.as_chunks_mut::<4>().0[..w]);
    let column = |x: usize| -> [[u8; 4]; N] { std::array::from_fn(|i| src[i][x]) };
    let last = w - 1;
    if mean.is_narrow() {
        let mut sum = [[0u16; 4]; N];
        let add = |sum: &mut [[u16; 4]; N], x: usize| {
            for (s, p) in sum.iter_mut().zip(column(x)) {
                for (s, v) in s.iter_mut().zip(p) {
                    *s += u16::from(v);
                }
            }
        };
        for _ in 0..=r {
            add(&mut sum, 0);
        }
        for dx in 1..=r {
            add(&mut sum, dx.min(last));
        }
        for x in 0..w {
            let mut out = [[0u8; 4]; N];
            for (o, s) in out.as_flattened_mut().iter_mut().zip(sum.as_flattened()) {
                *o = mean.narrow(*s);
            }
            for (row, p) in dst.iter_mut().zip(out) {
                row[x] = p;
            }
            let (enter, leave) = (column((x + r + 1).min(last)), column(x.saturating_sub(r)));
            let steps = enter.as_flattened().iter().zip(leave.as_flattened());
            for (s, (a, d)) in sum.as_flattened_mut().iter_mut().zip(steps) {
                *s = s.wrapping_add(u16::from(*a)).wrapping_sub(u16::from(*d));
            }
        }
        return;
    }
    for (src, dst) in src.iter().zip(dst.iter_mut()) {
        let mut sum = [0u32; 4];
        for c in 0..4 {
            sum[c] = u32::from(src[0][c]) * (r as u32 + 1)
                + (1..=r)
                    .map(|dx| u32::from(src[dx.min(last)][c]))
                    .sum::<u32>();
        }
        for (x, out) in dst.iter_mut().enumerate() {
            *out = sum.map(|s| mean.wide(s));
            let (enter, leave) = (src[(x + r + 1).min(last)], src[x.saturating_sub(r)]);
            for c in 0..4 {
                sum[c] = sum[c] + u32::from(enter[c]) - u32::from(leave[c]);
            }
        }
    }
}

/// Vertical pass over the `out` rows, which start at row `first` of the
/// `h` rows in `src`: whole rows at a time, one running sum per column.
fn blur_columns<'a>(
    src: &[u8],
    out: impl Iterator<Item = &'a mut [u8]>,
    row_bytes: usize,
    first: usize,
    h: usize,
    r: usize,
    mean: Mean,
) {
    let row = |y: usize| &src[y * row_bytes..(y + 1) * row_bytes];
    let window = (0..=2 * r).map(|d| (first + d).saturating_sub(r).min(h - 1));
    let step = |y: usize| (row((y + r + 1).min(h - 1)), row(y.saturating_sub(r)));
    if mean.is_narrow() {
        let mut sums = vec![0u16; row_bytes];
        for y in window {
            for (s, v) in sums.iter_mut().zip(row(y)) {
                *s += u16::from(*v);
            }
        }
        for (i, out) in out.enumerate() {
            let (enter, leave) = step(first + i);
            for (((o, s), a), d) in out.iter_mut().zip(&mut sums).zip(enter).zip(leave) {
                *o = mean.narrow(*s);
                *s = s.wrapping_add(u16::from(*a)).wrapping_sub(u16::from(*d));
            }
        }
        return;
    }
    let mut sums = vec![0u32; row_bytes];
    for y in window {
        for (s, v) in sums.iter_mut().zip(row(y)) {
            *s += u32::from(*v);
        }
    }
    for (i, out) in out.enumerate() {
        let (enter, leave) = step(first + i);
        for (((o, s), a), d) in out.iter_mut().zip(&mut sums).zip(enter).zip(leave) {
            *o = mean.wide(*s);
            *s = *s + u32::from(*a) - u32::from(*d);
        }
    }
}

/// Mean of the four channels in `acc` divided by `count`. Returns `None`
/// when `count == 0` so the caller can `if let Some(avg) = ...` without a
/// manual `> 0` guard (clippy's `manual_checked_division` warns on the
/// guard).
fn checked_average(acc: [u32; 4], count: u32) -> Option<[u8; 4]> {
    if count == 0 {
        return None;
    }
    Some([
        (acc[0] / count) as u8,
        (acc[1] / count) as u8,
        (acc[2] / count) as u8,
        (acc[3] / count) as u8,
    ])
}

/// In-place pixelate: replace every pixel in each `block × block` cell
/// inside the rect with the cell's average colour. Cells that overlap the
/// rect's edge are partially-clipped — the average is taken over only the
/// pixels actually inside the rect — and a clipped cell only 1 px wide
/// joins its neighbour (`cell_spans`), so every cell averages at least
/// two pixels. A visible part under 2 px across is filled solid from its
/// neighbourhood (`fill_thin_region`). No captured pixel survives.
pub fn pixelate_rect(
    pixmap: &mut Pixmap,
    rect_x: i32,
    rect_y: i32,
    rect_w: i32,
    rect_h: i32,
    block: f32,
) {
    let pw = pixmap.width() as i32;
    let ph = pixmap.height() as i32;
    let x0 = rect_x.max(0);
    let y0 = rect_y.max(0);
    // See `blur_rect`: saturating add guards against overflow from
    // i32::MAX rect dims supplied by a corrupt history sidecar.
    let x1 = rect_x.saturating_add(rect_w).min(pw);
    let y1 = rect_y.saturating_add(rect_h).min(ph);
    if x1 <= x0 || y1 <= y0 {
        return;
    }
    // A visible part under 2 px across can't be a grid of cells of at
    // least 2 pixels (a drawn rect can be larger, mostly off the image):
    // fill it solid with its neighbourhood's average instead.
    if x1 - x0 < 2 || y1 - y0 < 2 {
        fill_thin_region(pixmap, x0, y0, x1, y1);
        return;
    }
    // Clamp the block to the rect span (a block larger than the rect is one
    // cell) so a huge/non-finite `block_size` can't overflow `bx + block`
    // or spin the loop. `block >= 1` keeps `bx += block` progressing.
    let max_b = (x1 - x0).max(y1 - y0);
    let block = if block.is_finite() {
        (block.round().max(2.0) as i32).min(max_b)
    } else {
        2
    };
    let data = pixmap.data_mut();

    let cols = cell_spans(x0, x1, block);
    let rows = cell_spans(y0, y1, block);
    // One row of cells at a time, reading whole pixel rows.
    let mut sums = vec![[0u32; 4]; cols.len()];
    for &(by, cell_y_end) in &rows {
        sums.fill([0; 4]);
        for y in by..cell_y_end {
            let row = pixel_row(data, pw, y);
            for (acc, &(bx, cell_x_end)) in sums.iter_mut().zip(&cols) {
                for p in &row[bx as usize..cell_x_end as usize] {
                    for (a, v) in acc.iter_mut().zip(p) {
                        *a += u32::from(*v);
                    }
                }
            }
        }
        for y in by..cell_y_end {
            let row = pixel_row(data, pw, y);
            for (acc, &(bx, cell_x_end)) in sums.iter().zip(&cols) {
                let count = ((cell_x_end - bx) * (cell_y_end - by)) as u32;
                if let Some(avg) = checked_average(*acc, count) {
                    row[bx as usize..cell_x_end as usize].fill(avg);
                }
            }
        }
    }
}

fn pixel_row(data: &mut [u8], width: i32, y: i32) -> &mut [[u8; 4]] {
    let row_bytes = width as usize * 4;
    let start = y as usize * row_bytes;
    data[start..start + row_bytes].as_chunks_mut::<4>().0
}

/// Fill `[x0, x1) × [y0, y1)` with the average of that region grown by
/// one pixel on every side (clamped to the image), so a single visible
/// pixel is averaged with its neighbours. With no neighbour at all (a
/// 1×1 image) it is filled opaque mid-grey: nothing captured survives.
fn fill_thin_region(pixmap: &mut Pixmap, x0: i32, y0: i32, x1: i32, y1: i32) {
    let pw = pixmap.width() as i32;
    let ph = pixmap.height() as i32;
    let data = pixmap.data_mut();
    let mut acc = [0u32; 4];
    let mut count = 0u32;
    for y in (y0 - 1).max(0)..(y1 + 1).min(ph) {
        for x in (x0 - 1).max(0)..(x1 + 1).min(pw) {
            let i = (y * pw + x) as usize * 4;
            for (a, v) in acc.iter_mut().zip(&data[i..i + 4]) {
                *a += *v as u32;
            }
            count += 1;
        }
    }
    let fill = if count >= 2 {
        checked_average(acc, count).unwrap_or([128, 128, 128, 255])
    } else {
        [128, 128, 128, 255]
    };
    for y in y0..y1 {
        for x in x0..x1 {
            let i = (y * pw + x) as usize * 4;
            data[i..i + 4].copy_from_slice(&fill);
        }
    }
}

/// One axis of the pixelate grid: `[start, end)` spans of `block` from
/// `start`, the last clipped to `end`. A last span only 1 px wide is
/// merged into the one before it: with both sides one more than a
/// multiple of the block it would otherwise make a 1×1 corner cell that
/// keeps its captured pixel.
fn cell_spans(start: i32, end: i32, block: i32) -> Vec<(i32, i32)> {
    let mut spans = Vec::new();
    let mut at = start;
    while at < end {
        let next = at.saturating_add(block).min(end);
        spans.push((at, next));
        at = next;
    }
    if spans.len() >= 2 && spans[spans.len() - 1].1 - spans[spans.len() - 1].0 == 1 {
        let (_, last_end) = spans.pop().unwrap_or_default();
        if let Some(prev) = spans.last_mut() {
            prev.1 = last_end;
        }
    }
    spans
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_images::Rng;

    fn solid_pixmap(w: u32, h: u32, rgba: [u8; 4]) -> Pixmap {
        let mut p = Pixmap::new(w, h).unwrap();
        let data = p.data_mut();
        for px in data.as_chunks_mut::<4>().0 {
            px.copy_from_slice(&rgba);
        }
        p
    }

    #[test]
    fn pixelate_collapses_block_to_average() {
        // 4×4 pixmap, half white half black, 2×2 pixelate cells.
        let mut p = Pixmap::new(4, 4).unwrap();
        let data = p.data_mut();
        for y in 0..4 {
            for x in 0..4 {
                let i = (y * 4 + x) * 4;
                let v: u8 = if x < 2 { 255 } else { 0 };
                data[i] = v;
                data[i + 1] = v;
                data[i + 2] = v;
                data[i + 3] = 255;
            }
        }
        pixelate_rect(&mut p, 0, 0, 4, 4, 2.0);
        // Each 2×2 block was uniform inside; results should equal the
        // block's input value (255 for left block, 0 for right block).
        let data = p.data();
        // (0, 0) — left block — should be 255.
        assert_eq!(data[0], 255);
        // (2, 0) — right block — should be 0.
        assert_eq!(data[2 * 4], 0);
    }

    #[test]
    fn blur_no_op_on_uniform_region() {
        // Blurring a flat colour leaves it flat. (Within u8 rounding.)
        let mut p = solid_pixmap(8, 8, [128, 64, 32, 255]);
        blur_rect(&mut p, 0, 0, 8, 8, 2.0);
        let data = p.data();
        for px in data.as_chunks::<4>().0 {
            assert_eq!(px, &[128, 64, 32, 255]);
        }
    }

    #[test]
    fn pixelate_with_partial_edge_cell() {
        // A 5-wide row pixelated with block=3 produces one full cell (0..3)
        // and one partial cell (3..5). Both should have well-defined
        // averages — no panics, no out-of-bounds.
        let mut p = solid_pixmap(5, 1, [10, 20, 30, 255]);
        pixelate_rect(&mut p, 0, 0, 5, 1, 3.0);
        let data = p.data();
        for px in data.as_chunks::<4>().0 {
            assert_eq!(px, &[10, 20, 30, 255]);
        }
    }

    /// No cell is a single pixel, so no pixel keeps its captured value
    /// (W3 review m1): with sides one more than a multiple of the block
    /// the far 1×1 corner cell used to stay as captured. One bright pixel
    /// anywhere in the rect is always averaged with darker ones.
    #[test]
    fn pixelate_leaves_no_pixel_as_captured() {
        for block in 2..=5 {
            for w in 2..=11 {
                for h in 2..=11 {
                    for (wx, wy) in (0..h).flat_map(|y| (0..w).map(move |x| (x, y))) {
                        let mut p = solid_pixmap(w as u32 + 2, h as u32 + 2, [0, 0, 0, 255]);
                        let i = (((wy + 1) * (w + 2) + wx + 1) * 4) as usize;
                        p.data_mut()[i..i + 4].copy_from_slice(&[255, 255, 255, 255]);
                        pixelate_rect(&mut p, 1, 1, w, h, block as f32);
                        assert_ne!(
                            &p.data()[i..i + 4],
                            &[255, 255, 255, 255],
                            "block {block}, rect {w}x{h}: ({wx},{wy}) kept as captured"
                        );
                    }
                }
            }
        }
    }

    /// W5d review m3: what matters is the *visible* (clipped) part. A
    /// pixelate drawn mostly off the image, with only a 1-px row,
    /// column or pixel on it, can't be a grid of 2-px cells, so it is
    /// filled solid from its neighbourhood. Exhaustive over small
    /// images, offsets (off every edge), sizes and blocks (fractional
    /// too): one bright pixel at each visible position never survives.
    #[test]
    fn no_captured_pixel_survives_any_small_clipped_pixelate() {
        let blocks = [0.5, 1.0, 1.5, 2.0, 2.5, 3.0, 4.0, 7.0];
        for pw in 1..=5i32 {
            for ph in 1..=5i32 {
                for rx in -3..=pw {
                    for ry in -3..=ph {
                        for w in 1..=7 {
                            for h in 1..=7 {
                                let (x0, y0) = (rx.max(0), ry.max(0));
                                let (x1, y1) = ((rx + w).min(pw), (ry + h).min(ph));
                                for &block in &blocks {
                                    for (bx, by) in
                                        (y0..y1).flat_map(|y| (x0..x1).map(move |x| (x, y)))
                                    {
                                        let mut p =
                                            solid_pixmap(pw as u32, ph as u32, [0, 0, 0, 255]);
                                        let i = ((by * pw + bx) * 4) as usize;
                                        p.data_mut()[i..i + 4]
                                            .copy_from_slice(&[255, 255, 255, 255]);
                                        pixelate_rect(&mut p, rx, ry, w, h, block);
                                        assert_ne!(
                                            &p.data()[i..i + 4],
                                            &[255, 255, 255, 255],
                                            "{pw}x{ph} image, rect ({rx},{ry},{w},{h}) block {block}: ({bx},{by}) kept"
                                        );
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
    }

    // A corrupt/hand-edited history sidecar can deserialize an annotation
    // with an absurd or non-finite radius/block_size and rect dims. These
    // must not overflow (panic in debug/test) or spin a multi-billion
    // iteration loop (freeze in release). The clamp makes them no worse
    // than a full-rect kernel.
    #[test]
    fn blur_survives_huge_and_nonfinite_radius() {
        let mut p = solid_pixmap(8, 8, [128, 64, 32, 255]);
        blur_rect(&mut p, 0, 0, 8, 8, 1.0e30);
        blur_rect(&mut p, 0, 0, 8, 8, f32::INFINITY);
        blur_rect(&mut p, 0, 0, 8, 8, f32::NAN);
        // Uniform image stays uniform regardless of the (clamped) radius.
        for px in p.data().as_chunks::<4>().0 {
            assert_eq!(px, &[128, 64, 32, 255]);
        }
    }

    #[test]
    fn pixelate_survives_huge_and_nonfinite_block_and_rect() {
        let mut p = solid_pixmap(8, 8, [10, 20, 30, 255]);
        pixelate_rect(&mut p, 0, 0, 8, 8, 1.0e30);
        pixelate_rect(&mut p, 0, 0, 8, 8, f32::INFINITY);
        pixelate_rect(&mut p, 0, 0, 8, 8, f32::NAN);
        // Saturated rect dimensions must not overflow the bounds math.
        pixelate_rect(&mut p, 0, 0, i32::MAX, i32::MAX, 4.0);
        blur_rect(&mut p, 0, 0, i32::MAX, i32::MAX, 4.0);
        for px in p.data().as_chunks::<4>().0 {
            assert_eq!(px, &[10, 20, 30, 255]);
        }
    }

    /// Three rounds of a horizontal then a vertical mean over the clamped
    /// window, straight from the definition.
    fn slow_blur(p: &mut Pixmap, x0: i32, y0: i32, x1: i32, y1: i32, r: i32) {
        let pw = p.width() as i32;
        for pass in 0..6 {
            let src = p.data().to_vec();
            for (y, x) in (y0..y1).flat_map(|y| (x0..x1).map(move |x| (y, x))) {
                for c in 0..4 {
                    let sum: u64 = (-r..=r)
                        .map(|d| match pass % 2 {
                            0 => (y, (x + d).clamp(x0, x1 - 1)),
                            _ => ((y + d).clamp(y0, y1 - 1), x),
                        })
                        .map(|(y, x)| u64::from(src[((y * pw + x) * 4 + c) as usize]))
                        .sum();
                    p.data_mut()[((y * pw + x) * 4 + c) as usize] =
                        (sum / (2 * r + 1) as u64) as u8;
                }
            }
        }
    }

    fn noisy_pixmap(rng: &mut Rng, w: u32, h: u32) -> Pixmap {
        let mut p = Pixmap::new(w, h).unwrap();
        for px in p.data_mut().as_chunks_mut::<4>().0 {
            *px = rng.pixel();
        }
        p
    }

    #[test]
    fn blur_matches_a_direct_mean_and_leaves_the_rest_alone() {
        let mut rng = Rng::new(3);
        let mut check = |w: u32, h: u32, (x0, y0, x1, y1): (i32, i32, i32, i32), r: i32| {
            let p = noisy_pixmap(&mut rng, w, h);
            let (mut fast, mut slow) = (p.clone(), p);
            blur_rect(&mut fast, x0, y0, x1 - x0, y1 - y0, r as f32);
            slow_blur(&mut slow, x0, y0, x1, y1, r);
            assert!(fast == slow, "{w}x{h} ({x0},{y0})-({x1},{y1}) r{r}");
        };
        let mut pick = Rng::new(4);
        for _ in 0..200 {
            let (w, h) = (pick.range(1, 40), pick.range(1, 40));
            let (x0, y0) = (pick.range(0, w - 1), pick.range(0, h - 1));
            let (x1, y1) = (pick.range(x0 + 1, w), pick.range(y0 + 1, h));
            let r = pick.range(1, (x1 - x0).max(y1 - y0));
            check(w, h, (x0 as i32, y0 as i32, x1 as i32, y1 as i32), r as i32);
        }
        // Around the largest radius summed in 16 bits, and several threads.
        for r in [127, 128, 129] {
            check(140, 3, (0, 0, 140, 3), r);
            check(3, 140, (0, 0, 3, 140), r);
        }
        check(1100, 1000, (13, 7, 1093, 999), 2);
    }

    #[test]
    fn the_mean_is_exact_for_every_sum() {
        for count in (3..=257usize).step_by(2) {
            let mean = Mean::new(count);
            assert!(mean.is_narrow());
            for sum in 0..=(count * 255) as u16 {
                assert_eq!(usize::from(mean.narrow(sum)), usize::from(sum) / count);
            }
        }
        for count in [3usize, 259, 1001, 9999, 32_767, 65_535] {
            let mean = Mean::new(count);
            for whole in 0..=255usize {
                for sum in [whole * count, ((whole + 1) * count - 1).min(255 * count)] {
                    assert_eq!(usize::from(mean.wide(sum as u32)), sum / count);
                }
            }
        }
    }

    #[test]
    fn pixelate_matches_a_direct_average() {
        let mut rng = Rng::new(5);
        for _ in 0..200 {
            let (w, h) = (rng.range(2, 40), rng.range(2, 40));
            let block = rng.range(2, 12) as i32;
            let p = noisy_pixmap(&mut rng, w, h);
            let mut fast = p.clone();
            pixelate_rect(&mut fast, 0, 0, w as i32, h as i32, block as f32);
            let block = block.min(w.max(h) as i32);
            for (y0, y1) in cell_spans(0, h as i32, block) {
                for (x0, x1) in cell_spans(0, w as i32, block) {
                    let at = |x: i32, y: i32, c: i32| ((y * w as i32 + x) * 4 + c) as usize;
                    for c in 0..4 {
                        let cell = || (y0..y1).flat_map(|y| (x0..x1).map(move |x| (x, y)));
                        let sum: u32 = cell().map(|(x, y)| u32::from(p.data()[at(x, y, c)])).sum();
                        let mean = (sum / ((x1 - x0) * (y1 - y0)) as u32) as u8;
                        assert!(cell().all(|(x, y)| fast.data()[at(x, y, c)] == mean));
                    }
                }
            }
        }
    }
}
