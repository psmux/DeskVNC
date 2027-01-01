use anyhow::{Result, bail, ensure};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use iroh::{
    EndpointAddr,
    endpoint::{RecvStream, SendStream},
};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use std::time::{SystemTime, UNIX_EPOCH};

pub const ALPN: &[u8] = b"boundary/support-experimental/1";
pub const MAX_FRAME: usize = 16 * 1024 * 1024;
pub const MAX_CONTROL: usize = 8192;
pub const MAX_SIDE: u32 = 4096;
pub const MAX_PIXELS: u64 = 4096 * 2160;
pub const INVITE_SECONDS: u64 = 600;
/// The most clipboard text that goes either way in one message, in bytes of
/// UTF-8. Larger text is refused and the session goes on.
pub const MAX_CLIPBOARD: usize = 1024 * 1024;
/// The longest a control message carrying clipboard text may be on the wire:
/// JSON can spell one byte of text in six (`\u0001`), plus the envelope.
const MAX_CLIPBOARD_FRAME: usize = MAX_CLIPBOARD * 6 + 64;

/// What the host lets a helper do with the person's clipboard right now.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct ClipboardRights {
    /// The host takes text from the helper and puts it on the person's
    /// clipboard. True exactly while the helper has control, since it could
    /// type the same text.
    pub write: bool,
    /// The host sends the helper what the person copies. The person's own
    /// tick, off unless they turn it on, because what they copy is a
    /// password often enough to matter.
    pub read: bool,
}

/// Why a host is not taking a helper's input right now.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum InputTrouble {
    /// A Mac at its lock screen or its sign in screen, where the host could
    /// not make an event source to type or click with.
    LockScreen,
    /// The person has not allowed the host to control the computer, such as
    /// Accessibility on macOS.
    Permission,
    /// Anything else, said in the notice's own words. A kind added later is
    /// read as this by a helper that does not know it.
    #[serde(other)]
    Other,
}

/// What a host tells a helper about the session, beyond screens and control.
/// Sent only to a helper that declared `notices`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum HostNotice {
    /// The helper's input is being dropped, and why. The session goes on and
    /// the screen is still shared.
    InputUnavailable {
        trouble: InputTrouble,
        /// The host's own words for it, at most [`MAX_NOTICE_REASON`] bytes.
        reason: String,
    },
    /// Input reaches the computer again.
    InputBack,
    /// Which desktop the screen shows. Sent only to a helper that declared
    /// `desktop` in its hello.
    Desktop(DesktopKind),
}

/// Which of Windows' desktops the shared screen is on.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum DesktopKind {
    /// The person's own desktop, with their programs on it.
    Normal,
    /// The secure desktop: a UAC prompt, the lock screen or the Ctrl+Alt+Del
    /// screen. The picture comes from DeskVNC Support's service while it is
    /// up, and holds still where there is none to show it.
    Secure,
    /// A kind added later, read as this by a helper that does not know it.
    #[serde(other)]
    Other,
}

/// One display of the computer being helped.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct HostDisplay {
    /// Names the display for as long as this session lasts. It can be
    /// another number the next time, so a helper that remembers a choice
    /// goes by `name` and the size.
    pub id: u32,
    /// What the system calls it, such as `DISPLAY1`. May be empty.
    pub name: String,
    /// Where it is on the whole desktop, in the system's own coordinates,
    /// which are negative left of or above the main display.
    pub x: i32,
    pub y: i32,
    /// Its own size. The screen sent may be smaller.
    pub width: u32,
    pub height: u32,
    /// The system's main display.
    pub primary: bool,
}

/// The displays of the computer being helped, and which one is shown.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct HostDisplays {
    /// The main display first. At most [`MAX_DISPLAYS`].
    pub displays: Vec<HostDisplay>,
    /// The ID of the one the screen shows.
    pub shown: u32,
}

/// The most displays a host tells a helper about.
pub const MAX_DISPLAYS: usize = 16;
/// The longest display name, in characters.
pub const MAX_DISPLAY_NAME: usize = 64;

impl HostDisplays {
    /// Cut to what fits in a control message and is safe to show: a host
    /// does it before sending, and a helper to whatever it was sent.
    pub fn tidy(mut self) -> Self {
        // The one shown is never the one left out.
        if let Some(at) = self.displays.iter().position(|d| d.id == self.shown)
            && at >= MAX_DISPLAYS
        {
            self.displays.swap(at, MAX_DISPLAYS - 1);
        }
        self.displays.truncate(MAX_DISPLAYS);
        for display in &mut self.displays {
            display.name = display
                .name
                .chars()
                .filter(|c| !c.is_control())
                .take(MAX_DISPLAY_NAME)
                .collect();
        }
        self
    }
}

/// The longest reason a host puts in a notice, in bytes.
pub const MAX_NOTICE_REASON: usize = 400;

