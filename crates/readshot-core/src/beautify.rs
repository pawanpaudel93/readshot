//! Beautify: the presentation around the editor output —
//! background, padding, corner radius, shadow and canvas size. Pure:
//! settings in, pixels out. The six built-in presets reproduce the
//! retired Frame styles byte for byte (`tests/beautify_parity.rs`), so the
//! blend and the rounded-corner test below keep the old frame renderer's
//! arithmetic.

use std::ops::Range;

use image::RgbaImage;
use serde::{Deserialize, Serialize};

use crate::document::{check_size, GeometryError};
use crate::par::for_row_bands;
use crate::resample::resize_triangle;

pub const MAX_PADDING: u32 = 200;
pub const MAX_CORNER_RADIUS: u32 = 32;
pub const MAX_SHADOW_LEVEL: u8 = 4;
pub const SOCIAL_SIZE: (u32, u32) = (1200, 675);
/// Bounds for deserialised shadows (the strongest slider stop is 8 layers, 18 px).
pub const MAX_SHADOW_LAYERS: u32 = 16;
pub const MAX_SHADOW_OFFSET: i64 = 200;
pub const MAX_SAVED_PRESETS: usize = 12;
/// Picking a background while padding is 0 would show nothing; pad first.
pub const PADDING_WHEN_BACKGROUND_PICKED: u32 = 48;

/// Top → bottom linear gradient (the preview uses `Linear::new(Radians(PI))`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Gradient {
    pub top: [u8; 4],
    pub bottom: [u8; 4],
}

pub const GRADIENTS: [Gradient; 5] = [
    Gradient {
        top: [99, 102, 241, 255],
        bottom: [236, 72, 153, 255],
    },
    Gradient {
        top: [14, 165, 233, 255],
        bottom: [16, 185, 129, 255],
    },
    Gradient {
        top: [251, 146, 60, 255],
        bottom: [244, 63, 94, 255],
    },
    Gradient {
        top: [148, 163, 184, 255],
        bottom: [51, 65, 85, 255],
    },
    Gradient {
        top: [253, 224, 71, 255],
        bottom: [132, 204, 22, 255],
    },
];

