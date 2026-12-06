//! macOS Screen Sharing's encrypted session.
//!
//! After an SRP login (security type 33 or 36) and the ordinary ServerInit,
//! the client sends a short cleartext prelude, the server answers it with a
//! rekey that carries the session's AES key, and from then on every message
//! in both directions travels inside the record layer in [`record`]. Inside
//! it the client picks encodings, asks for the whole picture, then receives
//! changes through Apple pushes or ordinary incremental requests. The server
//! sends Apple's metadata rectangles and
//! messages, parsed in [`wire`], alongside ordinary RFB.
//!
//! ```text
//! C->S ClientInit 0xC1            S->C ServerInit
//! C->S ViewerInfo, SetEncryption(1), SetMode(1), SetEncryption(2)
//! S->C FramebufferUpdate [rekey]  (cleartext; may arrive at any point above)
//! ---- record layer from here ----
//! C->S SetDisplayConfiguration, SetEncodings, FramebufferUpdateRequest,
//!      AutoFrameBufferUpdate
//! S->C layout, keysyms, input source, device info, cursor, then updates
//! ```

pub mod media;
pub mod record;
pub mod select;
pub mod wire;

use remote_core::{AppleEncodingPreference, AppleUpdateMode, VncOptions};
use tokio::io::AsyncReadExt;
use vnc_transport::BoxedStream;

use crate::error::{Result, VncError};
use crate::proto::messages::map_eof;
use crate::security::{read_bytes_max, write_all};
use crate::types::{encoding as std_enc, Rect};

pub use record::{ContentKeys, RecordStream, RekeyHandle};

/// Which optional parts of the prelude to send.
///
/// ViewerInfo is sent by default, in the native layout ([`wire::viewer_info`]).
/// It matters: without it the Mac never tells the viewer its clipboard
/// changed. An earlier, shorter ViewerInfo made the Mac stall, which is why
/// it can still be turned off.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PreludeOptions {
    pub viewer_info: bool,
    pub set_mode: bool,
}

impl Default for PreludeOptions {
    fn default() -> Self {
        Self {
            viewer_info: true,
            set_mode: true,
        }
    }
}

/// Messages the server may send before the first rekey that we skip.
const MAX_PRELUDE_MESSAGES: usize = 64;

/// Send the cleartext prelude and wait for the first rekey, then start the
/// record layer. Call it right after ServerInit has been read.
pub async fn start_session(
    mut stream: BoxedStream,
    wrap_key: &[u8; 16],
    options: PreludeOptions,
) -> Result<(RecordStream, RekeyHandle)> {
    let mut out = Vec::with_capacity(64);
    if options.viewer_info {
        out.extend_from_slice(&wire::viewer_info());
    }
    out.extend_from_slice(&wire::set_encryption_start());
    if options.set_mode {
        out.extend_from_slice(&wire::set_mode(true));
    }
    out.extend_from_slice(&wire::set_encryption_finish());
    write_all(&mut stream, &out).await?;

    let keys = read_first_rekey(&mut stream, wrap_key).await?;
    tracing::info!(generation = keys.generation, "Apple record layer starting");
    Ok(RecordStream::new(stream, &keys))
}

