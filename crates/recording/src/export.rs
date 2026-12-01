//! Export a recording to GIF (gifski), APNG (png) or MP4/WebM (ffmpeg, if
//! installed). The caller builds the list of output frames, which is where
//! trimming, deleted frames, speed and reverse happen, and supplies
//! `decorate`, which turns a source frame into the final picture (annotations,
//! overlays, crop, scale). Frames are decoded and decorated one at a time, so
//! memory stays bounded.

use std::fs::File;
use std::io::{BufWriter, Write};
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::Arc;

use gifski::progress::ProgressReporter;
use gifski::{Repeat, Settings};
use image::RgbaImage;
use imgref::ImgVec;
use rgb::RGBA8;

use crate::{FrameReader, Recording};

/// Browsers slow down GIF frames shorter than 20 ms, so never go above 50 fps.
pub const MAX_GIF_FPS: u32 = 50;

/// One output frame: which recorded frame to show, and when.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct OutFrame {
    pub src: usize,
    pub t_ms: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Format {
    Gif,
    Apng,
    Mp4,
    Webm,
}

impl Format {
    pub const ALL: [Format; 4] = [Format::Gif, Format::Apng, Format::Mp4, Format::Webm];

    pub fn extension(self) -> &'static str {
        match self {
            Format::Gif => "gif",
            Format::Apng => "png",
            Format::Mp4 => "mp4",
            Format::Webm => "webm",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Format::Gif => "GIF",
            Format::Apng => "APNG",
            Format::Mp4 => "MP4",
            Format::Webm => "WebM",
        }
    }

    pub fn needs_ffmpeg(self) -> bool {
        matches!(self, Format::Mp4 | Format::Webm)
    }
}

pub struct Job {
    pub frames: Vec<OutFrame>,
    /// When the last frame ends.
    pub end_ms: u64,
    /// Output size; `decorate` must return frames of exactly this size.
    pub width: u32,
    pub height: u32,
    pub format: Format,
    /// GIF quality, 1–100.
    pub quality: u8,
    pub loop_forever: bool,
    /// Frame rate for MP4/WebM, which need a constant rate.
    pub video_fps: u32,
}

/// The frame list for an unedited recording: every frame at its own time.
pub fn all_frames(rec: &Recording) -> Vec<OutFrame> {
    rec.frames.iter().enumerate().map(|(i, f)| OutFrame { src: i, t_ms: f.t_ms }).collect()
}

/// Drop frames that would play faster than `max_fps`.
pub fn limit_rate(frames: &[OutFrame], max_fps: u32) -> Vec<OutFrame> {
    let gap = 1000 / max_fps.max(1) as u64;
    let mut out: Vec<OutFrame> = Vec::with_capacity(frames.len());
    for f in frames {
        if out.last().is_none_or(|l| f.t_ms >= l.t_ms + gap) {
            out.push(*f);
        }
    }
    out
}

/// Whether ffmpeg can be run, for MP4 and WebM: whether it was found at start-up
/// ([`crate::ffmpeg::find_now`]). Starts no program, so it is safe on the UI thread.
pub fn ffmpeg_available() -> bool {
    crate::ffmpeg::find().is_some()
}

/// Export `job` to `path`. `progress` gets 0.0–1.0 and returns false to
/// cancel. Returns the file size in bytes.
pub fn export(
    rec: Arc<Recording>,
    job: &Job,
    path: &Path,
    decorate: impl Fn(usize, RgbaImage) -> RgbaImage + Sync,
    mut progress: impl FnMut(f32) -> bool + Send,
) -> Result<u64, String> {
    if job.frames.is_empty() {
        return Err("there are no frames to export".into());
    }
    match job.format {
        Format::Gif => gif(rec, job, path, None, &decorate, &mut progress)?,
        Format::Apng => apng(rec, job, path, None, &decorate, &mut progress)?,
        Format::Mp4 | Format::Webm => video(rec, job, path, None, &decorate, &mut progress)?,
    }
    std::fs::metadata(path).map(|m| m.len()).map_err(|e| e.to_string())
}

