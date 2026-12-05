use std::{
    collections::BTreeMap,
    time::{Duration, Instant},
};

use remote_core::events::{H264_RESET_ALL_CONTEXTS, H264_RESET_CONTEXT};
use remote_core::{DecodedRect, Rect, RectPayload};
use remote_video_decode::{CpuH264Decoder, H264AccessUnit, H264Error};

use crate::Framebuffer;

const MAX_DESKTOP_PIXELS: usize = 32 * 1024 * 1024;
const MAX_CONTEXTS: u32 = 64;
// Two maximum-size coded pictures distributed across the live contexts.
// Each decoder additionally owns a bounded reference-picture pool.
const MAX_CODED_AREA: usize = 2 * 4096 * 2176;

#[derive(Debug, thiserror::Error)]
#[error("Software viewer needs a nonempty desktop within its {MAX_DESKTOP_PIXELS}-pixel budget. Received {width} x {height}")]
pub struct DesktopSizeError {
    width: u16,
    height: u16,
}

#[derive(Default)]
pub struct DesktopUpdate {
    pub changed: bool,
    pub media_decode: Duration,
    /// A decoded H.264 picture was applied to the framebuffer in this update.
    pub h264_painted: bool,
    /// The caller should disable H.264 in the protocol and request a full update.
    pub h264_disabled: bool,
}

struct VideoContext {
    rect: Rect,
    decoder: CpuH264Decoder,
}

/// Ordered software presentation of a desktop with optional H.264 tiles.
pub struct SoftwareDesktop {
    framebuffer: Framebuffer,
    h264: bool,
    contexts: BTreeMap<u32, VideoContext>,
    rgba: Vec<u8>,
}

impl SoftwareDesktop {
    pub fn new(h264: bool) -> Self {
        Self {
            framebuffer: Framebuffer::new(0, 0),
            h264,
            contexts: BTreeMap::new(),
            rgba: Vec::new(),
        }
    }

    pub fn framebuffer(&self) -> &Framebuffer {
        &self.framebuffer
    }

    pub fn resize(&mut self, width: u16, height: u16) -> Result<(), DesktopSizeError> {
        if width == 0
            || height == 0
            || usize::from(width) * usize::from(height) > MAX_DESKTOP_PIXELS
        {
            return Err(DesktopSizeError { width, height });
        }
        self.framebuffer.resize(width, height);
        Ok(())
    }

    /// A new transport connection invalidates both decoder references and pixels.
    pub fn reset_connection(&mut self) {
        self.contexts.clear();
        self.framebuffer = Framebuffer::new(0, 0);
    }

    /// Apply every rectangle in order even when the caller skips presentation.
    pub fn apply(&mut self, rects: &[DecodedRect]) -> DesktopUpdate {
        let mut update = DesktopUpdate::default();
        if self.framebuffer.width() == 0 {
            return update;
        }
        for rect in rects {
            if matches!(rect.payload, RectPayload::H264 { .. }) {
                if self.h264 {
                    match self.apply_video(rect, &mut update.media_decode) {
                        Ok(painted) => {
                            update.changed |= painted;
                            update.h264_painted |= painted;
                        }
                        Err(_) => {
                            self.h264 = false;
                            self.contexts.clear();
                            self.rgba = Vec::new();
                            update.h264_disabled = true;
                        }
                    }
                }
            } else if !matches!(rect.payload, RectPayload::Jpeg(_))
                || (rect.rect.area() > 0 && rect.rect.area() <= MAX_DESKTOP_PIXELS)
            {
                // A failed JPEG tile is independent of every other rectangle.
                update.changed |= self
                    .framebuffer
                    .apply_measured(rect, Some(&mut update.media_decode))
                    .is_ok();
            }
        }
        update
    }

    fn apply_video(
        &mut self,
        decoded: &DecodedRect,
        media_decode: &mut Duration,
    ) -> Result<bool, H264Error> {
        let RectPayload::H264 {
            data,
            flags,
            context_id,
            reset,
            keyframe,
        } = &decoded.payload
        else {
            return Ok(false);
        };
        // Apply reset-only messages before inspecting geometry or compressed bytes.
        if flags & H264_RESET_ALL_CONTEXTS != 0 {
            self.contexts.clear();
        }
        if *reset || flags & H264_RESET_CONTEXT != 0 {
            self.contexts.remove(context_id);
        }
        if data.is_empty() {
            return Ok(false);
        }
        let rect = decoded.rect;
        if u32::from(rect.x) + u32::from(rect.width) > u32::from(self.framebuffer.width())
            || u32::from(rect.y) + u32::from(rect.height) > u32::from(self.framebuffer.height())
        {
            return Err(H264Error::Geometry);
        }
        let size = (rect.width, rect.height);
        let unit = H264AccessUnit::parse(data, size)?;
        if let Some(context) = self.contexts.get(context_id) {
            if context.rect != rect {
                return Err(H264Error::Geometry);
            }
        } else {
            if !unit.can_start_decoder() {
                // A fresh context can legitimately receive deltas before an IDR.
                // An IDR without the parameter sets cannot start this decoder.
                return if *keyframe {
                    Err(H264Error::AccessUnit)
                } else {
                    Ok(false)
                };
            }
            let area: usize = self.contexts.values().map(|ctx| coded_area(ctx.rect)).sum();
            if *context_id >= MAX_CONTEXTS || area + coded_area(rect) > MAX_CODED_AREA {
                return Err(H264Error::Geometry);
            }
            self.contexts.insert(
                *context_id,
                VideoContext {
                    rect,
                    decoder: CpuH264Decoder::new(size)?,
                },
            );
        }
        let context = self
            .contexts
            .get_mut(context_id)
            .ok_or(H264Error::AccessUnit)?;
        let started = Instant::now();
        let painted = context.decoder.decode(&unit, &mut self.rgba);
        *media_decode += started.elapsed();
        if painted? {
            self.framebuffer
                .blit_rgba(rect.x, rect.y, rect.width, rect.height, &self.rgba);
            return Ok(true);
        }
        Ok(false)
    }
}

fn coded_area(rect: Rect) -> usize {
    usize::from(rect.width).next_multiple_of(16) * usize::from(rect.height).next_multiple_of(16)
}
