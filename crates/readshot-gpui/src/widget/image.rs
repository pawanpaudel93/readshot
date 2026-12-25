//! Pictures: pixels the app holds, encoded bytes, or a file.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet, VecDeque};
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

use gpui::{AnyElement, App, IntoElement, ParentElement, RenderImage, Styled};

pub use bytes::Bytes;

use crate::convert;
use crate::element::{Element, LayoutCx, PaintCx, Ui, Widget};
use crate::geometry::{ContentFit, Length, Pixels, Point, Radius, Rectangle, Size, Vector};
use crate::layout::Limits;
use crate::window;

/// Identifies a picture's contents; the same id is never decoded twice
/// while it is on screen.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Id(u64);

impl Id {
    fn unique() -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(1);
        Self(NEXT.fetch_add(1, Ordering::Relaxed))
    }

    /// Ids of paths have the top bit set, which counting never reaches.
    fn of_path(path: &std::path::Path) -> Self {
        use std::hash::{DefaultHasher, Hash, Hasher};
        let mut h = DefaultHasher::new();
        path.hash(&mut h);
        Self(h.finish() | 1 << 63)
    }
}

#[derive(Clone, PartialEq, Eq)]
pub enum Handle {
    /// A file, read when it is first drawn.
    Path(Id, PathBuf),
    /// An encoded picture (PNG, JPEG, …).
    Bytes(Id, Bytes),
    /// Straight-alpha RGBA rows.
    Rgba {
        id: Id,
        width: u32,
        height: u32,
        pixels: Bytes,
    },
}

impl Handle {
    /// The same path gives the same id: a file replaced on disk is not
    /// read again while its picture is still in use.
    pub fn from_path(path: impl Into<PathBuf>) -> Self {
        let path = path.into();
        Self::Path(Id::of_path(&path), path)
    }

    pub fn from_bytes(bytes: impl Into<Bytes>) -> Self {
        Self::Bytes(Id::unique(), bytes.into())
    }

    pub fn from_rgba(width: u32, height: u32, pixels: impl Into<Bytes>) -> Self {
        Self::Rgba {
            id: Id::unique(),
            width,
            height,
            pixels: pixels.into(),
        }
    }

    pub const fn id(&self) -> Id {
        match self {
            Self::Path(id, _) | Self::Bytes(id, _) | Self::Rgba { id, .. } => *id,
        }
    }
}

impl std::fmt::Debug for Handle {
    /// No path and no pixels: this may end up in a log.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Path(id, _) => write!(f, "Path({id:?})"),
            Self::Bytes(id, b) => write!(f, "Bytes({id:?}, {} bytes)", b.len()),
            Self::Rgba {
                id, width, height, ..
            } => write!(f, "Rgba({id:?}, {width}x{height})"),
        }
    }
}

/// The longest side given to the graphics card as one texture; every
/// supported one takes at least this. A scrolled capture can be longer.
const TILE: u32 = 8192;

/// A picture ready to draw, in pieces no larger than [`TILE`].
struct Picture {
    source: Source,
    width: u32,
    height: u32,
    tiles: Vec<(Rectangle<u32>, Arc<RenderImage>)>,
}

/// What a picture was made from, which says how long it may be kept.
enum Source {
    Pixels,
    /// The app lets go of these once the picture is replaced.
    Encoded(Bytes),
    File,
}

/// Writes the RGBA row each `line` gives as BGRA. The app shows a new
/// picture after every edit, so a big one is shared out over the cores:
/// the UI waits for this.
fn fill_rows<'p>(bgra: &mut [u8], row: usize, line: impl Fn(usize) -> &'p [u8] + Sync) {
    const WORTH_A_THREAD: usize = 4 << 20;
    let cores = std::thread::available_parallelism().map_or(1, usize::from);
    let threads = (bgra.len() / WORTH_A_THREAD).clamp(1, cores);
    let rows = (bgra.len() / row).div_ceil(threads);
    let fill = |first: usize, part: &mut [u8]| {
        for (n, to) in part.chunks_exact_mut(row).enumerate() {
            let from = line(first + n).as_chunks::<4>().0;
            for (to, [r, g, b, a]) in to.as_chunks_mut::<4>().0.iter_mut().zip(from) {
                *to = [*b, *g, *r, *a];
            }
        }
    };
    std::thread::scope(|s| {
        let mut parts = bgra.chunks_mut(rows * row).enumerate();
        let own = parts.next();
        for (n, part) in parts {
            let fill = &fill;
            s.spawn(move || fill(n * rows, part));
        }
        if let Some((_, part)) = own {
            fill(0, part);
        }
    });
}