pub const SOLIDS: [[u8; 4]; 6] = [
    [255, 255, 255, 255],
    [248, 250, 252, 255],
    [229, 234, 240, 255],
    [17, 24, 39, 255],
    [0, 0, 0, 255],
    [254, 243, 199, 255],
];

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Background {
    Transparent,
    Solid { rgba: [u8; 4] },
    Gradient { gradient: Gradient },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Shadow {
    pub color: [u8; 3],
    pub offset: i64,
    pub layers: u32,
    pub alpha: u8,
}

/// The shadow slider's stops: none → strong.
pub const SHADOW_LEVELS: [Option<Shadow>; 5] = [
    None,
    Some(Shadow {
        color: [15, 23, 42],
        offset: 4,
        layers: 3,
        alpha: 16,
    }),
    Some(Shadow {
        color: [15, 23, 42],
        offset: 8,
        layers: 5,
        alpha: 22,
    }),
    Some(Shadow {
        color: [15, 23, 42],
        offset: 12,
        layers: 6,
        alpha: 30,
    }),
    Some(Shadow {
        color: [15, 23, 42],
        offset: 18,
        layers: 8,
        alpha: 42,
    }),
];

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CanvasSize {
    #[default]
    Auto,
    Wide,
    Standard,
    Square,
    Social,
}

impl CanvasSize {
    pub const ALL: [Self; 5] = [
        Self::Auto,
        Self::Wide,
        Self::Standard,
        Self::Square,
        Self::Social,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::Auto => "Auto",
            Self::Wide => "16:9",
            Self::Standard => "4:3",
            Self::Square => "1:1",
            Self::Social => "Social",
        }
    }

    fn ratio(self) -> Option<(u64, u64)> {
        match self {
            Self::Wide => Some((16, 9)),
            Self::Standard => Some((4, 3)),
            Self::Square => Some((1, 1)),
            Self::Auto | Self::Social => None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct BeautifySettings {
    pub background: Background,
    pub padding: u32,
    pub corner_radius: u32,
    pub shadow: Option<Shadow>,
    /// Opaque card drawn 1 px around the image (legacy frame "mat").
    pub mat: Option<[u8; 4]>,
    /// 1 px stroke around the image (legacy frame border).
    pub border: Option<[u8; 4]>,
    pub canvas: CanvasSize,
    /// Auto Balance: center the image in the canvas (off = top-left at
    /// the padding, extra space right/bottom).
    pub balance: bool,
}

impl Default for BeautifySettings {
    fn default() -> Self {
        BuiltinPreset::None.settings()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum BuiltinPreset {
    None,
    Soft,
    Light,
    Dark,
    Minimal,
    Transparent,
}

impl BuiltinPreset {
    pub const ALL: [Self; 6] = [
        Self::None,
        Self::Soft,
        Self::Light,
        Self::Dark,
        Self::Minimal,
        Self::Transparent,
    ];

    /// Stable ids: the retired `EditorFrameStyle` variant names.
    pub fn id(self) -> &'static str {
        match self {
            Self::None => "none",
            Self::Soft => "soft",
            Self::Light => "light",
            Self::Dark => "dark",
            Self::Minimal => "minimal",
            Self::Transparent => "transparent",
        }
    }

    /// Same labels the Frame popover showed.
    pub fn label(self) -> &'static str {
        match self {
            Self::None => "No Frame",
            Self::Soft => "Soft Shadow",
            Self::Light => "Light Card",
            Self::Dark => "Dark Card",
            Self::Minimal => "Minimal Border",
            Self::Transparent => "Transparent",
        }
    }

    pub fn from_id(id: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|p| p.id() == id)
    }

    /// Exact values of the retired `framed_image_preset`.
    pub fn settings(self) -> BeautifySettings {
        let base = BeautifySettings {
            background: Background::Transparent,
            padding: 0,
            corner_radius: 0,
            shadow: None,
            mat: None,
            border: None,
            canvas: CanvasSize::Auto,
            balance: true,
        };
        match self {
            Self::None => base,
            Self::Soft => BeautifySettings {
                background: Background::Solid {
                    rgba: [229, 234, 240, 255],
                },
                padding: 72,
                corner_radius: 18,
                shadow: Some(Shadow {
                    color: [15, 23, 42],
                    offset: 18,
                    layers: 8,
                    alpha: 30,
                }),
                mat: Some([255, 255, 255, 255]),
                border: Some([148, 163, 184, 180]),
                ..base
            },
            Self::Light => BeautifySettings {
                background: Background::Solid {
                    rgba: [248, 250, 252, 255],
                },
                padding: 56,
                corner_radius: 14,
                shadow: Some(Shadow {
                    color: [71, 85, 105],
                    offset: 12,
                    layers: 5,
                    alpha: 18,
                }),
                mat: Some([255, 255, 255, 255]),
                border: Some([203, 213, 225, 220]),
                ..base
            },
            Self::Dark => BeautifySettings {
                background: Background::Solid {
                    rgba: [17, 24, 39, 255],
                },
                padding: 64,
                corner_radius: 18,
                shadow: Some(Shadow {
                    color: [0, 0, 0],
                    offset: 16,
                    layers: 8,
                    alpha: 42,
                }),
                mat: Some([31, 41, 55, 255]),
                border: Some([94, 234, 212, 180]),
                ..base
            },
            Self::Minimal => BeautifySettings {
                background: Background::Solid {
                    rgba: [255, 255, 255, 255],
                },
                padding: 24,
                corner_radius: 8,
                mat: Some([255, 255, 255, 255]),
                border: Some([203, 213, 225, 255]),
                ..base
            },
            Self::Transparent => BeautifySettings {
                background: Background::Solid { rgba: [0, 0, 0, 0] },
                padding: 32,
                corner_radius: 16,
                border: Some([255, 255, 255, 180]),
                ..base
            },
        }
    }
}

/// One Beautify control change.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BeautifyEdit {
    Background(Background),
    Padding(u32),
    CornerRadius(u32),
    ShadowLevel(u8),
    Canvas(CanvasSize),
    Balance(bool),
}

/// A user-saved preset (Save Preset), persisted in `Preferences`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct SavedBeautifyPreset {
    pub name: String,
    pub settings: BeautifySettings,
}

