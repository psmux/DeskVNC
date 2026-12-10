//! Changed rectangles as a capture backend reports them, made fit for the
//! screen that is sent. Kept apart from any one backend so it is tested on
//! every platform.
// Only Desktop Duplication reports changes so far.
#![cfg_attr(not(windows), allow(dead_code))]
use boundary_session::Rect;

/// More rectangles than this are sent as the one box around them all. Desktop
/// Duplication can report hundreds of tiny ones for a page of text, and each
/// costs a copy from the GPU and a JPEG header, while the box around them is
/// usually not much larger than their sum.
const MAX_RECTS: usize = 64;

/// Clip rectangles to a `width` by `height` screen, drop empty ones, and fold
/// them into one when there are too many to be worth keeping apart.
pub(crate) fn tidy(rects: impl IntoIterator<Item = Rect>, width: u32, height: u32) -> Vec<Rect> {
    let mut out: Vec<Rect> = rects
        .into_iter()
        .filter_map(|r| {
            let x = r.x.min(width);
            let y = r.y.min(height);
            let right = r.x.saturating_add(r.width).min(width);
            let bottom = r.y.saturating_add(r.height).min(height);
            (right > x && bottom > y).then_some(Rect {
                x,
                y,
                width: right - x,
                height: bottom - y,
            })
        })
        .collect();
    if out.len() > MAX_RECTS {
        out = vec![bounds(&out)];
    }
    out
}

/// The box around all of `rects`, which must not be empty.
fn bounds(rects: &[Rect]) -> Rect {
    let x = rects.iter().map(|r| r.x).min().unwrap_or(0);
    let y = rects.iter().map(|r| r.y).min().unwrap_or(0);
    let right = rects.iter().map(|r| r.x + r.width).max().unwrap_or(0);
    let bottom = rects.iter().map(|r| r.y + r.height).max().unwrap_or(0);
    Rect {
        x,
        y,
        width: right - x,
        height: bottom - y,
    }
}

/// A rectangle of a `from` sized screen, in the pixels of the same screen
/// shrunk to `to`. It is widened by a pixel each way, since a shrunk pixel
/// blends its neighbours and one just outside a change can change too.
pub(crate) fn scale(rect: Rect, from: (u32, u32), to: (u32, u32)) -> Rect {
    let sx = to.0 as f64 / from.0.max(1) as f64;
    let sy = to.1 as f64 / from.1.max(1) as f64;
    let x = ((rect.x as f64 * sx).floor() as u32).saturating_sub(1);
    let y = ((rect.y as f64 * sy).floor() as u32).saturating_sub(1);
    let right = (((rect.x + rect.width) as f64 * sx).ceil() as u32 + 1).min(to.0);
    let bottom = (((rect.y + rect.height) as f64 * sy).ceil() as u32 + 1).min(to.1);
    Rect {
        x,
        y,
        width: right.saturating_sub(x),
        height: bottom.saturating_sub(y),
    }
}

/// The side of the cells changes are checked in, the tile size the session
/// counts motion in.
pub(crate) const CELL: u32 = 64;

/// Copy the parts `damage` of a BGRA picture `src`, `pitch` bytes a row,
/// into the RGBA picture `dst`, `width` pixels a row, and say which of them
/// really changed: the 64 pixel cells, clipped to each rectangle, where a
/// pixel differs from what `dst` held before.
///
/// Desktop Duplication reports a window as drawn whenever its program
/// presents it, whether or not anything in it changed. DeskVNC Support's own
/// window redraws itself on a timer, and on a laptop where it covered half
/// the screen every redraw was taken for motion: two in a row started
/// video, the whole screen went as a blurred picture and then sharp again,
/// once a second and ten times a second while a helper was connected, which
/// the helper saw as flicker. Not one pixel had changed in any of them.
pub(crate) fn copy_changed(
    src: &[u8],
    pitch: usize,
    dst: &mut [u8],
    width: usize,
    damage: &[Rect],
) -> Vec<Rect> {
    copy_changed_from(src, pitch, (0, 0), dst, width, damage)
}