/// [`export`] to two files at once from one pass over the frames: `path` gets the frames as
/// `decorate` makes them, and `altered_path` the same frames after `alter` has drawn on a copy of
/// each (a stamp, say). Each frame is read and decorated once and the two encoders run side by
/// side, so the second file costs its encoding and not a second export. Returns both sizes in
/// bytes. A failure or cancel of either fails both; the caller removes what was written.
pub fn export_with_altered_copy(
    rec: Arc<Recording>,
    job: &Job,
    path: &Path,
    altered_path: &Path,
    decorate: impl Fn(usize, RgbaImage) -> RgbaImage + Sync,
    alter: impl Fn(&mut RgbaImage) -> Result<(), String> + Sync,
    mut progress: impl FnMut(f32) -> bool + Send,
) -> Result<(u64, u64), String> {
    if job.frames.is_empty() {
        return Err("there are no frames to export".into());
    }
    let copy = Some((altered_path, &alter as Alter));
    match job.format {
        Format::Gif => gif(rec, job, path, copy, &decorate, &mut progress)?,
        Format::Apng => apng(rec, job, path, copy, &decorate, &mut progress)?,
        Format::Mp4 | Format::Webm => video(rec, job, path, copy, &decorate, &mut progress)?,
    }
    let size = |p: &Path| std::fs::metadata(p).map(|m| m.len()).map_err(|e| e.to_string());
    Ok((size(path)?, size(altered_path)?))
}

type Decorate<'a> = &'a (dyn Fn(usize, RgbaImage) -> RgbaImage + Sync);
type Progress<'a> = &'a mut (dyn FnMut(f32) -> bool + Send);
type Alter<'a> = &'a (dyn Fn(&mut RgbaImage) -> Result<(), String> + Sync);
/// A second file made from the same frames after `alter`.
type Copy<'a> = Option<(&'a Path, Alter<'a>)>;

/// `img` after `alter`, on a copy; `alter`'s failure is the export's.
fn altered(img: &RgbaImage, alter: Alter) -> Result<RgbaImage, String> {
    let mut out = img.clone();
    alter(&mut out)?;
    Ok(out)
}

struct GifProgress<'a> {
    done: usize,
    total: usize,
    callback: Progress<'a>,
}

impl ProgressReporter for GifProgress<'_> {
    fn increase(&mut self) -> bool {
        self.done += 1;
        (self.callback)(self.done as f32 / self.total.max(1) as f32)
    }
}

fn gif_settings(job: &Job) -> Settings {
    let repeat = if job.loop_forever { Repeat::Infinite } else { Repeat::Finite(0) };
    // Without a size gifski shrinks frames to about 800×600.
    Settings { width: Some(job.width), height: Some(job.height), quality: job.quality.clamp(1, 100), fast: false, repeat }
}

/// A frame as gifski takes it: opaque, as every GIF frame here is.
fn gif_frame(img: RgbaImage) -> ImgVec<RGBA8> {
    let (w, h) = (img.width() as usize, img.height() as usize);
    let px: Vec<RGBA8> = img.into_raw().chunks_exact(4).map(|c| RGBA8::new(c[0], c[1], c[2], 255)).collect();
    ImgVec::new(px, w, h)
}

