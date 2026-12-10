//! Moving screens as H.264, for helpers that decode it.
//!
//! Changed tiles as JPEG are cheap for a pointer, a caret or a line of text,
//! but when most of the screen moves (a video, a window dragged, a page
//! scrolled) every tile changes every capture and a whole screen of JPEG goes
//! each time. That held a helper across an ocean to ten or twelve screens a
//! second. A video encoder sends only how the picture moved, so while much of
//! the screen changes the host sends H.264 instead, and when the screen comes
//! to rest it sends the whole screen once more as tiles, so text is sharp
//! again and the helper's own copy of the screen is whole.
//!
//! The encoder is the platform's (VideoToolbox, Media Foundation, or a
//! software one), which is why this crate only names what one does.
use crate::{Frame, screen, wire};
use anyhow::{Result, ensure};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// One encoded picture.
pub struct Encoded {
    /// Annex B: NAL units each after a start code, with the parameter sets
    /// before every keyframe so a decoder can start there.
    pub data: Vec<u8>,
    /// An IDR picture, which a decoder can start from.
    pub keyframe: bool,
}

/// Has a keyframe's parameter set say no picture is reordered, so the
/// helper's decoder shows each one as it arrives (`crate::sps`).
pub fn shown_at_once(encoded: &mut Encoded) {
    if encoded.keyframe
        && let Some(data) = crate::sps::annex_b_no_reordering(&encoded.data)
    {
        encoded.data = data;
    }
}

/// A low latency H.264 encoder: no B frames, one picture in and one out, so
/// what comes out of [`VideoEncoder::encode`] is the picture just given.
pub trait VideoEncoder: Send {
    /// What does the encoding, for the log: "VideoToolbox", "OpenH264".
    fn name(&self) -> &str;
    /// Encode one screen, the same size as the encoder was made for.
    /// `keyframe` asks for an IDR picture.
    fn encode(&mut self, frame: &Frame, keyframe: bool) -> Result<Encoded>;
    /// The bits a second to aim for and the screens a second expected,
    /// which the sender changes as it measures the link.
    fn set_rate(&mut self, bits_per_second: u32, frames_per_second: u32);
    /// The last picture as the helper's decoder draws it,
    /// once every picture encoded so far has been decoded here too, so the
    /// host can tell which parts video already drew well. `None` when this
    /// encoder does not keep a decoded copy.
    fn shown(&mut self) -> Option<Shown> {
        None
    }
}

/// A decoded picture, as YUV 4:2:0 planes, and how to compare a screen with it.
pub struct Shown {
    pub luma: Vec<u8>,
    /// Bytes from one row of `luma` to the next.
    pub stride: usize,
    /// The colour planes, at half the width and half the height.
    pub u: Vec<u8>,
    pub v: Vec<u8>,
    pub chroma_stride: usize,
    /// The colours were encoded as BT.709, not BT.601.
    pub bt709: bool,
}

/// Makes an encoder for screens of a given width and height.
pub type VideoEncoders = Arc<dyn Fn(u32, u32) -> Result<Box<dyn VideoEncoder>> + Send + Sync>;

/// On the helper's side: one picture of H.264, in order, for a decoder.
#[derive(Clone, Debug)]
pub struct VideoUnit {
    pub width: u32,
    pub height: u32,
    /// Annex B.
    pub data: Vec<u8>,
    pub keyframe: bool,
    /// The first picture of a new encoder, whose decoder has to start over.
    pub fresh: bool,
    /// When the host took the screen in it, in microseconds on the session
    /// clock sound is stamped with (`crate::audio`), from a host that says.
    pub captured: Option<u64>,
    /// Where on the screen the picture goes, stretched to fill it when it
    /// is smaller: `width` and `height` above are the picture's own size.
    /// `None` for a picture of the whole screen at its own size, which is
    /// all a host sends a helper that did not name [`crate::wire::H264_AREA`].
    pub area: Option<screen::Rect>,
}

/// What the helper's window should draw next, in the order it arrived.
#[derive(Clone, Debug)]
pub enum Update {
    /// The screen as it now stands, with the rectangles that changed since
    /// the last update read, or `None` when all of it may have.
    Screen {
        frame: Arc<Frame>,
        rects: Option<Vec<screen::Rect>>,
    },
    /// A picture of video covering the whole screen. The screen in
    /// [`Update::Screen`] does not follow it: it is the last one sent as
    /// rectangles, until the host sends rectangles again.
    Video(VideoUnit),
}

/// Kinds of message on a stream that starts with [`screen::MAGIC_VIDEO`].
pub(crate) const KIND_TILES: u8 = 0;
pub(crate) const KIND_VIDEO: u8 = 1;
/// A picture of video for part of the screen, perhaps smaller than that
/// part. Only sent to a helper that named [`crate::wire::H264_AREA`].
pub(crate) const KIND_VIDEO_AREA: u8 = 2;
const FLAG_KEYFRAME: u8 = 1;
const FLAG_FRESH: u8 = 2;
/// The picture carries the time its screen was taken ([`stamp_unit`]).
const FLAG_STAMPED: u8 = 4;

/// A picture of video as it goes on the wire, after its kind:
///
/// ```text
/// seq u64 | width u16 | height u16 | flags u8 (1 keyframe, 2 fresh) | Annex B
/// ```
pub(crate) fn encode_unit(
    seq: u64,
    width: u32,
    height: u32,
    unit: &Encoded,
    fresh: bool,
) -> Vec<u8> {
    let mut out = Vec::with_capacity(14 + unit.data.len());
    out.push(KIND_VIDEO);
    out.extend_from_slice(&seq.to_be_bytes());
    out.extend_from_slice(&(width as u16).to_be_bytes());
    out.extend_from_slice(&(height as u16).to_be_bytes());
    out.push(if unit.keyframe { FLAG_KEYFRAME } else { 0 } | if fresh { FLAG_FRESH } else { 0 });
    out.extend_from_slice(&unit.data);
    out
}

/// The sequence number and picture in a message of [`KIND_VIDEO`], without
/// its kind byte.
pub(crate) fn decode_unit(bytes: &[u8]) -> Result<(u64, VideoUnit)> {
    ensure!(bytes.len() > 13, "Video update is cut short");
    let seq = u64::from_be_bytes(bytes[0..8].try_into()?);
    let width = u16::from_be_bytes(bytes[8..10].try_into()?) as u32;
    let height = u16::from_be_bytes(bytes[10..12].try_into()?) as u32;
    crate::dimensions(width, height)?;
    let flags = bytes[12];
    let (captured, data) = if flags & FLAG_STAMPED != 0 {
        ensure!(bytes.len() > 21, "Video update is cut short");
        (
            Some(u64::from_be_bytes(bytes[13..21].try_into()?)),
            bytes[21..].to_vec(),
        )
    } else {
        (None, bytes[13..].to_vec())
    };
    ensure!(
        data.starts_with(&[0, 0, 1]) || data.starts_with(&[0, 0, 0, 1]),
        "Video update is not Annex B"
    );
    Ok((
        seq,
        VideoUnit {
            width,
            height,
            data,
            keyframe: flags & FLAG_KEYFRAME != 0,
            fresh: flags & FLAG_FRESH != 0,
            captured,
            area: None,
        },
    ))
}

