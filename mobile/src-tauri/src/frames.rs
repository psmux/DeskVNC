//! What the phone sends its webview: the newest pixels, never a backlog.
//!
//! Every update used to cross into the webview as it came, JPEG tiles turned
//! to RGBA first. Against a TigerVNC desktop on a fast link that was 150 to
//! 300 MB of pixels a second for a terminal scrolling full screen, and a
//! phone's webview takes each message through a fetch of its own. It fell
//! behind, Tauri kept every message it had not fetched yet, and the picture
//! on the phone ran further and further behind the computer.
//!
//! So the pixels land here first, in a copy of the remote screen, and only
//! the parts that changed go out, as one message, when the webview has taken
//! the ones before it (it says so with `session_frames_taken`). Updates that
//! arrive in between only change the copy. Tiles a later tile paints over
//! are never decoded at all. A slow phone then shows fewer, newer pictures
//! instead of every old one in turn, which is what a native viewer that
//! draws its framebuffer when it can does too.
//!
//! H.264 cannot be kept in the copy, the webview decodes it. The first H.264
//! rect turns the pump into a pass through for the rest of the session, with
//! whatever was waiting sent ahead of it, so the order on screen holds.

use std::time::{Duration, Instant};

use vnc_core::{DecodedRect, Rect, RectPayload};

/// Messages the webview may have on the way before more wait for it. Two, so
/// the next one is ready the moment the webview finishes the last.
pub const MAX_IN_FLIGHT: u32 = 2;

/// A message the webview never took (a page reloaded, a fetch lost) must not
/// stop the picture for good. After this long without word, start counting
/// again.
pub const TAKEN_TIMEOUT: Duration = Duration::from_millis(1500);

/// Past this many separate changed regions, they are kept as tiles instead.
const MAX_DIRTY: usize = 32;

/// Tile edge, in pixels, once the changes are kept as tiles. A box around
/// scattered changes would resend the whole screen; tiles resend only the
/// parts that changed, rounded out to this.
const TILE: u16 = 32;

pub struct FramePump {
    width: u16,
    height: u16,
    /// The remote screen, RGBA, `width * height * 4` bytes.
    screen: Vec<u8>,
    /// Changed since the last message, no rect inside another.
    dirty: Vec<Rect>,
    /// Changed tiles, once there were too many regions to list.
    tiles: Option<Vec<bool>>,
    in_flight: u32,
    last_sent: Option<Instant>,
    /// H.264 seen: every update goes straight through.
    passthrough: bool,
    /// Tiles never decoded because a later one covered them.
    pub skipped: u64,
}

impl Default for FramePump {
    fn default() -> Self {
        Self::new()
    }
}

impl FramePump {
    pub fn new() -> Self {
        Self {
            width: 0,
            height: 0,
            screen: Vec::new(),
            dirty: Vec::new(),
            tiles: None,
            in_flight: 0,
            last_sent: None,
            passthrough: false,
            skipped: 0,
        }
    }

    /// The remote screen changed size. What was waiting addressed the old
    /// one, so it goes; the server repaints the new screen whole.
    pub fn resize(&mut self, width: u16, height: u16) {
        self.width = width;
        self.height = height;
        self.screen = vec![0; usize::from(width) * usize::from(height) * 4];
        self.dirty.clear();
        self.tiles = None;
    }

    pub fn is_passthrough(&self) -> bool {
        self.passthrough
    }

    /// Take a run of updates that arrived together, oldest first.
    ///
    /// Returns what has to go to the webview now, in order, when the pump is
    /// a pass through: the changed regions as they stand, then the updates.
    pub fn apply(&mut self, updates: Vec<Vec<DecodedRect>>) -> Vec<Vec<DecodedRect>> {
        if self.passthrough {
            return updates;
        }
        if let Some(first) = updates.iter().position(|u| {
            u.iter()
                .any(|r| matches!(r.payload, RectPayload::H264 { .. }))
        }) {
            let mut updates = updates;
            let rest = updates.split_off(first);
            self.apply(updates);
            self.passthrough = true;
            let mut out = Vec::new();
            if let Some(waiting) = self.take_dirty() {
                out.push(waiting);
            }
            out.extend(rest);
            return out;
        }
        let keep = covered_later(&updates);
        for (update, keep) in updates.into_iter().zip(keep) {
            let kept: Vec<DecodedRect> = update
                .into_iter()
                .zip(keep)
                .filter_map(|(r, k)| {
                    if !k {
                        self.skipped += 1;
                    }
                    k.then_some(r)
                })
                .collect();
            for r in crate::framing::decode_jpeg_rects(kept) {
                self.paint(r);
            }
        }
        Vec::new()
    }