impl Picture {
    fn from_rgba(width: u32, height: u32, pixels: &[u8]) -> Option<Self> {
        let row = width as usize * 4;
        if width == 0 || height == 0 || pixels.len() < row * height as usize {
            return None;
        }
        let mut tiles = Vec::new();
        for y in (0..height).step_by(TILE as usize) {
            for x in (0..width).step_by(TILE as usize) {
                let (w, h) = (TILE.min(width - x), TILE.min(height - y));
                let mut bgra = vec![0; w as usize * h as usize * 4];
                fill_rows(&mut bgra, w as usize * 4, |line| {
                    let start = (y as usize + line) * row + x as usize * 4;
                    &pixels[start..start + w as usize * 4]
                });
                let buffer = image::RgbaImage::from_raw(w, h, bgra)?;
                tiles.push((
                    Rectangle {
                        x,
                        y,
                        width: w,
                        height: h,
                    },
                    Arc::new(RenderImage::new(vec![image::Frame::new(buffer)])),
                ));
            }
        }
        Some(Self {
            source: Source::Pixels,
            width,
            height,
            tiles,
        })
    }

    fn decode(bytes: &[u8]) -> Option<Self> {
        let rgba = image::load_from_memory(bytes).ok()?.into_rgba8();
        Self::from_rgba(rgba.width(), rgba.height(), rgba.as_raw())
    }

    /// Whether to keep it while no window shows it: a small one the app
    /// may show again. One the app has replaced must go, since a redacted
    /// image replaces the original this way.
    fn keep(&self) -> bool {
        let small = u64::from(self.width) * u64::from(self.height) <= KEEP_MAX_PIXELS;
        small
            && match &self.source {
                Source::Pixels => false,
                Source::Encoded(b) => !b.is_unique(),
                Source::File => true,
            }
    }
}

enum Entry {
    /// Being decoded off the UI thread.
    Loading,
    Ready(Rc<Picture>),
    Failed,
}

/// Pictures small enough to keep once they are off screen, so a list
/// scrolled back doesn't blink.
const KEEP_MAX_PIXELS: u64 = 640 * 640;
const KEEP_COUNT: usize = 96;

/// The pictures drawn by any window. A picture no window shows any more
/// is freed, apart from the last few thumbnails.
#[derive(Default)]
pub(crate) struct Pictures {
    entries: RefCell<HashMap<Id, Entry>>,
    sizes: RefCell<HashMap<Id, Size>>,
    used: RefCell<HashMap<window::Id, Vec<Id>>>,
    kept: RefCell<VecDeque<Id>>,
}

impl Pictures {
    /// The picture's own size, read from its header the first time.
    fn size(&self, handle: &Handle) -> Size {
        if let Handle::Rgba { width, height, .. } = handle {
            return Size::new(*width as f32, *height as f32);
        }
        if let Some(s) = self.sizes.borrow().get(&handle.id()) {
            return *s;
        }
        let size = match handle {
            Handle::Bytes(_, b) => image::ImageReader::new(std::io::Cursor::new(b))
                .with_guessed_format()
                .ok()
                .and_then(|r| r.into_dimensions().ok()),
            Handle::Path(_, p) => image::image_dimensions(p).ok(),
            Handle::Rgba { .. } => None,
        }
        .map_or(Size::ZERO, Size::from);
        self.sizes.borrow_mut().insert(handle.id(), size);
        size
    }

