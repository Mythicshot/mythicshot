//! The trial stamp drawn into a picture.
//!
//! A trial workspace's uploads carry the Mythicshot stamp in the file itself: the brand's small
//! mark and the wordmark on a dark translucent pill in the bottom right corner, the same chip the
//! site draws over a trial's pages. The copy on the computer stays clean: nothing here changes a
//! picture in place unless the caller asks for it ([`PreparedStamp::apply_in_place`],
//! [`PreparedStamp::apply_to_rgba`]).
//!
//! The size and placement are in [`rule`]. The artwork is the small mark drawn as vector shapes
//! ([`MARK_POLYGONS`], [`MARK_PUPIL`]) and the site's own wordmark picture ([`WORDMARK_PNG`]),
//! resampled with a Lanczos filter: scaled down on every picture up to a little past 4K, scaled
//! up (and a little softer) on larger ones, whose stamp's name is more than 72 pixels tall.
//!
//! For a single picture call [`stamped`]. For every frame of a clip, prepare the stamp once for
//! the frame size ([`PreparedStamp::new`]) and apply it to each frame: the prepared chip is a small
//! premultiplied picture, and applying it touches only the chip's own pixels, with no allocation.
//!
//! What is the same every time: the same build on the same machine gives the same bytes for the
//! same picture, and the chip depends only on its height and whether it carries the name. Another
//! CPU or operating system may draw the prepared chip a level differently in a few pixels (its
//! anti-aliasing and the wordmark's resampling run in floating point), so hashes of stamped files
//! are comparable only on the machine that made them: a mismatch elsewhere means the picture is
//! sent again, never that anything is corrupt.

use std::sync::OnceLock;

use image::RgbaImage;
use image::imageops::FilterType;
use tiny_skia::{Color, FillRule, Paint, PathBuilder, Pixmap, PixmapPaint, Rect, Stroke, Transform};

use crate::render::rounded_rect;

/// The wordmark for dark grounds, the same bytes the site serves for its stamp: "MYTHICSHOT" in
/// Cinzel 600 drawn in the brand gold at three times the size the pages show (153 x 24 there).
pub const WORDMARK_PNG: &[u8] = include_bytes!("../../../assets/brand/wordmark-dark.png");
/// The wordmark picture's size.
pub const WORDMARK_SIZE: (u32, u32) = (459, 72);

