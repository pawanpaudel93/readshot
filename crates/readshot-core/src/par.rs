//! Splitting pixel work over a few scoped threads.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, OnceLock, PoisonError};

/// Pixels of work each thread must have: starting one costs tens of
/// microseconds, so a small image is done on the caller's thread.
const PIXELS_PER_THREAD: usize = 256 * 1024;

/// These loops are limited by memory bandwidth well before 8 cores.
const MAX_THREADS: usize = 8;

fn threads_for(pixels: usize) -> usize {
    static CORES: OnceLock<usize> = OnceLock::new();
    let cores = *CORES.get_or_init(|| {
        std::thread::available_parallelism().map_or(1, std::num::NonZeroUsize::get)
    });
    (pixels / PIXELS_PER_THREAD).clamp(1, cores.min(MAX_THREADS))
}

/// Call `work(first_row, rows)` for consecutive bands that together cover
/// `data`, whose rows are `row_len` values long. `pixels` is how many pixels
/// the work touches; it decides how many threads share the bands. Every
/// band is done when this returns: the caller works too, so a thread the
/// system refuses to start only makes it slower.
pub(crate) fn for_row_bands<T: Send>(
    data: &mut [T],
    row_len: usize,
    pixels: usize,
    work: impl Fn(usize, &mut [T]) + Sync,
) {
    if data.is_empty() || row_len == 0 {
        return;
    }
    let threads = threads_for(pixels);
    if threads == 1 {
        return work(0, data);
    }
    let rows = data.len().div_ceil(row_len);
    let band = rows.div_ceil(threads);
    let bands = Mutex::new(data.chunks_mut(band * row_len).enumerate());
    let run = || loop {
        let next = bands.lock().unwrap_or_else(PoisonError::into_inner).next();
        let Some((i, rows)) = next else { return };
        work(i * band, rows);
    };
    std::thread::scope(|s| {
        for _ in 1..threads {
            if std::thread::Builder::new().spawn_scoped(s, run).is_err() {
                break;
            }
        }
        run();
    });
}

/// Whether `check` holds for every part of `data`, looked at in runs of
/// `chunk` bytes by a few threads (a big image is mostly waiting for
/// memory). Every thread stops soon after one finds a part where it doesn't.
pub(crate) fn all_chunks(data: &[u8], chunk: usize, check: impl Fn(&[u8]) -> bool + Sync) -> bool {
    let threads = threads_for(data.len() / 4);
    if threads == 1 {
        return data.chunks(chunk).all(check);
    }
    let chunks = Mutex::new(data.chunks(chunk));
    let failed = AtomicBool::new(false);
    let run = || {
        while !failed.load(Ordering::Relaxed) {
            let next = chunks.lock().unwrap_or_else(PoisonError::into_inner).next();
            match next {
                Some(part) if check(part) => {}
                Some(_) => failed.store(true, Ordering::Relaxed),
                None => return true,
            }
        }
        false
    };
    std::thread::scope(|s| {
        let mut started = Vec::new();
        for _ in 1..threads {
            match std::thread::Builder::new().spawn_scoped(s, run) {
                Ok(thread) => started.push(thread),
                Err(_) => break,
            }
        }
        let mut all = run();
        for thread in started {
            // A check that panicked proved nothing.
            all &= thread.join().unwrap_or(false);
        }
        all
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_bad_chunk_anywhere_is_found() {
        let mut data = vec![1u8; 4_000_000];
        assert!(all_chunks(&data, 1000, |c| c.iter().all(|b| *b == 1)));
        for at in [0, 1_999_999, 3_999_999] {
            data[at] = 0;
            assert!(!all_chunks(&data, 1000, |c| c.iter().all(|b| *b == 1)));
            data[at] = 1;
        }
    }

    #[test]
    fn every_row_is_visited_once_with_its_own_index() {
        for rows in [1usize, 2, 3, 7, 64, 101] {
            let mut data = vec![0u8; rows * 12];
            for_row_bands(&mut data, 12, usize::MAX, |first, band| {
                for (i, row) in band.chunks_mut(12).enumerate() {
                    for b in row {
                        *b += (first + i) as u8 + 1;
                    }
                }
            });
            for (y, row) in data.chunks(12).enumerate() {
                assert!(row.iter().all(|b| *b == y as u8 + 1), "row {y} of {rows}");
            }
        }
    }
}
