//! What the phone sends its webview: the newest pixels, never a backlog.
//!
//! Every update used to cross into the webview the moment it arrived, its
//! JPEG tiles turned into RGBA first. Measured on an Android emulator against
//! a TigerVNC desktop, a terminal scrolling full screen made 30 to 40 MB of
//! RGBA a second, every message went through a fetch of its own that took 100
//! to 430 ms, and Rust spent up to 290 ms of every second decoding JPEG. A
//! phone is slower at both, so the picture fell further and further behind.
//!
//! Now updates wait here until the webview has taken the messages before
//! them (it says so with `session_frames_taken`, and at most
//! [`MAX_IN_FLIGHT`] are on the way). Whatever arrived in between goes as one
//! message, and a tile that a later tile paints over is dropped before
//! anyone decodes or copies it. On Android the JPEG tiles go to the webview as
//! JPEG, a tenth of the bytes, and its own decoder takes them off the main
//! thread. Elsewhere they are decoded here first, as before (see
//! `framing::decode_jpeg_rects` for why).
//!
//! Order is kept: a CopyRect reads what is under it and an H.264 rect feeds a
//! decoder that needs every frame, so nothing before either is ever dropped.

use std::time::{Duration, Instant};

use vnc_core::{DecodedRect, Rect, RectPayload};

/// Messages the webview may have on the way before more wait for it. Two, so
/// the next one is ready the moment the webview finishes the last.
pub const MAX_IN_FLIGHT: u32 = 2;

/// A message the webview never took (a page reloaded, a fetch lost) must not
/// stop the picture for good. After this long without word, start counting
/// again.
pub const TAKEN_TIMEOUT: Duration = Duration::from_millis(1500);

/// Whether JPEG tiles cross to the webview as JPEG. Android's WebView decodes
/// them off its main thread, and its IPC is the slow part; a WKWebView or a
/// desktop webview decodes them on the main thread, so there Rust does it.
pub const JPEG_TO_WEBVIEW: bool = cfg!(target_os = "android");

pub struct FramePump {
    /// Rects waiting for the webview, oldest first.
    pending: Vec<DecodedRect>,
    in_flight: u32,
    last_sent: Option<Instant>,
    keep_jpeg: bool,
    /// Tiles dropped because a later one covered them.
    pub skipped: u64,
}

impl Default for FramePump {
    fn default() -> Self {
        Self::new(JPEG_TO_WEBVIEW)
    }
}

impl FramePump {
    pub fn new(keep_jpeg: bool) -> Self {
        Self {
            pending: Vec::new(),
            in_flight: 0,
            last_sent: None,
            keep_jpeg,
            skipped: 0,
        }
    }

    /// The remote screen changed size. What was waiting addressed the old
    /// screen, and the server paints the new one whole.
    pub fn resize(&mut self) {
        self.pending.clear();
    }

    /// Queue updates that arrived, oldest first, and drop what they cover.
    pub fn apply(&mut self, updates: Vec<Vec<DecodedRect>>) {
        for update in updates {
            self.pending.extend(update);
        }
        let keep = keep_uncovered(&self.pending);
        let before = self.pending.len();
        let mut i = 0;
        self.pending.retain(|_| {
            let k = keep[i];
            i += 1;
            k
        });
        self.skipped += (before - self.pending.len()) as u64;
    }

    /// The webview took a message.
    pub fn taken(&mut self) {
        self.in_flight = self.in_flight.saturating_sub(1);
    }

    fn may_send(&mut self, now: Instant) -> bool {
        if self.in_flight >= MAX_IN_FLIGHT
            && self
                .last_sent
                .is_some_and(|t| now.duration_since(t) >= TAKEN_TIMEOUT)
        {
            tracing::debug!("the webview did not say it took its frames; sending again");
            self.in_flight = 0;
        }
        self.in_flight < MAX_IN_FLIGHT
    }

    pub fn has_pending(&self) -> bool {
        !self.pending.is_empty()
    }

