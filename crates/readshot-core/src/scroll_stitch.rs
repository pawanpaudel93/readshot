//! Vertical scroll stitching for capture-as-you-scroll workflows.
//!
//! Given a sequence of `RgbaImage` frames captured from a *fixed
//! viewport* (same region of the screen) while the user scrolls
//! **downward** through a page or document, this module:
//!
//! 1. Detects sticky header / footer rows (rows whose content is
//!    constant across every frame in the sequence).
//! 2. Estimates the vertical scroll offset between consecutive frames
//!    via a sum-of-absolute-differences (SAD) template match on a
//!    horizontal slice of the previous frame.
//! 3. Drops frames whose offset is out of the trust window
//!    (`< min_motion` = duplicate; `> max_motion` = jump cut).
//! 4. Concatenates the bottom `dy` rows of each subsequent frame
//!    onto a tall canvas, omitting the sticky regions from the
//!    pasted strip so they don't repeat for every accepted frame.
//!
//! Limitations:
//! - Vertical only — horizontal scroll is not handled.
//! - Assumes monotonically increasing scroll. A frame that went back
//!   up, moved sideways or can't be placed (no offset matches clearly;
//!   [`StripSearch::best`]) is skipped, and the next frame is measured
//!   against the last frame that contributed rows.
//! - Sticky detection is intensity-based (row-mean stability across
//!   frames) and won't survive animated headers / blinking carets.
//! - No SIFT / ORB feature matching — purely subsampled SAD. Fast
//!   (~5 ms per 1080p pair on a 2023 laptop) but fragile on highly
//!   transparent / animated content.
//!
//! The algorithm is pure: it takes `&[RgbaImage]` in and produces
//! `RgbaImage` out; tests are the source of truth for behavior.

use std::ops::Range;
use std::sync::OnceLock;

use image::RgbaImage;

use crate::par::for_row_bands;

/// Tuning knobs for the stitcher. Defaults target typical browser
/// page scrolling at 1080p / Retina.
#[derive(Debug, Clone, Copy)]
pub struct StitchConfig {
    /// Minimum vertical scroll between consecutive frames (px). Below
    /// this the frame is dropped as a near-duplicate of its predecessor.
    pub min_motion: u32,
    /// Maximum vertical scroll between consecutive frames (px). Above
    /// this the frame is dropped because the user probably jumped
    /// (page-down, jump to anchor), and stitching would produce a
    /// torn output.
    pub max_motion: u32,
    /// Height of the template strip pulled from the previous frame's
    /// bottom edge (px). Larger = more robust but slower.
    pub strip_height: u32,
    /// Subsample stride for SAD computation. 1 = check every pixel,
    /// 2 = every second, etc. Higher = faster, slightly less accurate.
    pub subsample: u32,
    /// Hard cap on the final stitched image height (px). Returned as
    /// `StitchError::OutputTooTall` rather than silently allocating
    /// gigabytes of RGBA.
    pub max_output_height: u32,
    /// Per-channel tolerance (0-255) for considering a row "stable"
    /// across frames when classifying sticky regions. 6 is permissive
    /// enough to survive font anti-aliasing jitter without admitting
    /// real motion.
    pub sticky_tolerance: u8,
    /// Number of overlapping rows to feather between the previous
    /// output and the next frame before appending newly revealed
    /// rows. This softens unavoidable sub-pixel / antialiasing
    /// differences at frame boundaries.
    pub seam_blend_rows: u32,
    /// Maximum number of contiguous rows from each edge to consider
    /// when detecting sticky elements (as a fraction of frame height,
    /// numerator only — denominator is 4). 1 = up to 25% top + 25%
    /// bottom can be sticky. Prevents the whole frame being
    /// classified sticky when the user simply hasn't scrolled.
    pub sticky_search_fraction_quarter: u32,
}

impl Default for StitchConfig {
    fn default() -> Self {
        Self {
            min_motion: 8,
            max_motion: 1200,
            strip_height: 80,
            subsample: 2,
            max_output_height: 16_384,
            sticky_tolerance: 6,
            seam_blend_rows: 8,
            sticky_search_fraction_quarter: 1,
        }
    }
}

#[derive(Debug, thiserror::Error)]
pub enum StitchError {
    #[error("no frames provided")]
    Empty,
    #[error("frame {index} has dimensions {got_w}x{got_h}, expected {want_w}x{want_h}")]
    DimensionMismatch {
        index: usize,
        got_w: u32,
        got_h: u32,
        want_w: u32,
        want_h: u32,
    },
    #[error("stitched output would be {height} px tall, exceeds cap {cap}")]
    OutputTooTall { height: u32, cap: u32 },
    #[error("frame {index} is degenerate: w={w} h={h}")]
    DegenerateFrame { index: usize, w: u32, h: u32 },
}

/// Sticky-row mask: counts of contiguous rows from the top and the
/// bottom of every frame that are visually stable across the whole
/// sequence (sticky headers / footers).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct StickyMask {
    pub top_rows: u32,
    pub bottom_rows: u32,
}

