// Extracted from runtime.rs (pure code-move). `use super::*` pulls in
// sibling/parent items; the explicit imports mirror runtime.rs's preamble.

use super::*;

use crate::app::Message;
use readshot_core::resample::resize_rows_triangle;
use readshot_core::scroll_stitch::{Accept, StripSearch, SummedRows};
use readshot_gpui::Task;

/// Hard limits for a single scrolling-capture session. Tuned so a
/// runaway loop bounded by these caps still produces a sane stitched
/// output and doesn't gobble gigabytes of RAM. The limits below cover
/// roughly 30 s of continuous scrolling at the configured tick rate.
pub(crate) const SCROLL_MAX_FRAMES: usize = 120;
/// Bytes of frames a session may hold before it stops itself: 120 frames
/// of a 6K display (~81 MB each) would be ~9.7 GB of RAM.
pub(crate) const SCROLL_MAX_FRAME_BYTES: usize = 1536 * 1024 * 1024;
/// Captured frames that may wait for the single judge (counting the one
/// being judged) before a tick stops taking new ones: a judge can lag
/// the 120 ms tick on a big display, and the queue would grow unbounded.
pub(crate) const SCROLL_MAX_QUEUED_FRAMES: usize = 2;
/// The way back from a failed scrolling capture.
pub(crate) const SCROLL_RETRY_HINT: &str = "Start the scrolling capture again.";
/// Maximum captures allowed in flight at once. Lets a fast scroll
/// overlap several SCK round-trips (each ~100 ms on macOS) instead
/// of serialising them, so heavy trackpad scrolls don't lose frames.
pub(crate) const SCROLL_MAX_CONCURRENT_CAPTURES: u32 = 3;
/// Minimum estimated vertical movement before a captured frame is
/// accepted into the scroll session. Smaller offsets are usually
/// duplicate frames, hover/caret animation, or a tiny inertial nudge
/// that would repeat content in the stitched output.
pub(crate) const SCROLL_MIN_ACCEPTED_MOTION_PX: u32 = 8;
/// Frames in a row the judge can't place before the window says the
/// scroll was too fast (one alone is often a passing animation).
pub(crate) const SCROLL_TOO_FAST_AFTER: u32 = 2;
/// The window's line while frames keep failing to place: the page moved
/// past any overlap with the last kept frame, and scrolling back up a
/// little lets the next frame join again.
pub(crate) const SCROLL_TOO_FAST_HINT: &str = "Scrolled too fast — scroll back up a little.";

/// Whether the window shows [`SCROLL_TOO_FAST_HINT`]: a running session
/// whose last [`SCROLL_TOO_FAST_AFTER`] or more frames in a row couldn't
/// be placed at all. Any other verdict (a frame that places, a still
/// page, a scroll back up) clears it.
pub(crate) fn scroll_too_fast(session: &crate::app::ScrollSession) -> bool {
    !session.stopping && session.unplaced_in_a_row >= SCROLL_TOO_FAST_AFTER
}

/// Tick interval (ms) driving the per-frame capture loop. 120 ms ≈
/// 8.3 fps — fast enough that a brisk trackpad scroll produces many
/// frames and the session feels live. Captures are debounced inside
/// the session via `capture_in_flight`, so if the backend can't keep
/// up the loop naturally throttles to whatever rate the
/// `capture_region` future supports.
pub(crate) const SCROLL_FRAME_INTERVAL_MS: u64 = 120;
/// Width (px) of the downscaled live-preview strip in the scroll window.
pub(crate) const PREVIEW_STRIP_W: u32 = 340;
/// Height cap (px) of the preview strip. Only the newest rows are kept,
/// so a long page doesn't shrink the preview to a sliver.
pub(crate) const PREVIEW_STRIP_MAX_H: u32 = 4096;
/// Frames accepted this soon after a first Cancel are the scroll that was
/// already under way (trackpad momentum keeps producing frames for a
/// second or so), not the user carrying on: they don't disarm it, so
/// the second click can reach Discard.
pub(crate) const SCROLL_CANCEL_MOMENTUM_GRACE: Duration = Duration::from_millis(1500);
/// How many recent frame joins the window remembers for its join ticks.
pub(crate) const RECENT_JOINS_MAX: usize = 64;

/// Downscaled slice for the live preview: the whole frame for the first
/// one, else only the newly revealed bottom `new_rows`. Runs inside the
/// existing `spawn_blocking` judge, never on the UI thread.
pub(crate) fn preview_rows(frame: &image::RgbaImage, new_rows: Option<u32>) -> image::RgbaImage {
    let (fw, fh) = frame.dimensions();
    let rows = new_rows.map_or(fh, |n| n.min(fh));
    if rows == 0 || fw == 0 {
        return image::RgbaImage::new(PREVIEW_STRIP_W, 0);
    }
    // Only the newest PREVIEW_STRIP_MAX_H strip rows are ever kept: on a
    // narrow region (upscaled to the strip width) scale just the source
    // rows that become them, never the whole frame.
    let kept_src_rows =
        (u64::from(PREVIEW_STRIP_MAX_H) * u64::from(fw)).div_ceil(u64::from(PREVIEW_STRIP_W));
    let rows = rows.min(u32::try_from(kept_src_rows).unwrap_or(u32::MAX).max(1));
    let scale = PREVIEW_STRIP_W as f32 / fw as f32;
    let h = ((rows as f32 * scale).round() as u32).max(1);
    resize_rows_triangle(frame, fh - rows..fh, PREVIEW_STRIP_W, h)
}