/// Put the time its screen was taken into a message of [`KIND_VIDEO`] made
/// by [`encode_unit`], after the flags:
///
/// ```text
/// ... flags u8 (| 4 stamped) | captured u64 | Annex B
/// ```
///
/// Only for a helper that said it listens for sound, which is the only kind
/// that reads it: an older one would take the stamp for the picture. Any
/// other message is left as it is.
pub(crate) fn stamp_unit(update: Vec<u8>, captured: u64) -> Vec<u8> {
    if update.len() < 14 || update[0] != KIND_VIDEO || update[13] & FLAG_STAMPED != 0 {
        return update;
    }
    let mut out = Vec::with_capacity(update.len() + 8);
    out.extend_from_slice(&update[..14]);
    out[13] |= FLAG_STAMPED;
    out.extend_from_slice(&captured.to_be_bytes());
    out.extend_from_slice(&update[14..]);
    out
}

/// A picture of video for part of the screen, after its kind:
///
/// ```text
/// seq u64 | x u16 | y u16 | width u16 | height u16 (the part of the screen)
///         | picture width u16 | picture height u16 | flags u8 | Annex B
/// ```
pub(crate) fn encode_area_unit(
    seq: u64,
    area: screen::Rect,
    width: u32,
    height: u32,
    unit: &Encoded,
    fresh: bool,
) -> Vec<u8> {
    let mut out = Vec::with_capacity(22 + unit.data.len());
    out.push(KIND_VIDEO_AREA);
    out.extend_from_slice(&seq.to_be_bytes());
    for n in [area.x, area.y, area.width, area.height, width, height] {
        out.extend_from_slice(&(n as u16).to_be_bytes());
    }
    out.push(if unit.keyframe { FLAG_KEYFRAME } else { 0 } | if fresh { FLAG_FRESH } else { 0 });
    out.extend_from_slice(&unit.data);
    out
}

/// The sequence number and picture in a message of [`KIND_VIDEO_AREA`],
/// without its kind byte. The part of the screen has to lie within it, and
/// the picture be no larger than that part.
pub(crate) fn decode_area_unit(bytes: &[u8]) -> Result<(u64, VideoUnit)> {
    ensure!(bytes.len() > 21, "Video update is cut short");
    let seq = u64::from_be_bytes(bytes[0..8].try_into()?);
    let n = |at: usize| u16::from_be_bytes([bytes[at], bytes[at + 1]]) as u32;
    let area = screen::Rect {
        x: n(8),
        y: n(10),
        width: n(12),
        height: n(14),
    };
    let (width, height) = (n(16), n(18));
    crate::dimensions(area.width, area.height)?;
    crate::dimensions(width, height)?;
    ensure!(
        area.x + area.width <= crate::wire::MAX_SIDE
            && area.y + area.height <= crate::wire::MAX_SIDE
            && width <= area.width
            && height <= area.height,
        "Video update does not fit its part of the screen"
    );
    let flags = bytes[20];
    let data = bytes[21..].to_vec();
    ensure!(
        data.starts_with(&[0, 0, 1]) || data.starts_with(&[0, 0, 0, 1]),
        "Video update is not Annex B"
    );
    Ok((
        seq,
        VideoUnit {
            width,
            height,
            data,
            keyframe: flags & FLAG_KEYFRAME != 0,
            fresh: flags & FLAG_FRESH != 0,
            // Pictures of part of the screen carry no stamp: sound lines up
            // with whole screen pictures alone.
            captured: None,
            area: Some(area),
        },
    ))
}

/// Pictures of video for part of the screen line up with the 64 pixel tiles,
/// so what video drew wrong there is told tile by tile as for the whole
/// screen, and their sides suit any encoder.
const AREA_GRID: u32 = 64;
/// A part this share of the screen or more goes as the whole screen: a
/// little saved is not worth an encoder of its own.
const AREA_WHOLE: f32 = 0.7;

/// The part of a `width` by `height` screen that video should cover for a
/// change within `bounds`: the tiles it touches, or `None` for the whole
/// screen.
pub(crate) fn video_area(bounds: screen::Rect, width: u32, height: u32) -> Option<screen::Rect> {
    if bounds.width == 0 || bounds.height == 0 {
        return None;
    }
    let x0 = bounds.x / AREA_GRID * AREA_GRID;
    let y0 = bounds.y / AREA_GRID * AREA_GRID;
    let x1 = (bounds.x + bounds.width).div_ceil(AREA_GRID) * AREA_GRID;
    let y1 = (bounds.y + bounds.height).div_ceil(AREA_GRID) * AREA_GRID;
    // Even sides, which every encoder takes, at the screen's edge as well.
    let x1 = x1.min(width) & !1;
    let y1 = y1.min(height) & !1;
    if x1 <= x0 || y1 <= y0 {
        return None;
    }
    let area = screen::Rect {
        x: x0,
        y: y0,
        width: x1 - x0,
        height: y1 - y0,
    };
    let share =
        (area.width as u64 * area.height as u64) as f32 / (width as u64 * height as u64) as f32;
    (share < AREA_WHOLE).then_some(area)
}

/// The smallest rectangle around two.
pub(crate) fn union(a: screen::Rect, b: screen::Rect) -> screen::Rect {
    let x0 = a.x.min(b.x);
    let y0 = a.y.min(b.y);
    let x1 = (a.x + a.width).max(b.x + b.width);
    let y1 = (a.y + a.height).max(b.y + b.height);
    screen::Rect {
        x: x0,
        y: y0,
        width: x1 - x0,
        height: y1 - y0,
    }
}

/// Whether `inner` lies within `outer`.
pub(crate) fn contains(outer: screen::Rect, inner: screen::Rect) -> bool {
    inner.x >= outer.x
        && inner.y >= outer.y
        && inner.x + inner.width <= outer.x + outer.width
        && inner.y + inner.height <= outer.y + outer.height
}

/// The box around rectangles a desktop said changed, within the screen.
pub(crate) fn damage_bounds(
    rects: &[screen::Rect],
    width: u32,
    height: u32,
) -> Option<screen::Rect> {
    rects
        .iter()
        .filter(|r| r.width > 0 && r.height > 0 && r.x < width && r.y < height)
        .map(|r| screen::Rect {
            x: r.x,
            y: r.y,
            width: r.width.min(width - r.x),
            height: r.height.min(height - r.y),
        })
        .reduce(union)
}