/// Stitch `frames` into one tall image. Returns the stitched image
/// or an error describing why stitching failed. Single-frame input
/// is returned unchanged (cloned).
pub fn stitch_scrolling(
    frames: &[RgbaImage],
    config: StitchConfig,
) -> Result<RgbaImage, StitchError> {
    if frames.is_empty() {
        return Err(StitchError::Empty);
    }
    let w = frames[0].width();
    let h = frames[0].height();
    if w == 0 || h == 0 {
        return Err(StitchError::DegenerateFrame { index: 0, w, h });
    }
    for (i, f) in frames.iter().enumerate().skip(1) {
        if f.width() != w || f.height() != h {
            return Err(StitchError::DimensionMismatch {
                index: i,
                got_w: f.width(),
                got_h: f.height(),
                want_w: w,
                want_h: h,
            });
        }
    }
    if frames.len() == 1 {
        return Ok(frames[0].clone());
    }

    let sticky = detect_sticky(frames, &config);

    // Each frame is placed against the last frame that was placed (the
    // anchor), and its scroll position is the anchor's plus the offset.
    // A frame adds the rows below the furthest frame pasted so far. A
    // frame that can't be placed (a scroll back up, a sideways move, a
    // change no offset explains) is skipped and leaves the anchor where
    // it is, so the next frame that does place carries on from there:
    // nothing is mis-stitched and one bad frame never stops the rest.
    let max_motion = config.max_motion.min(h.saturating_sub(1));
    let summed = |i: usize| SummedRows::new(&frames[i], 0..h, config.subsample);
    let mut accepted: Vec<u32> = Vec::with_capacity(frames.len() - 1);
    let mut anchor = summed(0);
    let mut anchor_pos: u64 = 0;
    let mut furthest: u64 = 0;
    for i in 1..frames.len() {
        let frame = summed(i);
        let placed = place_match(&anchor, &frame, &sticky, &config, Accept::Any)
            .map(|m| m.dy)
            .filter(|&dy| dy <= max_motion);
        let mut dy = 0;
        if let Some(m) = placed {
            anchor = frame;
            anchor_pos += u64::from(m);
            let new_rows = anchor_pos.saturating_sub(furthest);
            if new_rows >= u64::from(config.min_motion) {
                dy = u32::try_from(new_rows).unwrap_or(u32::MAX);
                furthest = anchor_pos;
            }
        }
        accepted.push(dy);
    }
    let extra: u32 = accepted.iter().sum();
    let total_h = h.saturating_add(extra);
    if total_h > config.max_output_height {
        return Err(StitchError::OutputTooTall {
            height: total_h,
            cap: config.max_output_height,
        });
    }

    // The sticky footer must render exactly once, at the very end of
    // the stitched output. Trim it off the base frame, exclude it from
    // every pasted strip, and re-append it after the loop. When no
    // frame contributes (no accepted motion) the base frame is kept
    // whole, footer in its natural place.
    let has_motion = accepted.iter().any(|&dy| dy > 0);
    let bottom = if has_motion { sticky.bottom_rows } else { 0 };

    // Paste the first frame at the top, minus the sticky footer.
    let mut out = RgbaImage::new(w, total_h);
    let base_h = h - bottom;
    paste_rows(&mut out, 0, &frames[0], 0, base_h);
    let mut y_cursor = base_h as i64;
    let mut last_contributing = 0usize;

    // For each accepted frame, paste the `dy` rows of newly revealed
    // content. New content lives just above the sticky footer: rows
    // `[h - bottom - dy .. h - bottom)`.
    for (i, &dy) in accepted.iter().enumerate() {
        if dy == 0 {
            continue;
        }
        let frame = &frames[i + 1];
        // Clamp to the scroll region so a large dy can't reach into
        // the sticky header.
        let src_y = (h - bottom).saturating_sub(dy).max(sticky.top_rows);
        let strip_h = (h - bottom).saturating_sub(src_y);
        if strip_h == 0 {
            continue;
        }
        // Source rows `[src_y - overlap .. src_y)` should overlap the
        // output's tail. Feather those rows first so tiny
        // anti-aliasing / fractional-scroll differences don't become
        // visible horizontal boundary lines. Then append the truly
        // new rows `[src_y .. h - bottom)`.
        let overlap_h = config
            .seam_blend_rows
            .min(src_y.saturating_sub(sticky.top_rows))
            .min(y_cursor.max(0) as u32);
        if overlap_h > 0 {
            blend_overlap_rows(
                &mut out,
                frame,
                OverlapBlend {
                    src_y: src_y - overlap_h,
                    dst_y: (y_cursor as u32).saturating_sub(overlap_h),
                    width: w,
                    height: overlap_h,
                },
            );
        }
        paste_rows(&mut out, y_cursor as u32, frame, src_y, strip_h);
        y_cursor += strip_h as i64;
        last_contributing = i + 1;
    }

    // Re-append the sticky footer once, from the last contributing frame.
    if bottom > 0 {
        let frame = &frames[last_contributing];
        paste_rows(&mut out, y_cursor as u32, frame, h - bottom, bottom);
        y_cursor += bottom as i64;
    }

    // If any strip was clamped, the canvas is taller than the pasted
    // content — clip.
    let final_h = (y_cursor.max(0) as u32).min(total_h);
    if final_h < total_h {
        let mut rows = out.into_raw();
        rows.truncate(w as usize * 4 * final_h as usize);
        return Ok(RgbaImage::from_raw(w, final_h, rows).expect("whole rows were kept"));
    }
    Ok(out)
}

/// Draw `count` rows of `src` from `src_y` over `out` at `y`.
fn paste_rows(out: &mut RgbaImage, y: u32, src: &RgbaImage, src_y: u32, count: u32) {
    let row_bytes = src.width() as usize * 4;
    let from = src_y as usize * row_bytes;
    let rows = &src.as_raw()[from..from + count as usize * row_bytes];
    if crate::render::is_opaque(rows) {
        let to = y as usize * row_bytes;
        let end = (to + rows.len()).min(out.as_raw().len());
        if to < end {
            let out: &mut [u8] = out;
            out[to..end].copy_from_slice(&rows[..end - to]);
        }
        return;
    }
    let rows = image::imageops::crop_imm(src, 0, src_y, src.width(), count).to_image();
    image::imageops::overlay(out, &rows, 0, i64::from(y));
}

#[derive(Debug, Clone, Copy)]
struct OverlapBlend {
    src_y: u32,
    dst_y: u32,
    width: u32,
    height: u32,
}

fn blend_overlap_rows(out: &mut RgbaImage, frame: &RgbaImage, blend: OverlapBlend) {
    for y in 0..blend.height {
        let next_weight = y + 1;
        let prev_weight = blend.height + 1 - next_weight;
        let denom = blend.height + 1;
        for x in 0..blend.width {
            let prev = out.get_pixel(x, blend.dst_y + y).0;
            let next = frame.get_pixel(x, blend.src_y + y).0;
            let blended = [
                blend_channel(prev[0], next[0], prev_weight, next_weight, denom),
                blend_channel(prev[1], next[1], prev_weight, next_weight, denom),
                blend_channel(prev[2], next[2], prev_weight, next_weight, denom),
                blend_channel(prev[3], next[3], prev_weight, next_weight, denom),
            ];
            out.put_pixel(x, blend.dst_y + y, image::Rgba(blended));
        }
    }
}

fn blend_channel(prev: u8, next: u8, prev_weight: u32, next_weight: u32, denom: u32) -> u8 {
    let total = prev as u32 * prev_weight + next as u32 * next_weight;
    ((total + denom / 2) / denom) as u8
}