    /// The next message, when there is something to send and room for it:
    /// every rect still waiting, in order, and the box around them.
    pub fn next(&mut self, now: Instant) -> Option<(Vec<DecodedRect>, Rect)> {
        if self.pending.is_empty() || !self.may_send(now) {
            return None;
        }
        let mut rects = std::mem::take(&mut self.pending);
        if !self.keep_jpeg {
            rects = crate::framing::decode_jpeg_rects(rects);
        }
        let damage = rects
            .iter()
            .map(|r| r.rect)
            .reduce(|a, b| union(&a, &b))
            .unwrap_or(Rect::new(0, 0, 0, 0));
        self.in_flight += 1;
        self.last_sent = Some(now);
        Some((rects, damage))
    }
}

/// For each rect, whether it still shows: false when a later rect paints all
/// of it. A CopyRect reads what is under it and H.264 needs every frame, so
/// the scan stops at the newest of either and keeps everything before.
fn keep_uncovered(rects: &[DecodedRect]) -> Vec<bool> {
    let mut keep = vec![true; rects.len()];
    let mut covers: Vec<Rect> = Vec::new();
    for (i, r) in rects.iter().enumerate().rev() {
        match r.payload {
            RectPayload::CopyRect { .. } | RectPayload::H264 { .. } => break,
            RectPayload::Rgba(_) | RectPayload::Jpeg(_) => {
                if r.rect.width == 0 || r.rect.height == 0 {
                    continue;
                }
                if covers.iter().any(|c| contains(c, &r.rect)) {
                    keep[i] = false;
                } else {
                    covers.push(r.rect);
                }
            }
        }
    }
    keep
}

fn contains(outer: &Rect, inner: &Rect) -> bool {
    inner.x >= outer.x
        && inner.y >= outer.y
        && u32::from(inner.x) + u32::from(inner.width)
            <= u32::from(outer.x) + u32::from(outer.width)
        && u32::from(inner.y) + u32::from(inner.height)
            <= u32::from(outer.y) + u32::from(outer.height)
}