/// A `width` by `height` RGBA picture stretched (or squeezed) to `to_width`
/// by `to_height`, each pixel blended from the four nearest, as a helper
/// draws a picture of video made smaller than the part of the screen it
/// covers. A picture already that size comes back as it is.
pub fn stretch(rgba: Vec<u8>, width: u32, height: u32, to_width: u32, to_height: u32) -> Vec<u8> {
    if (width, height) == (to_width, to_height) {
        return rgba;
    }
    let (sw, sh) = (width as usize, height as usize);
    let (tw, th) = (to_width as usize, to_height as usize);
    if sw == 0 || sh == 0 || rgba.len() < sw * sh * 4 {
        return vec![0; tw * th * 4];
    }
    // Where each target column and row samples the source, in 1/256 of a
    // pixel, centre to centre.
    let place = |to: usize, from: usize| -> Vec<(usize, usize, u32)> {
        (0..to)
            .map(|i| {
                let at = ((2 * i + 1) * from * 256 / (2 * to)).saturating_sub(128);
                let (whole, part) = (at / 256, (at % 256) as u32);
                (whole.min(from - 1), (whole + 1).min(from - 1), part)
            })
            .collect()
    };
    let (cols, rows) = (place(tw, sw), place(th, sh));
    let mut out = vec![0u8; tw * th * 4];
    for (y, &(y0, y1, fy)) in rows.iter().enumerate() {
        let (r0, r1) = (
            &rgba[y0 * sw * 4..][..sw * 4],
            &rgba[y1 * sw * 4..][..sw * 4],
        );
        let line = &mut out[y * tw * 4..][..tw * 4];
        for (pixel, &(x0, x1, fx)) in line.as_chunks_mut::<4>().0.iter_mut().zip(&cols) {
            for c in 0..4 {
                let top = r0[x0 * 4 + c] as u32 * (256 - fx) + r0[x1 * 4 + c] as u32 * fx;
                let bottom = r1[x0 * 4 + c] as u32 * (256 - fx) + r1[x1 * 4 + c] as u32 * fx;
                pixel[c] = ((top * (256 - fy) + bottom * fy + (1 << 15)) >> 16) as u8;
            }
        }
    }
    out
}

/// The size of a picture of `area` made `scale` times smaller: even sides,
/// two pixels at least.
pub(crate) fn shrunk(area: screen::Rect, scale: u32) -> (u32, u32) {
    let scale = scale.max(1);
    (
        ((area.width / scale) & !1).max(2),
        ((area.height / scale) & !1).max(2),
    )
}

/// `area` of `frame`, made `scale` times smaller on each side by averaging
/// each `scale` by `scale` block, with sides rounded down to even numbers.
/// A scale of one is a plain copy of the part.
pub(crate) fn shrink(frame: &Frame, area: screen::Rect, scale: u32) -> Frame {
    let scale = scale.max(1);
    let (w, h) = shrunk(area, scale);
    let stride = frame.width as usize * 4;
    let mut rgba = vec![0u8; w as usize * h as usize * 4];
    let s = scale as usize;
    let count = (s * s) as u32;
    for (y, row) in rgba.chunks_exact_mut(w as usize * 4).enumerate() {
        let sy = area.y as usize + y * s;
        for (x, out) in row.as_chunks_mut::<4>().0.iter_mut().enumerate() {
            let sx = area.x as usize + x * s;
            if s == 1 {
                let at = sy * stride + sx * 4;
                out.copy_from_slice(&frame.rgba[at..at + 4]);
                continue;
            }
            let mut sum = [0u32; 4];
            for dy in 0..s {
                let at = (sy + dy).min(frame.height as usize - 1) * stride;
                for dx in 0..s {
                    let p = at + (sx + dx).min(frame.width as usize - 1) * 4;
                    for c in 0..4 {
                        sum[c] += frame.rgba[p + c] as u32;
                    }
                }
            }
            for c in 0..4 {
                out[c] = ((sum[c] + count / 2) / count) as u8;
            }
        }
    }
    Frame {
        width: w,
        height: h,
        rgba,
    }
}

/// How many times smaller than the screen to encode video, from how long
/// the encoder takes and what the link carries. Pictures are kept to a
/// budget of time and of bits each; past either, the sides are halved, and
/// only well under both are they made whole again, so the choice does not
/// swing (every change starts the encoder over from a keyframe).
#[derive(Debug)]
pub(crate) struct Scale {
    /// Milliseconds the encoder takes per million pixels, as measured.
    ms_per_mpix: Option<f64>,
    scale: u32,
    /// Set by `BOUNDARY_VIDEO_SCALE` (1 or 2), for measuring.
    forced: Option<u32>,
}
impl Default for Scale {
    fn default() -> Self {
        Self {
            ms_per_mpix: None,
            scale: 1,
            forced: std::env::var("BOUNDARY_VIDEO_SCALE")
                .ok()
                .and_then(|v| v.parse().ok())
                .map(|s: u32| s.clamp(1, MAX_SCALE)),
        }
    }
}
/// A picture should take the encoder no longer than this. At 30 pictures a
/// second there are 33 ms for each, and the capture and the send need some.
pub(crate) const ENCODE_BUDGET: Duration = Duration::from_millis(20);
/// Fewer bits a pixel than this at the link's rate, and a whole sized
/// picture of motion turns to mush: fewer, sharper pixels look better.
const MIN_BITS_PER_PIXEL: f64 = 0.04;
/// The most video is made smaller on each side.
pub(crate) const MAX_SCALE: u32 = 2;
impl Scale {
    /// An encode of `pixels` (as given to the encoder) took `spent`.
    pub(crate) fn encoded(&mut self, pixels: u64, spent: Duration) {
        let per = spent.as_secs_f64() * 1000.0 / (pixels.max(1) as f64 / 1e6);
        self.ms_per_mpix = Some(match self.ms_per_mpix {
            Some(old) => old * 0.8 + per * 0.2,
            None => per,
        });
    }
    /// The scale for an area of `pixels` at `bits` a second and `fps`
    /// pictures a second.
    pub(crate) fn choose(&mut self, pixels: u64, bits: u32, fps: u32) -> u32 {
        if let Some(forced) = self.forced {
            return forced;
        }
        let mpix = pixels as f64 / 1e6;
        let budget = ENCODE_BUDGET.as_secs_f64() * 1000.0;
        let time = |scale: u32| {
            self.ms_per_mpix
                .map_or(0.0, |per| per * mpix / (scale * scale) as f64)
        };
        let bpp = |scale: u32| {
            bits as f64 / fps.max(1) as f64 / (pixels.max(1) as f64 / (scale * scale) as f64)
        };
        let over = |scale: u32, margin: f64| {
            time(scale) > budget * margin || bpp(scale) < MIN_BITS_PER_PIXEL / margin
        };
        self.scale = if self.scale > 1 {
            // Back to whole only with room to spare at whole size.
            if over(1, 0.6) { self.scale } else { 1 }
        } else if over(1, 1.0) {
            MAX_SCALE
        } else {
            1
        };
        self.scale
    }
}