/// Place `frame` below `prev`: the downward scroll between them and its
/// cost, or `None` when it can't be placed (no offset stands out, or not
/// as `accept` asks) or the page went back up. A backward reading wins
/// only when it is the better match: strictly cheaper, or as cheap and the
/// shorter move (a page that repeats matches both ways). An exact forward
/// match always stands.
fn place_match(
    prev: &SummedRows,
    frame: &SummedRows,
    sticky: &StickyMask,
    config: &StitchConfig,
    accept: Accept,
) -> Option<Match> {
    let fwd = estimate_scroll(prev, frame, sticky, config, accept)?;
    // Only a backward match that costs no more than the forward one counts.
    let cheaper = Accept::AtMost(fwd.cost);
    let refused = estimate_scroll(frame, prev, sticky, config, cheaper).is_some_and(|back| {
        back.dy >= config.min_motion
            && (back.cost < fwd.cost || (back.cost == fwd.cost && back.dy < fwd.dy))
    });
    (!refused).then_some(fwd)
}

/// The stitcher's own placement of `b` below `a` (bottom strip, the
/// whole frame searched, the backward check), for two frames with no
/// sticky rows known. The live scroll judge falls back on it when its
/// own template can't place a frame, so the judge accepts every move
/// the stitcher will place: anything up to the frame height minus the
/// strip. `None` for a frame that can't be placed or went back up;
/// `Some(dy)` may be below `config.min_motion` (a still page).
pub fn place_by_overlap(a: &RgbaImage, b: &RgbaImage, config: &StitchConfig) -> Option<u32> {
    place_pair(a, b, config, Accept::Any)
}

/// [`place_by_overlap`], but only for a near-exact match: the rows of
/// `a` really are in `b` at that offset (as on any real scroll), not a
/// line-aligned look-alike that merely stands out. The scroll judge
/// uses it to call a frame a scroll back up with confidence.
pub fn place_exactly_by_overlap(
    a: &RgbaImage,
    b: &RgbaImage,
    config: &StitchConfig,
) -> Option<u32> {
    place_pair(a, b, config, Accept::Exact)
}

fn place_pair(a: &RgbaImage, b: &RgbaImage, config: &StitchConfig, accept: Accept) -> Option<u32> {
    if a.dimensions() != b.dimensions() || a.width() == 0 || a.height() == 0 {
        return None;
    }
    let summed = |img| SummedRows::new(img, 0..a.height(), config.subsample);
    place_match(
        &summed(a),
        &summed(b),
        &StickyMask::default(),
        config,
        accept,
    )
    .map(|m| m.dy)
}

/// How many times better than the typical candidate a template match
/// must be before it is trusted as the scroll offset. A real scroll
/// matches (almost) exactly while every other offset doesn't; a page
/// that moved sideways, went back up past the search window, or changed
/// outright has no offset that stands out, and guessing one would
/// stitch in rows the page doesn't have.
pub const MATCH_DISTINCT_RATIO: u64 = 3;

/// Mean per-channel difference (0-255) under which a match is close
/// enough to trust whatever the other offsets cost: anti-aliasing and
/// sub-pixel jitter between two captures of the same rows.
pub const MATCH_EXACT_MEAN_DIFF: u64 = 2;

/// A horizontal strip of `a` to look for in `b`, an image of the same
/// width. Shared by the stitcher and the scroll-capture judge, so both
/// trust the same matches.
pub struct StripSearch<'a> {
    pub a: &'a SummedRows<'a>,
    /// The strip's first row in `a`.
    pub top: u32,
    pub height: u32,
    pub b: &'a SummedRows<'a>,
    /// Every n-th row is compared, and in it every n-th pixel (the
    /// stride of `a` and `b`, which must be the same).
    pub stride_y: u32,
}

/// Where a [`StripSearch`] found its strip.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StripMatch {
    /// The strip's first row in the searched image.
    pub y: u32,
    /// Sum of absolute channel differences (RGB, subsampled).
    pub cost: u64,
    /// Near-exact: mean difference within [`MATCH_EXACT_MEAN_DIFF`].
    pub exact: bool,
}

/// Which matches a [`StripSearch`] is asked for. The narrower the
/// question, the sooner it gives up on a candidate.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Accept {
    /// Any trustworthy match.
    Any,
    /// A trustworthy match that costs at most this.
    AtMost(u64),
    /// Only a near-exact match.
    Exact,
}

