//! Binary IPC framing between the shell and the webview renderer.
//!
//! The byte-exact contract lives in `docs/FRAME_FORMAT.md`; keep the two
//! in sync. **Everything multi-byte is little-endian**, the JS side reads
//! with `DataView(... littleEndian = true)`.
//!
//! ## msg_type = 1, framebuffer update
//!
//! ```text
//! header (12 bytes):
//!   [u8 msg_type=1][u8 reserved=0][u16 rect_count]
//!   [u16 damage_x][u16 damage_y][u16 damage_w][u16 damage_h]
//! per rect:
//!   [u16 x][u16 y][u16 w][u16 h][u8 format][u8 reserved=0]
//!   [u32 payload_len][payload...]
//! format: 0 = RGBA raw (w*h*4 bytes)
//!         1 = JPEG (complete image)
//!         2 = CopyRect (payload = [u16 src_x][u16 src_y])
//!         3 = H.264 (payload = [u32 flags][u32 context_id][u32 ctx_flags]
//!                              [Annex-B data])
//!             flags, verbatim from the server: bit0 ResetContext,
//!                         bit1 ResetAllContexts
//!             context_id- decoder context slot (0..64), keyed by rect geometry
//!             ctx_flags, bit0 = rebuild the decoder for this context first,
//!                         bit1 = the data contains an IDR (can start a decoder)
//!             The Annex-B data may be empty: that is a control message
//!             (apply the flags, decode nothing).
//! ```
//!
//! ## msg_type = 2, cursor shape
//!
//! ```text
//!   [u8 msg_type=2][u8 reserved=0][u16 w][u16 h]
//!   [u16 hotspot_x][u16 hotspot_y][w*h*4 bytes RGBA]
//! ```
//!
//! ## msg_type = 3, PTY bytes
//!
//! Raw terminal output, remote to webview. Unlike a framebuffer rect this
//! has no natural record boundary of its own: a shell can emit one byte or
//! sixty-four kilobytes in a single read, so the header exists only to say
//! how many payload bytes follow. Kept binary end to end (see `ssh.rs` for
//! why the older base64-in-JSON path still exists for the ordinary case);
//! this channel exists for the fast-scrolling case, where base64's 33%
//! inflation, JSON string escaping, and a `serde_json::Value` allocation
//! per chunk actually show up.
//!
//! ```text
//!   [u8 msg_type=3][u8 stream][u16 reserved=0][u32 len][payload...]
//! stream: 0 = normal output, 1 = terminal reset (see
//!   crates/ssh-core/src/modes.rs: the bytes that undo whatever DEC private
//!   modes, alternate screen, etc. a dead session left on. Distinct from
//!   output so the webview can apply it even mid-escape-sequence without
//!   it being mistaken for something the remote program actually printed.)
//! ```
//! The header is 8 bytes (not 6) so `payload` starts on a 4-byte boundary
//! even though nothing in `len`'s own encoding requires it, matching the
//! rect and cursor headers above.
//!
//! ## Input events (JS -> Rust, `send_input` raw body)
//!
//! ```text
//! kind 0 pointer:      [u8 0][u16 x][u16 y][u16 button_mask]        (7 bytes)
//! kind 1 key:          [u8 1][u8 down][u32 keysym][u32 keycode]     (10 bytes)
//! kind 2 release-all:  [u8 2]                                        (1 byte)
//! kind 3 terminal input: [u8 3][u32 len][payload...]      (5 + len bytes)
//! kind 4 terminal resize: [u8 4][u16 cols][u16 rows]                (5 bytes)
//! ```

#![forbid(unsafe_code)]

use bytes::Bytes;
use remote_core::{ClientCommand, CursorShape, DecodedRect, Rect, RectPayload};

pub const MSG_FRAME: u8 = 1;
pub const MSG_CURSOR: u8 = 2;
pub const MSG_PTY: u8 = 3;

pub const FMT_RGBA: u8 = 0;
pub const FMT_JPEG: u8 = 1;
pub const FMT_COPY_RECT: u8 = 2;
pub const FMT_H264: u8 = 3;

/// `msg_type = 3` `stream` value: ordinary bytes read from the PTY.
pub const PTY_STREAM_OUTPUT: u8 = 0;
/// `msg_type = 3` `stream` value: a synthesized terminal-reset sequence, not
/// remote output. See the module-level doc comment above and
/// `crates/ssh-core/src/modes.rs`.
pub const PTY_STREAM_RESET: u8 = 1;

const FRAME_HEADER_LEN: usize = 12;
const RECT_HEADER_LEN: usize = 14;
/// `[u32 flags][u32 context_id][u32 ctx_flags]` ahead of the Annex-B data.
const H264_PREFIX_LEN: usize = 12;
const PTY_HEADER_LEN: usize = 8;

/// `ctx_flags` bit 0: the webview must rebuild this context's `VideoDecoder`.
pub const H264_CTX_RESET: u32 = 1 << 0;
/// `ctx_flags` bit 1: the payload contains an IDR access unit.
pub const H264_CTX_KEYFRAME: u32 = 1 << 1;

