//! What the app in the tray and the SYSTEM copy in the same session say to
//! each other over their pipe while the screen is on the secure desktop
//! (see `secure.rs`). Plain bytes, little endian, one request and one reply
//! at a time. Kept apart from the pipe so it can be tested anywhere.
//!
//! Request: a kind byte, then for [`Request::Input`] a length and the event
//! as JSON, and for [`Request::InputAlways`] the display and whether the
//! secure desktop may be typed on before them. Reply: a kind byte, then for
//! a picture its size, the number of rectangles and each rectangle followed
//! by its RGBA rows; for a failure a length and the words.
use anyhow::{Result, bail, ensure};
use boundary_session::{Frame, Input, Rect};
use std::io::{Read, Write};

/// The largest screen side either end accepts.
const MAX_SIDE: u32 = 8192;
/// The most rectangles in one picture.
const MAX_RECTS: u32 = 4096;
/// The longest event or reason, in bytes.
const MAX_TEXT: u32 = 64 * 1024;

const CAPTURE: u8 = 1;
const CAPTURE_WHOLE: u8 = 2;
const INPUT: u8 = 3;
const RELEASE: u8 = 4;
/// Added in 0.38: input typed wherever the input desktop and the foreground
/// are. A SYSTEM copy from before it does not know the kind and drops the
/// pipe, which the app in the tray takes as "use [`Request::Input`]".
const INPUT_ALWAYS: u8 = 5;

const NOTHING: u8 = 0;
const PICTURE: u8 = 1;
const NORMAL: u8 = 2;
const FAILED: u8 = 3;
const DONE: u8 = 4;

#[derive(Debug)]
pub enum Request {
    /// The screen if it changed: only what changed when `whole` is false
    /// and the asker holds the last picture, otherwise all of it.
    Capture {
        whole: bool,
    },
    /// Type this only where the asker's own input would be dropped: on the
    /// secure desktop, or while a window above the asker has the foreground.
    /// Otherwise [`Reply::Normal`].
    Input(Input),
    /// Type this on whatever desktop has the input, whatever window is in
    /// front. What a helper allowed every window gets: nothing on the
    /// computer is out of its reach, and nothing races a foreground check.
    /// A pointer position is across `display`, the one the helper sees.
    /// With `secure` false nothing is typed while the secure desktop has
    /// the input, even if it took it a moment ago.
    InputAlways {
        display: u32,
        secure: bool,
        input: Input,
    },
    /// Let go of every key and button held down.
    Release,
}

#[derive(Debug, PartialEq)]
pub enum Reply {
    /// The screen did not change.
    Nothing,
    /// A picture `width` by `height`, of which these parts changed, each
    /// with its pixels.
    Picture {
        width: u32,
        height: u32,
        parts: Vec<(Rect, Vec<u8>)>,
    },
    /// The input desktop is the person's own again, which the app in the
    /// tray captures itself. Nothing is captured or typed here then.
    Normal,
    Failed(String),
    Done,
}

fn put_u32(out: &mut Vec<u8>, value: u32) {
    out.extend_from_slice(&value.to_le_bytes());
}
fn get_u32(r: &mut impl Read) -> Result<u32> {
    let mut bytes = [0u8; 4];
    r.read_exact(&mut bytes)?;
    Ok(u32::from_le_bytes(bytes))
}
fn get_u8(r: &mut impl Read) -> Result<u8> {
    let mut byte = [0u8; 1];
    r.read_exact(&mut byte)?;
    Ok(byte[0])
}
fn get_text(r: &mut impl Read) -> Result<Vec<u8>> {
    let len = get_u32(r)?;
    ensure!(len <= MAX_TEXT, "Too long");
    let mut bytes = vec![0u8; len as usize];
    r.read_exact(&mut bytes)?;
    Ok(bytes)
}

