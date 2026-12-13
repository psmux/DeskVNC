//! A configurable in-process RDP server for end to end tests
//! (PRDRDP/12 §8.4, PRDRDP/09 §3).
//!
//! It speaks the real wire protocol over a real TCP socket bound to
//! `127.0.0.1:0`, so the client under test exercises `vnc-transport`,
//! `rdp-core`'s framer and its connection sequence exactly as it would
//! against a Windows host. That is the argument
//! `crates/vnc-core/tests/common/mock_server.rs:3` makes for the RFB mock and
//! it holds here: a `DuplexStream` would skip the transport layer and prove
//! less.
//!
//! **The one rule that makes this affordable is in `rdp-pdu`: every PDU type
//! implements both `Decode` and `Encode`.** The mock is a state machine over
//! the same type definitions the client uses, writing where the client reads
//! and reading where the client writes. Its size comes from scenario
//! plumbing, not from wire formats.
//!
//! Everything the client sends is recorded (see [`Recorded`]) so tests can
//! make assertions about what reached the wire, and the mock can be told to
//! misbehave in the specific ways the connection sequence has to survive.
//!
//! # What it does not do
//!
//! No TLS and no CredSSP. The mock has no certificate, so it answers the
//! X.224 negotiation with `PROTOCOL_SSL` and the test drives the phases
//! either side of the upgrade separately: `negotiate_security` over the
//! socket, then `after_upgrade` over the same socket. Both are the production
//! functions; what is skipped is the handshake between them, which needs a
//! committed test key pair (PRDRDP/12 §3.14 `tests/common/certs.rs`) that
//! does not exist yet.
//!
//! # What it does after the joins
//!
//! Phases 6 to 10 and then a live session: it reads the Client Info PDU,
//! answers licensing, sends a Demand Active, reads the Confirm Active and the
//! four finalisation PDUs, sends its own four, and then draws one bitmap
//! update on the fast path and reads whatever input comes back. That is what
//! makes `tests/connect.rs` able to assert a decoded pixel and an input event
//! round trip rather than only the shape of the handshake.

#![allow(dead_code)]

use std::net::SocketAddr;
use std::sync::{Arc, Mutex};

use rdp_pdu::gcc::server::{
    ServerCoreData, ServerMessageChannelData, ServerNetworkData, ServerSecurityData,
};
use rdp_pdu::io::{Decode, Encode, Payload, Writer};
use rdp_pdu::mcs::{result_code, DomainMcsPdu};
use rdp_pdu::rdp::capabilities::{ClientCapabilitySupport, InputCapabilitySet};
use rdp_pdu::rdp::client_info::ArcServerPrivatePacket;
use rdp_pdu::rdp::control::LogonInfoExtended;
use rdp_pdu::rdp::license::{
    blob_type, message_type, preamble_flags, LicenseBinaryBlob, LicenseErrorMessage,
    LicenseMessage, LicensePdu, LicensePreamble, LICENSE_PREAMBLE_LEN,
};
use rdp_pdu::rdp::{
    CapabilitySets, ClientInfoPdu, ControlPdu, DemandActivePdu, FontMapPdu, SaveSessionInfoPdu,
    ServerRedirectionPacket, ShareDataPdu, SharePdu, SynchronizePdu,
};
use rdp_pdu::update::fastpath::{encode_fastpath_update, update_code, FpUpdate, FpUpdateHeader};
use rdp_pdu::update::slowpath::GraphicsUpdate;
use rdp_pdu::update::{BitmapData, BitmapUpdate, RectExclusive, RectInclusive};
use rdp_pdu::vc::dvc::{cmd as dvc_cmd, dvc_version, read_channel_id, DvcHeader, DvcPdu};
use rdp_pdu::vc::egfx::{caps_version, codec_id, pixel_format, Capset, EgfxPdu};
use rdp_pdu::vc::static_vc::{channel_flags, ChannelPduHeader};
use rdp_pdu::x224::{
    self, security_protocol, NegotiationFailure, NegotiationResponse, X224ConnectionConfirm,
    X224ConnectionRequest, X224Negotiation,
};
use rdp_pdu::{
    ClientGccBlocks, ConferenceCreateRequest, ConferenceCreateResponse, ConnectInitial,
    ConnectResponse, DomainParameters, Reader, ServerGccBlocks,
};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

/// The first channel id the mock allocates. Real servers start the I/O
/// channel at 1003, above the user channel range's base of 1001
/// (T.125 §7, `rdp_pdu::mcs::MCS_USER_ID_BASE`).
pub const IO_CHANNEL_ID: u16 = 1003;
/// The user channel the Attach User Confirm hands back.
pub const USER_CHANNEL_ID: u16 = 1007;
/// The message channel, where connect time auto detect would arrive.
pub const MESSAGE_CHANNEL_ID: u16 = 1005;
/// The first static virtual channel id, incremented per requested channel.
pub const FIRST_VIRTUAL_CHANNEL_ID: u16 = 1010;

/// The `PDUSource` the mock puts on every Share Control PDU it sends, which is
/// what the client's Synchronize PDU has to name back
/// (MS-RDPBCGR 2.2.1.14.1).
pub const SERVER_PDU_SOURCE: u16 = 0x03ea;

/// The `shareId` the Demand Active hands out. Every Share Data PDU the client
/// sends afterwards has to echo it.
pub const SHARE_ID: u32 = 0x0010_3ea9;

/// The desktop size the mock's Bitmap capability set announces.
///
/// Deliberately not the 1024 by 768 the client asks for in `TS_UD_CS_CORE`, so
/// a test can prove the client adopts the server's answer rather than its own
/// request (MS-RDPBCGR 2.2.7.1.2).
pub const SERVER_DESKTOP: (u16, u16) = (800, 600);

/// The dynamic channel id the mock gives the display control channel
/// (MS-RDPEDISP 1.5). Any non zero value distinct from the graphics one.
pub const DISPLAY_DVC_CHANNEL_ID: u32 = 4;

/// `DISPLAYCONTROL_CAPS_PDU.MaxNumMonitors` the mock advertises
/// (MS-RDPEDISP 2.2.2.1).
pub const DISPLAY_MAX_MONITORS: u32 = 4;
/// `MaxMonitorAreaFactorA`, so the budget is four 8192 by 8192 monitors.
pub const DISPLAY_AREA_FACTOR: u32 = 8192;

/// `ARC_SC_PRIVATE_PACKET.LogonId` the mock mints (MS-RDPBCGR 2.2.4.2).
pub const COOKIE_LOGON_ID: u32 = 0x0000_2a2a;
/// `ARC_SC_PRIVATE_PACKET.ArcRandomBits` the mock mints. Sixteen bytes, and
/// the client's `SecurityVerifier` is the HMAC-MD5 of thirty two zero bytes
/// under them (5.5 step 4).
pub const COOKIE_RANDOM_BITS: [u8; 16] = [
    0xa8, 0x02, 0xe7, 0x25, 0xe2, 0x4c, 0x82, 0xb7, 0x52, 0xa5, 0x53, 0x50, 0x34, 0x98, 0xa1, 0xa8,
];

/// `RDP_SERVER_REDIRECTION_PACKET.SessionID` the mock redirects to.
pub const REDIRECT_SESSION_ID: u32 = 0x0000_00b1;
/// The `LoadBalanceInfo` the mock hands out, which the next Connection
/// Request has to carry as its routing token (MS-RDPBCGR 3.2.5.3.1).
pub const REDIRECT_ROUTING_TOKEN: &[u8] = b"tsv://MS Terminal Services Plugin.1.mock";
/// The `UserName` the redirection carries, so a test can prove the credential
/// out of the packet reached the next Client Info PDU.
pub const REDIRECT_USERNAME: &str = "redirected-user";

/// The routing token gnome-remote-desktop's system daemon puts in a handover,
/// shaped like the real one: a run of digits. The `LoadBalanceInfo` carries
/// it as `Cookie: msts=<token>\r\n`, the way FreeRDP's server writes it.
pub const HANDOVER_ROUTING_TOKEN: &[u8] = b"3147902345";
/// The one time user name of a handover.
pub const HANDOVER_USERNAME: &str = "handover-user";
/// The one time password of a handover, sent as UTF-16LE with a terminator
/// and flagged `LB_PASSWORD_IS_PK_ENCRYPTED`, which is what
/// gnome-remote-desktop does. The client must present these bytes in RDSTLS
/// unchanged.
pub const HANDOVER_PASSWORD: &str = "one-time-cookie";
/// The `RedirectionGuid` of a handover: UTF-16LE text of a Base64 string.
pub const HANDOVER_GUID: &str = "q1Jm0kX2v8nO4cRrS7tZ6A==";

/// A string as UTF-16LE with its terminator.
#[must_use]
pub fn utf16z(s: &str) -> Vec<u8> {
    let mut out: Vec<u8> = s.encode_utf16().flat_map(u16::to_le_bytes).collect();
    out.extend_from_slice(&[0, 0]);
    out
}

/// Where the mock draws its one bitmap.
pub const BITMAP_AT: (u16, u16) = (10, 20);

/// Two rows of two pixels at 24 bits per pixel, bottom row first, which is
/// what a Windows DIB body is: the first wire row is the BOTTOM row of the
/// picture. Blue underneath and red on top, so a client that forgets the flip
/// fails rather than passing on a symmetric fixture (PRDRDP/04 §2.3).
pub const BITMAP_ROWS: &[u8] = &[
    0xff, 0x00, 0x00, 0x00, 0xff, 0x00, 0x00, 0x00, // bottom row: blue
    0x00, 0x00, 0xff, 0x00, 0x00, 0x00, 0xff, 0x00, // top row: red
];

/// The dynamic channel id the mock hands the graphics channel
/// (MS-RDPEDYC 2.2.2.1). Any non zero value; three is arbitrary and is only
/// here so the client's Create Response can be checked against it.
pub const EGFX_DVC_CHANNEL_ID: u32 = 3;

/// The surface the mock creates on the graphics channel.
pub const EGFX_SURFACE_ID: u16 = 1;

/// Where that surface is mapped on the output
/// (`RDPGFX_MAP_SURFACE_TO_OUTPUT_PDU`, MS-RDPEGFX 2.2.2.15).
///
/// Deliberately not the origin, so a client that ignores the mapping and
/// emits surface coordinates fails rather than passing by accident.
pub const EGFX_SURFACE_AT: (u32, u32) = (10, 20);

/// The surface's geometry.
pub const EGFX_SURFACE_SIZE: (u16, u16) = (64, 64);

/// The `frameId` of the one frame the mock draws (MS-RDPEGFX 2.2.2.11).
pub const EGFX_FRAME_ID: u32 = 42;

/// Two pixels of `RDPGFX_CODECID_UNCOMPRESSED`: B, G, R, X per pixel, top
/// down, rows packed to `width * 4` (MS-RDPEGFX 2.2.2.1).
///
/// Red then blue, so a client that swapped the channels or read the row
/// backwards fails rather than passing on a symmetric fixture.
pub const EGFX_PIXELS: &[u8] = &[
    0x00, 0x00, 0xff, 0x00, // red
    0xff, 0x00, 0x00, 0x00, // blue
];

/// Where the mock draws inside the surface.
pub const EGFX_DRAW_AT: (u16, u16) = (2, 3);

/// The text the mock puts on its clipboard for the client to fetch.
///
/// CRLF on the wire, because that is what Windows puts on a clipboard
/// (MS-RDPECLIP 2.2.5.2). The client has to hand the shell the LF form.
pub const CLIPBOARD_FROM_SERVER: &str = "server side\r\nsecond line";

/// `CF_UNICODETEXT` (MS-RDPECLIP 1.3.1.2).
pub const CF_UNICODETEXT: u32 = 13;

/// `CLIPRDR_HEADER.msgType` values the mock uses (MS-RDPECLIP 2.2.1).
pub mod clip_msg {
    /// `CB_MONITOR_READY`.
    pub const MONITOR_READY: u16 = 0x0001;
    /// `CB_FORMAT_LIST`.
    pub const FORMAT_LIST: u16 = 0x0002;
    /// `CB_FORMAT_LIST_RESPONSE`.
    pub const FORMAT_LIST_RESPONSE: u16 = 0x0003;
    /// `CB_FORMAT_DATA_REQUEST`.
    pub const FORMAT_DATA_REQUEST: u16 = 0x0004;
    /// `CB_FORMAT_DATA_RESPONSE`.
    pub const FORMAT_DATA_RESPONSE: u16 = 0x0005;
    /// `CB_CLIP_CAPS`.
    pub const CLIP_CAPS: u16 = 0x0007;
    /// `CB_RESPONSE_OK`.
    pub const RESPONSE_OK: u16 = 0x0001;
}

