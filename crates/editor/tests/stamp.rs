//! The trial stamp drawn into a picture (src/stamp.rs).
//!
//! Golden pictures hold only the stamp's corner of each stamped picture (the rest is checked to
//! be untouched byte for byte), so they stay small. To accept a deliberate change, run with
//! `MYTHICSHOT_BLESS=1` and review the new PNGs before committing them; with
//! `MYTHICSHOT_STAMP_PREVIEW=<dir>` the preview pictures are written there as well.
//!
//! Tolerance: at most 2 per channel. The drawing is deterministic for one build (the tests below
//! hold it to the byte), but the anti-aliasing of the chip and the mark and the resampling of the
//! wordmark run in f32, where another CPU's vector path may round a channel by one; a stamp moved
//! or resized by a single pixel changes edge pixels by far more than 2, so the bound still catches
//! every change of placement, size or colour.

use std::path::PathBuf;

use image::Rgba;
use mythicshot_editor::RgbaImage;
use mythicshot_editor::stamp::{self, NotStamped, PreparedStamp, StampLayout, stamp_layout, stamped};

const TOLERANCE: i32 = 2;

fn hex(s: &str) -> [u8; 3] {
    let s = s.trim_start_matches('#');
    let v = u32::from_str_radix(s, 16).unwrap();
    [(v >> 16) as u8, (v >> 8) as u8, v as u8]
}

/// A light screenshot-like picture: the brand's light ground, a title bar, a side bar, cards and
/// lines of "text". Deterministic, so the goldens are too.
fn light(w: u32, h: u32) -> RgbaImage {
    shot(w, h, hex("#f7f5fb"), hex("#fdfcff"), hex("#ddd7ea"), hex("#5c5470"), hex("#6d4ae8"))
}

/// The same picture in the dark colours.
fn dark(w: u32, h: u32) -> RgbaImage {
    shot(w, h, hex("#16121c"), hex("#1e1928"), hex("#3a3250"), hex("#b2a8c6"), hex("#7352ea"))
}

fn shot(w: u32, h: u32, ground: [u8; 3], surface: [u8; 3], border: [u8; 3], text: [u8; 3], accent: [u8; 3]) -> RgbaImage {
    let u = (w.min(h) / 40).max(1);
    let bar = u * 3;
    let side = w / 6;
    RgbaImage::from_fn(w, h, |x, y| {
        let c = if y < bar {
            if x > w - bar * 4 && x < w - bar * 3 { accent } else { surface }
        } else if x < side {
            if (y / (u * 2)).is_multiple_of(3) && x > u && x < side - u * 2 { text } else { border }
        } else {
            let cx = (x - side) % (w / 3).max(1);
            let cy = (y - bar) % (h / 3).max(1);
            let in_card = cx > u && cx < (w / 3).max(1) - u && cy > u && cy < (h / 3).max(1) - u;
            if in_card {
                if (cy / u) % 3 == 1 && cx > u * 2 && cx < (w / 3).max(1) * 2 / 3 { text } else { surface }
            } else {
                ground
            }
        };
        Rgba([c[0], c[1], c[2], 255])
    })
}

fn golden_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/golden/stamp")
}

/// The stamp's corner: from one inset left of and above the chip to the picture's corner.
fn corner(img: &RgbaImage, l: StampLayout) -> (u32, u32, RgbaImage) {
    let x0 = l.x.saturating_sub(l.inset);
    let y0 = l.y.saturating_sub(l.inset);
    let crop = image::imageops::crop_imm(img, x0, y0, img.width() - x0, img.height() - y0).to_image();
    (x0, y0, crop)
}

fn worst(a: &RgbaImage, b: &RgbaImage) -> i32 {
    a.pixels().zip(b.pixels()).map(|(p, q)| (0..4).map(|c| (p.0[c] as i32 - q.0[c] as i32).abs()).max().unwrap()).max().unwrap_or(0)
}

/// Whether the goldens are to be written: only with `MYTHICSHOT_BLESS` set to exactly `1`, and
/// never on a CI machine (`CI` set), where a golden must only ever be compared.
fn blessing() -> bool {
    let asked = std::env::var("MYTHICSHOT_BLESS").is_ok_and(|v| v == "1");
    assert!(!(asked && std::env::var_os("CI").is_some()), "MYTHICSHOT_BLESS is refused where CI is set");
    asked
}