fn gif(rec: Arc<Recording>, job: &Job, path: &Path, copy: Copy, decorate: Decorate, progress: Progress) -> Result<(), String> {
    let frames = limit_rate(&job.frames, MAX_GIF_FPS);
    let (collector, writer) = gifski::new(gif_settings(job)).map_err(|e| e.to_string())?;
    let file = File::create(path).map_err(|e| format!("could not create {}: {e}", path.display()))?;
    // The second file's own encoder, fed the altered frames; its writer runs on a thread of its own.
    let second = match copy {
        Some((p, alter)) => {
            let (c, w) = gifski::new(gif_settings(job)).map_err(|e| e.to_string())?;
            let f = File::create(p).map_err(|e| format!("could not create {}: {e}", p.display()))?;
            Some((c, w, f, alter))
        }
        None => None,
    };
    let (second_collector, second_writer) = match second {
        Some((c, w, f, alter)) => (Some((c, alter)), Some((w, f))),
        None => (None, None),
    };
    let total = frames.len();
    std::thread::scope(|scope| {
        let feeder = scope.spawn(move || -> Result<(), String> {
            let mut reader = FrameReader::new(rec)?;
            for (i, f) in frames.iter().enumerate() {
                let img = decorate(f.src, reader.get(f.src)?);
                let at = f.t_ms as f64 / 1000.0;
                if let Some((c, alter)) = &second_collector {
                    c.add_frame_rgba(i, gif_frame(altered(&img, *alter)?), at).map_err(|e| e.to_string())?;
                }
                collector.add_frame_rgba(i, gif_frame(img), at).map_err(|e| e.to_string())?;
            }
            Ok(())
        });
        let other = second_writer.map(|(w, f)| scope.spawn(move || w.write(BufWriter::new(f), &mut gifski::progress::NoProgress {}).map_err(|e| e.to_string())));
        let mut reporter = GifProgress { done: 0, total, callback: progress };
        let written = writer.write(BufWriter::new(file), &mut reporter).map_err(|e| e.to_string());
        let fed = feeder.join().map_err(|_| "the frame reader panicked".to_string())?;
        let other = match other {
            Some(t) => t.join().map_err(|_| "the second GIF writer panicked".to_string())?,
            None => Ok(()),
        };
        fed.and(written).and(other)
    })
}

fn apng_writer(job: &Job, path: &Path) -> Result<png::Writer<BufWriter<File>>, String> {
    let file = File::create(path).map_err(|e| format!("could not create {}: {e}", path.display()))?;
    let mut enc = png::Encoder::new(BufWriter::new(file), job.width, job.height);
    enc.set_color(png::ColorType::Rgba);
    enc.set_depth(png::BitDepth::Eight);
    enc.set_animated(job.frames.len() as u32, if job.loop_forever { 0 } else { 1 }).map_err(|e| e.to_string())?;
    enc.write_header().map_err(|e| e.to_string())
}

fn apng(rec: Arc<Recording>, job: &Job, path: &Path, copy: Copy, decorate: Decorate, progress: Progress) -> Result<(), String> {
    let mut writer = apng_writer(job, path)?;
    let mut second = match copy {
        Some((p, alter)) => Some((apng_writer(job, p)?, alter)),
        None => None,
    };
    let mut reader = FrameReader::new(rec)?;
    for (i, f) in job.frames.iter().enumerate() {
        let next = job.frames.get(i + 1).map(|n| n.t_ms).unwrap_or(job.end_ms);
        let delay = next.saturating_sub(f.t_ms).clamp(10, u16::MAX as u64) as u16;
        writer.set_frame_delay(delay, 1000).map_err(|e| e.to_string())?;
        let img = decorate(f.src, reader.get(f.src)?);
        if let Some((w, alter)) = second.as_mut() {
            w.set_frame_delay(delay, 1000).map_err(|e| e.to_string())?;
            w.write_image_data(altered(&img, *alter)?.as_raw()).map_err(|e| e.to_string())?;
        }
        writer.write_image_data(img.as_raw()).map_err(|e| e.to_string())?;
        if !progress((i + 1) as f32 / job.frames.len() as f32) {
            return Err("cancelled".into());
        }
    }
    if let Some((w, _)) = second {
        w.finish().map_err(|e| e.to_string())?;
    }
    writer.finish().map_err(|e| e.to_string())
}