/// How the mock answers the X.224 Connection Request.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Negotiation {
    /// `RDP_NEG_RSP` selecting this protocol.
    Select(u32),
    /// `RDP_NEG_FAILURE` with this code (MS-RDPBCGR 2.2.1.2.2).
    Fail(u32),
    /// A Connection Confirm with no negotiation structure at all, which means
    /// the server does not understand negotiation and has chosen standard RDP
    /// security. A real case, not a theoretical one.
    NoStructure,
    /// What gnome-remote-desktop's handover daemon does with the connection
    /// that follows its redirection: select `PROTOCOL_RDSTLS` when the
    /// request offered it and then run the server side of RDSTLS
    /// (MS-RDPBCGR 5.4.5.3), answering success only for the handover's user
    /// name, password and GUID. A request without RDSTLS gets
    /// `HYBRID_REQUIRED_BY_SERVER`.
    Rdstls,
}

/// What the mock does after the channel joins.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SessionBehaviour {
    /// Nothing. The old behaviour, for the tests that only care about the MCS
    /// phases.
    StopAfterJoins,
    /// The whole of phases 6 to 10, then one bitmap update and an input read.
    Serve,
    /// The same, but with no licensing PDU at all: straight from the Client
    /// Info PDU to the Demand Active. A real case on some non Microsoft
    /// servers, and the one that catches a client which assumes a security
    /// header is there.
    ServeWithoutLicensing,
    /// [`SessionBehaviour::Serve`], except that the server's Font Map has no
    /// body at all: only the Share Control and Share Data headers, with
    /// `pduType2` 0x28. What VirtualBox VRDE sends (issue #148).
    ServeEmptyFontMap,
    /// [`SessionBehaviour::Serve`], except that the server's Synchronize has
    /// no body at all, the same shape as the VirtualBox Font Map.
    ServeEmptySynchronize,
    /// Answer licensing with `ERR_NO_LICENSE_SERVER`, which is a refusal the
    /// client must report as a sentence rather than carry on through.
    RefuseLicence,
    /// Play an RD licence server: a `LICENSE_REQUEST` with a certificate,
    /// a platform challenge, and a `NEW_LICENSE` carrying
    /// [`MOCK_LICENCE`], then the rest of [`SessionBehaviour::Serve`].
    IssueLicence,
    /// The whole of phases 6 to 10, and then a virtual channel session
    /// instead of a legacy bitmap: the drdynvc version handshake, the
    /// graphics channel with one frame on it, and a clipboard exchange in
    /// both directions.
    ServeChannels,
    /// The same, but the graphics frame is an EGFX message that decompresses
    /// into bytes that are not EGFX commands.
    ///
    /// That is the shape a wrong row in the ZGFX literal token table produces
    /// (`docs/RDP_SPEC_NOTES.md` §1.1), and the client has to report it
    /// rather than draw whatever fell out.
    ServeMalformedEgfx,
    /// [`SessionBehaviour::ServeChannels`], except that both channels open
    /// before the Font Map rather than after it: the drdynvc version
    /// handshake, the clipboard's `CB_CLIP_CAPS` and its `CB_MONITOR_READY`
    /// all arrive while the client is still finishing the connection.
    ///
    /// Windows sends channel traffic as soon as the channels are joined, and
    /// a session that resumes a disconnected logon already has `rdpclip`
    /// running, so its first clipboard PDUs overtake the finalisation. A
    /// client that reads them as I/O channel PDUs loses the Monitor Ready,
    /// and with it the clipboard for the whole session.
    ServeChannelsDuringActivation,
    /// Phases 6 to 10, then a Save Session Info PDU carrying an auto
    /// reconnect cookie (MS-RDPBCGR 2.2.10.1.1.4 wrapping 2.2.4.2), and then
    /// the socket closes with no ultimatum.
    ///
    /// The shape of a dropped link: MS-RDPBCGR 1.3.1.4.2 makes every closing
    /// PDU optional, so a bare close is legal and is what a Wi-Fi roam looks
    /// like. The client must classify it as transient and come back with the
    /// cookie in its next Client Info PDU.
    CookieThenDrop,
    /// Connect time network characteristics detection the way
    /// gnome-remote-desktop runs it (MS-RDPBCGR 2.2.14), then the rest of
    /// [`SessionBehaviour::Serve`].
    ///
    /// Between the Client Info PDU and licensing the mock sends a Bandwidth
    /// Measure Start, one Payload and a Stop on the message channel, and then
    /// does nothing until the client answers with the Bandwidth Measure
    /// Results. Then one RTT Measure Request, and again nothing until the
    /// response. gnome-remote-desktop has no timeout on either wait, so a
    /// client that stays silent never reaches the Demand Active (issue #59).
    AwaitAutoDetect,
    /// Unless the Client Core Data advertised the graphics pipeline, send a
    /// Deactivate All where the Demand Active belongs and close the
    /// connection, with no Set Error Info. Otherwise the whole of
    /// [`SessionBehaviour::Serve`]. What gnome-remote-desktop does to a
    /// client without MS-RDPEGFX.
    RequireGraphicsPipeline,
    /// Phases 6 to 10, then a Standard Server Redirection PDU
    /// (MS-RDPBCGR 2.2.13.2) naming this same mock as the target, with a
    /// `LoadBalanceInfo` the next Connection Request has to echo as its
    /// routing token (3.2.5.3.1).
    RedirectAfterLogon,
    /// What GNOME Remote Login sends once the user has signed in at the
    /// login screen: a redirection with no target address, a
    /// `LoadBalanceInfo` of `Cookie: msts=<token>\r\n`, a one time user
    /// name, a password flagged `LB_PASSWORD_IS_PK_ENCRYPTED`, a
    /// `RedirectionGuid` and a `TargetCertificate`.
    HandoverWithoutTarget,
    /// A redirection with no target and no routing token, which leaves the
    /// client nowhere to go.
    RedirectNowhere,
}

/// How the mock answers the MCS Connect Initial.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum McsBehaviour {
    /// A well formed Connect Response and every join confirmed.
    Normal,
    /// A Connect Response that asks for standard RDP security, which the
    /// client must refuse before sending a credential.
    DemandStandardSecurity,
    /// Refuse the join for the I/O channel, which is a connect failure.
    RefuseIoChannelJoin,
    /// Refuse the join for the last virtual channel, which is survivable.
    RefuseLastVirtualChannelJoin,
    /// Answer the Connect Initial with a channel id array of the wrong
    /// length, which the client must refuse rather than pairing up by
    /// position.
    WrongChannelCount,
    /// Answer the Attach User Request with a refusal.
    RefuseAttachUser,
    /// Send an MCS Disconnect Provider Ultimatum instead of the Connect
    /// Response.
    DisconnectDuringConnect,
}

/// What the mock should do.
#[derive(Debug, Clone)]
pub struct MockConfig {
    /// How to answer the X.224 Connection Request.
    pub negotiation: Negotiation,
    /// How to run the MCS phases.
    pub mcs: McsBehaviour,
    /// Whether to advertise `RNS_UD_SC_SKIP_CHANNELJOIN_SUPPORTED`.
    pub skip_channel_join: bool,
    /// Whether to offer a message channel.
    pub message_channel: bool,
    /// What to do after the joins.
    pub session: SessionBehaviour,
}

impl Default for MockConfig {
    /// A server that does what a Windows host with NLA turned off does: TLS
    /// only, every channel allocated, every join confirmed, licensing answered
    /// with "no licence required", and then a live session.
    fn default() -> Self {
        Self {
            negotiation: Negotiation::Select(security_protocol::SSL),
            mcs: McsBehaviour::Normal,
            skip_channel_join: false,
            message_channel: true,
            session: SessionBehaviour::Serve,
        }
    }
}

/// What the client sent, for byte level assertions.
#[derive(Debug, Default, Clone)]
pub struct Recorded {
    /// The X.224 Connection Request, decoded.
    pub connection_request: Option<X224ConnectionRequest>,
    /// The `TS_UD_CS_*` blocks from the Connect Initial, decoded.
    pub client_blocks: Option<ClientGccBlocks>,
    /// The whole `Connect-Initial`, so a test can assert on the domain
    /// parameters as well as on the user data.
    pub domain_parameters: Option<DomainParameters>,
    /// Every Erect Domain Request the client sent.
    pub erect_domains: usize,
    /// Every Attach User Request.
    pub attach_users: usize,
    /// The channel ids the client asked to join, in the order it asked.
    pub joins: Vec<u16>,
    /// The reason code of a Disconnect Provider Ultimatum from the client.
    pub client_disconnect: Option<u8>,
    /// The `TS_INFO_PACKET` from the Client Info PDU, decoded.
    pub client_info: Option<ClientInfoPdu>,
    /// How many TCP connections the client has made. Every reconnect and
    /// every redirection is one more.
    pub connections: usize,
    /// The `autoReconnectCookie` of each connection's Client Info PDU, in
    /// order, so a test can say "the second attempt offered the cookie the
    /// first was given" (MS-RDPBCGR 2.2.4.3).
    pub auto_reconnect_cookies: Vec<Option<rdp_pdu::rdp::client_info::ArcClientPrivatePacket>>,
    /// The routing token of each connection's X.224 Connection Request, in
    /// order (MS-RDPBCGR 2.2.1.1).
    pub routing_tokens: Vec<Option<Vec<u8>>>,
    /// The `requestedProtocols` of each connection's Connection Request, in
    /// order (MS-RDPBCGR 2.2.1.1.1).
    pub requested_protocols: Vec<u32>,
    /// Every RDSTLS Authentication Request the client sent
    /// (MS-RDPBCGR 2.2.17.2.1).
    pub rdstls_requests: Vec<rdp_pdu::rdstls::RdstlsPasswordRequest>,
    /// The `shareId` the client echoed in its Confirm Active.
    pub confirmed_share_id: Option<u32>,
    /// The `capabilitySetType` of every set the client confirmed, in order.
    pub confirmed_capabilities: Vec<u16>,
    /// The `pduType2` of every Share Data PDU the client sent after the
    /// Confirm Active, in order.
    pub finalization: Vec<u8>,
    /// Every `DISPLAYCONTROL_MONITOR_LAYOUT_PDU` the client sent, decoded to
    /// the fields a test asserts on (MS-RDPEDISP 2.2.2.2).
    pub monitor_layouts: Vec<MonitorLayoutRecord>,
    /// Every fast path input event the client sent, in order.
    pub input_events: Vec<rdp_pdu::input::fastpath::FastPathInputEvent>,
    /// When each of input_events arrived, one entry per event.
    pub input_times: Vec<std::time::Instant>,

    // -- The virtual channels (MS-RDPEDYC, MS-RDPEGFX, MS-RDPECLIP) -------
    /// The `Version` in the client's drdynvc Capabilities Response
    /// (MS-RDPEDYC 2.2.1.2).
    pub dvc_version: Option<u16>,
    /// Every Create Response the client sent, as `(ChannelId,
    /// CreationStatus)` (MS-RDPEDYC 2.2.2.2).
    pub dvc_creations: Vec<(u32, i32)>,
    /// The capability set versions in the client's
    /// `RDPGFX_CAPS_ADVERTISE_PDU` (MS-RDPEGFX 2.2.2.18).
    pub egfx_advertised: Vec<u32>,
    /// Entries in the client's `RDPGFX_CACHE_IMPORT_OFFER_PDU`
    /// (MS-RDPEGFX 2.2.2.16), and `None` until one arrives.
    pub egfx_cache_offer: Option<usize>,
    /// Every `RDPGFX_FRAME_ACKNOWLEDGE_PDU` the client sent
    /// (MS-RDPEGFX 2.2.2.13).
    pub frame_acks: Vec<FrameAck>,
    /// True once the client has sent `CB_CLIP_CAPS` (MS-RDPECLIP 2.2.2.1).
    pub clipboard_caps: bool,
    /// The format ids of every `CB_FORMAT_LIST` the client sent, in order
    /// (MS-RDPECLIP 2.2.3.1).
    pub clipboard_formats: Vec<Vec<u32>>,
    /// The text the client handed back in a `CB_FORMAT_DATA_RESPONSE`,
    /// decoded from UTF-16LE with its terminator stripped
    /// (MS-RDPECLIP 2.2.5.2).
    pub clipboard_from_client: Option<String>,