/// Append newly revealed preview rows under the existing strip, keeping
/// at most `PREVIEW_STRIP_MAX_H` of the newest rows.
pub(crate) fn append_preview_rows(
    strip: Option<image::RgbaImage>,
    added: image::RgbaImage,
) -> image::RgbaImage {
    let Some(prev) = strip else {
        return keep_tail(added);
    };
    if added.height() == 0 {
        return prev;
    }
    let added = keep_tail(added);
    // Only the part of `prev` that stays above `added` is copied.
    let keep_prev = prev
        .height()
        .min(PREVIEW_STRIP_MAX_H.saturating_sub(added.height()));
    let mut out = image::RgbaImage::new(PREVIEW_STRIP_W, keep_prev + added.height());
    let prev_tail =
        image::imageops::crop_imm(&prev, 0, prev.height() - keep_prev, prev.width(), keep_prev);
    image::imageops::replace(&mut out, &*prev_tail, 0, 0);
    image::imageops::replace(&mut out, &added, 0, i64::from(keep_prev));
    out
}

fn keep_tail(img: image::RgbaImage) -> image::RgbaImage {
    if img.height() <= PREVIEW_STRIP_MAX_H {
        return img;
    }
    let y = img.height() - PREVIEW_STRIP_MAX_H;
    image::imageops::crop_imm(&img, 0, y, img.width(), PREVIEW_STRIP_MAX_H).to_image()
}

/// True after a first Cancel until it is answered: Discard (a second
/// press), Keep Going, or a new frame once the momentum grace is over
/// (the user carried on scrolling; [`SCROLL_CANCEL_MOMENTUM_GRACE`]).
/// There is no time limit (WCAG 2.2.1): a slow pointer or switch user
/// can always reach Discard.
pub(crate) fn cancel_armed(session: &crate::app::ScrollSession) -> bool {
    session.cancel_armed_at.is_some()
}

/// Whether the session must stop before taking another frame: one more
/// could take the stitch past its height cap (a stitch over the cap
/// fails whole, `OutputTooTall`, losing every frame), or its frames
/// already hold more than [`SCROLL_MAX_FRAME_BYTES`]. `stitched_rows` is
/// the judge's running estimate of the stitched height.
pub(crate) fn scroll_session_full(session: &crate::app::ScrollSession) -> bool {
    let cap = readshot_core::scroll_stitch::StitchConfig::default().max_output_height;
    let next = session.frames.last().map_or(0, |f| f.height());
    let bytes: usize = session.frames.iter().map(|f| f.as_raw().len()).sum();
    session.stitched_rows.saturating_add(next) > cap || bytes > SCROLL_MAX_FRAME_BYTES
}

/// Process in-order completed captures. Frames needing a motion
/// verdict are compared against the previous accepted frame on a
/// blocking worker — the SAD scan over a Retina-sized region is tens
/// of milliseconds of pixel reads, far too much for the UI thread at
/// 8 fps. Draining pauses while a verdict is outstanding (so frames
/// stay chronological) and resumes from the `ScrollFrameJudged` arm.
pub(crate) fn drain_ready_scroll_frames(session: &mut crate::app::ScrollSession) -> Task<Message> {
    // After Stop the frames belong to the stitch task; nothing more may
    // join the session (or its preview strip).
    if session.stopping || session.judge_in_flight.is_some() {
        return Task::none();
    }
    loop {
        if scroll_session_full(session) {
            return Task::done(Message::Scroll(ScrollMsg::StopRequested));
        }
        let Some(result) = session
            .pending_frames
            .remove(&session.next_frame_seq_to_process)
        else {
            break;
        };
        let seq = session.next_frame_seq_to_process;
        session.next_frame_seq_to_process = seq.saturating_add(1);
        match result {
            Ok(image) => {
                let Some(prev) = session.frames.last().cloned() else {
                    // First frame — accepted unconditionally. Its
                    // preview slice is computed once, synchronously.
                    let rows = preview_rows(&image, None);
                    accept_scroll_frame(session, image, Some(rows), None);
                    continue;
                };
                // The frame just before this one, when the judge refused
                // it: a scroll back up past any overlap with `prev` still
                // places backward against it.
                let recent = session.last_refused.clone();
                session.judge_in_flight = Some(seq);
                return Task::perform(
                    async move {
                        tokio::task::spawn_blocking(move || {
                            // Motion verdict and the preview slice are
                            // both computed here, off the UI thread.
                            let same_dims = prev.dimensions() == image.dimensions();
                            let motion = scroll_motion(&prev, &image);
                            let offset = match motion {
                                ScrollMotion::Down(dy) => Some(dy),
                                ScrollMotion::Back | ScrollMotion::Unplaced => None,
                            };
                            let moved = !same_dims
                                || offset.is_some_and(|dy| dy >= SCROLL_MIN_ACCEPTED_MOTION_PX);
                            let unplaced =
                                same_dims && counts_as_unplaced(motion, recent.as_deref(), &image);
                            let rows = moved.then(|| {
                                preview_rows(&image, if same_dims { offset } else { None })
                            });
                            (image, moved, offset, rows, unplaced)
                        })
                        .await
                        .ok()
                    },
                    move |judged| match judged {
                        Some((image, moved, offset, rows, unplaced)) => {
                            Message::Scroll(ScrollMsg::FrameJudged {
                                seq,
                                image: Some(image),
                                moved,
                                offset,
                                rows,
                                unplaced,
                            })
                        }
                        None => Message::Scroll(ScrollMsg::FrameJudged {
                            seq,
                            image: None,
                            moved: false,
                            offset: None,
                            rows: None,
                            unplaced: false,
                        }),
                    },
                );
            }
            Err(e) => {
                tracing::warn!(target: readshot_core::log::cat::CAPTURE, "frame capture failed: {e}");
                session.no_motion_count += 1;
            }
        }
    }
    Task::none()
}