/// A polygon of the mark: its points in the mark's 100 x 100 box and its colour.
pub type MarkPolygon = (&'static [(f32, f32)], [u8; 3]);

/// The small mark's polygons, each with its colour: the d20's three purple faces and its gold
/// lens (assets/brand/mythicshot-mark-small.svg, the site's STAMP_MARK).
pub const MARK_POLYGONS: [MarkPolygon; 4] = [
    (&[(53.2, 19.14), (53.2, 8.54), (87.5, 28.35), (87.5, 67.96), (78.32, 62.66)], PURPLE),
    (&[(46.8, 19.14), (21.68, 62.66), (12.5, 67.96), (12.5, 28.35), (46.8, 8.54)], PURPLE),
    (&[(24.88, 68.2), (75.12, 68.2), (84.3, 73.5), (50.0, 93.3), (15.7, 73.5)], PURPLE),
    (&[(50.0, 26.4), (70.44, 61.8), (29.56, 61.8)], GOLD),
];
/// The small mark's pupil: centre, radius and colour.
pub const MARK_PUPIL: ((f32, f32), f32, [u8; 3]) = ((50.0, 50.8), 8.2, INK);
/// The chip's fill: the brand's dark ground at 72 %, as the site's rgba(22, 18, 28, 0.72).
pub const CHIP_RGB: [u8; 3] = INK;
pub const CHIP_ALPHA: f32 = 0.72;
/// The chip's inner line: white at 14 %, one CSS pixel at the site's size.
pub const EDGE_ALPHA: f32 = 0.14;
/// The wordmark's colour: the brand gold.
pub const WORDMARK_RGB: [u8; 3] = GOLD;

const PURPLE: [u8; 3] = [0x6d, 0x4a, 0xe8];
const GOLD: [u8; 3] = [0xf5, 0xb8, 0x41];
const INK: [u8; 3] = [0x16, 0x12, 0x1c];

/// The size and placement rule: the site's (src/stamp.ts, STAMP_CSS), applied to the picture as a
/// page shows it, then carried back to the picture's own pixels.
///
/// 1. The page's view: the picture shrunk to fit a [`STAGE_WIDTH`] x [`STAGE_HEIGHT`] stage, never
///    enlarged (`s = min(1, 1280 / w, 720 / h)`), so it is `w * s` CSS pixels wide. A picture more
///    than [`TALL_RATIO`] times as tall as wide (a long full-page capture) is fitted by its width
///    alone (`s = min(1, 1280 / w)`): a page scrolls through it rather than shrinking it whole.
/// 2. The site's chip height there: `clamp(16, 14 + 0.78 % of that width, 24)` CSS pixels; the
///    name shows only when that width is over 375 (else the mark alone).
/// 3. In the picture's pixels: that height divided by `s`, with no cap, so the stamp keeps its
///    share of the picture at any size and enlarging a picture never makes its stamp smaller.
/// 4. The chip is at most a quarter of the picture wide (the site's 25cqw) and, here, at most a
///    quarter of it tall: a chip with the name that would be wider drops the name; the mark alone
///    shrinks to fit. Under [`MIN_HEIGHT_PX`] the picture is left without a stamp.
/// 5. Inside the chip, in parts of its height: padding 0.26 left and 0.42 right, the mark 0.7
///    square, a gap of 0.22, the name 0.62 tall; the chip sits 0.42 of its height from the right
///    and bottom edges, its ends fully round.
pub mod rule {
    /// The stage a page is taken to show a picture in, in CSS pixels. This is the app's own
    /// choice, not the site's: the site sizes its stamp by the width the picture is shown at and
    /// has no stage. A typical page shows a screenshot about this size or smaller, so the stamp
    /// errs on the visible side.
    pub const STAGE_WIDTH: f64 = 1280.0;
    pub const STAGE_HEIGHT: f64 = 720.0;
    /// A picture more than this many times as tall as wide is fitted to the stage by its width alone.
    pub const TALL_RATIO: f64 = 3.0;
    /// The site's chip height: clamp(MIN, BASE + PER_WIDTH * width, MAX), CSS pixels.
    pub const CSS_MIN: f64 = 16.0;
    pub const CSS_BASE: f64 = 14.0;
    pub const CSS_PER_WIDTH: f64 = 0.0078;
    pub const CSS_MAX: f64 = 24.0;
    /// Below this width as shown (CSS pixels), the site shows the mark alone.
    pub const NARROW_CSS: f64 = 375.0;
    /// The smallest chip worth drawing, picture pixels; below it the picture is not stamped.
    pub const MIN_HEIGHT_PX: u32 = 10;
    /// The chip's largest share of the picture's width and height.
    pub const MAX_SHARE: f64 = 0.25;
    /// Parts of the chip's height.
    pub const INSET: f64 = 0.42;
    pub const PAD_LEFT: f64 = 0.26;
    pub const PAD_RIGHT: f64 = 0.42;
    pub const MARK: f64 = 0.7;
    pub const GAP: f64 = 0.22;
    pub const WORD: f64 = 0.62;
}

/// Why a picture was left without a stamp.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NotStamped {
    /// The picture is too small for a readable stamp (under [`rule::MIN_HEIGHT_PX`]).
    TooSmall { width: u32, height: u32 },
    /// A prepared stamp was given a picture of another size.
    WrongSize { prepared: (u32, u32), picture: (u32, u32) },
    /// A raw buffer is not `width * height * 4` bytes long; `expected` is None when that length
    /// cannot even be counted.
    BufferLength { expected: Option<usize>, got: usize },
    /// A picture so large that its pixels cannot be counted in memory.
    TooLarge { width: u32, height: u32 },
}

