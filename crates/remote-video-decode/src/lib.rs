//! Decoding for compressed desktop images and video.
#![forbid(unsafe_code)]

pub mod apple_mvs;
mod h264;
pub mod hevc;
#[cfg(feature = "h264")]
pub use h264::CpuH264Decoder;
pub use h264::{H264AccessUnit, H264Error};

#[derive(Debug, thiserror::Error)]
pub enum JpegError {
    #[error("jpeg decode failed: {0}")]
    Decode(String),
    #[error("jpeg missing image info")]
    MissingInfo,
    #[error("unexpected component count {0}")]
    Components(usize),
}

/// Decode to tightly packed RGBA8. Bound the declared geometry before allocating pixels.
pub fn decode_jpeg_rgba(
    data: &[u8],
    max_width: u16,
    max_height: u16,
) -> Result<(u32, u32, Vec<u8>), JpegError> {
    use zune_jpeg::zune_core::bytestream::ZCursor;
    use zune_jpeg::zune_core::colorspace::ColorSpace;
    use zune_jpeg::zune_core::options::DecoderOptions;
    use zune_jpeg::JpegDecoder;

    let options = DecoderOptions::default()
        .jpeg_set_out_colorspace(ColorSpace::RGBA)
        .set_max_width(usize::from(max_width))
        .set_max_height(usize::from(max_height));
    // zune-jpeg 0.5 reads through `ZByteReaderTrait` rather than a bare slice,
    // so the input is wrapped in a cursor. Still zero-copy over `data`.
    let mut decoder = JpegDecoder::new_with_options(ZCursor::new(data), options);
    let pixels = decoder
        .decode()
        .map_err(|e| JpegError::Decode(format!("{e:?}")))?;
    let info = decoder.info().ok_or(JpegError::MissingInfo)?;
    let (w, h) = (info.width as u32, info.height as u32);
    let n = w as usize * h as usize;
    if n == 0 {
        return Ok((0, 0, Vec::new()));
    }

    // Normalise whatever component count came back to RGBA.
    let comps = pixels.len() / n;
    let rgba = match comps {
        4 => pixels,
        3 => {
            let mut out = vec![255u8; n * 4];
            for i in 0..n {
                out[i * 4..i * 4 + 3].copy_from_slice(&pixels[i * 3..i * 3 + 3]);
            }
            out
        }
        1 => {
            let mut out = vec![255u8; n * 4];
            for i in 0..n {
                let l = pixels[i];
                out[i * 4] = l;
                out[i * 4 + 1] = l;
                out[i * 4 + 2] = l;
            }
            out
        }
        c => {
            return Err(JpegError::Components(c));
        }
    };
    Ok((w, h, rgba))
}
