//! Where the computer's displays are, for a helper that chooses between
//! them and for putting the pointer on the one being shown.
//!
//! Windows places displays in physical pixels, which is what this process
//! sees once it has declared DPI awareness, so displays at different scales
//! still meet edge to edge. A Mac places them in points, for both the corner
//! and the size. X11 uses the pixels of its root window. On Windows and the
//! Mac a display left of or above the main one has negative coordinates.
use anyhow::{Context, Result};
use boundary_session::HostDisplay;

/// A display's name as short as it can be told apart by: Windows says
/// `\\.\DISPLAY10`, of which `DISPLAY10` is the part worth showing.
#[cfg_attr(not(windows), allow(dead_code))]
pub(crate) fn short_name(name: &str) -> String {
    name.trim_start_matches(r"\\.\").trim().to_string()
}

/// The list a helper is given: the main display first, and always one that
/// is the main one. An X server may mark none, and then the first listed is
/// the one this app treats as main.
pub(crate) fn listing(all: Vec<HostDisplay>) -> Vec<HostDisplay> {
    let mut all = crate::main_first(all, |d| d.primary);
    if let Some(first) = all.first_mut() {
        first.primary = true;
    }
    all
}

/// The display a helper asked for, or why it cannot be shown.
pub(crate) fn asked(all: &[HostDisplay], id: u32) -> Result<&HostDisplay> {
    all.iter()
        .find(|d| d.id == id)
        .context("That display is not connected to this computer any more")
}

/// The display to show when the one shown may be gone: itself if it is still
/// there, the one of the same name if the system numbered its displays anew,
/// as Windows can when the arrangement changes, and otherwise the main one.
pub(crate) fn still<'a>(all: &'a [HostDisplay], id: u32, name: &str) -> Option<&'a HostDisplay> {
    all.iter()
        .find(|d| d.id == id)
        .or_else(|| all.iter().find(|d| !name.is_empty() && d.name == name))
        .or_else(|| all.iter().find(|d| d.primary))
        .or(all.first())
}

/// The pixel `part` of the way, from 0 to 1, along a display's side that
/// starts at `origin` and is `size` long. Never past its last pixel.
pub(crate) fn along(origin: i32, size: u32, part: f32) -> i32 {
    origin + (part * size.saturating_sub(1) as f32).round() as i32
}

/// The pixel `at` along a side of the whole desktop, which starts at
/// `origin` and is `size` long, in the 65536 steps Windows divides that side
/// into. It aims for the middle of the pixel, so Windows' rounding down
/// lands on it exactly for a desktop up to 32768 pixels long.
#[cfg_attr(not(windows), allow(dead_code))]
fn desk_steps(at: i32, origin: i32, size: i32) -> i32 {
    let size = i64::from(size.max(1));
    let pixel = (i64::from(at) - i64::from(origin)).clamp(0, size - 1);
    ((pixel * 65536 + 32768) / size) as i32
}

/// The displays there are, the main one first. Kept to what one cheap call a
/// display answers, since it is asked on the thread that types.
#[cfg(windows)]
pub(crate) fn listed() -> Result<Vec<HostDisplay>> {
    use windows::Win32::Foundation::{LPARAM, RECT};
    use windows::Win32::Graphics::Gdi::{EnumDisplayMonitors, HDC, HMONITOR};
    use windows::core::BOOL;
    unsafe extern "system" fn each(monitor: HMONITOR, _: HDC, _: *mut RECT, ids: LPARAM) -> BOOL {
        // SAFETY: the vector below, which outlives the enumeration.
        unsafe { &mut *(ids.0 as *mut Vec<u32>) }.push(monitor.0 as u32);
        BOOL(1)
    }
    crate::dpi_aware();
    let mut ids: Vec<u32> = Vec::new();
    // SAFETY: the callback runs only during the call, on this thread.
    unsafe { EnumDisplayMonitors(None, None, Some(each), LPARAM(&raw mut ids as isize)) }
        .ok()
        .context("Cannot list the displays")?;
    Ok(listing(ids.into_iter().filter_map(at).collect()))
}

