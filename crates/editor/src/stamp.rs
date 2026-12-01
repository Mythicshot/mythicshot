//! The trial stamp drawn into a picture.
//!
//! A trial workspace's uploads carry the Mythicshot stamp in the file itself: the brand's small
//! mark and the wordmark on a dark translucent pill in the bottom right corner, the same chip the
//! site draws over a trial's pages. The copy on the computer stays clean: nothing here changes a
//! picture in place unless the caller asks for it ([`PreparedStamp::apply_in_place`]).
//!
//! The rule is in [`rule`]; the artwork is the small mark as vector shapes ([`MARK_POLYGONS`],
//! [`MARK_PUPIL`]) and the site's own wordmark picture ([`WORDMARK_PNG`]).

use image::RgbaImage;

/// The wordmark for dark grounds, the same bytes the site serves for its stamp: "MYTHICSHOT" in
/// Cinzel 600 drawn at three times the size the pages show (153 x 24 there).
pub const WORDMARK_PNG: &[u8] = include_bytes!("../../../assets/brand/wordmark-dark.png");

/// Why a picture was left without a stamp.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NotStamped {
    /// The picture is too small for a readable stamp (below [`rule::MIN_HEIGHT_PX`]).
    TooSmall { width: u32, height: u32 },
    /// A prepared stamp was given a picture of another size.
    WrongSize { prepared: (u32, u32), picture: (u32, u32) },
}

/// Where the chip sits in a picture, in picture pixels.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StampLayout {
    pub x: u32,
    pub y: u32,
    pub width: u32,
    pub height: u32,
    pub inset: u32,
    pub wordmark: bool,
}

/// The size and placement rule.
pub mod rule {
    pub const MIN_HEIGHT_PX: u32 = 0;
}

/// The small mark's polygons in its 100 x 100 box, each with its colour.
pub const MARK_POLYGONS: [(&[(f32, f32)], [u8; 3]); 4] = [(&[], [0; 3]), (&[], [0; 3]), (&[], [0; 3]), (&[], [0; 3])];
/// The small mark's pupil: centre, radius and colour.
pub const MARK_PUPIL: ((f32, f32), f32, [u8; 3]) = ((0.0, 0.0), 0.0, [0; 3]);
/// The chip's fill colour and alpha.
pub const CHIP_RGB: [u8; 3] = [0; 3];
pub const CHIP_ALPHA: f32 = 0.0;
/// The wordmark's colour.
pub const WORDMARK_RGB: [u8; 3] = [0; 3];

/// Where the stamp goes on a picture of this size, or why it does not.
pub fn stamp_layout(_width: u32, _height: u32) -> Result<StampLayout, NotStamped> {
    todo!()
}

/// A stamp drawn once for one picture size, applied to every picture (every frame) of that size.
#[derive(Debug, Clone)]
pub struct PreparedStamp {}

impl PreparedStamp {
    pub fn new(_width: u32, _height: u32) -> Result<Self, NotStamped> {
        todo!()
    }
    pub fn layout(&self) -> StampLayout {
        todo!()
    }
    pub fn size(&self) -> (u32, u32) {
        todo!()
    }
    pub fn apply(&self, _picture: &RgbaImage) -> Result<RgbaImage, NotStamped> {
        todo!()
    }
    pub fn apply_in_place(&self, _picture: &mut RgbaImage) -> Result<(), NotStamped> {
        todo!()
    }
    pub fn apply_to_rgba(&self, _rgba: &mut [u8], _width: u32, _height: u32) -> Result<(), NotStamped> {
        todo!()
    }
}

/// The picture with the stamp drawn on a copy; the input is never changed.
pub fn stamped(_picture: &RgbaImage) -> Result<RgbaImage, NotStamped> {
    todo!()
}
