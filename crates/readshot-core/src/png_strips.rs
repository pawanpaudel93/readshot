//! A PNG encoder that compresses strips of rows on a few threads.
//!
//! The result is an ordinary PNG. Each strip is a run of deflate blocks
//! that refers to nothing before it and ends on a byte boundary (a sync
//! flush), so the strips joined in order are one zlib stream, and each one
//! goes out as an IDAT chunk of its own. The bytes don't depend on how
//! many threads made them.

use std::io;
use std::ops::Range;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Mutex, MutexGuard, PoisonError};

use flate2::{Compress, Compression, Crc, FlushCompress, Status};
use image::RgbaImage;

/// Filtered bytes per strip. A strip can't refer back into the one before
/// it; at this size that costs about 0.1 %.
const STRIP_BYTES: usize = 2 << 20;

/// Most threads that encode at once in a process, unless more encodes than
/// this run: each has its caller's own thread.
const MAX_THREADS: usize = 8;

/// Deflate levels per filter choice. Unfiltered UI content gains next to
/// nothing past 6; filtered (photographic) content still does at 7, and
/// past that a level costs far more time than the 1-2 % it saves.
const LEVEL_UNFILTERED: u32 = 6;
const LEVEL_ADAPTIVE: u32 = 7;
const LEVEL_SAMPLE: u32 = 1;

/// Encode `img`, which must not be empty, as RGB when `opaque`, else RGBA.
pub(crate) fn encode(img: &RgbaImage, opaque: bool) -> io::Result<Vec<u8>> {
    let cores = std::thread::available_parallelism().map_or(1, usize::from);
    encode_on(&Rows::of(img, opaque), cores.min(MAX_THREADS))
}

/// A thread that is encoding, counted for as long as this lives. Encodes
/// that overlap share the cores: helpers leave when there are more threads
/// than cores, and an encode still at work takes on new ones when there
/// are fewer.
struct Working(());

static WORKING: Mutex<usize> = Mutex::new(0);

impl Working {
    fn count() -> MutexGuard<'static, usize> {
        WORKING.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The thread that asked for the encode: never refused.
    fn caller() -> Self {
        *Self::count() += 1;
        Self(())
    }

    /// One more thread, if fewer than `limit` are encoding.
    fn helper(limit: usize) -> Option<Self> {
        let mut count = Self::count();
        (*count < limit).then(|| {
            *count += 1;
            Self(())
        })
    }

    /// Whether this helper should go on: not when over `limit` threads are
    /// encoding. One that shouldn't is no longer counted.
    fn stay(self, limit: usize) -> Option<Self> {
        let mut count = Self::count();
        if *count <= limit {
            return Some(self);
        }
        *count -= 1;
        std::mem::forget(self);
        None
    }
}

impl Drop for Working {
    fn drop(&mut self) {
        *Self::count() -= 1;
    }
}