    /// The picture, or `None` while it is being decoded.
    fn get(self: &Rc<Self>, handle: &Handle, app: &mut App) -> Option<Rc<Picture>> {
        let id = handle.id();
        match self.entries.borrow().get(&id) {
            Some(Entry::Ready(p)) => return Some(p.clone()),
            Some(Entry::Loading | Entry::Failed) => return None,
            None => {}
        }
        let decode: Box<dyn FnOnce() -> Option<Picture> + Send> = match handle {
            Handle::Rgba {
                width,
                height,
                pixels,
                ..
            } => {
                let picture = Picture::from_rgba(*width, *height, pixels).map(Rc::new);
                let entry = picture.clone().map_or(Entry::Failed, Entry::Ready);
                self.entries.borrow_mut().insert(id, entry);
                return picture;
            }
            Handle::Bytes(_, b) => {
                let b = b.clone();
                Box::new(move || {
                    let picture = Picture::decode(&b)?;
                    let source = Source::Encoded(b);
                    Some(Picture { source, ..picture })
                })
            }
            Handle::Path(_, p) => {
                let p = p.clone();
                Box::new(move || {
                    let picture = Picture::decode(&std::fs::read(p).ok()?)?;
                    let source = Source::File;
                    Some(Picture { source, ..picture })
                })
            }
        };
        self.entries.borrow_mut().insert(id, Entry::Loading);
        let decoded = app.background_executor().spawn(async move { decode() });
        let pictures = Rc::downgrade(self);
        app.spawn(async move |cx| {
            let decoded = decoded.await;
            cx.update(|cx| {
                let Some(pictures) = pictures.upgrade() else {
                    return;
                };
                // Let go of while it was decoding.
                if !pictures.entries.borrow().contains_key(&id) {
                    return;
                }
                let entry = decoded.map_or(Entry::Failed, |p| Entry::Ready(Rc::new(p)));
                pictures.entries.borrow_mut().insert(id, entry);
                cx.refresh_windows();
            });
        })
        .detach();
        None
    }

    /// `window` now shows exactly `ids`.
    pub(crate) fn shown(
        &self,
        window: window::Id,
        ids: Vec<Id>,
        current: Option<&mut gpui::Window>,
        app: &mut App,
    ) {
        self.used.borrow_mut().insert(window, ids);
        self.free_unused(current, app);
    }

    pub(crate) fn window_closed(&self, window: window::Id, app: &mut App) {
        self.used.borrow_mut().remove(&window);
        self.free_unused(None, app);
    }

    fn free_unused(&self, mut current: Option<&mut gpui::Window>, app: &mut App) {
        let mut freed = Vec::new();
        {
            let used = self.used.borrow();
            let used: HashSet<Id> = used.values().flatten().copied().collect();
            let mut entries = self.entries.borrow_mut();
            let mut kept = self.kept.borrow_mut();
            let keep = |entries: &HashMap<Id, Entry>, id: &Id| matches!(entries.get(id), Some(Entry::Ready(p)) if p.keep());
            kept.retain(|id| !used.contains(id) && keep(&entries, id));
            let unused: Vec<Id> = entries
                .keys()
                .filter(|id| !used.contains(id) && !kept.contains(id))
                .copied()
                .collect();
            for id in unused {
                if keep(&entries, &id) {
                    kept.push_back(id);
                } else {
                    freed.extend(entries.remove(&id));
                }
            }
            while kept.len() > KEEP_COUNT {
                freed.extend(kept.pop_front().and_then(|id| entries.remove(&id)));
            }
            self.sizes
                .borrow_mut()
                .retain(|id, _| entries.contains_key(id) || used.contains(id));
        }
        for entry in freed {
            if let Entry::Ready(p) = entry {
                for (_, image) in &p.tiles {
                    app.drop_image(image.clone(), current.as_deref_mut());
                }
            }
        }
    }
}

pub struct Image {
    handle: Handle,
    width: Length,
    height: Length,
    fit: ContentFit,
    crop: Option<Rectangle<u32>>,
    opacity: f32,
    radius: Radius,
    natural: Size,
    placed: Placed,
    /// Drawn in place of `placed` when see-through.
    faded: Option<AnyElement>,
}

impl Image {
    pub fn width(mut self, w: impl Into<Length>) -> Self {
        self.width = w.into();
        self
    }

    pub fn height(mut self, h: impl Into<Length>) -> Self {
        self.height = h.into();
        self
    }

    pub fn content_fit(mut self, fit: ContentFit) -> Self {
        self.fit = fit;
        self
    }

    /// Shows only this part of the picture (its own pixels).
    pub fn crop(mut self, region: Rectangle<u32>) -> Self {
        self.crop = Some(region);
        self
    }

    pub fn opacity(mut self, opacity: impl Into<Pixels>) -> Self {
        self.opacity = opacity.into().0;
        self
    }

