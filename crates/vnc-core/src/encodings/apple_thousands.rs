//! Apple Thousands (1002). Independently of the negotiated RFB pixel format,
//! the inflated rows carry big-endian RGB555 words.

use flate2::{Decompress, FlushDecompress, Status};
use tokio::io::{AsyncRead, AsyncReadExt};

use super::{derr, read_exact_vec};
use crate::error::Result;
use crate::types::{Rect, RectPayload};

const NAME: &str = "apple-thousands";

pub(super) async fn decode<R: AsyncRead + Unpin>(
    reader: &mut R,
    rect: Rect,
    stream: &mut Decompress,
) -> Result<RectPayload> {
    let len = reader.read_u32().await? as usize;
    let compressed = read_exact_vec(reader, len, NAME).await?;
    let expected = rect.area() * 2;
    let mut words = vec![0; expected + 1];
    let (before_in, before_out) = (stream.total_in(), stream.total_out());
    let status = stream
        .decompress(&compressed, &mut words, FlushDecompress::Sync)
        .map_err(|error| derr(NAME, error.to_string()))?;
    if stream.total_in() - before_in != len as u64
        || stream.total_out() - before_out != expected as u64
        || len == 0
    {
        return Err(derr(
            NAME,
            format!("expected exactly {expected} inflated bytes"),
        ));
    }
    // Keep the window for flushed rectangles. A finished zlib member starts
    // a new stream at the next rectangle.
    if status == Status::StreamEnd {
        stream.reset(true);
    }

    let mut rgba = Vec::with_capacity(rect.area() * 4);
    let expand = |five: u8| (five << 3) | (five >> 2);
    for pair in words[..expected].chunks_exact(2) {
        let word = u16::from_be_bytes([pair[0], pair[1]]);
        rgba.extend_from_slice(&[
            expand(((word >> 10) & 31) as u8),
            expand(((word >> 5) & 31) as u8),
            expand((word & 31) as u8),
            255,
        ]);
    }
    Ok(RectPayload::Rgba(rgba))
}
