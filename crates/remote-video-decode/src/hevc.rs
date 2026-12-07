use std::fmt;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DecodeError {
    Invalid,
    Unavailable,
    Platform(i32),
}
impl fmt::Display for DecodeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Invalid => f.write_str("invalid HEVC picture or geometry"),
            Self::Unavailable => f.write_str("hardware HEVC 4:4:4 decoder unavailable"),
            Self::Platform(status) => write!(f, "HEVC decoder error {status}"),
        }
    }
}
impl std::error::Error for DecodeError {}

pub struct AccessUnit<'a> {
    size: (u16, u16),
    sets: [&'a [u8]; 3],
    data: &'a [u8],
    idr: bool,
}
impl<'a> AccessUnit<'a> {
    pub fn bytes(&self) -> &[u8] {
        self.data
    }
    pub fn independent(&self) -> bool {
        self.idr && self.sets.iter().all(|s| !s.is_empty())
    }

    pub fn size(&self) -> (u16, u16) {
        self.size
    }
    pub fn parameters(&self) -> [&'a [u8]; 3] {
        self.sets
    }

    pub fn parse(data: &'a [u8], size: (u16, u16)) -> Result<Self, DecodeError> {
        let invalid = DecodeError::Invalid;
        if !(1..=4096).contains(&size.0)
            || !(1..=2160).contains(&size.1)
            || data.len() > 8 * 1024 * 1024
        {
            return Err(invalid);
        }
        let mut tail = data;
        let nals = std::iter::from_fn(|| {
            if tail.is_empty() {
                return None;
            }
            let bytes = std::mem::take(&mut tail);
            Some((|| {
                let (n, rest) = bytes.split_at_checked(4).ok_or(invalid)?;
                let len = u32::from_be_bytes(n.try_into().unwrap()) as usize;
                let (nal, next) = rest.split_at_checked(len).ok_or(invalid)?;
                tail = next;
                Ok(nal)
            })())
        });
        Self::validate(data, size, nals, 3)
    }

    fn validate(
        data: &'a [u8],
        size: (u16, u16),
        nals: impl Iterator<Item = Result<&'a [u8], DecodeError>>,
        chroma: u32,
    ) -> Result<Self, DecodeError> {
        let invalid = DecodeError::Invalid;
        let mut picture = None;
        let mut sets: [&[u8]; 3] = [&[]; 3];
        for (index, nal) in nals.enumerate() {
            let nal = nal?;
            let len = nal.len();
            if index >= 256
                || len < 3
                || nal[0] & 0x81 != 0
                || nal[1] != 1
                || nal[2..].windows(3).any(|p| p == [0, 0, 1])
            {
                return Err(invalid);
            }
            let kind = nal[0] >> 1;
            match kind {
                32..=34 if picture.is_none() && len <= 8192 => {
                    let slot = &mut sets[(kind - 32) as usize];
                    if !slot.is_empty() {
                        return Err(invalid);
                    }
                    if kind == 33 {
                        check_sps(&nal[2..], size, chroma)?;
                    }
                    *slot = nal;
                }
                0..=9 | 16..=21 => {
                    if nal[2] & 0x80 != 0 {
                        if picture.replace(kind).is_some() {
                            return Err(invalid);
                        }
                    } else if picture != Some(kind) {
                        return Err(invalid);
                    }
                }
                35 | 38..=40 => {}
                _ => return Err(invalid),
            }
        }
        let idr = matches!(picture.ok_or(invalid)?, 19 | 20);
        if sets.iter().any(|s| !s.is_empty()) && sets.iter().any(|s| s.is_empty()) {
            return Err(invalid);
        }
        Ok(Self {
            size,
            data,
            sets,
            idr,
        })
    }
}