    // Licensing (MS-RDPELE).
    /// The `bMsgType` of every licensing message the client sent, in order,
    /// across every connection.
    pub licensing: Vec<u8>,
    /// The `LicenseInfo` blob of each `LICENSE_INFO` the client presented.
    pub presented_licences: Vec<Vec<u8>>,

    // Network characteristics detection (MS-RDPBCGR 2.2.14).
    /// Every detection response the client sent, in order.
    pub autodetect_responses: Vec<AutoDetectRecord>,
}

/// One detection response the client sent (MS-RDPBCGR 2.2.14.2).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AutoDetectRecord {
    /// The MCS channel it arrived on.
    pub channel_id: u16,
    /// `responseType`.
    pub response_type: u16,
    /// `sequenceNumber`.
    pub sequence_number: u16,
    /// `timeDelta` and `byteCount`, for a Bandwidth Measure Results.
    pub results: Option<(u32, u32)>,
}

/// The filler length of each bandwidth measurement PDU the mock sends.
pub const AUTODETECT_PAYLOAD_LEN: usize = 1024;

/// The sequence number of the mock's RTT Measure Request.
pub const AUTODETECT_RTT_SEQUENCE: u16 = 0x2a;

/// One `RDPGFX_FRAME_ACKNOWLEDGE_PDU` (MS-RDPEGFX 2.2.2.13).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FrameAck {
    /// `queueDepth`: how many frames the client says are waiting to be shown.
    pub queue_depth: u32,
    /// `frameId`, the frame being acknowledged.
    pub frame_id: u32,
    /// `totalFramesDecoded`, a running count over the life of the channel.
    pub total_frames_decoded: u32,
}

/// One `DISPLAYCONTROL_MONITOR_LAYOUT` the client sent (MS-RDPEDISP
/// 2.2.2.2.1), read back by the mock's own decoder.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MonitorLayoutRecord {
    /// `NumMonitors` of the PDU this entry came from.
    pub monitors: u32,
    /// `Flags`.
    pub flags: u32,
    /// `Left` and `Top`.
    pub origin: (i32, i32),
    /// `Width` and `Height`.
    pub size: (u32, u32),
    /// `PhysicalWidth` and `PhysicalHeight`.
    pub physical: (u32, u32),
    /// `Orientation`.
    pub orientation: u32,
    /// `DesktopScaleFactor` and `DeviceScaleFactor`.
    pub scale: (u32, u32),
}

/// A running mock. Dropping it leaves the accept task to finish on its own.
pub struct MockRdpServer {
    /// Where to dial.
    pub addr: SocketAddr,
    recorded: Arc<Mutex<Recorded>>,
}

impl MockRdpServer {
    /// Bind and start serving one connection.
    pub async fn start(config: MockConfig) -> Self {
        Self::start_sequence(vec![config]).await
    }

    /// Bind and serve a sequence of connections, one configuration each.
    ///
    /// The last configuration repeats, so a two entry script is "misbehave
    /// once, then behave for as long as the client keeps coming back". This
    /// is what a reconnect and a redirection need: both are two connections
    /// to the same listener, and asserting on the second one is the whole
    /// point of the test (PRDRDP/09 §3, PRDRDP/06 §9.3).
    pub async fn start_sequence(configs: Vec<MockConfig>) -> Self {
        assert!(!configs.is_empty(), "a mock needs at least one behaviour");
        let listener = TcpListener::bind("127.0.0.1:0")
            .await
            .expect("binding the loopback");
        let addr = listener.local_addr().expect("a bound address");
        let recorded = Arc::new(Mutex::new(Recorded::default()));
        let shared = recorded.clone();
        tokio::spawn(async move {
            let mut n = 0usize;
            while let Ok((stream, _)) = listener.accept().await {
                let config = configs
                    .get(n)
                    .or_else(|| configs.last())
                    .expect("checked non empty")
                    .clone();
                n += 1;
                shared.lock().expect("not poisoned").connections = n;
                if let Err(e) = serve(stream, config, shared.clone()).await {
                    // A test that stops reading part way through is normal:
                    // the client got the error it was looking for and hung up.
                    eprintln!("mock rdp server connection {n} finished: {e}");
                }
            }
        });
        Self { addr, recorded }
    }

    /// What the client has sent so far.
    pub fn recorded(&self) -> Recorded {
        self.recorded.lock().expect("not poisoned").clone()
    }

    /// Wait until `ready` says the mock has seen what a test is about to
    /// assert on.
    ///
    /// The mock runs in its own task, so bytes the client has finished writing
    /// have not necessarily been read yet: asserting straight after the client
    /// hangs up is a race that passes on a quiet machine and fails on a loaded
    /// CI box. This is the same wait the RFB integration tests use, with the
    /// same budget.
    pub async fn wait_until(&self, ready: impl Fn(&Recorded) -> bool) -> Recorded {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        loop {
            let recorded = self.recorded();
            if ready(&recorded) || std::time::Instant::now() > deadline {
                return recorded;
            }
            tokio::time::sleep(std::time::Duration::from_millis(2)).await;
        }
    }
}

/// Whether the connection request this connection just recorded offered
/// `protocol`.
fn request_offers(recorded: &Arc<Mutex<Recorded>>, protocol: u32) -> bool {
    recorded
        .lock()
        .expect("not poisoned")
        .requested_protocols
        .last()
        .is_some_and(|r| r & protocol != 0)
}

/// The server half of RDSTLS (MS-RDPBCGR 5.4.5.3): capabilities out, the
/// authentication request in and recorded, the response out. True when the
/// request matched the handover's credentials and the connection goes on.
async fn serve_rdstls(
    stream: &mut TcpStream,
    recorded: &Arc<Mutex<Recorded>>,
) -> std::io::Result<bool> {
    use rdp_pdu::rdstls::{
        result_code, RdstlsAuthResponse, RdstlsCapabilities, RdstlsPasswordRequest,
    };

    // On a real server the capabilities come after a TLS handshake, so they
    // can never share a read with the Connection Confirm. The mock has no
    // handshake, and a client that reads both at once rightly refuses bytes
    // that arrived before the upgrade, so it waits for that read to finish.
    tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    let caps = RdstlsCapabilities {
        supported_versions: rdp_pdu::rdstls::VERSION_1,
    };
    stream.write_all(&encoded(&caps)).await?;
    stream.flush().await?;

    // Version, type, data type, then four length prefixed fields.
    let mut head = [0u8; 6];
    stream.read_exact(&mut head).await?;
    let mut body = head.to_vec();
    for _ in 0..4 {
        let mut len = [0u8; 2];
        stream.read_exact(&mut len).await?;
        let mut field = vec![0u8; usize::from(u16::from_le_bytes(len))];
        stream.read_exact(&mut field).await?;
        body.extend_from_slice(&len);
        body.extend_from_slice(&field);
    }
    let request =
        RdstlsPasswordRequest::decode(&mut Reader::new(&body)).map_err(std::io::Error::other)?;
    let ok = request.username == HANDOVER_USERNAME
        && request.password.expose() == utf16z(HANDOVER_PASSWORD).as_slice()
        && request.redirection_guid == utf16z(HANDOVER_GUID);
    recorded
        .lock()
        .expect("not poisoned")
        .rdstls_requests
        .push(request);

    let rsp = RdstlsAuthResponse {
        result_code: if ok {
            result_code::SUCCESS
        } else {
            result_code::LOGON_FAILURE
        },
    };
    stream.write_all(&encoded(&rsp)).await?;
    stream.flush().await?;
    Ok(ok)
}

/// Read one whole TPKT from `stream`.
///
/// The mock's own framer, deliberately the naive one: read the four byte
/// header, ask how many more bytes, read exactly those. The client's framer
/// is the one under test and it must not share code with this.
async fn read_tpkt(stream: &mut TcpStream) -> std::io::Result<Vec<u8>> {
    let mut header = [0u8; x224::TPKT_HEADER_LEN];
    stream.read_exact(&mut header).await?;
    let total = x224::peek_tpkt_length(&header)
        .map_err(std::io::Error::other)?
        .ok_or_else(|| std::io::Error::other("short TPKT header"))?;
    let mut frame = header.to_vec();
    frame.resize(total, 0);
    stream
        .read_exact(&mut frame[x224::TPKT_HEADER_LEN..])
        .await?;
    Ok(frame)
}

/// The licence [`SessionBehaviour::IssueLicence`] issues.
pub const MOCK_LICENCE: &[u8] = b"a mock client access licence";

/// An RD licence server, from MS-RDPELE 3.2 and 5.1: a 512 bit RSA key whose
/// private exponent it knows, so it can recover the client's premaster
/// secret and derive the same keys from it. The key derivation is
/// `rdp-auth`'s, which has its own vectors; everything else here is written
/// from the specification separately from the client.
struct LicenceServer {
    n: num_bigint_dig::BigUint,
    d: num_bigint_dig::BigUint,
    server_random: [u8; 32],
}

impl LicenceServer {
    fn new() -> Self {
        use num_bigint_dig::{BigUint, ModInverse};
        let one = BigUint::from(1u32);
        // The two largest primes below 2^256.
        let p = (BigUint::from(1u32) << 256) - BigUint::from(189u32);
        let q = (BigUint::from(1u32) << 256) - BigUint::from(357u32);
        let e = BigUint::from(65537u32);
        let phi = (&p - &one) * (&q - &one);
        let d = e
            .mod_inverse(&phi)
            .and_then(|d| d.to_biguint())
            .expect("65537 is invertible");
        Self {
            n: p * q,
            d,
            server_random: [0x5e; 32],
        }
    }

    /// `SERVER_LICENSE_REQUEST` (MS-RDPELE 2.2.2.1) with a proprietary
    /// certificate (MS-RDPBCGR 2.2.1.4.3.1.1) holding the key.
    fn request(&self) -> Vec<u8> {
        let mut modulus = self.n.to_bytes_le();
        modulus.resize(72, 0);
        let mut cert = Vec::new();
        for v in [1u32, 1, 1] {
            cert.extend_from_slice(&v.to_le_bytes());
        }
        cert.extend_from_slice(&0x0006u16.to_le_bytes());
        cert.extend_from_slice(&92u16.to_le_bytes());
        cert.extend_from_slice(b"RSA1");
        for v in [72u32, 512, 63, 65537] {
            cert.extend_from_slice(&v.to_le_bytes());
        }
        cert.extend_from_slice(&modulus);
        cert.extend_from_slice(&0x0008u16.to_le_bytes());
        cert.extend_from_slice(&72u16.to_le_bytes());
        cert.extend_from_slice(&[0u8; 72]);

        let mut body = self.server_random.to_vec();
        body.extend_from_slice(&0x0006_0000u32.to_le_bytes());
        body.extend_from_slice(&4u32.to_le_bytes());
        body.extend_from_slice(b"A\0\0\0");
        body.extend_from_slice(&4u32.to_le_bytes());
        body.extend_from_slice(b"B\0\0\0");
        body.extend_from_slice(&blob_type::KEY_EXCHG_ALG.to_le_bytes());
        body.extend_from_slice(&4u16.to_le_bytes());
        body.extend_from_slice(&1u32.to_le_bytes());
        body.extend_from_slice(&blob_type::CERTIFICATE.to_le_bytes());
        body.extend_from_slice(&(cert.len() as u16).to_le_bytes());
        body.extend_from_slice(&cert);
        body.extend_from_slice(&1u32.to_le_bytes());
        body.extend_from_slice(&blob_type::SCOPE.to_le_bytes());
        body.extend_from_slice(&13u16.to_le_bytes());
        body.extend_from_slice(b"example.test\0");
        license_frame(message_type::LICENSE_REQUEST, &body)
    }

    /// Read the client's `NEW_LICENSE_REQUEST` or `LICENSE_INFO`, recover
    /// the premaster secret, and return the keys and any licence presented.
    fn read_first(
        &self,
        payload: &[u8],
    ) -> std::io::Result<(rdp_auth::licensing::LicensingKeys, Option<Vec<u8>>)> {
        let bad = |what: &str| std::io::Error::other(format!("licensing: {what}"));
        let mut r = Reader::new(payload);
        let flags = r.u16("t").map_err(std::io::Error::other)?;
        r.u16("t").map_err(std::io::Error::other)?;
        if flags & 0x0080 == 0 {
            return Err(bad("no SEC_LICENSE_PKT"));
        }
        let msg_type = r.u8("t").map_err(std::io::Error::other)?;
        if msg_type != message_type::NEW_LICENSE_REQUEST && msg_type != message_type::LICENSE_INFO {
            return Err(bad("an unexpected first message"));
        }
        r.skip(3, "t").map_err(std::io::Error::other)?;
        r.skip(8, "t").map_err(std::io::Error::other)?;
        let client_random: [u8; 32] = r.array("t").map_err(std::io::Error::other)?;
        let sealed = LicenseBinaryBlob::read(&mut r, "t").map_err(std::io::Error::other)?;
        let sealed = sealed.data.as_slice();
        let mut pm = num_bigint_dig::BigUint::from_bytes_le(sealed.get(..64).unwrap_or(sealed))
            .modpow(&self.d, &self.n)
            .to_bytes_le();
        pm.resize(48, 0);
        let pm: [u8; 48] = pm.try_into().map_err(|_| bad("premaster"))?;
        let keys =
            rdp_auth::licensing::LicensingKeys::derive(&pm, &client_random, &self.server_random);
        let presented = if msg_type == message_type::LICENSE_INFO {
            let licence = LicenseBinaryBlob::read(&mut r, "t").map_err(std::io::Error::other)?;
            Some(licence.data.as_slice().to_vec())
        } else {
            None
        };
        Ok((keys, presented))
    }

