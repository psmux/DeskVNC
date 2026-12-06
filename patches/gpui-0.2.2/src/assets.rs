use crate::{DevicePixels, Pixels, Result, SharedString, Size, size};
use smallvec::SmallVec;

use image::{Delay, Frame};
use std::{
    borrow::Cow,
    fmt,
    hash::Hash,
    sync::atomic::{AtomicUsize, Ordering::SeqCst},
};

/// A source of assets for this app to use.
pub trait AssetSource: 'static + Send + Sync {
    /// Load the given asset from the source path.
    fn load(&self, path: &str) -> Result<Option<Cow<'static, [u8]>>>;

    /// List the assets at the given path.
    fn list(&self, path: &str) -> Result<Vec<SharedString>>;
}

impl AssetSource for () {
    fn load(&self, _path: &str) -> Result<Option<Cow<'static, [u8]>>> {
        Ok(None)
    }

    fn list(&self, _path: &str) -> Result<Vec<SharedString>> {
        Ok(vec![])
    }
}

/// A unique identifier for the image cache
#[derive(Copy, Clone, Debug, Eq, PartialEq, Ord, PartialOrd, Hash)]
pub struct ImageId(pub usize);

#[derive(PartialEq, Eq, Hash, Clone)]
pub(crate) struct RenderImageParams {
    pub(crate) image_id: ImageId,
    pub(crate) frame_index: usize,
}

/// A completed, immutable BGRA8 D3D11 texture. The producer owns the DXGI
/// sharing handle for this object's lifetime. Pixel access is demand-driven.
#[cfg(target_os = "windows")]
pub trait WindowsSharedImage: Send + Sync {
    /// Dimensions in device pixels.
    fn dimensions(&self) -> (u32, u32);
    /// Legacy IDXGIResource sharing handle for an immutable texture.
    fn shared_handle(&self) -> isize;
    /// Read tightly packed BGRA for screenshots or an incompatible adapter.
    fn read_bgra(&self) -> Result<Vec<u8>>;
}

/// A cached and processed image, in BGRA format
pub struct RenderImage {
    /// The ID associated with this image
    pub id: ImageId,
    /// The scale factor of this image on render.
    pub(crate) scale_factor: f32,
    data: SmallVec<[Frame; 1]>,
    #[cfg(target_os = "windows")]
    pub(crate) shared: Option<std::sync::Arc<dyn WindowsSharedImage>>,
    #[cfg(target_os = "windows")]
    readback: std::sync::OnceLock<Vec<u8>>,
}

impl PartialEq for RenderImage {
    fn eq(&self, other: &Self) -> bool {
        self.id == other.id
    }
}

impl Eq for RenderImage {}

impl RenderImage {
    /// Create a new image from the given data.
    pub fn new(data: impl Into<SmallVec<[Frame; 1]>>) -> Self {
        static NEXT_ID: AtomicUsize = AtomicUsize::new(0);

        Self {
            id: ImageId(NEXT_ID.fetch_add(1, SeqCst)),
            scale_factor: 1.0,
            data: data.into(),
            #[cfg(target_os = "windows")]
            shared: None,
            #[cfg(target_os = "windows")]
            readback: Default::default(),
        }
    }

    /// Import an immutable BGRA surface into the ordinary image scene.
    #[cfg(target_os = "windows")]
    pub fn from_windows_texture(source: std::sync::Arc<dyn WindowsSharedImage>) -> Self {
        let mut image = Self::new(SmallVec::new());
        image.shared = Some(source);
        image
    }

    /// Convert this image into a byte slice.
    pub fn as_bytes(&self, frame_index: usize) -> Option<&[u8]> {
        #[cfg(target_os = "windows")]
        if let Some(source) = &self.shared {
            if frame_index != 0 {
                return None;
            }
            if self.readback.get().is_none() {
                let pixels = source.read_bgra().ok()?;
                let (w, h) = source.dimensions();
                if (w as usize).checked_mul(h as usize)?.checked_mul(4)? != pixels.len() {
                    return None;
                }
                let _ = self.readback.set(pixels);
            }
            return self.readback.get().map(Vec::as_slice);
        }
        self.data
            .get(frame_index)
            .map(|frame| frame.buffer().as_raw().as_slice())
    }

    /// Get the size of this image, in pixels.
    pub fn size(&self, frame_index: usize) -> Size<DevicePixels> {
        #[cfg(target_os = "windows")]
        if let Some(source) = &self.shared {
            let (w, h) = source.dimensions();
            return size(w.into(), h.into());
        }
        let (width, height) = self.data[frame_index].buffer().dimensions();
        size(width.into(), height.into())
    }

    /// Get the size of this image, in pixels for display, adjusted for the scale factor.
    pub(crate) fn render_size(&self, frame_index: usize) -> Size<Pixels> {
        self.size(frame_index)
            .map(|v| (v.0 as f32 / self.scale_factor).into())
    }

    /// Get the delay of this frame from the previous
    pub fn delay(&self, frame_index: usize) -> Delay {
        #[cfg(target_os = "windows")]
        if self.shared.is_some() {
            return Delay::from_numer_denom_ms(0, 1);
        }
        self.data[frame_index].delay()
    }

    /// Get the number of frames for this image.
    pub fn frame_count(&self) -> usize {
        #[cfg(target_os = "windows")]
        if self.shared.is_some() {
            return 1;
        }
        self.data.len()
    }
}

impl fmt::Debug for RenderImage {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ImageData")
            .field("id", &self.id)
            .field("size", &self.size(0))
            .finish()
    }
}