impl StripSearch<'_> {
    /// The cheapest of `candidates` (rows of `b`; the first one listed
    /// wins a tie), when it is trustworthy: near-exact, or at least
    /// [`MATCH_DISTINCT_RATIO`] times cheaper than the candidates' median.
    /// `None` when it isn't, or when it is not what `accept` asks for.
    ///
    /// Comparing the whole strip for every candidate is most of a stitch,
    /// so a candidate is given up as soon as a lower bound of its cost
    /// ([`SummedRows`]), or its cost so far, shows it can't change the
    /// answer: on a real scroll that is nearly every wrong offset, without
    /// reading its pixels.
    pub fn best(
        &self,
        candidates: impl Iterator<Item = u32>,
        accept: Accept,
    ) -> Option<StripMatch> {
        let stride_y = self.stride_y.max(1);
        let samples = u64::from(self.a.image.width().div_ceil(self.a.stride))
            * u64::from(self.height.div_ceil(stride_y))
            * 3;
        let exact_cost = samples.saturating_mul(MATCH_EXACT_MEAN_DIFF);
        let max_cost = match accept {
            Accept::Any => u64::MAX,
            Accept::AtMost(cost) => cost,
            Accept::Exact => exact_cost,
        };
        let mut offsets: Vec<Offset> = candidates
            .enumerate()
            .map(|(rank, y)| Offset {
                y,
                rank,
                least: self.least_cost(y),
            })
            .collect();
        let count = offsets.len();
        // The likeliest first: once its cost is known, the bound alone
        // rules out nearly all the others.
        offsets.sort_unstable_by_key(|o| (o.least, o.rank));

        let matched = |(cost, _, y): (u64, usize, u32)| StripMatch {
            y,
            cost,
            exact: cost <= exact_cost,
        };
        // A near-exact match needs no comparison with the others.
        let limit = exact_cost.min(max_cost);
        let mut best: Option<(u64, usize, u32)> = None;
        for o in &offsets {
            let limit = best.map_or(limit, |(cost, ..)| cost);
            if o.least > limit {
                break;
            }
            if let Some(cost) = self.cost(o.y, limit) {
                let found = (cost, o.rank, o.y);
                best = Some(best.map_or(found, |b| b.min(found)));
            }
        }
        if best.is_some() || max_cost <= exact_cost {
            return best.map(matched);
        }
        // None is near-exact. The median is at least `ratio × best` when at
        // most half of the costs are below that, so a cost that reaches it
        // (or `ratio ×` the best so far, which is no less) needs no exact
        // value. Every candidate may have to be compared here, so it is worth
        // packing the compared pixels first.
        self.a.pack();
        self.b.pack();
        let mut near = Vec::new();
        for (i, o) in offsets.iter().enumerate() {
            // The best can't end up under the best so far or the least of
            // those left, so once more than half cost under `ratio ×` that,
            // nothing stands out.
            if i % 64 == 0 && near.len() > count / 2 {
                let floor = best.map_or(o.least, |(c, ..)| c.min(o.least));
                let bar = floor.saturating_mul(MATCH_DISTINCT_RATIO);
                if near.iter().filter(|c| **c < bar).count() > count / 2 {
                    return None;
                }
            }
            let bar = best.map_or(u64::MAX, |(c, ..)| c.saturating_mul(MATCH_DISTINCT_RATIO));
            if o.least >= bar {
                break;
            }
            if let Some(cost) = self.cost(o.y, bar.saturating_sub(1)) {
                near.push(cost);
                let found = (cost, o.rank, o.y);
                best = Some(best.map_or(found, |b| b.min(found)));
            }
        }
        let best = matched(best?);
        let bar = best.cost.saturating_mul(MATCH_DISTINCT_RATIO);
        let below = near.iter().filter(|c| **c < bar).count();
        (below <= count / 2 && best.cost <= max_cost).then_some(best)
    }

    /// Subsampling skips rows, so the true offset and a neighbour can cost
    /// exactly the same, and taking the wrong one leaves a 1 px seam.
    /// Among `found` and those of its two neighbours that are `allowed`
    /// and tied with it, keep the one that matches best at full
    /// resolution; full ties keep the smaller motion (the larger `y`). A
    /// neighbour that already cost more is never reconsidered, so one row
    /// that really differs (anti-aliasing at the seam) can't pull the
    /// match off by a pixel.
    pub fn settle_tie(&self, found: StripMatch, allowed: impl Fn(u32) -> bool) -> u32 {
        let (stride, stride_y) = (self.a.stride, self.stride_y);
        let tied = |y: u32| {
            allowed(y) && self.strided_cost(y, (stride, stride_y), found.cost) == Some(found.cost)
        };
        let full = |y: u32| self.strided_cost(y, (1, 1), u64::MAX);
        let mut pick = found.y;
        for y in [found.y.wrapping_add(1), found.y.wrapping_sub(1)] {
            if tied(y) {
                let (cost, picked) = (full(y), full(pick));
                if cost < picked || (cost == picked && y > pick) {
                    pick = y;
                }
            }
        }
        pick
    }

    /// Sum of absolute differences between the strip and the rows of `b`
    /// from `y`, or `None` once it is over `limit`. RGB only: alpha from a
    /// screen capture is always opaque.
    fn cost(&self, y: u32, limit: u64) -> Option<u64> {
        if let (Some(a), Some(b)) = (self.a.packed.get(), self.b.packed.get()) {
            let row_bytes = self.a.packed_row_bytes();
            let rows = |s: &SummedRows, y: u32| {
                let end = (y + self.height).min(s.image.height());
                (y - s.first) as usize * row_bytes..(end - s.first) as usize * row_bytes
            };
            let a = a[rows(self.a, self.top)].chunks_exact(row_bytes);
            let b = b[rows(self.b, y)].chunks_exact(row_bytes);
            let mut sum = 0u64;
            for (a, b) in a.zip(b).step_by(self.stride_y.max(1) as usize) {
                sum += u64::from(row_difference(a, b, 1));
                if sum > limit {
                    return None;
                }
            }
            return Some(sum);
        }
        self.strided_cost(y, (self.a.stride, self.stride_y), limit)
    }

    fn strided_cost(&self, y: u32, stride: (u32, u32), limit: u64) -> Option<u64> {
        let (a, b) = (self.a.image, self.b.image);
        let row_bytes = a.width() as usize * 4;
        let rows = |img: &RgbaImage, y: u32| {
            y as usize * row_bytes..(y + self.height).min(img.height()) as usize * row_bytes
        };
        let (stride_x, stride_y) = (stride.0.max(1), stride.1.max(1) as usize);
        let a = &a.as_raw()[rows(a, self.top)];
        let b = &b.as_raw()[rows(b, y)];
        let mut sum = 0u64;
        for (a, b) in a
            .chunks_exact(row_bytes)
            .zip(b.chunks_exact(row_bytes))
            .step_by(stride_y)
        {
            sum += u64::from(row_difference(a, b, stride_x));
            if sum > limit {
                return None;
            }
        }
        Some(sum)
    }

    /// At most what the strip costs at row `y` ([`SummedRows`]).
    fn least_cost(&self, y: u32) -> u64 {
        let end = |top: u32| (top + self.height).min(self.a.image.height());
        let stride = self.stride_y.max(1) as usize;
        let a = self.a.rows(self.top, end(self.top)).iter().step_by(stride);
        let b = self.b.rows(y, end(y)).iter().step_by(stride);
        a.zip(b)
            .map(|(a, b)| {
                let row: u32 = a.iter().zip(b).map(|(a, b)| a.abs_diff(*b)).sum();
                u64::from(row)
            })
            .sum()
    }
}

/// A candidate of a [`StripSearch`].
struct Offset {
    y: u32,
    /// Its place in the list: the earlier one wins a tie.
    rank: usize,
    /// It costs at least this ([`StripSearch::least_cost`]).
    least: u64,
}

/// Parts a row is summed in for [`SummedRows`]: enough that text at
/// another offset rarely sums the same in all of them.
const ROW_PARTS: usize = 32;

/// An image to search, with the sums of the compared channels in each
/// part of its rows. Two parts whose sums differ by `n` differ by at least
/// `n` channel by channel, so the sums bound a candidate's cost from below
/// without reading its pixels again. Made once per frame: reading every
/// row from memory is most of what a search costs.
pub struct SummedRows<'a> {
    image: &'a RgbaImage,
    /// Every n-th pixel of a row is compared.
    stride: u32,
    /// The first row with sums.
    first: u32,
    sums: Vec<[u32; ROW_PARTS]>,
    /// The compared pixels of those rows side by side ([`Self::pack`]).
    packed: OnceLock<Vec<u8>>,
}