/// Read cleartext server messages until the rekey rectangle arrives.
///
/// The server sends it as soon as it has SetEncryption(1). A heartbeat may
/// come first and is skipped; anything else before the rekey cannot be
/// framed without knowing the session's encodings, so it is an error.
async fn read_first_rekey(stream: &mut BoxedStream, wrap_key: &[u8; 16]) -> Result<ContentKeys> {
    for _ in 0..MAX_PRELUDE_MESSAGES {
        let ty = stream.read_u8().await.map_err(map_eof)?;
        match ty {
            0 => {
                let _pad = stream.read_u8().await.map_err(map_eof)?;
                let count = stream.read_u16().await.map_err(map_eof)?;
                let mut header = [0u8; 12];
                stream.read_exact(&mut header).await.map_err(map_eof)?;
                let enc = i32::from_be_bytes(header[8..12].try_into().expect("four"));
                if enc != wire::encoding::REKEY {
                    return Err(VncError::Protocol(format!(
                        "the Mac sent encoding {enc} before the session key"
                    )));
                }
                if count != 1 {
                    tracing::warn!(count, "rekey update carries more than one rectangle");
                }
                let payload =
                    read_bytes_max(stream, record::REKEY_LEN, record::REKEY_LEN, "rekey").await?;
                return record::unwrap_rekey(wrap_key, &payload);
            }
            wire::server_msg::MISC_STATUS => {
                let cmd = wire::read_misc_status(stream).await?;
                tracing::debug!(cmd, "MiscStatus before the session key");
            }
            other => {
                return Err(VncError::Protocol(format!(
                    "the Mac sent message type {other} before the session key"
                )))
            }
        }
    }
    Err(VncError::Protocol(
        "the Mac never sent the session key".into(),
    ))
}

/// The encodings an Apple encrypted session asks for: only what this client
/// can decode, zlib first as the native viewer does, and Apple's metadata.
pub fn session_encodings() -> Vec<i32> {
    let mut v = vec![
        std_enc::ZLIB,
        std_enc::ZRLE,
        std_enc::COPY_RECT,
        std_enc::RAW,
        std_enc::PSEUDO_LAST_RECT,
        std_enc::PSEUDO_DESKTOP_SIZE,
        std_enc::PSEUDO_CURSOR,
    ];
    v.extend_from_slice(&wire::encoding::ADVERTISED);
    v
}

/// The messages that open the record layer: for a separate session its
/// display configuration, then encodings, a full update request, update
/// delivery mode, and clipboard sync. Each element is one message.
///
/// No SetDisplayConfiguration when sharing the Mac's own screen. A macOS 26
/// Mac answers one by adding a virtual display for the session (its log:
/// `set virtual display count to 1`), which widens the desktop beside the
/// real screens and can move the user's windows. Without it the Mac shares
/// its real displays at their own size.
///
/// A separate session (`virtual_display`) is the opposite case: it has no
/// real display, only the virtual one, and Apple's own viewer describes that
/// display first thing, as this client did before it learned to share the
/// real screens. Without it a separate session has nothing to show.
pub fn opening_messages(width: u16, height: u16, virtual_display: bool) -> Vec<Vec<u8>> {
    opening_messages_with_encoding(
        width,
        height,
        virtual_display,
        AppleEncodingPreference::default(),
    )
}

/// Open the encrypted session with the selected encoding offer.
pub fn opening_messages_with_encoding(
    width: u16,
    height: u16,
    virtual_display: bool,
    preference: AppleEncodingPreference,
) -> Vec<Vec<u8>> {
    opening_messages_with_options(
        width,
        height,
        virtual_display,
        &VncOptions {
            apple_encoding: preference,
            ..VncOptions::default()
        },
    )
}

/// Open the encrypted session with its encoding offer and delivery mode.
pub fn opening_messages_with_options(
    width: u16,
    height: u16,
    virtual_display: bool,
    options: &VncOptions,
) -> Vec<Vec<u8>> {
    let full = Rect::new(0, 0, width, height);
    let mut out = Vec::with_capacity(5);
    if virtual_display {
        let (w, h) = virtual_display_size(width, height);
        out.push(wire::set_display_configuration(w, h, 0));
    }
    out.extend([
        encoding_message(options.apple_encoding),
        crate::proto::messages::framebuffer_update_request(false, full).to_vec(),
        update_delivery_message(full, options.apple_update_mode).to_vec(),
        wire::auto_pasteboard(true).to_vec(),
    ]);
    out
}