impl BeautifySettings {
    /// Output == input (No Frame): nothing drawn around the image.
    pub fn is_identity(&self) -> bool {
        self.background == Background::Transparent
            && self.padding == 0
            && self.corner_radius == 0
            && self.shadow.is_none()
            && self.mat.is_none()
            && self.border.is_none()
            && self.canvas == CanvasSize::Auto
    }

    pub fn apply(&mut self, edit: BeautifyEdit) {
        match edit {
            BeautifyEdit::Background(b) => {
                self.background = b;
                if self.padding == 0 && b != Background::Transparent {
                    self.padding = PADDING_WHEN_BACKGROUND_PICKED;
                }
            }
            BeautifyEdit::Padding(p) => self.padding = p.min(MAX_PADDING),
            BeautifyEdit::CornerRadius(r) => self.corner_radius = r.min(MAX_CORNER_RADIUS),
            BeautifyEdit::ShadowLevel(l) => {
                self.shadow = SHADOW_LEVELS[usize::from(l.min(MAX_SHADOW_LEVEL))]
            }
            BeautifyEdit::Canvas(c) => self.canvas = c,
            BeautifyEdit::Balance(b) => self.balance = b,
        }
    }

    /// Slider position for the current shadow: 0 for none, otherwise the
    /// level with the nearest offset (presets carry their own shadows).
    pub fn shadow_level(&self) -> u8 {
        let Some(s) = self.shadow else { return 0 };
        (1..=MAX_SHADOW_LEVEL)
            .min_by_key(|l| {
                let lv = SHADOW_LEVELS[usize::from(*l)].expect("levels 1..=4 are Some");
                (lv.offset - s.offset).unsigned_abs()
            })
            .unwrap_or(1)
    }

    /// Settings with every field forced into the range the UI can produce,
    /// so deserialised (hand-edited / corrupt) values can't panic or exhaust
    /// memory in `render`. A no-op for anything the UI or presets make.
    pub fn clamped(&self) -> Self {
        let mut s = *self;
        s.padding = s.padding.min(MAX_PADDING);
        s.corner_radius = s.corner_radius.min(MAX_CORNER_RADIUS);
        if let Some(sh) = s.shadow.as_mut() {
            sh.layers = sh.layers.min(MAX_SHADOW_LAYERS);
            sh.offset = sh.offset.clamp(-MAX_SHADOW_OFFSET, MAX_SHADOW_OFFSET);
        }
        s
    }