impl HostNotice {
    /// A notice that input is not reaching the computer, with `reason` cut
    /// to fit.
    pub fn input_unavailable(trouble: InputTrouble, reason: &str) -> Self {
        let mut end = reason.len().min(MAX_NOTICE_REASON);
        while !reason.is_char_boundary(end) {
            end -= 1;
        }
        Self::InputUnavailable {
            trouble,
            reason: reason[..end].to_string(),
        }
    }
    /// What the helper reads about it, or `None` once input works again and
    /// whatever was shown should go.
    pub fn text(&self) -> Option<String> {
        match self {
            Self::InputUnavailable {
                trouble: InputTrouble::LockScreen,
                ..
            } => Some(LOCK_SCREEN.into()),
            Self::InputUnavailable {
                trouble: InputTrouble::Permission,
                ..
            } => Some(NO_PERMISSION.into()),
            Self::InputUnavailable { reason, .. } => {
                let reason: String = reason.chars().filter(|c| !c.is_control()).collect();
                Some(format!(
                    "That computer is not accepting input right now: {}",
                    reason.trim()
                ))
            }
            Self::InputBack | Self::Desktop(_) => None,
        }
    }
}
/// What a helper reads while a Mac it is connected to sits at its lock
/// screen or sign in screen.
const LOCK_SCREEN: &str = "That Mac is at its lock screen or sign in screen, where DeskVNC Support cannot type or click. You can still see it. Someone at the Mac has to unlock it or sign in.";
/// What a helper reads while the computer has not allowed control.
const NO_PERMISSION: &str = "That computer has not allowed DeskVNC Support to type or click. You can still see it. Someone there has to allow it: on a Mac, in System Settings > Privacy & Security > Accessibility.";