    /// `SERVER_PLATFORM_CHALLENGE` (MS-RDPELE 2.2.2.4).
    fn challenge(keys: &rdp_auth::licensing::LicensingKeys, challenge: &[u8]) -> Vec<u8> {
        let sealed = keys.rc4(challenge);
        let mut body = 0u32.to_le_bytes().to_vec();
        body.extend_from_slice(&blob_type::ANY.to_le_bytes());
        body.extend_from_slice(&(sealed.len() as u16).to_le_bytes());
        body.extend_from_slice(&sealed);
        body.extend_from_slice(&keys.mac(challenge));
        license_frame(message_type::PLATFORM_CHALLENGE, &body)
    }

    /// Check a `CLIENT_PLATFORM_CHALLENGE_RESPONSE`: the challenge echoed and
    /// the MAC over the response data and the hardware id (MS-RDPELE
    /// 2.2.2.5).
    fn check_response(
        keys: &rdp_auth::licensing::LicensingKeys,
        payload: &[u8],
        challenge: &[u8],
    ) -> std::io::Result<()> {
        let bad = |what: &str| std::io::Error::other(format!("licensing: {what}"));
        if payload.get(4) != Some(&message_type::PLATFORM_CHALLENGE_RESPONSE) {
            return Err(bad("not a challenge response"));
        }
        let mut r = Reader::new(payload.get(8..).unwrap_or_default());
        let response = LicenseBinaryBlob::read(&mut r, "t").map_err(std::io::Error::other)?;
        let hwid = LicenseBinaryBlob::read(&mut r, "t").map_err(std::io::Error::other)?;
        let mac: [u8; 16] = r.array("t").map_err(std::io::Error::other)?;
        let mut plain = keys.rc4(response.data.as_slice());
        if plain.get(8..) != Some(challenge) {
            return Err(bad("the challenge was not echoed"));
        }
        plain.extend_from_slice(&keys.rc4(hwid.data.as_slice()));
        if keys.mac(&plain) != mac {
            return Err(bad("the response MAC does not verify"));
        }
        Ok(())
    }

    /// `SERVER_NEW_LICENSE` (MS-RDPELE 2.2.2.6).
    fn new_license(keys: &rdp_auth::licensing::LicensingKeys, licence: &[u8]) -> Vec<u8> {
        let mut plain = 0x0006_0000u32.to_le_bytes().to_vec();
        for field in [&b"example.test\0"[..], b"A\0\0\0", b"B\0\0\0", licence] {
            plain.extend_from_slice(&(field.len() as u32).to_le_bytes());
            plain.extend_from_slice(field);
        }
        let sealed = keys.rc4(&plain);
        let mut body = blob_type::ENCRYPTED_DATA.to_le_bytes().to_vec();
        body.extend_from_slice(&(sealed.len() as u16).to_le_bytes());
        body.extend_from_slice(&sealed);
        body.extend_from_slice(&keys.mac(&plain));
        license_frame(message_type::NEW_LICENSE, &body)
    }
}

/// A server licensing PDU of any type: the security header, the preamble,
/// then `body`.
fn license_frame(msg_type: u8, body: &[u8]) -> Vec<u8> {
    let mut out = vec![
        0x80,
        0x00,
        0x00,
        0x00,
        msg_type,
        preamble_flags::VERSION_3_0,
    ];
    out.extend_from_slice(&((LICENSE_PREAMBLE_LEN + body.len()) as u16).to_le_bytes());
    out.extend_from_slice(body);
    out
}

fn encoded(value: &impl Encode) -> Vec<u8> {
    let mut buf = Vec::new();
    value
        .encode_checked(&mut Writer::new(&mut buf))
        .expect("the mock encodes what the client parses");
    buf
}

fn domain_frame(pdu: &DomainMcsPdu<'_>) -> Vec<u8> {
    let mut frame = Vec::new();
    x224::write_data_tpdu_with(&mut Writer::new(&mut frame), pdu.size(), |w| pdu.encode(w))
        .expect("the mock encodes what the client parses");
    frame
}