    /// The built-in preset these settings equal, if any (chip highlight).
    pub fn matching_builtin(&self) -> Option<BuiltinPreset> {
        BuiltinPreset::ALL
            .into_iter()
            .find(|p| p.settings() == *self)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct OutputGeometry {
    pub width: u32,
    pub height: u32,
    pub image_x: u32,
    pub image_y: u32,
    pub image_w: u32,
    pub image_h: u32,
}

/// Output canvas and image placement for a `w × h` image. `None` only on
/// arithmetic overflow (the caller then outputs the image unchanged).
pub fn output_geometry(w: u32, h: u32, s: &BeautifySettings) -> Option<OutputGeometry> {
    let s = &s.clamped();
    if s.is_identity() {
        return Some(OutputGeometry {
            width: w,
            height: h,
            image_x: 0,
            image_y: 0,
            image_w: w,
            image_h: h,
        });
    }
    let pad = s.padding;
    let pad2 = pad.checked_mul(2)?;
    let (mut iw, mut ih) = (w, h);
    let (ow, oh) = if s.canvas == CanvasSize::Social {
        let (sw, sh) = SOCIAL_SIZE;
        let inner_w = sw.saturating_sub(pad2).max(1) as u64;
        let inner_h = sh.saturating_sub(pad2).max(1) as u64;
        if w > 0 && h > 0 && (w as u64 > inner_w || h as u64 > inner_h) {
            // Downscale only: the smaller ratio wins, integer math.
            if (inner_w * h as u64) <= (inner_h * w as u64) {
                iw = inner_w as u32;
                ih = ((h as u64 * inner_w + w as u64 / 2) / w as u64).max(1) as u32;
            } else {
                ih = inner_h as u32;
                iw = ((w as u64 * inner_h + h as u64 / 2) / h as u64).max(1) as u32;
            }
        }
        (sw, sh)
    } else {
        let mut ow = w.checked_add(pad2)?.max(1) as u64;
        let mut oh = h.checked_add(pad2)?.max(1) as u64;
        if let Some((rw, rh)) = s.canvas.ratio() {
            if ow * rh < oh * rw {
                ow = (oh * rw).div_ceil(rh);
            } else {
                oh = (ow * rh).div_ceil(rw);
            }
        }
        (u32::try_from(ow).ok()?, u32::try_from(oh).ok()?)
    };
    let (x, y) = if s.balance {
        ((ow.saturating_sub(iw)) / 2, (oh.saturating_sub(ih)) / 2)
    } else {
        (
            pad.min(ow.saturating_sub(iw)),
            pad.min(oh.saturating_sub(ih)),
        )
    };
    Some(OutputGeometry {
        width: ow,
        height: oh,
        image_x: x,
        image_y: y,
        image_w: iw,
        image_h: ih,
    })
}

/// `output_geometry`, held to the document limits
/// (`document::check_size`: `MAX_DOC_SIDE` and `MAX_DOC_PIXELS`). The
/// identity output is the image itself, so it allocates nothing new and
/// always passes. An overflowing layout is `TooLarge`.
pub fn checked_output_geometry(
    w: u32,
    h: u32,
    s: &BeautifySettings,
) -> Result<OutputGeometry, GeometryError> {
    let s = &s.clamped();
    let Some(g) = output_geometry(w, h, s) else {
        return Err(GeometryError::TooLarge {
            width: u32::MAX,
            height: u32::MAX,
        });
    };
    if !s.is_identity() {
        check_size(g.width, g.height)?;
    }
    Ok(g)
}

/// The beautified output of `img`, or why it can't be made: an output
/// over the document limits is refused before anything is allocated.
pub fn render(img: &RgbaImage, s: &BeautifySettings) -> Result<RgbaImage, GeometryError> {
    let s = &s.clamped();
    if s.is_identity() {
        return Ok(img.clone());
    }
    let g = checked_output_geometry(img.width(), img.height(), s)?;
    let scaled;
    let src: &RgbaImage = if (g.image_w, g.image_h) != img.dimensions() && img.width() > 0 {
        scaled = resize_triangle(img, g.image_w, g.image_h);
        &scaled
    } else {
        img
    };
    let mut out = RgbaImage::new(g.width, g.height);
    let (width, pixels) = (g.width as usize, out.as_raw().len() / 4);
    let layers = Layers::new(s, &g, src);
    for_row_bands(&mut out, width * 4, pixels, |first, band| {
        for (i, row) in band.chunks_exact_mut(width * 4).enumerate() {
            layers.draw_row((first + i) as i64, row.as_chunks_mut::<4>().0);
        }
    });
    Ok(out)
}

/// Everything drawn on the output, bottom to top: background, shadow and
/// mat, the image, its border.
struct Layers<'a> {
    background: Background,
    height: u32,
    /// The shadow's layers, then the mat: blended over the background.
    under: Vec<(RoundedRect, [u8; 4])>,
    src: &'a RgbaImage,
    image: RoundedRect,
    border: Option<(RoundedRect, [u8; 4])>,
}

impl<'a> Layers<'a> {
    fn new(s: &BeautifySettings, g: &OutputGeometry, src: &'a RgbaImage) -> Self {
        let image = RoundedRect {
            x: g.image_x as i64,
            y: g.image_y as i64,
            w: src.width(),
            h: src.height(),
            radius: s.corner_radius,
        };
        let mut under = Vec::new();
        if let Some(shadow) = s.shadow {
            for layer in (1..=shadow.layers).rev() {
                let alpha = ((u32::from(shadow.alpha) / layer).max(3)) as u8;
                let mut rect = image.grown(layer * 3);
                rect.x += shadow.offset;
                rect.y += shadow.offset;
                let [r, g, b] = shadow.color;
                under.push((rect, [r, g, b, alpha]));
            }
        }
        under.extend(s.mat.map(|mat| (image.grown(1), mat)));
        Self {
            background: s.background,
            height: g.height,
            under,
            src,
            image,
            border: s.border.map(|border| (image.grown(1), border)),
        }
    }