impl Request {
    pub fn write(&self, w: &mut impl Write) -> Result<()> {
        let mut out = Vec::new();
        match self {
            Request::Capture { whole: false } => out.push(CAPTURE),
            Request::Capture { whole: true } => out.push(CAPTURE_WHOLE),
            Request::Input(input) => {
                let json = serde_json::to_vec(input)?;
                ensure!(json.len() as u32 <= MAX_TEXT, "Too long");
                out.push(INPUT);
                put_u32(&mut out, json.len() as u32);
                out.extend_from_slice(&json);
            }
            Request::InputAlways {
                display,
                secure,
                input,
            } => {
                let json = serde_json::to_vec(input)?;
                ensure!(json.len() as u32 <= MAX_TEXT, "Too long");
                out.push(INPUT_ALWAYS);
                put_u32(&mut out, *display);
                out.push(u8::from(*secure));
                put_u32(&mut out, json.len() as u32);
                out.extend_from_slice(&json);
            }
            Request::Release => out.push(RELEASE),
        }
        w.write_all(&out)?;
        w.flush()?;
        Ok(())
    }
    pub fn read(r: &mut impl Read) -> Result<Self> {
        Ok(match get_u8(r)? {
            CAPTURE => Request::Capture { whole: false },
            CAPTURE_WHOLE => Request::Capture { whole: true },
            INPUT => {
                let input: Input = serde_json::from_slice(&get_text(r)?)?;
                input.validate()?;
                Request::Input(input)
            }
            INPUT_ALWAYS => {
                let display = get_u32(r)?;
                let secure = get_u8(r)? != 0;
                let input: Input = serde_json::from_slice(&get_text(r)?)?;
                input.validate()?;
                Request::InputAlways {
                    display,
                    secure,
                    input,
                }
            }
            RELEASE => Request::Release,
            other => bail!("Unknown request {other}"),
        })
    }
}

impl Reply {
    /// The whole of `frame`.
    pub fn whole(frame: &Frame) -> Self {
        Reply::Picture {
            width: frame.width,
            height: frame.height,
            parts: vec![(
                Rect {
                    x: 0,
                    y: 0,
                    width: frame.width,
                    height: frame.height,
                },
                frame.rgba.clone(),
            )],
        }
    }
    /// The parts of `frame` inside `rects`, or the whole of it when they
    /// cover most of it anyway.
    pub fn parts(frame: &Frame, rects: &[Rect]) -> Self {
        let area: u64 = rects.iter().map(|r| r.width as u64 * r.height as u64).sum();
        if area * 2 > frame.width as u64 * frame.height as u64 {
            return Self::whole(frame);
        }
        let parts = rects
            .iter()
            .filter(|r| inside(r, frame.width, frame.height))
            .map(|r| (*r, cut(frame, r)))
            .collect();
        Reply::Picture {
            width: frame.width,
            height: frame.height,
            parts,
        }
    }
    pub fn write(&self, w: &mut impl Write) -> Result<()> {
        match self {
            Reply::Nothing => w.write_all(&[NOTHING])?,
            Reply::Normal => w.write_all(&[NORMAL])?,
            Reply::Done => w.write_all(&[DONE])?,
            Reply::Failed(reason) => {
                let mut end = reason.len().min(MAX_TEXT as usize);
                while !reason.is_char_boundary(end) {
                    end -= 1;
                }
                let mut out = vec![FAILED];
                put_u32(&mut out, end as u32);
                out.extend_from_slice(&reason.as_bytes()[..end]);
                w.write_all(&out)?;
            }
            Reply::Picture {
                width,
                height,
                parts,
            } => {
                let mut head = vec![PICTURE];
                put_u32(&mut head, *width);
                put_u32(&mut head, *height);
                put_u32(&mut head, parts.len() as u32);
                w.write_all(&head)?;
                for (rect, pixels) in parts {
                    let mut rhead = Vec::with_capacity(16);
                    for v in [rect.x, rect.y, rect.width, rect.height] {
                        put_u32(&mut rhead, v);
                    }
                    w.write_all(&rhead)?;
                    w.write_all(pixels)?;
                }
            }
        }
        w.flush()?;
        Ok(())
    }
    pub fn read(r: &mut impl Read) -> Result<Self> {
        Ok(match get_u8(r)? {
            NOTHING => Reply::Nothing,
            NORMAL => Reply::Normal,
            DONE => Reply::Done,
            FAILED => Reply::Failed(String::from_utf8_lossy(&get_text(r)?).into_owned()),
            PICTURE => {
                let (width, height) = (get_u32(r)?, get_u32(r)?);
                ensure!(
                    (1..=MAX_SIDE).contains(&width) && (1..=MAX_SIDE).contains(&height),
                    "Bad picture size {width}x{height}"
                );
                let count = get_u32(r)?;
                ensure!(count <= MAX_RECTS, "Too many parts");
                let mut parts = Vec::with_capacity(count as usize);
                let mut total = 0u64;
                for _ in 0..count {
                    let rect = Rect {
                        x: get_u32(r)?,
                        y: get_u32(r)?,
                        width: get_u32(r)?,
                        height: get_u32(r)?,
                    };
                    ensure!(inside(&rect, width, height), "A part outside the picture");
                    let bytes = rect.width as u64 * rect.height as u64 * 4;
                    total += bytes;
                    ensure!(
                        total <= width as u64 * height as u64 * 4 * 2,
                        "Too many pixels"
                    );
                    let mut pixels = vec![0u8; bytes as usize];
                    r.read_exact(&mut pixels)?;
                    parts.push((rect, pixels));
                }
                Reply::Picture {
                    width,
                    height,
                    parts,
                }
            }
            other => bail!("Unknown reply {other}"),
        })
    }
}