async fn serve(
    mut stream: TcpStream,
    config: MockConfig,
    recorded: Arc<Mutex<Recorded>>,
) -> std::io::Result<()> {
    // ---- Phase 1: X.224 -------------------------------------------------
    let frame = read_tpkt(&mut stream).await?;
    let request =
        X224ConnectionRequest::decode(&mut Reader::new(&frame)).map_err(std::io::Error::other)?;
    {
        let mut rec = recorded.lock().expect("not poisoned");
        rec.routing_tokens.push(match &request.cookie {
            Some(x224::X224Cookie::RoutingToken(t)) => Some(t.clone()),
            _ => None,
        });
        rec.requested_protocols.push(
            request
                .nego
                .map(|n| n.requested_protocols)
                .unwrap_or_default(),
        );
        rec.connection_request = Some(request);
    }

    let offered_rdstls = request_offers(&recorded, security_protocol::RDSTLS);
    let negotiation = match config.negotiation {
        Negotiation::Rdstls if offered_rdstls => Negotiation::Select(security_protocol::RDSTLS),
        Negotiation::Rdstls => {
            Negotiation::Fail(rdp_pdu::x224::neg_failure::HYBRID_REQUIRED_BY_SERVER)
        }
        other => other,
    };
    let confirm = X224ConnectionConfirm {
        dst_ref: 0,
        // Non zero, as MS-RDPBCGR 4.1.2's example is, so a client that
        // accidentally requires zero fails here rather than in the field.
        src_ref: 0x1234,
        class_options: 0,
        nego: match negotiation {
            Negotiation::Select(p) => Some(X224Negotiation::Response(NegotiationResponse {
                flags: 0,
                selected_protocol: p,
            })),
            Negotiation::Fail(code) => Some(X224Negotiation::Failure(NegotiationFailure {
                failure_code: code,
            })),
            Negotiation::NoStructure | Negotiation::Rdstls => None,
        },
    };
    stream.write_all(&encoded(&confirm)).await?;
    stream.flush().await?;
    if !matches!(negotiation, Negotiation::Select(_)) {
        return Ok(());
    }

    // ---- Phase 2, RDSTLS: inside the tunnel, which the mock does not have
    if negotiation == Negotiation::Select(security_protocol::RDSTLS)
        && !serve_rdstls(&mut stream, &recorded).await?
    {
        return Ok(());
    }

    // ---- Phase 3: the Basic Settings Exchange ---------------------------
    let frame = read_tpkt(&mut stream).await?;
    let mut r = Reader::new(&frame);
    let mut body = x224::read_data_tpdu(&mut r).map_err(std::io::Error::other)?;
    let initial = ConnectInitial::decode(&mut body).map_err(std::io::Error::other)?;
    let ccr = ConferenceCreateRequest::decode(&mut Reader::new(initial.user_data))
        .map_err(std::io::Error::other)?;
    let blocks =
        ClientGccBlocks::decode(&mut Reader::new(ccr.user_data)).map_err(std::io::Error::other)?;
    let requested = blocks
        .network
        .as_ref()
        .map(|n| n.channels.len())
        .unwrap_or(0);
    {
        let mut rec = recorded.lock().expect("not poisoned");
        rec.domain_parameters = Some(initial.target_parameters);
        rec.client_blocks = Some(blocks);
    }

    if config.mcs == McsBehaviour::DisconnectDuringConnect {
        let bye = domain_frame(&DomainMcsPdu::DisconnectProviderUltimatum {
            reason: rdp_pdu::mcs::disconnect_reason::PROVIDER_INITIATED,
        });
        stream.write_all(&bye).await?;
        return Ok(());
    }

    let allocated = if config.mcs == McsBehaviour::WrongChannelCount {
        requested.saturating_sub(1)
    } else {
        requested
    };
    let channel_ids: Vec<u16> = (0..allocated as u16)
        .map(|i| FIRST_VIRTUAL_CHANNEL_ID + i)
        .collect();

    let security = if config.mcs == McsBehaviour::DemandStandardSecurity {
        // ENCRYPTION_METHOD_128BIT with ENCRYPTION_LEVEL_CLIENT_COMPATIBLE:
        // a server asking for standard RDP security (MS-RDPBCGR 2.2.1.4.3).
        ServerSecurityData {
            encryption_method: 0x0000_0002,
            encryption_level: 0x0000_0002,
            server_random: None,
            server_certificate: None,
        }
    } else {
        ServerSecurityData::default()
    };

    let server_blocks = ServerGccBlocks {
        core: Some(ServerCoreData {
            version: rdp_pdu::gcc::client::RDP_VERSION_5_PLUS,
            client_requested_protocols: Some(security_protocol::SSL | security_protocol::HYBRID),
            early_capability_flags: Some(if config.skip_channel_join {
                rdp_pdu::gcc::server::server_early_capability_flags::SKIP_CHANNELJOIN_SUPPORTED
            } else {
                0
            }),
        }),
        security: Some(security),
        network: Some(ServerNetworkData {
            io_channel_id: IO_CHANNEL_ID,
            channel_ids: channel_ids.clone(),
        }),
        message_channel: config.message_channel.then_some(ServerMessageChannelData {
            channel_id: MESSAGE_CHANNEL_ID,
        }),
        multitransport: None,
    };
    let user_data = encoded(&server_blocks);
    let gcc = encoded(&ConferenceCreateResponse {
        node_id: 1002,
        tag: 1,
        result: result_code::RT_SUCCESSFUL,
        user_data: &user_data,
    });
    let response = ConnectResponse {
        result: u32::from(result_code::RT_SUCCESSFUL),
        called_connect_id: 0,
        domain_parameters: DomainParameters::TARGET,
        user_data: &gcc,
    };
    let mut frame = Vec::new();
    x224::write_data_tpdu_with(&mut Writer::new(&mut frame), response.size(), |w| {
        response.encode(w)
    })
    .expect("the mock encodes what the client parses");
    stream.write_all(&frame).await?;
    stream.flush().await?;

    // ---- Phase 4: Channel Connection ------------------------------------
    // The client pipelines Erect Domain and Attach User in one write, so both
    // may arrive in one read. Reading TPKT by TPKT is what makes that work
    // without the mock caring.
    let frame = read_tpkt(&mut stream).await?;
    expect_domain(&frame, &recorded)?;
    let frame = read_tpkt(&mut stream).await?;
    expect_domain(&frame, &recorded)?;

    let confirm = domain_frame(&DomainMcsPdu::AttachUserConfirm {
        result: if config.mcs == McsBehaviour::RefuseAttachUser {
            result_code::RT_USER_REJECTED
        } else {
            result_code::RT_SUCCESSFUL
        },
        initiator: (config.mcs != McsBehaviour::RefuseAttachUser).then_some(USER_CHANNEL_ID),
    });
    stream.write_all(&confirm).await?;
    stream.flush().await?;
    if config.mcs == McsBehaviour::RefuseAttachUser {
        return Ok(());
    }

    // One confirm per request. The client pipelines the requests and accepts
    // the confirms in any order, so answering them in reverse is a legal
    // server and a real test of that.
    let expected_joins = 2 + usize::from(config.message_channel) + allocated;
    let mut wanted = Vec::new();
    for _ in 0..expected_joins {
        let frame = read_tpkt(&mut stream).await?;
        let mut r = Reader::new(&frame);
        let mut body = x224::read_data_tpdu(&mut r).map_err(std::io::Error::other)?;
        match DomainMcsPdu::decode(&mut body).map_err(std::io::Error::other)? {
            DomainMcsPdu::ChannelJoinRequest { channel_id, .. } => {
                recorded
                    .lock()
                    .expect("not poisoned")
                    .joins
                    .push(channel_id);
                wanted.push(channel_id);
            }
            other => {
                return Err(std::io::Error::other(format!(
                    "expected a channel join request, got choice {}",
                    other.choice_index()
                )));
            }
        }
    }

    let last_virtual = channel_ids.last().copied();
    for channel_id in wanted.into_iter().rev() {
        let refuse = match config.mcs {
            McsBehaviour::RefuseIoChannelJoin => channel_id == IO_CHANNEL_ID,
            McsBehaviour::RefuseLastVirtualChannelJoin => Some(channel_id) == last_virtual,
            _ => false,
        };
        let confirm = domain_frame(&DomainMcsPdu::ChannelJoinConfirm {
            result: if refuse {
                result_code::RT_USER_REJECTED
            } else {
                result_code::RT_SUCCESSFUL
            },
            initiator: USER_CHANNEL_ID,
            requested: channel_id,
            channel_id: (!refuse).then_some(channel_id),
        });
        stream.write_all(&confirm).await?;
    }
    stream.flush().await?;

    if config.session == SessionBehaviour::StopAfterJoins {
        // The client's next PDU is the Client Info (MS-RDPBCGR 2.2.1.11) and
        // this scenario does not answer it, so the client hangs up. Whatever
        // arrives is recorded so a test can assert the teardown was ordered.
        return drain(&mut stream, &recorded, None).await;
    }

    // ---- Phase 6: the Client Info PDU -----------------------------------
    let frame = read_tpkt(&mut stream).await?;
    let payload = expect_io_payload(&frame)?;
    let info = ClientInfoPdu::decode(&mut Reader::new(&payload)).map_err(std::io::Error::other)?;
    {
        let mut rec = recorded.lock().expect("not poisoned");
        rec.auto_reconnect_cookies.push(
            info.info
                .extra_info
                .as_ref()
                .and_then(|e| e.auto_reconnect_cookie),
        );
        rec.client_info = Some(info);
    }

    // ---- Connect time auto detect (MS-RDPBCGR 2.2.14) --------------------
    if config.session == SessionBehaviour::AwaitAutoDetect {
        connect_time_autodetect(&mut stream, &recorded).await?;
    }

    // ---- Phase 7: licensing ---------------------------------------------
    match config.session {
        SessionBehaviour::ServeWithoutLicensing => {}
        SessionBehaviour::RefuseLicence => {
            let bye = license_alert(
                rdp_pdu::codes::LicenseError::NoLicenseServer,
                rdp_pdu::codes::LicenseStateTransition::TotalAbort,
            );
            stream.write_all(&io_frame(&bye)).await?;
            stream.flush().await?;
            return drain(&mut stream, &recorded, None).await;
        }
        SessionBehaviour::IssueLicence => {
            let server = LicenceServer::new();
            stream.write_all(&io_frame(&server.request())).await?;
            stream.flush().await?;

            let frame = read_tpkt(&mut stream).await?;
            let first = expect_io_payload(&frame)?;
            let (keys, presented) = server.read_first(&first)?;
            {
                let mut rec = recorded.lock().expect("not poisoned");
                rec.licensing.push(first[4]);
                rec.presented_licences.extend(presented);
            }

            let challenge = b"T\0E\0S\0T\0\0\0";
            stream
                .write_all(&io_frame(&LicenceServer::challenge(&keys, challenge)))
                .await?;
            stream.flush().await?;

            let frame = read_tpkt(&mut stream).await?;
            let response = expect_io_payload(&frame)?;
            LicenceServer::check_response(&keys, &response, challenge)?;
            recorded
                .lock()
                .expect("not poisoned")
                .licensing
                .push(response[4]);

            stream
                .write_all(&io_frame(&LicenceServer::new_license(&keys, MOCK_LICENCE)))
                .await?;
            stream.flush().await?;
        }
        _ => {
            // The one licensing answer a TLS session actually sees: "no
            // licence is required, carry on" (MS-RDPBCGR 2.2.1.12.1.3).
            let ok = license_alert(
                rdp_pdu::codes::LicenseError::StatusValidClient,
                rdp_pdu::codes::LicenseStateTransition::NoTransition,
            );
            stream.write_all(&io_frame(&ok)).await?;
            stream.flush().await?;
        }
    }

    if config.session == SessionBehaviour::RequireGraphicsPipeline {
        let gfx = recorded
            .lock()
            .expect("not poisoned")
            .client_blocks
            .as_ref()
            .and_then(|b| b.core.as_ref())
            .and_then(|c| c.early_capability_flags)
            .is_some_and(|f| {
                f & rdp_pdu::gcc::client::early_capability_flags::SUPPORT_DYNVC_GFX_PROTOCOL != 0
            });
        if !gfx {
            let deactivate = SharePdu::DeactivateAll {
                pdu_source: SERVER_PDU_SOURCE,
                pdu: rdp_pdu::rdp::DeactivateAllPdu {
                    share_id: SHARE_ID,
                    source_descriptor: b"\0".to_vec(),
                },
            };
            stream.write_all(&io_frame(&encoded(&deactivate))).await?;
            stream.flush().await?;
            return Ok(());
        }
    }

    // ---- Phase 9: the capability exchange -------------------------------
    // The server's own advertisement. `ClientCapabilitySupport` names the two
    // optional sets from the client's side, and a server offering both is the
    // case that proves the client removes what it cannot decode rather than
    // relying on the server not to offer it.
    let capabilities = CapabilitySets::client(
        SERVER_DESKTOP.0,
        SERVER_DESKTOP.1,
        SERVER_PDU_SOURCE,
        InputCapabilitySet::client(0x0409, 4, 0, 12),
        ClientCapabilitySupport::minimal().with_surface_commands(true),
    );
    let demand = SharePdu::DemandActive {
        pdu_source: SERVER_PDU_SOURCE,
        pdu: Box::new(DemandActivePdu {
            share_id: SHARE_ID,
            source_descriptor: b"RDP\0".to_vec(),
            capabilities,
            session_id: Some(1),
        }),
    };
    stream.write_all(&io_frame(&encoded(&demand))).await?;
    stream.flush().await?;

    // The client answers with the Confirm Active and its four finalisation
    // PDUs in one write, which may arrive in one read or in five.
    for _ in 0..5 {
        let frame = read_tpkt(&mut stream).await?;
        let payload = expect_io_payload(&frame)?;
        let share = SharePdu::decode(&mut Reader::new(&payload)).map_err(std::io::Error::other)?;
        let mut rec = recorded.lock().expect("not poisoned");
        match share {
            SharePdu::ConfirmActive { pdu, .. } => {
                rec.confirmed_share_id = Some(pdu.share_id);
                rec.confirmed_capabilities = pdu
                    .capabilities
                    .sets
                    .iter()
                    .map(|set| set.capability_set_type())
                    .collect();
            }
            SharePdu::Data { pdu, .. } => rec.finalization.push(pdu.pdu_type2()),
            other => {
                return Err(std::io::Error::other(format!(
                    "expected a confirm active or a share data pdu, got {other:?}"
                )))
            }
        }
    }

    // ---- Phase 10: the server's four, the Font Map last -----------------
    let mut early_script = None;
    if config.session == SessionBehaviour::ServeChannelsDuringActivation {
        // Channel traffic ahead of the Font Map, in the order a Windows
        // server sends it: capabilities first, then Monitor Ready
        // (MS-RDPECLIP 1.3.2.1).
        let mut script = ChannelScript::new(&recorded, false)?;
        script.open_with_capabilities(&mut stream).await?;
        early_script = Some(script);
    }
    for pdu in [
        ShareDataPdu::Synchronize(SynchronizePdu::client(USER_CHANNEL_ID)),
        ShareDataPdu::Control(ControlPdu::cooperate()),
        ShareDataPdu::Control(ControlPdu {
            action: rdp_pdu::rdp::finalize::control_action::GRANTED_CONTROL,
            grant_id: USER_CHANNEL_ID,
            control_id: u32::from(SERVER_PDU_SOURCE),
        }),
        ShareDataPdu::FontMap(FontMapPdu::server()),
    ] {
        let empty = matches!(
            (&pdu, config.session),
            (
                ShareDataPdu::FontMap(_),
                SessionBehaviour::ServeEmptyFontMap
            ) | (
                ShareDataPdu::Synchronize(_),
                SessionBehaviour::ServeEmptySynchronize
            )
        );
        let pdu = if empty {
            ShareDataPdu::Other {
                pdu_type2: pdu.pdu_type2(),
                body: Payload::new(&[]),
            }
        } else {
            pdu
        };
        let share = SharePdu::data(SERVER_PDU_SOURCE, SHARE_ID, pdu);
        stream.write_all(&io_frame(&encoded(&share))).await?;
    }
    stream.flush().await?;

    // ---- The live session ------------------------------------------------
    //
    // Two shapes. The legacy one draws a bitmap on the fast path, which is
    // what every scenario before the virtual channels used. The other opens
    // drdynvc, runs the graphics channel and the clipboard, and never sends a
    // legacy bitmap at all, which is what a Windows host with the graphics
    // pipeline on actually does.
    if let Some(mut script) = early_script {
        return drain(&mut stream, &recorded, Some(&mut script)).await;
    }
    if matches!(
        config.session,
        SessionBehaviour::ServeChannels | SessionBehaviour::ServeMalformedEgfx
    ) {
        let mut script = ChannelScript::new(
            &recorded,
            config.session == SessionBehaviour::ServeMalformedEgfx,
        )?;
        script.open(&mut stream).await?;
        return drain(&mut stream, &recorded, Some(&mut script)).await;
    }

    // ---- A cookie, and then the link goes away --------------------------
    if config.session == SessionBehaviour::CookieThenDrop {
        // MS-RDPBCGR 2.2.10.1.1.4: `TS_LOGON_INFO_EXTENDED` inside a Save
        // Session Info PDU, with `LOGON_EX_AUTORECONNECTCOOKIE` set. This is
        // the only way a client ever gets a cookie.
        let cookie = SharePdu::data(
            SERVER_PDU_SOURCE,
            SHARE_ID,
            ShareDataPdu::SaveSessionInfo(Box::new(SaveSessionInfoPdu::Extended(
                LogonInfoExtended {
                    auto_reconnect_cookie: Some(ArcServerPrivatePacket {
                        logon_id: COOKIE_LOGON_ID,
                        arc_random_bits: COOKIE_RANDOM_BITS,
                    }),
                    logon_errors: None,
                },
            ))),
        );
        stream.write_all(&io_frame(&encoded(&cookie))).await?;
        stream.flush().await?;
        // Give the client time to read it, then drop the socket with no
        // ultimatum, which MS-RDPBCGR 1.3.1.4.2 allows and which is what a
        // dropped link looks like.
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        return Ok(());
    }

    // ---- A broker redirection -------------------------------------------
    if matches!(
        config.session,
        SessionBehaviour::RedirectAfterLogon
            | SessionBehaviour::HandoverWithoutTarget
            | SessionBehaviour::RedirectNowhere
    ) {
        let mut packet = ServerRedirectionPacket::new(REDIRECT_SESSION_ID);
        let lb_info: Vec<u8> = [b"Cookie: msts=", HANDOVER_ROUTING_TOKEN, b"\r\n"].concat();
        let guid = utf16z(HANDOVER_GUID);
        // Any bytes do: the client carries the container and reads none of it.
        let certificate = utf16z("AAAAAA==");
        match config.session {
            // The mock is its own redirection target, which is what makes the
            // second connection land back here and be assertable.
            SessionBehaviour::RedirectAfterLogon => {
                packet.target_net_address = Some("127.0.0.1".to_owned());
                packet.load_balance_info = Some(Payload::new(REDIRECT_ROUTING_TOKEN));
                packet.username = Some(REDIRECT_USERNAME.to_owned());
            }
            SessionBehaviour::HandoverWithoutTarget => {
                packet.load_balance_info = Some(Payload::new(&lb_info));
                packet.username = Some(HANDOVER_USERNAME.to_owned());
                packet.password = Some(rdp_pdu::SecretBytes::new(utf16z(HANDOVER_PASSWORD)));
                packet.redir_options |=
                    rdp_pdu::rdp::redirection::redir_flags::PASSWORD_IS_PK_ENCRYPTED;
                packet.redirection_guid = Some(Payload::new(&guid));
                packet.target_certificate = Some(Payload::new(&certificate));
            }
            _ => {
                packet.username = Some(REDIRECT_USERNAME.to_owned());
            }
        }
        let mut body = vec![0u8; rdp_pdu::rdp::redirection::STANDARD_PAD_LEN];
        packet
            .encode_checked(&mut Writer::new(&mut body))
            .expect("the mock encodes what the client parses");
        let share = SharePdu::ServerRedirection {
            pdu_source: SERVER_PDU_SOURCE,
            body: Payload::new(&body),
        };
        stream.write_all(&io_frame(&encoded(&share))).await?;
        stream.flush().await?;
        // The client hangs up politely after a redirection, so the ultimatum
        // is read here rather than the socket being dropped underneath it.
        return drain(&mut stream, &recorded, None).await;
    }

    // ---- The legacy live session: one bitmap update on the fast path ----
    let bitmap = BitmapUpdate {
        rectangles: vec![BitmapData {
            dest: RectInclusive {
                left: BITMAP_AT.0,
                top: BITMAP_AT.1,
                right: BITMAP_AT.0 + 1,
                bottom: BITMAP_AT.1 + 1,
            },
            width: 2,
            height: 2,
            bits_per_pixel: 24,
            flags: 0,
            compression_header: None,
            data: Payload::new(BITMAP_ROWS),
        }],
    };
    let mut body = Vec::new();
    // The two octet `updateType` a fast path body carries before the slow path
    // body proper (MS-RDPBCGR 2.2.9.1.2.1.2). `encode_body` writes the body
    // without it, and a real Windows host sends it, so the mock has to too:
    // omitting it is how this server came to agree with a decoder that was
    // skipping the field.
    Writer::new(&mut body).u16(rdp_pdu::update::slowpath::update_type::BITMAP);
    GraphicsUpdate::Bitmap(bitmap)
        .encode_body(&mut Writer::new(&mut body))
        .expect("the mock encodes what the client parses");
    let mut wire = Vec::new();
    encode_fastpath_update(
        &mut Writer::new(&mut wire),
        &[FpUpdate {
            header: FpUpdateHeader::single(update_code::BITMAP),
            data: Payload::new(&body),
        }],
    )
    .expect("the mock encodes what the client parses");
    stream.write_all(&wire).await?;
    stream.flush().await?;

    drain(&mut stream, &recorded, None).await
}