#[derive(Clone, Serialize, Deserialize)]
pub struct Invitation {
    pub version: u8,
    pub address: EndpointAddr,
    pub secret: [u8; 32],
    pub expires: u64,
}
impl Invitation {
    pub fn encode(&self) -> Result<String> {
        Ok(format!(
            "boundary1:{}",
            URL_SAFE_NO_PAD.encode(serde_json::to_vec(self)?)
        ))
    }
    pub fn decode(text: &str) -> Result<Self> {
        ensure!(text.len() <= MAX_CONTROL * 2, "Invitation is too large");
        let text = text.trim().strip_prefix("boundary1:").ok_or_else(|| {
            anyhow::anyhow!("Paste a DeskVNC invitation beginning with boundary1:")
        })?;
        let result: Self = serde_json::from_slice(&URL_SAFE_NO_PAD.decode(text)?)?;
        ensure!(result.version == 1, "Unsupported invitation version");
        ensure!(
            result.expires > now(),
            "This invitation has expired. Ask for a new one"
        );
        ensure!(
            result.expires <= now() + INVITE_SECONDS + 60,
            "Invalid invitation expiry"
        );
        Ok(result)
    }
}
pub fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Key {
    Enter,
    Tab,
    Escape,
    Backspace,
    Delete,
    Left,
    Right,
    Up,
    Down,
    Home,
    End,
    PageUp,
    PageDown,
    Shift,
    Control,
    Alt,
    Meta,
    Space,
    Letter(char),
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Button {
    Left,
    Middle,
    Right,
}
/// What a helper does on the computer. `Scroll` counts clicks of the mouse
/// wheel, notches, down when positive, and each computer scrolls a notch as
/// far as its own wheel would: Windows sends WHEEL_DELTA for each, X11 a
/// button 4 or 5 click, the Wayland portal a discrete step and macOS a one
/// line scroll event, which is what a slow click of a wheel gives there. The
/// field is named `lines` on the wire and keeps that name.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub enum Input {
    Move { x: f32, y: f32 },
    Button { button: Button, down: bool },
    Key { key: Key, down: bool },
    Text(String),
    Scroll { lines: i32 },
    Release,
}
impl Input {
    pub fn validate(&self) -> Result<()> {
        match self {
            Self::Move { x, y } => ensure!(
                x.is_finite()
                    && y.is_finite()
                    && (0.0..=1.0).contains(x)
                    && (0.0..=1.0).contains(y),
                "Invalid pointer coordinates"
            ),
            Self::Text(s) => ensure!(s.len() <= 1024, "Text is too long"),
            Self::Scroll { lines } => {
                ensure!((-20..=20).contains(lines), "Invalid scroll distance")
            }
            Self::Key {
                key: Key::Letter(c),
                ..
            } => ensure!(c.is_ascii_alphanumeric(), "Invalid shortcut key"),
            _ => {}
        }
        Ok(())
    }
}
#[derive(Serialize, Deserialize)]
pub enum Message {
    Hello {
        version: u8,
        secret: [u8; 32],
        name: String,
        /// The helper can send commands and file requests (`crate::tools`).
        /// An older helper leaves it out, and is never offered them.
        #[serde(default)]
        tools: bool,
        /// The helper decodes JPEG screens, which are a tenth the size of
        /// PNG. An older helper leaves it out and is sent PNG.
        #[serde(default)]
        jpeg: bool,
        /// The helper draws screens sent as changed rectangles on one
        /// stream (`crate::screen`) and says when it has shown each one. An
        /// older helper leaves it out and is sent whole screens.
        #[serde(default)]
        tiles: bool,
        /// Video codecs the helper decodes, such as `"h264"`. A host that
        /// can encode one may send moving parts of the screen as video on
        /// the stream of updates. An older helper leaves it out and gets
        /// rectangles only.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        video: Vec<String>,
        /// The helper reads and sends clipboard messages. An older helper
        /// leaves it out and is never sent one, since it ends the session on
        /// a message it does not know.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        clipboard: bool,
        /// The helper reads [`Message::Notice`]. An older helper leaves it
        /// out and is never sent one, since it ends the session on a message
        /// it does not know.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        notices: bool,
        /// The helper reads [`HostNotice::Desktop`] as well. One that says
        /// `notices` but not this ends the session on that notice, so it is
        /// never sent one.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        desktop: bool,
    },
    Granted {
        control: bool,
        /// Present only for a helper that declared `tools`, and only from a
        /// host that serves them: whether they are allowed right now.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        tools: Option<bool>,
        /// Present only for a helper that declared `clipboard`, and only from
        /// a host that serves it: what the helper may do with the person's
        /// clipboard right now.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        clipboard: Option<ClipboardRights>,
        /// What the computer is called, for the helper to name its tab by.
        /// An older host leaves it out, and an older helper ignores it.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        computer: Option<String>,
        /// Present only from a host that can send sound: whether the person
        /// there lets the helper hear it right now. An older host leaves it
        /// out, and an older helper ignores it and never asks for sound.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        audio: Option<bool>,
    },
    Denied,
    Control(bool),
    /// The person changed whether commands and files are allowed. Sent only
    /// to a helper that declared `tools`, since an older one ends the session
    /// on a message it does not know.
    Tools(bool),
    Input(Input),
    Ping,
    /// The helper has drawn the screen update with this number. Sent only
    /// to a host that sends updates, which is the only kind that reads it.
    Shown(u64),
    /// The helper asks for the whole screen again as rectangles, because
    /// what it holds went stale under video. Sent only to a host whose
    /// stream of updates said it sends video, since an older host ends the
    /// session on a message it does not know.
    Refresh,
    /// A helper asking an unattended machine to let it in. The helper's
    /// identity is the key it connected with, which the encrypted handshake
    /// has already proved, so a paired helper sends no password at all.
    Knock {
        version: u8,
        name: String,
        password: Option<String>,
        #[serde(default)]
        tools: bool,
        /// The helper decodes JPEG screens, which are a tenth the size of
        /// PNG. An older helper leaves it out and is sent PNG.
        #[serde(default)]
        jpeg: bool,
        /// The helper draws screens sent as changed rectangles on one
        /// stream (`crate::screen`) and says when it has shown each one. An
        /// older helper leaves it out and is sent whole screens.
        #[serde(default)]
        tiles: bool,
        /// Video codecs the helper decodes, such as `"h264"`. A host that
        /// can encode one may send moving parts of the screen as video on
        /// the stream of updates. An older helper leaves it out and gets
        /// rectangles only.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        video: Vec<String>,
        /// The helper reads and sends clipboard messages. An older helper
        /// leaves it out and is never sent one, since it ends the session on
        /// a message it does not know.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        clipboard: bool,
        /// The helper reads [`Message::Notice`]. An older helper leaves it
        /// out and is never sent one, since it ends the session on a message
        /// it does not know.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        notices: bool,
        /// The helper reads [`HostNotice::Desktop`] as well. One that says
        /// `notices` but not this ends the session on that notice, so it is
        /// never sent one.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        desktop: bool,
        /// The helper reads [`Message::Displays`] and can ask for another
        /// display. An older helper leaves it out and is never sent them,
        /// since it ends the session on a message it does not know.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        displays: bool,
    },
    /// Sent during an attended session when the person being helped chooses
    /// to let this helper connect any time. `machine` is the ID the helper
    /// connects to later, which is not the ID of this attended session.
    Paired {
        machine: String,
        name: String,
    },
    /// An unattended machine turning a helper away, and why.
    Refused(String),
    /// Clipboard text, UTF-8, at most [`MAX_CLIPBOARD`] bytes. From the
    /// helper, for the person's clipboard; from the host, what the person
    /// copied. Sent only to a peer that said it reads clipboard messages.
    Clipboard(String),
    /// The host changed what the helper may do with the clipboard. Sent only
    /// to a helper that declared `clipboard`.
    ClipboardRights(ClipboardRights),
    /// The host tells the helper something about the session, such as why
    /// its input is not reaching the computer. Sent only to a helper that
    /// declared `notices`.
    Notice(HostNotice),
    /// The helper starts or stops listening to the computer's sound. Sent
    /// only to a host whose grant said it sends sound. A host that reads it
    /// also stamps its video with the clock sound is stamped with
    /// (`crate::video`), which only a helper that sends this can read.
    Listen(bool),
    /// The person changed whether the helper may hear the computer. Sent
    /// only to a helper that has sent [`Message::Listen`].
    Sound(bool),
    /// The displays of an unattended computer and the one being shown. Sent
    /// only to a helper that declared `displays`: once the screen is shared,
    /// whenever a display comes, goes or moves, and as the answer to every
    /// [`Message::ShowDisplay`], whether or not it could be done.
    Displays(HostDisplays),
    /// The helper asks to be shown the display with this ID. Sent only to a
    /// host that has sent [`Message::Displays`].
    ShowDisplay(u32),
}
pub async fn write<T: Serialize>(stream: &mut SendStream, value: &T) -> Result<()> {
    let bytes = serde_json::to_vec(value)?;
    ensure!(bytes.len() <= MAX_CONTROL, "Control message is too large");
    write_bytes(stream, &bytes).await
}
async fn write_bytes(stream: &mut SendStream, bytes: &[u8]) -> Result<()> {
    stream
        .write_all(&(bytes.len() as u32).to_be_bytes())
        .await?;
    stream.write_all(bytes).await?;
    Ok(())
}
/// Write a message during a session, where clipboard text may be longer
/// than any other control message. Text over [`MAX_CLIPBOARD`] is refused
/// before anything is written, so the stream stays whole.
pub async fn write_message(stream: &mut SendStream, message: &Message) -> Result<()> {
    if let Message::Clipboard(text) = message {
        check_clipboard(text)?;
        let bytes = serde_json::to_vec(message)?;
        ensure!(
            bytes.len() <= MAX_CLIPBOARD_FRAME,
            "Clipboard text is too large"
        );
        return write_bytes(stream, &bytes).await;
    }
    write(stream, message).await
}
/// Clipboard text that may go over the wire, or why it may not.
pub fn check_clipboard(text: &str) -> Result<()> {
    ensure!(
        text.len() <= MAX_CLIPBOARD,
        "Clipboard text is too large: {} bytes, and at most {} go to the other computer",
        text.len(),
        MAX_CLIPBOARD
    );
    Ok(())
}
/// Read a message during a session. Only a clipboard message may be longer
/// than [`MAX_CONTROL`]; its text is checked against [`MAX_CLIPBOARD`] by
/// whoever handles it, so text that is too long is refused without ending
/// the session.
pub async fn read_message(stream: &mut RecvStream) -> Result<Message> {
    let length = read_length(stream).await?;
    read_body(stream, length).await
}
/// The length of the next session message, which is what a reader waits on
/// while the other side has nothing to say.
pub async fn read_length(stream: &mut RecvStream) -> Result<usize> {
    let mut length = [0; 4];
    stream.read_exact(&mut length).await?;
    let length = u32::from_be_bytes(length) as usize;
    ensure!(
        length > 0 && length <= MAX_CLIPBOARD_FRAME,
        "Invalid control message length"
    );
    Ok(length)
}
/// The session message of `length` bytes that [`read_length`] announced.
/// Only a clipboard message may be longer than [`MAX_CONTROL`].
pub async fn read_body(stream: &mut RecvStream, length: usize) -> Result<Message> {
    let mut bytes = vec![0; length];
    stream.read_exact(&mut bytes).await?;
    let message: Message = serde_json::from_slice(&bytes)?;
    ensure!(
        length <= MAX_CONTROL || matches!(message, Message::Clipboard(_)),
        "Invalid control message length"
    );
    Ok(message)
}
pub async fn read<T: DeserializeOwned>(stream: &mut RecvStream) -> Result<T> {
    let mut length = [0; 4];
    stream.read_exact(&mut length).await?;
    let length = u32::from_be_bytes(length) as usize;
    ensure!(
        length > 0 && length <= MAX_CONTROL,
        "Invalid control message length"
    );
    let mut bytes = vec![0; length];
    stream.read_exact(&mut bytes).await?;
    Ok(serde_json::from_slice(&bytes)?)
}
/// The one video codec a host sends today.
pub const H264: &str = "h264";
/// Named beside [`H264`] by a helper that draws a picture of video into a
/// part of the screen and stretches it to fill that part
/// (`crate::video::KIND_VIDEO_AREA`). A host sends such pictures only to a
/// helper that named it: one from before it ignores what it does not know,
/// so it would never say it had shown them.
pub const H264_AREA: &str = "h264-area";

