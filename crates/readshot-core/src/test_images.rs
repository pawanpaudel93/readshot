//! Random images for tests that compare an optimised loop with a simple
//! reference.

use image::RgbaImage;

/// A small deterministic generator (xorshift32).
pub(crate) struct Rng(u32);

impl Rng {
    pub(crate) fn new(seed: u32) -> Self {
        Self(seed.wrapping_mul(0x9e37_79b9) | 1)
    }

    pub(crate) fn next(&mut self) -> u32 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 17;
        self.0 ^= self.0 << 5;
        self.0
    }

    /// `lo..=hi`.
    pub(crate) fn range(&mut self, lo: u32, hi: u32) -> u32 {
        lo + self.next() % (hi - lo + 1)
    }

    pub(crate) fn pixel(&mut self) -> [u8; 4] {
        self.next().to_le_bytes()
    }
}

/// Noise up to `max` px a side, opaque half of the time.
pub(crate) fn noise(rng: &mut Rng, max: u32) -> RgbaImage {
    let (w, h) = (rng.range(1, max), rng.range(1, max));
    let opaque = rng.next().is_multiple_of(2);
    RgbaImage::from_fn(w, h, |_, _| {
        let mut p = rng.pixel();
        if opaque {
            p[3] = 255;
        }
        image::Rgba(p)
    })
}