/// Read until the client hangs up, recording the input events and the
/// disconnect ultimatum.
///
/// The mock's own framer for the two framings, deliberately naive and
/// deliberately not shared with the client's: TPKT's first byte is version 3
/// and a fast path header's low two bits are the action code, which is how
/// MS-RDPBCGR 2.2.9.1.2 arranges for them to be told apart.
async fn drain(
    stream: &mut TcpStream,
    recorded: &Arc<Mutex<Recorded>>,
    mut script: Option<&mut ChannelScript>,
) -> std::io::Result<()> {
    use rdp_pdu::input::fastpath::FastPathInputPdu;

    loop {
        let mut first = [0u8; 1];
        if stream.read_exact(&mut first).await.is_err() {
            return Ok(());
        }
        if first[0] & 0x03 == 0x03 {
            let mut rest = [0u8; 3];
            stream.read_exact(&mut rest).await?;
            let header = [first[0], rest[0], rest[1], rest[2]];
            let total = x224::peek_tpkt_length(&header)
                .map_err(std::io::Error::other)?
                .ok_or_else(|| std::io::Error::other("short TPKT header"))?;
            let mut frame = header.to_vec();
            frame.resize(total, 0);
            stream
                .read_exact(&mut frame[x224::TPKT_HEADER_LEN..])
                .await?;
            let mut r = Reader::new(&frame);
            if let Ok(mut body) = x224::read_data_tpdu(&mut r) {
                match DomainMcsPdu::decode(&mut body) {
                    Ok(DomainMcsPdu::DisconnectProviderUltimatum { reason }) => {
                        recorded.lock().expect("not poisoned").client_disconnect = Some(reason);
                    }
                    // A virtual channel PDU. Without a script this is a
                    // scenario that does not run the channels, and the PDU is
                    // length prefixed so ignoring it cannot desynchronise the
                    // mock's own framing.
                    Ok(DomainMcsPdu::SendDataRequest {
                        channel_id,
                        payload,
                        ..
                    }) => {
                        if let Some(script) = script.as_deref_mut() {
                            script
                                .channel_pdu(channel_id, payload.as_slice(), stream, recorded)
                                .await?;
                        }
                    }
                    _ => {}
                }
            }
            continue;
        }

        // A fast path input PDU. Its length field is one or two bytes and the
        // top bit of the first says which (MS-RDPBCGR 2.2.8.1.2).
        let mut len1 = [0u8; 1];
        stream.read_exact(&mut len1).await?;
        let total = if len1[0] & 0x80 == 0 {
            usize::from(len1[0])
        } else {
            let mut len2 = [0u8; 1];
            stream.read_exact(&mut len2).await?;
            (usize::from(len1[0] & 0x7f) << 8) | usize::from(len2[0])
        };
        let header_len = if len1[0] & 0x80 == 0 { 2 } else { 3 };
        let mut frame = vec![0u8; total];
        frame[0] = first[0];
        frame[1] = len1[0];
        if header_len == 3 {
            // The second length byte was already consumed above.
            frame[2] = (total & 0xff) as u8;
        }
        stream.read_exact(&mut frame[header_len..]).await?;
        let pdu =
            FastPathInputPdu::decode(&mut Reader::new(&frame)).map_err(std::io::Error::other)?;
        let arrived = std::time::Instant::now();
        let mut recorded = recorded.lock().expect("not poisoned");
        recorded
            .input_times
            .extend(std::iter::repeat_n(arrived, pdu.events.len()));
        recorded.input_events.extend(pdu.events);
    }
}

/// A server licensing `ERROR_ALERT` (MS-RDPBCGR 2.2.1.12.1.3).
fn license_alert(
    error_code: rdp_pdu::codes::LicenseError,
    state_transition: rdp_pdu::codes::LicenseStateTransition,
) -> Vec<u8> {
    let message = LicenseErrorMessage {
        error_code,
        state_transition,
        error_info: LicenseBinaryBlob::empty(blob_type::ANY),
    };
    let pdu = LicensePdu {
        preamble: LicensePreamble {
            msg_type: message_type::ERROR_ALERT,
            flags: preamble_flags::VERSION_3_0,
            msg_size: (LICENSE_PREAMBLE_LEN + message.size()) as u16,
        },
        message: LicenseMessage::ErrorAlert(message),
    };
    encoded(&pdu)
}

/// Wrap an encoded slow path PDU for the I/O channel, the way a server does.
fn io_frame(body: &[u8]) -> Vec<u8> {
    domain_frame(&DomainMcsPdu::SendDataIndication {
        initiator: SERVER_PDU_SOURCE,
        channel_id: IO_CHANNEL_ID,
        payload: Payload::new(body),
    })
}

/// A server detection request on the message channel: the basic security
/// header with `SEC_AUTODETECT_REQ`, then the request (MS-RDPBCGR 2.2.14.3).
fn autodetect_frame(pdu: &rdp_pdu::rdp::AutoDetectPdu<'_>) -> Vec<u8> {
    use rdp_pdu::rdp::security::{security_flags, BasicSecurityHeader};

    let mut body = encoded(&BasicSecurityHeader::new(security_flags::AUTODETECT_REQ));
    body.extend_from_slice(&encoded(pdu));
    domain_frame(&DomainMcsPdu::SendDataIndication {
        initiator: SERVER_PDU_SOURCE,
        channel_id: MESSAGE_CHANNEL_ID,
        payload: Payload::new(&body),
    })
}

/// Read the client's next PDU, which has to be a detection response, and
/// record it.
async fn read_autodetect_response(
    stream: &mut TcpStream,
    recorded: &Arc<Mutex<Recorded>>,
) -> std::io::Result<AutoDetectRecord> {
    use rdp_pdu::rdp::security::{security_flags, SlowPathClass};
    use rdp_pdu::rdp::{decode_io_pdu, AutoDetectBody, IoPdu, IoPduContext};

    let frame = read_tpkt(stream).await?;
    let mut r = Reader::new(&frame);
    let mut body = x224::read_data_tpdu(&mut r).map_err(std::io::Error::other)?;
    let DomainMcsPdu::SendDataRequest {
        channel_id,
        payload,
        ..
    } = DomainMcsPdu::decode(&mut body).map_err(std::io::Error::other)?
    else {
        return Err(std::io::Error::other("expected a send data request"));
    };
    let bytes = payload.as_slice();
    let flags = u16::from_le_bytes([bytes[0], bytes[1]]);
    if flags & security_flags::AUTODETECT_RSP == 0 {
        return Err(std::io::Error::other(format!(
            "expected SEC_AUTODETECT_RSP, got flags {flags:#06x}"
        )));
    }
    let IoPdu::AutoDetect(pdu) = decode_io_pdu(
        &mut Reader::new(bytes),
        IoPduContext::external_security(),
        SlowPathClass::AutoDetectResponse,
    )
    .map_err(std::io::Error::other)?
    else {
        return Err(std::io::Error::other("expected a detection response"));
    };
    let record = AutoDetectRecord {
        channel_id,
        response_type: pdu.request_type,
        sequence_number: pdu.sequence_number,
        results: match pdu.body {
            AutoDetectBody::Results {
                time_delta,
                byte_count,
            } => Some((time_delta, byte_count)),
            _ => None,
        },
    };
    recorded
        .lock()
        .expect("not poisoned")
        .autodetect_responses
        .push(record);
    Ok(record)
}

/// gnome-remote-desktop's connect time detection, cut down to one bandwidth
/// round and one RTT ping: see [`SessionBehaviour::AwaitAutoDetect`].
async fn connect_time_autodetect(
    stream: &mut TcpStream,
    recorded: &Arc<Mutex<Recorded>>,
) -> std::io::Result<()> {
    use rdp_pdu::rdp::control::autodetect;
    use rdp_pdu::rdp::{AutoDetectBody, AutoDetectPdu};

    let filler = vec![0x5a; AUTODETECT_PAYLOAD_LEN];
    let request = |request_type, sequence_number, body| AutoDetectPdu {
        header_type_id: autodetect::TYPE_ID_REQUEST,
        sequence_number,
        request_type,
        body,
    };
    for pdu in [
        request(
            autodetect::BANDWIDTH_START_CONNECT,
            0,
            AutoDetectBody::Empty,
        ),
        request(
            autodetect::BANDWIDTH_PAYLOAD,
            0,
            AutoDetectBody::Payload(Payload::new(&filler)),
        ),
        request(
            autodetect::BANDWIDTH_STOP_CONNECT,
            0,
            AutoDetectBody::Payload(Payload::new(&filler)),
        ),
    ] {
        stream.write_all(&autodetect_frame(&pdu)).await?;
    }
    stream.flush().await?;
    read_autodetect_response(stream, recorded).await?;

    let ping = request(
        autodetect::RTT_REQUEST_CONNECT,
        AUTODETECT_RTT_SEQUENCE,
        AutoDetectBody::Empty,
    );
    stream.write_all(&autodetect_frame(&ping)).await?;
    stream.flush().await?;
    read_autodetect_response(stream, recorded).await?;

    // The summary has no answer; the client must take it and carry on.
    let result = request(
        autodetect::NETCHAR_RESULT_ALL,
        1,
        AutoDetectBody::NetworkCharacteristics {
            base_rtt: Some(1),
            bandwidth: Some(100_000),
            average_rtt: Some(2),
        },
    );
    stream.write_all(&autodetect_frame(&result)).await?;
    stream.flush().await
}

/// The payload of a client Send Data Request on the I/O channel.
fn expect_io_payload(frame: &[u8]) -> std::io::Result<Vec<u8>> {
    let mut r = Reader::new(frame);
    let mut body = x224::read_data_tpdu(&mut r).map_err(std::io::Error::other)?;
    match DomainMcsPdu::decode(&mut body).map_err(std::io::Error::other)? {
        DomainMcsPdu::SendDataRequest {
            channel_id,
            payload,
            ..
        } if channel_id == IO_CHANNEL_ID => Ok(payload.as_slice().to_vec()),
        other => Err(std::io::Error::other(format!(
            "expected a send data request on the I/O channel, got choice {}",
            other.choice_index()
        ))),
    }
}