/// Encode with at most `limit` threads, this one included.
fn encode_on(rows: &Rows<'_>, limit: usize) -> io::Result<Vec<u8>> {
    let strips = rows.strips();
    let next = AtomicUsize::new(0);
    let done: Mutex<Vec<Option<Strip>>> = Mutex::new((0..strips).map(|_| None).collect());
    // Compress the next strip; false when none is left.
    let step = |scratch: &mut Vec<u8>| -> io::Result<bool> {
        let i = next.fetch_add(1, Ordering::Relaxed);
        if i >= strips {
            return Ok(false);
        }
        let strip = rows.compress_strip(i, scratch)?;
        done.lock().unwrap_or_else(PoisonError::into_inner)[i] = Some(strip);
        Ok(true)
    };
    let help = |mut working: Working| {
        let mut scratch = Vec::new();
        // A strip that fails is missing below.
        while let Ok(true) = step(&mut scratch) {
            match working.stay(limit) {
                Some(still) => working = still,
                None => return,
            }
        }
    };
    std::thread::scope(|s| -> io::Result<()> {
        let _working = Working::caller();
        let mut scratch = Vec::new();
        loop {
            // This thread takes a strip as well, so whatever the helpers
            // leave, or the system refuses to start, still gets done.
            let left = strips.saturating_sub(next.load(Ordering::Relaxed));
            for _ in 1..left {
                let Some(working) = Working::helper(limit) else {
                    break;
                };
                let thread = std::thread::Builder::new();
                if thread.spawn_scoped(s, move || help(working)).is_err() {
                    break;
                }
            }
            if !step(&mut scratch)? {
                return Ok(());
            }
        }
    })?;
    let done = done.into_inner().unwrap_or_else(PoisonError::into_inner);

    let size: usize = done.iter().flatten().map(|s| s.deflated.len() + 12).sum();
    let mut out = Vec::with_capacity(size + 100);
    out.extend_from_slice(b"\x89PNG\r\n\x1a\n");
    let (width, height) = rows.img.dimensions();
    let mut header = Vec::with_capacity(13);
    header.extend_from_slice(&width.to_be_bytes());
    header.extend_from_slice(&height.to_be_bytes());
    // Bit depth, color type, deflate, the five filters, not interlaced.
    header.extend_from_slice(&[8, if rows.bpp == 3 { 2 } else { 6 }, 0, 0, 0]);
    push_chunk(&mut out, b"IHDR", &[&header])?;
    // The zlib header: deflate, 32 KiB window, default level, no dictionary.
    let mut zlib_header: &[u8] = &[0x78, 0x9c];
    let mut adler = 1;
    for strip in done {
        let strip = strip.ok_or_else(|| io::Error::other("a PNG strip was not compressed"))?;
        push_chunk(&mut out, b"IDAT", &[zlib_header, &strip.deflated])?;
        zlib_header = &[];
        adler = adler32_joined(adler, strip.adler, strip.filtered_len);
    }
    push_chunk(&mut out, b"IDAT", &[&adler.to_be_bytes()])?;
    push_chunk(&mut out, b"IEND", &[])?;
    Ok(out)
}

fn push_chunk(out: &mut Vec<u8>, kind: &[u8; 4], parts: &[&[u8]]) -> io::Result<()> {
    let len = u32::try_from(parts.iter().map(|p| p.len()).sum::<usize>())
        .map_err(|_| io::Error::other("a PNG chunk is too long"))?;
    let mut crc = Crc::new();
    crc.update(kind);
    out.extend_from_slice(&len.to_be_bytes());
    out.extend_from_slice(kind);
    for part in parts {
        crc.update(part);
        out.extend_from_slice(part);
    }
    out.extend_from_slice(&crc.sum().to_be_bytes());
    Ok(())
}

struct Strip {
    deflated: Vec<u8>,
    /// Adler-32 and length of the filtered bytes `deflated` unpacks to.
    adler: u32,
    filtered_len: usize,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Filtering {
    /// Rows as they are.
    None,
    /// Per row, the filter that leaves the smallest differences.
    Adaptive,
}

/// The rows of an image as a PNG stores them.
struct Rows<'a> {
    img: &'a RgbaImage,
    /// Bytes per stored pixel: 3 drops the alpha.
    bpp: usize,
    strip_bytes: usize,
}

impl<'a> Rows<'a> {
    fn of(img: &'a RgbaImage, opaque: bool) -> Self {
        Self {
            img,
            bpp: if opaque { 3 } else { 4 },
            strip_bytes: STRIP_BYTES,
        }
    }

    fn row_len(&self) -> usize {
        self.img.width() as usize * self.bpp
    }

    fn height(&self) -> usize {
        self.img.height() as usize
    }

    fn rows_per_strip(&self) -> usize {
        (self.strip_bytes / self.row_len()).max(1)
    }

    fn strips(&self) -> usize {
        self.height().div_ceil(self.rows_per_strip())
    }

