//! AVConference answers contain a binary plist wrapping a deflated protobuf.
//! The returned codec list is an intersection. Our single-codec offers avoid
//! selecting a payload or tile layout the receiver cannot decode.
use std::io::Cursor;

use flate2::{Decompress, FlushDecompress, Status};
use plist::stream::{BinaryReader, Event};

use crate::error::{Result, VncError};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VideoProfile {
    HevcStrips,
    AvcPicture,
}

impl VideoProfile {
    pub fn confirm_answer(self, audio: &[u8], video: &[u8], backing: (u16, u16)) -> Result<()> {
        let audio = description(audio)?;
        let audio_stream = Fields::new(&audio).unique(3)?;
        let mask = match audio_stream {
            Some(Field::Bytes(stream)) => Fields::new(stream).number(4)?,
            None => None,
            _ => return Err(invalid()),
        };
        // AVConference on the Mac maps the 0x1000 capability to PT 101.
        if mask.unwrap_or(0) & 0x1000 == 0 {
            return Err(VncError::AppleMediaUnavailable(
                "Apple audio answer lacks AAC-ELD".into(),
            ));
        }

        let video = description(video)?;
        let (pt, tiles) = match self {
            Self::HevcStrips => (100, 4),
            Self::AvcPicture => (123, 1),
        };
        if let Some(Field::Bytes(stream)) = Fields::new(&video).unique(5)? {
            let video = Fields::new(stream);
            let mut fields = video;
            let mut supported = false;
            while let Some((n, field)) = fields.next()? {
                if n == 3 {
                    let Field::Bytes(codec) = field else {
                        return Err(invalid());
                    };
                    supported |= Fields::new(codec).number(1)? == Some(pt);
                }
            }
            if supported
                && video.number(6)?.unwrap_or(1) == tiles
                && video.number(4)?.is_none_or(|w| w == u64::from(backing.0))
                && video.number(5)?.is_none_or(|h| h == u64::from(backing.1))
            {
                return Ok(());
            }
        }
        let reason = format!(
            "Mac did not agree to video PT {pt} with {tiles} tile(s) at {}×{}",
            backing.0, backing.1
        );
        Err(match self {
            Self::HevcStrips => VncError::AppleHevc(reason),
            Self::AvcPicture => VncError::AppleMediaUnavailable(reason),
        })
    }
}

fn invalid() -> VncError {
    VncError::Protocol("invalid AVConference media answer".into())
}

fn description(plist: &[u8]) -> Result<Vec<u8>> {
    if plist.len() > usize::from(u16::MAX) {
        return Err(invalid());
    }
    let mut reader = BinaryReader::new(Cursor::new(plist));
    let mut remaining = 256usize;
    let mut next = || {
        remaining = remaining.checked_sub(1).ok_or_else(invalid)?;
        reader
            .next()
            .and_then(|event| event.ok())
            .ok_or_else(invalid)
    };
    let Event::StartDictionary(Some(entries @ 1..=32)) = next()? else {
        return Err(invalid());
    };
    let mut blob = None;
    for _ in 0..entries {
        let Event::String(key) = next()? else {
            return Err(invalid());
        };
        let value = next()?;
        if key == "avcMediaStreamNegotiatorMediaBlob" {
            let Event::Data(data) = value else {
                return Err(invalid());
            };
            if blob.replace(data).is_some() {
                return Err(invalid());
            }
        } else {
            // Newer peers may add structured metadata. Limit event count and
            // depth because binary plists can share collection references.
            let mut depth = usize::from(matches!(
                value,
                Event::StartArray(_) | Event::StartDictionary(_)
            ));
            while depth > 0 {
                match next()? {
                    Event::StartArray(_) | Event::StartDictionary(_) if depth >= 8 => {
                        return Err(invalid())
                    }
                    Event::StartArray(_) | Event::StartDictionary(_) => depth += 1,
                    Event::EndCollection => depth -= 1,
                    _ => {}
                }
            }
        }
    }
    if !matches!(next()?, Event::EndCollection) {
        return Err(invalid());
    }
    let blob = blob.ok_or_else(invalid)?;
    let mut inflater = Decompress::new(true);
    let mut output = Vec::with_capacity(64 * 1024);
    let status = inflater
        .decompress_vec(&blob, &mut output, FlushDecompress::Finish)
        .map_err(|_| invalid())?;
    if status != Status::StreamEnd || inflater.total_in() != blob.len() as u64 {
        return Err(invalid());
    }
    Ok(output)
}

#[derive(Clone, Copy)]
struct Fields<'a>(&'a [u8]);

enum Field<'a> {
    Number(u64),
    Bytes(&'a [u8]),
    Fixed,
}

impl<'a> Fields<'a> {
    fn new(bytes: &'a [u8]) -> Self {
        Self(bytes)
    }

    fn varint(&mut self) -> Result<u64> {
        let mut value = 0;
        for shift in (0..64).step_by(7) {
            let (&b, rest) = self.0.split_first().ok_or_else(invalid)?;
            self.0 = rest;
            if shift == 63 && b > 1 {
                return Err(invalid());
            }
            value |= u64::from(b & 127) << shift;
            if b < 128 {
                return Ok(value);
            }
        }
        Err(invalid())
    }

    fn take(&mut self, len: usize) -> Result<&'a [u8]> {
        let (bytes, rest) = self.0.split_at_checked(len).ok_or_else(invalid)?;
        self.0 = rest;
        Ok(bytes)
    }

    fn next(&mut self) -> Result<Option<(u64, Field<'a>)>> {
        if self.0.is_empty() {
            return Ok(None);
        }
        let key = self.varint()?;
        if !(1..(1 << 29)).contains(&(key >> 3)) {
            return Err(invalid());
        }
        let field = match key & 7 {
            0 => Field::Number(self.varint()?),
            2 => {
                let len = usize::try_from(self.varint()?).map_err(|_| invalid())?;
                Field::Bytes(self.take(len)?)
            }
            kind @ (1 | 5) => {
                self.take(if kind == 1 { 8 } else { 4 })?;
                Field::Fixed
            }
            _ => return Err(invalid()),
        };
        Ok(Some((key >> 3, field)))
    }

    fn unique(mut self, field: u64) -> Result<Option<Field<'a>>> {
        let mut found = None;
        while let Some((n, value)) = self.next()? {
            if n == field && found.replace(value).is_some() {
                return Err(invalid());
            }
        }
        Ok(found)
    }

    fn number(self, field: u64) -> Result<Option<u64>> {
        match self.unique(field)? {
            Some(Field::Number(n)) => Ok(Some(n)),
            None => Ok(None),
            _ => Err(invalid()),
        }
    }
}
