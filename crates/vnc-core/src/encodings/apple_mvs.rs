//! RFB framing and rectangle translation for Apple Adaptive (1011).

use std::time::{Duration, Instant};

use remote_video_decode::apple_mvs::{Decoder, MvsPatch, MvsRect, MAX_MVS_BODY};
use tokio::io::{AsyncRead, AsyncReadExt};

use super::{derr, read_exact_vec};
use crate::error::Result;
use crate::types::{DecodedRect, Rect, RectPayload};

const NAME: &str = "apple-mvs";

pub(super) async fn decode<R: AsyncRead + Unpin>(
    reader: &mut R,
    (width, height): (u16, u16),
    rect: Rect,
    state: &mut Option<Decoder>,
) -> Result<(Vec<DecodedRect>, Duration)> {
    let len = reader.read_u32().await? as usize;
    if len == 0 || len > MAX_MVS_BODY {
        return Err(derr(NAME, format!("invalid payload length {len}")));
    }
    let body = read_exact_vec(reader, len, NAME).await?;
    let decoder = state.get_or_insert_with(Decoder::new);
    decoder
        .resize(width, height)
        .map_err(|error| derr(NAME, error.to_string()))?;
    let area = MvsRect {
        x: rect.x,
        y: rect.y,
        width: rect.width,
        height: rect.height,
    };
    let started = Instant::now();
    let patches = decoder
        .decode(area, &body)
        .map_err(|error| derr(NAME, error.to_string()))?;
    let decode_time = started.elapsed();
    let rectangles = patches
        .into_iter()
        .map(|patch| {
            let (area, payload) = match patch {
                MvsPatch::Rgba { area, pixels } => (area, RectPayload::Rgba(pixels)),
                MvsPatch::Copy { area, x, y } => {
                    (area, RectPayload::CopyRect { src_x: x, src_y: y })
                }
            };
            DecodedRect {
                rect: Rect::new(area.x, area.y, area.width, area.height),
                payload,
            }
        })
        .collect();
    Ok((rectangles, decode_time))
}