/// Largest single terminal-input payload we will decode.
///
/// 64 KiB is generous for a paste (a whole source file, easily) while
/// keeping a hostile or buggy webview from making the shell allocate an
/// unbounded amount of memory off one `send_input` call: without a cap, a
/// `len` field is just a promise the sender can lie about arbitrarily far.
const MAX_TERMINAL_INPUT_LEN: usize = 64 * 1024;

/// Bytes one rect costs in an encoded framebuffer message, header included.
///
/// Shared with [`encode_frame`] so the accumulator in
/// `commands/session.rs` measures a pending update with the same ruler the
/// encoder later bills it at. A second, independently written size estimate
/// is how a byte budget quietly stops matching the thing it is budgeting.
pub fn encoded_rect_len(rect: &DecodedRect) -> usize {
    RECT_HEADER_LEN
        + match &rect.payload {
            RectPayload::Rgba(b) => b.len(),
            RectPayload::Jpeg(b) => b.len(),
            RectPayload::CopyRect { .. } => 4,
            RectPayload::H264 { data, .. } => H264_PREFIX_LEN + data.len(),
        }
}

/// Decode every JPEG rect to RGBA before the update crosses into the webview.
///
/// Measured with `DVV_TRACE_PROTOCOL=1` on a 1920x1080 Windows server at the
/// Low preset: a 136-rect full-screen update of JPEG tiles took the webview
/// 89 to 116 ms from `frame_rx` to `frame_applied`, all of it on the main
/// thread inside `createImageBitmap`, and a keydown posted during that window
/// waited 63 ms just to be seen by JavaScript. The same screen as RGBA took
/// 2 to 3 ms to apply and 6 ms more to cross the IPC. zune-jpeg does the
/// decode here in a fraction of that, on the event forwarding task rather
/// than the protocol loop, so neither the wire nor the next keystroke waits
/// on it. The agent mirror, fed from the same rects, gets pixels it can use
/// without a decoder of its own.
///
/// A JPEG whose dimensions do not match its rect, or that does not decode, is
/// passed through untouched: the webview's decoder stays as the fallback, and
/// the wire format still carries `FMT_JPEG` for exactly that case.
pub fn decode_jpeg_rects(rects: Vec<DecodedRect>) -> Vec<DecodedRect> {
    rects
        .into_iter()
        .map(|r| match &r.payload {
            RectPayload::Jpeg(data) => {
                match remote_video_decode::decode_jpeg_rgba(data, r.rect.width, r.rect.height) {
                    Ok((w, h, rgba))
                        if w == u32::from(r.rect.width) && h == u32::from(r.rect.height) =>
                    {
                        DecodedRect {
                            rect: r.rect,
                            payload: RectPayload::Rgba(rgba),
                        }
                    }
                    Ok((w, h, _)) => {
                        tracing::debug!(
                            w,
                            h,
                            rect_w = r.rect.width,
                            rect_h = r.rect.height,
                            "jpeg rect size differs from its rect; leaving it to the webview"
                        );
                        r
                    }
                    Err(e) => {
                        tracing::debug!(
                            "jpeg rect did not decode natively ({e}); leaving it to the webview"
                        );
                        r
                    }
                }
            }
            _ => r,
        })
        .collect()
}

/// Encode one coalesced framebuffer update (msg_type = 1).
pub fn encode_frame(rects: &[DecodedRect], damage: &Rect) -> Vec<u8> {
    let payload_total: usize = rects.iter().map(encoded_rect_len).sum();

    let mut out = Vec::with_capacity(FRAME_HEADER_LEN + payload_total);
    out.push(MSG_FRAME);
    out.push(0); // reserved
    out.extend_from_slice(&(rects.len() as u16).to_le_bytes());
    out.extend_from_slice(&damage.x.to_le_bytes());
    out.extend_from_slice(&damage.y.to_le_bytes());
    out.extend_from_slice(&damage.width.to_le_bytes());
    out.extend_from_slice(&damage.height.to_le_bytes());

    for r in rects {
        out.extend_from_slice(&r.rect.x.to_le_bytes());
        out.extend_from_slice(&r.rect.y.to_le_bytes());
        out.extend_from_slice(&r.rect.width.to_le_bytes());
        out.extend_from_slice(&r.rect.height.to_le_bytes());
        match &r.payload {
            RectPayload::Rgba(bytes) => {
                out.push(FMT_RGBA);
                out.push(0);
                out.extend_from_slice(&(bytes.len() as u32).to_le_bytes());
                out.extend_from_slice(bytes);
            }
            RectPayload::Jpeg(bytes) => {
                out.push(FMT_JPEG);
                out.push(0);
                out.extend_from_slice(&(bytes.len() as u32).to_le_bytes());
                out.extend_from_slice(bytes);
            }
            RectPayload::CopyRect { src_x, src_y } => {
                out.push(FMT_COPY_RECT);
                out.push(0);
                out.extend_from_slice(&4u32.to_le_bytes());
                out.extend_from_slice(&src_x.to_le_bytes());
                out.extend_from_slice(&src_y.to_le_bytes());
            }
            RectPayload::H264 {
                data,
                flags,
                context_id,
                reset,
                keyframe,
            } => {
                out.push(FMT_H264);
                out.push(0);
                out.extend_from_slice(&((data.len() + H264_PREFIX_LEN) as u32).to_le_bytes());
                out.extend_from_slice(&flags.to_le_bytes());
                out.extend_from_slice(&context_id.to_le_bytes());
                let ctx_flags = (u32::from(*reset) * H264_CTX_RESET)
                    | (u32::from(*keyframe) * H264_CTX_KEYFRAME);
                out.extend_from_slice(&ctx_flags.to_le_bytes());
                out.extend_from_slice(data);
            }
        }
    }
    out
}