/// Where the display with this ID is, or `None` once it is gone.
#[cfg(windows)]
pub(crate) fn at(id: u32) -> Option<HostDisplay> {
    use windows::Win32::Graphics::Gdi::{GetMonitorInfoW, HMONITOR, MONITORINFOEXW};
    /// `MONITORINFOF_PRIMARY`.
    const PRIMARY: u32 = 1;
    let mut info = MONITORINFOEXW::default();
    info.monitorInfo.cbSize = size_of::<MONITORINFOEXW>() as u32;
    // A monitor handle has 32 bits that count, extended by their sign.
    let monitor = HMONITOR(id as i32 as isize as *mut _);
    // SAFETY: the structure says its own size. A handle that is not a
    // monitor's any more is refused.
    if !unsafe { GetMonitorInfoW(monitor, (&raw mut info).cast()) }.as_bool() {
        return None;
    }
    let area = info.monitorInfo.rcMonitor;
    let end = info.szDevice.iter().position(|&c| c == 0);
    let name = String::from_utf16_lossy(&info.szDevice[..end.unwrap_or(info.szDevice.len())]);
    Some(HostDisplay {
        id,
        name: short_name(&name),
        x: area.left,
        y: area.top,
        width: (area.right - area.left).max(0) as u32,
        height: (area.bottom - area.top).max(0) as u32,
        primary: info.monitorInfo.dwFlags & PRIMARY != 0,
    })
}

/// The displays there are, the main one first. Sizes are in points, as their
/// places are, so the two fit together.
#[cfg(target_os = "macos")]
pub(crate) fn listed() -> Result<Vec<HostDisplay>> {
    let all = xcap::Monitor::all()?
        .into_iter()
        .map(|m| {
            Ok(HostDisplay {
                id: m.id()?,
                // The name in System Settings comes from AppKit, which wants
                // the main thread. This is the one the display list shows.
                name: if m.is_builtin()? {
                    "Built-in display".into()
                } else {
                    m.name()?
                },
                x: m.x()?,
                y: m.y()?,
                width: m.width()?,
                height: m.height()?,
                primary: m.is_primary()?,
            })
        })
        .collect::<Result<_>>()?;
    Ok(listing(all))
}