/// One ffmpeg encoding raw frames from its input into `path`.
fn ffmpeg_child(job: &Job, fps: u32, path: &Path) -> Result<std::process::Child, String> {
    let codec: &[&str] = match job.format {
        Format::Webm => &["-c:v", "libvpx-vp9", "-b:v", "0", "-crf", "34", "-row-mt", "1"],
        _ => &["-c:v", "libx264", "-preset", "veryfast", "-crf", "20", "-movflags", "+faststart"],
    };
    // The ffmpeg found on the PATH at start-up, by its absolute path, never a bare name.
    let ffmpeg = crate::ffmpeg::find().ok_or("could not start ffmpeg (is it installed?)")?;
    hidden(Command::new(ffmpeg.exe()).args(["-y", "-loglevel", "error", "-f", "rawvideo", "-pix_fmt", "rgba", "-s"]))
        .arg(format!("{}x{}", job.width, job.height))
        .args(["-r", &fps.to_string(), "-i", "-"])
        .args(codec)
        // Video only: the input has no sound, and no audio track is ever written.
        .arg("-an")
        // Most players need even dimensions and 4:2:0 colour.
        .args(["-vf", "pad=ceil(iw/2)*2:ceil(ih/2)*2", "-pix_fmt", "yuv420p"])
        .arg(path)
        .stdin(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("could not start ffmpeg (is it installed?): {e}"))
}

/// Waits for an ffmpeg whose input was closed.
fn ffmpeg_done(child: std::process::Child) -> Result<(), String> {
    let out = child.wait_with_output().map_err(|e| e.to_string())?;
    if out.status.success() { Ok(()) } else { Err(format!("ffmpeg failed: {}", String::from_utf8_lossy(&out.stderr).trim())) }
}

/// MP4/WebM through ffmpeg: raw frames on stdin at a constant rate, each
/// output tick showing the latest frame due by then. With a copy, a second ffmpeg gets the same
/// ticks of the altered frames.
fn video(rec: Arc<Recording>, job: &Job, path: &Path, copy: Copy, decorate: Decorate, progress: Progress) -> Result<(), String> {
    let fps = job.video_fps.clamp(1, 60);
    let mut child = ffmpeg_child(job, fps, path)?;
    let mut second = match copy {
        Some((p, alter)) => match ffmpeg_child(job, fps, p) {
            Ok(c) => Some((c, alter)),
            Err(e) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(e);
            }
        },
        None => None,
    };
    let kill_all = |child: &mut std::process::Child, second: &mut Option<(std::process::Child, Alter)>| {
        let _ = child.kill();
        if let Some((c, _)) = second.as_mut() {
            let _ = c.kill();
        }
    };
    let mut stdin = BufWriter::new(child.stdin.take().ok_or("no ffmpeg input")?);
    let mut stdin2 = match second.as_mut() {
        Some((c, _)) => Some(BufWriter::new(c.stdin.take().ok_or("no ffmpeg input")?)),
        None => None,
    };
    let alter = second.as_ref().map(|(_, a)| *a);
    let mut reader = match FrameReader::new(rec) {
        Ok(r) => r,
        Err(e) => {
            kill_all(&mut child, &mut second);
            return Err(e);
        }
    };
    let first = job.frames[0].t_ms;
    let ticks = (job.end_ms.saturating_sub(first) * fps as u64 / 1000).max(1);
    let mut cursor = 0usize;
    let mut last: Option<(usize, RgbaImage, Option<RgbaImage>)> = None;
    for tick in 0..ticks {
        let t = first + tick * 1000 / fps as u64;
        while cursor + 1 < job.frames.len() && job.frames[cursor + 1].t_ms <= t {
            cursor += 1;
        }
        if last.as_ref().is_none_or(|(c, _, _)| *c != cursor) {
            let f = job.frames[cursor];
            let frame = match reader.get(f.src) {
                Ok(frame) => frame,
                Err(e) => {
                    kill_all(&mut child, &mut second);
                    return Err(e);
                }
            };
            let img = decorate(f.src, frame);
            let copy = match alter.map(|a| altered(&img, a)).transpose() {
                Ok(copy) => copy,
                Err(e) => {
                    kill_all(&mut child, &mut second);
                    return Err(e);
                }
            };
            last = Some((cursor, img, copy));
        }
        let (_, img, copy) = last.as_ref().expect("frame");
        if stdin.write_all(img.as_raw()).is_err() {
            break;
        }
        if let (Some(s), Some(c)) = (stdin2.as_mut(), copy)
            && s.write_all(c.as_raw()).is_err()
        {
            break;
        }
        if !progress((tick + 1) as f32 / ticks as f32) {
            kill_all(&mut child, &mut second);
            return Err("cancelled".into());
        }
    }
    drop(stdin);
    drop(stdin2);
    let first_done = ffmpeg_done(child);
    let second_done = match second {
        Some((c, _)) => ffmpeg_done(c),
        None => Ok(()),
    };
    first_done.and(second_done)
}

