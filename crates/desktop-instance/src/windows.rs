use std::fs::{self, File};
use std::io::{self, Read};
use std::path::{Path, PathBuf};

use raw_window_handle::{RawWindowHandle, WindowHandle};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    AllowSetForegroundWindow, IsIconic, SetForegroundWindow, ShowWindowAsync, SW_RESTORE,
    SW_SHOWMINNOACTIVE,
};

pub(super) struct ForegroundOwner(PathBuf);

impl ForegroundOwner {
    pub fn publish(path: PathBuf) -> io::Result<Self> {
        fs::write(&path, std::process::id().to_string())?;
        Ok(Self(path))
    }
}

impl Drop for ForegroundOwner {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.0);
    }
}

/// Transfer the permission available to a newly launched process to the viewer.
pub(super) fn permit_primary_foreground(path: &Path) {
    let Ok(file) = File::open(path) else { return };
    let mut value = String::new();
    if file.take(16).read_to_string(&mut value).is_err() {
        return;
    }
    if let Ok(pid @ 1..=0xffff_fffe) = value.parse::<u32>() {
        // SAFETY: this API takes only the process ID and checks foreground permission itself.
        unsafe { AllowSetForegroundWindow(pid) };
    }
}

/// Restore and activate the viewer in response to a second launch.
pub fn activate_window(handle: WindowHandle<'_>) {
    let RawWindowHandle::Win32(handle) = handle.as_raw() else {
        return;
    };
    let window = handle.hwnd.get() as _;
    // SAFETY: the borrowed handle keeps the application's window valid for these calls.
    unsafe {
        if IsIconic(window) != 0 {
            ShowWindowAsync(window, SW_RESTORE);
        }
        SetForegroundWindow(window);
    }
}

/// Show the viewer minimized while leaving the active window focused.
pub fn show_minimized(handle: WindowHandle<'_>) {
    if let RawWindowHandle::Win32(handle) = handle.as_raw() {
        // SAFETY: the borrowed handle keeps the application's window valid for this call.
        unsafe { ShowWindowAsync(handle.hwnd.get() as _, SW_SHOWMINNOACTIVE) };
    }
}