impl<'a> SummedRows<'a> {
    /// `image` with sums for `rows`: every row a strip is taken from or
    /// looked for in.
    pub fn new(image: &'a RgbaImage, rows: Range<u32>, stride: u32) -> Self {
        let stride = stride.max(1);
        let row_bytes = image.width() as usize * 4;
        let rows = rows.start.min(image.height())..rows.end.min(image.height());
        let mut sums = vec![[0u32; ROW_PARTS]; rows.len()];
        // Whole strides per part, so each compared pixel is in one part.
        let strides = (image.width().div_ceil(stride) as usize).div_ceil(ROW_PARTS);
        let part_bytes = strides * stride as usize * 4;
        if part_bytes > 0 {
            let black = vec![0u8; part_bytes];
            let pixels = &image.as_raw()[rows.start as usize * row_bytes..];
            let count = image.width() as usize * rows.len();
            for_row_bands(&mut sums, 1, count, |first, band| {
                let rows = pixels[first * row_bytes..].chunks_exact(row_bytes);
                for (sums, row) in band.iter_mut().zip(rows) {
                    for (sum, part) in sums.iter_mut().zip(row.chunks(part_bytes)) {
                        *sum = row_difference(part, &black[..part.len()], stride);
                    }
                }
            });
        }
        Self {
            image,
            stride,
            first: rows.start,
            sums,
            packed: OnceLock::new(),
        }
    }

    fn packed_row_bytes(&self) -> usize {
        self.image.width().div_ceil(self.stride) as usize * 4
    }

    /// Copy the compared pixels together, so comparing a row reads only
    /// those. Pays off once a search has to compare most candidates.
    fn pack(&self) {
        let (from, to) = (self.image.width() as usize * 4, self.packed_row_bytes());
        if self.stride == 1 || to == 0 {
            return;
        }
        self.packed.get_or_init(|| {
            let mut packed = vec![0u8; self.sums.len() * to];
            let pixels = &self.image.as_raw()[self.first as usize * from..];
            let count = self.image.width() as usize * self.sums.len();
            for_row_bands(&mut packed, to, count, |first, band| {
                let rows = pixels[first * from..].chunks_exact(from);
                for (packed, row) in band.chunks_exact_mut(to).zip(rows) {
                    let row = row.chunks(self.stride as usize * 4);
                    for (packed, pixel) in packed.as_chunks_mut::<4>().0.iter_mut().zip(row) {
                        packed.copy_from_slice(&pixel[..4]);
                    }
                }
            });
            packed
        });
    }

    fn rows(&self, from: u32, to: u32) -> &[[u32; ROW_PARTS]] {
        &self.sums[(from - self.first) as usize..(to - self.first) as usize]
    }
}

/// The channels compared in sixteen bytes, for each stride that repeats
/// every four pixels.
const COMPARED: [(u32, [u8; 16]); 3] = {
    const X: u8 = u8::MAX;
    [
        (1, [X, X, X, 0, X, X, X, 0, X, X, X, 0, X, X, X, 0]),
        (2, [X, X, X, 0, 0, 0, 0, 0, X, X, X, 0, 0, 0, 0, 0]),
        (4, [X, X, X, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]),
    ]
};

/// Sum of absolute RGB differences of every `stride`-th pixel of a row.
fn row_difference(a: &[u8], b: &[u8], stride: u32) -> u32 {
    let (mut sum, mut tail) = (0, 0);
    if let Some((_, mask)) = COMPARED.iter().find(|(s, _)| *s == stride) {
        let (a, b) = (a.as_chunks::<16>().0, b.as_chunks::<16>().0);
        sum = masked_difference(a, b, mask);
        tail = a.len() * 16;
    }
    let step = stride as usize * 4;
    for (a, b) in a[tail..].chunks(step).zip(b[tail..].chunks(step)) {
        for c in 0..3 {
            sum += u32::from(a[c].abs_diff(b[c]));
        }
    }
    sum
}

/// Sum of absolute differences of the bytes `mask` keeps. Kept out of its
/// caller: with a mask known when compiling, the compiler picks the few
/// bytes out one by one, several times slower than sixteen at once.
#[inline(never)]
fn masked_difference(a: &[[u8; 16]], b: &[[u8; 16]], mask: &[u8; 16]) -> u32 {
    let mut sum = 0u32;
    for (a, b) in a.iter().zip(b) {
        for i in 0..16 {
            sum += u32::from((a[i] & mask[i]).abs_diff(b[i] & mask[i]));
        }
    }
    sum
}

/// A placed template match: the downward scroll and its (subsampled)
/// cost, comparable between the two directions of one frame pair.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Match {
    dy: u32,
    cost: u64,
}

/// Estimate the downward scroll (in px) from `a` to `b`.
///
/// Takes a horizontal strip from the bottom of `a` (above any sticky
/// footer) and finds where it appears in `b`, scanning upward. The
/// returned offset is the number of rows the page moved. `None` when no
/// offset matches clearly better than the rest ([`StripSearch::best`]):
/// the frame can't be placed and is skipped. Also `None` for a match that
/// is not what `accept` asks for.
fn estimate_scroll(
    a: &SummedRows,
    b: &SummedRows,
    sticky: &StickyMask,
    config: &StitchConfig,
    accept: Accept,
) -> Option<Match> {
    let h = a.image.height();
    let strip_h = config
        .strip_height
        .min(h / 4)
        .max(16)
        .min(h.saturating_sub(sticky.top_rows + sticky.bottom_rows + 1));
    if strip_h < 4 {
        return None;
    }
    let template_y = h.saturating_sub(strip_h + sticky.bottom_rows);
    // For each candidate y_b in `b` where the strip *could* live:
    // - lowest: just above the bottom-sticky region.
    // - highest: just below the top-sticky region (would mean dy ≈ template_y - top).
    let lo_y_b = sticky.top_rows;
    let hi_y_b = h.saturating_sub(strip_h + sticky.bottom_rows);
    if hi_y_b <= lo_y_b {
        return None;
    }
    let search = StripSearch {
        a,
        top: template_y,
        height: strip_h,
        b,
        stride_y: config.subsample,
    };
    // Scan from no motion upward: equal-cost ties keep the smaller
    // motion, so blank or repeated content does not look like a scroll.
    let found = search.best((lo_y_b..=hi_y_b).rev(), accept)?;
    let y_b = search.settle_tie(found, |y| (lo_y_b..=hi_y_b).contains(&y));
    Some(Match {
        dy: template_y - y_b,
        cost: found.cost,
    })
}

