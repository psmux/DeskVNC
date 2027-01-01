use anyhow::{Context, Result, ensure};
use boundary_session::{
    Button, Desktop, Frame, HostDisplays, Input, InputTrouble, InputUnavailable, Key, Rect,
};
use enigo::{Axis, Coordinate, Direction, Enigo, Keyboard, Mouse, NewConError, Settings};
#[cfg(not(target_os = "linux"))]
use xcap::Monitor;

pub mod clipboard;
mod damage;
#[cfg(windows)]
mod dxgi;
#[cfg(target_os = "linux")]
mod linux;
mod place;
mod retry;
#[cfg(target_os = "linux")]
pub use linux::broker::{kms_frame, kms_probe, kms_serve};
#[cfg(target_os = "linux")]
pub use linux::notify::{Notification, notify};

/// The Wayland sign in screen's screen and input, as the Linux service
/// reads and drives them as root, reached over the socket at `path`.
#[cfg(target_os = "linux")]
pub fn open_brokered(path: &str) -> Result<Box<dyn Desktop>> {
    Ok(Box::new(linux::broker::Brokered::connect(path)?))
}
/// A line to show beside Allow viewing and control where the desktop asks
/// again before input is allowed, as GNOME on Wayland does with a switch
/// that starts off. `None` where the answer in the app is enough.
pub fn control_hint() -> Option<&'static str> {
    #[cfg(target_os = "linux")]
    {
        linux::control_hint()
    }
    #[cfg(not(target_os = "linux"))]
    {
        None
    }
}
/// A line for the person when the screen shared now came back from a
/// remembered permission that leaves the clipboard out, as a GNOME grant
/// saved by Support 0.34 does. Sharing again with the desktop's prompt
/// fixes it; see [`forget_screen_grant`]. `None` everywhere else.
pub fn clipboard_left_out() -> Option<&'static str> {
    #[cfg(target_os = "linux")]
    {
        linux::portal::clipboard_left_out()
    }
    #[cfg(not(target_os = "linux"))]
    {
        None
    }
}
/// Forget the screen sharing permission the desktop remembered, so the next
/// share asks the person again. Linux on Wayland only; nothing elsewhere.
pub fn forget_screen_grant() {
    #[cfg(target_os = "linux")]
    linux::portal::forget_grant();
}
/// Name the app to the desktop, for what it holds while a screen is
/// shared. Linux only; elsewhere there is nothing to name.
pub fn set_app_id(id: &'static str) {
    #[cfg(target_os = "linux")]
    linux::portal::set_app_id(id);
    #[cfg(not(target_os = "linux"))]
    let _ = id;
}
#[cfg(windows)]
mod mf;
#[cfg(any(windows, test))]
mod route;
#[cfg(target_os = "macos")]
mod sck;
#[cfg(windows)]
pub mod secure;
#[cfg(any(windows, test))]
mod secure_wire;
#[cfg(windows)]
pub mod system;
pub mod video;
#[cfg(target_os = "macos")]
mod vt;

#[derive(Clone)]
pub struct Display {
    pub id: u32,
    pub name: String,
}
/// Make this process see physical pixels on a scaled Windows display.
///
/// Windows gives a process that has not declared DPI awareness a scaled down
/// screen and rescales its coordinates. Capture then reports physical pixels
/// while a pointer move is read as scaled ones, so on a 200% display a click at
/// a quarter of the way across landed half way across. The support app's window
/// declared awareness by accident of its toolkit; a background host does not
/// have one, so it is declared here, once, for whatever process uses this
/// crate. Declaring it again, or after a toolkit did, is refused by Windows and
/// harmless.
fn dpi_aware() {
    #[cfg(windows)]
    {
        use windows_sys::Win32::UI::HiDpi::{
            DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, SetProcessDpiAwarenessContext,
        };
        static ONCE: std::sync::Once = std::sync::Once::new();
        // SAFETY: a process wide setting with no pointers passed.
        ONCE.call_once(|| unsafe {
            SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        });
    }
}

/// Put the display the system calls its main one at the front, and leave the
/// rest in the order the system gave.
///
/// Everything that needs one display takes the first. Windows lists them in
/// the order of its adapters, and a virtual display or a second screen can come
/// before the one with the taskbar, so a helper used to get that one.
fn main_first<T>(mut all: Vec<T>, main: impl Fn(&T) -> bool) -> Vec<T> {
    all.sort_by_key(|d| !main(d));
    all
}

/// The displays that can be shared, the main one first.
pub fn displays() -> Result<Vec<Display>> {
    #[cfg(target_os = "linux")]
    return Ok(linux::displays()?
        .into_iter()
        .map(|(id, name)| Display { id, name })
        .collect());
    #[cfg(not(target_os = "linux"))]
    dpi_aware();
    #[cfg(not(target_os = "linux"))]
    main_first(Monitor::all()?, |m| m.is_primary().unwrap_or(false))
        .into_iter()
        .map(|m| {
            Ok(Display {
                id: m.id()?,
                name: format!("{} ({} × {})", m.name()?, m.width()?, m.height()?),
            })
        })
        .collect()
}
/// The primary display, for a computer nobody is at, chosen when a helper
/// arrives rather than when listening starts. A Mac whose screen has gone to
/// sleep lists no display at all, so a copy started then used to give up on
/// unattended access for good; this wakes the screen and asks again.
pub fn open_primary() -> Result<Box<dyn Desktop>> {
    open(primary_display()?)
}
fn primary_display() -> Result<u32> {
    let first = || displays().ok().and_then(|all| all.first().map(|d| d.id));
    if let Some(id) = first() {
        return Ok(id);
    }
    wake_screen();
    for _ in 0..30 {
        std::thread::sleep(std::time::Duration::from_millis(100));
        if let Some(id) = first() {
            return Ok(id);
        }
    }
    anyhow::bail!("No display found to share. The screen may be switched off")
}
/// Wake a sleeping screen the way a key press would.
fn wake_screen() {
    #[cfg(target_os = "macos")]
    let _ = std::process::Command::new("/usr/bin/caffeinate")
        .args(["-u", "-t", "5"])
        .spawn();
}
pub fn open(id: u32) -> Result<Box<dyn Desktop>> {
    dpi_aware();
    ensure!(
        screen_permission(),
        "Allow this app in System Settings > Privacy & Security > Screen & System Audio Recording, then reopen the app"
    );
    let awake = Awake::hold();
    let screen = Capturer::new(id)?;
    Ok(Box::new(NativeDesktop {
        #[cfg(target_os = "linux")]
        remote: screen.linux.remote(),
        screen,
        enigo: retry::Retry::default(),
        buttons: Vec::new(),
        keys: Vec::new(),
        clipboard: clipboard::Clipboard::new(),
        #[cfg(windows)]
        threaded: None,
        _awake: awake,
    }))
}
/// The screen at its size in points, not Retina pixels.
///
/// A 5K iMac has four times as many pixels as points. Asking for all of them
/// took 110 ms on a 2020 i5 and 58 ms on an i9, then the copy and the shrink
/// to 1920 wide came on top; at point size the window server scales on the
/// GPU and the same capture takes 35 ms and 17 ms. The screen goes out at no
/// more than 1920 wide either way, so nothing a helper can see is lost.
#[cfg(target_os = "macos")]
fn capture_pixels(monitor: &Monitor) -> Result<(u32, u32, Vec<u8>)> {
    #[allow(deprecated)]
    use objc2_core_graphics::CGWindowListCreateImage;
    use objc2_core_graphics::{
        CGDataProvider, CGDisplayBounds, CGImage, CGWindowImageOption, CGWindowListOption,
    };
    const FAILED: &str = "Screen capture failed. Check Screen Recording permission";
    // Deprecated for ScreenCaptureKit, but still what works on every macOS
    // this app supports, and the call xcap itself makes.
    #[allow(deprecated)]
    let image = CGWindowListCreateImage(
        CGDisplayBounds(monitor.id()?),
        CGWindowListOption::OptionAll,
        0,
        CGWindowImageOption::NominalResolution,
    )
    .context(FAILED)?;
    let (width, height) = (CGImage::width(Some(&image)), CGImage::height(Some(&image)));
    let stride = CGImage::bytes_per_row(Some(&image));
    ensure!(
        width > 0
            && height > 0
            && CGImage::bits_per_pixel(Some(&image)) == 32
            && stride >= width * 4,
        FAILED
    );
    let data = CGDataProvider::data(CGImage::data_provider(Some(&image)).as_deref())
        .context(FAILED)?
        .to_vec();
    ensure!(data.len() >= stride * height, FAILED);
    // Drop the padding at the end of each row and turn BGRA into RGBA in
    // one pass.
    let mut rgba = Vec::with_capacity(width * height * 4);
    for row in data.chunks_exact(stride).take(height) {
        rgba.extend(
            row[..width * 4]
                .as_chunks::<4>()
                .0
                .iter()
                .flat_map(|p| [p[2], p[1], p[0], 255]),
        );
    }
    Ok((width as u32, height as u32, rgba))
}
#[cfg(windows)]
fn capture_pixels(monitor: &Monitor) -> Result<(u32, u32, Vec<u8>)> {
    // Windows has no Screen Recording permission. This fails on a desktop
    // the program cannot see, such as the secure desktop of a UAC prompt,
    // and for a moment while the input desktop switches.
    let pixels = monitor.capture_image().context("Screen capture failed")?;
    let (width, height) = pixels.dimensions();
    Ok((width, height, pixels.into_raw()))
}