    fn copy_row(&self, y: usize, out: &mut [u8]) {
        let len = self.img.width() as usize * 4;
        let row = &self.img.as_raw()[y * len..][..len];
        if self.bpp == 4 {
            out.copy_from_slice(row);
        } else {
            for (to, from) in out
                .as_chunks_mut::<3>()
                .0
                .iter_mut()
                .zip(row.as_chunks::<4>().0)
            {
                *to = [from[0], from[1], from[2]];
            }
        }
    }

    /// `rows` filtered, each behind its filter-type byte.
    fn filter(&self, rows: Range<usize>, filtering: Filtering, out: &mut Vec<u8>) {
        let len = self.row_len();
        let (mut above, mut row) = (vec![0; len], vec![0; len]);
        if rows.start > 0 {
            self.copy_row(rows.start - 1, &mut above);
        }
        let (mut candidate, mut best) = (vec![0; len], vec![0; len]);
        out.clear();
        out.reserve(rows.len() * (len + 1));
        for y in rows {
            self.copy_row(y, &mut row);
            match filtering {
                Filtering::None => {
                    out.push(0);
                    out.extend_from_slice(&row);
                }
                Filtering::Adaptive => {
                    let (mut kind, mut least) = (0, u64::MAX);
                    for k in 0..=4 {
                        filter_row(k, self.bpp, &above, &row, &mut candidate);
                        let size = magnitude(&candidate);
                        if size < least {
                            (kind, least) = (k, size);
                            std::mem::swap(&mut candidate, &mut best);
                        }
                    }
                    out.push(kind);
                    out.extend_from_slice(&best);
                }
            }
            std::mem::swap(&mut above, &mut row);
        }
    }

    /// The filtering that suits `rows`, from how three thin samples of
    /// them compress. Text and flat UI repeat, and repeats only stay
    /// repeats unfiltered; photos and gradients need the filters. Those
    /// take over twice the time, so they must save a tenth.
    fn choose_filtering(&self, rows: Range<usize>, scratch: &mut Vec<u8>) -> io::Result<Filtering> {
        const SAMPLES: usize = 3;
        const SAMPLE_ROWS: usize = 8;
        let part = rows.len().div_ceil(SAMPLES);
        let mut size = |filtering| -> io::Result<usize> {
            let mut size = 0;
            for top in rows.clone().step_by(part) {
                let end = (top + SAMPLE_ROWS.min(part)).min(rows.end);
                self.filter(top..end, filtering, scratch);
                size += deflate(scratch, LEVEL_SAMPLE, FlushCompress::Finish)?.len();
            }
            Ok(size)
        };
        let unfiltered = size(Filtering::None)?;
        Ok(if size(Filtering::Adaptive)? * 10 < unfiltered * 9 {
            Filtering::Adaptive
        } else {
            Filtering::None
        })
    }

    fn compress_strip(&self, i: usize, scratch: &mut Vec<u8>) -> io::Result<Strip> {
        let first = i * self.rows_per_strip();
        let rows = first..(first + self.rows_per_strip()).min(self.height());
        let filtering = self.choose_filtering(rows.clone(), scratch)?;
        let level = match filtering {
            Filtering::None => LEVEL_UNFILTERED,
            Filtering::Adaptive => LEVEL_ADAPTIVE,
        };
        let flush = if rows.end == self.height() {
            FlushCompress::Finish
        } else {
            FlushCompress::Sync
        };
        self.filter(rows, filtering, scratch);
        Ok(Strip {
            deflated: deflate(scratch, level, flush)?,
            adler: adler32(scratch),
            filtered_len: scratch.len(),
        })
    }
}

/// `data` as raw deflate blocks, ended with `flush` (`Sync` or `Finish`).
fn deflate(data: &[u8], level: u32, flush: FlushCompress) -> io::Result<Vec<u8>> {
    let mut deflater = Compress::new(Compression::new(level), false);
    let mut out = Vec::with_capacity(data.len() / 4 + 1024);
    loop {
        let rest = &data[deflater.total_in() as usize..];
        let status = deflater.compress_vec(rest, &mut out, flush)?;
        let all_in = deflater.total_in() as usize == data.len();
        // Room left over means the flush came out whole.
        let flushed = flush == FlushCompress::Sync && all_in && out.len() < out.capacity();
        if status == Status::StreamEnd || flushed {
            return Ok(out);
        }
        out.reserve(out.len().max(1024));
    }
}

