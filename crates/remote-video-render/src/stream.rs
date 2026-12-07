//! Decoder selection for whole-frame, low-delay H.264 streams.
use remote_video_decode::{CpuH264Decoder, H264AccessUnit, H264Error};

pub enum Picture {
    #[cfg(target_os = "macos")]
    Surface(remote_video_macos::Surface),
    Rgba(Vec<u8>),
}

pub enum StreamFrame {
    AwaitingPicture,
    Reference,
    Picture(Picture),
}

pub struct StreamDecoder {
    #[cfg(target_os = "macos")]
    hardware: Option<remote_video_macos::Decoder>,
    software: Option<CpuH264Decoder>,
    size: Option<(u16, u16)>,
}

impl StreamDecoder {
    pub fn new(prefer_hardware: bool) -> Self {
        #[cfg(not(target_os = "macos"))]
        let _ = prefer_hardware;
        Self {
            #[cfg(target_os = "macos")]
            hardware: prefer_hardware.then(remote_video_macos::Decoder::default),
            software: None,
            size: None,
        }
    }

    /// Discard reference pictures after a damaged access unit.
    pub fn await_keyframe(&mut self) {
        self.size = None;
        self.software = None;
        #[cfg(target_os = "macos")]
        if self.hardware.is_some() {
            self.hardware = Some(Default::default());
        }
    }

    pub fn decode(&mut self, data: &[u8], size: (u16, u16)) -> Result<Option<Picture>, H264Error> {
        Ok(match self.decode_frame(data, size, true)? {
            StreamFrame::Picture(picture) => Some(picture),
            _ => None,
        })
    }

    /// Consume every access unit in order. A superseded picture only needs to
    /// update the decoder's references, so the CPU path can skip RGBA conversion.
    pub fn decode_frame(
        &mut self,
        data: &[u8],
        size: (u16, u16),
        present: bool,
    ) -> Result<StreamFrame, H264Error> {
        let unit = H264AccessUnit::parse(data, size)?;
        if self.size != Some(size) {
            if !unit.can_start_decoder() {
                return Ok(StreamFrame::AwaitingPicture);
            }
            self.software = None;
            #[cfg(target_os = "macos")]
            if self.hardware.is_some() {
                self.hardware = Some(Default::default());
            }
            self.size = Some(size);
        }
        #[cfg(target_os = "macos")]
        if let Some(hw) = &mut self.hardware {
            match hw.decode(&unit) {
                Ok(Some(frame)) if present => {
                    return Ok(StreamFrame::Picture(Picture::Surface(frame)))
                }
                Ok(Some(_)) => return Ok(StreamFrame::Reference),
                Ok(None) => return Ok(StreamFrame::AwaitingPicture),
                Err(_) => self.hardware = None,
            }
        }
        if self.software.is_none() {
            if !unit.can_start_decoder() {
                return Ok(StreamFrame::AwaitingPicture);
            }
            self.software = Some(CpuH264Decoder::new(size)?);
        }
        let decoder = self.software.as_mut().expect("initialized above");
        let mut pixels = Vec::new();
        let ready = if present {
            decoder.decode(&unit, &mut pixels)
        } else {
            decoder.decode_reference(&unit)
        };
        match ready {
            Ok(false) => Ok(StreamFrame::AwaitingPicture),
            Ok(true) if present => Ok(StreamFrame::Picture(Picture::Rgba(pixels))),
            Ok(true) => Ok(StreamFrame::Reference),
            Err(error) => {
                self.software = None;
                Err(error)
            }
        }
    }
}

#[cfg(target_os = "macos")]
pub use remote_video_macos::Surface;