/// Read a `DISPLAYCONTROL_MONITOR_LAYOUT_PDU` the client sent
/// (MS-RDPEDISP 2.2.2.2).
///
/// The mock's own decoder, written from the field table rather than shared
/// with the client's encoder, which is the rule the whole file follows: a
/// shared encoder would agree with itself about a wrong layout.
fn read_monitor_layout(message: &[u8], recorded: &Arc<Mutex<Recorded>>) -> std::io::Result<()> {
    let mut r = Reader::new(message);
    let pdu_type = r
        .u32("DISPLAYCONTROL_HEADER")
        .map_err(std::io::Error::other)?;
    let length = r
        .u32("DISPLAYCONTROL_HEADER")
        .map_err(std::io::Error::other)?;
    if pdu_type != 0x0000_0002 {
        return Err(std::io::Error::other(format!(
            "expected a monitor layout pdu, got type {pdu_type}"
        )));
    }
    if length as usize != message.len() {
        return Err(std::io::Error::other(format!(
            "Length is {length} for a {} byte pdu",
            message.len()
        )));
    }
    let layout_size = r
        .u32("DISPLAYCONTROL_MONITOR_LAYOUT_PDU")
        .map_err(std::io::Error::other)?;
    if layout_size != 40 {
        return Err(std::io::Error::other(format!(
            "MonitorLayoutSize MUST be 40, got {layout_size}"
        )));
    }
    let monitors = r
        .u32("DISPLAYCONTROL_MONITOR_LAYOUT_PDU")
        .map_err(std::io::Error::other)?;
    let mut rec = recorded.lock().expect("not poisoned");
    for _ in 0..monitors {
        let name = "DISPLAYCONTROL_MONITOR_LAYOUT";
        let mut u = || r.u32(name).map_err(std::io::Error::other);
        let flags = u()?;
        let left = u()? as i32;
        let top = u()? as i32;
        let width = u()?;
        let height = u()?;
        let physical_width = u()?;
        let physical_height = u()?;
        let orientation = u()?;
        let desktop_scale = u()?;
        let device_scale = u()?;
        rec.monitor_layouts.push(MonitorLayoutRecord {
            monitors,
            flags,
            origin: (left, top),
            size: (width, height),
            physical: (physical_width, physical_height),
            orientation,
            scale: (desktop_scale, device_scale),
        });
    }
    Ok(())
}