/// Move the pointer to a pixel anywhere on the desktop.
///
/// enigo counts in steps of the main display. Past its edges each step is a
/// little off, more with every display in between, until a move to the edge
/// of a far display lands on the next one. Counting across the whole desktop
/// is exact everywhere.
#[cfg(windows)]
pub(crate) fn move_pointer(x: i32, y: i32) -> Result<()> {
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
        INPUT, INPUT_0, INPUT_MOUSE, MOUSEEVENTF_ABSOLUTE, MOUSEEVENTF_MOVE,
        MOUSEEVENTF_VIRTUALDESK, MOUSEINPUT, SendInput,
    };
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        GetSystemMetrics, SM_CXVIRTUALSCREEN, SM_CYVIRTUALSCREEN, SM_XVIRTUALSCREEN,
        SM_YVIRTUALSCREEN,
    };
    // SAFETY: no pointers.
    let (left, top, width, height) = unsafe {
        (
            GetSystemMetrics(SM_XVIRTUALSCREEN),
            GetSystemMetrics(SM_YVIRTUALSCREEN),
            GetSystemMetrics(SM_CXVIRTUALSCREEN),
            GetSystemMetrics(SM_CYVIRTUALSCREEN),
        )
    };
    let event = INPUT {
        r#type: INPUT_MOUSE,
        Anonymous: INPUT_0 {
            mi: MOUSEINPUT {
                dx: desk_steps(x, left, width),
                dy: desk_steps(y, top, height),
                mouseData: 0,
                dwFlags: MOUSEEVENTF_MOVE | MOUSEEVENTF_ABSOLUTE | MOUSEEVENTF_VIRTUALDESK,
                time: 0,
                // Marked as enigo marks its own.
                dwExtraInfo: enigo::EVENT_MARKER as usize,
            },
        },
    };
    // SAFETY: one event, with its size.
    let sent = unsafe { SendInput(1, &event, size_of::<INPUT>() as i32) };
    anyhow::ensure!(
        sent == 1,
        "Windows did not take the pointer move: {}",
        std::io::Error::last_os_error()
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn display(
        id: u32,
        name: &str,
        at: (i32, i32),
        size: (u32, u32),
        primary: bool,
    ) -> HostDisplay {
        HostDisplay {
            id,
            name: name.into(),
            x: at.0,
            y: at.1,
            width: size.0,
            height: size.1,
            primary,
        }
    }
    fn ids(all: &[HostDisplay]) -> Vec<u32> {
        all.iter().map(|d| d.id).collect()
    }

    #[test]
    fn names_lose_the_device_prefix_only() {
        assert_eq!(short_name(r"\\.\DISPLAY10"), "DISPLAY10");
        assert_eq!(short_name("HDMI-1"), "HDMI-1");
        assert_eq!(short_name(""), "");
    }

    #[test]
    fn the_list_starts_with_the_main_display_and_always_has_one() {
        let all = listing(vec![
            display(1, "DISPLAY1", (-800, 0), (800, 480), false),
            display(2, "DISPLAY2", (1920, 0), (1280, 720), false),
            display(3, "DISPLAY3", (0, 0), (1920, 1080), true),
        ]);
        assert_eq!(ids(&all), [3, 1, 2]);
        assert_eq!(all.iter().filter(|d| d.primary).count(), 1);
        // None marked, as an X server may leave it.
        let all = listing(vec![
            display(7, "A", (0, 0), (800, 600), false),
            display(8, "B", (800, 0), (800, 600), false),
        ]);
        assert_eq!(ids(&all), [7, 8]);
        assert!(all[0].primary && !all[1].primary);
        assert!(listing(Vec::new()).is_empty());
    }

    #[test]
    fn a_display_that_is_not_there_is_refused() {
        let all = [display(3, "DISPLAY3", (0, 0), (1920, 1080), true)];
        assert_eq!(asked(&all, 3).unwrap().id, 3);
        let error = asked(&all, 4).unwrap_err().to_string();
        assert!(error.contains("not connected"), "{error}");
        assert!(asked(&[], 3).is_err());
    }

    #[test]
    fn a_display_that_went_gives_way_to_the_main_one() {
        let all = [
            display(3, "DISPLAY3", (0, 0), (1920, 1080), true),
            display(5, "DISPLAY2", (1920, 0), (1280, 720), false),
        ];
        // Still there, whatever it is called now.
        assert_eq!(still(&all, 5, "").unwrap().id, 5);
        // The same display under a new number.
        assert_eq!(still(&all, 9, "DISPLAY2").unwrap().id, 5);
        // Gone.
        assert_eq!(still(&all, 9, "DISPLAY7").unwrap().id, 3);
        // A display without a name is not taken for another without one.
        let unnamed = [all[0].clone(), display(6, "", (0, 1080), (800, 600), false)];
        assert_eq!(still(&unnamed, 9, "").unwrap().id, 3);
        assert!(still(&[], 9, "DISPLAY2").is_none());
    }

    #[test]
    fn a_pointer_stays_on_its_display_left_of_and_above_the_main_one() {
        // Left of the main display, and above it.
        assert_eq!(along(-2560, 2560, 0.0), -2560);
        assert_eq!(along(-2560, 2560, 1.0), -1);
        assert_eq!(along(-1440, 1440, 0.5), -720);
        // Right of it.
        assert_eq!(along(1920, 1280, 0.0), 1920);
        assert_eq!(along(1920, 1280, 1.0), 3199);
        // A display with no size does not move the pointer off its corner.
        assert_eq!(along(-5, 0, 1.0), -5);
    }

    #[test]
    fn every_pixel_of_the_desktop_can_be_pointed_at() {
        // What Windows does with the steps it is given.
        let lands = |steps: i32, origin: i32, size: i32| {
            origin + (i64::from(steps) * i64::from(size) / 65536) as i32
        };
        for (origin, size) in [(0, 1920), (-2560, 6400), (-1440, 3600), (-3840, 11520)] {
            for at in origin..origin + size {
                let steps = desk_steps(at, origin, size);
                assert!((0..65536).contains(&steps), "{at} gave {steps}");
                assert_eq!(lands(steps, origin, size), at, "from {origin}, {size} long");
            }
        }
        // Beyond the desktop is its edge.
        assert_eq!(lands(desk_steps(-9, 0, 1920), 0, 1920), 0);
        assert_eq!(lands(desk_steps(5000, 0, 1920), 0, 1920), 1919);
    }
}