/// Apple SetEncodings used both when opening and switching quality.
pub fn encoding_message(preference: AppleEncodingPreference) -> Vec<u8> {
    let mut encodings = session_encodings();
    match preference {
        AppleEncodingPreference::ZlibFirst => {}
        AppleEncodingPreference::ZrleWithoutZlib => {
            encodings.retain(|encoding| *encoding != std_enc::ZLIB);
        }
        AppleEncodingPreference::Thousands => encodings.insert(0, std_enc::APPLE_THOUSANDS),
        AppleEncodingPreference::Auto => {
            encodings.splice(0..0, [std_enc::APPLE_MVS, std_enc::APPLE_THOUSANDS]);
        }
    }
    crate::proto::messages::set_encodings(&encodings)
}

pub(crate) fn update_delivery_message(rect: Rect, mode: AppleUpdateMode) -> [u8; 16] {
    match mode {
        AppleUpdateMode::Requests => wire::auto_framebuffer_update(rect),
        AppleUpdateMode::Push => wire::auto_framebuffer_update_with_interval(rect, 0),
    }
}

/// The size to ask for a separate session's display: the size the Mac gave
/// in ServerInit, or 1920x1080 when that is too small to be a real screen
/// (a Mac that has no display for the session yet may give a placeholder).
pub fn virtual_display_size(width: u16, height: u16) -> (u16, u16) {
    if width >= 640 && height >= 480 {
        (width, height)
    } else {
        (1920, 1080)
    }
}

/// What a macOS Screen Sharing login hands the session: the rekey handle of
/// its record layer, and whether the Mac granted a separate session, which
/// runs on a virtual display the viewer must describe.
#[derive(Debug, Clone)]
pub struct AppleStart {
    pub rekey: RekeyHandle,
    pub(crate) media_route: Option<media::MediaRoute>,
    pub virtual_display: bool,
    pub(crate) commands: Option<[u8; 16]>,
}

/// What the run loop keeps for an Apple session.
#[derive(Debug, Clone)]
pub struct AppleSession {
    pub rekey: RekeyHandle,
    pub(crate) update_mode: AppleUpdateMode,
    pub(crate) commands: Option<[u8; 16]>,
    pub(crate) virtual_display: bool,
    pub(crate) layout: Option<wire::DisplayLayout>,
    pub(crate) viewer_density: f32,
    pub(crate) desired_display: Option<Option<u32>>,
    pending_layout: Option<(LayoutChange, std::time::Instant)>,
    last_scale: Option<(Option<u32>, f32)>,
    /// Whether the full picture has been asked for again after the Mac
    /// announced its desktop. See the run loop's DesktopSize handling.
    pub rearmed_after_announce: bool,
    /// The logical size pointer positions are given in, when the layout says
    /// it differs from the framebuffer.
    pub logical: Option<(u16, u16)>,
    /// A full (non incremental) update request is out and its picture has
    /// not arrived yet.
    ///
    /// A Mac keeps one update request, the last one it was sent, rather than
    /// the union of all of them: an incremental request sent behind a full
    /// one cancels the full picture, and a one pixel request narrows every
    /// later update to that pixel. Request mode holds back incremental requests
    /// until this is cleared. Starts true because the opening asks for a full
    /// picture in both modes.
    pub full_request_pending: bool,
    /// When the pending full request went out. A full request still
    /// unanswered after [`FULL_REQUEST_PATIENCE`] stops holding back the
    /// incremental ones, so a Mac that never answers it cannot freeze the
    /// picture.
    pub full_request_at: Option<std::time::Instant>,
}

/// How long a full update request may hold back incremental ones.
pub const FULL_REQUEST_PATIENCE: std::time::Duration = std::time::Duration::from_secs(10);

impl AppleSession {
    pub fn new(rekey: RekeyHandle) -> Self {
        Self {
            rekey,
            update_mode: AppleUpdateMode::Requests,
            commands: None,
            virtual_display: false,
            layout: None,
            viewer_density: 0.,
            desired_display: None,
            pending_layout: None,
            last_scale: None,
            rearmed_after_announce: false,
            logical: None,
            full_request_pending: true,
            full_request_at: Some(std::time::Instant::now()),
        }
    }