/// The display xcap knows by this ID, if it is still connected.
#[cfg(not(target_os = "linux"))]
fn find_monitor(id: u32) -> Result<Monitor> {
    Monitor::all()?
        .into_iter()
        .find(|m| m.id().ok() == Some(id))
        .context("The selected display is no longer connected")
}

/// The whole of a screen as a rectangle.
#[cfg(windows)]
fn whole_rect(frame: &Frame) -> Rect {
    Rect {
        x: 0,
        y: 0,
        width: frame.width,
        height: frame.height,
    }
}

/// Screens larger than this are shrunk to fit before they are sent.
const MAX_WIDTH: u32 = 1920;
const MAX_HEIGHT: u32 = 1200;

/// The size a `width` by `height` screen is sent at: itself if it fits in
/// `max`, otherwise shrunk to fit with its shape kept.
fn fit(width: u32, height: u32, max: (u32, u32)) -> (u32, u32) {
    if width <= max.0 && height <= max.1 {
        return (width, height);
    }
    let scale = (max.0 as f64 / width as f64).min(max.1 as f64 / height as f64);
    (
        ((width as f64 * scale).round() as u32).max(1),
        ((height as f64 * scale).round() as u32).max(1),
    )
}

/// How long a Windows capture waits for the desktop to be drawn before it
/// says nothing changed, as the Mac stream does.
#[cfg(windows)]
const DUPLICATION_WAIT_MS: u32 = 8;
/// How long the first picture from a new duplication may take.
#[cfg(windows)]
const DUPLICATION_FIRST_MS: u32 = 100;
/// How often to try Desktop Duplication again where it failed to start, as
/// in a remote desktop session, where it never will, or on the secure
/// desktop, where it will once the desktop switches back.
#[cfg(windows)]
const DUPLICATION_RETRY: std::time::Duration = std::time::Duration::from_secs(1);
/// For this long after the input desktop switched, as to and from a UAC
/// prompt, a duplication that cannot be had yet is tried again every
/// [`SWITCH_RETRY`], no picture is taken the slow way, which comes out black
/// or fails while the new desktop is being drawn, and a black picture is
/// held back. Waiting the whole [`DUPLICATION_RETRY`] made a prompt take a
/// second to show.
#[cfg(windows)]
const SWITCH_GRACE: std::time::Duration = std::time::Duration::from_millis(1500);
#[cfg(windows)]
const SWITCH_RETRY: std::time::Duration = std::time::Duration::from_millis(10);