/// Append an accepted frame and refresh the live-preview strip.
/// `rows` is the frame's downscaled preview slice (computed off the UI
/// thread); `offset` is the measured scroll motion vs. the previous
/// accepted frame (`None` for the first frame or a size change, which
/// counts the frame's full height).
pub(crate) fn accept_scroll_frame(
    session: &mut crate::app::ScrollSession,
    image: impl Into<std::sync::Arc<image::RgbaImage>>,
    rows: Option<image::RgbaImage>,
    offset: Option<u32>,
) {
    let image = image.into();
    if let Some(r) = rows {
        session.last_frame_rows_scaled = (image.height() as f32 * PREVIEW_STRIP_W as f32
            / image.width().max(1) as f32)
            .round() as u32;
        // Every slice after the first is joined to the one above it.
        if session.preview_strip.is_some() && r.height() > 0 {
            if session.recent_join_heights.len() == RECENT_JOINS_MAX {
                session.recent_join_heights.pop_front();
            }
            session.recent_join_heights.push_back(r.height());
        }
        let strip = append_preview_rows(session.preview_strip.take(), r);
        // Cache a GUI Handle once per accepted frame so the window's
        // live preview doesn't re-clone the strip on every redraw.
        session.preview_handle = Some(readshot_gpui::widget::image::Handle::from_rgba(
            strip.width(),
            strip.height(),
            strip.as_raw().clone(),
        ));
        session.preview_strip = Some(strip);
    }
    session.stitched_rows = session
        .stitched_rows
        .saturating_add(offset.unwrap_or(image.height()));
    session.no_motion_count = 0;
    session.unplaced_in_a_row = 0;
    session.last_refused = None;
    // Scrolling on answers an armed Cancel with "keep going"; momentum
    // frames right after the click don't.
    if session
        .cancel_armed_at
        .is_some_and(|at| at.elapsed() >= SCROLL_CANCEL_MOMENTUM_GRACE)
    {
        session.cancel_armed_at = None;
    }
    session.frames.push(image);
    session.frame_tick = session.frame_tick.wrapping_add(1);
    session.last_frame_at = Some(std::time::Instant::now());
    // Session never auto-stops on stillness — the user explicitly
    // clicks Stop & Stitch (or Cancel) when they're done.
}

/// Returns true only when adjacent captures appear to have vertical
/// scroll movement, not merely changed pixels. This prevents repeated
/// frames caused by blinking carets, hover states, timers, or video
/// from entering the final stitch. The judge worker inlines the same
/// rule so it can reuse the measured offset for the preview strip.
#[cfg(test)]
pub(crate) fn frame_has_scroll_motion(a: &image::RgbaImage, b: &image::RgbaImage) -> bool {
    if a.dimensions() != b.dimensions() {
        return true;
    }
    scroll_motion_offset(a, b).is_some_and(|dy| dy >= SCROLL_MIN_ACCEPTED_MOTION_PX)
}

/// The live judge's verdict on a frame against the last accepted one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ScrollMotion {
    /// The page moved down by this many px (0 = a still page).
    Down(u32),
    /// The page went back up: never new content.
    Back,
    /// No offset explains the change: a sideways move, a jump past any
    /// overlap with the last frame, or content that changed outright.
    Unplaced,
}

/// The downward scroll (px) from `a` to `b`, or `None` when `b` isn't
/// `a` scrolled down: a different size, a scroll back up, a sideways
/// move, or a change no offset explains clearly. `Some(0)` is a still
/// page. See [`scroll_motion`].
#[cfg(test)]
pub(crate) fn scroll_motion_offset(a: &image::RgbaImage, b: &image::RgbaImage) -> Option<u32> {
    match scroll_motion(a, b) {
        ScrollMotion::Down(dy) => Some(dy),
        ScrollMotion::Back | ScrollMotion::Unplaced => None,
    }
}