impl std::fmt::Display for NotStamped {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            NotStamped::TooSmall { width, height } => write!(f, "a {width} x {height} picture is too small for the stamp"),
            NotStamped::WrongSize { prepared, picture } => write!(f, "the stamp was prepared for {} x {}, the picture is {} x {}", prepared.0, prepared.1, picture.0, picture.1),
            NotStamped::BufferLength { expected: Some(n), got } => write!(f, "the picture's buffer is {got} bytes, not {n}"),
            NotStamped::BufferLength { expected: None, got } => write!(f, "the picture's buffer is {got} bytes, and its size cannot be counted"),
            NotStamped::TooLarge { width, height } => write!(f, "a {width} x {height} picture is too large to stamp"),
        }
    }
}

impl std::error::Error for NotStamped {}

/// Where the chip sits in a picture, in picture pixels: its box, its distance from the right and
/// bottom edges, and whether it carries the name.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StampLayout {
    pub x: u32,
    pub y: u32,
    pub width: u32,
    pub height: u32,
    pub inset: u32,
    pub wordmark: bool,
}

/// The name's left, top, width and height inside the chip, whole pixels.
type WordBox = (u32, u32, u32, u32);

/// The chip's parts, inside its box.
#[derive(Debug, Clone, Copy)]
struct Parts {
    layout: StampLayout,
    /// The mark's left, top and size.
    mark: (f32, f32, f32),
    /// The name's box.
    word: Option<WordBox>,
    /// The inner line's width.
    edge: f32,
}

fn round(v: f64) -> u32 {
    v.round().max(0.0) as u32
}

/// The chip's width, the name's box and the inset for a chip `h` pixels tall.
fn geometry(h: u32, word: bool) -> (u32, Option<WordBox>, u32) {
    let hf = h as f64;
    let inset = round(rule::INSET * hf);
    if !word {
        return (round((rule::PAD_LEFT + rule::MARK + rule::PAD_RIGHT) * hf), None, inset);
    }
    // A whole number of pixels tall, keeping the picture's shape.
    let th = round(rule::WORD * hf).max(1);
    let tw = round(th as f64 * WORDMARK_SIZE.0 as f64 / WORDMARK_SIZE.1 as f64).max(1);
    let tx = round((rule::PAD_LEFT + rule::MARK + rule::GAP) * hf);
    let ty = (h - th) / 2;
    (tx + tw + round(rule::PAD_RIGHT * hf), Some((tx, ty, tw, th)), inset)
}

fn parts(width: u32, height: u32) -> Result<Parts, NotStamped> {
    let too_small = NotStamped::TooSmall { width, height };
    if width == 0 || height == 0 {
        return Err(too_small);
    }
    if buffer_len(width, height).is_none() {
        return Err(NotStamped::TooLarge { width, height });
    }
    let (w, h) = (width as f64, height as f64);
    let by_width = 1f64.min(rule::STAGE_WIDTH / w);
    let s = if h > rule::TALL_RATIO * w { by_width } else { by_width.min(rule::STAGE_HEIGHT / h) };
    let shown = w * s;
    let css = (rule::CSS_BASE + rule::CSS_PER_WIDTH * shown).clamp(rule::CSS_MIN, rule::CSS_MAX);
    let mut chip = css / s;
    let max_w = w * rule::MAX_SHARE;
    let max_h = h * rule::MAX_SHARE;
    let word_units = rule::PAD_LEFT + rule::MARK + rule::GAP + rule::WORD * WORDMARK_SIZE.0 as f64 / WORDMARK_SIZE.1 as f64 + rule::PAD_RIGHT;
    let mark_units = rule::PAD_LEFT + rule::MARK + rule::PAD_RIGHT;
    let mut word = shown > rule::NARROW_CSS;
    if word && (chip * word_units > max_w || chip > max_h) {
        word = false;
    }
    chip = chip.min(max_w / mark_units).min(max_h);
    let mut ch = round(chip);
    // Whole pixels may round a little past the limits; step down until the chip fits.
    let (cw, word_box, inset) = loop {
        if ch < rule::MIN_HEIGHT_PX {
            return Err(too_small);
        }
        let (cw, word_box, inset) = geometry(ch, word);
        if cw as f64 <= max_w && ch as f64 <= max_h {
            break (cw, word_box, inset);
        }
        ch -= 1;
    };
    let hf = ch as f32;
    let size = hf * rule::MARK as f32;
    let mark = (hf * rule::PAD_LEFT as f32, (hf - size) / 2.0, size);
    // The site's one CSS pixel at the largest chip, in whole pixels: the chip then depends only on
    // its height and whether it carries the name.
    let edge = (ch as f64 / rule::CSS_MAX).round().max(1.0) as f32;
    let layout = StampLayout { x: width - inset - cw, y: height - inset - ch, width: cw, height: ch, inset, wordmark: word_box.is_some() };
    Ok(Parts { layout, mark, word: word_box, edge })
}