struct Bits<'a> {
    rbsp: &'a [u8],
    at: usize,
}
impl Bits<'_> {
    fn read(&mut self, n: usize) -> Result<u32, DecodeError> {
        let mut v = 0;
        for _ in 0..n {
            v = (v << 1)
                | u32::from(
                    (self.rbsp.get(self.at / 8).ok_or(DecodeError::Invalid)? >> (7 - self.at % 8))
                        & 1,
                );
            self.at += 1;
        }
        Ok(v)
    }
    fn ue(&mut self) -> Result<u32, DecodeError> {
        for n in 0..31 {
            if self.read(1)? != 0 {
                return Ok((1 << n) - 1 + self.read(n)?);
            }
        }
        Err(DecodeError::Invalid)
    }
}
fn check_sps(nal: &[u8], size: (u16, u16), chroma: u32) -> Result<(), DecodeError> {
    let mut rbsp = Vec::with_capacity(nal.len());
    let mut zeros = 0;
    for &byte in nal {
        if byte == 3 && zeros == 2 {
            zeros = 0;
            continue;
        }
        zeros = if byte == 0 { (zeros + 1).min(2) } else { 0 };
        rbsp.push(byte);
    }
    let invalid = DecodeError::Invalid;
    let mut b = Bits { rbsp: &rbsp, at: 0 };
    b.read(4)?;
    let layers = b.read(3)? as usize;
    if layers > 6 {
        return Err(invalid);
    }
    b.read(1)?;
    b.at += 96; // general_profile_tier_level including general_level_idc
    let mut sub_bits = 0;
    for _ in 0..layers {
        sub_bits += 88 * b.read(1)? + 8 * b.read(1)?;
    }
    if layers != 0 {
        b.at += 2 * (8 - layers) + sub_bits as usize;
    }
    if b.ue()? > 15 || b.ue()? != chroma || (chroma == 3 && b.read(1)? != 0) {
        return Err(invalid);
    }
    let (w, h) = (b.ue()?, b.ue()?);
    if w > 4096 || h > 2176 {
        return Err(invalid);
    }
    let (mut width, mut height) = (w, h);
    if b.read(1)? != 0 {
        if b.ue()? != 0 {
            return Err(invalid);
        }
        let crop_unit = if chroma == 1 { 2 } else { 1 };
        width = w
            .checked_sub(b.ue()?.checked_mul(crop_unit).ok_or(invalid)?)
            .ok_or(invalid)?;
        if b.ue()? != 0 {
            return Err(invalid);
        }
        height = h
            .checked_sub(b.ue()?.checked_mul(crop_unit).ok_or(invalid)?)
            .ok_or(invalid)?;
    }
    if (width, height) != (size.0.into(), size.1.into())
        || w - width >= 64
        || h - height >= 64
        || b.ue()? != 0
        || b.ue()? != 0
        || b.ue()? > 12
    {
        return Err(invalid);
    }
    let start = if b.read(1)? != 0 { 0 } else { layers };
    for _ in start..=layers {
        if b.ue()? > 15 || b.ue()? != 0 {
            return Err(invalid);
        }
        b.ue()?;
    }
    Ok(())
}

/// A checked 8-bit 4:2:0 HEVC picture in the Annex B format sent by Sunshine.
pub struct HevcAnnexB<'a>(AccessUnit<'a>);

impl<'a> HevcAnnexB<'a> {
    pub fn parse(data: &'a [u8], size: (u16, u16)) -> Result<Self, DecodeError> {
        let invalid = DecodeError::Invalid;
        if !(1..=4096).contains(&size.0)
            || !(1..=2160).contains(&size.1)
            || data.len() > 8 * 1024 * 1024
        {
            return Err(invalid);
        }
        let mut starts = data
            .windows(3)
            .enumerate()
            .filter_map(|(i, b)| (b == [0, 0, 1]).then_some(i))
            .peekable();
        if starts
            .peek()
            .is_none_or(|&i| data[..i].iter().any(|&b| b != 0))
        {
            return Err(invalid);
        }
        let nals = std::iter::from_fn(|| {
            let start = starts.next()? + 3;
            let end = starts.peek().copied().unwrap_or(data.len());
            let bytes = &data[start..end];
            let end = bytes.iter().rposition(|&b| b != 0).map_or(0, |i| i + 1);
            Some(Ok(&bytes[..end]))
        });
        Ok(Self(AccessUnit::validate(data, size, nals, 1)?))
    }
    pub fn bytes(&self) -> &[u8] {
        self.0.bytes()
    }
    pub fn independent(&self) -> bool {
        self.0.independent()
    }
    pub fn size(&self) -> (u16, u16) {
        self.0.size()
    }
}