/// Judge `b` against `a`.
///
/// - A lower-middle template is searched both ways
///   ([`template_motion`]). An exact downward match is taken as it is.
/// - A downward match that isn't exact is checked against the reverse
///   placement: if `a` places below `b`
///   ([`readshot_core::scroll_stitch::place_by_overlap`] of `b` then
///   `a`), the page went back up, even though a line-aligned candidate
///   looked like a scroll down.
/// - When the template finds no downward scroll, the stitcher's own
///   placement decides: its bottom strip still overlaps after a move of
///   up to the frame height minus the strip, which the template (at two
///   thirds) can't see. So the judge keeps every frame the stitcher can
///   place.
/// - Otherwise the frame is a scroll back up only when the reverse
///   placement places it exactly (this also covers moves past the
///   template's upward window), a still page when the bottom strip or
///   most detailed rows match in place ([`looks_still`]: a video or a
///   spinner moving), and else [`ScrollMotion::Unplaced`]: only that
///   last one counts towards the "scrolled too fast" hint.
pub(crate) fn scroll_motion(a: &image::RgbaImage, b: &image::RgbaImage) -> ScrollMotion {
    use readshot_core::scroll_stitch::{place_by_overlap, place_exactly_by_overlap, StitchConfig};
    let (verdict, exact) = template_motion(a, b);
    if a.dimensions() != b.dimensions() {
        return verdict;
    }
    let config = StitchConfig::default();
    // `a` sits exactly below `b`: the page went back up. Exact, so a
    // line-aligned look-alike on unrelated content never counts.
    let went_back_up = || {
        place_exactly_by_overlap(b, a, &config)
            .is_some_and(|dy| dy >= SCROLL_MIN_ACCEPTED_MOTION_PX)
    };
    match verdict {
        ScrollMotion::Down(dy)
            if dy >= SCROLL_MIN_ACCEPTED_MOTION_PX && !exact && went_back_up() =>
        {
            ScrollMotion::Back
        }
        ScrollMotion::Down(_) => verdict,
        // The template's Back is trusted only when the exact reverse
        // placement agrees: a local change across the template strip (a
        // video) can make an upward candidate stand out on a still page.
        ScrollMotion::Back | ScrollMotion::Unplaced => match place_by_overlap(a, b, &config) {
            Some(dy) if dy >= SCROLL_MIN_ACCEPTED_MOTION_PX => ScrollMotion::Down(dy),
            _ if went_back_up() => ScrollMotion::Back,
            // The bottom strip sits still: a local change above it.
            Some(dy) => ScrollMotion::Down(dy),
            None if looks_still(a, b) => ScrollMotion::Down(0),
            None => ScrollMotion::Unplaced,
        },
    }
}

/// Whether a frame judged `motion` against the last accepted frame counts
/// towards the "scrolled too fast" hint: no offset placed it, and it is
/// not a scroll back up against `recent`, the frame just before it (when
/// the judge refused that one). A long scroll back up runs past any
/// overlap with the last accepted frame, but each frame still places
/// backward against the one before it; a jump down past the overlap
/// doesn't.
pub(crate) fn counts_as_unplaced(
    motion: ScrollMotion,
    recent: Option<&image::RgbaImage>,
    image: &image::RgbaImage,
) -> bool {
    motion == ScrollMotion::Unplaced
        && recent.is_none_or(|r| scroll_motion(r, image) != ScrollMotion::Back)
}

/// True when most rows of `a` that carry detail are unchanged, in place,
/// in `b`: a still page where something local (a video, a spinner, an
/// animated ad) moves. Flat rows (blank space) are left out, since they
/// match at any offset and say nothing about motion.
pub(crate) fn looks_still(a: &image::RgbaImage, b: &image::RgbaImage) -> bool {
    if a.dimensions() != b.dimensions() {
        return false;
    }
    let (w, h) = a.dimensions();
    let (ra, rb) = (a.as_raw(), b.as_raw());
    let row_bytes = w as usize * 4;
    let step = 4 * 4; // every 4th pixel
    let samples = u64::from(w.div_ceil(4)) * 3;
    let (mut detailed, mut unchanged) = (0u32, 0u32);
    for y in (0..h).step_by(2) {
        let start = y as usize * row_bytes;
        let row_a = &ra[start..start + row_bytes];
        let row_b = &rb[start..start + row_bytes];
        let (mut lo, mut hi, mut diff) = (u8::MAX, u8::MIN, 0u64);
        let mut i = 0;
        while i < row_bytes {
            lo = lo.min(row_a[i]).min(row_a[i + 1]).min(row_a[i + 2]);
            hi = hi.max(row_a[i]).max(row_a[i + 1]).max(row_a[i + 2]);
            diff += u64::from(row_a[i].abs_diff(row_b[i]))
                + u64::from(row_a[i + 1].abs_diff(row_b[i + 1]))
                + u64::from(row_a[i + 2].abs_diff(row_b[i + 2]));
            i += step;
        }
        if hi - lo < 16 {
            continue;
        }
        detailed += 1;
        if diff <= samples * readshot_core::scroll_stitch::MATCH_EXACT_MEAN_DIFF {
            unchanged += 1;
        }
    }
    detailed > 0 && unchanged * 2 > detailed
}