    pub fn border_radius(mut self, r: impl Into<Radius>) -> Self {
        self.radius = r.into();
        self
    }
}

/// How far to move a picture so that its pixels line up with the
/// screen's, when it has one for each: smoothing would blur every one of
/// them otherwise.
fn onto_pixels(whole: Rectangle, pixels: i32, scale: f32) -> Vector {
    if (whole.width * scale - pixels as f32).abs() >= 0.5 {
        return Vector::new(0.0, 0.0);
    }
    let off = |v: f32| (v * scale).round() / scale - v;
    Vector::new(off(whole.x), off(whole.y))
}

/// The pieces of a picture, where each goes, and what of them shows.
#[derive(Default)]
struct Placed {
    pieces: Vec<(Arc<RenderImage>, Rectangle)>,
    visible: Rectangle,
    radius: Radius,
}

impl Placed {
    fn paint(self, window: &mut gpui::Window) {
        let scale = window.scale_factor();
        for (image, whole) in self.pieces {
            let shift = onto_pixels(whole, image.size(0).width.0, scale);
            let whole = whole + shift;
            let Some(part) = (self.visible + shift).intersection(&whole) else {
                continue;
            };
            let drawn = window.paint_image(
                convert::bounds(part),
                convert::bounds(whole),
                convert::corners(self.radius, whole.size()),
                image,
                0,
                false,
            );
            if let Err(e) = drawn {
                tracing::warn!("a picture could not be drawn: {e}");
            }
        }
    }
}

/// Decodes and keeps the picture as if it were drawn this frame.
pub(super) fn hold(handle: &Handle, ui: &Ui, app: &mut App) {
    ui.images.borrow_mut().push(handle.id());
    ui.pictures.get(handle, app);
}

impl Image {
    fn place(&self, bounds: Rectangle, ui: &Ui, app: &mut App) -> Placed {
        ui.images.borrow_mut().push(self.handle.id());
        let Some(picture) = ui.pictures.get(&self.handle, app) else {
            return Placed::default();
        };
        let region = self.crop.unwrap_or(Rectangle {
            x: 0,
            y: 0,
            width: picture.width,
            height: picture.height,
        });
        if region.width == 0 || region.height == 0 {
            return Placed::default();
        }
        let fitted = self.fit.fit(self.natural, bounds.size());
        let shown = Rectangle::new(
            Point::new(
                bounds.x + (bounds.width - fitted.width) / 2.0,
                bounds.y + (bounds.height - fitted.height) / 2.0,
            ),
            fitted,
        );
        let (kx, ky) = (
            shown.width / region.width as f32,
            shown.height / region.height as f32,
        );
        Placed {
            visible: shown.intersection(&bounds).unwrap_or_default(),
            radius: self.radius,
            pieces: picture
                .tiles
                .iter()
                .map(|(at, image)| {
                    let whole = Rectangle {
                        x: shown.x + (at.x as f32 - region.x as f32) * kx,
                        y: shown.y + (at.y as f32 - region.y as f32) * ky,
                        width: at.width as f32 * kx,
                        height: at.height as f32 * ky,
                    };
                    (image.clone(), whole)
                })
                .collect(),
        }
    }
}

impl<M: 'static> Widget<M> for Image {
    fn size(&self) -> Size<Length> {
        Size::new(self.width, self.height)
    }

    fn layout(&mut self, cx: &mut LayoutCx, limits: &Limits) -> Size {
        self.natural = self.crop.map_or_else(
            || cx.ui.pictures.size(&self.handle),
            |r| Size::new(r.width as f32, r.height as f32),
        );
        let room = limits.width(self.width).height(self.height).max;
        let fitted = self.fit.fit(self.natural, room);
        let side = |l: Length, room: f32, fitted: f32| match l {
            Length::Shrink => room.min(fitted),
            _ => room,
        };
        Size::new(
            side(self.width, room.width, fitted.width),
            side(self.height, room.height, fitted.height),
        )
    }

    fn prepaint(&mut self, bounds: Rectangle, cx: &mut PaintCx<M>) {
        let placed = self.place(bounds, cx.ui, cx.app);
        if self.opacity >= 1.0 {
            self.placed = placed;
            return;
        }
        // Only a GPUI element can be drawn see-through.
        let mut faded = gpui::div()
            .size_full()
            .opacity(self.opacity)
            .child(
                gpui::canvas(|_, _, _| (), move |_, (), window, _| placed.paint(window))
                    .size_full(),
            )
            .into_any_element();
        faded.prepaint_as_root(
            convert::point(bounds.position()),
            convert::size(bounds.size()).into(),
            cx.window,
            cx.app,
        );
        self.faded = Some(faded);
    }

    fn paint(&mut self, _: Rectangle, cx: &mut PaintCx<M>) {
        match &mut self.faded {
            Some(f) => f.paint(cx.window, cx.app),
            None => std::mem::take(&mut self.placed).paint(cx.window),
        }
    }
}