/// One display's screen, captured and shrunk to the size it is sent at.
///
/// Opening one does not check for permission, which is [`open`]'s job: on a
/// Mac without it the picture is the wallpaper alone, at the same cost, which
/// is what makes this usable for timing a machine over SSH.
pub struct Capturer {
    /// The display shown, or on Windows the one that is shown again once the
    /// secure desktop is gone (see [`Self::target`]).
    #[cfg(not(target_os = "linux"))]
    monitor: Monitor,
    /// Its name, to know it by if Windows gives it another handle.
    #[cfg(windows)]
    name: String,
    /// When it was last seen to be connected.
    #[cfg(windows)]
    seen: Option<std::time::Instant>,
    /// X11 through shared memory, or a Wayland portal stream.
    #[cfg(target_os = "linux")]
    linux: linux::Screen,
    resizer: fast_image_resize::Resizer,
    /// A ScreenCaptureKit stream, where one could be started.
    #[cfg(target_os = "macos")]
    stream: Option<sck::Stream>,
    /// Desktop Duplication, once it has started on the capturing thread.
    #[cfg(windows)]
    duplication: Option<dxgi::Duplication>,
    /// When starting Desktop Duplication last failed.
    #[cfg(windows)]
    retry: Option<std::time::Instant>,
    /// Why Desktop Duplication last stopped or would not start.
    #[cfg(windows)]
    trouble: Option<String>,
    /// The way to the SYSTEM copy the service runs, which shows the secure
    /// desktop. Only in the app the person runs: a copy that follows the
    /// input desktop itself needs none.
    #[cfg(windows)]
    link: Option<secure::Linker>,
    /// The secure desktop has the input, and screens come over the link.
    #[cfg(windows)]
    away: bool,
    /// The next screen asked over the link must be all of it.
    #[cfg(windows)]
    away_whole: bool,
    /// When the input desktop last switched.
    #[cfg(windows)]
    switched: Option<std::time::Instant>,
    /// A black screen was held back after a switch: the next one handed
    /// over is new all over.
    #[cfg(windows)]
    withheld: bool,
    /// No screen of this display was handed over yet. Windows can hand a new
    /// duplication a black one before the first that is drawn, which showed
    /// as a flash when a helper switched displays.
    #[cfg(windows)]
    first: bool,
    /// The helper may see and use the secure desktop through the SYSTEM
    /// copy. When not, the last picture stays up while it shows.
    #[cfg(windows)]
    secure_allowed: bool,
    /// The helper may type past an elevated window through the SYSTEM copy.
    #[cfg(windows)]
    elevated_allowed: bool,
    /// Whether to try a stream or a duplication at all.
    #[cfg_attr(not(windows), allow(dead_code))]
    accelerated: bool,
    /// What changed in the last screen handed over, where the backend said.
    damage: Option<Vec<Rect>>,
    /// The last screen, for a caller that wants one whether or not it changed.
    last: Option<Frame>,
    /// The largest screen handed over; larger ones are shrunk to fit.
    max: (u32, u32),
}
impl Capturer {
    pub fn new(id: u32) -> Result<Self> {
        Self::with(id, true, (MAX_WIDTH, MAX_HEIGHT))
    }
    /// A capturer that asks for a whole picture on every call, as before
    /// there were streams, for timing the two against each other.
    pub fn polling(id: u32) -> Result<Self> {
        Self::with(id, false, (MAX_WIDTH, MAX_HEIGHT))
    }
    /// A capturer that shrinks screens to fit `max` rather than the size
    /// they are sent at, so shrinking can be timed on a screen that fits.
    pub fn sized(id: u32, accelerated: bool, max: (u32, u32)) -> Result<Self> {
        Self::with(id, accelerated, max)
    }
    fn with(id: u32, accelerated: bool, max: (u32, u32)) -> Result<Self> {
        dpi_aware();
        #[cfg(not(target_os = "linux"))]
        let monitor = find_monitor(id)?;
        Ok(Self {
            #[cfg(target_os = "macos")]
            stream: accelerated
                .then(|| sck::Stream::open(id, max).ok())
                .flatten(),
            max,
            #[cfg(windows)]
            duplication: None,
            #[cfg(windows)]
            retry: None,
            #[cfg(windows)]
            trouble: None,
            #[cfg(windows)]
            link: (accelerated && !system::following() && !system::remote_session()).then(|| {
                let mut link = secure::Linker::default();
                link.warm();
                link
            }),
            #[cfg(windows)]
            away: false,
            #[cfg(windows)]
            away_whole: false,
            #[cfg(windows)]
            switched: None,
            #[cfg(windows)]
            withheld: false,
            #[cfg(windows)]
            first: true,
            #[cfg(windows)]
            secure_allowed: true,
            #[cfg(windows)]
            elevated_allowed: true,
            accelerated,
            #[cfg(windows)]
            name: place::at(id).map(|d| d.name).unwrap_or_default(),
            #[cfg(windows)]
            seen: None,
            #[cfg(not(target_os = "linux"))]
            monitor,
            #[cfg(target_os = "linux")]
            linux: linux::Screen::open(id, accelerated)?,
            resizer: fast_image_resize::Resizer::new(),
            damage: None,
            last: None,
        })
    }
    /// The computer's displays, the main one first, where one of them can be
    /// chosen here. `None` on Wayland, where the person chose in the
    /// desktop's own prompt, in a remote desktop session, whose displays are
    /// the other computer's, and while no display is on.
    fn displays(&self) -> Option<HostDisplays> {
        #[cfg(windows)]
        if system::remote_session() {
            return None;
        }
        #[cfg(target_os = "linux")]
        let displays = self.linux.displays()?.ok()?;
        #[cfg(not(target_os = "linux"))]
        let displays = place::listed().ok()?;
        #[cfg(windows)]
        let name = self.name.as_str();
        #[cfg(not(windows))]
        let name = "";
        // One that was unplugged a moment ago is about to give way, and this
        // says already to which.
        let shown = place::still(&displays, self.shown()?, name)?.id;
        Some(HostDisplays { displays, shown })
    }
    /// The display shown, or that is shown again once the secure desktop is
    /// gone.
    fn shown(&self) -> Option<u32> {
        #[cfg(target_os = "linux")]
        return self.linux.shown();
        #[cfg(not(target_os = "linux"))]
        self.monitor.id().ok()
    }
    /// Show another display from now on. What a helper may do, the way to
    /// the SYSTEM copy and whether the secure desktop is up all stay. On an
    /// error this goes on showing what it did.
    fn show(&mut self, id: u32) -> Result<()> {
        let now = self
            .displays()
            .context("This computer cannot switch displays")?;
        place::asked(&now.displays, id)?;
        #[cfg(target_os = "linux")]
        {
            self.linux = linux::Screen::open(id, self.accelerated)?;
            self.forget();
        }
        #[cfg(not(target_os = "linux"))]
        self.take(find_monitor(id)?)?;
        Ok(())
    }
    /// Nothing of the display shown before is handed over again.
    fn forget(&mut self) {
        self.last = None;
        self.damage = None;
    }
    /// Capture `monitor` from now on.
    #[cfg(windows)]
    fn take(&mut self, monitor: Monitor) -> Result<()> {
        self.name = place::at(monitor.id()?).map(|d| d.name).unwrap_or_default();
        self.monitor = monitor;
        self.seen = None;
        // A new one is opened by the next capture, on the thread that does
        // it. Two displays can be duplicated at once, so the old one going
        // after the new one was found is soon enough.
        self.duplication = None;
        self.retry = None;
        self.withheld = false;
        self.first = true;
        self.away_whole = true;
        self.forget();
        Ok(())
    }
    /// Capture `monitor` from now on, once there is a picture of it.
    #[cfg(target_os = "macos")]
    fn take(&mut self, monitor: Monitor) -> Result<()> {
        let id = monitor.id()?;
        let stream = self
            .accelerated
            .then(|| sck::Stream::open(id, self.max).ok())
            .flatten();
        if stream.is_none() {
            capture_pixels(&monitor)?;
        }
        self.stream = stream;
        self.monitor = monitor;
        self.forget();
        Ok(())
    }
    /// The display to capture right now. The secure desktop is shown from
    /// the main one, which is where Windows puts its prompts, and the chosen
    /// display comes back after it: moving from one desktop to the other
    /// drops the duplication, and the next one is opened for this.
    #[cfg(windows)]
    fn target(&self) -> Monitor {
        if system::following()
            && system::attached_secure()
            && let Some(main) = place::listed()
                .ok()
                .and_then(|all| all.first().map(|d| d.id))
            && let Ok(monitor) = find_monitor(main)
        {
            return monitor;
        }
        self.monitor.clone()
    }
    /// Move to the main display if the one shown was unplugged. Asked while
    /// there is no duplication, which an unplugged display loses, and once a
    /// second otherwise, in case it did not.
    #[cfg(windows)]
    fn stay_on_a_display(&mut self) {
        const EVERY: std::time::Duration = std::time::Duration::from_secs(1);
        if self.duplication.is_some() && self.seen.is_some_and(|t| t.elapsed() < EVERY) {
            return;
        }
        self.seen = Some(std::time::Instant::now());
        let Ok(id) = self.monitor.id() else { return };
        if place::at(id).is_some() {
            return;
        }
        let Ok(all) = place::listed() else { return };
        if let Some(next) = place::still(&all, id, &self.name)
            && let Ok(monitor) = find_monitor(next.id)
            && self.take(monitor).is_ok()
        {
            eprintln!("The display shown is gone. Showing {} now", next.name);
        }
    }
    /// Move to the main display if the one shown was unplugged, which ends
    /// its stream. With every display asleep there is none to move to.
    #[cfg(target_os = "macos")]
    fn stay_on_a_display(&mut self) {
        let Ok(id) = self.monitor.id() else { return };
        let Ok(all) = place::listed() else { return };
        if let Some(next) = place::still(&all, id, "")
            && next.id != id
            && let Ok(monitor) = find_monitor(next.id)
            && self.take(monitor).is_ok()
        {
            eprintln!("The display shown is gone. Showing {} now", next.name);
        }
    }
    /// Whether screens come from a ScreenCaptureKit stream or Desktop
    /// Duplication, which hand over only changed screens.
    pub fn streaming(&self) -> bool {
        #[cfg(target_os = "macos")]
        return self.stream.is_some();
        #[cfg(windows)]
        return self.duplication.is_some();
        #[cfg(target_os = "linux")]
        true
    }
    /// How screens are captured, for logs and measurements.
    pub fn backend(&self) -> &'static str {
        #[cfg(target_os = "linux")]
        return self.linux.backend();
        #[cfg(not(target_os = "linux"))]
        if self.streaming() {
            "stream"
        } else {
            "pictures"
        }
    }
    /// The parts of the last screen [`Self::capture_changed`] handed over
    /// that changed since the one before, in that screen's pixels. `None`
    /// when the backend did not say, and the screens must be compared.
    pub fn capture_damage(&self) -> Option<Vec<Rect>> {
        self.damage.clone()
    }
    /// Why screens are not streamed, where that is known.
    pub fn trouble(&self) -> Option<String> {
        #[cfg(windows)]
        return self.trouble.clone();
        #[cfg(not(windows))]
        None
    }
    /// The screen, changed or not.
    pub fn capture(&mut self) -> Result<Frame> {
        match self.capture_changed()? {
            Some(frame) => Ok(frame),
            None => self.previous().context("No screen yet"),
        }
    }
    /// The last screen handed over.
    fn previous(&self) -> Option<Frame> {
        #[cfg(windows)]
        if self.last.is_none() {
            return self.duplication.as_ref().and_then(|d| d.picture()).cloned();
        }
        self.last.clone()
    }
    /// The screen if it changed since the last call.
    pub fn capture_changed(&mut self) -> Result<Option<Frame>> {
        self.damage = None;
        #[cfg(windows)]
        return self.capture_windows();
        #[cfg(not(windows))]
        self.capture_other()
    }
    /// The screen if it changed, on Windows, where the input desktop can
    /// switch under the capture: to a UAC prompt, the lock screen or the
    /// Ctrl+Alt+Del screen and back. A switch never ends the session: the
    /// last screen stays up until there is a picture of the new desktop.
    #[cfg(windows)]
    fn capture_windows(&mut self) -> Result<Option<Frame>> {
        if self.away {
            match system::on_person_desktop() {
                Some(true) => self.come_back(),
                _ => return Ok(self.secure_frame()),
            }
        }
        self.stay_on_a_display();
        // Held back a black screen and nothing better came: take the
        // screen the slow way, which is drawn by now.
        if self.withheld && !self.switching() {
            self.withheld = false;
            if let Ok(frame) = self.grab() {
                self.last = Some(frame.clone());
                return Ok(Some(frame));
            }
        }
        if let Some(changed) = self.duplicated() {
            let Some((frame, damage)) = changed else {
                self.damage = Some(Vec::new());
                return Ok(None);
            };
            let first = std::mem::take(&mut self.first);
            if (first || self.switching()) && secure_wire::black(&frame) {
                // Captured before the desktop or display switched to was
                // drawn. Held back once for a display: the next one is taken
                // the slow way, and is the truth even if it is black.
                self.hold_black();
                return Ok(None);
            }
            let damage = if std::mem::take(&mut self.withheld) {
                vec![Rect {
                    x: 0,
                    y: 0,
                    width: frame.width,
                    height: frame.height,
                }]
            } else {
                damage
            };
            if frame.width > self.max.0 || frame.height > self.max.1 {
                // The GPU could not shrink it.
                let from = (frame.width, frame.height);
                let frame = self.shrink(frame)?;
                let to = (frame.width, frame.height);
                self.damage = Some(damage::tidy(
                    damage.into_iter().map(|r| damage::scale(r, from, to)),
                    to.0,
                    to.1,
                ));
                self.last = Some(frame.clone());
                return Ok(Some(frame));
            }
            // The duplication keeps the picture itself. A second copy of a
            // 1920 by 1080 screen took 1.6 ms of an i7-8750H, a third of
            // the whole capture, for a picture that is rarely asked for.
            self.damage = Some(damage);
            self.last = None;
            return Ok(Some(frame));
        }
        // No duplication: lost at a switch, or none to be had here.
        if self.link.is_some() && system::on_person_desktop() == Some(false) {
            self.go_away();
            return Ok(self.secure_frame());
        }
        if self.switching() {
            self.damage = Some(Vec::new());
            return Ok(None);
        }
        match self.grab() {
            Ok(frame) => {
                self.last = Some(frame.clone());
                Ok(Some(frame))
            }
            Err(_) if self.link.is_some() && system::on_person_desktop() == Some(false) => {
                self.go_away();
                Ok(self.secure_frame())
            }
            Err(error) => Err(error),
        }
    }
    /// The screen if it changed, everywhere but Windows.
    #[cfg(not(windows))]
    fn capture_other(&mut self) -> Result<Option<Frame>> {
        #[cfg(target_os = "macos")]
        if let Some(stream) = &self.stream {
            match stream.next() {
                Ok(None) if self.last.is_some() => return Ok(None),
                Ok(Some(frame)) => {
                    self.last = Some(frame.clone());
                    return Ok(Some(frame));
                }
                // Stopped, as when the display went away: ask for pictures
                // instead, which says what is wrong if that fails too.
                Ok(None) | Err(_) => self.stream = None,
            }
        }
        #[cfg(target_os = "macos")]
        {
            self.stay_on_a_display();
            // A new stream starts with a screen of its own.
            if let Some(Ok(Some(frame))) = self.stream.as_ref().map(sck::Stream::next) {
                self.last = Some(frame.clone());
                return Ok(Some(frame));
            }
        }
        #[cfg(target_os = "linux")]
        {
            let Some(raw) = self.linux.next()? else {
                self.damage = Some(Vec::new());
                return Ok(None);
            };
            let from = (raw.width, raw.height);
            let frame = self.shrink(Frame {
                width: raw.width,
                height: raw.height,
                rgba: raw.rgba,
            })?;
            let to = (frame.width, frame.height);
            self.damage = raw.damage.map(|rects| {
                damage::tidy(
                    rects.into_iter().map(|r| damage::scale(r, from, to)),
                    to.0,
                    to.1,
                )
            });
            self.last = Some(frame.clone());
            Ok(Some(frame))
        }
        #[cfg(target_os = "macos")]
        {
            let frame = self.grab()?;
            self.last = Some(frame.clone());
            Ok(Some(frame))
        }
    }
    /// Whether the input desktop switched a moment ago.
    #[cfg(windows)]
    fn switching(&self) -> bool {
        self.switched.is_some_and(|t| t.elapsed() < SWITCH_GRACE)
    }
    /// The input desktop just switched, as the thread capturing found when
    /// it followed it: whatever was duplicated showed the old one.
    #[cfg(windows)]
    fn desktop_moved(&mut self) {
        self.duplication = None;
        self.retry = None;
        self.switched = Some(std::time::Instant::now());
    }
    /// A black screen came after a switch. It is not handed over, and the
    /// next screen is read whole.
    #[cfg(windows)]
    fn hold_black(&mut self) {
        self.withheld = true;
        self.damage = Some(Vec::new());
        if let Some(duplication) = self.duplication.as_mut() {
            duplication.refresh();
        }
    }
    /// The secure desktop took the input: its screens come from the SYSTEM
    /// copy from now on.
    #[cfg(windows)]
    fn go_away(&mut self) {
        eprintln!("The secure desktop has the input");
        self.away = true;
        self.away_whole = true;
        self.duplication = None;
        self.retry = None;
        self.switched = Some(std::time::Instant::now());
    }
    /// The person's own desktop is back: capture it here again, at once.
    #[cfg(windows)]
    fn come_back(&mut self) {
        eprintln!("The person's own desktop has the input again");
        self.away = false;
        self.duplication = None;
        self.retry = None;
        self.switched = Some(std::time::Instant::now());
        if let Some(link) = self.link.as_mut() {
            link.leave();
        }
    }
    /// The secure desktop's screen from the SYSTEM copy, if it changed. With
    /// no SYSTEM copy to ask, the last screen stays up.
    #[cfg(windows)]
    fn secure_frame(&mut self) -> Option<Frame> {
        self.damage = Some(Vec::new());
        if !self.secure_allowed {
            // Not this helper's to see: the last picture stays up, and only
            // the person's own desktop coming back is looked for.
            if system::on_person_desktop() == Some(true) {
                self.come_back();
            }
            return None;
        }
        let link = self.link.as_mut()?;
        let whole = std::mem::take(&mut self.away_whole);
        match link.capture(whole) {
            Ok(secure::Got::Picture(frame, rects)) => {
                if self.switching() && secure_wire::black(&frame) {
                    self.away_whole = true;
                    self.withheld = true;
                    return None;
                }
                let first = std::mem::take(&mut self.withheld) || whole;
                let (frame, rects) = if frame.width > self.max.0 || frame.height > self.max.1 {
                    let frame = self.shrink(frame).ok()?;
                    let all = whole_rect(&frame);
                    (frame, vec![all])
                } else if first {
                    let all = whole_rect(&frame);
                    (frame, vec![all])
                } else {
                    (frame, rects)
                };
                self.damage = Some(rects);
                self.last = Some(frame.clone());
                Some(frame)
            }
            Ok(secure::Got::Nothing) => None,
            Ok(secure::Got::Normal) => {
                self.come_back();
                None
            }
            Err(error) => {
                self.trouble = Some(format!("{error:#}"));
                self.away_whole = true;
                None
            }
        }
    }
    /// Whether the screen shows a secure desktop.
    pub fn secure_desktop(&self) -> bool {
        #[cfg(windows)]
        return self.away || (system::following() && system::attached_secure());
        #[cfg(not(windows))]
        false
    }
    /// Deliver input through the SYSTEM copy, or say why it cannot be
    /// delivered at all. `None` to deliver it here. See `route.rs`: with
    /// every window allowed and the service there, every event goes through
    /// the SYSTEM copy; otherwise only what this process's own would lose.
    #[cfg(windows)]
    fn secure_input(&mut self, input: &Input) -> Option<Result<()>> {
        // The SYSTEM copies the service starts type everything themselves.
        if system::following() {
            return None;
        }
        let facts = route::Facts {
            away: self.away,
            secure_allowed: self.secure_allowed,
            elevated_allowed: self.elevated_allowed,
            link: self
                .link
                .as_ref()
                .map_or(route::Link::Absent, |l| l.state()),
        };
        let way = route::route(facts, secure::input_blocked);
        // Letting go of what this process holds down is never refused.
        if matches!(way, route::Way::Refused(_)) && matches!(input, Input::Release) {
            return None;
        }
        self.deliver(way, input)
    }
    #[cfg(windows)]
    fn deliver(&mut self, way: route::Way, input: &Input) -> Option<Result<()>> {
        let refused = |reason: &str| {
            Some(Err(InputUnavailable {
                trouble: InputTrouble::Other,
                reason: reason.into(),
            }
            .into()))
        };
        match way {
            route::Way::Direct => None,
            route::Way::Refused(why) => refused(match why {
                route::Refusal::SecureNotAllowed => SECURE_NOT_ALLOWED,
                route::Refusal::SecureNoService => SECURE_NO_SERVICE,
                route::Refusal::ElevatedNotAllowed => ELEVATED_NOT_ALLOWED,
                route::Refusal::ElevatedNoService => ELEVATED_NO_SERVICE,
            }),
            route::Way::Always => {
                let display = self.monitor.id().unwrap_or(0);
                let away = self.away;
                let link = self.link.as_mut()?;
                match link.input_always(display, self.secure_allowed, input.clone()) {
                    Ok(()) => Some(Ok(())),
                    Err(_) if link.state() == route::Link::Older => {
                        // An earlier service: as before it.
                        let facts = route::Facts {
                            away,
                            secure_allowed: self.secure_allowed,
                            elevated_allowed: self.elevated_allowed,
                            link: route::Link::Older,
                        };
                        let way = route::route(facts, secure::input_blocked);
                        self.deliver(way, input)
                    }
                    // The service is not there, or stopped: this process
                    // types where it can, and says why where it cannot.
                    Err(_) => match route::after_failure(away, secure::input_blocked) {
                        Some(_) => None,
                        None if away => refused(SECURE_OLD_SERVICE),
                        None => refused(ELEVATED_OLD_SERVICE),
                    },
                }
            }
            route::Way::Lent => {
                let away = self.away;
                // A SYSTEM copy this old points at the main display only, so
                // a click would land there and not on the display shown.
                // Keys go where the focus is, and letting go is never
                // refused.
                let points = matches!(
                    input,
                    Input::Move { .. } | Input::Button { down: true, .. } | Input::Scroll { .. }
                );
                if !away
                    && points
                    && self
                        .monitor
                        .id()
                        .ok()
                        .and_then(place::at)
                        .is_some_and(|d| !d.primary)
                {
                    return refused(ELEVATED_OLD_SERVICE);
                }
                let link = self.link.as_mut()?;
                match link.input(input.clone()) {
                    Ok(()) => Some(Ok(())),
                    Err(error) => {
                        // The reason is for the helper to act on; the
                        // system's own words go to the log only.
                        eprintln!("input through the service failed: {error:#}");
                        refused(if away {
                            SECURE_OLD_SERVICE
                        } else {
                            ELEVATED_OLD_SERVICE
                        })
                    }
                }
            }
        }
    }
    /// Hold this capturer to what one helper may do on the secure desktop
    /// and in elevated windows.
    pub fn limit(&mut self, secure_desktop: bool, elevated: bool) {
        #[cfg(windows)]
        {
            self.secure_allowed = secure_desktop;
            self.elevated_allowed = elevated;
        }
        #[cfg(not(windows))]
        let _ = (secure_desktop, elevated);
    }
    /// Let go of whatever the helper held down on the secure desktop.
    #[cfg(windows)]
    fn secure_release(&mut self) {
        if let Some(link) = self.link.as_mut() {
            link.release();
        }
    }
    /// A new screen from Desktop Duplication: `None` to capture another
    /// way, `Some(None)` when the desktop was not drawn, and otherwise the
    /// screen with what changed in it.
    #[cfg(windows)]
    fn duplicated(&mut self) -> Option<Option<(Frame, Vec<Rect>)>> {
        if !self.accelerated {
            return None;
        }
        if self.duplication.is_none() {
            let every = if self.switching() {
                SWITCH_RETRY
            } else {
                DUPLICATION_RETRY
            };
            if self.retry.is_some_and(|t| t.elapsed() < every) {
                return None;
            }
            self.retry = Some(std::time::Instant::now());
            // A remote desktop session has no display to duplicate.
            if system::remote_session() {
                self.trouble = Some("A remote desktop session".into());
                return None;
            }
            let id = self.target().id().ok()?;
            match dxgi::Duplication::open(id, self.max) {
                Ok(duplication) => self.duplication = Some(duplication),
                Err(e) => {
                    self.trouble = Some(format!("{e:#}"));
                    return None;
                }
            }
        }
        let duplication = self.duplication.as_mut()?;
        let fresh = duplication.fresh();
        let wait = if fresh {
            DUPLICATION_FIRST_MS
        } else {
            DUPLICATION_WAIT_MS
        };
        match duplication.next(wait) {
            Ok(Some((frame, damage))) => Some(Some((frame.clone(), damage))),
            // Nothing yet from a new duplication, and nothing to repeat.
            Ok(None) if fresh && self.last.is_none() => None,
            Ok(None) => Some(None),
            // The desktop switched or changed size: open a new duplication
            // at once, on whatever desktop has the input by then, and take
            // this picture the old way.
            Err(dxgi::Lost::Access) => {
                self.duplication = None;
                self.retry = None;
                self.switched = Some(std::time::Instant::now());
                self.trouble = Some("The desktop changed".into());
                None
            }
            Err(dxgi::Lost::Other(e)) => {
                self.duplication = None;
                self.trouble = Some(format!("{e:#}"));
                None
            }
        }
    }
    #[cfg(not(target_os = "linux"))]
    fn grab(&mut self) -> Result<Frame> {
        #[cfg(windows)]
        let (width, height, rgba) = capture_pixels(&self.target())?;
        #[cfg(target_os = "macos")]
        let (width, height, rgba) = capture_pixels(&self.monitor)?;
        self.shrink(Frame {
            width,
            height,
            rgba,
        })
    }
    /// The screen at no more than the size it is sent at.
    fn shrink(&mut self, frame: Frame) -> Result<Frame> {
        let Frame {
            width,
            height,
            rgba,
        } = frame;
        let (w, h) = fit(width, height, self.max);
        if (w, h) == (width, height) {
            return Ok(Frame {
                width,
                height,
                rgba,
            });
        }
        // A 5K iMac screen shrunk with the image crate took 140 ms of a
        // 2020 i5, which by itself held Boundary to about six screens a
        // second. The same filter with SIMD takes a few milliseconds.
        use fast_image_resize::{FilterType, PixelType, ResizeAlg, ResizeOptions, images::Image};
        let src = Image::from_vec_u8(width, height, rgba, PixelType::U8x4)?;
        let mut dst = Image::new(w, h, PixelType::U8x4);
        self.resizer.resize(
            &src,
            &mut dst,
            &ResizeOptions::new()
                .resize_alg(ResizeAlg::Convolution(FilterType::Bilinear))
                .use_alpha(false),
        )?;
        Ok(Frame {
            width: w,
            height: h,
            rgba: dst.into_vec(),
        })
    }
}

