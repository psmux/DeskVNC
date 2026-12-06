#[cfg(feature = "h264")]
use openh264::{decoder::Decoder, formats::YUVSource};

#[derive(Debug, thiserror::Error)]
pub enum H264Error {
    #[error("invalid or unsupported H.264 access unit")]
    AccessUnit,
    #[error("H.264 picture does not fit the negotiated geometry")]
    Geometry,
    #[error("H.264 decoder failed: {0}")]
    Decode(String),
    #[error("H.264 decoder did not produce the current picture")]
    MissingPicture,
}

/// A checked Annex B access unit for a progressive, low-latency AVC stream.
/// The same input contract can feed CPU decoders and platform video APIs.
pub struct H264AccessUnit<'a> {
    data: &'a [u8],
    size: (u16, u16),
    picture: bool,
    random_access: bool,
}

impl<'a> H264AccessUnit<'a> {
    pub fn parse(data: &'a [u8], size: (u16, u16)) -> Result<Self, H264Error> {
        if !valid_size(size) {
            return Err(H264Error::Geometry);
        }
        if data.is_empty() || data.len() > 8 * 1024 * 1024 {
            return Err(H264Error::AccessUnit);
        }
        let mut starts = data
            .windows(3)
            .enumerate()
            .filter_map(|(i, bytes)| (bytes == [0, 0, 1]).then_some(i))
            .peekable();
        if starts
            .peek()
            .is_none_or(|&i| data[..i].iter().any(|&b| b != 0))
        {
            return Err(H264Error::AccessUnit);
        }
        let (mut sps, mut pps, mut random_access) = (false, false, false);
        let mut picture_kind = None;
        let macroblocks = u32::from(size.0).div_ceil(16) * u32::from(size.1).div_ceil(16);
        let mut nal_count = 0;
        while let Some(start) = starts.next() {
            let end = starts.peek().copied().unwrap_or(data.len());
            let Some((&header, payload)) = data[start + 3..end].split_first() else {
                return Err(H264Error::AccessUnit);
            };
            nal_count += 1;
            if nal_count > 256 || header & 0x80 != 0 {
                return Err(H264Error::AccessUnit);
            }
            match header & 31 {
                kind @ (1 | 5) => {
                    let mut bits = Bits::new(payload.iter().copied().take(32));
                    let first_mb = bits.ue()?;
                    let slice_type = bits.ue()?;
                    // A second picture or reordering would break ordering with CopyRect.
                    if first_mb >= macroblocks || !matches!(slice_type, 0 | 2 | 5 | 7) {
                        return Err(H264Error::AccessUnit);
                    }
                    if first_mb == 0 {
                        if picture_kind.replace(kind).is_some() {
                            return Err(H264Error::AccessUnit);
                        }
                        random_access = kind == 5 && sps && pps;
                    } else if picture_kind != Some(kind) {
                        return Err(H264Error::AccessUnit);
                    }
                }
                7 if picture_kind.is_none() => {
                    if sps_size(payload)? != size {
                        return Err(H264Error::Geometry);
                    }
                    sps = true;
                }
                8 if picture_kind.is_none() => pps = true,
                6 | 9..=12 => {}
                _ => return Err(H264Error::AccessUnit),
            }
        }
        Ok(Self {
            data,
            size,
            picture: picture_kind.is_some(),
            random_access,
        })
    }

    pub fn bytes(&self) -> &'a [u8] {
        self.data
    }

    pub fn size(&self) -> (u16, u16) {
        self.size
    }

    /// True for a picture with an IDR and in-band SPS and PPS before its slices.
    pub fn can_start_decoder(&self) -> bool {
        self.random_access
    }

    pub fn has_picture(&self) -> bool {
        self.picture
    }
}

fn valid_size((width, height): (u16, u16)) -> bool {
    (2..=4096).contains(&width) && (2..=2160).contains(&height) && width % 2 == 0 && height % 2 == 0
}

fn sps_size(payload: &[u8]) -> Result<(u16, u16), H264Error> {
    if payload.len() > 4096 {
        return Err(H264Error::AccessUnit);
    }
    let mut bits = Bits::new(payload.iter().copied());
    let profile = bits.read(8)?;
    bits.read(16)?; // Constraint flags and level.
    if bits.ue()? > 31 {
        return Err(H264Error::AccessUnit);
    }
    match profile {
        66 | 77 => {}
        100 => {
            if bits.ue()? != 1 || bits.ue()? != 0 || bits.ue()? != 0 {
                return Err(H264Error::AccessUnit);
            }
            bits.read(1)?;
            if bits.read(1)? != 0 {
                for index in 0..8 {
                    if bits.read(1)? != 0 {
                        bits.skip_scaling_list(if index < 6 { 16 } else { 64 })?;
                    }
                }
            }
        }
        _ => return Err(H264Error::AccessUnit),
    }
    if bits.ue()? > 12 {
        return Err(H264Error::AccessUnit);
    }
    match bits.ue()? {
        0 => {
            if bits.ue()? > 12 {
                return Err(H264Error::AccessUnit);
            }
        }
        1 => {
            bits.read(1)?;
            bits.ue()?;
            bits.ue()?;
            let offsets = bits.ue()?;
            if offsets > 255 {
                return Err(H264Error::AccessUnit);
            }
            for _ in 0..offsets {
                bits.ue()?;
            }
        }
        2 => {}
        _ => return Err(H264Error::AccessUnit),
    }
    // Bound reference-picture memory independently of the advertised level.
    // Single-tile AVC from macOS uses five references at 3840x2160.
    if bits.ue()? > 5 {
        return Err(H264Error::AccessUnit);
    }
    bits.read(1)?;
    let (width, height) = (bits.ue()?, bits.ue()?);
    if width >= 4096 / 16 || height >= 2160_u32.div_ceil(16) || bits.read(1)? != 1 {
        return Err(H264Error::Geometry);
    }
    let (width, height) = ((width + 1) * 16, (height + 1) * 16);
    bits.read(1)?;
    let (right, bottom) = if bits.read(1)? != 0 {
        let (left, right, top, bottom) = (bits.ue()?, bits.ue()?, bits.ue()?, bits.ue()?);
        if left != 0 || top != 0 || right >= width / 2 || bottom >= height / 2 {
            return Err(H264Error::Geometry);
        }
        (right, bottom)
    } else {
        (0, 0)
    };
    let visible = (width - 2 * right, height - 2 * bottom);
    if visible.0.next_multiple_of(16) != width || visible.1.next_multiple_of(16) != height {
        return Err(H264Error::Geometry);
    }
    Ok((visible.0 as u16, visible.1 as u16))
}