/// Run a console program without flashing a console window.
fn hidden(cmd: &mut Command) -> &mut Command {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    cmd
}

#[cfg(test)]
mod tests {
    use super::*;

    fn job_of(rec: &Recording, format: Format) -> Job {
        Job { frames: all_frames(rec), end_ms: rec.end_ms, width: rec.width, height: rec.height, format, quality: 80, loop_forever: true, video_fps: 10 }
    }

    /// A mark in the top left corner, as a stamp would be drawn.
    fn mark(img: &mut RgbaImage) -> Result<(), String> {
        for y in 0..4 {
            for x in 0..4 {
                img.put_pixel(x, y, image::Rgba([250, 180, 60, 255]));
            }
        }
        Ok(())
    }

    fn rec_in(dir: &Path, w: u32, h: u32) -> Arc<Recording> {
        let rec_dir = dir.join("rec");
        std::fs::create_dir(&rec_dir).unwrap();
        Arc::new(Recording::synthetic_in(&rec_dir, w, h, &[0, 100, 200, 300], 400).unwrap())
    }

    #[test]
    fn the_clean_gif_of_one_pass_is_the_plain_export_byte_for_byte() {
        let dir = tempfile::Builder::new().prefix("mythicshot-test-").tempdir().unwrap();
        let rec = rec_in(dir.path(), 32, 24);
        let job = job_of(&rec, Format::Gif);
        let plain = dir.path().join("plain.gif");
        export(rec.clone(), &job, &plain, |_, img| img, |_| true).unwrap();
        let (clean, marked) = (dir.path().join("clean.gif"), dir.path().join("marked.gif"));
        export_with_altered_copy(rec, &job, &clean, &marked, |_, img| img, mark, |_| true).unwrap();
        assert_eq!(std::fs::read(&clean).unwrap(), std::fs::read(&plain).unwrap());
    }

    #[test]
    fn an_alteration_that_fails_fails_the_export_of_both_files() {
        let dir = tempfile::Builder::new().prefix("mythicshot-test-").tempdir().unwrap();
        let rec = rec_in(dir.path(), 32, 24);
        for format in [Format::Gif, Format::Apng, Format::Mp4] {
            if format.needs_ffmpeg() && crate::ffmpeg::find_now().is_none() {
                continue;
            }
            let job = job_of(&rec, format);
            let n = std::sync::atomic::AtomicUsize::new(0);
            let failing = |img: &mut RgbaImage| {
                if n.fetch_add(1, std::sync::atomic::Ordering::SeqCst) == 2 { Err("the stamp could not be drawn".to_string()) } else { mark(img) }
            };
            let e = export_with_altered_copy(rec.clone(), &job, &dir.path().join(format!("a.{}", format.extension())), &dir.path().join(format!("b.{}", format.extension())), |_, img| img, failing, |_| true).unwrap_err();
            assert!(e.contains("the stamp could not be drawn"), "{format:?}: {e}");
        }
    }