    fn paint(&mut self, r: DecodedRect) {
        let Some(rect) = self.clip(r.rect) else { return };
        let stride = usize::from(self.width) * 4;
        match r.payload {
            RectPayload::Rgba(px) => {
                let src_stride = usize::from(r.rect.width) * 4;
                if px.len() < src_stride * usize::from(r.rect.height) {
                    return;
                }
                let row = usize::from(rect.width) * 4;
                for y in 0..usize::from(rect.height) {
                    let s = y * src_stride;
                    let d = (usize::from(rect.y) + y) * stride + usize::from(rect.x) * 4;
                    self.screen[d..d + row].copy_from_slice(&px[s..s + row]);
                }
                self.mark(rect);
            }
            RectPayload::CopyRect { src_x, src_y } => {
                let Some(src) = self.clip(Rect::new(src_x, src_y, rect.width, rect.height))
                else {
                    return;
                };
                let w = usize::from(src.width.min(rect.width)) * 4;
                let h = usize::from(src.height.min(rect.height));
                let rows: Box<dyn Iterator<Item = usize>> = if rect.y > src.y {
                    Box::new((0..h).rev())
                } else {
                    Box::new(0..h)
                };
                for y in rows {
                    let s = (usize::from(src.y) + y) * stride + usize::from(src.x) * 4;
                    let d = (usize::from(rect.y) + y) * stride + usize::from(rect.x) * 4;
                    self.screen.copy_within(s..s + w, d);
                }
                self.mark(rect);
            }
            // A JPEG that would not decode, or H.264 (never here, see apply):
            // nothing to paint.
            RectPayload::Jpeg(_) | RectPayload::H264 { .. } => {}
        }
    }

    fn clip(&self, r: Rect) -> Option<Rect> {
        if r.x >= self.width || r.y >= self.height || r.width == 0 || r.height == 0 {
            return None;
        }
        let w = r.width.min(self.width - r.x);
        let h = r.height.min(self.height - r.y);
        Some(Rect::new(r.x, r.y, w, h))
    }

    fn tile_cols(&self) -> usize {
        usize::from(self.width).div_ceil(usize::from(TILE))
    }

    fn tile_rows(&self) -> usize {
        usize::from(self.height).div_ceil(usize::from(TILE))
    }

    fn mark(&mut self, r: Rect) {
        if self.tiles.is_some() {
            self.mark_tiles(r);
            return;
        }
        if self.dirty.iter().any(|d| contains(d, &r)) {
            return;
        }
        self.dirty.retain(|d| !contains(&r, d));
        self.dirty.push(r);
        if self.dirty.len() > MAX_DIRTY {
            self.tiles = Some(vec![false; self.tile_cols() * self.tile_rows()]);
            for d in std::mem::take(&mut self.dirty) {
                self.mark_tiles(d);
            }
        }
    }

    fn mark_tiles(&mut self, r: Rect) {
        let cols = self.tile_cols();
        let t = usize::from(TILE);
        let (x0, y0) = (usize::from(r.x) / t, usize::from(r.y) / t);
        let x1 = (usize::from(r.x) + usize::from(r.width)).div_ceil(t);
        let y1 = (usize::from(r.y) + usize::from(r.height)).div_ceil(t);
        if let Some(tiles) = self.tiles.as_mut() {
            for ty in y0..y1 {
                for tx in x0..x1 {
                    if let Some(cell) = tiles.get_mut(ty * cols + tx) {
                        *cell = true;
                    }
                }
            }
        }
    }