/// How screens go to a helper, from what its first message said it takes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Screens {
    Png,
    Jpeg,
    Tiles,
    /// Rectangles, and H.264 while much of the screen moves, on one stream
    /// that starts with [`crate::screen::MAGIC_VIDEO`].
    Video,
    /// As [`Screens::Video`], and pictures of video may cover only the part
    /// of the screen that moves, or be made smaller than that part and
    /// stretched to fill it again.
    VideoArea,
}
impl Screens {
    pub fn from_hello(jpeg: bool, tiles: bool, video: &[String]) -> Self {
        let named = |codec: &str| video.iter().any(|c| c == codec);
        match (jpeg, tiles) {
            (_, true) if named(H264) && named(H264_AREA) => Self::VideoArea,
            (_, true) if named(H264) => Self::Video,
            (_, true) => Self::Tiles,
            (true, false) => Self::Jpeg,
            (false, false) => Self::Png,
        }
    }
    /// Whether the helper says when it has shown each update.
    pub fn acknowledged(self) -> bool {
        matches!(self, Self::Tiles | Self::Video | Self::VideoArea)
    }
    /// Whether moving parts of the screen go as video.
    pub fn video(self) -> bool {
        matches!(self, Self::Video | Self::VideoArea)
    }
}
/// What a helper said in its hello that the host goes on.
pub struct Hello {
    pub name: String,
    /// It can send commands and file requests.
    pub tools: bool,
    pub screens: Screens,
    /// It reads and sends clipboard messages.
    pub clipboard: bool,
    /// It reads [`Message::Notice`].
    pub notices: bool,
    /// It reads [`HostNotice::Desktop`].
    pub desktop: bool,
}
/// The helper's name, what it can do, and how it takes screens.
pub fn validate_hello(message: Message, invite: &Invitation) -> Result<Hello> {
    use subtle::ConstantTimeEq;
    if let Message::Hello {
        version,
        secret,
        name,
        tools,
        jpeg,
        tiles,
        video,
        clipboard,
        notices,
        desktop,
    } = message
    {
        ensure!(
            version == 1 && bool::from(secret.ct_eq(&invite.secret)),
            "Invalid invitation"
        );
        ensure!(invite.expires > now(), "Invitation expired");
        ensure!(
            !name.trim().is_empty() && name.len() <= 80 && !name.chars().any(char::is_control),
            "Invalid helper name"
        );
        Ok(Hello {
            name,
            tools,
            screens: Screens::from_hello(jpeg, tiles, &video),
            clipboard,
            notices,
            desktop: notices && desktop,
        })
    } else {
        bail!("Expected session handshake")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn rejects_unsafe_input() {
        for input in [
            Input::Move {
                x: f32::NAN,
                y: 0.0,
            },
            Input::Move { x: 1.1, y: 0.0 },
            Input::Text("x".repeat(1025)),
            Input::Scroll { lines: i32::MIN },
            Input::Key {
                key: Key::Letter('\n'),
                down: true,
            },
        ] {
            assert!(input.validate().is_err());
        }
    }
    /// The first messages as a copy from before video wrote and read them.
    mod before_video {
        use serde::{Deserialize, Serialize};
        #[derive(Serialize, Deserialize)]
        pub enum Message {
            Hello {
                version: u8,
                secret: [u8; 32],
                name: String,
                #[serde(default)]
                tools: bool,
                #[serde(default)]
                jpeg: bool,
                #[serde(default)]
                tiles: bool,
            },
            Knock {
                version: u8,
                name: String,
                password: Option<String>,
                #[serde(default)]
                tools: bool,
                #[serde(default)]
                jpeg: bool,
                #[serde(default)]
                tiles: bool,
            },
        }
    }

    #[test]
    fn video_is_offered_without_breaking_older_peers() {
        // A helper that decodes video, read by a host from before video:
        // the new field is passed over and it is sent tiles.
        let hello = serde_json::to_vec(&Message::Hello {
            version: 1,
            secret: [7; 32],
            name: "Helper".into(),
            tools: true,
            jpeg: true,
            tiles: true,
            video: vec![H264.into()],
            clipboard: false,
            notices: false,
            desktop: false,
        })
        .unwrap();
        assert!(matches!(
            serde_json::from_slice(&hello).unwrap(),
            before_video::Message::Hello { tiles: true, .. }
        ));
        let knock = serde_json::to_vec(&Message::Knock {
            version: 2,
            name: "Helper".into(),
            password: None,
            tools: false,
            jpeg: true,
            tiles: true,
            video: vec![H264.into()],
            clipboard: false,
            notices: false,
            desktop: false,
            displays: false,
        })
        .unwrap();
        assert!(matches!(
            serde_json::from_slice(&knock).unwrap(),
            before_video::Message::Knock { tiles: true, .. }
        ));
        // A helper from before video, read by this host: no codecs, tiles.
        let old = serde_json::to_vec(&before_video::Message::Hello {
            version: 1,
            secret: [7; 32],
            name: "Helper".into(),
            tools: false,
            jpeg: true,
            tiles: true,
        })
        .unwrap();
        let Message::Hello {
            jpeg, tiles, video, ..
        } = serde_json::from_slice(&old).unwrap()
        else {
            panic!("not a hello");
        };
        assert_eq!(Screens::from_hello(jpeg, tiles, &video), Screens::Tiles);
        // A helper that does not decode video writes exactly what an older
        // one did.
        let plain = serde_json::to_string(&Message::Hello {
            version: 1,
            secret: [7; 32],
            name: "Helper".into(),
            tools: false,
            jpeg: true,
            tiles: true,
            video: Vec::new(),
            clipboard: false,
            notices: false,
            desktop: false,
        })
        .unwrap();
        assert_eq!(plain, String::from_utf8(old).unwrap());
        // Codecs this host does not send, and video without tiles, get none.
        let other = ["av1".to_string()];
        assert_eq!(Screens::from_hello(true, true, &other), Screens::Tiles);
        assert_eq!(
            Screens::from_hello(true, false, &[H264.into()]),
            Screens::Jpeg
        );
        assert_eq!(
            Screens::from_hello(true, true, &[H264.into()]),
            Screens::Video
        );
    }

    #[test]
    fn video_in_part_of_the_screen_is_offered_without_breaking_older_peers() {
        let codecs = vec![H264.to_string(), H264_AREA.to_string()];
        // A host from before it reads the hello as one that takes H.264
        // and sends whole screens of video, which this helper still draws.
        let hello = serde_json::to_vec(&Message::Hello {
            version: 1,
            secret: [7; 32],
            name: "Helper".into(),
            tools: false,
            jpeg: true,
            tiles: true,
            video: codecs.clone(),
            clipboard: false,
            notices: false,
            desktop: false,
        })
        .unwrap();
        let Message::Hello {
            jpeg, tiles, video, ..
        } = serde_json::from_slice(&hello).unwrap()
        else {
            panic!("not a hello");
        };
        assert_eq!(video, codecs);
        // What a host from before reads from that list: H.264 is named.
        assert!(video.iter().any(|c| c == H264));
        assert_eq!(Screens::from_hello(jpeg, tiles, &video), Screens::VideoArea);
        // An older helper names H.264 alone and gets whole screens of video.
        assert_eq!(
            Screens::from_hello(true, true, &[H264.into()]),
            Screens::Video
        );
        // Video in part of the screen alone is not video at all.
        assert_eq!(
            Screens::from_hello(true, true, &[H264_AREA.into()]),
            Screens::Tiles
        );
        assert!(Screens::VideoArea.acknowledged() && Screens::VideoArea.video());
        assert!(Screens::Video.video() && !Screens::Tiles.video());
    }

    /// The grant as 0.34.1 wrote and read it, before clipboard.
    mod before_clipboard {
        use serde::{Deserialize, Serialize};
        #[derive(Serialize, Deserialize)]
        pub enum Message {
            Granted {
                control: bool,
                #[serde(default, skip_serializing_if = "Option::is_none")]
                tools: Option<bool>,
            },
        }
    }

    #[test]
    fn clipboard_messages_round_trip() {
        for message in [
            Message::Clipboard("line one\nline two \u{1F600} \u{0001}".into()),
            Message::ClipboardRights(ClipboardRights {
                write: true,
                read: false,
            }),
            Message::Granted {
                control: true,
                tools: None,
                clipboard: Some(ClipboardRights {
                    write: true,
                    read: true,
                }),
                computer: Some("Front Desk".into()),
                audio: Some(true),
            },
        ] {
            let bytes = serde_json::to_vec(&message).unwrap();
            let back: Message = serde_json::from_slice(&bytes).unwrap();
            assert_eq!(serde_json::to_vec(&back).unwrap(), bytes);
        }
        let hello = serde_json::to_vec(&Message::Hello {
            version: 1,
            secret: [1; 32],
            name: "Helper".into(),
            tools: false,
            jpeg: true,
            tiles: true,
            video: Vec::new(),
            clipboard: true,
            notices: false,
            desktop: false,
        })
        .unwrap();
        let Message::Hello { clipboard, .. } = serde_json::from_slice(&hello).unwrap() else {
            panic!("not a hello");
        };
        assert!(clipboard);
    }

    #[test]
    fn older_peers_read_and_write_what_they_always_did() {
        // A hello and a knock from before clipboard say nothing about it.
        let old = serde_json::to_vec(&before_video::Message::Hello {
            version: 1,
            secret: [7; 32],
            name: "Helper".into(),
            tools: true,
            jpeg: true,
            tiles: true,
        })
        .unwrap();
        let Message::Hello { clipboard, .. } = serde_json::from_slice(&old).unwrap() else {
            panic!("not a hello");
        };
        assert!(!clipboard);
        let old = serde_json::to_vec(&before_video::Message::Knock {
            version: 2,
            name: "Helper".into(),
            password: None,
            tools: false,
            jpeg: true,
            tiles: true,
            displays: false,
        })
        .unwrap();
        let Message::Knock { clipboard, .. } = serde_json::from_slice(&old).unwrap() else {
            panic!("not a knock");
        };
        assert!(!clipboard);
        // A helper that takes clipboard is still read by an older host.
        let knock = serde_json::to_vec(&Message::Knock {
            version: 2,
            name: "Helper".into(),
            password: None,
            tools: false,
            jpeg: true,
            tiles: true,
            video: Vec::new(),
            clipboard: true,
            notices: false,
            desktop: false,
            displays: false,
        })
        .unwrap();
        assert!(matches!(
            serde_json::from_slice(&knock).unwrap(),
            before_video::Message::Knock { tiles: true, .. }
        ));
        // A grant from an older host has no clipboard rights.
        let old = serde_json::to_vec(&before_clipboard::Message::Granted {
            control: true,
            tools: Some(false),
        })
        .unwrap();
        let Message::Granted {
            control,
            tools,
            clipboard,
            computer,
            audio,
        } = serde_json::from_slice(&old).unwrap()
        else {
            panic!("not a grant");
        };
        assert_eq!(
            (control, tools, clipboard, computer, audio),
            (true, Some(false), None, None, None)
        );
        // A grant to a helper that did not ask about clipboard is written
        // exactly as an older host wrote it, and one with rights is still
        // read by an older helper.
        let plain = serde_json::to_vec(&Message::Granted {
            control: true,
            tools: Some(false),
            clipboard: None,
            computer: None,
            audio: None,
        })
        .unwrap();
        assert_eq!(plain, old);
        let rich = serde_json::to_vec(&Message::Granted {
            control: false,
            tools: None,
            clipboard: Some(ClipboardRights {
                write: false,
                read: true,
            }),
            computer: Some("Front Desk".into()),
            audio: Some(false),
        })
        .unwrap();
        assert!(matches!(
            serde_json::from_slice(&rich).unwrap(),
            before_clipboard::Message::Granted {
                control: false,
                tools: None
            }
        ));
    }

    #[test]
    fn clipboard_text_has_its_own_limit() {
        assert!(check_clipboard(&"a".repeat(MAX_CLIPBOARD)).is_ok());
        let error = check_clipboard(&"a".repeat(MAX_CLIPBOARD + 1)).unwrap_err();
        assert!(error.to_string().contains("too large"), "{error}");
        // The worst case of JSON escaping still fits a frame.
        let worst =
            serde_json::to_vec(&Message::Clipboard("\u{0001}".repeat(MAX_CLIPBOARD))).unwrap();
        assert!(worst.len() <= MAX_CLIPBOARD_FRAME, "{}", worst.len());
    }

    #[test]
    fn notices_round_trip_and_older_peers_are_unaffected() {
        for message in [
            Message::Notice(HostNotice::input_unavailable(
                InputTrouble::LockScreen,
                "no connection could be established: (failed creating event source)",
            )),
            Message::Notice(HostNotice::input_unavailable(InputTrouble::Permission, "")),
            Message::Notice(HostNotice::input_unavailable(InputTrouble::Other, "gone")),
            Message::Notice(HostNotice::InputBack),
        ] {
            let bytes = serde_json::to_vec(&message).unwrap();
            let back: Message = serde_json::from_slice(&bytes).unwrap();
            assert_eq!(serde_json::to_vec(&back).unwrap(), bytes);
        }
        // A kind of trouble added later reads as Other, with its words.
        let later = br#"{"Notice":{"InputUnavailable":{"trouble":"Asleep","reason":"zzz"}}}"#;
        let Message::Notice(notice) = serde_json::from_slice(later).unwrap() else {
            panic!("not a notice");
        };
        assert_eq!(
            notice,
            HostNotice::InputUnavailable {
                trouble: InputTrouble::Other,
                reason: "zzz".into()
            }
        );
        assert_eq!(
            notice.text().unwrap(),
            "That computer is not accepting input right now: zzz"
        );
        // A long reason is cut on a character boundary.
        let long = "é".repeat(MAX_NOTICE_REASON);
        let HostNotice::InputUnavailable { reason, .. } =
            HostNotice::input_unavailable(InputTrouble::Other, &long)
        else {
            panic!("not unavailable");
        };
        assert!(reason.len() <= MAX_NOTICE_REASON && !reason.is_empty());
        // Hellos and knocks from before notices say nothing about them, and
        // one that asks for them writes nothing new when it does not.
        let old = serde_json::to_vec(&before_video::Message::Hello {
            version: 1,
            secret: [7; 32],
            name: "Helper".into(),
            tools: false,
            jpeg: true,
            tiles: true,
        })
        .unwrap();
        let Message::Hello { notices, .. } = serde_json::from_slice(&old).unwrap() else {
            panic!("not a hello");
        };
        assert!(!notices);
        let old = serde_json::to_vec(&before_video::Message::Knock {
            version: 2,
            name: "Helper".into(),
            password: None,
            tools: false,
            jpeg: true,
            tiles: true,
            displays: false,
        })
        .unwrap();
        let Message::Knock { notices, .. } = serde_json::from_slice(&old).unwrap() else {
            panic!("not a knock");
        };
        assert!(!notices);
        // A helper that asks for notices is still read by an older host.
        let knock = serde_json::to_vec(&Message::Knock {
            version: 2,
            name: "Helper".into(),
            password: None,
            tools: false,
            jpeg: true,
            tiles: true,
            video: Vec::new(),
            clipboard: false,
            notices: true,
            desktop: false,
            displays: false,
        })
        .unwrap();
        assert!(String::from_utf8_lossy(&knock).contains("\"notices\":true"));
        assert!(matches!(
            serde_json::from_slice(&knock).unwrap(),
            before_video::Message::Knock { tiles: true, .. }
        ));
        let hello = Message::Hello {
            version: 1,
            secret: [7; 32],
            name: "Helper".into(),
            tools: false,
            jpeg: true,
            tiles: true,
            video: Vec::new(),
            clipboard: false,
            notices: true,
            desktop: false,
        };
        let invite = Invitation {
            version: 1,
            address: iroh::EndpointAddr::new(iroh::SecretKey::generate().public()),
            secret: [7; 32],
            expires: now() + 60,
        };
        assert!(validate_hello(hello, &invite).unwrap().notices);
    }

    #[test]
    fn desktop_notices_go_only_to_a_helper_that_asked() {
        let invite = Invitation {
            version: 1,
            address: iroh::EndpointAddr::new(iroh::SecretKey::generate().public()),
            secret: [7; 32],
            expires: now() + 60,
        };
        let hello = |notices, desktop| Message::Hello {
            version: 1,
            secret: [7; 32],
            name: "Helper".into(),
            tools: false,
            jpeg: true,
            tiles: true,
            video: Vec::new(),
            clipboard: false,
            notices,
            desktop,
        };
        assert!(validate_hello(hello(true, true), &invite).unwrap().desktop);
        assert!(!validate_hello(hello(true, false), &invite).unwrap().desktop);
        // Not without notices, which is what carries it.
        assert!(!validate_hello(hello(false, true), &invite).unwrap().desktop);
        // A helper from before this leaves it out.
        let old = br#"{"Hello":{"version":1,"secret":[7,7,7,7,7,7,7,7,7,7,7,7,7,7,7,7,7,7,7,7,7,7,7,7,7,7,7,7,7,7,7,7],"name":"Helper","notices":true}}"#;
        let message: Message = serde_json::from_slice(old).unwrap();
        assert!(!validate_hello(message, &invite).unwrap().desktop);
        // The notice itself, and a kind from a later host.
        let notice = HostNotice::Desktop(DesktopKind::Secure);
        let bytes = serde_json::to_vec(&notice).unwrap();
        assert_eq!(
            serde_json::from_slice::<HostNotice>(&bytes).unwrap(),
            notice
        );
        assert_eq!(notice.text(), None);
        let later: HostNotice = serde_json::from_slice(br#"{"Desktop":"Remote"}"#).unwrap();
        assert_eq!(later, HostNotice::Desktop(DesktopKind::Other));
    }

    #[test]
    fn sound_is_offered_without_breaking_older_peers() {
        for message in [Message::Listen(true), Message::Sound(false)] {
            let bytes = serde_json::to_vec(&message).unwrap();
            let back: Message = serde_json::from_slice(&bytes).unwrap();
            assert_eq!(serde_json::to_vec(&back).unwrap(), bytes);
        }
        // A grant that offers sound is still read by an older helper, which
        // never asks for it.
        let grant = serde_json::to_vec(&Message::Granted {
            control: true,
            tools: None,
            clipboard: None,
            computer: None,
            audio: Some(true),
        })
        .unwrap();
        assert!(matches!(
            serde_json::from_slice(&grant).unwrap(),
            before_clipboard::Message::Granted { control: true, .. }
        ));
        // A host with no sound writes exactly what it did before.
        let plain = serde_json::to_string(&Message::Granted {
            control: false,
            tools: None,
            clipboard: None,
            computer: None,
            audio: None,
        })
        .unwrap();
        assert!(!plain.contains("audio"), "{plain}");
    }

    #[test]
    fn rejects_bad_tickets() {
        assert!(Invitation::decode("hello").is_err());
        assert!(Invitation::decode(&"x".repeat(20000)).is_err());
        assert!(Invitation::decode("boundary1:AAAA").is_err());
    }

    #[test]
    fn a_list_of_displays_always_fits_and_keeps_the_one_shown() {
        let one = |id| HostDisplay {
            id,
            name: "\u{1}\u{1F5A5}".repeat(200),
            x: i32::MIN,
            y: i32::MIN,
            width: u32::MAX,
            height: u32::MAX,
            primary: false,
        };
        let now = HostDisplays {
            displays: (u32::MAX - 40..u32::MAX).map(one).collect(),
            shown: u32::MAX - 1,
        }
        .tidy();
        assert_eq!(now.displays.len(), MAX_DISPLAYS);
        assert!(now.displays.iter().any(|d| d.id == now.shown));
        assert!(now.displays.iter().all(|d| !d.name.contains('\u{1}')));
        let sent = serde_json::to_vec(&Message::Displays(now)).unwrap();
        assert!(sent.len() <= MAX_CONTROL, "{} bytes", sent.len());
    }

    #[test]
    fn a_knock_from_before_displays_says_it_cannot_choose() {
        let old = r#"{"Knock":{"version":2,"name":"Alex","password":null}}"#;
        let Message::Knock { displays, .. } = serde_json::from_str(old).unwrap() else {
            panic!("not a knock");
        };
        assert!(!displays);
    }
}