/// The template search alone: a strip at two thirds of `a`, searched
/// both ways in `b`. Only downward motion may join the stitch, so an
/// upward best match is [`ScrollMotion::Back`] rather than read as the
/// nearest downward one, and a best match that doesn't stand out
/// ([`StripSearch::best`]) is
/// [`ScrollMotion::Unplaced`].
fn template_motion(a: &image::RgbaImage, b: &image::RgbaImage) -> (ScrollMotion, bool) {
    if a.dimensions() != b.dimensions() {
        return (ScrollMotion::Unplaced, false);
    }
    let (w, h) = a.dimensions();
    if w == 0 || h == 0 {
        return (ScrollMotion::Unplaced, false);
    }
    let strip_h = (h / 8).clamp(16, 80).min(h / 3).max(1);
    if strip_h >= h {
        return (ScrollMotion::Unplaced, false);
    }
    // Use the lower-middle content region. It usually avoids sticky
    // headers while leaving room above it for downward scroll and
    // below it to recognise a scroll back up.
    let template_y = ((h * 2) / 3).min(h.saturating_sub(strip_h));
    // Downward as far as the template can go; larger moves fall back on
    // the stitcher's placement (`scroll_motion`).
    let max_down = template_y;
    let max_up = h - strip_h - template_y;
    let search = StripSearch {
        a: &SummedRows::new(a, template_y..template_y + strip_h, 4),
        top: template_y,
        height: strip_h,
        b: &SummedRows::new(b, 0..h, 4),
        stride_y: 2,
    };
    // Scan outward from no motion, down before up. Equal-cost ties keep the
    // smaller motion, so blank/repeated content does not look like a scroll.
    let candidates = std::iter::once(template_y).chain((1..=max_down.max(max_up)).flat_map(|k| {
        let down = (k <= max_down).then(|| template_y - k);
        let up = (k <= max_up).then(|| template_y + k);
        down.into_iter().chain(up)
    }));
    let Some(found) = search.best(candidates, Accept::Any) else {
        return (ScrollMotion::Unplaced, false);
    };
    // A strip found lower than it was: the page moved down the screen
    // (scrolled back up).
    if found.y > template_y {
        return (ScrollMotion::Back, false);
    }
    // Subsampled rows can tie the true offset with its neighbour; settle
    // an exact tie at full resolution, as the stitcher does.
    let y = search.settle_tie(found, |y| y <= template_y);
    (ScrollMotion::Down(template_y - y), found.exact)
}

/// Run the stitching algorithm on a background thread so it doesn't
/// block the GUI event loop. Stitching a long scroll can take a
/// hundred ms or two — fine in a worker, not fine on the UI thread.
pub(crate) async fn stitch_frames_async(
    frames: Vec<std::sync::Arc<image::RgbaImage>>,
) -> Result<image::RgbaImage, String> {
    tokio::task::spawn_blocking(move || {
        // By stop time the session is the only owner of almost every
        // frame Arc, so unwrapping is copy-free; a frame still held by
        // an in-flight judge task falls back to one clone.
        let frames: Vec<image::RgbaImage> = frames
            .into_iter()
            .map(|f| std::sync::Arc::try_unwrap(f).unwrap_or_else(|arc| (*arc).clone()))
            .collect();
        readshot_core::scroll_stitch::stitch_scrolling(
            &frames,
            readshot_core::scroll_stitch::StitchConfig::default(),
        )
        .map_err(|e| e.to_string())
    })
    .await
    .map_err(|e| e.to_string())?
}

/// Close (and forget) whichever of the session's HUD and region
/// windows are still open.
fn close_scroll_windows(state: &mut App, session: &crate::app::ScrollSession) -> Task<Message> {
    let mut tasks: Vec<Task<Message>> = Vec::new();
    for id in [session.hud_window_id, session.region_window_id]
        .into_iter()
        .flatten()
    {
        state.windows.forget(id);
        tasks.push(window::close(id));
    }
    Task::batch(tasks)
}

