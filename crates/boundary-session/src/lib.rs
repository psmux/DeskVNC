// Denied everywhere but the Windows side of `owned`, which needs NtCreateFile.
#![deny(unsafe_code)]

pub mod audio;
pub mod direct;
mod dns;
pub mod nearby;
pub mod owned;
mod pace;
pub mod permissions;
mod screen;
mod session;
mod shared;
mod sps;
mod stats;
pub mod tools;
pub mod unattended;
pub mod video;
mod wire;
use anyhow::{Result, ensure};
use image::{ImageDecoder, ImageEncoder};
pub use session::{
    ATTENDED_WAIT, Abilities, Approval, Connectivity, Event, HostOptions, LinkLost, Route, Session,
    UNATTENDED_WAIT, host, validate_relay_url, viewer, viewer_as, viewer_with, viewer_with_tools,
};
use std::io::Cursor;

/// JPEG quality for screens: small enough for a cellular uplink, sharp
/// enough to read text.
const JPEG_QUALITY: u8 = 70;
pub use screen::Rect;
pub use video::{Update, VideoUnit};
pub use wire::{
    Button, ClipboardRights, DesktopKind, HostDisplay, HostDisplays, HostNotice, Input,
    InputTrouble, Invitation, Key, MAX_CLIPBOARD,
};

/// Why [`Desktop::input`] could not deliver an event, for a backend that
/// knows. The session drops the event and goes on, and a helper that reads
/// notices is told in words that fit `trouble`. Any other error from
/// [`Desktop::input`] is told as it is, as [`InputTrouble::Other`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InputUnavailable {
    pub trouble: InputTrouble,
    pub reason: String,
}
impl std::fmt::Display for InputUnavailable {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.reason)
    }
}
impl std::error::Error for InputUnavailable {}

/// A screen capture that runs on a thread of its own, made there by a
/// [`CaptureMaker`], so input never waits behind a capture.
pub trait Capture {
    /// As [`Desktop::capture_changed`].
    fn capture_changed(&mut self) -> Result<Option<Frame>>;
    /// As [`Desktop::capture_damage`].
    fn capture_damage(&self) -> Option<Vec<Rect>> {
        None
    }
    /// As [`Desktop::desktop_kind`], for the screen this captures.
    fn desktop_kind(&self) -> DesktopKind {
        DesktopKind::Normal
    }
}
/// Makes a [`Capture`] on the thread that will use it, which is how a
/// capture that may not move between threads, such as Desktop Duplication,
/// gets one of its own.
pub type CaptureMaker = Box<dyn FnOnce() -> Result<Box<dyn Capture>> + Send>;