/// PNG filter `kind` (0 none, 1 sub, 2 up, 3 average, 4 Paeth) of `row`.
fn filter_row(kind: u8, bpp: usize, above: &[u8], row: &[u8], out: &mut [u8]) {
    let (head, tail) = out.split_at_mut(bpp);
    // For each byte past the first pixel: itself, the byte one pixel to
    // the left, the one above, and the one above that left one.
    let left = &row[..row.len() - bpp];
    let above_left = &above[..row.len() - bpp];
    let bytes = row[bpp..].iter().zip(left).zip(&above[bpp..]);
    match kind {
        0 => out.copy_from_slice(row),
        1 => {
            head.copy_from_slice(&row[..bpp]);
            for (o, ((x, a), _)) in tail.iter_mut().zip(bytes) {
                *o = x.wrapping_sub(*a);
            }
        }
        2 => {
            for ((o, x), b) in out.iter_mut().zip(row).zip(above) {
                *o = x.wrapping_sub(*b);
            }
        }
        3 => {
            for ((o, x), b) in head.iter_mut().zip(row).zip(above) {
                *o = x.wrapping_sub(b / 2);
            }
            for (o, ((x, a), b)) in tail.iter_mut().zip(bytes) {
                // (a + b) / 2 without leaving a byte.
                *o = x.wrapping_sub((a & b) + ((a ^ b) >> 1));
            }
        }
        _ => {
            for ((o, x), b) in head.iter_mut().zip(row).zip(above) {
                *o = x.wrapping_sub(*b);
            }
            for ((o, ((x, a), b)), c) in tail.iter_mut().zip(bytes).zip(above_left) {
                *o = x.wrapping_sub(paeth(*a, *b, *c));
            }
        }
    }
}

/// The PNG Paeth predictor: whichever of left, above and above-left is
/// nearest to left + above - above-left.
fn paeth(left: u8, above: u8, above_left: u8) -> u8 {
    let (a, b, c) = (i16::from(left), i16::from(above), i16::from(above_left));
    let (pa, pb, pc) = ((b - c).abs(), (a - c).abs(), (a + b - c - c).abs());
    if pa <= pb && pa <= pc {
        left
    } else if pb <= pc {
        above
    } else {
        above_left
    }
}

/// Sum of the filtered bytes' sizes as signed differences.
fn magnitude(filtered: &[u8]) -> u64 {
    // 32 bytes at a time in 16 bits, so the compiler vectorizes it.
    let (chunks, rest) = filtered.as_chunks::<32>();
    let of = |bytes: &[u8]| -> u16 {
        bytes
            .iter()
            .map(|b| u16::from((*b as i8).unsigned_abs()))
            .sum()
    };
    u64::from(of(rest)) + chunks.iter().map(|c| u64::from(of(c))).sum::<u64>()
}

const ADLER_MOD: u32 = 65_521;

fn adler32(data: &[u8]) -> u32 {
    let (mut a, mut b) = (1u32, 0u32);
    // The most bytes the sums can take before they could overflow.
    for run in data.chunks(5552) {
        for byte in run {
            a += u32::from(*byte);
            b += a;
        }
        a %= ADLER_MOD;
        b %= ADLER_MOD;
    }
    b << 16 | a
}