    /// Map a framebuffer position to the logical one the Mac expects.
    pub fn map_pointer(&self, x: u16, y: u16, fb: (u16, u16)) -> (u16, u16) {
        if let Some(scale) = self
            .layout
            .as_ref()
            .and_then(wire::DisplayLayout::confirmed_scale)
            .filter(|scale| *scale < 1.)
        {
            return (
                (f32::from(x) / scale).round() as u16,
                (f32::from(y) / scale).round() as u16,
            );
        }
        match self.logical {
            Some((lw, lh)) if fb.0 > 0 && fb.1 > 0 && (lw, lh) != fb => (
                ((x as u32 * lw as u32) / fb.0 as u32).min(lw.saturating_sub(1) as u32) as u16,
                ((y as u32 * lh as u32) / fb.1 as u32).min(lh.saturating_sub(1) as u32) as u16,
            ),
            _ => (x, y),
        }
    }

    fn supports(&self, message: u8) -> Option<bool> {
        self.commands
            .map(|commands| commands[usize::from(message / 8)] & (0x80 >> (message % 8)) != 0)
    }

    pub(crate) fn precise_scroll(&self) -> bool {
        self.update_mode == AppleUpdateMode::Push && self.supports(0x17) == Some(true)
    }

    pub(crate) fn can_select(&self) -> bool {
        self.update_mode == AppleUpdateMode::Push
            && !self.virtual_display
            && self.supports(0x0d) != Some(false)
            && self
                .layout
                .as_ref()
                .is_some_and(|layout| layout.selection.is_some())
    }

    pub(crate) fn receive_layout(&mut self, layout: wire::DisplayLayout) {
        if self.layout.as_ref().is_some_and(|previous| {
            previous.selected_display() != layout.selected_display()
                || previous.sizes() != layout.sizes()
                || previous.confirmed_scale() != layout.confirmed_scale()
        }) {
            // A new display or geometry may have reset the scale on the Mac.
            self.last_scale = None;
        }
        if self.pending_layout.is_some_and(|(change, _)| match change {
            LayoutChange::Display(id) => {
                layout.selection.is_some() && layout.selected_display() == id
            }
            LayoutChange::Scale(wanted) => layout
                .confirmed_scale()
                .is_some_and(|scale| (scale - wanted).abs() < 0.001),
        }) {
            self.pending_layout = None;
        }
        self.layout = Some(layout);
    }

    pub(crate) fn next_layout_message(&mut self) -> Option<Vec<u8>> {
        if self.update_mode != AppleUpdateMode::Push || self.virtual_display {
            return None;
        }
        if self
            .pending_layout
            .is_some_and(|(_, sent)| sent.elapsed() < FULL_REQUEST_PATIENCE)
        {
            return None;
        }
        self.pending_layout = None;
        let layout = self.layout.as_ref()?;
        if self.can_select() {
            if let Some(id) = self.desired_display.take() {
                if layout.selected_display() != id
                    && id.is_none_or(|id| layout.displays.iter().any(|d| d.id == id))
                {
                    self.pending_layout =
                        Some((LayoutChange::Display(id), std::time::Instant::now()));
                    return Some(wire::set_display(id).to_vec());
                }
            }
        }
        if self.supports(0x08) == Some(false) {
            return None;
        }
        let scale = layout.viewer_scale(self.viewer_density)?;
        let confirmed = layout.confirmed_scale()?;
        let request = (layout.selected_display(), scale);
        if (confirmed - scale).abs() < 0.001 || self.last_scale == Some(request) {
            return None;
        }
        let message = wire::set_server_scaling(scale)?;
        self.last_scale = Some(request);
        self.pending_layout = Some((LayoutChange::Scale(scale), std::time::Instant::now()));
        Some(message.to_vec())
    }
}

#[derive(Debug, Clone, Copy)]
enum LayoutChange {
    Display(Option<u32>),
    Scale(f32),
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::AsyncWriteExt;

