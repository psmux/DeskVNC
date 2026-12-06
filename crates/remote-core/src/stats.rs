//! Per tick session statistics.
//!
//! Moved out of `vnc-core/src/types.rs` unchanged (PRDRDP/02 §2.1). The struct
//! has no `rename_all`, so its fields stay snake_case on the wire, which is
//! what `ui/src/lib/types.ts` mirrors (PRDRDP/02 §12.1 rule 2).

use serde::{Deserialize, Serialize};

/// Where [`SessionStats::rtt_ms`] came from.
///
/// The three sources are NOT equivalent and a reader that treats them as one
/// number will draw the wrong conclusion, so the source travels with the
/// figure:
///
/// * `Fence` is exact: a ClientFence the server echoes, nothing else in the
///   pipe. Only the TigerVNC family implements it.
/// * `IdleProbe` is a one-pixel non-incremental request timed into a quiet
///   gap. Nearly as clean as a fence, but it only produces a sample when the
///   screen happens to be still, so on a busy desktop it can go minutes
///   without updating.
/// * `UpdatePipeline` is the passive readout taken on the normal update path
///   (see `run_loop`): request-to-next-header during a busy streak. Always
///   available, no extra traffic, but it includes the time this client spent
///   reading the intervening update, so it reads HIGH compared with a fence.
///   Read it as "how long until the next picture", which is what the user
///   actually feels, rather than as a pure network round trip.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum RttSource {
    /// No measurement yet; `rtt_ms` is 0.0 and means nothing.
    #[default]
    None,
    Fence,
    IdleProbe,
    UpdatePipeline,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
pub struct RfbRectTiming {
    /// Mean time per data rectangle while the decoder future was being polled.
    pub active_ms: f32,
    /// Mean time per data rectangle between polls, including reads and task wakeup.
    pub wait_ms: f32,
}

/// Elapsed time in the MVS decoder during one VNC statistics tick.
#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize)]
pub struct RfbMvsDecodeTiming {
    pub rectangles: u32,
    pub total_ms: f32,
    pub max_ms: f32,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum RfbUpdateMode {
    IncrementalRequests,
    ContinuousUpdates,
    ApplePush,
    AppleHighPerformance,
    SwitchingToRequests,
    AwaitingFullRefresh,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
pub struct RfbNegotiation {
    pub security_type: u8,
    pub apple_record_layer: bool,
    pub updates: RfbUpdateMode,
}

/// Phase timings and bounding rectangle for the update after the longest gap.
#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
pub struct RfbUpdateSample {
    /// Time from the previous completed data update to this update's header.
    pub before_header_ms: Option<f32>,
    /// Time from this update's header through receipt and driver processing.
    pub after_header_ms: f32,
    pub rectangles: usize,
    /// Bounding box of all damage, including any gaps between rectangles.
    pub damage: crate::Rect,
}

/// Session totals, except for the Opus payload bitrate sampled over the last tick.
#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize)]
pub struct GameStreamAudioStats {
    pub data_packets: u64,
    pub payload_bytes: u64,
    pub payload_kbps: f32,
    /// Longest interval between data datagrams observed by the receiver this session.
    #[serde(default)]
    pub max_receive_gap_ms: f32,
    pub missing_packets: u64,
    pub concealed_packets: u64,
    pub invalid_packets: u64,
    pub decoded_packets: u64,
    pub delivery_drops: u64,
}

#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize)]
pub struct AppleMediaTiming {
    #[serde(default)]
    pub hevc: bool,
    #[serde(default)]
    pub hevc_decode_max_ms: f32,
    #[serde(default)]
    pub hevc_reordered_packets: u32,
    #[serde(default)]
    pub hevc_reorder_failures: u32,
    #[serde(default)]
    pub hevc_decode_queue_waits: u32,
    #[serde(default)]
    pub audio_decoded: u32,
    #[serde(default)]
    pub audio_missing: u32,
    #[serde(default)]
    pub audio_errors: u32,
    #[serde(default)]
    pub audio_queue_drops: u32,
    /// Longest interval between assembled pictures or HEVC strips ending in this sample.
    pub max_picture_gap_ms: Option<f32>,
    /// Longest recovery observed, including an outstanding wait at sample time.
    pub max_keyframe_wait_ms: Option<f32>,
    pub keyframe_requests: u32,
    /// Standalone RCTL reports sent to the Mac during this interval.
    #[serde(default)]
    pub rate_reports: u32,
}

#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize)]
pub struct SessionStats {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gamestream_audio: Option<GameStreamAudioStats>,
    /// Round trip in milliseconds, 0.0 until something has been measured.
    /// [`SessionStats::rtt_source`] says which instrument produced it.
    pub rtt_ms: f32,
    /// Which instrument produced `rtt_ms`. Added after the fact, so it is
    /// `#[serde(default)]`: an older peer that omits it reads as `None`.
    #[serde(default)]
    pub rtt_source: RttSource,
    /// Fraction (0.0 to 1.0) of the last stats tick this client spent inside
    /// a FramebufferUpdate: reading its header, pulling its rects off the
    /// socket and decoding them.
    ///
    /// This is the closest thing we have to "how hard is the server working
    /// for us". A server that is streaming flat out leaves the client
    /// permanently inside an update and this approaches 1.0; an idle desktop
    /// leaves the client parked in the select loop and it approaches 0.0.
    /// It is the honest signal for "we are saturating the link or the
    /// server", which is exactly the condition that made the auto tuner
    /// drive Tight compression to 0 and stream 9.9 MB/s unnoticed.
    ///
    /// It does NOT separate a slow link from a slow encoder: both keep the
    /// client inside the update. Pair it with `throughput_bps` to tell them
    /// apart (high duty + high throughput is a loaded link, high duty + low
    /// throughput is a struggling server).
    #[serde(default)]
    pub server_duty_cycle: f32,
    pub throughput_bps: f64,
    /// TX bits/sec over the last stats tick, the upload mirror of
    /// `throughput_bps`.
    pub throughput_up_bps: f64,
    pub fps: f32,
    /// Mean time per update reading and processing RFB rectangles for VNC.
    pub decode_ms: f32,
    /// Timing of data rectangles decoded during the last VNC statistics tick.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rfb_rect_timing: Option<RfbRectTiming>,
    /// MVS decoding after the payload is in memory.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rfb_mvs_decode: Option<RfbMvsDecodeTiming>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub apple_media: Option<AppleMediaTiming>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rfb_negotiation: Option<RfbNegotiation>,
    /// Longest interval between completed, nonempty RFB updates in this sample.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rfb_max_update_gap_ms: Option<f32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rfb_longest_update: Option<RfbUpdateSample>,
    /// Longest time spent delivering an RFB update to the consumer.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rfb_max_delivery_ms: Option<f32>,
    pub bytes_received: u64,
    /// Cumulative bytes written to the transport (plaintext side, same layer
    /// as `bytes_received`).
    pub bytes_sent: u64,
    pub rects_decoded: u64,
    pub current_encoding: i32,
    pub jpeg_quality: u8,
}