/// Above this share of the screen changing from one capture to the next,
/// the capture counts as motion. A paragraph typed or a menu opened is a few
/// percent; a scrolled page or a dragged window is most of it.
pub(crate) const MOTION_SHARE: f32 = 0.25;
/// Captures of motion in a row before video starts, so that one large
/// change, such as a window opening, goes as sharp tiles.
pub(crate) const MOTION_RUN: u32 = 2;
/// Below this share a capture counts as quiet: a pointer or a caret.
pub(crate) const QUIET_SHARE: f32 = 0.02;
/// How long the screen has to stay quiet before video stops and the screen
/// is sent sharp again, before the gaps between changes are known. It is
/// most of the time from the last moving picture to the sharp one, since
/// only the tiles video drew wrong go then.
pub(crate) const SETTLE: Duration = Duration::from_millis(60);
/// Once they are known, the screen has settled when it has been quiet for
/// one and a quarter of the usual gaps between its changes: 21 ms for a
/// screen changing 60 times a second, 42 for a 30 frame video, which does
/// not count as stopped between its frames. After a pause that was not a
/// stop, twice that.
const SETTLE_GAPS: u32 = 5;
const SETTLE_GAPS_PER: u32 = 4;
pub(crate) const SETTLE_MIN: Duration = Duration::from_millis(20);
pub(crate) const SETTLE_MAX: Duration = Duration::from_millis(100);
/// Motion again this soon after the screen settled was a pause, not a stop,
/// as between the turns of a scroll wheel: video picks up at once, and waits
/// longer before it settles again. A fixed 200 ms there made one late
/// picture on a busy desktop cost a fifth of a second of blur at the end.
pub(crate) const RESUME: Duration = Duration::from_millis(500);

/// When to send video and when tiles.
#[derive(Default)]
pub(crate) struct Policy {
    run: u32,
    video: bool,
    /// When the last capture that was not quiet came, while on video.
    busy: Option<Instant>,
    /// When the screen last settled.
    settled: Option<Instant>,
    /// This run of video picked up again after a pause.
    resumed: bool,
    /// The last capture that changed, while on video, and the usual gap
    /// between those captures.
    previous: Option<Instant>,
    gap: Duration,
}
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Choice {
    Tiles,
    /// Video, starting with a keyframe when `start`.
    Video {
        start: bool,
    },
}
impl Policy {
    /// What to send for a capture of which `share` changed.
    pub fn capture(&mut self, share: f32, now: Instant) -> Choice {
        if share >= MOTION_SHARE {
            self.run += 1;
        } else {
            self.run = 0;
        }
        if share >= QUIET_SHARE {
            self.busy = Some(now);
            if self.video {
                if let Some(previous) = self.previous {
                    let gap = now.saturating_duration_since(previous);
                    self.gap = if self.gap.is_zero() {
                        gap
                    } else {
                        self.gap * 3 / 4 + gap / 4
                    };
                }
                self.previous = Some(now);
            }
        }
        if self.video {
            return Choice::Video { start: false };
        }
        let resumed = self
            .settled
            .is_some_and(|at| now.saturating_duration_since(at) < RESUME);
        if self.run >= MOTION_RUN || (resumed && share >= MOTION_SHARE) {
            self.video = true;
            self.busy = Some(now);
            self.resumed = resumed;
            self.previous = Some(now);
            self.gap = Duration::ZERO;
            return Choice::Video { start: true };
        }
        Choice::Tiles
    }
    /// When the screen will have settled, while on video.
    pub fn settles_at(&self) -> Option<Instant> {
        let wait = if self.gap.is_zero() {
            SETTLE
        } else {
            let times = if self.resumed { 2 } else { 1 };
            (self.gap * SETTLE_GAPS * times / SETTLE_GAPS_PER).clamp(SETTLE_MIN, SETTLE_MAX)
        };
        self.video.then(|| self.busy.map(|b| b + wait)).flatten()
    }
    /// Video has stopped, as the helper asked for the whole screen: the next
    /// capture goes as tiles.
    pub fn stop(&mut self) {
        self.video = false;
        self.run = 0;
        self.busy = None;
        self.settled = None;
    }
    /// The screen settled at `now`.
    pub fn settle(&mut self, now: Instant) {
        self.stop();
        self.settled = Some(now);
    }
    pub fn on_video(&self) -> bool {
        self.video
    }
}

/// The share of 64 pixel tiles that differ between two screens of one size,
/// and the box around them, compared once.
pub(crate) fn changed_tiles(old: &Frame, new: &Frame) -> (f32, Option<screen::Rect>) {
    const TILE: usize = 64;
    let (w, h) = (new.width as usize, new.height as usize);
    if old.width != new.width || old.height != new.height {
        let whole = screen::Rect {
            x: 0,
            y: 0,
            width: new.width,
            height: new.height,
        };
        return (1.0, Some(whole));
    }
    let stride = w * 4;
    let (cols, rows) = (w.div_ceil(TILE), h.div_ceil(TILE));
    let mut dirty = 0usize;
    let mut bounds: Option<screen::Rect> = None;
    for ty in 0..rows {
        let (y0, y1) = (ty * TILE, ((ty + 1) * TILE).min(h));
        for tx in 0..cols {
            let (x0, x1) = (tx * TILE, ((tx + 1) * TILE).min(w));
            if (y0..y1).any(|y| {
                old.rgba[y * stride + x0 * 4..y * stride + x1 * 4]
                    != new.rgba[y * stride + x0 * 4..y * stride + x1 * 4]
            }) {
                dirty += 1;
                let tile = screen::Rect {
                    x: x0 as u32,
                    y: y0 as u32,
                    width: (x1 - x0) as u32,
                    height: (y1 - y0) as u32,
                };
                bounds = Some(bounds.map_or(tile, |b| union(b, tile)));
            }
        }
    }
    (dirty as f32 / (cols * rows) as f32, bounds)
}

/// The share of 64 pixel tiles that differ between two screens of one size.
#[cfg(test)]
pub(crate) fn changed_share(old: &Frame, new: &Frame) -> f32 {
    changed_tiles(old, new).0
}