    /// Draw output row `y` into `row`. The image replaces what is under
    /// it, so nothing is drawn there first: only the frame around it is
    /// blended, which is a small part of a large image.
    fn draw_row(&self, y: i64, row: &mut [[u8; 4]]) {
        let width = row.len();
        let clip = |span: Option<(i64, i64)>| {
            let (a, b) = span.unwrap_or_default();
            let at = |x: i64| x.clamp(0, width as i64) as usize;
            at(a)..at(b)
        };
        let image = clip(self.image.row_span(y));
        let (mut left, mut right) = (0..image.start, image.end..width);
        if image.is_empty() {
            (left, right) = (0..width, width..width);
        }
        if let Some(color) = background_row(self.background, y as u32, self.height) {
            row[left.clone()].fill(color);
            row[right.clone()].fill(color);
        }
        for (rect, color) in &self.under {
            let span = clip(rect.row_span(y));
            for side in [&left, &right] {
                blend_run(row, intersect(&span, side), *color);
            }
        }
        if !image.is_empty() {
            let from = (image.start as i64 - self.image.x) as usize;
            let src_row = self.src.width() as usize;
            let start = (y - self.image.y) as usize * src_row + from;
            let pixels = &self.src.as_raw().as_chunks::<4>().0[start..start + image.len()];
            row[image.clone()].copy_from_slice(pixels);
        }
        if let Some((rect, color)) = self.border {
            // A 1 px stroke: the rect less the image inside it.
            let span = clip(rect.row_span(y));
            for side in [&left, &right] {
                blend_run(row, intersect(&span, side), color);
            }
        }
    }
}

fn intersect(a: &Range<usize>, b: &Range<usize>) -> Range<usize> {
    let start = a.start.max(b.start);
    start..a.end.min(b.end).max(start)
}

/// The background colour of row `y` of `height`, `None` for transparent.
fn background_row(bg: Background, y: u32, height: u32) -> Option<[u8; 4]> {
    match bg {
        Background::Transparent => None,
        Background::Solid { rgba } => Some(rgba),
        Background::Gradient { gradient } => {
            let t = y as f32 / height.saturating_sub(1).max(1) as f32;
            Some(std::array::from_fn(|i| {
                let a = gradient.top[i] as f32;
                let b = gradient.bottom[i] as f32;
                (a + (b - a) * t).round() as u8
            }))
        }
    }
}

#[derive(Clone, Copy)]
struct RoundedRect {
    x: i64,
    y: i64,
    w: u32,
    h: u32,
    radius: u32,
}

impl RoundedRect {
    /// `by` px larger on every side, its corners concentric.
    fn grown(self, by: u32) -> Self {
        Self {
            x: self.x - i64::from(by),
            y: self.y - i64::from(by),
            w: self.w.saturating_add(by * 2),
            h: self.h.saturating_add(by * 2),
            radius: self.radius.saturating_add(by),
        }
    }