/// Detect contiguous sticky rows at the top and bottom of the frame
/// sequence. A row is "sticky" if the mean RGB of that row varies by
/// no more than `sticky_tolerance` across every frame.
fn detect_sticky(frames: &[RgbaImage], config: &StitchConfig) -> StickyMask {
    if frames.len() < 2 {
        return StickyMask::default();
    }
    let h = frames[0].height();
    // Clamp to `h` so an oversized `sticky_search_fraction_quarter`
    // can't push the bottom-scan offset past the frame.
    let max_check = (h * config.sticky_search_fraction_quarter / 4).min(h);
    let mut top = 0u32;
    for y in 0..max_check {
        if rows_stable(frames, y, config.sticky_tolerance) {
            top = y + 1;
        } else {
            break;
        }
    }
    let mut bottom = 0u32;
    for offset in 0..max_check {
        let y = h - 1 - offset;
        if rows_stable(frames, y, config.sticky_tolerance) {
            bottom = offset + 1;
        } else {
            break;
        }
    }
    // Reject pathological cases where the whole frame is "sticky"
    // (e.g. the user never scrolled). top + bottom < h/2 keeps a
    // sensible scroll region in the middle.
    if top.saturating_add(bottom) >= h / 2 {
        return StickyMask::default();
    }
    StickyMask {
        top_rows: top,
        bottom_rows: bottom,
    }
}

/// True iff row `y` has roughly the same mean RGB in every frame.
fn rows_stable(frames: &[RgbaImage], y: u32, tolerance: u8) -> bool {
    let first = row_mean(&frames[0], y);
    frames.iter().skip(1).all(|f| {
        row_mean(f, y)
            .iter()
            .zip(first)
            .all(|(m, first)| m.abs_diff(first) <= tolerance)
    })
}