fn check_golden(name: &str, clean: &RgbaImage) {
    let out = stamped(clean).unwrap();
    let l = stamp_layout(clean.width(), clean.height()).unwrap();
    let (x0, y0, crop) = corner(&out, l);
    // Everything outside the stamp's corner is untouched.
    for (x, y, p) in out.enumerate_pixels() {
        if x < x0 || y < y0 {
            assert_eq!(p, clean.get_pixel(x, y), "{name}: pixel {x},{y} outside the stamp changed");
        }
    }
    if let Some(dir) = std::env::var_os("MYTHICSHOT_STAMP_PREVIEW") {
        std::fs::create_dir_all(&dir).unwrap();
        out.save(PathBuf::from(dir).join(format!("{name}.png"))).unwrap();
    }
    let path = golden_dir().join(format!("{name}.png"));
    if blessing() {
        std::fs::create_dir_all(golden_dir()).unwrap();
        crop.save(&path).unwrap();
        panic!("{name}: blessed {}, rerun without MYTHICSHOT_BLESS", path.display());
    }
    assert!(path.exists(), "{name}: no golden picture at {}; run with MYTHICSHOT_BLESS=1 and review it", path.display());
    let want = image::open(&path).unwrap().to_rgba8();
    assert_eq!(want.dimensions(), crop.dimensions(), "{name}: the stamp's corner changed size");
    let d = worst(&want, &crop);
    assert!(d <= TOLERANCE, "{name}: pixels differ by up to {d}; rerun with MYTHICSHOT_BLESS=1 if the change is intended");
}

#[test]
fn golden_small() {
    check_golden("small_480x270", &light(480, 270));
}

#[test]
fn golden_720p() {
    check_golden("light_1280x720", &light(1280, 720));
}

#[test]
fn golden_1080p_light() {
    check_golden("light_1920x1080", &light(1920, 1080));
}

#[test]
fn golden_1080p_dark() {
    check_golden("dark_1920x1080", &dark(1920, 1080));
}

#[test]
fn golden_4k() {
    check_golden("light_3840x2160", &light(3840, 2160));
}

#[test]
fn golden_phone() {
    check_golden("phone_1080x2340", &light(1080, 2340));
}

#[test]
fn golden_tiny() {
    check_golden("tiny_96x64", &dark(96, 64));
}

#[test]
fn golden_8k() {
    check_golden("light_7680x4320", &light(7680, 4320));
}

#[test]
fn golden_full_page() {
    check_golden("page_1920x20000", &light(1920, 20000));
}

/// The site's rule written out again from its stylesheet (src/stamp.ts, STAMP_CSS), independently
/// of the module: the picture as the page shows it in a 1280 x 720 stage (by its width alone when
/// it is more than three times as tall as wide), the chip's height clamp(16px, 14px + 0.78cqw,
/// 24px) carried back to picture pixels with no cap, the inset 0.42 of it, the name dropped under
/// 375 px.
fn site_rule(w: u32, h: u32) -> (f64, f64, bool) {
    let by_width = 1f64.min(1280.0 / w as f64);
    let s = if h as f64 > 3.0 * w as f64 { by_width } else { by_width.min(720.0 / h as f64) };
    let shown = w as f64 * s;
    let chip_css = (14.0 + 0.0078 * shown).clamp(16.0, 24.0);
    let chip = chip_css / s;
    (chip, chip * 0.42, shown > 375.0)
}