/// Every [`ScrollMsg`]: `update` hands each `Message::Scroll` here.
pub(crate) fn handle_scroll_message(state: &mut App, message: ScrollMsg) -> Task<Message> {
    match message {
        ScrollMsg::HudWindowReady(id) => {
            if let Some(session) = state.scroll_session.as_mut() {
                session.hud_window_id = Some(id);
            }
            Task::none()
        }

        ScrollMsg::RegionWindowReady(id) => {
            // Enable mouse passthrough so scroll wheel events fall
            // through to the page underneath. Without this, the
            // always-on-top transparent window would swallow scrolls.
            window::enable_mouse_passthrough(id)
        }

        ScrollMsg::HudDragRequested => {
            match state.scroll_session.as_ref().and_then(|s| s.hud_window_id) {
                Some(id) => window::drag(id),
                None => Task::none(),
            }
        }

        ScrollMsg::Tick => on_scroll_tick(state),

        ScrollMsg::Frame { seq, result } => on_scroll_frame(state, seq, result),

        ScrollMsg::FrameJudged {
            seq,
            image,
            moved,
            offset,
            rows,
            unplaced,
        } => on_frame_judged(state, seq, image, (moved, unplaced), offset, rows),

        ScrollMsg::CancelRequested => on_scroll_cancel(state),

        ScrollMsg::KeepGoing => {
            if let Some(session) = state.scroll_session.as_mut() {
                session.cancel_armed_at = None;
            }
            Task::none()
        }

        ScrollMsg::StopRequested => on_scroll_stop(state),

        ScrollMsg::Stitched(result) => on_scroll_stitched(state, result),
    }
}

/// `ScrollMsg::Tick`.
fn on_scroll_tick(state: &mut App) -> Task<Message> {
    let Some(session) = state.scroll_session.as_mut() else {
        return Task::none();
    };
    if session.stopping || session.capture_in_flight >= SCROLL_MAX_CONCURRENT_CAPTURES {
        return Task::none();
    }
    if session.frames.len() >= SCROLL_MAX_FRAMES || scroll_session_full(session) {
        return Task::done(Message::Scroll(ScrollMsg::StopRequested));
    }
    let queued = session.pending_frames.len() + usize::from(session.judge_in_flight.is_some());
    if queued >= SCROLL_MAX_QUEUED_FRAMES {
        return Task::none();
    }
    session.capture_in_flight += 1;
    session.next_capture_seq = session.next_capture_seq.saturating_add(1);
    let seq = session.next_capture_seq;
    let coord = state.coordinator.clone();
    let request = readshot_capture::CaptureRequest {
        display_id: session.display_id.clone(),
        rect: session.rect,
        scale: session.scale,
        hide_cursor: true,
    };
    Task::perform(
        async move { coord.capture_region(request).await },
        move |result| {
            Message::Scroll(ScrollMsg::Frame {
                seq,
                result: result.map_err(|e| e.to_string()),
            })
        },
    )
}

/// `ScrollMsg::Frame`.
fn on_scroll_frame(
    state: &mut App,
    seq: u64,
    result: Result<image::RgbaImage, String>,
) -> Task<Message> {
    let Some(session) = state.scroll_session.as_mut() else {
        return Task::none();
    };
    session.capture_in_flight = session.capture_in_flight.saturating_sub(1);
    // A capture still in flight at Stop is dropped: it isn't in
    // the stitch input, so it mustn't reach the preview either.
    if session.stopping || seq < session.next_frame_seq_to_process {
        return Task::none();
    }
    session.pending_frames.insert(seq, result);
    drain_ready_scroll_frames(session)
}

/// `ScrollMsg::FrameJudged`.
fn on_frame_judged(
    state: &mut App,
    seq: u64,
    image: Option<image::RgbaImage>,
    (moved, unplaced): (bool, bool),
    offset: Option<u32>,
    rows: Option<image::RgbaImage>,
) -> Task<Message> {
    let Some(session) = state.scroll_session.as_mut() else {
        return Task::none();
    };
    // A verdict from a cancelled/replaced session is stale, and
    // one landing after Stop is too (Stop clears the in-flight
    // judge; `stopping` is checked explicitly as well).
    if session.stopping || session.judge_in_flight != Some(seq) {
        return Task::none();
    }
    session.judge_in_flight = None;
    match image {
        Some(image) if moved => accept_scroll_frame(session, image, rows, offset),
        refused => {
            session.last_refused = refused.map(std::sync::Arc::new);
            session.no_motion_count += 1;
            // Only frames no offset explains count: a still page or a
            // scroll back up ends the run.
            session.unplaced_in_a_row = if unplaced {
                session.unplaced_in_a_row.saturating_add(1)
            } else {
                0
            };
        }
    }
    drain_ready_scroll_frames(session)
}

/// `ScrollMsg::CancelRequested`.
fn on_scroll_cancel(state: &mut App) -> Task<Message> {
    // Two-click cancel guard. Discarding a session that
    // already accumulated frames is destructive (the captured
    // frames are dropped on the floor), so the first click
    // arms the cancel and the window offers "Discard N Frames"
    // + "Keep Going". A second click actually discards; Keep
    // Going (or a new frame) disarms it. The prompt has no time
    // limit (WCAG 2.2.1).
    let Some(session) = state.scroll_session.as_mut() else {
        return Task::none();
    };
    // The frames already belong to the stitch task — nothing
    // left to discard, and the window shows "Stitching…".
    if session.stopping {
        return Task::none();
    }
    // Pristine sessions (only the first auto-captured frame)
    // skip the confirm — nothing of value to lose.
    let has_real_content = session.frames.len() > 1;
    if has_real_content && !cancel_armed(session) {
        session.cancel_armed_at = Some(std::time::Instant::now());
        return Task::none();
    }
    let Some(session) = state.scroll_session.take() else {
        return Task::none();
    };
    state.last_capture_status = Some(Status::new(
        StatusTone::Notice,
        "Scrolling capture cancelled.",
    ));
    close_scroll_windows(state, &session)
}