    #[test]
    fn the_shared_screen_opening_has_no_display_configuration() {
        let m = opening_messages(2880, 1800, false);
        assert_eq!(m.len(), 4);
        assert!(m
            .iter()
            .all(|r| r[0] != wire::client_msg::SET_DISPLAY_CONFIGURATION));
        assert_eq!(m[0][0], crate::proto::messages::client_msg::SET_ENCODINGS);
    }

    #[test]
    fn a_separate_session_opens_by_describing_its_display() {
        let m = opening_messages(1440, 900, true);
        assert_eq!(m.len(), 5);
        assert_eq!(m[0], wire::set_display_configuration(1440, 900, 0));
        assert_eq!(m[1][0], crate::proto::messages::client_msg::SET_ENCODINGS);
    }

    #[test]
    fn a_placeholder_size_becomes_a_real_screen() {
        assert_eq!(virtual_display_size(0, 0), (1920, 1080));
        assert_eq!(virtual_display_size(64, 48), (1920, 1080));
        assert_eq!(virtual_display_size(1280, 800), (1280, 800));
    }

    #[test]
    fn pointer_maps_to_the_logical_size() {
        let (_a, _b) = tokio::io::duplex(8);
        let (s, h) = RecordStream::new(
            Box::pin(_a),
            &ContentKeys {
                generation: 1,
                key: [1; 16],
                iv: [2; 16],
            },
        );
        drop(s);
        let mut a = AppleSession::new(h);
        assert_eq!(a.map_pointer(100, 50, (3840, 2160)), (100, 50));
        a.logical = Some((1920, 1080));
        assert_eq!(a.map_pointer(3838, 2158, (3840, 2160)), (1919, 1079));
        assert_eq!(a.map_pointer(0, 0, (3840, 2160)), (0, 0));
    }

    #[tokio::test]
    async fn prelude_skips_a_heartbeat_and_takes_the_rekey() {
        let (client, mut server) = tokio::io::duplex(4096);
        let wrap = [9u8; 16];
        let keys = ContentKeys {
            generation: 1,
            key: [3; 16],
            iv: [4; 16],
        };
        let wrapped = record::wrap_rekey(&wrap, &keys);
        let task = tokio::spawn(async move {
            let mut got = vec![0u8; wire::viewer_info().len() + 12 + 4 + 8];
            server.read_exact(&mut got).await.unwrap();
            server
                .write_all(&[0x14, 0, 0, 4, 0, 1, 0, 12])
                .await
                .unwrap();
            let mut fbu = vec![0, 0, 0, 1, 0, 0, 0, 0, 0, 0, 0, 0];
            fbu.extend_from_slice(&wire::encoding::REKEY.to_be_bytes());
            fbu.extend_from_slice(&wrapped);
            server.write_all(&fbu).await.unwrap();
            (got, server)
        });
        let (_stream, handle) = start_session(Box::pin(client), &wrap, PreludeOptions::default())
            .await
            .unwrap();
        assert_eq!(handle.generation(), 1);
        let (sent, _server) = task.await.unwrap();
        let vi = wire::viewer_info();
        assert_eq!(&sent[..vi.len()], &vi[..]);
        let rest = &sent[vi.len()..];
        assert_eq!(&rest[..12], &wire::set_encryption_start());
        assert_eq!(&rest[12..16], &wire::set_mode(true));
        assert_eq!(&rest[16..], &wire::set_encryption_finish());
    }

    #[tokio::test]
    async fn prelude_refuses_a_picture_before_the_key() {
        let (client, mut server) = tokio::io::duplex(4096);
        tokio::spawn(async move {
            let mut fbu = vec![0, 0, 0, 1, 0, 0, 0, 0, 0, 10, 0, 10];
            fbu.extend_from_slice(&0i32.to_be_bytes());
            server.write_all(&fbu).await.unwrap();
            tokio::time::sleep(std::time::Duration::from_secs(1)).await;
        });
        assert!(matches!(
            start_session(Box::pin(client), &[0; 16], PreludeOptions::default()).await,
            Err(VncError::Protocol(_))
        ));
    }
}