    /// The changed tiles as rects: runs along each row of tiles, and a run
    /// carried down while the rows below repeat it exactly.
    fn tile_rects(&self, tiles: &[bool]) -> Vec<Rect> {
        let (cols, rows) = (self.tile_cols(), self.tile_rows());
        let t = usize::from(TILE);
        let mut open: Vec<(usize, usize, usize, usize)> = Vec::new();
        let mut out = Vec::new();
        for ty in 0..rows {
            let mut runs = Vec::new();
            let mut tx = 0;
            while tx < cols {
                if tiles[ty * cols + tx] {
                    let start = tx;
                    while tx < cols && tiles[ty * cols + tx] {
                        tx += 1;
                    }
                    runs.push((start, tx));
                } else {
                    tx += 1;
                }
            }
            let mut next = Vec::new();
            for (a, b, top, _) in open.drain(..) {
                if let Some(i) = runs.iter().position(|&(ra, rb)| ra == a && rb == b) {
                    runs.remove(i);
                    next.push((a, b, top, ty + 1));
                } else {
                    out.push((a, b, top, ty));
                }
            }
            for (a, b) in runs {
                next.push((a, b, ty, ty + 1));
            }
            open = next;
        }
        out.extend(open.into_iter().map(|(a, b, top, _)| (a, b, top, rows)));
        out.into_iter()
            .filter_map(|(a, b, top, bottom)| {
                let x = a * t;
                let y = top * t;
                let w = (b * t).min(usize::from(self.width)) - x;
                let h = (bottom * t).min(usize::from(self.height)) - y;
                (w > 0 && h > 0).then(|| Rect::new(x as u16, y as u16, w as u16, h as u16))
            })
            .collect()
    }

    /// The webview took a message.
    pub fn taken(&mut self) {
        self.in_flight = self.in_flight.saturating_sub(1);
    }

    /// Whether a message may go now.
    pub fn may_send(&mut self, now: Instant) -> bool {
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

    pub fn has_dirty(&self) -> bool {
        !self.dirty.is_empty() || self.tiles.is_some()
    }

    /// The next message, when there is something to send and room for it.
    pub fn next(&mut self, now: Instant) -> Option<(Vec<DecodedRect>, Rect)> {
        if self.passthrough || !self.has_dirty() || !self.may_send(now) {
            return None;
        }
        let rects = self.take_dirty()?;
        let damage = rects
            .iter()
            .map(|r| r.rect)
            .reduce(|a, b| union(&a, &b))
            .unwrap_or(Rect::new(0, 0, 0, 0));
        self.sent(now);
        Some((rects, damage))
    }

    /// Count a message the caller sent itself.
    pub fn sent(&mut self, now: Instant) {
        self.in_flight += 1;
        self.last_sent = Some(now);
    }

    fn take_dirty(&mut self) -> Option<Vec<DecodedRect>> {
        let regions = match self.tiles.take() {
            Some(tiles) => self.tile_rects(&tiles),
            None => std::mem::take(&mut self.dirty),
        };
        if regions.is_empty() {
            return None;
        }
        let stride = usize::from(self.width) * 4;
        let rects = regions
            .into_iter()
            .map(|r| {
                let row = usize::from(r.width) * 4;
                let mut px = Vec::with_capacity(row * usize::from(r.height));
                for y in 0..usize::from(r.height) {
                    let s = (usize::from(r.y) + y) * stride + usize::from(r.x) * 4;
                    px.extend_from_slice(&self.screen[s..s + row]);
                }
                DecodedRect {
                    rect: r,
                    payload: RectPayload::Rgba(px),
                }
            })
            .collect();
        Some(rects)
    }
}

/// For each rect of each update, whether it is worth decoding: false when a
/// later rect paints over all of it. A CopyRect reads what is under it, so
/// nothing before one is dropped.
fn covered_later(updates: &[Vec<DecodedRect>]) -> Vec<Vec<bool>> {
    let mut keep: Vec<Vec<bool>> = updates.iter().map(|u| vec![true; u.len()]).collect();
    let mut covers: Vec<Rect> = Vec::new();
    'scan: for (u, update) in updates.iter().enumerate().rev() {
        for (i, r) in update.iter().enumerate().rev() {
            match r.payload {
                RectPayload::CopyRect { .. } | RectPayload::H264 { .. } => break 'scan,
                RectPayload::Rgba(_) | RectPayload::Jpeg(_) => {
                    if covers.iter().any(|c| contains(c, &r.rect)) {
                        keep[u][i] = false;
                    } else {
                        covers.push(r.rect);
                    }
                }
            }
        }
    }
    keep
}