#[test]
fn placement_follows_the_site_rule() {
    for &(w, h) in &[(480, 270), (640, 480), (800, 600), (1280, 720), (1366, 768), (1920, 1080), (2560, 1440), (3840, 2160), (7680, 4320), (1080, 2340), (1920, 20000), (1001, 777), (5120, 1440)] {
        let l = stamp_layout(w, h).unwrap();
        let (chip, inset, word) = site_rule(w, h);
        assert!((l.height as f64 - chip).abs() <= 1.0, "{w}x{h}: chip {} tall, the site's rule gives {chip:.2}", l.height);
        assert!((l.inset as f64 - inset).abs() <= 1.0, "{w}x{h}: inset {}, the site's rule gives {inset:.2}", l.inset);
        assert_eq!(l.wordmark, word, "{w}x{h}: wordmark");
        // Bottom right corner, one inset from both edges.
        assert_eq!(l.x + l.width + l.inset, w, "{w}x{h}: right edge");
        assert_eq!(l.y + l.height + l.inset, h, "{w}x{h}: bottom edge");
        // Never wider than a quarter of the picture (the site's max-width: 25cqw).
        assert!(l.width as f64 <= w as f64 * 0.25, "{w}x{h}: chip {} wide", l.width);
        // The chip's width from the site's padding, gap, mark and the wordmark's 459:72 shape. Up
        // to 5 px off: the wordmark is drawn a whole number of pixels tall, keeping its shape, so
        // half a pixel of its height is 3.2 px of its width, and three more parts round to pixels.
        let units = if word { 0.26 + 0.7 + 0.22 + 0.62 * 459.0 / 72.0 + 0.42 } else { 0.26 + 0.7 + 0.42 };
        assert!((l.width as f64 - units * l.height as f64).abs() <= 5.0, "{w}x{h}: chip {} wide for {} tall", l.width, l.height);
    }
}

#[test]
fn numbers_for_the_common_sizes() {
    let l = stamp_layout(1920, 1080).unwrap();
    assert_eq!((l.height, l.inset, l.wordmark), (36, 15, true));
    let l = stamp_layout(1280, 720).unwrap();
    assert_eq!((l.height, l.inset, l.wordmark), (24, 10, true));
    let l = stamp_layout(3840, 2160).unwrap();
    assert_eq!((l.height, l.inset, l.wordmark), (72, 30, true));
    // Larger than 4K: no cap, the same share of the picture.
    let l = stamp_layout(7680, 4320).unwrap();
    assert_eq!((l.height, l.wordmark), (144, true));
    // Upscaling a picture never shrinks its stamp relative to it.
    let l = stamp_layout(15360, 8640).unwrap();
    assert_eq!(l.height, 288);
    // A long full-page capture is sized by its width: the stamp of its 1920-wide screen, with the name.
    let l = stamp_layout(1920, 20000).unwrap();
    assert_eq!((l.height, l.inset, l.wordmark), (36, 15, true));
}

#[test]
fn the_chip_depends_only_on_its_height_and_the_name() {
    // Two pictures whose chips come out the same height and both with the name: the same chip.
    let a = PreparedStamp::new(1920, 1080).unwrap();
    let b = PreparedStamp::new(1920, 20000).unwrap();
    assert_eq!((a.layout().height, a.layout().width, a.layout().wordmark), (b.layout().height, b.layout().width, b.layout().wordmark));
    let pa = a.apply(&RgbaImage::from_pixel(1920, 1080, Rgba([0, 0, 0, 0]))).unwrap();
    let pb = b.apply(&RgbaImage::from_pixel(1920, 20000, Rgba([0, 0, 0, 0]))).unwrap();
    let (la, lb) = (a.layout(), b.layout());
    let ca = image::imageops::crop_imm(&pa, la.x, la.y, la.width, la.height).to_image();
    let cb = image::imageops::crop_imm(&pb, lb.x, lb.y, lb.width, lb.height).to_image();
    assert_eq!(ca.as_raw(), cb.as_raw());
}

#[test]
fn wrong_buffers_and_impossible_sizes_are_refused() {
    let prepared = PreparedStamp::new(640, 480).unwrap();
    let len = 640 * 480 * 4;
    for wrong in [len - 1, len + 1, len + 4, 0] {
        let mut buf = vec![7u8; wrong];
        assert_eq!(prepared.apply_to_rgba(&mut buf, 640, 480), Err(NotStamped::BufferLength { expected: Some(len), got: wrong }));
        assert!(buf.iter().all(|b| *b == 7), "a refused buffer is left as it was");
    }
    // Sizes whose buffer cannot even be counted.
    assert_eq!(PreparedStamp::new(1 << 31, 1 << 31).err(), Some(NotStamped::TooLarge { width: 1 << 31, height: 1 << 31 }));
    assert_eq!(PreparedStamp::new(u32::MAX, u32::MAX).err(), Some(NotStamped::TooLarge { width: u32::MAX, height: u32::MAX }));
    // One pixel wide or tall: never stamped, whatever the other side.
    for n in [1, 2, 100, 5000, 100_000] {
        assert!(matches!(stamp_layout(1, n), Err(NotStamped::TooSmall { .. })), "1x{n}");
        assert!(matches!(stamp_layout(n, 1), Err(NotStamped::TooSmall { .. })), "{n}x1");
    }
}