struct Bits<I> {
    bytes: I,
    zeros: u8,
    byte: u8,
    remaining: u8,
}

impl<I: Iterator<Item = u8>> Bits<I> {
    fn new(bytes: I) -> Self {
        Self {
            bytes,
            zeros: 0,
            byte: 0,
            remaining: 0,
        }
    }

    fn read(&mut self, count: u32) -> Result<u32, H264Error> {
        let mut value = 0;
        for _ in 0..count {
            if self.remaining == 0 {
                let mut byte = self.bytes.next().ok_or(H264Error::AccessUnit)?;
                if self.zeros == 2 && byte == 3 {
                    byte = self.bytes.next().ok_or(H264Error::AccessUnit)?;
                    if byte > 3 {
                        return Err(H264Error::AccessUnit);
                    }
                    self.zeros = 0;
                }
                self.zeros = if byte == 0 {
                    (self.zeros + 1).min(2)
                } else {
                    0
                };
                self.byte = byte;
                self.remaining = 8;
            }
            self.remaining -= 1;
            value = (value << 1) | u32::from((self.byte >> self.remaining) & 1);
        }
        Ok(value)
    }

    fn ue(&mut self) -> Result<u32, H264Error> {
        for zeros in 0..31 {
            if self.read(1)? != 0 {
                return Ok((1 << zeros) - 1 + self.read(zeros)?);
            }
        }
        Err(H264Error::AccessUnit)
    }

    fn skip_scaling_list(&mut self, entries: usize) -> Result<(), H264Error> {
        let mut scale = 8i32;
        for _ in 0..entries {
            if scale == 0 {
                break;
            }
            let code = self.ue()?;
            let delta = if code % 2 == 0 {
                -((code / 2) as i32)
            } else {
                code.div_ceil(2) as i32
            };
            scale = (scale + delta).rem_euclid(256);
        }
        Ok(())
    }
}

#[cfg(feature = "h264")]
pub struct CpuH264Decoder {
    decoder: Decoder,
    size: (u16, u16),
    started: bool,
}

#[cfg(feature = "h264")]
impl CpuH264Decoder {
    pub fn new(size: (u16, u16)) -> Result<Self, H264Error> {
        if !valid_size(size) {
            return Err(H264Error::Geometry);
        }
        let decoder = Decoder::new().map_err(|error| H264Error::Decode(error.to_string()))?;
        Ok(Self {
            decoder,
            size,
            started: false,
        })
    }

    /// Decode one checked picture into a reusable, tightly packed RGBA8 buffer.
    /// Before the first independent IDR, return false. Recreate the decoder
    /// after a decode error to discard any partially updated codec state.
    pub fn decode(
        &mut self,
        unit: &H264AccessUnit<'_>,
        rgba: &mut Vec<u8>,
    ) -> Result<bool, H264Error> {
        self.decode_picture(unit, Some(rgba))
    }

    /// Keep prediction references current without converting a superseded picture to RGBA.
    pub fn decode_reference(&mut self, unit: &H264AccessUnit<'_>) -> Result<bool, H264Error> {
        self.decode_picture(unit, None)
    }

    fn decode_picture(
        &mut self,
        unit: &H264AccessUnit<'_>,
        rgba: Option<&mut Vec<u8>>,
    ) -> Result<bool, H264Error> {
        if unit.size() != self.size {
            return Err(H264Error::Geometry);
        }
        if !unit.has_picture() || (!self.started && !unit.can_start_decoder()) {
            return Ok(false);
        }
        let frame = self
            .decoder
            .decode(unit.bytes())
            .map_err(|error| H264Error::Decode(error.to_string()))?
            .ok_or(H264Error::MissingPicture)?;
        let (width, height) = frame.dimensions();
        if (width, height) != (usize::from(self.size.0), usize::from(self.size.1)) {
            return Err(H264Error::Geometry);
        }
        if let Some(output) = rgba {
            output.resize(width * height * 4, 0);
            frame.write_rgba8(output);
        }
        self.started = true;
        Ok(true)
    }
}