/// [`copy_changed`] from a picture of only part of the screen, whose top
/// left pixel is the screen's pixel at `origin`, as X11 reads the box
/// around what was damaged.
pub(crate) fn copy_changed_from(
    src: &[u8],
    pitch: usize,
    origin: (u32, u32),
    dst: &mut [u8],
    width: usize,
    damage: &[Rect],
) -> Vec<Rect> {
    let mut out: Vec<Rect> = Vec::new();
    let mut row = [0u8; CELL as usize * 4];
    for r in damage.iter().filter(|r| r.width > 0 && r.height > 0) {
        let (right, bottom) = (r.x + r.width, r.y + r.height);
        let (c0, c1) = (r.x / CELL, (right - 1) / CELL);
        let mut marks = vec![false; (c1 - c0 + 1) as usize];
        // Cells already found changed in the band above, as runs of
        // columns, so that a change taller than a cell stays one rectangle.
        let mut above: Vec<(u32, u32, usize)> = Vec::new();
        let mut band = r.y;
        while band < bottom {
            let end = ((band / CELL + 1) * CELL).min(bottom);
            marks.fill(false);
            for y in band..end {
                let line = (y - origin.1) as usize * pitch;
                let out_line = y as usize * width * 4;
                for (i, c) in (c0..=c1).enumerate() {
                    let xa = (c * CELL).max(r.x) as usize;
                    let xb = ((c + 1) * CELL).min(right) as usize;
                    let n = (xb - xa) * 4;
                    let at = line + (xa - origin.0 as usize) * 4;
                    let from = &src[at..at + n];
                    let to = &mut dst[out_line + xa * 4..out_line + xa * 4 + n];
                    bgra_to_rgba(from, &mut row[..n]);
                    if row[..n] != *to {
                        to.copy_from_slice(&row[..n]);
                        marks[i] = true;
                    }
                }
            }
            let mut here = Vec::new();
            let mut i = 0;
            while i < marks.len() {
                if !marks[i] {
                    i += 1;
                    continue;
                }
                let start = i;
                while i < marks.len() && marks[i] {
                    i += 1;
                }
                let xa = ((c0 + start as u32) * CELL).max(r.x);
                let xb = ((c0 + i as u32) * CELL).min(right);
                // The same columns changed in the band above: grow that one.
                match above.iter().find(|(a, b, _)| (*a, *b) == (xa, xb)) {
                    Some(&(_, _, at)) => {
                        out[at].height = end - out[at].y;
                        here.push((xa, xb, at));
                    }
                    None => {
                        out.push(Rect {
                            x: xa,
                            y: band,
                            width: xb - xa,
                            height: end - band,
                        });
                        here.push((xa, xb, out.len() - 1));
                    }
                }
            }
            above = here;
            band = end;
        }
    }
    out
}

/// One row of BGRA pixels as RGBA, opaque. Done a word at a time, which the
/// compiler turns into vector shuffles.
pub(crate) fn bgra_to_rgba(src: &[u8], dst: &mut [u8]) {
    for (s, d) in src
        .as_chunks::<4>()
        .0
        .iter()
        .zip(dst.as_chunks_mut::<4>().0.iter_mut())
    {
        let p = u32::from_le_bytes(*s);
        let q = ((p >> 16) & 0xff) | (p & 0xff00) | ((p & 0xff) << 16) | 0xff00_0000;
        *d = q.to_le_bytes();
    }
}

/// The part of a shrunk screen to draw again for `changed` (in the full
/// screen's pixels), and the part of the full screen it is drawn from, for
/// a scaler that can draw part of its output. Each edge sits on a step at
/// which both sizes land on whole pixels, so the part is sampled exactly
/// where the whole screen would be; and the part reaches `margin` shrunk
/// pixels past the change, so its edges, where the filter has nothing
/// beyond to read, are never what is kept. `None` when the sizes meet on no
/// small step, or the part would be most of the screen anyway.
pub(crate) fn scaled_region(
    changed: &[Rect],
    from: (u32, u32),
    to: (u32, u32),
    margin: u32,
) -> Option<(Rect, Rect)> {
    if changed.is_empty() || to.0 == 0 || to.1 == 0 {
        return None;
    }
    // The change shrunk as it is copied out, which takes in the pixels
    // its blend reaches.
    let shrunk = scale(bounds(changed), from, to);
    let axis = |lo: u32, len: u32, from: u32, to: u32| -> Option<(u32, u32, u32, u32)> {
        let g = gcd(from, to);
        let (step_to, step_from) = (to / g, from / g);
        if step_to > 16 {
            return None;
        }
        let hi = (lo + len + margin)
            .min(to)
            .next_multiple_of(step_to)
            .min(to);
        let lo = lo.saturating_sub(margin) / step_to * step_to;
        Some((
            lo / step_to * step_from,
            (hi - lo) / step_to * step_from,
            lo,
            hi - lo,
        ))
    };
    let (sx, sw, dx, dw) = axis(shrunk.x, shrunk.width, from.0, to.0)?;
    let (sy, sh, dy, dh) = axis(shrunk.y, shrunk.height, from.1, to.1)?;
    // Past half the screen the whole of it costs about the same.
    if (dw as u64 * dh as u64) * 2 > to.0 as u64 * to.1 as u64 {
        return None;
    }
    Some((
        Rect {
            x: sx,
            y: sy,
            width: sw,
            height: sh,
        },
        Rect {
            x: dx,
            y: dy,
            width: dw,
            height: dh,
        },
    ))
}

