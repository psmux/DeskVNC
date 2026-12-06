//! Software framebuffer for ordered desktop rectangle updates.
#![forbid(unsafe_code)]

#[derive(Debug, thiserror::Error)]
pub enum FrameError {
    #[error(transparent)]
    Jpeg(#[from] remote_video_decode::JpegError),
    #[error("this framebuffer requires decoded H.264 frames")]
    UnsupportedEncoding,
}

use remote_core::{DecodedRect, Rect, RectPayload};

#[cfg(feature = "h264")]
mod desktop;
#[cfg(feature = "h264")]
pub use desktop::{DesktopSizeError, DesktopUpdate, SoftwareDesktop};

pub struct Framebuffer {
    width: u16,
    height: u16,
    /// RGBA8888, row-major, `width * height * 4` bytes.
    data: Vec<u8>,
}

/// A texture's interior and its source pixels, including any seam padding.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SurfaceTile {
    pub visible: Rect,
    pub source: Rect,
}

fn opaque_black(len_px: usize) -> Vec<u8> {
    // `[u8]::repeat` fills by doubling memcpy, which is far quicker than
    // touching every alpha byte individually on a 4K framebuffer.
    [0u8, 0, 0, 255].repeat(len_px)
}

impl Framebuffer {
    pub fn new(width: u16, height: u16) -> Self {
        Self {
            width,
            height,
            data: opaque_black(width as usize * height as usize),
        }
    }

    /// Resize, preserving overlapping content (top-left anchored).
    pub fn resize(&mut self, width: u16, height: u16) {
        if width == self.width && height == self.height {
            return;
        }
        let mut new_data = opaque_black(width as usize * height as usize);
        let copy_w = self.width.min(width) as usize;
        let copy_h = self.height.min(height) as usize;
        for y in 0..copy_h {
            let src = (y * self.width as usize) * 4;
            let dst = (y * width as usize) * 4;
            new_data[dst..dst + copy_w * 4].copy_from_slice(&self.data[src..src + copy_w * 4]);
        }
        self.width = width;
        self.height = height;
        self.data = new_data;
    }

    pub fn width(&self) -> u16 {
        self.width
    }

    pub fn height(&self) -> u16 {
        self.height
    }

    /// RGBA8888, row-major, len = `width * height * 4`.
    pub fn as_rgba(&self) -> &[u8] {
        &self.data
    }

    /// Partition the framebuffer into textures at most `max_side` wide or
    /// tall. Interior boundaries include a one-pixel sampling margin so
    /// filtering across the seam can use the neighboring desktop pixels.
    pub fn surface_tiles(&self, max_side: u16) -> Vec<SurfaceTile> {
        if self.width == 0 || self.height == 0 || max_side < 3 {
            return Vec::new();
        }
        if self.width <= max_side && self.height <= max_side {
            let full = Rect::new(0, 0, self.width, self.height);
            return vec![SurfaceTile {
                visible: full,
                source: full,
            }];
        }
        let step = max_side - 2;
        let mut tiles = Vec::new();
        for y in (0..self.height).step_by(usize::from(step)) {
            for x in (0..self.width).step_by(usize::from(step)) {
                let w = step.min(self.width - x);
                let h = step.min(self.height - y);
                let left = x.saturating_sub(1);
                let top = y.saturating_sub(1);
                let right = (x + w).saturating_add(1).min(self.width);
                let bottom = (y + h).saturating_add(1).min(self.height);
                tiles.push(SurfaceTile {
                    visible: Rect::new(x, y, w, h),
                    source: Rect::new(left, top, right - left, bottom - top),
                });
            }
        }
        tiles
    }

    /// Full-width media strips can be uploaded independently. Two-row tiles
    /// bridge their edges so linear filtering sees the pixels on both sides
    /// without invalidating either neighboring strip's large texture.
    pub fn strip_tiles(&self, strip_height: u16) -> Vec<SurfaceTile> {
        if strip_height < 4 || self.height <= strip_height || self.width == 0 {
            return self.surface_tiles(4096);
        }
        let mut tiles = Vec::new();
        let mut y = 0u16;
        while y < self.height {
            let end = y.saturating_add(strip_height).min(self.height);
            let top = y + u16::from(y != 0);
            let bottom = end - u16::from(end < self.height);
            if bottom > top {
                tiles.push(SurfaceTile {
                    visible: Rect::new(0, top, self.width, bottom - top),
                    source: Rect::new(0, y, self.width, end - y),
                });
            }
            if end < self.height {
                let hi = end.saturating_add(2).min(self.height);
                tiles.push(SurfaceTile {
                    visible: Rect::new(0, end - 1, self.width, 2),
                    source: Rect::new(0, end - 2, self.width, hi - (end - 2)),
                });
            }
            y = end;
        }
        tiles
    }