/// A tile whose brightness is off by more than this at any pixel, as the
/// edges of blurred text are, is sent again sharp once the screen settles.
/// JPEG at the settled quality is off by about this much itself, so what is
/// left alone looks as good as what is sent.
pub(crate) const STALE_PEAK: u32 = 24;
/// Or off by more than this on average. On a desktop picture that scrolled,
/// this is what picks most tiles: a fifth to four fifths of the screen, where
/// sending all of it was the rule before.
pub(crate) const STALE_MEAN: u32 = 2;

/// Which 64 pixel tiles, in rows, the helper's video picture shows visibly
/// differently from `frame`. Tiles video drew well enough, such as plain
/// backgrounds, need not be sent again when the screen settles.
pub(crate) fn stale_tiles(frame: &Frame, shown: &Shown) -> Vec<bool> {
    const TILE: usize = 64;
    let (w, h) = (frame.width as usize, frame.height as usize);
    let (cols, rows) = (w.div_ceil(TILE), h.div_ceil(TILE));
    // Limited range YUV to RGB, in 256ths: red from V, green from U and V,
    // blue from U, after 298 Y.
    let (rv, gu, gv, bu) = if shown.bt709 {
        (459, 55, 136, 541)
    } else {
        (409, 100, 208, 516)
    };
    let mut stale = vec![false; cols * rows];
    let (cw, ch) = (w.div_ceil(2), h.div_ceil(2));
    if shown.stride < w
        || shown.luma.len() < shown.stride * h
        || shown.chroma_stride < cw
        || shown.u.len() < shown.chroma_stride * ch
        || shown.v.len() < shown.chroma_stride * ch
    {
        stale.fill(true);
        return stale;
    }
    let tile = |tx: usize, ty: usize| {
        let (x0, y0) = (tx * TILE, ty * TILE);
        let (x1, y1) = ((x0 + TILE).min(w), (y0 + TILE).min(h));
        let (mut peak, mut sum) = (0u32, 0u32);
        for y in y0..y1 {
            let rgba = &frame.rgba[(y * w + x0) * 4..(y * w + x1) * 4];
            let luma = &shown.luma[y * shown.stride..];
            let (u, v) = (
                &shown.u[y / 2 * shown.chroma_stride..],
                &shown.v[y / 2 * shown.chroma_stride..],
            );
            for (x, p) in (x0..x1).zip(rgba.as_chunks::<4>().0) {
                let c = 298 * (luma[x] as i32 - 16);
                let (d, e) = (u[x / 2] as i32 - 128, v[x / 2] as i32 - 128);
                let shown = [
                    (c + rv * e + 128) >> 8,
                    (c - gu * d - gv * e + 128) >> 8,
                    (c + bu * d + 128) >> 8,
                ];
                for (s, t) in shown.into_iter().zip(&p[..3]) {
                    let diff = s.clamp(0, 255).abs_diff(*t as i32);
                    peak = peak.max(diff);
                    sum += diff;
                }
            }
        }
        let area = ((x1 - x0) * (y1 - y0) * 3) as u32;
        peak > STALE_PEAK || sum > STALE_MEAN * area
    };
    // Rows of tiles shared among the cores: on one of the bench container's
    // four this took 5 ms of the time to sharp.
    let threads = std::thread::available_parallelism()
        .map_or(1, |n| n.get())
        .clamp(1, 8);
    let per = rows.div_ceil(threads);
    std::thread::scope(|scope| {
        for (part, chunk) in stale.chunks_mut(per * cols).enumerate() {
            let tile = &tile;
            scope.spawn(move || {
                for (n, row) in chunk.chunks_mut(cols).enumerate() {
                    for (tx, cell) in row.iter_mut().enumerate() {
                        *cell = tile(tx, part * per + n);
                    }
                }
            });
        }
    });
    stale
}

/// [`stale_tiles`] for video that covered only `area` of the screen, which
/// lines up with the tiles. Outside it video drew nothing, so nothing there
/// is stale. A picture made smaller than its area is stale all over: the
/// host's decoded copy is not the screen's size to compare, and it is soft
/// everywhere anyway.
pub(crate) fn stale_in_area(
    frame: &Frame,
    area: screen::Rect,
    scale: u32,
    shown: Option<&Shown>,
) -> Vec<bool> {
    const TILE: u32 = 64;
    let cols = frame.width.div_ceil(TILE);
    let rows = frame.height.div_ceil(TILE);
    let mut stale = vec![false; (cols * rows) as usize];
    let (c0, r0) = (area.x / TILE, area.y / TILE);
    let (c1, r1) = (
        (area.x + area.width).div_ceil(TILE).min(cols),
        (area.y + area.height).div_ceil(TILE).min(rows),
    );
    let inner = shown.filter(|_| scale == 1).map(|shown| {
        let part = shrink(frame, area, 1);
        (stale_tiles(&part, shown), part.width.div_ceil(TILE))
    });
    for r in r0..r1 {
        for c in c0..c1 {
            stale[(r * cols + c) as usize] = match &inner {
                Some((part, part_cols)) => part
                    .get(((r - r0) * part_cols + (c - c0)) as usize)
                    .copied()
                    .unwrap_or(true),
                None => true,
            };
        }
    }
    stale
}

/// [`changed_share`] from the rectangles a desktop said changed, without
/// looking at a pixel: the share of 64 pixel tiles they touch.
pub(crate) fn damage_share(rects: &[screen::Rect], width: u32, height: u32) -> f32 {
    const TILE: u32 = 64;
    let (cols, rows) = (width.div_ceil(TILE), height.div_ceil(TILE));
    let mut touched = vec![false; (cols * rows) as usize];
    for r in rects {
        if r.width == 0 || r.height == 0 || r.x >= width || r.y >= height {
            continue;
        }
        let (x1, y1) = (
            (r.x + r.width).min(width) - 1,
            (r.y + r.height).min(height) - 1,
        );
        for ty in r.y / TILE..=y1 / TILE {
            for tx in r.x / TILE..=x1 / TILE {
                touched[(ty * cols + tx) as usize] = true;
            }
        }
    }
    touched.iter().filter(|t| **t).count() as f32 / touched.len() as f32
}

/// Bits a second to aim the encoder at, from what the link carries.
///
/// The congestion window over the round trip is what the link delivers a
/// second right now. Video takes about half of that, so the tiles of the
/// settle refresh and the input still find room, and the queue at the
/// bottleneck stays short: a frame that waits there is lag the helper feels.
/// On a fast link 16 Mbit/s is the ceiling. It was 6, but VideoToolbox on
/// an Intel iMac makes a full screen of motion no smaller than 20 to 30 KB a
/// picture whatever it is asked, so 6 held it to 20 screens a second on a
/// link that carried 28 Mbit/s. The pacer ([`crate::pace`]) brings the rate
/// down as soon as the link queues, so a higher ceiling no longer fills a
/// slow link's queue.
pub(crate) fn bitrate(cwnd: u64, rtt: Duration) -> u32 {
    let rtt = rtt.max(Duration::from_millis(5)).as_secs_f64();
    (cwnd as f64 * 8.0 / rtt * 0.5).clamp(crate::pace::MIN_BITRATE, crate::pace::MAX_BITRATE) as u32
}