#[test]
fn small_pictures_scale_down_then_skip() {
    // A picture too narrow for the full chip shows the mark alone, scaled to fit a quarter of it.
    let l = stamp_layout(96, 64).unwrap();
    assert!(!l.wordmark);
    assert!(l.width <= 24 && l.height <= 16, "{l:?}");
    assert!(l.height >= stamp::rule::MIN_HEIGHT_PX);
    // Below the floor: skipped, and it says so.
    assert_eq!(stamp_layout(40, 30), Err(NotStamped::TooSmall { width: 40, height: 30 }));
    assert_eq!(stamp_layout(1000, 30), Err(NotStamped::TooSmall { width: 1000, height: 30 }));
    assert_eq!(stamp_layout(1, 1), Err(NotStamped::TooSmall { width: 1, height: 1 }));
    assert_eq!(stamp_layout(0, 0), Err(NotStamped::TooSmall { width: 0, height: 0 }));
    assert!(matches!(stamped(&light(40, 30)), Err(NotStamped::TooSmall { .. })));
    // Every size from the floor up gets a stamp that fits inside the picture.
    for w in (20..400).step_by(7) {
        for h in (20..300).step_by(11) {
            if let Ok(l) = stamp_layout(w, h) {
                assert!(l.height >= stamp::rule::MIN_HEIGHT_PX);
                assert!(l.x + l.width <= w && l.y + l.height <= h, "{w}x{h}: {l:?}");
                assert!(l.height * 4 <= h && l.width * 4 <= w, "{w}x{h}: {l:?}");
            }
        }
    }
}

#[test]
fn odd_sizes() {
    for &(w, h) in &[(1001, 777), (1919, 1079), (333, 1999), (777, 101)] {
        let clean = light(w, h);
        let out = stamped(&clean).unwrap();
        assert_eq!(out.dimensions(), (w, h));
        assert_ne!(out, clean);
    }
}

#[test]
fn the_input_stays_clean() {
    let clean = light(1920, 1080);
    let copy = clean.clone();
    let out = stamped(&clean).unwrap();
    assert_eq!(clean, copy);
    assert_ne!(out, clean);
    let prepared = PreparedStamp::new(1920, 1080).unwrap();
    let out2 = prepared.apply(&clean).unwrap();
    assert_eq!(clean, copy);
    assert_eq!(out, out2);
}

#[test]
fn deterministic() {
    let clean = dark(1366, 768);
    let a = stamped(&clean).unwrap();
    let b = stamped(&clean).unwrap();
    assert_eq!(a.as_raw(), b.as_raw());
}

#[test]
fn prepared_matches_one_shot() {
    for &(w, h) in &[(96, 64), (480, 270), (1280, 720), (1920, 1080), (1080, 2340), (1001, 777)] {
        let clean = light(w, h);
        let one = stamped(&clean).unwrap();
        let prepared = PreparedStamp::new(w, h).unwrap();
        assert_eq!(prepared.size(), (w, h));
        assert_eq!(prepared.layout(), stamp_layout(w, h).unwrap());
        let mut frame = clean.clone();
        prepared.apply_in_place(&mut frame).unwrap();
        assert_eq!(one.as_raw(), frame.as_raw(), "{w}x{h}: in place");
        let mut raw = clean.clone().into_raw();
        prepared.apply_to_rgba(&mut raw, w, h).unwrap();
        assert_eq!(one.as_raw(), &raw, "{w}x{h}: raw buffer");
        // Applied again to a fresh frame: the prepared stamp is not used up.
        assert_eq!(prepared.apply(&clean).unwrap().as_raw(), one.as_raw());
    }
}

#[test]
fn a_prepared_stamp_can_be_shared_by_the_frames_of_a_clip() {
    fn shared<T: Send + Sync>() {}
    shared::<PreparedStamp>();
}