/// Encode a cursor-shape update (msg_type = 2).
pub fn encode_cursor(shape: &CursorShape) -> Vec<u8> {
    let mut out = Vec::with_capacity(10 + shape.pixels.len());
    out.push(MSG_CURSOR);
    out.push(0); // reserved
    out.extend_from_slice(&shape.width.to_le_bytes());
    out.extend_from_slice(&shape.height.to_le_bytes());
    out.extend_from_slice(&shape.hotspot_x.to_le_bytes());
    out.extend_from_slice(&shape.hotspot_y.to_le_bytes());
    out.extend_from_slice(&shape.pixels);
    out
}

/// Encode a chunk of PTY bytes (msg_type = 3). `stream` is
/// [`PTY_STREAM_OUTPUT`] or [`PTY_STREAM_RESET`].
pub fn encode_pty(stream: u8, payload: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(PTY_HEADER_LEN + payload.len());
    out.push(MSG_PTY);
    out.push(stream);
    out.extend_from_slice(&0u16.to_le_bytes()); // reserved
    out.extend_from_slice(&(payload.len() as u32).to_le_bytes());
    out.extend_from_slice(payload);
    out
}

/// Decode a `send_input` body into session commands.
///
/// Rejects the whole body on the first malformed event so a bad frontend
/// can't smuggle partial input through.
pub fn decode_input(body: &[u8]) -> Result<Vec<ClientCommand>, String> {
    let mut commands = Vec::new();
    let mut i = 0usize;
    while i < body.len() {
        match body[i] {
            0 => {
                // pointer: [u16 x][u16 y][u16 button_mask]
                if body.len() < i + 7 {
                    return Err("truncated pointer event".into());
                }
                let x = u16::from_le_bytes([body[i + 1], body[i + 2]]);
                let y = u16::from_le_bytes([body[i + 3], body[i + 4]]);
                let button_mask = u16::from_le_bytes([body[i + 5], body[i + 6]]);
                commands.push(ClientCommand::Pointer { x, y, button_mask });
                i += 7;
            }
            1 => {
                // key: [u8 down][u32 keysym][u32 keycode]
                if body.len() < i + 10 {
                    return Err("truncated key event".into());
                }
                let down = body[i + 1] != 0;
                let keysym =
                    u32::from_le_bytes([body[i + 2], body[i + 3], body[i + 4], body[i + 5]]);
                let keycode =
                    u32::from_le_bytes([body[i + 6], body[i + 7], body[i + 8], body[i + 9]]);
                commands.push(ClientCommand::Key {
                    keysym,
                    keycode: if keycode == 0 { None } else { Some(keycode) },
                    down,
                });
                i += 10;
            }
            2 => {
                commands.push(ClientCommand::ReleaseAllKeys);
                i += 1;
            }
            3 => {
                // terminal input: [u32 len][payload...]
                if body.len() < i + 5 {
                    return Err("truncated terminal input length".into());
                }
                let len = u32::from_le_bytes([body[i + 1], body[i + 2], body[i + 3], body[i + 4]])
                    as usize;
                // Checked before touching `body` again: a caller that lies
                // about `len` must not get the chance to make us slice past
                // the end of the buffer, and must not get an unbounded
                // allocation even if the body happens to be that long.
                if len > MAX_TERMINAL_INPUT_LEN {
                    return Err(format!(
                        "terminal input payload too large: {len} bytes (max {MAX_TERMINAL_INPUT_LEN})"
                    ));
                }
                let payload_start = i + 5;
                if body.len() < payload_start + len {
                    return Err("truncated terminal input payload".into());
                }
                let payload = &body[payload_start..payload_start + len];
                commands.push(ClientCommand::TerminalInput(Bytes::copy_from_slice(
                    payload,
                )));
                i = payload_start + len;
            }
            4 => {
                // terminal resize: [u16 cols][u16 rows]
                if body.len() < i + 5 {
                    return Err("truncated terminal resize event".into());
                }
                let cols = u16::from_le_bytes([body[i + 1], body[i + 2]]);
                let rows = u16::from_le_bytes([body[i + 3], body[i + 4]]);
                commands.push(ClientCommand::ResizeTerminal { cols, rows });
                i += 5;
            }
            other => return Err(format!("unknown input event kind: {other}")),
        }
    }
    Ok(commands)
}