/// What to ask an encoder for so its pictures fit the link.
///
/// VideoToolbox on an Intel iMac does not keep to the rate it is given: a
/// scroll of text came out at about 0.13 s of bits a picture, 250 KB at
/// 16 Mbit/s, so a link that carried the rate got 8 screens a second. Asked
/// for less it makes smaller pictures, not in proportion but enough. So the
/// pictures it makes are measured against the size the link's rate allows
/// at [`goal_rate`] screens a second, and the rate asked is lowered while
/// they come out bigger and raised again, never past the link's, while they
/// come out smaller. An encoder that keeps to its rate is asked the link's.
pub(crate) struct Ask {
    scale: f64,
}
impl Default for Ask {
    fn default() -> Self {
        Self { scale: 1.0 }
    }
}
impl Ask {
    /// The rate to ask for when the link allows `bits`.
    pub(crate) fn rate(&self, bits: u32) -> u32 {
        (bits as f64 * self.scale).max(crate::pace::MIN_BITRATE) as u32
    }
    /// The encoder made a picture of `bytes` while the link allowed `bits`.
    pub(crate) fn made(&mut self, bits: u32, bytes: usize) {
        let want = bits as f64 / 8.0 / goal_rate(bits) as f64;
        let over = bytes as f64 / want;
        if over > 1.3 {
            // Down by the square root of the overshoot, at most a fifth a
            // picture, as the size does not follow the rate in proportion.
            self.scale *= over.sqrt().recip().max(0.8);
        } else if over < 0.7 {
            self.scale *= 1.05;
        }
        self.scale = self.scale.clamp(0.03, 1.0);
    }
}

/// Screens a second worth having at a bit rate: a picture gets at least
/// 250 kbit/s's worth, about 30 KB at 60 a second of 16 Mbit/s, and fewer
/// than 15 a second do not read as motion.
pub(crate) fn goal_rate(bits_per_second: u32) -> u32 {
    (bits_per_second / 250_000).clamp(15, 60)
}

/// Screens a second to aim for at a bit rate: fewer on a slow link, so each
/// one keeps enough bits to be readable.
pub(crate) fn frame_rate(bits_per_second: u32) -> u32 {
    (bits_per_second / 40_000).clamp(10, 60)
}

