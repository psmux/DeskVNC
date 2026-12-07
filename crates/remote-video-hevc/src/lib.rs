//! Low-delay HEVC Range Extensions decoding for one ordered sequence of pictures.
//! Samples use four-byte big-endian NAL lengths. The platform adapter must
//! return the submitted picture synchronously, since its destination can change.
pub use remote_video_decode::hevc::{AccessUnit, DecodeError};

pub struct Decoder {
    parameters: [Vec<u8>; 3],
    size: (u16, u16),
    #[cfg(any(target_os = "macos", windows))]
    handle: std::ptr::NonNull<std::ffi::c_void>,
}

// Access is exclusive. VideoToolbox callbacks finish before decode returns;
// NVDEC pushes and pops its CUDA context on the calling thread.
unsafe impl Send for Decoder {}

#[cfg(any(target_os = "macos", windows))]
unsafe extern "C" {
    fn desk_hevc_open(
        width: u32,
        height: u32,
        sets: *const *const u8,
        lengths: *const usize,
    ) -> *mut std::ffi::c_void;
    fn desk_hevc_decode(
        handle: *mut std::ffi::c_void,
        sample: *const u8,
        len: usize,
        pixels: *mut u8,
    ) -> i32;
    fn desk_hevc_close(handle: *mut std::ffi::c_void);
}

impl Decoder {
    pub fn new(unit: &AccessUnit<'_>) -> Result<Self, DecodeError> {
        if !unit.independent() {
            return Err(DecodeError::Invalid);
        }
        #[cfg(any(target_os = "macos", windows))]
        {
            let sets = unit.parameters().map(|s| s.as_ptr());
            let lengths = unit.parameters().map(<[u8]>::len);
            let handle = unsafe {
                desk_hevc_open(
                    unit.size().0.into(),
                    unit.size().1.into(),
                    sets.as_ptr(),
                    lengths.as_ptr(),
                )
            };
            Ok(Self {
                size: unit.size(),
                parameters: unit.parameters().map(<[u8]>::to_vec),
                handle: std::ptr::NonNull::new(handle).ok_or(DecodeError::Unavailable)?,
            })
        }
        #[cfg(not(any(target_os = "macos", windows)))]
        Err(DecodeError::Unavailable)
    }

    pub fn accepts(&self, unit: &AccessUnit<'_>) -> bool {
        unit.size() == self.size
            && (unit.parameters()[0].is_empty() || unit.parameters() == self.parameters)
    }

    pub fn decode(&mut self, unit: &AccessUnit<'_>) -> Result<Vec<u8>, DecodeError> {
        // macOS repeats VPS/SPS/PPS on non-IDR strips of an opening group.
        // A changed configuration must start a fresh decoder at an IDR.
        if !self.accepts(unit) {
            return Err(DecodeError::Invalid);
        }
        #[cfg(any(target_os = "macos", windows))]
        {
            let mut pixels = vec![0; usize::from(self.size.0) * usize::from(self.size.1) * 4];
            let status = unsafe {
                desk_hevc_decode(
                    self.handle.as_ptr(),
                    unit.bytes().as_ptr(),
                    unit.bytes().len(),
                    pixels.as_mut_ptr(),
                )
            };
            if status != 0 {
                return Err(DecodeError::Platform(status));
            }
            Ok(pixels)
        }
        #[cfg(not(any(target_os = "macos", windows)))]
        Err(DecodeError::Unavailable)
    }
}

#[cfg(any(target_os = "macos", windows))]
impl Drop for Decoder {
    fn drop(&mut self) {
        unsafe { desk_hevc_close(self.handle.as_ptr()) }
    }
}

/// Exercise the actual 8-bit 4:4:4 hardware path before offering it to a Mac.
/// Generic HEVC support often only covers Main and Main 10 (4:2:0).
pub fn available() -> bool {
    static PROBED: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *PROBED.get_or_init(|| {
        // A locally encoded solid red 3840 x 544 IDR (x265, 8-bit RExt).
        let Ok(unit) = AccessUnit::parse(include_bytes!("probe.hvc"), (3840, 544)) else {
            return false;
        };
        Decoder::new(&unit)
            .and_then(|mut d| d.decode(&unit))
            .is_ok_and(|pixels| pixels[0] > 170 && pixels[1] < 90 && pixels[2] < 90)
    })
}