/// `width * height * 4`, when that can be counted and held in memory at all.
fn buffer_len(width: u32, height: u32) -> Option<usize> {
    (width as usize).checked_mul(height as usize)?.checked_mul(4).filter(|n| *n <= isize::MAX as usize)
}

/// Where the stamp goes on a picture of this size, or why it does not.
pub fn stamp_layout(width: u32, height: u32) -> Result<StampLayout, NotStamped> {
    parts(width, height).map(|p| p.layout)
}

fn wordmark() -> &'static RgbaImage {
    static WORD: OnceLock<RgbaImage> = OnceLock::new();
    WORD.get_or_init(|| image::load_from_memory_with_format(WORDMARK_PNG, image::ImageFormat::Png).expect("the built-in wordmark is a PNG").to_rgba8())
}

fn paint(rgb: [u8; 3], alpha: f32) -> Paint<'static> {
    let mut p = Paint::default();
    p.set_color(Color::from_rgba8(rgb[0], rgb[1], rgb[2], (alpha * 255.0).round() as u8));
    p.anti_alias = true;
    p
}

/// Draws the chip into a picture of its own size, premultiplied.
fn draw_chip(p: &Parts) -> Pixmap {
    let l = p.layout;
    let mut pm = Pixmap::new(l.width, l.height).expect("the chip is at least the smallest stamp");
    let (w, h) = (l.width as f32, l.height as f32);
    if let Some(path) = Rect::from_xywh(0.0, 0.0, w, h).and_then(|r| rounded_rect(r, h / 2.0)) {
        pm.fill_path(&path, &paint(CHIP_RGB, CHIP_ALPHA), FillRule::Winding, Transform::identity(), None);
    }
    // The site's inset box-shadow: a line inside the chip's edge, over its fill.
    let e = p.edge;
    if let Some(path) = Rect::from_xywh(e / 2.0, e / 2.0, w - e, h - e).and_then(|r| rounded_rect(r, (h - e) / 2.0)) {
        let stroke = Stroke { width: e, ..Stroke::default() };
        pm.stroke_path(&path, &paint([255, 255, 255], EDGE_ALPHA), &stroke, Transform::identity(), None);
    }
    let (mx, my, ms) = p.mark;
    let t = Transform::from_row(ms / 100.0, 0.0, 0.0, ms / 100.0, mx, my);
    for (points, rgb) in MARK_POLYGONS {
        let mut pb = PathBuilder::new();
        pb.move_to(points[0].0, points[0].1);
        for &(x, y) in &points[1..] {
            pb.line_to(x, y);
        }
        pb.close();
        if let Some(path) = pb.finish() {
            pm.fill_path(&path, &paint(rgb, 1.0), FillRule::Winding, t, None);
        }
    }
    let ((cx, cy), r, rgb) = MARK_PUPIL;
    if let Some(path) = PathBuilder::from_circle(cx, cy, r) {
        pm.fill_path(&path, &paint(rgb, 1.0), FillRule::Winding, t, None);
    }
    if let Some((tx, ty, tw, th)) = p.word {
        let small = image::imageops::resize(wordmark(), tw, th, FilterType::Lanczos3);
        let mut word = Pixmap::new(tw, th).expect("the name is at least one pixel");
        for (d, s) in word.data_mut().chunks_exact_mut(4).zip(small.pixels()) {
            let a = s.0[3] as u32;
            for (dc, &sc) in d[..3].iter_mut().zip(&s.0[..3]) {
                *dc = ((sc as u32 * a + 127) / 255) as u8;
            }
            d[3] = a as u8;
        }
        pm.draw_pixmap(tx as i32, ty as i32, word.as_ref(), &PixmapPaint::default(), Transform::identity(), None);
    }
    pm
}