pub fn union(a: &Rect, b: &Rect) -> Rect {
    let x = a.x.min(b.x);
    let y = a.y.min(b.y);
    let r = (u32::from(a.x) + u32::from(a.width)).max(u32::from(b.x) + u32::from(b.width));
    let bt = (u32::from(a.y) + u32::from(a.height)).max(u32::from(b.y) + u32::from(b.height));
    Rect::new(x, y, (r - u32::from(x)) as u16, (bt - u32::from(y)) as u16)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn solid(x: u16, y: u16, w: u16, h: u16, v: u8) -> DecodedRect {
        DecodedRect {
            rect: Rect::new(x, y, w, h),
            payload: RectPayload::Rgba(vec![v; usize::from(w) * usize::from(h) * 4]),
        }
    }

    fn jpeg(x: u16, y: u16, w: u16, h: u16) -> DecodedRect {
        DecodedRect {
            rect: Rect::new(x, y, w, h),
            payload: RectPayload::Jpeg(vec![0xff, 0xd8, 0xff, 0xd9]),
        }
    }

    fn copy(x: u16, y: u16, w: u16, h: u16) -> DecodedRect {
        DecodedRect {
            rect: Rect::new(x, y, w, h),
            payload: RectPayload::CopyRect { src_x: 0, src_y: 0 },
        }
    }

    fn busy(p: &mut FramePump) {
        p.in_flight = MAX_IN_FLIGHT;
        p.last_sent = Some(Instant::now());
    }

    #[test]
    fn a_burst_of_updates_becomes_one_message_with_the_newest_pixels() {
        let mut p = FramePump::new(true);
        let now = Instant::now();
        // The webview already has two messages it has not taken.
        busy(&mut p);
        for v in 1..=50u8 {
            p.apply(vec![vec![solid(0, 0, 64, 64, v)]]);
            assert!(
                p.next(now).is_none(),
                "nothing goes while the webview is busy"
            );
        }
        p.taken();
        let (rects, damage) = p.next(now).expect("one message once it took one");
        assert_eq!(rects.len(), 1);
        assert_eq!(damage, Rect::new(0, 0, 64, 64));
        match &rects[0].payload {
            RectPayload::Rgba(px) => assert!(px.iter().all(|&b| b == 50)),
            _ => panic!("rgba"),
        }
        assert_eq!(p.skipped, 49);
        assert!(p.next(now).is_none(), "nothing changed since");
    }

    #[test]
    fn updates_go_straight_out_while_the_webview_keeps_up() {
        let mut p = FramePump::new(true);
        let now = Instant::now();
        p.apply(vec![vec![solid(0, 0, 4, 4, 1)]]);
        assert!(p.next(now).is_some());
        p.apply(vec![vec![solid(4, 4, 4, 4, 2)]]);
        assert!(p.next(now).is_some(), "a second message may be on the way");
        p.apply(vec![vec![solid(8, 8, 4, 4, 3)]]);
        assert!(p.next(now).is_none(), "a third waits");
        p.taken();
        let (rects, _) = p.next(now).unwrap();
        assert_eq!(rects[0].rect, Rect::new(8, 8, 4, 4));
    }

    #[test]
    fn jpeg_tiles_stay_jpeg_when_the_webview_decodes_them() {
        let mut p = FramePump::new(true);
        p.apply(vec![vec![jpeg(0, 0, 16, 16)]]);
        let (rects, _) = p.next(Instant::now()).unwrap();
        assert!(matches!(rects[0].payload, RectPayload::Jpeg(_)));
    }

    #[test]
    fn covered_tiles_are_dropped_before_anyone_decodes_them() {
        let mut p = FramePump::new(false);
        busy(&mut p);
        // A tile that would not even decode, painted over by a later one.
        p.apply(vec![vec![jpeg(0, 0, 16, 16)], vec![solid(0, 0, 16, 16, 7)]]);
        assert_eq!(p.skipped, 1);
        p.taken();
        let (rects, _) = p.next(Instant::now()).unwrap();
        assert_eq!(rects.len(), 1);
        assert!(matches!(rects[0].payload, RectPayload::Rgba(_)));
    }

    #[test]
    fn nothing_before_a_copy_rect_is_dropped_because_the_copy_reads_it() {
        let mut p = FramePump::new(true);
        busy(&mut p);
        p.apply(vec![
            vec![solid(0, 0, 10, 10, 4)],
            vec![copy(10, 10, 10, 10)],
            vec![solid(0, 0, 10, 10, 8)],
        ]);
        assert_eq!(p.skipped, 0);
        p.taken();
        let (rects, damage) = p.next(Instant::now()).unwrap();
        assert_eq!(rects.len(), 3, "in the order they came");
        assert!(matches!(rects[1].payload, RectPayload::CopyRect { .. }));
        assert_eq!(damage, Rect::new(0, 0, 20, 20));
    }

    #[test]
    fn video_frames_are_never_dropped() {
        let mut p = FramePump::new(true);
        busy(&mut p);
        let video = || DecodedRect {
            rect: Rect::new(0, 0, 16, 16),
            payload: RectPayload::H264 {
                data: vec![0, 0, 0, 1],
                flags: 0,
                context_id: 0,
                reset: false,
                keyframe: false,
            },
        };
        p.apply(vec![
            vec![video()],
            vec![video()],
            vec![solid(0, 0, 16, 16, 1)],
        ]);
        assert_eq!(p.skipped, 0);
    }

    #[test]
    fn a_message_never_taken_does_not_stop_the_picture() {
        let mut p = FramePump::new(true);
        let t0 = Instant::now();
        p.in_flight = MAX_IN_FLIGHT;
        p.last_sent = Some(t0);
        p.apply(vec![vec![solid(0, 0, 8, 8, 2)]]);
        assert!(p.next(t0 + Duration::from_millis(100)).is_none());
        assert!(p.next(t0 + TAKEN_TIMEOUT).is_some());
    }

    #[test]
    fn a_resize_drops_what_was_meant_for_the_old_screen() {
        let mut p = FramePump::new(true);
        busy(&mut p);
        p.apply(vec![vec![solid(0, 0, 8, 8, 2)]]);
        p.resize();
        assert!(!p.has_pending());
    }
}