fn inside(r: &Rect, width: u32, height: u32) -> bool {
    r.width > 0
        && r.height > 0
        && r.x.checked_add(r.width).is_some_and(|right| right <= width)
        && r.y
            .checked_add(r.height)
            .is_some_and(|bottom| bottom <= height)
}

/// The pixels of `frame` inside `r`, row after row.
fn cut(frame: &Frame, r: &Rect) -> Vec<u8> {
    let stride = frame.width as usize * 4;
    let (x, w) = (r.x as usize * 4, r.width as usize * 4);
    let mut out = Vec::with_capacity(w * r.height as usize);
    for y in r.y as usize..(r.y + r.height) as usize {
        out.extend_from_slice(&frame.rgba[y * stride + x..y * stride + x + w]);
    }
    out
}

/// Draw a picture's parts onto `base`, the last picture, which a picture of
/// another size replaces. Fails, leaving nothing half drawn that matters,
/// when a picture of a new size does not cover all of it.
pub fn apply(
    base: &mut Option<Frame>,
    width: u32,
    height: u32,
    parts: Vec<(Rect, Vec<u8>)>,
) -> Result<Vec<Rect>> {
    let fits = base
        .as_ref()
        .is_some_and(|b| b.width == width && b.height == height);
    if !fits {
        let whole = parts.len() == 1
            && parts[0].0
                == Rect {
                    x: 0,
                    y: 0,
                    width,
                    height,
                };
        ensure!(whole, "A part of a picture this side has not seen whole");
    }
    let frame = base.get_or_insert_with(|| Frame {
        width,
        height,
        rgba: Vec::new(),
    });
    if !fits {
        frame.width = width;
        frame.height = height;
        frame.rgba = vec![0; width as usize * height as usize * 4];
    }
    let stride = width as usize * 4;
    let mut rects = Vec::with_capacity(parts.len());
    for (r, pixels) in parts {
        let w = r.width as usize * 4;
        ensure!(
            pixels.len() == w * r.height as usize,
            "A part of the wrong size"
        );
        for (row, y) in (r.y as usize..(r.y + r.height) as usize).enumerate() {
            let at = y * stride + r.x as usize * 4;
            frame.rgba[at..at + w].copy_from_slice(&pixels[row * w..row * w + w]);
        }
        rects.push(r);
    }
    Ok(rects)
}