/// `ScrollMsg::StopRequested`.
fn on_scroll_stop(state: &mut App) -> Task<Message> {
    let Some(session) = state.scroll_session.as_mut() else {
        return Task::none();
    };
    if session.stopping {
        return Task::none();
    }
    // Nothing captured yet (still Waiting): there is nothing to
    // stitch, so Stop / esc ends the session like Cancel rather
    // than reporting a failed zero-frame stitch.
    if session.frames.is_empty() && session.preview_handle.is_none() {
        let Some(session) = state.scroll_session.take() else {
            return Task::none();
        };
        state.last_capture_status = Some(Status::new(
            StatusTone::Notice,
            "Scrolling capture cancelled.",
        ));
        return close_scroll_windows(state, &session);
    }
    session.stopping = true;
    session.cancel_armed_at = None;
    session.stitch_frame_count = session.frames.len();
    let frames = std::mem::take(&mut session.frames);
    // Drop buffered captures and any outstanding verdict: they
    // aren't part of the stitch and must not touch the preview.
    session.pending_frames.clear();
    session.judge_in_flight = None;
    let region_id = session.region_window_id.take();
    // Close only the region outline now. The scroll window stays
    // open through the stitch so it can show "Stitching…" (and
    // "limit reached"); `ScrollCaptureStitched` closes it.
    let mut tasks: Vec<Task<Message>> = Vec::new();
    if let Some(id) = region_id {
        state.windows.forget(id);
        tasks.push(window::close(id));
    }
    tasks.push(Task::perform(stitch_frames_async(frames), |r| {
        Message::Scroll(ScrollMsg::Stitched(r.map_err(|e| e.to_string())))
    }));
    Task::batch(tasks)
}