    /// The columns `[start, end)` of row `y` inside the rect: in a corner,
    /// the pixels whose distance to the corner's centre is at most the
    /// radius.
    fn row_span(self, y: i64) -> Option<(i64, i64)> {
        let (right, bottom) = (self.x + i64::from(self.w), self.y + i64::from(self.h));
        if self.w == 0 || y < self.y || y >= bottom {
            return None;
        }
        let r = i64::from(self.radius.min(self.w / 2).min(self.h / 2));
        let dy = (self.y + r - y).max(y - (bottom - 1 - r)).max(0);
        let inset = r - (r * r - dy * dy).isqrt();
        Some((self.x + inset, right - inset))
    }
}

/// Blend `color` over a run of pixels. Neighbours on a background are
/// mostly the same colour, so the last result is reused.
fn blend_run(row: &mut [[u8; 4]], run: Range<usize>, color: [u8; 4]) {
    let mut last: Option<([u8; 4], [u8; 4])> = None;
    for px in &mut row[run] {
        *px = match last {
            Some((from, to)) if from == *px => to,
            _ => {
                let to = blend(*px, color);
                last = Some((*px, to));
                to
            }
        };
    }
}

/// `src` over `dst`, both straight alpha.
fn blend(dst: [u8; 4], src: [u8; 4]) -> [u8; 4] {
    let src_alpha = src[3] as f32 / 255.0;
    let dst_alpha = dst[3] as f32 / 255.0;
    let out_alpha = src_alpha + dst_alpha * (1.0 - src_alpha);
    if out_alpha <= f32::EPSILON {
        return [0, 0, 0, 0];
    }
    let dst_weight = dst_alpha * (1.0 - src_alpha);
    let mix =
        |i: usize| ((src[i] as f32 * src_alpha + dst[i] as f32 * dst_weight) / out_alpha).round();
    [
        mix(0) as u8,
        mix(1) as u8,
        mix(2) as u8,
        (out_alpha * 255.0).round() as u8,
    ]
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::Rgba;

    fn img(w: u32, h: u32) -> RgbaImage {
        RgbaImage::from_pixel(w, h, Rgba([10, 20, 30, 255]))
    }

    #[test]
    fn ids_round_trip_and_none_is_default_identity() {
        for p in BuiltinPreset::ALL {
            assert_eq!(BuiltinPreset::from_id(p.id()), Some(p));
        }
        assert!(BeautifySettings::default().is_identity());
        assert_eq!(
            BeautifySettings::default().matching_builtin(),
            Some(BuiltinPreset::None)
        );
        assert!(!BuiltinPreset::Soft.settings().is_identity());
    }

    #[test]
    fn auto_canvas_pads_and_aspect_canvases_grow_the_short_side() {
        let mut s = BuiltinPreset::Minimal.settings(); // pad 24
        let g = output_geometry(100, 50, &s).unwrap();
        assert_eq!((g.width, g.height, g.image_x, g.image_y), (148, 98, 24, 24));
        s.canvas = CanvasSize::Wide;
        let g = output_geometry(100, 50, &s).unwrap();
        assert_eq!((g.width, g.height), (175, 98)); // 98 * 16 / 9 = 174.2 → 175
        assert_eq!(g.image_x, (175 - 100) / 2);
        s.canvas = CanvasSize::Square;
        let g = output_geometry(100, 50, &s).unwrap();
        assert_eq!((g.width, g.height), (148, 148));
    }

    #[test]
    fn balance_off_keeps_the_image_at_the_padding() {
        let mut s = BuiltinPreset::Minimal.settings();
        s.canvas = CanvasSize::Square;
        s.balance = false;
        let g = output_geometry(100, 50, &s).unwrap();
        assert_eq!((g.image_x, g.image_y), (24, 24));
    }

    #[test]
    fn social_is_1200_by_675_and_only_downscales() {
        let mut s = BuiltinPreset::Minimal.settings();
        s.canvas = CanvasSize::Social;
        let small = output_geometry(100, 50, &s).unwrap();
        assert_eq!(
            (small.width, small.height, small.image_w, small.image_h),
            (1200, 675, 100, 50)
        );
        let big = output_geometry(4000, 1000, &s).unwrap();
        assert_eq!((big.width, big.height), (1200, 675));
        assert_eq!(big.image_w, 1200 - 48);
        assert_eq!(big.image_h, 288); // 1000 * 1152 / 4000
        let out = render(&img(4000, 1000), &s).unwrap();
        assert_eq!(out.dimensions(), (1200, 675));
    }

    #[test]
    fn a_ratio_canvas_over_the_document_limits_is_refused() {
        use crate::document::{MAX_DOC_PIXELS, MAX_DOC_SIDE};
        let mut s = BuiltinPreset::Minimal.settings();
        s.padding = MAX_PADDING;
        // 18 Retina captures combined below (2880 × 32400): 16:9 would be
        // 58312 × 32800, about 7.6 GB of RGBA.
        for canvas in [CanvasSize::Wide, CanvasSize::Standard, CanvasSize::Square] {
            s.canvas = canvas;
            let err = checked_output_geometry(2880, 32_400, &s).unwrap_err();
            assert!(
                matches!(err, GeometryError::TooLarge { .. }),
                "{canvas:?}: {err:?}"
            );
        }
        // Under the side limit but over the pixel budget: 5120 × 16384 at 16:9.
        s.canvas = CanvasSize::Wide;
        let err = checked_output_geometry(5120, 16_384, &s).unwrap_err();
        assert!(
            matches!(err, GeometryError::TooManyPixels { .. }),
            "{err:?}"
        );
        // render refuses before it allocates the canvas.
        let tall = RgbaImage::new(1, MAX_DOC_SIDE);
        assert!(render(&tall, &s).is_err());
        // Within the limits it still renders, and the identity is exempt.
        s.canvas = CanvasSize::Auto;
        let g = checked_output_geometry(2880, 1800, &s).unwrap();
        assert!(u64::from(g.width) * u64::from(g.height) <= MAX_DOC_PIXELS);
        let none = BuiltinPreset::None.settings();
        assert!(checked_output_geometry(40_000, 40_000, &none).is_ok());
    }

    #[test]
    fn gradient_runs_top_to_bottom() {
        let mut s = BuiltinPreset::None.settings();
        s.apply(BeautifyEdit::Background(Background::Gradient {
            gradient: GRADIENTS[0],
        }));
        assert_eq!(s.padding, PADDING_WHEN_BACKGROUND_PICKED);
        let out = render(&img(4, 4), &s).unwrap();
        assert_eq!(out.get_pixel(0, 0).0, GRADIENTS[0].top);
        assert_eq!(out.get_pixel(0, out.height() - 1).0, GRADIENTS[0].bottom);
    }

    #[test]
    fn edits_clamp_and_shadow_levels_round_trip() {
        let mut s = BeautifySettings::default();
        s.apply(BeautifyEdit::Padding(999));
        s.apply(BeautifyEdit::CornerRadius(999));
        assert_eq!(
            (s.padding, s.corner_radius),
            (MAX_PADDING, MAX_CORNER_RADIUS)
        );
        for l in 0..=MAX_SHADOW_LEVEL {
            s.apply(BeautifyEdit::ShadowLevel(l));
            assert_eq!(s.shadow_level(), l);
        }
        assert_eq!(BuiltinPreset::Soft.settings().shadow_level(), 4);
    }

    #[test]
    fn settings_round_trip_through_toml_and_json() {
        #[derive(Serialize, Deserialize, PartialEq, Debug)]
        struct W {
            p: Vec<SavedBeautifyPreset>,
        }
        for b in BuiltinPreset::ALL {
            let p = SavedBeautifyPreset {
                name: "Mine".into(),
                settings: b.settings(),
            };
            let json = serde_json::to_string(&p).unwrap();
            assert_eq!(
                serde_json::from_str::<SavedBeautifyPreset>(&json).unwrap(),
                p
            );
            let w = W { p: vec![p] };
            assert_eq!(
                toml::from_str::<W>(&toml::to_string(&w).unwrap()).unwrap(),
                w
            );
        }
    }

    #[test]
    fn overflowing_output_geometry_is_none() {
        assert_eq!(
            output_geometry(u32::MAX - 1, 20, &BuiltinPreset::Minimal.settings()),
            None
        );
    }

    #[test]
    fn builtin_labels_are_pinned_and_fit_a_chip() {
        let labels = BuiltinPreset::ALL.map(BuiltinPreset::label);
        assert_eq!(
            labels,
            [
                "No Frame",
                "Soft Shadow",
                "Light Card",
                "Dark Card",
                "Minimal Border",
                "Transparent"
            ]
        );
        assert!(labels.iter().all(|l| l.chars().count() <= 14));
    }

    #[test]
    fn a_saved_preset_with_missing_fields_still_loads() {
        let p: SavedBeautifyPreset = serde_json::from_str(r#"{"name":"X"}"#).unwrap();
        assert_eq!(p.name, "X");
        assert_eq!(p.settings, BeautifySettings::default());
        let p: SavedBeautifyPreset = serde_json::from_str("{}").unwrap();
        assert_eq!(p.settings, BeautifySettings::default());
    }

    #[test]
    fn out_of_range_deserialised_values_render_without_panicking() {
        let mut s = BuiltinPreset::Soft.settings();
        s.padding = 100_000;
        s.corner_radius = u32::MAX;
        s.shadow = Some(Shadow {
            color: [0, 0, 0],
            offset: i64::MAX,
            layers: u32::MAX,
            alpha: 255,
        });
        let json = serde_json::to_string(&s).unwrap();
        let s: BeautifySettings = serde_json::from_str(&json).unwrap();
        let out = render(&img(8, 8), &s).unwrap();
        assert_eq!(out.width(), 8 + 2 * MAX_PADDING);
        for layers in [255, 256, 257, 512] {
            let mut s = BuiltinPreset::Soft.settings();
            s.shadow = Some(Shadow {
                color: [0, 0, 0],
                offset: 18,
                layers,
                alpha: 42,
            });
            let _ = render(&img(8, 8), &s).unwrap();
        }
        assert!(output_geometry(8, 8, &s).is_some());
    }
}