/// What the desktop's own capturer and the one on the capture thread share.
/// The helper's limits are set on the desktop and must hold where the
/// screen is captured, and input has to know whether the capture thread
/// found the secure desktop, to send it through the SYSTEM copy.
#[cfg(windows)]
struct Shared {
    secure_allowed: std::sync::atomic::AtomicBool,
    elevated_allowed: std::sync::atomic::AtomicBool,
    away: std::sync::atomic::AtomicBool,
    /// The display captured, which changes by itself when it is unplugged.
    shown: std::sync::atomic::AtomicU32,
}

/// A capturer on a thread of its own, which follows the input desktop as
/// the desktop's own capture does.
#[cfg(windows)]
struct Threaded {
    capturer: Capturer,
    shared: std::sync::Arc<Shared>,
}
#[cfg(windows)]
impl boundary_session::Capture for Threaded {
    fn capture_changed(&mut self) -> Result<Option<Frame>> {
        use std::sync::atomic::Ordering;
        if system::on_input_desktop() {
            self.capturer.desktop_moved();
        }
        self.capturer.limit(
            self.shared.secure_allowed.load(Ordering::Acquire),
            self.shared.elevated_allowed.load(Ordering::Acquire),
        );
        let captured = self.capturer.capture_changed();
        self.shared
            .away
            .store(self.capturer.away, Ordering::Release);
        if let Some(id) = self.capturer.shown() {
            self.shared.shown.store(id, Ordering::Release);
        }
        captured
    }
    fn capture_damage(&self) -> Option<Vec<Rect>> {
        self.capturer.capture_damage()
    }
    fn desktop_kind(&self) -> boundary_session::DesktopKind {
        if self.capturer.secure_desktop() {
            boundary_session::DesktopKind::Secure
        } else {
            boundary_session::DesktopKind::Normal
        }
    }
}