    #[test]
    fn one_encoder_that_cannot_write_fails_the_export() {
        let dir = tempfile::Builder::new().prefix("mythicshot-test-").tempdir().unwrap();
        let rec = rec_in(dir.path(), 32, 24);
        let nowhere = dir.path().join("no such folder").join("b");
        for format in [Format::Gif, Format::Apng, Format::Mp4] {
            if format.needs_ffmpeg() && crate::ffmpeg::find_now().is_none() {
                continue;
            }
            let job = job_of(&rec, format);
            let r = export_with_altered_copy(rec.clone(), &job, &dir.path().join(format!("a.{}", format.extension())), &nowhere.with_extension(format.extension()), |_, img| img, mark, |_| true);
            assert!(r.is_err(), "{format:?}");
        }
    }

    fn apng_frames(path: &Path) -> Vec<Vec<u8>> {
        let decoder = png::Decoder::new(std::io::BufReader::new(File::open(path).unwrap()));
        let mut reader = decoder.read_info().unwrap();
        let mut out = Vec::new();
        let mut buf = vec![0; reader.output_buffer_size().unwrap()];
        while let Ok(info) = reader.next_frame(&mut buf) {
            out.push(buf[..info.buffer_size()].to_vec());
        }
        out
    }

    #[test]
    fn one_pass_writes_the_clean_file_as_a_plain_export_would_and_the_altered_copy_beside_it() {
        let dir = tempfile::Builder::new().prefix("mythicshot-test-").tempdir().unwrap();
        let rec_dir = dir.path().join("rec");
        std::fs::create_dir(&rec_dir).unwrap();
        let rec = Arc::new(Recording::synthetic_in(&rec_dir, 24, 16, &[0, 100, 200], 300).unwrap());
        let job = job_of(&rec, Format::Apng);
        let plain = dir.path().join("plain.png");
        export(rec.clone(), &job, &plain, |_, img| img, |_| true).unwrap();
        let (clean, marked) = (dir.path().join("clean.png"), dir.path().join("marked.png"));
        let decorated = std::sync::atomic::AtomicUsize::new(0);
        let sizes = export_with_altered_copy(
            rec.clone(),
            &job,
            &clean,
            &marked,
            |_, img| {
                decorated.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                img
            },
            mark,
            |_| true,
        )
        .unwrap();
        assert_eq!(decorated.into_inner(), 3, "each frame is read and decorated once");
        assert_eq!(std::fs::read(&clean).unwrap(), std::fs::read(&plain).unwrap(), "the clean file is the plain export, byte for byte");
        assert_eq!(sizes, (std::fs::metadata(&clean).unwrap().len(), std::fs::metadata(&marked).unwrap().len()));
        let (c, m) = (apng_frames(&clean), apng_frames(&marked));
        assert_eq!((c.len(), m.len()), (3, 3));
        for (c, m) in c.iter().zip(&m) {
            assert_eq!(&m[..4], &[250, 180, 60, 255], "the copy carries the mark");
            assert_ne!(&c[..4], &[250, 180, 60, 255], "the clean file does not");
            assert_eq!(&c[24 * 4 * 8..], &m[24 * 4 * 8..], "and nothing else differs");
        }
    }

    #[test]
    fn a_gif_and_its_altered_copy_come_out_of_one_pass() {
        let dir = tempfile::Builder::new().prefix("mythicshot-test-").tempdir().unwrap();
        let rec_dir = dir.path().join("rec");
        std::fs::create_dir(&rec_dir).unwrap();
        let rec = Arc::new(Recording::synthetic_in(&rec_dir, 32, 24, &[0, 100, 200], 300).unwrap());
        let job = job_of(&rec, Format::Gif);
        let (clean, marked) = (dir.path().join("clean.gif"), dir.path().join("marked.gif"));
        let (a, b) = export_with_altered_copy(rec.clone(), &job, &clean, &marked, |_, img| img, mark, |_| true).unwrap();
        assert!(a > 0 && b > 0);
        // The image crate here is built without a GIF reader: the encoded files are compared.
        assert_ne!(std::fs::read(&clean).unwrap(), std::fs::read(&marked).unwrap());
        assert!(std::fs::read(&clean).unwrap().starts_with(b"GIF8") && std::fs::read(&marked).unwrap().starts_with(b"GIF8"));
    }

