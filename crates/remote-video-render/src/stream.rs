//! Decoder selection for whole-frame, low-delay H.264 streams.
use remote_video_decode::{CpuH264Decoder, H264AccessUnit, H264Error};

pub enum Picture {
    #[cfg(target_os = "macos")]
    Surface(remote_video_macos::Surface),
    Rgba(Vec<u8>),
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
        let unit = H264AccessUnit::parse(data, size)?;
        if self.size != Some(size) {
            if !unit.can_start_decoder() {
                return Ok(None);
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
                Ok(frame) => return Ok(frame.map(Picture::Surface)),
                Err(_) => self.hardware = None,
            }
        }
        if self.software.is_none() {
            if !unit.can_start_decoder() {
                return Ok(None);
            }
            self.software = Some(CpuH264Decoder::new(size)?);
        }
        let mut pixels = Vec::new();
        match self
            .software
            .as_mut()
            .expect("initialized above")
            .decode(&unit, &mut pixels)
        {
            Ok(ready) => Ok(ready.then_some(Picture::Rgba(pixels))),
            Err(error) => {
                self.software = None;
                Err(error)
            }
        }
    }
}

#[cfg(target_os = "macos")]
pub use remote_video_macos::Surface;