fn gcd(a: u32, b: u32) -> u32 {
    if b == 0 { a.max(1) } else { gcd(b, a % b) }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rect(x: u32, y: u32, width: u32, height: u32) -> Rect {
        Rect {
            x,
            y,
            width,
            height,
        }
    }

    #[test]
    fn tidy_clips_and_drops_empty() {
        let out = tidy(
            [
                rect(10, 10, 100, 100),
                rect(90, 90, 50, 50),
                rect(200, 0, 5, 5),
            ],
            100,
            100,
        );
        assert_eq!(out, vec![rect(10, 10, 90, 90), rect(90, 90, 10, 10)]);
    }

    #[test]
    fn tidy_folds_many_into_one() {
        let many = (0..100).map(|i| rect(i * 2, i, 1, 1));
        assert_eq!(tidy(many, 1000, 1000), vec![rect(0, 0, 199, 100)]);
    }

    #[test]
    fn scale_widens_and_clamps() {
        // A 4K screen shown at 1920 by 1080: half size.
        let r = scale(rect(100, 100, 10, 10), (3840, 2160), (1920, 1080));
        assert_eq!(r, rect(49, 49, 7, 7));
        let edge = scale(rect(3830, 2150, 10, 10), (3840, 2160), (1920, 1080));
        assert_eq!(edge.x + edge.width, 1920);
        assert_eq!(edge.y + edge.height, 1080);
        let corner = scale(rect(0, 0, 1, 1), (3840, 2160), (1920, 1080));
        assert_eq!((corner.x, corner.y), (0, 0));
    }

    /// A BGRA picture of `w` by `h`, padded to `pitch`, from a function of
    /// the pixel.
    fn bgra(w: usize, h: usize, pitch: usize, f: impl Fn(usize, usize) -> u8) -> Vec<u8> {
        let mut out = vec![0; pitch * h];
        for y in 0..h {
            for x in 0..w {
                let v = f(x, y);
                out[y * pitch + x * 4..y * pitch + x * 4 + 4].copy_from_slice(&[
                    v,
                    v / 2,
                    v / 3,
                    0,
                ]);
            }
        }
        out
    }

    #[test]
    fn a_window_drawn_again_unchanged_is_no_change() {
        let (w, h, pitch) = (300, 200, 1216);
        let src = bgra(w, h, pitch, |x, y| (x * 7 + y * 3) as u8);
        let mut dst = vec![0; w * h * 4];
        let window = [rect(20, 10, 250, 170)];
        // The first copy fills a picture that held nothing: all of it.
        let first = copy_changed(&src, pitch, &mut dst, w, &window);
        let area: u32 = first.iter().map(|r| r.width * r.height).sum();
        assert_eq!(area, 250 * 170);
        // Presented again with the same pixels: nothing.
        assert!(copy_changed(&src, pitch, &mut dst, w, &window).is_empty());
    }

    #[test]
    fn only_the_cells_that_changed_are_said_to() {
        let (w, h, pitch) = (300, 200, 1200);
        let before = bgra(w, h, pitch, |x, y| (x + y) as u8);
        let mut dst = vec![0; w * h * 4];
        copy_changed(&before, pitch, &mut dst, w, &[rect(0, 0, 300, 200)]);
        // One pixel at 130,70, and a column of change from 10,5 to 12,150.
        let after = bgra(w, h, pitch, |x, y| {
            if (x, y) == (130, 70) || ((10..12).contains(&x) && (5..150).contains(&y)) {
                0xEE
            } else {
                (x + y) as u8
            }
        });
        let changed = copy_changed(&after, pitch, &mut dst, w, &[rect(0, 0, 300, 200)]);
        assert_eq!(changed, vec![rect(0, 0, 64, 192), rect(128, 64, 64, 64)]);
        // What was copied is the new picture.
        let mut want = vec![0; w * h * 4];
        copy_changed(&after, pitch, &mut want, w, &[rect(0, 0, 300, 200)]);
        assert_eq!(dst, want);
        // Cells are clipped to the rectangle reported.
        let again = bgra(
            w,
            h,
            pitch,
            |x, y| if (x, y) == (131, 71) { 1 } else { 0xEE },
        );
        let mut base = vec![0; w * h * 4];
        copy_changed(
            &bgra(w, h, pitch, |_, _| 0xEE),
            pitch,
            &mut base,
            w,
            &[rect(0, 0, 300, 200)],
        );
        assert_eq!(
            copy_changed(&again, pitch, &mut base, w, &[rect(130, 70, 5, 5)]),
            vec![rect(130, 70, 5, 5)]
        );
    }

    /// X11 reads only the box around what was damaged; the cells found are
    /// still in the screen's own coordinates.
    #[test]
    fn a_part_read_on_its_own_lands_where_it_belongs() {
        let (w, h) = (300, 200);
        let mut dst = vec![0; w * h * 4];
        let screen = |x: usize, y: usize| if (x, y) == (150, 90) { 9 } else { 1 };
        let full = bgra(w, h, w * 4, screen);
        copy_changed(&full, w * 4, &mut dst, w, &[rect(0, 0, 300, 200)]);
        // The box from 100,50 that is 80 by 60, as the X server sends it,
        // after the pixel at 150,90 changed again.
        let part = bgra(80, 60, 80 * 4, |x, y| {
            if (x + 100, y + 50) == (150, 90) { 7 } else { 1 }
        });
        let damaged = [rect(100, 50, 80, 60)];
        let changed = copy_changed_from(&part, 80 * 4, (100, 50), &mut dst, w, &damaged);
        assert_eq!(changed, vec![rect(128, 64, 52, 46)]);
        assert_eq!(dst[(90 * w + 150) * 4], 7 / 3);
        // Damaged again with the same pixels: nothing.
        assert!(copy_changed_from(&part, 80 * 4, (100, 50), &mut dst, w, &damaged).is_empty());
    }

    #[test]
    fn bgra_becomes_opaque_rgba() {
        let src = [1, 2, 3, 0, 10, 20, 30, 40];
        let mut dst = [0; 8];
        bgra_to_rgba(&src, &mut dst);
        assert_eq!(dst, [3, 2, 1, 255, 30, 20, 10, 255]);
    }

    /// A caret on a 2880 by 1800 screen sent at 1920 by 1200: a small part
    /// around it, on the 3 to 2 step, sampled where the whole screen is.
    #[test]
    fn a_small_change_scales_only_its_part() {
        let caret = Rect {
            x: 1001,
            y: 700,
            width: 3,
            height: 40,
        };
        let (src, dst) = scaled_region(&[caret], (2880, 1800), (1920, 1200), 8).unwrap();
        // On the step: even shrunk pixels, and three source pixels for two.
        assert_eq!(
            (dst.x % 2, dst.y % 2, dst.width % 2, dst.height % 2),
            (0, 0, 0, 0)
        );
        assert_eq!(src.x * 2, dst.x * 3);
        assert_eq!(src.width * 2, dst.width * 3);
        assert_eq!(src.y * 2, dst.y * 3);
        assert_eq!(src.height * 2, dst.height * 3);
        // The change, shrunk, is inside with the margin to spare.
        let shrunk = scale(caret, (2880, 1800), (1920, 1200));
        assert!(dst.x + 8 <= shrunk.x && shrunk.x + shrunk.width + 8 <= dst.x + dst.width);
        assert!(dst.y + 8 <= shrunk.y && shrunk.y + shrunk.height + 8 <= dst.y + dst.height);
        assert!(dst.width * dst.height < 40 * 60, "{dst:?}");
    }

    /// At the screen's edge the part stops at the edge.
    #[test]
    fn a_change_in_a_corner_stays_on_the_screen() {
        let corner = Rect {
            x: 2870,
            y: 1790,
            width: 10,
            height: 10,
        };
        let (src, dst) = scaled_region(&[corner], (2880, 1800), (1920, 1200), 8).unwrap();
        assert_eq!((dst.x + dst.width, dst.y + dst.height), (1920, 1200));
        assert_eq!((src.x + src.width, src.y + src.height), (2880, 1800));
    }

    /// A large change, or sizes that meet on no small step, are left to
    /// the whole screen.
    #[test]
    fn large_or_awkward_changes_scale_the_whole_screen() {
        let half = Rect {
            x: 0,
            y: 0,
            width: 2880,
            height: 1000,
        };
        assert!(scaled_region(&[half], (2880, 1800), (1920, 1200), 8).is_none());
        let small = Rect {
            x: 10,
            y: 10,
            width: 4,
            height: 4,
        };
        assert!(scaled_region(&[small], (2879, 1800), (1920, 1200), 8).is_none());
        assert!(scaled_region(&[], (2880, 1800), (1920, 1200), 8).is_none());
    }
}