fn row_mean(img: &RgbaImage, y: u32) -> [u8; 3] {
    let row_bytes = img.width() as usize * 4;
    if row_bytes == 0 {
        return [0, 0, 0];
    }
    let start = y as usize * row_bytes;
    let mut sum = [0u32; 4];
    for p in img.as_raw()[start..start + row_bytes].as_chunks::<4>().0 {
        for (s, v) in sum.iter_mut().zip(p) {
            *s += u32::from(*v);
        }
    }
    [0, 1, 2].map(|c| (sum[c] / img.width()) as u8)
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::Rgba;

    /// Helper: fill image with a horizontal stripe pattern where row
    /// `y` has color `(y, y, y, 255)`. Different `offset` shifts the
    /// stripe pattern, simulating a downward scroll.
    fn stripe_frame(w: u32, h: u32, offset: u32) -> RgbaImage {
        let mut img = RgbaImage::new(w, h);
        for y in 0..h {
            let v = ((y + offset) % 256) as u8;
            for x in 0..w {
                img.put_pixel(x, y, Rgba([v, v, v, 255]));
            }
        }
        img
    }

    fn summed(img: &RgbaImage) -> SummedRows<'_> {
        SummedRows::new(img, 0..img.height(), StitchConfig::default().subsample)
    }

    #[test]
    fn empty_input_is_an_error() {
        let frames: Vec<RgbaImage> = vec![];
        assert!(matches!(
            stitch_scrolling(&frames, StitchConfig::default()),
            Err(StitchError::Empty)
        ));
    }

    #[test]
    fn single_frame_returns_clone() {
        let f = stripe_frame(64, 32, 0);
        let out = stitch_scrolling(std::slice::from_ref(&f), StitchConfig::default()).unwrap();
        assert_eq!(out.dimensions(), (64, 32));
        assert_eq!(out.get_pixel(0, 0), f.get_pixel(0, 0));
    }

    #[test]
    fn dimension_mismatch_is_reported() {
        let a = stripe_frame(64, 32, 0);
        let b = stripe_frame(128, 32, 0);
        let err = stitch_scrolling(&[a, b], StitchConfig::default()).unwrap_err();
        match err {
            StitchError::DimensionMismatch { index, .. } => assert_eq!(index, 1),
            other => panic!("unexpected error: {other:?}"),
        }
    }

    #[test]
    fn two_frame_scroll_extends_height_by_offset() {
        // A 64×64 frame with offset=0 stitched with one at offset=10
        // (page scrolled down 10 px) should yield a 64×74 image.
        let a = stripe_frame(64, 64, 0);
        let b = stripe_frame(64, 64, 10);
        let config = StitchConfig {
            min_motion: 4,
            ..StitchConfig::default()
        };
        let out = stitch_scrolling(&[a, b], config).unwrap();
        assert_eq!(out.width(), 64);
        assert!(
            (74..=80).contains(&out.height()),
            "expected ~74, got {}",
            out.height()
        );
    }

    /// SC-16: a frame that went back up is skipped, and the next frame
    /// is measured against the last frame that contributed rows, so the
    /// stitch is the page with no band repeated or lost.
    #[test]
    fn a_scroll_back_up_is_skipped_and_the_next_frame_joins_the_last_kept_one() {
        let config = StitchConfig {
            min_motion: 4,
            ..StitchConfig::default()
        };
        let frames = [0, 12, 0].map(|o| stripe_frame(32, 64, o));
        let out = stitch_scrolling(&frames, config).unwrap();
        assert_eq!(out, stripe_frame(32, 76, 0));
        let frames = [0, 12, 4, 24].map(|o| stripe_frame(32, 64, o));
        let out = stitch_scrolling(&frames, config).unwrap();
        assert_eq!(out, stripe_frame(32, 88, 0));
    }

    /// On a page that repeats every 40 rows, 12 px down and 28 px back
    /// up look the same downward; the shorter move wins, so a real 12 px
    /// scroll joins and a 12 px scroll back up is skipped.
    #[test]
    fn on_a_repeating_page_the_shorter_move_wins() {
        let period = |o: u32| {
            RgbaImage::from_fn(32, 64, |x, y| {
                let v = ((y + o) % 40 * 6) as u8;
                Rgba([v, v.wrapping_add(x as u8), 255 - v, 255])
            })
        };
        let config = StitchConfig {
            min_motion: 4,
            ..StitchConfig::default()
        };
        let out = stitch_scrolling(&[period(0), period(12)], config).unwrap();
        assert_eq!(out.height(), 76);
        let out = stitch_scrolling(&[period(0), period(12), period(0)], config).unwrap();
        assert_eq!(out.height(), 76, "the scroll back up is skipped");
    }

    /// A frame no offset explains (the content changed outright) is
    /// skipped rather than stitched at the cheapest wrong offset.
    #[test]
    fn a_frame_that_matches_nowhere_is_skipped() {
        let a = stripe_frame(32, 64, 0);
        let b = RgbaImage::from_fn(32, 64, |x, y| {
            let v = ((x * 97 + y * 31) ^ (x * y)) as u8;
            Rgba([v, v.wrapping_mul(7), v.wrapping_add(90), 255])
        });
        assert!(estimate_scroll(
            &summed(&a),
            &summed(&b),
            &StickyMask::default(),
            &StitchConfig::default(),
            Accept::Any
        )
        .is_none());
        let out = stitch_scrolling(&[a.clone(), b], StitchConfig::default()).unwrap();
        assert_eq!(out, a);
    }

    #[test]
    fn duplicate_frame_is_dropped() {
        let a = stripe_frame(64, 64, 0);
        let b = stripe_frame(64, 64, 0);
        let out = stitch_scrolling(&[a, b], StitchConfig::default()).unwrap();
        // Second frame has zero scroll → not concatenated.
        assert_eq!(out.height(), 64);
    }

    #[test]
    fn output_too_tall_is_rejected() {
        let a = stripe_frame(32, 200, 0);
        let b = stripe_frame(32, 200, 50);
        let config = StitchConfig {
            max_output_height: 100,
            min_motion: 4,
            ..StitchConfig::default()
        };
        match stitch_scrolling(&[a, b], config).unwrap_err() {
            StitchError::OutputTooTall { cap, .. } => assert_eq!(cap, 100),
            other => panic!("unexpected: {other:?}"),
        }
    }

    #[test]
    fn sticky_top_row_detected_when_unchanged() {
        // Build 3 frames where row 0 is solid red in all and the rest
        // is the scrolling stripe pattern.
        let w = 32;
        let h = 64;
        let mut frames: Vec<RgbaImage> = (0..3).map(|i| stripe_frame(w, h, i * 10)).collect();
        for f in frames.iter_mut() {
            for x in 0..w {
                f.put_pixel(x, 0, Rgba([255, 0, 0, 255]));
            }
        }
        let mask = detect_sticky(&frames, &StitchConfig::default());
        assert_eq!(mask.top_rows, 1, "expected top sticky row of height 1");
    }

    #[test]
    fn no_sticky_when_everything_moves() {
        let frames: Vec<RgbaImage> = (0..3).map(|i| stripe_frame(32, 64, i * 10)).collect();
        let mask = detect_sticky(&frames, &StitchConfig::default());
        assert_eq!(mask, StickyMask::default());
    }

    #[test]
    fn scroll_estimation_reads_simple_offset() {
        let a = stripe_frame(32, 64, 0);
        let b = stripe_frame(32, 64, 12);
        let config = StitchConfig::default();
        let dy = estimate_scroll(
            &summed(&a),
            &summed(&b),
            &StickyMask::default(),
            &config,
            Accept::Any,
        )
        .unwrap()
        .dy;
        assert!((10..=14).contains(&dy), "expected dy near 12, got {dy}");
    }

    /// Stripe frame with a solid-blue sticky footer overlaid on the
    /// bottom `footer` rows (same in every frame, like a fixed bar).
    fn footer_frame(w: u32, h: u32, offset: u32, footer: u32) -> RgbaImage {
        let mut img = stripe_frame(w, h, offset);
        for y in h - footer..h {
            for x in 0..w {
                img.put_pixel(x, y, Rgba([0, 0, 255, 255]));
            }
        }
        img
    }

    #[test]
    fn sticky_footer_renders_once_at_bottom_without_dropping_content() {
        let w = 32;
        let h = 64;
        let footer = 6;
        let frames: Vec<RgbaImage> = (0..3).map(|i| footer_frame(w, h, i * 12, footer)).collect();
        let config = StitchConfig {
            min_motion: 4,
            ..StitchConfig::default()
        };
        let out = stitch_scrolling(&frames, config).unwrap();

        // Two accepted scrolls of 12 px each: 64 + 12 + 12.
        assert_eq!(out.height(), 88, "expected full content height");

        // The footer appears exactly once, as the bottom rows.
        let is_footer_row = |y: u32| (0..w).all(|x| out.get_pixel(x, y).0 == [0, 0, 255, 255]);
        for y in out.height() - footer..out.height() {
            assert!(is_footer_row(y), "row {y} should be the sticky footer");
        }
        for y in 0..out.height() - footer {
            assert!(!is_footer_row(y), "sticky footer duplicated at row {y}");
        }

        // Content is continuous: stitched row `y` carries stripe value
        // `y` (the stripe pattern aligns across seams, so feathering is
        // value-preserving here).
        for y in [0u32, 30, 57, 60, 70, 81] {
            let v = out.get_pixel(0, y).0[0];
            assert_eq!(v as u32, y % 256, "content discontinuity at row {y}");
        }
    }

    /// Stripe frame with a solid-red sticky header overlaid on the top
    /// `header` rows (same in every frame, like a fixed nav bar).
    fn header_frame(w: u32, h: u32, offset: u32, header: u32) -> RgbaImage {
        let mut img = stripe_frame(w, h, offset);
        for y in 0..header {
            for x in 0..w {
                img.put_pixel(x, y, Rgba([255, 0, 0, 255]));
            }
        }
        img
    }

    #[test]
    fn sticky_top_header_is_not_re_pasted_below_the_scroll_region() {
        // Exercises the sticky-*header* path through the full stitcher:
        // detect_sticky reports `top_rows`, estimate clamps its search to
        // `lo_y_b = top_rows`, and the paste loop's
        // `src_y = (h - bottom).saturating_sub(dy).max(sticky.top_rows)`
        // (the header clamp at ~204) keeps a strip from reaching up into
        // the header. The header stays a single band at the very top and
        // the scroll region below stitches normally.
        let w = 32;
        let h = 64;
        let header = 6;
        let frames: Vec<RgbaImage> = (0..3).map(|i| header_frame(w, h, i * 12, header)).collect();
        let config = StitchConfig {
            min_motion: 4,
            ..StitchConfig::default()
        };

        // Sanity: the header is detected as a sticky top band.
        let mask = detect_sticky(&frames, &config);
        assert_eq!(mask.top_rows, header);
        assert_eq!(mask.bottom_rows, 0);

        let out = stitch_scrolling(&frames, config).unwrap();
        // 64 + two accepted 12px scrolls.
        assert_eq!(out.height(), 88);

        let is_header_row = |y: u32| (0..w).all(|x| out.get_pixel(x, y).0 == [255, 0, 0, 255]);
        // The header band renders exactly once, at the top.
        for y in 0..header {
            assert!(is_header_row(y), "row {y} should be the sticky header");
        }
        for y in header..out.height() {
            assert!(
                !is_header_row(y),
                "header duplicated into scroll region at row {y}"
            );
        }
    }

    #[test]
    fn stitch_feathers_shared_overlap_before_appending_new_rows() {
        let w = 32;
        let h = 96;
        let dy = 12;
        let a = stripe_frame(w, h, 0);
        let mut b = stripe_frame(w, h, dy);

        // This row is in the shared overlap immediately before the
        // newly revealed strip. Real captures can differ here because
        // text antialiasing/shadows settle differently while scrolling.
        let overlap_y_in_b = h - dy - 1;
        for x in 0..w {
            b.put_pixel(x, overlap_y_in_b, Rgba([250, 250, 250, 255]));
        }

        let config = StitchConfig {
            min_motion: 4,
            ..StitchConfig::default()
        };
        let out = stitch_scrolling(&[a.clone(), b], config).unwrap();

        let boundary_overlap_row = h - 1;
        let before = a.get_pixel(0, boundary_overlap_row).0[0];
        let after = out.get_pixel(0, boundary_overlap_row).0[0];

        assert_ne!(
            after, before,
            "last pre-boundary row should be feathered with the next frame overlap"
        );
        assert!(
            after > before && after < 250,
            "expected a blended row between {before} and 250, got {after}"
        );
    }

    /// [`StripSearch::best`] from its definition: every cost in full, the
    /// first cheapest candidate, trusted when near-exact or three times
    /// cheaper than the median.
    fn slow_best(s: &StripSearch, candidates: &[u32], accept: Accept) -> Option<StripMatch> {
        let (sx, sy) = (s.a.stride as usize, s.stride_y as usize);
        let (a, b) = (s.a.image, s.b.image);
        let mut samples = 0;
        let mut costs = Vec::new();
        for y in candidates {
            samples = 0;
            let mut cost = 0u64;
            for row in (0..s.height).step_by(sy) {
                for x in (0..a.width()).step_by(sx) {
                    let (p, q) = (a.get_pixel(x, s.top + row), b.get_pixel(x, y + row));
                    for c in 0..3 {
                        cost += u64::from(p[c].abs_diff(q[c]));
                        samples += 1;
                    }
                }
            }
            costs.push(cost);
        }
        let best = *costs.iter().min()?;
        let y = candidates[costs.iter().position(|c| *c == best)?];
        costs.sort_unstable();
        let exact = best <= samples * MATCH_EXACT_MEAN_DIFF;
        let trusted = exact || best * MATCH_DISTINCT_RATIO <= costs[costs.len() / 2];
        let wanted = match accept {
            Accept::Any => true,
            Accept::AtMost(max) => best <= max,
            Accept::Exact => exact,
        };
        (trusted && wanted).then_some(StripMatch {
            y,
            cost: best,
            exact,
        })
    }

    #[test]
    fn giving_up_early_never_changes_the_match() {
        use crate::test_images::Rng;
        let mut rng = Rng::new(11);
        let (mut exact, mut distinct, mut refused) = (0, 0, 0);
        for case in 0..600u32 {
            // Some tall enough to give up on the whole search part-way.
            let tall = if case % 10 == 0 { 220 } else { 60 };
            let (w, h) = (rng.range(1, 40), rng.range(24, tall));
            // Few colours, so costs tie; some noise on top, so matches range
            // from perfect to none.
            let page = RgbaImage::from_fn(w, h + 30, |_, _| {
                let v = (rng.next() % 3) as u8 * 100;
                Rgba([v, v, 100, 255])
            });
            let shift = rng.range(0, 30);
            let jitter = [0, 3, 12, 30, 60, 200][case as usize % 6];
            let a = image::imageops::crop_imm(&page, 0, 0, w, h).to_image();
            let mut b = image::imageops::crop_imm(&page, 0, shift, w, h).to_image();
            for p in b.pixels_mut() {
                p[1] = p[1].saturating_add(rng.range(0, jitter) as u8);
            }
            let height = rng.range(4, 12);
            let stride = rng.range(1, 5);
            let search = StripSearch {
                a: &SummedRows::new(&a, h - height..h, stride),
                top: h - height,
                height,
                b: &SummedRows::new(&b, 0..h, stride),
                stride_y: rng.range(1, 3),
            };
            let candidates: Vec<u32> = (0..=h - height).rev().collect();
            for accept in [
                Accept::Any,
                Accept::Exact,
                Accept::AtMost(u64::from(rng.range(0, 40_000))),
            ] {
                let expected = slow_best(&search, &candidates, accept);
                let found = search.best(candidates.iter().copied(), accept);
                assert_eq!(found, expected, "case {case}, {accept:?}");
                match expected {
                    Some(m) if m.exact => exact += 1,
                    Some(_) => distinct += 1,
                    None => refused += 1,
                }
            }
        }
        // The cases cover all three outcomes.
        assert!(exact > 50 && distinct > 50 && refused > 50);
    }

    #[test]
    fn a_match_whose_bound_looks_worst_is_still_found() {
        use crate::test_images::Rng;
        // Every pixel sums the same, so wrong offsets bound at nothing; the
        // true one is slightly off, so it is looked at last.
        let mut rng = Rng::new(5);
        let a = RgbaImage::from_fn(20, 200, |_, _| {
            let mut c = [0u8, 100, 200];
            c.rotate_left(rng.range(0, 2) as usize);
            Rgba([c[0], c[1], c[2], 255])
        });
        let (top, height, at) = (180, 16, 40);
        let mut b = RgbaImage::from_fn(20, 200, |x, y| *a.get_pixel(x, (y + 77) % 160));
        for (x, y) in (0..20).flat_map(|x| (0..height).map(move |y| (x, y))) {
            let p = a.get_pixel(x, top + y).0.map(|c| c.saturating_add(5));
            b.put_pixel(x, at + y, Rgba(p));
        }
        for stride in [1, 2, 4] {
            let search = StripSearch {
                a: &SummedRows::new(&a, 0..200, stride),
                top,
                height,
                b: &SummedRows::new(&b, 0..200, stride),
                stride_y: 1,
            };
            let found = search.best((0..=184).rev(), Accept::Any);
            assert_eq!(found.map(|m| (m.y, m.exact)), Some((at, false)));
        }
    }
}