#[test]
fn a_prepared_stamp_refuses_another_size() {
    let prepared = PreparedStamp::new(1920, 1080).unwrap();
    let mut other = light(1280, 720);
    let copy = other.clone();
    assert_eq!(prepared.apply_in_place(&mut other), Err(NotStamped::WrongSize { prepared: (1920, 1080), picture: (1280, 720) }));
    assert_eq!(other, copy);
    let mut short = vec![0u8; 10];
    assert!(matches!(prepared.apply_to_rgba(&mut short, 1920, 1080), Err(NotStamped::BufferLength { .. })));
}

#[test]
fn transparency() {
    let (w, h) = (800, 600);
    let clear = RgbaImage::from_pixel(w, h, Rgba([0, 0, 0, 0]));
    let out = stamped(&clear).unwrap();
    let l = stamp_layout(w, h).unwrap();
    // Outside the chip, nothing is drawn.
    for (x, y, p) in out.enumerate_pixels() {
        let inside = x >= l.x && x < l.x + l.width && y >= l.y && y < l.y + l.height;
        if !inside {
            assert_eq!(p.0, [0, 0, 0, 0], "{x},{y}");
        }
    }
    // In the chip's right padding (no mark, no name, away from its edge): the chip's own colour at its own opacity.
    let px = l.x + l.width - l.height / 4;
    let py = l.y + l.height / 2;
    let p = out.get_pixel(px, py).0;
    let a = (stamp::CHIP_ALPHA * 255.0).round() as i32;
    assert!((p[3] as i32 - a).abs() <= 1, "{p:?}");
    for c in 0..3 {
        assert!((p[c] as i32 - stamp::CHIP_RGB[c] as i32).abs() <= 1, "{p:?}");
    }
    // Over a half-transparent picture the stamp adds its cover: alpha a + 128 (1 - a).
    let half = RgbaImage::from_pixel(w, h, Rgba([255, 255, 255, 128]));
    let out = stamped(&half).unwrap();
    let p = out.get_pixel(px, py).0;
    let want = a as f64 + 128.0 * (1.0 - a as f64 / 255.0);
    assert!((p[3] as f64 - want).abs() <= 1.0, "{p:?} want alpha {want}");
    // And the colour is the over of the chip on white, weighed by the alphas.
    let sa = a as f64 / 255.0;
    let da = 128.0 / 255.0;
    let oa = sa + da * (1.0 - sa);
    let want_r = (stamp::CHIP_RGB[0] as f64 * sa + 255.0 * da * (1.0 - sa)) / oa;
    assert!((p[0] as f64 - want_r).abs() <= 1.5, "{p:?} want red {want_r}");
    // Untouched pixels keep their own alpha.
    assert_eq!(out.get_pixel(0, 0).0, [255, 255, 255, 128]);
}

/// The brand's colours from tokens.json, the copy in assets/brand.
fn token(name: &str, theme: &str) -> [u8; 3] {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../assets/brand/tokens.json");
    let json: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap();
    let t = json["color"]["tokens"].as_array().unwrap().iter().find(|t| t["name"] == name).unwrap_or_else(|| panic!("no token {name}"));
    hex(t["value"][theme].as_str().unwrap())
}