/// Adler-32 of two runs of bytes joined, from their own sums and the
/// second one's length.
fn adler32_joined(first: u32, second: u32, second_len: usize) -> u32 {
    let m = u64::from(ADLER_MOD);
    let split = |sum: u32| (u64::from(sum & 0xffff), u64::from(sum >> 16));
    let ((a1, b1), (a2, b2)) = (split(first), split(second));
    let a = (a1 + a2 + m - 1) % m;
    let b = (b1 + b2 + (a1 + m - 1) % m * (second_len as u64 % m)) % m;
    (b << 16 | a) as u32
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::Rgba;
    use std::io::Read;

    /// Text-like rows, then noise, a gradient and a flat area: every kind
    /// of strip and every row filter.
    fn page(width: u32, height: u32, alpha: u8) -> RgbaImage {
        let hash = |a: u32, b: u32| {
            let h = (a ^ b.rotate_left(16)).wrapping_mul(0x9E37_79B1);
            (h ^ h >> 15).wrapping_mul(0x85EB_CA77) >> 13
        };
        RgbaImage::from_fn(width, height, |x, y| {
            let [r, g, b] = match y * 6 / height {
                0 => [0, 1, 2].map(|c| hash(x % 90 + c * 90, y % 14) as u8),
                1 => [hash(x, y) as u8, hash(y, x) as u8, 9],
                2 => [(x / 3) as u8, (x / 2) as u8, x as u8],
                3 => [(y * 3) as u8, y as u8, (hash(x, 0)) as u8],
                4 => [0, 1, 2].map(|c| ((x + y) / 2 + hash(x + c, y) % 24) as u8),
                _ => [240, 240, 244],
            };
            Rgba([r, g, b, if x == width / 2 { alpha } else { 255 }])
        })
    }

    /// A test page is cut into several strips without being large.
    fn small_strips(img: &RgbaImage, opaque: bool) -> Rows<'_> {
        Rows {
            strip_bytes: 150_000,
            ..Rows::of(img, opaque)
        }
    }

    /// The zlib stream of a PNG, from its IDAT chunks.
    fn idat(png: &[u8]) -> Vec<u8> {
        let (mut at, mut data) = (8, Vec::new());
        while at < png.len() {
            let len = u32::from_be_bytes(png[at..at + 4].try_into().unwrap()) as usize;
            if &png[at + 4..at + 8] == b"IDAT" {
                data.extend_from_slice(&png[at + 8..at + 8 + len]);
            }
            at += len + 12;
        }
        data
    }

    #[test]
    fn strips_join_into_one_lossless_png_whatever_the_threads() {
        for (width, height, alpha) in [(500, 700, 255), (400, 650, 90), (1, 90, 255), (9, 1, 0)] {
            let img = page(width, height, alpha);
            let rows = small_strips(&img, alpha == 255);
            let png = encode_on(&rows, 1).unwrap();
            assert_eq!(image::load_from_memory(&png).unwrap().to_rgba8(), img);
            assert!(encode_on(&rows, 64).unwrap() == png, "{width}x{height}");
        }
    }

    /// Image decoders skip the zlib checksum, so read the stream with one
    /// that checks it.
    #[test]
    fn the_joined_stream_checks_out_and_uses_every_filter() {
        let img = page(500, 700, 255);
        let rows = small_strips(&img, true);
        assert!(rows.strips() > 3);
        let png = encode_on(&rows, 64).unwrap();
        let mut filtered = Vec::new();
        flate2::read::ZlibDecoder::new(&idat(&png)[..])
            .read_to_end(&mut filtered)
            .expect("a zlib stream with the right checksum");
        assert_eq!(filtered.len(), 700 * (500 * 3 + 1));
        let used: std::collections::BTreeSet<u8> =
            filtered.iter().step_by(500 * 3 + 1).copied().collect();
        assert_eq!(used.into_iter().collect::<Vec<_>>(), [0, 1, 2, 3, 4]);
    }

    #[test]
    fn helpers_come_and_go_with_the_room() {
        // Other tests may be encoding, on far fewer threads than these.
        let join = |limit| std::iter::from_fn(|| Working::helper(limit)).collect::<Vec<_>>();
        let mut helpers = join(1000);
        assert!((900..=1000).contains(&helpers.len()));
        assert!(Working::helper(900).is_none());
        // Over the limit, only as many leave as it takes.
        helpers = helpers.into_iter().filter_map(|h| h.stay(500)).collect();
        assert!((400..=500).contains(&helpers.len()), "{}", helpers.len());
        drop(helpers);
        assert!(join(1000).len() >= 900);
    }
}
