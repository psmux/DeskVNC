use crate::SAMPLES;
use std::{ffi::c_void, ptr::NonNull};

unsafe extern "C" {
    fn desk_eld_open(handle: *mut *mut c_void) -> i32;
    fn desk_eld_decode(handle: *mut c_void, bytes: *const u8, len: u32, samples: *mut i16) -> i32;
    fn desk_eld_close(handle: *mut c_void);
    fn desk_eld_reset(handle: *mut c_void) -> i32;
    fn desk_output_open(handle: *mut *mut c_void) -> i32;
    fn desk_output_write(
        handle: *mut c_void,
        samples: *const i16,
        timestamp_ms: u32,
        accepted: *mut bool,
    ) -> i32;
    fn desk_output_close(handle: *mut c_void);
    fn desk_output_late(handle: *mut c_void) -> u32;
    fn desk_output_completed(handle: *mut c_void) -> u32;
}

fn open(create: unsafe extern "C" fn(*mut *mut c_void) -> i32) -> Result<NonNull<c_void>, i32> {
    let mut raw = std::ptr::null_mut();
    let status = unsafe { create(&mut raw) };
    if status != 0 {
        return Err(status);
    }
    NonNull::new(raw).ok_or(-50)
}

pub struct EldDecoder(NonNull<c_void>);
// Calls are synchronous. Moving ownership between workers preserves exclusive access.
unsafe impl Send for EldDecoder {}
impl EldDecoder {
    pub fn new() -> Result<Self, i32> {
        open(desk_eld_open).map(Self)
    }
    pub fn reset(&mut self) -> Result<(), i32> {
        let status = unsafe { desk_eld_reset(self.0.as_ptr()) };
        if status == 0 {
            Ok(())
        } else {
            Err(status)
        }
    }
    pub fn decode(&mut self, bytes: &[u8]) -> Result<Vec<i16>, i32> {
        if bytes.is_empty() || bytes.len() > 8192 {
            return Err(-50);
        }
        let mut pcm = vec![0; SAMPLES];
        let status = unsafe {
            desk_eld_decode(
                self.0.as_ptr(),
                bytes.as_ptr(),
                bytes.len() as u32,
                pcm.as_mut_ptr(),
            )
        };
        if status == 0 {
            Ok(pcm)
        } else {
            Err(status)
        }
    }
}
impl Drop for EldDecoder {
    fn drop(&mut self) {
        unsafe {
            desk_eld_close(self.0.as_ptr());
        }
    }
}

pub struct StereoOutput {
    handle: NonNull<c_void>,
}
// Only the queue callback touches completed buffers and it uses atomic slot ownership.
unsafe impl Send for StereoOutput {}
impl StereoOutput {
    pub fn new() -> Result<Self, i32> {
        Ok(Self {
            handle: open(desk_output_open)?,
        })
    }
    pub fn play(&mut self, pcm: &[i16], timestamp_ms: u32) -> Result<bool, i32> {
        if pcm.len() != SAMPLES {
            return Err(-50);
        }
        let mut accepted = false;
        let status = unsafe {
            desk_output_write(
                self.handle.as_ptr(),
                pcm.as_ptr(),
                timestamp_ms,
                &mut accepted,
            )
        };
        if status == 0 {
            Ok(accepted)
        } else {
            Err(status)
        }
    }
    pub fn late_buffers(&self) -> u32 {
        unsafe { desk_output_late(self.handle.as_ptr()) }
    }
    pub fn completed_buffers(&self) -> u32 {
        unsafe { desk_output_completed(self.handle.as_ptr()) }
    }
}
impl Drop for StereoOutput {
    fn drop(&mut self) {
        unsafe {
            desk_output_close(self.handle.as_ptr());
        }
    }
}