/// Record an Erect Domain Request or an Attach User Request.
fn expect_domain(frame: &[u8], recorded: &Arc<Mutex<Recorded>>) -> std::io::Result<()> {
    let mut r = Reader::new(frame);
    let mut body = x224::read_data_tpdu(&mut r).map_err(std::io::Error::other)?;
    let pdu = DomainMcsPdu::decode(&mut body).map_err(std::io::Error::other)?;
    let mut rec = recorded.lock().expect("not poisoned");
    match pdu {
        DomainMcsPdu::ErectDomainRequest { .. } => rec.erect_domains += 1,
        DomainMcsPdu::AttachUserRequest => rec.attach_users += 1,
        other => {
            return Err(std::io::Error::other(format!(
                "expected erect domain or attach user, got choice {}",
                other.choice_index()
            )));
        }
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// The virtual channel scenario (MS-RDPEDYC, MS-RDPEGFX, MS-RDPECLIP)
// ---------------------------------------------------------------------------

/// The server half of a virtual channel session, driven by what the client
/// says.
///
/// Reactive rather than scripted in a straight line, and that is the point: a
/// real server answers what arrives, and a mock that wrote its side in a fixed
/// order would deadlock the moment the client's ordering differed by one PDU.
/// Each arm of [`ChannelScript::channel_pdu`] is one "when the client says X,
/// answer Y", which is also how MS-RDPEDYC 1.3.1 and MS-RDPECLIP 1.3.2.1
/// describe the two sequences.
pub struct ChannelScript {
    drdynvc_id: u16,
    cliprdr_id: u16,
    /// Send an EGFX message that decompresses into nonsense instead of a
    /// frame, for the ZGFX failure mode (`docs/RDP_SPEC_NOTES.md` §1.1).
    malformed_egfx: bool,
    /// Partial static channel messages, per channel id. Everything the client
    /// sends here fits one 1600 byte chunk, but reassembling anyway is what
    /// makes the mock's framing independent of that assumption.
    partial: std::collections::HashMap<u16, Vec<u8>>,
    /// Whether the mock has already offered its own clipboard formats, so a
    /// second format list from the client does not start the exchange again.
    offered_clipboard: bool,
}

impl ChannelScript {
    /// Work out which MCS channel ids the joins gave `drdynvc` and `cliprdr`.
    ///
    /// The mock allocated them in the order the client asked for them
    /// (see `read_connect_initial`), so the name's position in
    /// `TS_UD_CS_NET` is the offset from [`FIRST_VIRTUAL_CHANNEL_ID`].
    fn new(recorded: &Arc<Mutex<Recorded>>, malformed_egfx: bool) -> std::io::Result<Self> {
        let id = |name: &str| -> std::io::Result<u16> {
            let rec = recorded.lock().expect("not poisoned");
            let index = rec
                .client_blocks
                .as_ref()
                .and_then(|b| b.network.as_ref())
                .and_then(|n| n.channels.iter().position(|c| c.name == name))
                .ok_or_else(|| {
                    std::io::Error::other(format!("the client did not ask for {name}"))
                })?;
            Ok(FIRST_VIRTUAL_CHANNEL_ID + index as u16)
        };
        Ok(Self {
            drdynvc_id: id("drdynvc")?,
            cliprdr_id: id("cliprdr")?,
            malformed_egfx,
            partial: std::collections::HashMap::new(),
            offered_clipboard: false,
        })
    }

    /// Open both channels: the drdynvc version handshake and the clipboard's
    /// `CB_MONITOR_READY`.
    ///
    /// Both are the server's first word on their channel
    /// (MS-RDPEDYC 1.3.1, MS-RDPECLIP 1.3.2.1).
    async fn open(&mut self, stream: &mut TcpStream) -> std::io::Result<()> {
        self.send_dvc(
            stream,
            &DvcPdu::Capabilities {
                version: dvc_version::V3,
                priority_charges: Some([0, 0, 0, 0]),
            },
        )
        .await?;
        self.send_clip(stream, clip_msg::MONITOR_READY, 0, &[])
            .await
    }

    /// [`Self::open`], with the server's `CB_CLIP_CAPS` ahead of the
    /// Monitor Ready, which is the order MS-RDPECLIP 1.3.2.1 gives and the
    /// order Windows uses.
    async fn open_with_capabilities(&mut self, stream: &mut TcpStream) -> std::io::Result<()> {
        self.send_clip(stream, clip_msg::CLIP_CAPS, 0, &general_capability())
            .await?;
        self.open(stream).await
    }

    /// One MCS Send Data Request on a virtual channel.
    async fn channel_pdu(
        &mut self,
        channel_id: u16,
        payload: &[u8],
        stream: &mut TcpStream,
        recorded: &Arc<Mutex<Recorded>>,
    ) -> std::io::Result<()> {
        let Some(message) = self.reassemble(channel_id, payload)? else {
            return Ok(());
        };
        if channel_id == self.drdynvc_id {
            self.drdynvc(&message, stream, recorded).await
        } else if channel_id == self.cliprdr_id {
            self.cliprdr(&message, stream, recorded).await
        } else {
            Ok(())
        }
    }

    /// The static channel layer: `CHANNEL_PDU_HEADER` and its chunks
    /// (MS-RDPBCGR 2.2.6.1).
    fn reassemble(&mut self, channel_id: u16, payload: &[u8]) -> std::io::Result<Option<Vec<u8>>> {
        let mut r = Reader::new(payload);
        let header = ChannelPduHeader::decode(&mut r).map_err(std::io::Error::other)?;
        let chunk = r.rest();
        if header.is_first() && header.is_last() {
            return Ok(Some(chunk.to_vec()));
        }
        let buf = self.partial.entry(channel_id).or_default();
        if header.is_first() {
            buf.clear();
        }
        buf.extend_from_slice(chunk);
        if header.is_last() {
            return Ok(Some(std::mem::take(buf)));
        }
        Ok(None)
    }

    /// One drdynvc PDU from the client (MS-RDPEDYC 2.2).
    async fn drdynvc(
        &mut self,
        message: &[u8],
        stream: &mut TcpStream,
        recorded: &Arc<Mutex<Recorded>>,
    ) -> std::io::Result<()> {
        // `DYNVC_CREATE` is the one PDU whose two directions share a `Cmd`:
        // a Create Request is a NUL terminated name and a Create Response is
        // four bytes of `CreationStatus`, and nothing on the wire tells them
        // apart (MS-RDPEDYC 2.2.2.1, 2.2.2.2). `DvcPdu::decode` is written for
        // the client, which only ever receives requests, and says so
        // (`crates/rdp-pdu/src/vc/dvc.rs:407`). The mock is the other end, so
        // it reads this one by hand rather than being handed a
        // `CreateRequest` with an empty name.
        if let Some(response) = read_create_response(message) {
            recorded
                .lock()
                .expect("not poisoned")
                .dvc_creations
                .push(response);
            return Ok(());
        }
        match DvcPdu::decode(&mut Reader::new(message)).map_err(std::io::Error::other)? {
            DvcPdu::Capabilities { version, .. } => {
                recorded.lock().expect("not poisoned").dvc_version = Some(version);
                // The version is settled, so the channels can be opened
                // (MS-RDPEDYC 1.3.1).
                self.send_dvc(
                    stream,
                    &DvcPdu::CreateRequest {
                        channel_id: EGFX_DVC_CHANNEL_ID,
                        channel_name: "Microsoft::Windows::RDS::Graphics".to_owned(),
                    },
                )
                .await?;
                self.send_dvc(
                    stream,
                    &DvcPdu::CreateRequest {
                        channel_id: DISPLAY_DVC_CHANNEL_ID,
                        channel_name: "Microsoft::Windows::RDS::DisplayControl".to_owned(),
                    },
                )
                .await?;
                // MS-RDPEDISP 1.3.1: the server's capabilities are the first
                // thing on the channel, and nothing may be sent before them.
                let mut caps = Vec::new();
                let mut w = Writer::new(&mut caps);
                w.u32(0x0000_0005); // DISPLAYCONTROL_PDU_TYPE_CAPS
                w.u32(20); // Length, header included
                w.u32(DISPLAY_MAX_MONITORS);
                w.u32(DISPLAY_AREA_FACTOR);
                w.u32(DISPLAY_AREA_FACTOR);
                self.send_dvc(
                    stream,
                    &DvcPdu::Data {
                        channel_id: DISPLAY_DVC_CHANNEL_ID,
                        data: Payload::new(&caps),
                        compressed: false,
                    },
                )
                .await
            }
            DvcPdu::Data {
                channel_id, data, ..
            } if channel_id == EGFX_DVC_CHANNEL_ID => {
                self.egfx(data.as_slice(), stream, recorded).await
            }
            DvcPdu::Data {
                channel_id, data, ..
            } if channel_id == DISPLAY_DVC_CHANNEL_ID => {
                read_monitor_layout(data.as_slice(), recorded)
            }
            _ => Ok(()),
        }
    }

    /// One EGFX message from the client: its commands, with no envelope
    /// (MS-RDPEGFX 2.2.1.5). Only the server's messages ride in
    /// `RDP_SEGMENTED_DATA`; xrdp 0.10 drops the channel when a client wraps
    /// its own, and FreeRDP never does.
    async fn egfx(
        &mut self,
        message: &[u8],
        stream: &mut TcpStream,
        recorded: &Arc<Mutex<Recorded>>,
    ) -> std::io::Result<()> {
        if message.first() == Some(&0xE0) || message.first() == Some(&0xE1) {
            return Err(std::io::Error::other(
                "the client wrapped an EGFX message in RDP_SEGMENTED_DATA, which only a server does",
            ));
        }
        for item in EgfxPdu::iter(message) {
            match item.map_err(std::io::Error::other)? {
                EgfxPdu::CapsAdvertise { capsets } => {
                    recorded.lock().expect("not poisoned").egfx_advertised =
                        capsets.iter().map(|c| c.version).collect();
                    // Confirm the highest set the client offered, which is
                    // what a server does (MS-RDPEGFX 3.3.5.2).
                    let confirmed = capsets
                        .iter()
                        .map(|c| c.version)
                        .max()
                        .unwrap_or(caps_version::V8);
                    self.send_egfx(
                        stream,
                        &[EgfxPdu::CapsConfirm {
                            capset: Capset::new(confirmed, &[0, 0, 0, 0]),
                        }],
                    )
                    .await?;
                }
                EgfxPdu::CacheImportOffer { entries } => {
                    recorded.lock().expect("not poisoned").egfx_cache_offer = Some(entries.len());
                    // The offer is the last thing in the opening exchange, so
                    // this is where the picture starts.
                    self.send_egfx(
                        stream,
                        &[EgfxPdu::CacheImportReply {
                            cache_slots: Vec::new(),
                        }],
                    )
                    .await?;
                    if self.malformed_egfx {
                        self.send_malformed_egfx(stream).await?;
                    } else {
                        self.send_frame(stream).await?;
                    }
                }
                EgfxPdu::FrameAcknowledge {
                    queue_depth,
                    frame_id,
                    total_frames_decoded,
                } => {
                    recorded
                        .lock()
                        .expect("not poisoned")
                        .frame_acks
                        .push(FrameAck {
                            queue_depth,
                            frame_id,
                            total_frames_decoded,
                        });
                }
                _ => {}
            }
        }
        Ok(())
    }

    /// One whole frame: a surface, its output mapping, and one rectangle
    /// between a `START_FRAME` and an `END_FRAME` (MS-RDPEGFX 3.3.5.6).
    async fn send_frame(&mut self, stream: &mut TcpStream) -> std::io::Result<()> {
        let dest = RectExclusive {
            left: EGFX_DRAW_AT.0,
            top: EGFX_DRAW_AT.1,
            right: EGFX_DRAW_AT.0 + 2,
            bottom: EGFX_DRAW_AT.1 + 1,
        };
        self.send_egfx(
            stream,
            &[
                EgfxPdu::CreateSurface {
                    surface_id: EGFX_SURFACE_ID,
                    width: EGFX_SURFACE_SIZE.0,
                    height: EGFX_SURFACE_SIZE.1,
                    pixel_format: pixel_format::XRGB_8888,
                },
                EgfxPdu::MapSurfaceToOutput {
                    surface_id: EGFX_SURFACE_ID,
                    reserved: 0,
                    output_origin_x: EGFX_SURFACE_AT.0,
                    output_origin_y: EGFX_SURFACE_AT.1,
                },
                EgfxPdu::StartFrame {
                    timestamp: 0x0001_0203,
                    frame_id: EGFX_FRAME_ID,
                },
                EgfxPdu::WireToSurface1 {
                    surface_id: EGFX_SURFACE_ID,
                    codec_id: codec_id::UNCOMPRESSED,
                    pixel_format: pixel_format::XRGB_8888,
                    dest_rect: dest,
                    bitmap_data: Payload::new(EGFX_PIXELS),
                },
                EgfxPdu::EndFrame {
                    frame_id: EGFX_FRAME_ID,
                },
            ],
        )
        .await
    }

    /// A well formed envelope holding bytes that are not EGFX commands.
    ///
    /// This is what a wrong row in the ZGFX literal token table produces: the
    /// decompression succeeds and what falls out has a `cmdId` or a
    /// `pduLength` that does not parse (`docs/RDP_SPEC_NOTES.md` §1.1). The
    /// `pduLength` here claims 65,535 bytes and eight are present.
    async fn send_malformed_egfx(&mut self, stream: &mut TcpStream) -> std::io::Result<()> {
        let mut body = vec![0xE0, 0x04];
        body.extend_from_slice(&0x000B_u16.to_le_bytes()); // RDPGFX_CMDID_STARTFRAME
        body.extend_from_slice(&0u16.to_le_bytes());
        body.extend_from_slice(&0xFFFF_u32.to_le_bytes());
        self.send_dvc(
            stream,
            &DvcPdu::Data {
                channel_id: EGFX_DVC_CHANNEL_ID,
                data: Payload::new(&body),
                compressed: false,
            },
        )
        .await
    }

    /// One `cliprdr` PDU from the client (MS-RDPECLIP 2.2.1).
    async fn cliprdr(
        &mut self,
        message: &[u8],
        stream: &mut TcpStream,
        recorded: &Arc<Mutex<Recorded>>,
    ) -> std::io::Result<()> {
        let mut r = Reader::new(message);
        let msg_type = r.u16("msgType").map_err(std::io::Error::other)?;
        let _flags = r.u16("msgFlags").map_err(std::io::Error::other)?;
        let len = r.u32("dataLen").map_err(std::io::Error::other)? as usize;
        let body = r.rest().get(..len).unwrap_or(&[]).to_vec();

        match msg_type {
            clip_msg::CLIP_CAPS => {
                recorded.lock().expect("not poisoned").clipboard_caps = true;
                self.send_clip(stream, clip_msg::CLIP_CAPS, 0, &general_capability())
                    .await
            }
            clip_msg::FORMAT_LIST => {
                let ids = long_format_ids(&body);
                let has_text = ids.contains(&CF_UNICODETEXT);
                recorded
                    .lock()
                    .expect("not poisoned")
                    .clipboard_formats
                    .push(ids);
                // The response is mandatory: a server thread waiting on it
                // hangs copy and paste for every application on the desktop
                // (MS-RDPECLIP 3.1.5.2.4).
                self.send_clip(
                    stream,
                    clip_msg::FORMAT_LIST_RESPONSE,
                    clip_msg::RESPONSE_OK,
                    &[],
                )
                .await?;
                if !self.offered_clipboard {
                    // Our own formats, so the client can raise a notify.
                    self.offered_clipboard = true;
                    self.send_clip(
                        stream,
                        clip_msg::FORMAT_LIST,
                        0,
                        &unicode_text_format_list(),
                    )
                    .await?;
                }
                if has_text {
                    // The client has text: pull it, which is what a paste on
                    // the server side does (MS-RDPECLIP 1.3.2.2).
                    self.send_clip(
                        stream,
                        clip_msg::FORMAT_DATA_REQUEST,
                        0,
                        &CF_UNICODETEXT.to_le_bytes(),
                    )
                    .await?;
                }
                Ok(())
            }
            clip_msg::FORMAT_DATA_REQUEST => {
                self.send_clip(
                    stream,
                    clip_msg::FORMAT_DATA_RESPONSE,
                    clip_msg::RESPONSE_OK,
                    &utf16_nul(CLIPBOARD_FROM_SERVER),
                )
                .await
            }
            clip_msg::FORMAT_DATA_RESPONSE => {
                recorded.lock().expect("not poisoned").clipboard_from_client =
                    Some(from_utf16_nul(&body));
                Ok(())
            }
            _ => Ok(()),
        }
    }

    /// Wrap one drdynvc PDU and put it on the wire.
    async fn send_dvc(&self, stream: &mut TcpStream, pdu: &DvcPdu<'_>) -> std::io::Result<()> {
        let body = encoded(pdu);
        stream
            .write_all(&channel_frame(self.drdynvc_id, &body))
            .await?;
        stream.flush().await
    }

    /// Wrap a sequence of EGFX commands in an uncompressed `RDP_SEGMENTED_DATA`
    /// envelope, then in a `DYNVC_DATA`, and put it on the wire.
    ///
    /// The envelope is descriptor `SINGLE` (0xE0) then a flags byte of
    /// `PACKET_COMPR_TYPE_RDP8` with `PACKET_COMPRESSED` clear (0x04). That is
    /// a real envelope and the client's `rdp_codecs::zgfx` entry point walks
    /// it; what it does not exercise is the token table, because there is no
    /// ZGFX compressor in the tree to build a compressed fixture with.
    async fn send_egfx(&self, stream: &mut TcpStream, pdus: &[EgfxPdu<'_>]) -> std::io::Result<()> {
        let mut body = vec![0xE0, 0x04];
        for pdu in pdus {
            body.extend_from_slice(&encoded(pdu));
        }
        self.send_dvc(
            stream,
            &DvcPdu::Data {
                channel_id: EGFX_DVC_CHANNEL_ID,
                data: Payload::new(&body),
                compressed: false,
            },
        )
        .await
    }

    /// Frame one `cliprdr` message and put it on the wire
    /// (MS-RDPECLIP 2.2.1).
    async fn send_clip(
        &self,
        stream: &mut TcpStream,
        msg_type: u16,
        flags: u16,
        body: &[u8],
    ) -> std::io::Result<()> {
        let mut pdu = Vec::with_capacity(8 + body.len());
        let mut w = Writer::new(&mut pdu);
        w.u16(msg_type);
        w.u16(flags);
        w.u32(body.len() as u32);
        w.bytes(body);
        stream
            .write_all(&channel_frame(self.cliprdr_id, &pdu))
            .await?;
        stream.flush().await
    }
}

/// A client `DYNVC_CREATE` read as a Create Response: the header, the channel
/// id at the width `cbId` names, then a four byte `CreationStatus`
/// (MS-RDPEDYC 2.2.2.2).
///
/// Returns `None` for anything that is not a `DYNVC_CREATE` or that does not
/// have exactly a status behind the channel id, which is what a Create
/// Request looks like.
fn read_create_response(message: &[u8]) -> Option<(u32, i32)> {
    let mut r = Reader::new(message);
    let header = DvcHeader::from_u8(r.u8("DYNVC header").ok()?);
    if header.cmd != dvc_cmd::CREATE {
        return None;
    }
    let channel_id = read_channel_id(&mut r, header.cb_id, "DYNVC_CREATE ChannelId").ok()?;
    let status = r.u32("DYNVC_CREATE CreationStatus").ok()?;
    r.is_empty().then_some((channel_id, status as i32))
}

/// One whole channel PDU in a single `CHANNEL_PDU_HEADER` chunk, inside an MCS
/// Send Data Indication (MS-RDPBCGR 2.2.6.1).
///
/// Everything the mock sends fits one chunk. A client that only handled the
/// single chunk case would still pass here, which is why
/// `crate::channels::tests` drives the multi chunk path separately.
fn channel_frame(channel_id: u16, body: &[u8]) -> Vec<u8> {
    let header = ChannelPduHeader {
        length: body.len() as u32,
        flags: channel_flags::FIRST | channel_flags::LAST,
    };
    let mut payload = Vec::with_capacity(ChannelPduHeader::LEN + body.len());
    header
        .encode(&mut Writer::new(&mut payload))
        .expect("the mock encodes what the client parses");
    payload.extend_from_slice(body);
    domain_frame(&DomainMcsPdu::SendDataIndication {
        initiator: SERVER_PDU_SOURCE,
        channel_id,
        payload: Payload::new(&payload),
    })
}

/// `CLIPRDR_CAPS` holding one `CLIPRDR_GENERAL_CAPABILITY` that agrees long
/// format names (MS-RDPECLIP 2.2.2.1.1.1).
fn general_capability() -> Vec<u8> {
    let mut body = Vec::new();
    let mut w = Writer::new(&mut body);
    w.u16(1); // cCapabilitiesSets
    w.u16(0); // pad1
    w.u16(0x0001); // CB_CAPSTYPE_GENERAL
    w.u16(12); // lengthCapability
    w.u32(0x0000_0002); // CB_CAPS_VERSION_2
    w.u32(0x0000_0002); // CB_USE_LONG_FORMAT_NAMES
    body
}

/// A long form `CLIPRDR_FORMAT_LIST` offering `CF_UNICODETEXT` and nothing
/// else (MS-RDPECLIP 2.2.3.1.2). A standard format has no name, so the name is
/// the two byte UTF-16 terminator.
fn unicode_text_format_list() -> Vec<u8> {
    let mut body = Vec::new();
    let mut w = Writer::new(&mut body);
    w.u32(CF_UNICODETEXT);
    w.u16(0);
    body
}

/// The format ids in a long form `CLIPRDR_FORMAT_LIST`
/// (MS-RDPECLIP 2.2.3.1.2).
fn long_format_ids(body: &[u8]) -> Vec<u32> {
    let mut ids = Vec::new();
    let mut r = Reader::new(body);
    while r.remaining() >= 4 {
        let Ok(id) = r.u32("formatId") else { break };
        ids.push(id);
        loop {
            match r.u16("formatName") {
                Ok(0) => break,
                Ok(_) => {}
                Err(_) => return ids,
            }
        }
    }
    ids
}

/// UTF-16LE with a NUL terminator, which is what `CF_UNICODETEXT` is
/// (MS-RDPECLIP 2.2.5.2).
fn utf16_nul(text: &str) -> Vec<u8> {
    let mut out = Vec::with_capacity(text.len() * 2 + 2);
    for unit in text.encode_utf16() {
        out.extend_from_slice(&unit.to_le_bytes());
    }
    out.extend_from_slice(&[0, 0]);
    out
}

/// The inverse of [`utf16_nul`].
fn from_utf16_nul(body: &[u8]) -> String {
    let units: Vec<u16> = body
        .as_chunks::<2>()
        .0
        .iter()
        .map(|c| u16::from_le_bytes([c[0], c[1]]))
        .take_while(|u| *u != 0)
        .collect();
    String::from_utf16_lossy(&units)
}