    #[test]
    fn an_mp4_and_its_altered_copy_come_out_of_one_pass() {
        if crate::ffmpeg::find_now().is_none() {
            println!("ffmpeg was not found; skipped");
            return;
        }
        let dir = tempfile::Builder::new().prefix("mythicshot-test-").tempdir().unwrap();
        let rec_dir = dir.path().join("rec");
        std::fs::create_dir(&rec_dir).unwrap();
        let rec = Arc::new(Recording::synthetic_in(&rec_dir, 64, 48, &[0, 100, 200, 300], 400).unwrap());
        let job = job_of(&rec, Format::Mp4);
        let plain = dir.path().join("plain.mp4");
        let t = std::time::Instant::now();
        export(rec.clone(), &job, &plain, |_, img| img, |_| true).unwrap();
        let once = t.elapsed();
        let (clean, marked) = (dir.path().join("clean.mp4"), dir.path().join("marked.mp4"));
        let t = std::time::Instant::now();
        let (a, b) = export_with_altered_copy(rec, &job, &clean, &marked, |_, img| img, mark, |_| true).unwrap();
        println!("one export {once:?}; both files in one pass {:?}", t.elapsed());
        assert!(a > 0 && b > 0);
        assert_eq!(std::fs::read(&clean).unwrap(), std::fs::read(&plain).unwrap(), "the clean file is the plain export, byte for byte");
        assert_ne!(std::fs::read(&clean).unwrap(), std::fs::read(&marked).unwrap());
    }

    /// What the second file costs on a clip of a realistic size: `cargo test -p mythicshot-recording
    /// --release --lib export_cost -- --ignored --nocapture`.
    #[test]
    #[ignore]
    fn export_cost_of_the_second_file() {
        let dir = tempfile::Builder::new().prefix("mythicshot-test-").tempdir().unwrap();
        let rec_dir = dir.path().join("rec");
        std::fs::create_dir(&rec_dir).unwrap();
        let times: Vec<u64> = (0..60).map(|i| i * 100).collect();
        let rec = Arc::new(Recording::synthetic_in(&rec_dir, 1280, 720, &times, 6000).unwrap());
        for format in [Format::Gif, Format::Mp4] {
            if format.needs_ffmpeg() && crate::ffmpeg::find_now().is_none() {
                continue;
            }
            let job = job_of(&rec, format);
            let t = std::time::Instant::now();
            export(rec.clone(), &job, &dir.path().join(format!("one.{}", format.extension())), |_, img| img, |_| true).unwrap();
            let one = t.elapsed();
            let t = std::time::Instant::now();
            export_with_altered_copy(rec.clone(), &job, &dir.path().join(format!("a.{}", format.extension())), &dir.path().join(format!("b.{}", format.extension())), |_, img| img, mark, |_| true).unwrap();
            println!("{}: one file {one:?}; clean and altered in one pass {:?}", format.label(), t.elapsed());
        }
    }

    #[test]
    fn a_cancel_stops_both_files() {
        let dir = tempfile::Builder::new().prefix("mythicshot-test-").tempdir().unwrap();
        let rec_dir = dir.path().join("rec");
        std::fs::create_dir(&rec_dir).unwrap();
        let rec = Arc::new(Recording::synthetic_in(&rec_dir, 16, 16, &[0, 100, 200], 300).unwrap());
        let job = job_of(&rec, Format::Apng);
        let e = export_with_altered_copy(rec, &job, &dir.path().join("a.png"), &dir.path().join("b.png"), |_, img| img, mark, |_| false).unwrap_err();
        assert_eq!(e, "cancelled");
    }

    #[test]
    fn rate_limit_keeps_spacing() {
        let frames: Vec<OutFrame> = (0..10).map(|i| OutFrame { src: i, t_ms: i as u64 * 10 }).collect();
        let kept = limit_rate(&frames, 50);
        assert_eq!(kept.iter().map(|f| f.src).collect::<Vec<_>>(), vec![0, 2, 4, 6, 8]);
    }
}