#[test]
fn artwork_uses_the_brand_colours() {
    // The chip is the dark ground at 72 %, as the site's rgba(22, 18, 28, 0.72).
    assert_eq!(stamp::CHIP_RGB, token("ground", "dark"));
    assert!((stamp::CHIP_ALPHA - 0.72).abs() < 1e-6);
    // The mark: purple faces (the brand purple), the gold lens, the pupil in the dark ground.
    for (i, (_, c)) in stamp::MARK_POLYGONS.iter().enumerate() {
        if i < 3 {
            assert_eq!(*c, token("primary", "light"), "face {i}");
        } else {
            assert_eq!(*c, token("gold", "dark"), "lens");
        }
    }
    assert_eq!(stamp::MARK_PUPIL.2, token("ground", "dark"));
    // The wordmark: every drawn pixel of the built-in picture is the brand gold.
    assert_eq!(stamp::WORDMARK_RGB, token("gold", "dark"));
    let word = image::load_from_memory(stamp::WORDMARK_PNG).unwrap().to_rgba8();
    assert_eq!(word.dimensions(), (459, 72));
    // Every pixel, the fully transparent ones included, carries the gold: so scaling the picture
    // down never pulls another colour in at the letters' edges.
    let mut drawn = 0;
    for p in word.pixels() {
        drawn += usize::from(p.0[3] > 0);
        assert_eq!([p.0[0], p.0[1], p.0[2]], stamp::WORDMARK_RGB);
    }
    assert!(drawn > 1000);
    // And in a drawn stamp: inside a face and inside the lens, the exact brand colours.
    let out = stamped(&light(3840, 2160)).unwrap();
    let l = stamp_layout(3840, 2160).unwrap();
    let ms = l.height as f32 * 0.7;
    let mx = l.x as f32 + l.height as f32 * 0.26;
    let my = l.y as f32 + (l.height as f32 - ms) / 2.0;
    let at = |u: f32, v: f32| out.get_pixel((mx + u * ms / 100.0) as u32, (my + v * ms / 100.0) as u32).0;
    let face = at(80.0, 45.0);
    assert_eq!([face[0], face[1], face[2]], token("primary", "light"));
    let lens = at(50.0, 35.0);
    assert_eq!([lens[0], lens[1], lens[2]], token("gold", "dark"));
}

/// The built-in wordmark is the site's own file, byte for byte (its wordmark-dark.png, made by its
/// scripts/build-wordmark.py). A new wordmark changes this on purpose, together with the site's.
#[test]
fn the_wordmark_is_the_sites_file() {
    use sha2::Digest;
    let hex: String = sha2::Sha256::digest(stamp::WORDMARK_PNG).iter().map(|b| format!("{b:02x}")).collect();
    assert_eq!(hex, "9711b7ce8cb0536685662e457d162077c8ca562ad958cbf0dc5e8dab7051b822");
}

#[test]
fn the_mark_matches_the_brand_file() {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../assets/brand/mythicshot-mark-small.svg");
    let svg = std::fs::read_to_string(path).unwrap();
    let mut polygons = Vec::new();
    for part in svg.split("<polygon points=\"").skip(1) {
        let points = part.split('"').next().unwrap();
        let fill = part.split("fill=\"").nth(1).unwrap().split('"').next().unwrap();
        let pts: Vec<(f32, f32)> = points
            .split_whitespace()
            .map(|p| {
                let (x, y) = p.split_once(',').unwrap();
                (x.parse().unwrap(), y.parse().unwrap())
            })
            .collect();
        polygons.push((pts, hex(fill)));
    }
    assert_eq!(polygons.len(), stamp::MARK_POLYGONS.len());
    for (i, (pts, fill)) in polygons.iter().enumerate() {
        assert_eq!(pts.as_slice(), stamp::MARK_POLYGONS[i].0, "polygon {i}");
        assert_eq!(*fill, stamp::MARK_POLYGONS[i].1, "polygon {i}");
    }
    let circle = svg.split("<circle ").nth(1).unwrap();
    let attr = |k: &str| -> f32 { circle.split(&format!("{k}=\"")).nth(1).unwrap().split('"').next().unwrap().parse().unwrap() };
    assert_eq!(stamp::MARK_PUPIL.0, (attr("cx"), attr("cy")));
    assert_eq!(stamp::MARK_PUPIL.1, attr("r"));
}

/// Time per 1920 x 1080 frame: `cargo test -p mythicshot-editor --release --test stamp -- --ignored --nocapture`.
#[test]
#[ignore]
fn timing_report() {
    let t = std::time::Instant::now();
    let prepared = PreparedStamp::new(1920, 1080).unwrap();
    let prep = t.elapsed();
    let mut frame = dark(1920, 1080);
    let n = 2000;
    let t = std::time::Instant::now();
    for _ in 0..n {
        prepared.apply_in_place(&mut frame).unwrap();
    }
    let per = t.elapsed() / n;
    let clean = dark(1920, 1080);
    let t = std::time::Instant::now();
    for _ in 0..200 {
        std::hint::black_box(prepared.apply(&clean).unwrap());
    }
    let per_copy = t.elapsed() / 200;
    eprintln!("prepare {prep:?}; apply in place {per:?} per 1920x1080 frame; apply to a copy {per_copy:?}");
}