/// A stamp drawn once for one picture size, applied to every picture (every frame) of that size.
/// It is `Send + Sync`, so the frames of a clip can share one across threads.
#[derive(Debug, Clone)]
pub struct PreparedStamp {
    size: (u32, u32),
    layout: StampLayout,
    /// The chip, premultiplied RGBA, `layout.width` x `layout.height`.
    chip: Vec<u8>,
}

impl PreparedStamp {
    /// Draws the stamp for pictures of this size, or says why such a picture is not stamped.
    pub fn new(width: u32, height: u32) -> Result<Self, NotStamped> {
        let p = parts(width, height)?;
        Ok(Self { size: (width, height), layout: p.layout, chip: draw_chip(&p).take() })
    }

    /// Where the chip sits.
    pub fn layout(&self) -> StampLayout {
        self.layout
    }

    /// The picture size this stamp was prepared for.
    pub fn size(&self) -> (u32, u32) {
        self.size
    }

    /// A stamped copy of the picture; the picture itself is not changed.
    pub fn apply(&self, picture: &RgbaImage) -> Result<RgbaImage, NotStamped> {
        let mut out = picture.clone();
        self.apply_in_place(&mut out)?;
        Ok(out)
    }

    /// Draws the stamp into the picture itself. For a frame the caller owns and does not keep
    /// clean; a picture of another size is refused and left as it was.
    pub fn apply_in_place(&self, picture: &mut RgbaImage) -> Result<(), NotStamped> {
        let (w, h) = picture.dimensions();
        self.apply_to_rgba(picture, w, h)
    }

    /// Draws the stamp into a raw RGBA buffer (straight alpha, rows packed, `width * height * 4`
    /// bytes). A buffer of another size is refused and left as it was.
    pub fn apply_to_rgba(&self, rgba: &mut [u8], width: u32, height: u32) -> Result<(), NotStamped> {
        if (width, height) != self.size {
            return Err(NotStamped::WrongSize { prepared: self.size, picture: (width, height) });
        }
        let expected = buffer_len(width, height);
        if expected != Some(rgba.len()) {
            return Err(NotStamped::BufferLength { expected, got: rgba.len() });
        }
        let l = self.layout;
        let stride = width as usize * 4;
        let row = l.width as usize * 4;
        // Inside the checked length, since the chip lies inside the picture; checked all the same.
        let bad = NotStamped::BufferLength { expected, got: rgba.len() };
        for y in 0..l.height as usize {
            let src = &self.chip[y * row..(y + 1) * row];
            let start = (l.y as usize + y).checked_mul(stride).and_then(|s| s.checked_add(l.x as usize * 4)).ok_or(bad)?;
            let dst = rgba.get_mut(start..start.checked_add(row).ok_or(bad)?).ok_or(bad)?;
            for (d, s) in dst.chunks_exact_mut(4).zip(src.chunks_exact(4)) {
                over(d, s);
            }
        }
        Ok(())
    }
}

/// A premultiplied source pixel over a straight-alpha destination pixel, in integers:
/// alpha `sa + da (1 - sa)`, colour `(sc sa + dc da (1 - sa)) / alpha`.
#[inline]
fn over(d: &mut [u8], s: &[u8]) {
    let sa = s[3] as u32;
    if sa == 0 {
        return;
    }
    let da = d[3] as u32;
    // Both terms in 255 * 255 units of alpha.
    let back = da * (255 - sa);
    let cover = sa * 255 + back;
    for (dc, &sc) in d[..3].iter_mut().zip(&s[..3]) {
        let num = sc as u32 * 65025 + *dc as u32 * back;
        *dc = ((num + cover / 2) / cover).min(255) as u8;
    }
    d[3] = ((cover + 127) / 255) as u8;
}

/// The picture with the stamp drawn on a copy; the picture itself is never changed. A picture too
/// small for a readable stamp is refused with [`NotStamped::TooSmall`], so the caller can upload
/// it as it is and say so.
pub fn stamped(picture: &RgbaImage) -> Result<RgbaImage, NotStamped> {
    PreparedStamp::new(picture.width(), picture.height())?.apply(picture)
}
