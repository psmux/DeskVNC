//! VNC framebuffer with the legacy thumbnail API.

use crate::types::DecodedRect;
use remote_video_render::FrameError;

pub struct Framebuffer(remote_video_render::Framebuffer);

impl Framebuffer {
    pub fn new(width: u16, height: u16) -> Self {
        Self(remote_video_render::Framebuffer::new(width, height))
    }

    pub fn resize(&mut self, width: u16, height: u16) {
        self.0.resize(width, height);
    }

    pub fn width(&self) -> u16 {
        self.0.width()
    }

    pub fn height(&self) -> u16 {
        self.0.height()
    }

    pub fn as_rgba(&self) -> &[u8] {
        self.0.as_rgba()
    }

    pub fn apply(&mut self, decoded: &DecodedRect) {
        if let Err(FrameError::Jpeg(error)) = self.0.apply(decoded) {
            tracing::warn!("failed to decode JPEG rect for framebuffer: {error}");
        }
    }

    /// Downscaled RGBA snapshot for host thumbnails (PRD/03 §3).
    pub fn thumbnail_rgba(&self, max_width: u32) -> (u32, u32, Vec<u8>) {
        super::thumbnail::downscale_rgba(
            self.as_rgba(),
            u32::from(self.width()),
            u32::from(self.height()),
            max_width,
        )
    }
}