fn contains(outer: &Rect, inner: &Rect) -> bool {
    inner.x >= outer.x
        && inner.y >= outer.y
        && u32::from(inner.x) + u32::from(inner.width) <= u32::from(outer.x) + u32::from(outer.width)
        && u32::from(inner.y) + u32::from(inner.height) <= u32::from(outer.y) + u32::from(outer.height)
}

fn union(a: &Rect, b: &Rect) -> Rect {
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

    fn pixel(p: &FramePump, x: usize, y: usize) -> u8 {
        p.screen[(y * usize::from(p.width) + x) * 4]
    }

    #[test]
    fn a_burst_of_updates_becomes_one_message_with_the_newest_pixels() {
        let mut p = FramePump::new();
        p.resize(64, 64);
        let now = Instant::now();
        // The webview already has two messages it has not taken.
        p.sent(now);
        p.sent(now);
        for v in 1..=50u8 {
            p.apply(vec![vec![solid(0, 0, 64, 64, v)]]);
            assert!(p.next(now).is_none(), "nothing goes while the webview is busy");
        }
        p.taken();
        let (rects, damage) = p.next(now).expect("one message once it took one");
        assert_eq!(rects.len(), 1);
        assert_eq!(damage, Rect::new(0, 0, 64, 64));
        match &rects[0].payload {
            RectPayload::Rgba(px) => assert!(px.iter().all(|&b| b == 50)),
            _ => panic!("rgba"),
        }
        assert!(p.next(now).is_none(), "nothing changed since");
    }

    #[test]
    fn only_the_changed_region_is_sent() {
        let mut p = FramePump::new();
        p.resize(100, 100);
        let now = Instant::now();
        p.apply(vec![vec![solid(10, 20, 5, 6, 9)]]);
        let (rects, _) = p.next(now).unwrap();
        assert_eq!(rects.len(), 1);
        assert_eq!(rects[0].rect, Rect::new(10, 20, 5, 6));
        match &rects[0].payload {
            RectPayload::Rgba(px) => assert_eq!(px.len(), 5 * 6 * 4),
            _ => panic!("rgba"),
        }
    }

    #[test]
    fn tiles_a_later_tile_covers_are_never_decoded() {
        let mut p = FramePump::new();
        p.resize(32, 32);
        let bad = DecodedRect {
            rect: Rect::new(0, 0, 16, 16),
            payload: RectPayload::Jpeg(vec![0xff, 0xd8, 0, 1, 2]),
        };
        p.apply(vec![vec![bad], vec![solid(0, 0, 16, 16, 7)]]);
        assert_eq!(p.skipped, 1);
        assert_eq!(pixel(&p, 3, 3), 7);
    }

    #[test]
    fn copy_rect_moves_pixels_inside_the_copy_even_when_overlapping() {
        let mut p = FramePump::new();
        p.resize(10, 10);
        // Rows 0..5 hold their row number, then scroll them down by 2.
        let mut px = Vec::new();
        for y in 0..5u8 {
            px.extend(std::iter::repeat_n(y + 1, 10 * 4));
        }
        p.apply(vec![vec![
            DecodedRect {
                rect: Rect::new(0, 0, 10, 5),
                payload: RectPayload::Rgba(px),
            },
            DecodedRect {
                rect: Rect::new(0, 2, 10, 5),
                payload: RectPayload::CopyRect { src_x: 0, src_y: 0 },
            },
        ]]);
        let rows: Vec<u8> = (0..7).map(|y| pixel(&p, 4, y)).collect();
        assert_eq!(rows, vec![1, 2, 1, 2, 3, 4, 5]);
    }

    #[test]
    fn rects_before_a_copy_rect_are_kept_because_the_copy_reads_them() {
        let mut p = FramePump::new();
        p.resize(20, 20);
        p.apply(vec![
            vec![solid(0, 0, 10, 10, 4)],
            vec![DecodedRect {
                rect: Rect::new(10, 10, 10, 10),
                payload: RectPayload::CopyRect { src_x: 0, src_y: 0 },
            }],
            vec![solid(0, 0, 10, 10, 8)],
        ]);
        assert_eq!(p.skipped, 0);
        assert_eq!(pixel(&p, 15, 15), 4);
        assert_eq!(pixel(&p, 5, 5), 8);
    }

    #[test]
    fn h264_turns_the_pump_into_a_pass_through_after_what_was_waiting() {
        let mut p = FramePump::new();
        p.resize(16, 16);
        let video = DecodedRect {
            rect: Rect::new(0, 0, 16, 16),
            payload: RectPayload::H264 {
                data: vec![0, 0, 0, 1],
                flags: 0,
                context_id: 0,
                reset: true,
                keyframe: true,
            },
        };
        let out = p.apply(vec![vec![solid(0, 0, 4, 4, 1)], vec![video]]);
        assert!(p.is_passthrough());
        assert_eq!(out.len(), 2, "the waiting pixels, then the video update");
        assert!(matches!(out[0][0].payload, RectPayload::Rgba(_)));
        assert!(matches!(out[1][0].payload, RectPayload::H264 { .. }));
        let later = p.apply(vec![vec![solid(0, 0, 2, 2, 3)]]);
        assert_eq!(later.len(), 1, "and everything after goes straight through");
    }

    #[test]
    fn a_message_never_taken_does_not_stop_the_picture() {
        let mut p = FramePump::new();
        p.resize(8, 8);
        let t0 = Instant::now();
        p.sent(t0);
        p.sent(t0);
        p.apply(vec![vec![solid(0, 0, 8, 8, 2)]]);
        assert!(p.next(t0 + Duration::from_millis(100)).is_none());
        assert!(p.next(t0 + TAKEN_TIMEOUT).is_some());
    }

    #[test]
    fn many_scattered_changes_send_their_tiles_not_the_whole_screen() {
        let mut p = FramePump::new();
        p.resize(640, 640);
        // Forty small changes down the diagonal.
        let rects = (0..40u16).map(|i| solid(i * 16, i * 16, 2, 2, 1)).collect();
        p.apply(vec![rects]);
        let (out, _) = p.next(Instant::now()).unwrap();
        let area: usize = out
            .iter()
            .map(|r| usize::from(r.rect.width) * usize::from(r.rect.height))
            .sum();
        // Twenty diagonal tiles of 32 by 32, far from the 640 by 640 box.
        assert_eq!(area, 20 * 32 * 32);
        for r in &out {
            match &r.payload {
                RectPayload::Rgba(px) => {
                    assert_eq!(px.len(), usize::from(r.rect.width) * usize::from(r.rect.height) * 4)
                }
                _ => panic!("rgba"),
            }
        }
    }

    #[test]
    fn a_full_width_band_of_tiles_goes_as_one_rect() {
        let mut p = FramePump::new();
        p.resize(100, 100);
        let rects = (0..40u16).map(|i| solid((i % 10) * 10, 30 + (i / 10) * 5, 3, 3, 1)).collect();
        p.apply(vec![rects]);
        let (out, _) = p.next(Instant::now()).unwrap();
        // Rows 30 to 48 touch tile rows 0 and 1, and columns 0 to 93 touch
        // tile columns 0 to 2, the same run in both rows.
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].rect, Rect::new(0, 0, 96, 64));
        assert!(p.next(Instant::now()).is_none());
    }

    #[test]
    fn rects_past_the_edge_are_clipped_not_a_panic() {
        let mut p = FramePump::new();
        p.resize(10, 10);
        p.apply(vec![vec![solid(8, 8, 5, 5, 6)]]);
        assert_eq!(pixel(&p, 9, 9), 6);
        let (out, _) = p.next(Instant::now()).unwrap();
        assert_eq!(out[0].rect, Rect::new(8, 8, 2, 2));
    }
}