struct NativeDesktop {
    screen: Capturer,
    /// Made when the first event needs it, and tried again now and then
    /// while it cannot be, such as at a Mac's lock screen.
    enigo: retry::Retry<Enigo>,
    buttons: Vec<Button>,
    keys: Vec<Key>,
    /// Input through the Wayland RemoteDesktop portal, granted with the
    /// screen.
    #[cfg(target_os = "linux")]
    remote: Option<std::sync::Arc<linux::portal::Remote>>,
    /// The person's clipboard on Windows, macOS and X11. Wayland goes
    /// through the portal instead.
    clipboard: clipboard::Clipboard,
    /// Shared with the capturer on the capture thread, once there is one.
    #[cfg(windows)]
    threaded: Option<std::sync::Arc<Shared>>,
    _awake: Awake,
}

/// Keeps the screen on while a helper is connected. A Mac nobody is at shows
/// its lock screen, which switches the display off thirty seconds after
/// anything wakes it, and a sleeping display captures as black: the helper
/// watched a black screen until their own input woke it. `caffeinate` holds
/// the assertion, is tied to this process so a crash cannot leave it behind,
/// and is stopped when the session lets go of the desktop.
struct Awake(Option<std::process::Child>);
impl Awake {
    fn hold() -> Self {
        #[cfg(target_os = "macos")]
        {
            let pid = std::process::id().to_string();
            Self(
                std::process::Command::new("/usr/bin/caffeinate")
                    .args(["-d", "-u", "-w", &pid])
                    .stdin(std::process::Stdio::null())
                    .stdout(std::process::Stdio::null())
                    .stderr(std::process::Stdio::null())
                    .spawn()
                    .ok(),
            )
        }
        #[cfg(not(target_os = "macos"))]
        Self(None)
    }
}
impl Drop for Awake {
    fn drop(&mut self) {
        if let Some(mut child) = self.0.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}
impl NativeDesktop {
    /// The injector, or why there is none right now. Neither ends the
    /// session: the event is dropped and the helper is told why.
    fn injector(&mut self) -> Result<&mut Enigo> {
        if !input_permission() {
            return Err(InputUnavailable {
                trouble: InputTrouble::Permission,
                reason: "Allow this app in System Settings > Privacy & Security > Accessibility to use control".into(),
            }
            .into());
        }
        Ok(self.enigo.get(std::time::Instant::now(), make_injector)?)
    }
    /// Where a pointer at `x`, `y` across the shared screen goes, in the
    /// coordinates the injector takes.
    fn pointer_at(&mut self, x: f32, y: f32) -> Result<(i32, i32)> {
        use place::along as at;
        #[cfg(target_os = "linux")]
        {
            if let Some(area) = self.screen.linux.area() {
                return Ok((at(area.x, area.width, x), at(area.y, area.height, y)));
            }
            // A wlroots desktop: the virtual pointer spans its main output.
            let (w, h) = self.injector()?.main_display()?;
            Ok((at(0, w.max(0) as u32, x), at(0, h.max(0) as u32, y)))
        }
        #[cfg(windows)]
        {
            // The secure desktop is shown from the main display, whichever
            // one was chosen (see `Capturer::target`).
            let secure = system::following() && system::attached_secure();
            let shown = self.screen.monitor.id()?;
            let here = match place::at(shown).filter(|_| !secure) {
                Some(here) => here,
                None => {
                    let all = place::listed()?;
                    let here = if secure {
                        all.first()
                    } else {
                        place::still(&all, shown, &self.screen.name)
                    };
                    here.cloned().context("No display to point at")?
                }
            };
            Ok((at(here.x, here.width, x), at(here.y, here.height, y)))
        }
        #[cfg(target_os = "macos")]
        {
            // xcap reports macOS display bounds in points, matching CGEvent coordinates.
            let m = &self.screen.monitor;
            Ok((at(m.x()?, m.width()?, x), at(m.y()?, m.height()?, y)))
        }
    }
    /// Put the pointer on this pixel of the desktop.
    fn move_pointer(&mut self, x: i32, y: i32) -> Result<()> {
        let injector = self.injector()?;
        #[cfg(windows)]
        {
            let (width, height) = injector.main_display()?;
            if !(0..width).contains(&x) || !(0..height).contains(&y) {
                return place::move_pointer(x, y);
            }
        }
        injector.move_mouse(x, y, Coordinate::Abs)?;
        Ok(())
    }
    /// On Wayland the clipboard goes through the portal session or not at
    /// all: `Some(None)` there when the desktop has no RemoteDesktop portal
    /// (wlroots) or the person switched Allow Clipboard Access off, and
    /// `None` on X11, which has its own.
    #[cfg(target_os = "linux")]
    fn portal_clipboard(&self) -> Option<Option<&linux::portal::Remote>> {
        (linux::kind() == linux::Kind::Wayland)
            .then(|| self.remote.as_deref().filter(|r| r.has_clipboard()))
    }
    /// Input through the Wayland RemoteDesktop portal, where this session
    /// has one.
    #[cfg(target_os = "linux")]
    fn portal(&mut self, input: &Input) -> Option<Result<()>> {
        let remote = self.remote.clone()?;
        Some(match input {
            Input::Move { x, y } => remote.move_to(*x, *y),
            Input::Button { button, down } => remote.button(*button, *down),
            Input::Key { key, down } => remote.keysym(linux_keysym(*key), *down),
            Input::Text(text) => remote.text(text),
            Input::Scroll { lines } => remote.scroll(*lines),
            Input::Release => Ok(()),
        })
    }
}
/// A new injector, or why one cannot be made right now.
fn make_injector() -> Result<Enigo, InputUnavailable> {
    let made = Enigo::new(&input_settings());
    // At the macOS sign in screen an event source of the injector's own
    // cannot be made: CGEventSourceCreate with the private state fails there,
    // run from DeskVNC Support's own sign in screen job, while the combined
    // session state is made. The private one is what is asked for first, so
    // keys held down on the Mac do not change what the helper types.
    #[cfg(target_os = "macos")]
    let made = made.or_else(|error| match error {
        NewConError::EstablishCon(_) => {
            let shared = Settings {
                independent_of_keyboard_state: false,
                ..input_settings()
            };
            let made = Enigo::new(&shared);
            if made.is_ok() {
                eprintln!("Input uses the session's shared event source: a private one cannot be made here");
            }
            made
        }
        other => Err(other),
    });
    made.map_err(|error| InputUnavailable {
        trouble: input_trouble(&error),
        reason: error.to_string(),
    })
}
/// What kind of trouble an injector that could not be made is.
fn input_trouble(error: &NewConError) -> InputTrouble {
    match error {
        NewConError::NoPermission => InputTrouble::Permission,
        // What a Mac says at its lock screen and its sign in screen, where
        // no event source can be made at all.
        #[cfg(target_os = "macos")]
        NewConError::EstablishCon(_) => InputTrouble::LockScreen,
        _ => InputTrouble::Other,
    }
}
/// How the injector is set up. On Linux each session gets one kind of
/// input: enigo sends every event down every connection it made, so on a
/// Wayland desktop it would also type into Xwayland's own idea of focus.
fn input_settings() -> Settings {
    #[allow(unused_mut)]
    let mut settings = Settings {
        open_prompt_to_get_permissions: false,
        ..Settings::default()
    };
    #[cfg(target_os = "linux")]
    {
        // A name that cannot connect turns that kind off.
        const NOWHERE: &str = "deskvnc-input-off";
        match linux::kind() {
            linux::Kind::X11 => settings.wayland_display = Some(NOWHERE.into()),
            linux::Kind::Wayland => settings.x11_display = Some(NOWHERE.into()),
        }
        // enigo delays each X11 click by this many milliseconds on the
        // server, by default 12. Keys it maps for a character still get the
        // pause they need.
        settings.linux_delay = 0;
    }
    settings
}
#[cfg(target_os = "linux")]
fn linux_keysym(key: Key) -> u32 {
    match key {
        Key::Enter => 0xff0d,
        Key::Tab => 0xff09,
        Key::Escape => 0xff1b,
        Key::Backspace => 0xff08,
        Key::Delete => 0xffff,
        Key::Left => 0xff51,
        Key::Up => 0xff52,
        Key::Right => 0xff53,
        Key::Down => 0xff54,
        Key::Home => 0xff50,
        Key::End => 0xff57,
        Key::PageUp => 0xff55,
        Key::PageDown => 0xff56,
        Key::Shift => 0xffe1,
        Key::Control => 0xffe3,
        Key::Alt => 0xffe9,
        Key::Meta => 0xffeb,
        Key::Space => 0x20,
        Key::Letter(c) => linux::keysym(c),
    }
}
impl NativeDesktop {
    /// Follow the input desktop where this copy does, and start capturing
    /// the one it moved to afresh.
    fn follow(&mut self) {
        #[cfg(windows)]
        if system::on_input_desktop() {
            self.screen.desktop_moved();
        }
    }
    /// Where capture runs on a thread of its own, take over whether it found
    /// the secure desktop, so input goes where the screen is. Coming back
    /// lets go of whatever was held down there, as the capturer itself does.
    /// The display goes the same way: the capture thread is the first to
    /// know that the one shown was unplugged.
    #[cfg(windows)]
    fn sync_capture(&mut self) {
        let Some(shared) = self.threaded.as_ref() else {
            return;
        };
        let away = shared.away.load(std::sync::atomic::Ordering::Acquire);
        if self.screen.away
            && !away
            && let Some(link) = self.screen.link.as_mut()
        {
            link.leave();
        }
        self.screen.away = away;
        let shown = shared.shown.load(std::sync::atomic::Ordering::Acquire);
        if self.screen.shown() != Some(shown)
            && let Ok(monitor) = find_monitor(shown)
        {
            let _ = self.screen.take(monitor);
        }
    }
}
impl Desktop for NativeDesktop {
    fn capture(&mut self) -> Result<Frame> {
        self.follow();
        self.screen.capture()
    }
    fn capture_changed(&mut self) -> Result<Option<Frame>> {
        self.follow();
        self.screen.capture_changed()
    }
    fn desktop_kind(&self) -> boundary_session::DesktopKind {
        if self.screen.secure_desktop() {
            boundary_session::DesktopKind::Secure
        } else {
            boundary_session::DesktopKind::Normal
        }
    }
    fn capture_damage(&self) -> Option<Vec<Rect>> {
        self.screen.capture_damage()
    }
    /// On Windows, a capturer of the same display made on the capture
    /// thread, where its Desktop Duplication starts and stays. This one is
    /// kept for where the display is, which pointer moves need.
    #[cfg(windows)]
    fn capture_thread(&mut self) -> Option<boundary_session::CaptureMaker> {
        use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
        let id = self.screen.monitor.id().ok()?;
        let shared = std::sync::Arc::new(Shared {
            secure_allowed: AtomicBool::new(self.screen.secure_allowed),
            elevated_allowed: AtomicBool::new(self.screen.elevated_allowed),
            away: AtomicBool::new(self.screen.away),
            shown: AtomicU32::new(id),
        });
        self.threaded = Some(shared.clone());
        Some(Box::new(move || {
            // Unplugged since it was chosen: the main one instead.
            let capturer = match Capturer::new(id) {
                Ok(capturer) => capturer,
                Err(_) => Capturer::new(primary_display()?)?,
            };
            if let Some(id) = capturer.shown() {
                shared.shown.store(id, Ordering::Release);
            }
            Ok(Box::new(Threaded { capturer, shared }) as Box<dyn boundary_session::Capture>)
        }))
    }
    fn input(&mut self, input: Input) -> Result<()> {
        input.validate()?;
        #[cfg(windows)]
        self.sync_capture();
        #[cfg(windows)]
        if let Some(done) = self.screen.secure_input(&input) {
            return done;
        }
        self.follow();
        match &input {
            Input::Button { button, down } => {
                self.buttons.retain(|b| b != button);
                if *down {
                    self.buttons.push(*button);
                }
            }
            Input::Key { key, down } => {
                self.keys.retain(|k| k != key);
                if *down {
                    self.keys.push(*key);
                }
            }
            _ => {}
        }
        #[cfg(target_os = "linux")]
        if let Some(done) = self.portal(&input) {
            return done;
        }
        match input {
            Input::Move { x, y } => {
                let (px, py) = self.pointer_at(x, y)?;
                self.move_pointer(px, py)?;
            }
            Input::Button { button, down } => {
                self.injector()?
                    .button(native_button(button), direction(down))?;
            }
            Input::Key { key, down } => {
                self.injector()?.key(native_key(key), direction(down))?;
            }
            Input::Text(text) => self.injector()?.text(&text)?,
            Input::Scroll { lines } => self.injector()?.scroll(lines, Axis::Vertical)?,
            Input::Release => self.release(),
        }
        Ok(())
    }
    fn displays(&mut self) -> Option<HostDisplays> {
        #[cfg(windows)]
        self.sync_capture();
        self.screen.displays()
    }
    fn show_display(&mut self, id: u32) -> Result<()> {
        // Nothing stays pressed on the display being left.
        self.release();
        self.screen.show(id)?;
        // What the last capture thread said is about the display just left.
        #[cfg(windows)]
        {
            self.threaded = None;
        }
        Ok(())
    }
    fn text_gap(&self, text: &str) -> std::time::Duration {
        text_gap(text)
    }
    fn video(&self) -> Option<boundary_session::video::VideoEncoders> {
        Some(video::encoders())
    }
    fn controllable(&self) -> bool {
        #[cfg(target_os = "linux")]
        if let Some(remote) = &self.remote {
            return remote.controls();
        }
        true
    }
    fn has_clipboard(&self) -> bool {
        #[cfg(target_os = "linux")]
        if let Some(portal) = self.portal_clipboard() {
            return portal.is_some();
        }
        clipboard::Clipboard::available()
    }
    fn clipboard_changed(&mut self) -> Result<Option<String>> {
        #[cfg(target_os = "linux")]
        if let Some(portal) = self.portal_clipboard() {
            return portal.map_or(Ok(None), |remote| remote.clipboard_changed());
        }
        if !clipboard::Clipboard::available() {
            return Ok(None);
        }
        self.clipboard.changed()
    }
    fn set_clipboard(&mut self, text: &str) -> Result<()> {
        #[cfg(target_os = "linux")]
        if let Some(portal) = self.portal_clipboard() {
            return match portal {
                Some(remote) => remote.set_clipboard(text),
                None => anyhow::bail!(
                    "This computer's clipboard is not available to helpers: the desktop did not allow clipboard access when the screen was shared"
                ),
            };
        }
        ensure!(
            clipboard::Clipboard::available(),
            "This computer's clipboard is not available to helpers"
        );
        self.clipboard.set(text)
    }
    fn limit(&mut self, secure_desktop: bool, elevated: bool) {
        self.screen.limit(secure_desktop, elevated);
        #[cfg(windows)]
        if let Some(shared) = self.threaded.as_ref() {
            use std::sync::atomic::Ordering;
            shared
                .secure_allowed
                .store(secure_desktop, Ordering::Release);
            shared.elevated_allowed.store(elevated, Ordering::Release);
        }
    }
    fn release(&mut self) {
        #[cfg(windows)]
        self.sync_capture();
        #[cfg(windows)]
        self.screen.secure_release();
        #[cfg(target_os = "linux")]
        if let Some(remote) = self.remote.clone() {
            for button in self.buttons.drain(..) {
                let _ = remote.button(button, false);
            }
            for key in self.keys.drain(..).rev() {
                let _ = remote.keysym(linux_keysym(key), false);
            }
            return;
        }
        if let Some(enigo) = self.enigo.made() {
            for button in self.buttons.drain(..) {
                let _ = enigo.button(native_button(button), Direction::Release);
            }
            for key in self.keys.drain(..).rev() {
                let _ = enigo.key(native_key(key), Direction::Release);
            }
        }
    }
}
impl Drop for NativeDesktop {
    fn drop(&mut self) {
        self.release();
    }
}
/// How long to wait after typing `text` on Windows, where enigo types every
/// character as VK_PACKET. Windows 11 Notepad reads such a character when it
/// gets to it, and one that arrives before it has taken the last comes out
/// as a copy of a later one ("abc" as "bbc", "0123" as "3333"). Typed into
/// Notepad on a 6 core desktop while UI Automation read its text every
/// 31 ms, 300 characters came out with 171 wrong at 4 ms apart, and 1116
/// came out right at 20 ms. A character after a space waits longer: Notepad
/// checks the word just ended then, and now and then it dropped the next
/// character even at 25 or 30 ms ("1122" as "122"). 60 ms after a space
/// dropped none.
#[cfg(windows)]
fn text_gap(text: &str) -> std::time::Duration {
    if text.ends_with(char::is_whitespace) {
        WORD_GAP
    } else {
        CHARACTER_GAP
    }
}
#[cfg(not(windows))]
fn text_gap(_text: &str) -> std::time::Duration {
    std::time::Duration::ZERO
}
/// The wait after a typed character on Windows, about fifty characters a
/// second.
#[cfg(windows)]
const CHARACTER_GAP: std::time::Duration = std::time::Duration::from_millis(20);
/// The wait after a typed space, tab or line on Windows.
#[cfg(windows)]
const WORD_GAP: std::time::Duration = std::time::Duration::from_millis(60);
fn direction(down: bool) -> Direction {
    if down {
        Direction::Press
    } else {
        Direction::Release
    }
}
fn native_button(button: Button) -> enigo::Button {
    match button {
        Button::Left => enigo::Button::Left,
        Button::Middle => enigo::Button::Middle,
        Button::Right => enigo::Button::Right,
    }
}
fn native_key(key: Key) -> enigo::Key {
    use enigo::Key as E;
    match key {
        Key::Enter => E::Return,
        Key::Tab => E::Tab,
        Key::Escape => E::Escape,
        Key::Backspace => E::Backspace,
        Key::Delete => E::Delete,
        Key::Left => E::LeftArrow,
        Key::Right => E::RightArrow,
        Key::Up => E::UpArrow,
        Key::Down => E::DownArrow,
        Key::Home => E::Home,
        Key::End => E::End,
        Key::PageUp => E::PageUp,
        Key::PageDown => E::PageDown,
        Key::Shift => E::Shift,
        Key::Control => E::Control,
        Key::Alt => E::Alt,
        Key::Meta => E::Meta,
        Key::Space => E::Space,
        Key::Letter(c) => letter(c),
    }
}

/// A letter or digit key. On a Mac it goes by its fixed key code on the US
/// layout: enigo turns a character into a key code by asking the keyboard
/// layout, and that call must be made on the main thread. Made on a worker,
/// macOS 15 stopped DeskVNC on the 2020 iMac with an illegal instruction the
/// moment a helper let go of a letter key, and the session went with it.
#[cfg(target_os = "macos")]
fn letter(c: char) -> enigo::Key {
    match ansi_key_code(c) {
        Some(code) => enigo::Key::Other(code),
        None => enigo::Key::Unicode(c),
    }
}
#[cfg(not(target_os = "macos"))]
fn letter(c: char) -> enigo::Key {
    enigo::Key::Unicode(c)
}

/// The `kVK_ANSI_` key code of a letter or digit, from Carbon's Events.h.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
fn ansi_key_code(c: char) -> Option<u32> {
    Some(match c.to_ascii_lowercase() {
        'a' => 0x00,
        's' => 0x01,
        'd' => 0x02,
        'f' => 0x03,
        'h' => 0x04,
        'g' => 0x05,
        'z' => 0x06,
        'x' => 0x07,
        'c' => 0x08,
        'v' => 0x09,
        'b' => 0x0B,
        'q' => 0x0C,
        'w' => 0x0D,
        'e' => 0x0E,
        'r' => 0x0F,
        'y' => 0x10,
        't' => 0x11,
        '1' => 0x12,
        '2' => 0x13,
        '3' => 0x14,
        '4' => 0x15,
        '6' => 0x16,
        '5' => 0x17,
        '9' => 0x19,
        '7' => 0x1A,
        '8' => 0x1C,
        '0' => 0x1D,
        'o' => 0x1F,
        'u' => 0x20,
        'i' => 0x22,
        'p' => 0x23,
        'l' => 0x25,
        'j' => 0x26,
        'k' => 0x28,
        'n' => 0x2D,
        'm' => 0x2E,
        _ => return None,
    })
}
#[cfg(target_os = "macos")]
mod permissions {
    #[link(name = "CoreGraphics", kind = "framework")]
    unsafe extern "C" {
        fn CGPreflightScreenCaptureAccess() -> bool;
        fn CGRequestScreenCaptureAccess() -> bool;
    }
    #[link(name = "ApplicationServices", kind = "framework")]
    unsafe extern "C" {
        fn AXIsProcessTrusted() -> bool;
    }
    pub fn screen() -> bool {
        // These OS queries have no pointer arguments or caller preconditions.
        unsafe { CGPreflightScreenCaptureAccess() }
    }
    pub fn request() {
        unsafe {
            CGRequestScreenCaptureAccess();
        }
    }
    pub fn input() -> bool {
        unsafe { AXIsProcessTrusted() }
    }
}
/// Told to a helper whose input meets a window that runs as administrator,
/// or a system error box, it is not allowed to control.
pub const ELEVATED_NOT_ALLOWED: &str = "A window that runs as administrator, or a Windows error message, is in front on that computer, and its owner has not allowed you to control those. They can allow it in DeskVNC Support, Permissions: Control every window, including ones that run as administrator";
/// Told to a helper whose input meets a window that runs as administrator
/// with no service to type past it.
pub const ELEVATED_NO_SERVICE: &str = "A window that runs as administrator, or a Windows error message, is in front on that computer, and Windows keeps DeskVNC Support's typing and clicks away from it. The person there can close or answer that window, or click Set up everything that is missing on DeskVNC Support's Permissions page, which sets up its service once";
/// Told to a helper on the secure desktop it may not work on.
pub const SECURE_NOT_ALLOWED: &str = "That computer is showing its lock screen or a permission prompt, and its owner has not allowed you to work there";
/// Told to a helper on the secure desktop with no service to type there.
pub const SECURE_NO_SERVICE: &str = "Windows is showing its secure desktop, such as a UAC prompt or the lock screen, which only DeskVNC Support's service can type on";
/// Told to a helper whose input meets a window that runs as administrator
/// while the service there cannot type past it: it is older than the app,
/// or was never set up.
pub const ELEVATED_OLD_SERVICE: &str = "A window that runs as administrator is in front on that computer. The DeskVNC Support service there is out of date or not set up, so it cannot type into that window. The person there can close or answer that window, or open DeskVNC Support, go to Permissions and click Set up everything that is missing to update the service";
/// The same for the secure desktop: a UAC prompt or the lock screen.
pub const SECURE_OLD_SERVICE: &str = "That computer is showing its secure desktop, such as a UAC prompt or the lock screen. The DeskVNC Support service there is out of date or not set up, so it cannot type there. The person there can open DeskVNC Support, go to Permissions and click Set up everything that is missing to update the service";

pub fn screen_permission() -> bool {
    #[cfg(target_os = "macos")]
    {
        permissions::screen()
    }
    #[cfg(not(target_os = "macos"))]
    {
        true
    }
}
pub fn input_permission() -> bool {
    #[cfg(target_os = "macos")]
    {
        permissions::input()
    }
    #[cfg(not(target_os = "macos"))]
    {
        true
    }
}
pub fn request_screen_permission() {
    #[cfg(target_os = "macos")]
    permissions::request();
}
/// Open System Settings at Screen Recording, where the app is switched on.
pub fn open_screen_settings() -> Result<()> {
    #[cfg(target_os = "macos")]
    {
        std::process::Command::new("open")
            .arg("x-apple.systempreferences:com.apple.preference.security?Privacy_ScreenCapture")
            .spawn()?;
    }
    Ok(())
}
pub fn open_input_settings() -> Result<()> {
    #[cfg(target_os = "macos")]
    {
        std::process::Command::new("open")
            .arg("x-apple.systempreferences:com.apple.preference.security?Privacy_Accessibility")
            .spawn()?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{ansi_key_code, main_first};

    #[test]
    fn the_main_display_comes_first_and_the_rest_keep_their_order() {
        let order = |all: &[(u32, bool)]| -> Vec<u32> {
            main_first(all.to_vec(), |d| d.1)
                .into_iter()
                .map(|d| d.0)
                .collect()
        };
        // A small screen listed before the main one.
        assert_eq!(order(&[(1, false), (10, true)]), [10, 1]);
        assert_eq!(order(&[(1, false), (2, false), (3, true)]), [3, 1, 2]);
        // Already first, or none marked: nothing moves.
        assert_eq!(order(&[(1, true), (2, false)]), [1, 2]);
        assert_eq!(order(&[(4, false), (2, false)]), [4, 2]);
        assert!(order(&[]).is_empty());
    }

    /// Needs a screen, which a build machine reached over SSH has not.
    #[cfg(windows)]
    #[test]
    fn a_switch_keeps_what_the_helper_may_do_and_refuses_an_unknown_display() {
        let Ok(mut screen) = super::primary_display().and_then(super::Capturer::new) else {
            eprintln!("No display here: not checked");
            return;
        };
        let Some(now) = screen.displays() else {
            eprintln!("A remote desktop session: not checked");
            return;
        };
        screen.limit(false, false);
        screen.away = true;
        assert!(screen.show(u32::MAX).is_err());
        assert_eq!(screen.shown(), Some(now.shown));
        for display in &now.displays {
            screen.show(display.id).unwrap();
            assert_eq!(screen.shown(), Some(display.id));
            assert_eq!(screen.displays().unwrap().shown, display.id);
            assert!(!screen.secure_allowed && !screen.elevated_allowed && screen.away);
        }
    }

    #[test]
    fn every_letter_and_digit_has_its_own_key_code() {
        let codes: Vec<u32> = ('a'..='z')
            .chain('0'..='9')
            .map(|c| ansi_key_code(c).unwrap_or_else(|| panic!("no key code for {c}")))
            .collect();
        let mut unique = codes.clone();
        unique.sort_unstable();
        unique.dedup();
        assert_eq!(unique.len(), codes.len());
        assert_eq!(ansi_key_code('L'), ansi_key_code('l'));
        assert_eq!(ansi_key_code('é'), None);
    }
}