/// `ScrollMsg::Stitched`.
fn on_scroll_stitched(state: &mut App, result: Result<image::RgbaImage, String>) -> Task<Message> {
    // No session means it was torn down while stitching (e.g.
    // cancelled out-of-band): the result is stale, drop it.
    let Some(session) = state.scroll_session.take() else {
        tracing::debug!(target: readshot_core::log::cat::CAPTURE, "dropping stitch result: no session");
        return Task::none();
    };
    let display_scale = session.scale;
    let display_bounds = session.display_size;
    // The scroll window stayed open through the stitch; close it
    // now on both outcomes. Stop already closed the region
    // outline, but close it too if it is somehow still live.
    let close_hud = close_scroll_windows(state, &session);
    match result {
        Ok(image) => {
            // Shared with the History save: a tall one takes a tenth of a
            // second to copy.
            let image = std::sync::Arc::new(image);
            let (w, h) = (image.width(), image.height());
            // Kept in History like any other capture (when History is
            // on), through the same save and the same one OCR.
            let record = history_record_for_capture(
                &image,
                &session.display_id,
                state.preferences.history_retention,
            );
            let shared_session = record.as_ref().map(|_| crate::editor::next_session_id());
            let history_task = if record.is_some() {
                persist_history_task(
                    state.coordinator.clone(),
                    std::sync::Arc::clone(&image),
                    record.clone(),
                    state.preferences.history_retention,
                    state.preferences.clone(),
                    shared_session,
                )
            } else {
                Task::none()
            };
            let mut ed = super::capture_ops::new_capture_editor(
                image,
                record,
                shared_session,
                display_scale,
            );
            ed.set_status(
                StatusTone::Success,
                format!("Scrolling capture stitched into {w}\u{a0}×\u{a0}{h}\u{a0}px."),
            );
            Task::batch([
                close_hud,
                history_task,
                open_editor_window_replacing(state, ed, display_bounds),
            ])
        }
        Err(e) => {
            state.last_capture_status = Some(Status::new(
                StatusTone::Error,
                super::history_ops::friendly_string_error_with(
                    "stitch the scrolling capture",
                    &e.to_string(),
                    Some(SCROLL_RETRY_HINT),
                ),
            ));
            tracing::warn!(target: readshot_core::log::cat::CAPTURE, "stitch failed: {e}");
            close_hud
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_narrow_region_scales_only_the_rows_the_strip_keeps() {
        // An 8 px wide, 1600 px tall frame (a 4 pt region at 2x) would
        // upscale to 340 x 68000 (about 92 MB); only the newest 4096
        // strip rows are ever kept, so only their source rows scale.
        let mut frame = image::RgbaImage::from_pixel(8, 1600, image::Rgba([0, 0, 255, 255]));
        for y in 1500..1600 {
            for x in 0..8 {
                frame.put_pixel(x, y, image::Rgba([255, 0, 0, 255]));
            }
        }
        let rows = preview_rows(&frame, None);
        assert_eq!(rows.width(), PREVIEW_STRIP_W);
        assert!(
            rows.height() <= PREVIEW_STRIP_MAX_H + PREVIEW_STRIP_W / 8,
            "{} rows scaled",
            rows.height()
        );
        // It is the bottom of the frame: the newest rows.
        assert_eq!(rows.get_pixel(0, rows.height() - 1).0, [255, 0, 0, 255]);
        // Appending keeps the cap without building the whole join.
        let strip = append_preview_rows(None, rows);
        assert_eq!(strip.height(), PREVIEW_STRIP_MAX_H);
        let more = preview_rows(&frame, Some(1000));
        let strip = append_preview_rows(Some(strip), more);
        assert_eq!(strip.height(), PREVIEW_STRIP_MAX_H);
        assert_eq!(strip.get_pixel(0, strip.height() - 1).0, [255, 0, 0, 255]);
    }

    #[test]
    fn preview_rows_scale_to_strip_width() {
        let frame = image::RgbaImage::from_pixel(680, 400, image::Rgba([255, 0, 0, 255]));
        assert_eq!(
            preview_rows(&frame, None).dimensions(),
            (PREVIEW_STRIP_W, 200)
        );
        assert_eq!(
            preview_rows(&frame, Some(100)).dimensions(),
            (PREVIEW_STRIP_W, 50)
        );
    }

    #[test]
    fn strip_appends_and_keeps_the_newest_rows_when_capped() {
        let a = image::RgbaImage::new(PREVIEW_STRIP_W, 200);
        let s = append_preview_rows(None, a.clone());
        let s = append_preview_rows(Some(s), image::RgbaImage::new(PREVIEW_STRIP_W, 50));
        assert_eq!(s.height(), 250);
        let big = image::RgbaImage::new(PREVIEW_STRIP_W, 3000);
        let s = append_preview_rows(Some(append_preview_rows(None, big.clone())), big);
        assert_eq!(s.height(), PREVIEW_STRIP_MAX_H);
    }

    /// A page of text-like rows, `h` px of it from row `y`.
    fn page(w: u32, y: u32, h: u32) -> image::RgbaImage {
        image::RgbaImage::from_fn(w, h, |x, row| {
            let y = row + y;
            let mut n = (x / 5).wrapping_mul(0x9e37_79b9) ^ (y / 3).wrapping_mul(0x85eb_ca6b);
            n = (n ^ (n >> 15)).wrapping_mul(0x2c1b_3c6d);
            let ink = y % 24 < 14 && (n >> 13) & 3 == 0;
            let v = if ink { (n >> 24) as u8 } else { 250 };
            image::Rgba([v, v, v, 255])
        })
    }

    /// What one captured frame costs the judge's worker and the UI thread
    /// while scrolling. A manual benchmark: it prints, `cargo test
    /// --release -p readshot-app --lib time_to_judge -- --ignored
    /// --nocapture`.
    #[test]
    #[ignore = "measurement; run in release"]
    fn time_to_judge_a_scroll_frame() {
        fn median(name: &str, mut work: impl FnMut()) {
            work();
            let mut ms: Vec<f64> = (0..7)
                .map(|_| {
                    let t = std::time::Instant::now();
                    work();
                    t.elapsed().as_secs_f64() * 1e3
                })
                .collect();
            ms.sort_by(f64::total_cmp);
            println!("{name:<44} median {:>8.2} ms  min {:>8.2} ms", ms[3], ms[0]);
        }
        for (w, h) in [(1200, 900), (2880, 1800)] {
            let a = page(w, 1000, h);
            for (what, y) in [
                ("down 180", 1180),
                ("still", 1000),
                ("back up 90", 910),
                ("jump past overlap", 9000),
            ] {
                let b = page(w, y, h);
                println!("{w}x{h} {what}: {:?}", scroll_motion(&a, &b));
                median(&format!("judge {w}x{h} {what}"), || {
                    std::hint::black_box(scroll_motion(&a, &b));
                });
            }
            median(&format!("preview {w}x{h} whole frame"), || {
                std::hint::black_box(preview_rows(&a, None));
            });
            median(&format!("preview {w}x{h} 180 new rows"), || {
                std::hint::black_box(preview_rows(&a, Some(180)));
            });
        }
        // What the UI thread does for each accepted frame of a long page.
        let mut session = crate::app::ScrollSession::new(
            "display".into(),
            readshot_core::geom::Rect::from_xywh(0.0, 0.0, 2880.0, 1800.0).unwrap(),
            1.0,
        );
        let frame = std::sync::Arc::new(page(2880, 0, 1800));
        let long = image::RgbaImage::new(PREVIEW_STRIP_W, PREVIEW_STRIP_MAX_H);
        accept_scroll_frame(&mut session, frame.clone(), Some(long), None);
        let rows = preview_rows(&frame, Some(180));
        median("accept a frame, full strip, 180 new rows", || {
            accept_scroll_frame(&mut session, frame.clone(), Some(rows.clone()), Some(180));
        });
    }
}