    pub fn copy_bgra(&self, rect: Rect) -> Option<Vec<u8>> {
        if u32::from(rect.x) + u32::from(rect.width) > u32::from(self.width)
            || u32::from(rect.y) + u32::from(rect.height) > u32::from(self.height)
        {
            return None;
        }
        let pitch = usize::from(self.width) * 4;
        let row_bytes = usize::from(rect.width) * 4;
        let start = usize::from(rect.y) * pitch + usize::from(rect.x) * 4;
        let mut pixels = Vec::with_capacity(rect.area());
        let mut copy = |rgba: &[u8]| {
            pixels.extend(
                rgba.as_chunks::<4>()
                    .0
                    .iter()
                    .map(|&[r, g, b, a]| [b, g, r, a]),
            );
        };
        if row_bytes == pitch {
            copy(&self.data[start..start + rect.area() * 4]);
        } else {
            for row in 0..usize::from(rect.height) {
                let offset = start + row * pitch;
                copy(&self.data[offset..offset + row_bytes]);
            }
        }
        Some(pixels.into_flattened())
    }

    /// Apply a decoded rectangle. Out-of-bounds regions are clipped.
    pub fn apply(&mut self, decoded: &DecodedRect) -> Result<(), FrameError> {
        self.apply_measured(decoded, None)
    }

    fn apply_measured(
        &mut self,
        decoded: &DecodedRect,
        media_decode: Option<&mut std::time::Duration>,
    ) -> Result<(), FrameError> {
        let r = decoded.rect;
        match &decoded.payload {
            RectPayload::Rgba(pixels) => {
                self.blit_rgba(r.x, r.y, r.width, r.height, pixels);
            }
            RectPayload::Jpeg(bytes) => {
                let started = media_decode.as_ref().map(|_| std::time::Instant::now());
                let decoded = remote_video_decode::decode_jpeg_rgba(bytes, r.width, r.height);
                if let Some((accumulated, started)) = media_decode.zip(started) {
                    *accumulated += started.elapsed();
                }
                match decoded {
                    Ok((jw, jh, pixels)) => {
                        // The JPEG should match the rect; crop bottom/right if not.
                        let w = (r.width as u32).min(jw);
                        let h = (r.height as u32).min(jh);
                        if jw == w && w == r.width as u32 {
                            self.blit_rgba(r.x, r.y, w as u16, h as u16, &pixels);
                        } else {
                            // Row stride differs, copy row by row.
                            for y in 0..h {
                                let src = (y as usize * jw as usize) * 4;
                                let row = &pixels[src..src + w as usize * 4];
                                self.blit_rgba(r.x, r.y.saturating_add(y as u16), w as u16, 1, row);
                            }
                        }
                    }
                    Err(e) => {
                        return Err(e.into());
                    }
                }
            }
            RectPayload::CopyRect { src_x, src_y } => {
                self.copy_rect(*src_x, *src_y, r.x, r.y, r.width, r.height);
            }
            RectPayload::H264 { .. } => return Err(FrameError::UnsupportedEncoding),
        }
        Ok(())
    }

    /// Copy a `width x height` RGBA block (tightly packed) to (x, y), clipped.
    fn blit_rgba(&mut self, x: u16, y: u16, width: u16, height: u16, pixels: &[u8]) {
        let fb_w = self.width as usize;
        let fb_h = self.height as usize;
        let x = x as usize;
        let y = y as usize;
        if x >= fb_w || y >= fb_h {
            return;
        }
        let src_stride = width as usize * 4;
        let copy_w = (width as usize).min(fb_w - x);
        let copy_h = (height as usize).min(fb_h - y);
        for row in 0..copy_h {
            let src = row * src_stride;
            if src + copy_w * 4 > pixels.len() {
                break; // short payload, never read OOB
            }
            let dst = ((y + row) * fb_w + x) * 4;
            self.data[dst..dst + copy_w * 4].copy_from_slice(&pixels[src..src + copy_w * 4]);
        }
    }

    /// CopyRect, overlap-safe and allocation-free.
    ///
    /// `copy_within` is a `memmove`, so any overlap *within* a row pair is
    /// already handled; visiting rows away from the destination (downwards
    /// when moving up, upwards when moving down) keeps rows that are still
    /// needed as sources from being overwritten first. This halves the memory
    /// traffic of the old snapshot-then-write approach.
    fn copy_rect(
        &mut self,
        src_x: u16,
        src_y: u16,
        dst_x: u16,
        dst_y: u16,
        width: u16,
        height: u16,
    ) {
        let fb_w = self.width as usize;
        let fb_h = self.height as usize;
        let (sx, sy) = (src_x as usize, src_y as usize);
        let (dx, dy) = (dst_x as usize, dst_y as usize);
        if sx >= fb_w || sy >= fb_h || dx >= fb_w || dy >= fb_h {
            return;
        }
        let w = (width as usize).min(fb_w - sx).min(fb_w - dx);
        let h = (height as usize).min(fb_h - sy).min(fb_h - dy);
        if w == 0 || h == 0 {
            return;
        }
        let row_bytes = w * 4;
        let mut copy_row = |row: usize| {
            let src = ((sy + row) * fb_w + sx) * 4;
            let dst = ((dy + row) * fb_w + dx) * 4;
            self.data.copy_within(src..src + row_bytes, dst);
        };
        if dy > sy {
            for row in (0..h).rev() {
                copy_row(row);
            }
        } else {
            for row in 0..h {
                copy_row(row);
            }
        }
    }
}

#[cfg(feature = "streaming")]
pub mod stream;