/// Read a whole message off a stream of updates, which carries
/// [`wire::MAX_FRAME`] at most.
pub(crate) fn bounded(length: usize) -> Result<usize> {
    ensure!(
        length > 0 && length <= wire::MAX_FRAME,
        "Invalid screen update length"
    );
    Ok(length)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn video_starts_on_sustained_motion_and_settles_after_quiet() {
        let mut policy = Policy::default();
        let t = Instant::now();
        let ms = |n| t + Duration::from_millis(n);
        // A pointer and a caret stay on tiles.
        assert_eq!(policy.capture(0.01, ms(0)), Choice::Tiles);
        // One big change, a window opening, stays on tiles.
        assert_eq!(policy.capture(0.9, ms(16)), Choice::Tiles);
        assert_eq!(policy.capture(0.0, ms(32)), Choice::Tiles);
        // Scrolling: two captures of motion in a row start video.
        assert_eq!(policy.capture(0.6, ms(48)), Choice::Tiles);
        assert_eq!(policy.capture(0.6, ms(64)), Choice::Video { start: true });
        // Before the gaps are known, the screen settles after SETTLE.
        assert_eq!(policy.settles_at(), Some(ms(64) + SETTLE));
        // Changing every 16 ms, it has settled after one and a quarter gaps.
        assert_eq!(policy.capture(0.6, ms(80)), Choice::Video { start: false });
        assert_eq!(
            policy.settles_at(),
            Some(ms(80) + Duration::from_millis(20))
        );
        // The pointer moving after the scroll stops does not hold video.
        assert_eq!(policy.capture(0.01, ms(96)), Choice::Video { start: false });
        assert_eq!(
            policy.settles_at(),
            Some(ms(80) + Duration::from_millis(20))
        );
        policy.settle(ms(180));
        assert_eq!(policy.settles_at(), None);
        assert_eq!(policy.capture(0.01, ms(300)), Choice::Tiles);
        // Motion again soon after: a pause in a scroll. Video at once, and a
        // longer wait before settling again.
        assert_eq!(policy.capture(0.6, ms(400)), Choice::Video { start: true });
        assert_eq!(policy.settles_at(), Some(ms(400) + SETTLE));
        assert_eq!(policy.capture(0.6, ms(416)), Choice::Video { start: false });
        assert_eq!(
            policy.settles_at(),
            Some(ms(416) + Duration::from_millis(40))
        );
        policy.settle(ms(700));
        // Long after, motion starts as new: two captures in a row.
        assert_eq!(policy.capture(0.6, ms(2000)), Choice::Tiles);
        assert_eq!(policy.capture(0.6, ms(2016)), Choice::Video { start: true });
        assert_eq!(policy.settles_at(), Some(ms(2016) + SETTLE));
    }

    #[test]
    fn units_go_through_the_wire_and_bad_ones_are_refused() {
        let unit = Encoded {
            data: vec![0, 0, 0, 1, 0x67, 1, 2, 3],
            keyframe: true,
        };
        let bytes = encode_unit(7, 1920, 1200, &unit, true);
        assert_eq!(bytes[0], KIND_VIDEO);
        let (seq, back) = decode_unit(&bytes[1..]).unwrap();
        assert_eq!((seq, back.width, back.height), (7, 1920, 1200));
        assert!(back.keyframe && back.fresh);
        assert_eq!(back.data, unit.data);
        assert!(decode_unit(&bytes[1..10]).is_err());
        let mut huge = bytes.clone();
        huge[9..11].copy_from_slice(&60000u16.to_be_bytes());
        assert!(decode_unit(&huge[1..]).is_err());
        let mut junk = bytes;
        junk[14] = 9;
        assert!(decode_unit(&junk[1..]).is_err());
    }

    #[test]
    fn a_stamped_unit_carries_its_capture_time_and_others_are_untouched() {
        let unit = Encoded {
            data: vec![0, 0, 0, 1, 0x67, 1, 2, 3],
            keyframe: false,
        };
        let plain = encode_unit(9, 640, 480, &unit, false);
        assert_eq!(decode_unit(&plain[1..]).unwrap().1.captured, None);
        let stamped = stamp_unit(plain.clone(), 1_234_567);
        assert_eq!(stamped.len(), plain.len() + 8);
        let (seq, back) = decode_unit(&stamped[1..]).unwrap();
        assert_eq!((seq, back.captured), (9, Some(1_234_567)));
        assert_eq!(back.data, unit.data);
        assert!(!back.keyframe && !back.fresh);
        // Stamping twice, or stamping tiles, changes nothing.
        assert_eq!(stamp_unit(stamped.clone(), 5), stamped);
        let tiles = vec![KIND_TILES, 1, 2, 3];
        assert_eq!(stamp_unit(tiles.clone(), 5), tiles);
        // A stamp with no picture after it is refused.
        assert!(decode_unit(&stamped[1..22]).is_err());
    }

    /// An encoder like VideoToolbox on the Intel i5 with a scroll of text:
    /// pictures of 0.13 s of the rate asked, never under 20 KB.
    fn overshooting(asked: u32) -> usize {
        (asked as f64 / 8.0 * 0.13).max(20_000.0) as usize
    }

    #[test]
    fn an_encoder_that_overshoots_is_asked_for_less() {
        let mut ask = Ask::default();
        let link = 16_000_000;
        for _ in 0..60 {
            let bytes = overshooting(ask.rate(link));
            ask.made(link, bytes);
        }
        let bytes = overshooting(ask.rate(link));
        let screens = link as f64 / 8.0 / bytes as f64;
        assert!(
            screens >= 40.0,
            "{screens:.1} screens a second at {bytes} bytes"
        );
    }

    #[test]
    fn an_encoder_that_keeps_to_its_rate_is_asked_the_links() {
        let mut ask = Ask::default();
        for _ in 0..60 {
            let asked = ask.rate(8_000_000);
            ask.made(8_000_000, (asked / 8 / goal_rate(8_000_000)) as usize);
        }
        assert_eq!(ask.rate(8_000_000), 8_000_000);
    }

    #[test]
    fn rate_follows_the_link() {
        // Across an ocean: 300 ms and a 400 KB window.
        let slow = bitrate(400_000, Duration::from_millis(300));
        assert!((4_000_000..6_000_000).contains(&slow), "{slow}");
        assert!(frame_rate(slow) >= 30);
        // A cellular uplink gets less, and fewer screens.
        let cell = bitrate(30_000, Duration::from_millis(200));
        assert!(cell < 1_000_000 && frame_rate(cell) < 30);
        // A LAN is capped.
        assert_eq!(bitrate(10_000_000, Duration::from_millis(1)), 16_000_000);
    }

    #[test]
    fn only_tiles_video_drew_visibly_wrong_are_stale() {
        // Video drew a plain grey screen; the screen has text in one tile.
        let (w, h) = (256usize, 128usize);
        let grey = 128u32;
        for bt709 in [false, true] {
            let (kr, kg, kb) = if bt709 { (47, 157, 16) } else { (66, 129, 25) };
            let y = (((kr + kg + kb) * grey + 128) >> 8) + 16;
            let shown = Shown {
                luma: vec![y as u8; w * h],
                stride: w,
                u: vec![128; w / 2 * h / 2],
                v: vec![128; w / 2 * h / 2],
                chroma_stride: w / 2,
                bt709,
            };
            let mut frame = Frame {
                width: w as u32,
                height: h as u32,
                rgba: [grey as u8, grey as u8, grey as u8, 255].repeat(w * h),
            };
            assert!(stale_tiles(&frame, &shown).iter().all(|s| !s));
            for x in 70..80 {
                let i = (100 * w + x) * 4;
                frame.rgba[i..i + 3].copy_from_slice(&[0, 0, 0]);
            }
            let stale = stale_tiles(&frame, &shown);
            assert_eq!(stale.iter().filter(|s| **s).count(), 1);
            assert!(stale[4 + 1], "the tile at (1, 1) of 4 by 2");
        }
    }

    #[test]
    fn share_counts_tiles() {
        let a = Frame {
            width: 256,
            height: 128,
            rgba: vec![0; 256 * 128 * 4],
        };
        let mut b = a.clone();
        assert_eq!(changed_share(&a, &b), 0.0);
        b.rgba[0] = 1;
        assert_eq!(changed_share(&a, &b), 1.0 / 8.0);
        // The same, from what a desktop said changed.
        let rect = |x, y, width, height| screen::Rect {
            x,
            y,
            width,
            height,
        };
        assert_eq!(damage_share(&[rect(0, 0, 1, 1)], 256, 128), 1.0 / 8.0);
        assert_eq!(damage_share(&[rect(60, 0, 10, 70)], 256, 128), 4.0 / 8.0);
        assert_eq!(
            damage_share(&[rect(0, 0, 256, 128), rect(0, 0, 9, 9)], 256, 128),
            1.0
        );
        assert_eq!(damage_share(&[rect(300, 0, 5, 5)], 256, 128), 0.0);
    }

    fn area(x: u32, y: u32, width: u32, height: u32) -> screen::Rect {
        screen::Rect {
            x,
            y,
            width,
            height,
        }
    }

    #[test]
    fn video_covers_the_tiles_a_change_touches_or_the_whole_screen() {
        // A few pixels: the one tile around them.
        assert_eq!(
            video_area(area(100, 100, 10, 10), 1920, 1200),
            Some(area(64, 64, 64, 64))
        );
        // Across tile edges: every tile touched.
        assert_eq!(
            video_area(area(60, 120, 10, 20), 1920, 1200),
            Some(area(0, 64, 128, 128))
        );
        // Nothing changed: no part to cover.
        assert_eq!(video_area(area(5, 5, 0, 10), 1920, 1200), None);
        // Most of the screen: the whole screen, not a part.
        assert_eq!(video_area(area(0, 0, 1700, 1000), 1920, 1200), None);
        assert!(video_area(area(0, 0, 1500, 1000), 1920, 1200).is_some());
        // At the edge of a screen with odd sides: even sides, within it.
        let edge = video_area(area(1900, 1190, 19, 9), 1919, 1199).unwrap();
        assert_eq!(edge, area(1856, 1152, 62, 46));
        assert!(edge.width.is_multiple_of(2) && edge.height.is_multiple_of(2));
        assert!(edge.x + edge.width <= 1919 && edge.y + edge.height <= 1199);
    }

    #[test]
    fn a_part_is_copied_or_made_smaller_by_averaging() {
        // 8 by 4, each pixel its own column times 10 and row times 100.
        let frame = Frame {
            width: 8,
            height: 4,
            rgba: (0..32u32)
                .flat_map(|i| [(i % 8 * 10) as u8, (i / 8 * 50) as u8, 7, 255])
                .collect(),
        };
        // A plain copy of a part.
        let part = shrink(&frame, area(2, 1, 4, 2), 1);
        assert_eq!((part.width, part.height), (4, 2));
        assert_eq!(&part.rgba[0..4], &[20, 50, 7, 255]);
        assert_eq!(&part.rgba[(4 + 3) * 4..][..4], &[50, 100, 7, 255]);
        // Half the size: each pixel the mean of a 2 by 2 block.
        let half = shrink(&frame, area(0, 0, 8, 4), 2);
        assert_eq!((half.width, half.height), (4, 2));
        assert_eq!(&half.rgba[0..4], &[5, 25, 7, 255]);
        assert_eq!(&half.rgba[(4 + 3) * 4..][..4], &[65, 125, 7, 255]);
        // Sides stay even and at least two.
        assert_eq!(shrunk(area(0, 0, 254, 130), 2), (126, 64));
        assert_eq!(shrunk(area(0, 0, 2, 2), 2), (2, 2));
    }

    #[test]
    fn video_is_made_smaller_when_the_encoder_or_the_link_cannot_keep_up() {
        let mut scale = Scale {
            ms_per_mpix: None,
            scale: 1,
            forced: None,
        };
        let screen = 1920 * 1200;
        // Nothing measured, a fast link: whole size.
        assert_eq!(scale.choose(screen, 16_000_000, 30), 1);
        // A slow link: too few bits a pixel at whole size.
        assert_eq!(scale.choose(screen, 1_000_000, 30), MAX_SCALE);
        assert_eq!(scale.choose(screen, 16_000_000, 30), 1);
        // An encoder that takes 60 ms a picture of the whole screen.
        scale.encoded(screen, Duration::from_millis(60));
        assert_eq!(scale.choose(screen, 16_000_000, 30), MAX_SCALE);
        // A part a third the size takes 20 ms, at the budget: back to whole
        // only with room to spare, so it stays small.
        assert_eq!(scale.choose(screen / 3, 16_000_000, 30), MAX_SCALE);
        // A tenth of the screen has room: whole again.
        assert_eq!(scale.choose(screen / 10, 16_000_000, 30), 1);
        // And it stays whole under the budget.
        assert_eq!(scale.choose(screen / 4, 16_000_000, 30), 1);
        // Faster encodes bring the whole screen back.
        for _ in 0..30 {
            scale.encoded(screen, Duration::from_millis(10));
        }
        assert_eq!(scale.choose(screen, 16_000_000, 30), 1);
        // Set for measuring, it is what it was set to.
        let mut forced = Scale {
            ms_per_mpix: Some(1000.0),
            scale: 1,
            forced: Some(1),
        };
        assert_eq!(forced.choose(screen, 1, 30), 1);
    }

    #[test]
    fn only_tiles_within_the_part_video_covered_can_be_stale() {
        // 4 by 2 tiles of grey.
        let (w, h) = (256usize, 128usize);
        let grey = 128u8;
        let mut frame = Frame {
            width: w as u32,
            height: h as u32,
            rgba: [grey, grey, grey, 255].repeat(w * h),
        };
        let part = area(64, 0, 128, 64);
        // Made smaller: every tile of the part, and none outside it.
        let stale = stale_in_area(&frame, part, 2, None);
        assert_eq!(
            stale,
            [false, true, true, false, false, false, false, false]
        );
        // Whole size: compared with what video drew there, a grey part.
        let y = ((66 + 129 + 25) * grey as u32 + 128) / 256 + 16;
        let shown = Shown {
            luma: vec![y as u8; 128 * 64],
            stride: 128,
            u: vec![128; 64 * 32],
            v: vec![128; 64 * 32],
            chroma_stride: 64,
            bt709: false,
        };
        assert!(
            stale_in_area(&frame, part, 1, Some(&shown))
                .iter()
                .all(|s| !s)
        );
        // Text in the part's second tile, and outside the part.
        for (x, yy) in [(150usize, 30usize), (10, 100)] {
            let i = (yy * w + x) * 4;
            frame.rgba[i..i + 3].copy_from_slice(&[0, 0, 0]);
        }
        let stale = stale_in_area(&frame, part, 1, Some(&shown));
        assert_eq!(
            stale,
            [false, false, true, false, false, false, false, false]
        );
    }

    #[test]
    fn units_for_part_of_the_screen_go_through_the_wire_and_bad_ones_are_refused() {
        let unit = Encoded {
            data: vec![0, 0, 0, 1, 0x67, 1, 2, 3],
            keyframe: true,
        };
        let part = area(64, 128, 256, 192);
        let bytes = encode_area_unit(9, part, 128, 96, &unit, true);
        assert_eq!(bytes[0], KIND_VIDEO_AREA);
        let (seq, back) = decode_area_unit(&bytes[1..]).unwrap();
        assert_eq!((seq, back.width, back.height), (9, 128, 96));
        assert_eq!(back.area, Some(part));
        assert!(back.keyframe && back.fresh);
        assert_eq!(back.data, unit.data);
        // A whole screen unit says it covers the whole screen.
        let (_, whole) = decode_unit(&encode_unit(1, 64, 48, &unit, false)[1..]).unwrap();
        assert_eq!(whole.area, None);
        // Cut short.
        assert!(decode_area_unit(&bytes[1..21]).is_err());
        // A picture larger than its part.
        let wide = encode_area_unit(9, part, 512, 96, &unit, true);
        assert!(decode_area_unit(&wide[1..]).is_err());
        // A part off the largest screen there can be.
        let off = encode_area_unit(9, area(4000, 0, 256, 192), 128, 96, &unit, true);
        assert!(decode_area_unit(&off[1..]).is_err());
        // An empty part.
        let empty = encode_area_unit(9, area(0, 0, 0, 192), 0, 96, &unit, true);
        assert!(decode_area_unit(&empty[1..]).is_err());
        // Not Annex B.
        let mut junk = bytes;
        junk[23] = 9;
        assert!(decode_area_unit(&junk[1..]).is_err());
    }

    #[test]
    fn a_picture_is_stretched_to_fill_its_part() {
        // Two pixels, black and white, twice as wide: black, grey, grey, white.
        let two = vec![0, 0, 0, 255, 255, 255, 255, 255];
        let four = stretch(two.clone(), 2, 1, 4, 1);
        let reds: Vec<u8> = four.chunks(4).map(|p| p[0]).collect();
        assert_eq!(reds[0], 0);
        assert_eq!(reds[3], 255);
        assert!(
            reds[1] > 0 && reds[1] < reds[2] && reds[2] < 255,
            "{reds:?}"
        );
        // One colour stays that colour, at any size.
        let flat = [30u8, 60, 90, 255].repeat(6);
        assert_eq!(stretch(flat, 3, 2, 7, 5), [30u8, 60, 90, 255].repeat(35));
        // The same size is the same picture, and nothing is no picture.
        assert_eq!(stretch(two.clone(), 2, 1, 2, 1), two);
        assert_eq!(stretch(Vec::new(), 0, 0, 2, 1), vec![0; 8]);
    }
}