/// Implemented by a local platform backend, created only after consent.
pub trait Desktop {
    fn capture(&mut self) -> Result<Frame>;
    /// The screen if it changed since the last call, or `None` if it did not.
    /// A backend that is told about changes, such as a capture stream, says
    /// so here and saves comparing a whole screen with the last one.
    fn capture_changed(&mut self) -> Result<Option<Frame>> {
        self.capture().map(Some)
    }
    /// What changed in the screen the last [`Desktop::capture_changed`]
    /// handed over, since the screen before it, in that screen's pixels.
    /// `None` means the backend was not told, so screens must be compared;
    /// an empty list means nothing changed.
    fn capture_damage(&self) -> Option<Vec<Rect>> {
        None
    }
    /// Deliver one event. An error does not end the session: the event is
    /// dropped, the screen goes on being shared, and the helper is told why
    /// (see [`InputUnavailable`]). A backend that cannot make input right now
    /// should fail fast and try again now and then, not on every event.
    fn input(&mut self, input: Input) -> Result<()>;
    /// How long to wait after typing `text` before sending anything more.
    /// Input reaches the desktop in bursts, since it piles up while a screen
    /// is captured, and some programs read a typed character only when they
    /// get to it: Windows 11 Notepad, handed characters as VK_PACKET 4 ms
    /// apart, wrote "0123456789" as "9999999999". Zero, the default, sends
    /// input as fast as it arrives.
    fn text_gap(&self, text: &str) -> std::time::Duration {
        let _ = text;
        std::time::Duration::ZERO
    }
    fn release(&mut self);
    /// Hold this desktop to what one helper may do: whether it sees and
    /// types on the secure desktop (the lock screen, the sign in screen and
    /// UAC prompts) while somebody is signed in, and whether it types into
    /// windows that run as administrator. Both are allowed until this is
    /// called. A backend with no such desktops ignores it.
    fn limit(&mut self, secure_desktop: bool, elevated: bool) {
        let _ = (secure_desktop, elevated);
    }
    /// Capture on a thread of its own from now on. A Windows capture took
    /// 25 to 50 ms for each changed screen, and input waited behind it on
    /// the one thread. `None`, the default, keeps capture on the desktop's
    /// own thread through [`Desktop::capture_changed`].
    fn capture_thread(&mut self) -> Option<CaptureMaker> {
        None
    }
    /// How to make an H.264 encoder for this desktop's screens, for a helper
    /// that decodes video. `None`, the default, sends rectangles only.
    fn video(&self) -> Option<video::VideoEncoders> {
        None
    }
    /// Whether this desktop takes input at all. A Wayland desktop shares the
    /// screen alone when the person leaves Allow Remote Interaction off in
    /// its sharing prompt, and every event sent to it fails. The helper is
    /// then told it can only watch. True, the default, for every other
    /// backend.
    fn controllable(&self) -> bool {
        true
    }
    /// Whether this desktop can read and write the person's clipboard at all.
    fn has_clipboard(&self) -> bool {
        false
    }
    /// Which desktop the screen is on right now, looked at after every
    /// capture. A switch is told to a helper that reads it, and the first
    /// screen after one is sent sharp at once. Normal, the default, for a
    /// backend that has only one.
    fn desktop_kind(&self) -> DesktopKind {
        DesktopKind::Normal
    }
    /// The computer's displays, and which one this desktop shows. Asked when
    /// the desktop opens, every few seconds and after every switch. `None`,
    /// the default, for a backend that has one or cannot switch: the helper
    /// is then offered no choice.
    fn displays(&mut self) -> Option<HostDisplays> {
        None
    }
    /// Show the display with this ID from now on, and aim input at it. The
    /// pointer itself stays where it is: a helper that may only watch can
    /// switch too, and must not move it.
    /// Everything else stays as it was: what [`Desktop::limit`] set, the
    /// clipboard, and the session. On an error the display shown before goes
    /// on being shown. [`Desktop::capture_thread`] is asked for again after.
    fn show_display(&mut self, id: u32) -> Result<()> {
        let _ = id;
        anyhow::bail!("This computer cannot switch displays")
    }
    /// Text the person copied since the last call, or None if nothing changed.
    /// The first call only records where the clipboard stands and returns None,
    /// so what was copied before the session is never sent.
    fn clipboard_changed(&mut self) -> Result<Option<String>> {
        Ok(None)
    }
    /// Put text on the person's clipboard. It must stay pasteable after the call
    /// returns (X11 and Wayland need an owner that keeps serving it).
    fn set_clipboard(&mut self, text: &str) -> Result<()> {
        let _ = text;
        anyhow::bail!("This computer's clipboard is not available to helpers")
    }
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Frame {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}
impl Frame {
    pub fn validate(&self) -> Result<()> {
        dimensions(self.width, self.height)?;
        ensure!(
            self.rgba.len() as u64 == self.width as u64 * self.height as u64 * 4,
            "Invalid frame buffer"
        );
        Ok(())
    }
    pub fn encode(&self) -> Result<Vec<u8>> {
        self.validate()?;
        let mut bytes = Vec::new();
        image::codecs::png::PngEncoder::new_with_quality(
            &mut bytes,
            image::codecs::png::CompressionType::Fast,
            image::codecs::png::FilterType::Adaptive,
        )
        .write_image(
            &self.rgba,
            self.width,
            self.height,
            image::ExtendedColorType::Rgba8,
        )?;
        ensure!(
            bytes.len() <= wire::MAX_FRAME,
            "Encoded screen is too large"
        );
        Ok(bytes)
    }
    /// The screen as JPEG, for a helper that said it takes one. A whole
    /// screen is a tenth the size of the PNG, which is what keeps the picture
    /// moving on a slow uplink. Text stays readable at this quality.
    pub fn encode_jpeg(&self) -> Result<Vec<u8>> {
        self.validate()?;
        let rgb: Vec<u8> = self
            .rgba
            .as_chunks::<4>()
            .0
            .iter()
            .flat_map(|p| [p[0], p[1], p[2]])
            .collect();
        let mut bytes = Vec::new();
        image::codecs::jpeg::JpegEncoder::new_with_quality(&mut bytes, JPEG_QUALITY).write_image(
            &rgb,
            self.width,
            self.height,
            image::ExtendedColorType::Rgb8,
        )?;
        ensure!(
            bytes.len() <= wire::MAX_FRAME,
            "Encoded screen is too large"
        );
        Ok(bytes)
    }
    /// A PNG or a JPEG screen, told apart by its first bytes.
    pub fn decode(bytes: &[u8]) -> Result<Self> {
        ensure!(bytes.len() <= wire::MAX_FRAME, "Screen packet is too large");
        let mut limits = image::Limits::default();
        limits.max_image_width = Some(wire::MAX_SIDE);
        limits.max_image_height = Some(wire::MAX_SIDE);
        limits.max_alloc = Some(64 * 1024 * 1024);
        let image = if bytes.starts_with(&[0xff, 0xd8]) {
            let mut decoder = image::codecs::jpeg::JpegDecoder::new(Cursor::new(bytes))?;
            decoder.set_limits(limits)?;
            let (width, height) = decoder.dimensions();
            dimensions(width, height)?;
            image::DynamicImage::from_decoder(decoder)?
        } else {
            let decoder = image::codecs::png::PngDecoder::with_limits(Cursor::new(bytes), limits)?;
            let (width, height) = decoder.dimensions();
            dimensions(width, height)?;
            image::DynamicImage::from_decoder(decoder)?
        };
        let (width, height) = (image.width(), image.height());
        let rgba = image.into_rgba8().into_raw();
        Ok(Self {
            width,
            height,
            rgba,
        })
    }
}
fn dimensions(width: u32, height: u32) -> Result<()> {
    ensure!(
        width > 0
            && height > 0
            && width <= wire::MAX_SIDE
            && height <= wire::MAX_SIDE
            && width as u64 * height as u64 <= wire::MAX_PIXELS,
        "Screen dimensions exceed limits"
    );
    Ok(())
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn frames_are_lossless_and_bounded() {
        let frame = Frame {
            width: 2,
            height: 1,
            rgba: vec![12, 34, 56, 255, 7, 8, 9, 255],
        };
        assert_eq!(
            Frame::decode(&frame.encode().unwrap()).unwrap().rgba,
            frame.rgba
        );
        assert!(
            Frame {
                width: u32::MAX,
                height: 1,
                rgba: vec![]
            }
            .encode()
            .is_err()
        );
        assert!(Frame::decode(b"untrusted bytes").is_err());
    }
}

#[cfg(test)]
mod screen_tests {
    use super::*;
    #[test]
    fn jpeg_screens_are_smaller_and_decode_like_png_ones() {
        // A busy screen: a gradient with text-like noise, not a flat colour.
        let (width, height) = (640u32, 360u32);
        let rgba: Vec<u8> = (0..width * height)
            .flat_map(|i| {
                let (x, y) = (i % width, i / width);
                let v = ((x * 7 + y * 13) ^ (x * y)) as u8;
                [v, v.wrapping_add(40), (x as u8).wrapping_mul(3), 255]
            })
            .collect();
        let frame = Frame {
            width,
            height,
            rgba,
        };
        let png = frame.encode().unwrap();
        let jpeg = frame.encode_jpeg().unwrap();
        assert!(
            jpeg.len() * 3 < png.len(),
            "jpeg {} png {}",
            jpeg.len(),
            png.len()
        );
        for bytes in [png, jpeg] {
            let back = Frame::decode(&bytes).unwrap();
            assert_eq!((back.width, back.height), (width, height));
            assert_eq!(back.rgba.len(), frame.rgba.len());
        }
    }
}