/// Whether `frame` is black all over, as a picture captured before the
/// desktop just switched to was drawn. Looks at a grid of 64 by 48 pixels.
pub fn black(frame: &Frame) -> bool {
    let (w, h) = (frame.width as usize, frame.height as usize);
    if w == 0 || h == 0 || frame.rgba.len() < w * h * 4 {
        return false;
    }
    (0..48u32).all(|gy| {
        (0..64u32).all(|gx| {
            let x = (gx * frame.width / 64 + frame.width / 128).min(frame.width - 1);
            let y = (gy * frame.height / 48 + frame.height / 96).min(frame.height - 1);
            let i = ((y * frame.width + x) * 4) as usize;
            frame.rgba[i..i + 3].iter().all(|&c| c < 8)
        })
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use boundary_session::Key;

    fn frame(width: u32, height: u32, fill: u8) -> Frame {
        Frame {
            width,
            height,
            rgba: vec![fill; (width * height * 4) as usize],
        }
    }

    fn round(reply: &Reply) -> Reply {
        let mut bytes = Vec::new();
        reply.write(&mut bytes).unwrap();
        Reply::read(&mut bytes.as_slice()).unwrap()
    }

    #[test]
    fn requests_go_both_ways() {
        for request in [
            Request::Capture { whole: false },
            Request::Capture { whole: true },
            Request::Release,
            Request::Input(Input::Key {
                key: Key::Escape,
                down: true,
            }),
            Request::InputAlways {
                display: 65537,
                secure: true,
                input: Input::Key {
                    key: Key::Delete,
                    down: true,
                },
            },
        ] {
            let mut bytes = Vec::new();
            request.write(&mut bytes).unwrap();
            let back = Request::read(&mut bytes.as_slice()).unwrap();
            assert_eq!(format!("{back:?}"), format!("{request:?}"));
        }
    }

    #[test]
    fn refuses_input_the_session_would_refuse() {
        for kind in [INPUT, INPUT_ALWAYS] {
            let mut bytes = vec![kind];
            if kind == INPUT_ALWAYS {
                bytes.extend_from_slice(&1u32.to_le_bytes());
                bytes.push(1);
            }
            let json = br#"{"Move":{"x":2.0,"y":0.5}}"#;
            bytes.extend_from_slice(&(json.len() as u32).to_le_bytes());
            bytes.extend_from_slice(json);
            assert!(Request::read(&mut bytes.as_slice()).is_err());
        }
    }

    #[test]
    fn a_whole_picture_then_a_part_patches_the_last() {
        let mut first = frame(8, 4, 10);
        first.rgba[0] = 99;
        let mut base = None;
        let Reply::Picture {
            width,
            height,
            parts,
        } = round(&Reply::whole(&first))
        else {
            panic!("not a picture");
        };
        let rects = apply(&mut base, width, height, parts).unwrap();
        assert_eq!(base.as_ref(), Some(&first));
        assert_eq!(rects.len(), 1);
        // Two pixels change; only they travel.
        let mut second = first.clone();
        let changed = Rect {
            x: 3,
            y: 2,
            width: 2,
            height: 1,
        };
        for i in [(2 * 8 + 3) * 4, (2 * 8 + 4) * 4] {
            second.rgba[i] = 200;
        }
        let reply = round(&Reply::parts(&second, &[changed]));
        let Reply::Picture {
            width,
            height,
            parts,
        } = reply
        else {
            panic!("not a picture");
        };
        assert_eq!(parts.len(), 1);
        assert_eq!(parts[0].1.len(), 2 * 4);
        assert_eq!(
            apply(&mut base, width, height, parts).unwrap(),
            vec![changed]
        );
        assert_eq!(base.as_ref(), Some(&second));
    }

    #[test]
    fn a_part_of_an_unseen_picture_is_refused() {
        let mut base = None;
        let part = Rect {
            x: 0,
            y: 0,
            width: 2,
            height: 2,
        };
        assert!(apply(&mut base, 8, 4, vec![(part, vec![0; 16])]).is_err());
        // Nor of a picture of another size than the one held.
        let mut base = Some(frame(4, 4, 0));
        assert!(apply(&mut base, 8, 4, vec![(part, vec![0; 16])]).is_err());
    }

    #[test]
    fn mostly_changed_goes_whole() {
        let f = frame(4, 4, 1);
        let most = Rect {
            x: 0,
            y: 0,
            width: 4,
            height: 3,
        };
        let Reply::Picture { parts, .. } = Reply::parts(&f, &[most]) else {
            panic!("not a picture");
        };
        assert_eq!(parts[0].0.height, 4);
    }

    #[test]
    fn refuses_a_part_outside_the_picture() {
        let mut bytes = vec![PICTURE];
        for v in [4u32, 4, 1, 2, 2, 4, 4] {
            bytes.extend_from_slice(&v.to_le_bytes());
        }
        bytes.extend(vec![0u8; 64]);
        assert!(Reply::read(&mut bytes.as_slice()).is_err());
    }

    #[test]
    fn failures_and_plain_answers_go_both_ways() {
        for reply in [
            Reply::Nothing,
            Reply::Normal,
            Reply::Done,
            Reply::Failed("No desktop".into()),
        ] {
            assert_eq!(round(&reply), reply);
        }
    }

    #[test]
    fn tells_black_from_a_picture() {
        assert!(black(&frame(640, 400, 0)));
        let mut lit = frame(640, 400, 0);
        // One sampled pixel lit is enough.
        let (x, y) = (640 / 128, 400 / 96);
        lit.rgba[((y * 640 + x) * 4) as usize] = 120;
        assert!(!black(&lit));
        assert!(!black(&frame(640, 400, 30)));
    }
}