impl<'a, M: 'static> From<Image> for Element<'a, M> {
    fn from(i: Image) -> Self {
        Element::new(i)
    }
}

pub fn image(handle: impl Into<Handle>) -> Image {
    Image {
        handle: handle.into(),
        width: Length::Shrink,
        height: Length::Shrink,
        fit: ContentFit::Contain,
        crop: None,
        opacity: 1.0,
        radius: Radius::default(),
        natural: Size::ZERO,
        placed: Placed::default(),
        faded: None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A redacted image replaces the original: the original must not stay
    /// in memory because it is small.
    #[test]
    fn a_picture_the_app_let_go_of_is_not_kept() {
        let mut p = Picture::from_rgba(1, 1, &[0; 4]).expect("valid pixels");
        assert!(!p.keep());
        let theirs = Bytes::from(vec![0; 4]);
        p.source = Source::Encoded(theirs.clone());
        assert!(p.keep());
        drop(theirs);
        assert!(!p.keep());
    }

    #[test]
    fn a_long_capture_is_cut_into_pieces_that_cover_it() {
        let (w, h) = (2, TILE + 3);
        let mut pixels = vec![0u8; (w * h * 4) as usize];
        // The first pixel of the second piece, as RGBA.
        let at = (TILE * w * 4) as usize;
        pixels[at..at + 4].copy_from_slice(&[1, 2, 3, 4]);
        let p = Picture::from_rgba(w, h, &pixels).expect("valid pixels");
        assert_eq!(p.tiles.len(), 2);
        assert_eq!(
            p.tiles[1].0,
            Rectangle {
                x: 0,
                y: TILE,
                width: 2,
                height: 3
            }
        );
        // GPUI wants BGRA.
        assert_eq!(&p.tiles[1].1.as_bytes(0).unwrap()[..4], &[3, 2, 1, 4]);
    }

    #[test]
    fn a_picture_at_actual_size_lands_on_whole_screen_pixels() {
        let at = |x, y, width| Rectangle {
            x,
            y,
            width,
            height: 10.0,
        };
        assert_eq!(
            onto_pixels(at(10.25, 3.5, 100.0), 100, 1.0),
            Vector::new(-0.25, 0.5)
        );
        // 200 picture pixels in 100 points on a screen of twice the
        // density: 10.25 points is 20.5 of its pixels.
        assert_eq!(
            onto_pixels(at(10.25, 3.5, 100.0), 200, 2.0),
            Vector::new(0.25, 0.0)
        );
        assert_eq!(
            onto_pixels(at(10.25, 3.5, 50.0), 100, 1.0),
            Vector::new(0.0, 0.0),
            "a zoomed picture stays where it is"
        );
    }

    #[test]
    fn a_picture_shared_out_over_threads_comes_out_whole() {
        let (w, h) = (1500, 3001);
        let pixels: Vec<u8> = (0..w * h).flat_map(|i: u32| i.to_le_bytes()).collect();
        let p = Picture::from_rgba(w, h, &pixels).expect("valid pixels");
        let shown = p.tiles[0].1.as_bytes(0).expect("one frame");
        assert!(shown
            .as_chunks::<4>()
            .0
            .iter()
            .zip(pixels.as_chunks::<4>().0)
            .all(|([b, g, r, a], from)| [*r, *g, *b, *a] == *from));
    }

    #[test]
    fn too_few_pixels_are_refused() {
        assert!(Picture::from_rgba(10, 10, &[0; 16]).is_none());
        assert!(Picture::from_rgba(0, 0, &[]).is_none());
    }

    #[test]
    fn debug_shows_no_path() {
        let h = Handle::from_path("/home/someone/secret.png");
        assert!(!format!("{h:?}").contains("someone"));
    }
}
