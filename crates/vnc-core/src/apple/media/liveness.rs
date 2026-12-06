//! Activity on the negotiated video leg. Idle senders can report without
//! sending pictures. Audio and the RFB socket have independent lifetimes.
use std::time::Duration;

use remote_media_transport::SrtcpReceiver;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum VideoHealth {
    Receiving,
    RequestPicture,
    RefreshPicture,
    Unavailable,
}

pub struct AppleVideoLiveness {
    reports: [ReportSource; 4],
    last_activity: Duration,
    last_rtp: Option<Duration>,
    missing_rtp_since: Option<Duration>,
    probe_sent: Option<Duration>,
    refresh_on_return: bool,
}

struct ReportSource {
    receiver: SrtcpReceiver,
    previous: Option<(u32, Duration)>,
}

impl AppleVideoLiveness {
    /// All times are elapsed since this offer was accepted.
    pub fn new(master: &[u8; 46]) -> Self {
        Self {
            reports: std::array::from_fn(|_| ReportSource {
                receiver: SrtcpReceiver::discover(master),
                previous: None,
            }),
            last_activity: Duration::ZERO,
            last_rtp: None,
            missing_rtp_since: None,
            probe_sent: None,
            refresh_on_return: false,
        }
    }

    /// Called only after authentication of an expected picture payload.
    pub fn received_picture_packet(&mut self, now: Duration) {
        self.last_rtp = Some(now);
        self.missing_rtp_since = None;
        self.last_activity = now;
        self.probe_sent = None;
    }

    pub fn receive_report(&mut self, datagram: &mut [u8], now: Duration) {
        let Some(header) = datagram.get(..8) else {
            return;
        };
        let minimum = match header[1] {
            200 => 28,
            201 => 8,
            _ => return,
        } + 24 * usize::from(header[0] & 31);
        let len = (usize::from(u16::from_be_bytes([header[2], header[3]])) + 1) * 4;
        if len < minimum {
            return;
        }
        let source = u32::from_be_bytes(header[4..8].try_into().unwrap());
        let index = self
            .reports
            .iter()
            .position(|r| r.receiver.source() == Some(source))
            .or_else(|| {
                self.reports
                    .iter()
                    .position(|r| r.receiver.source().is_none())
            });
        let Some(report) = index.map(|i| &mut self.reports[i]) else {
            return;
        };
        let Ok(packet) = report.receiver.open(datagram) else {
            return;
        };

        if packet[0] & 0x20 != 0 && len - usize::from(packet[len - 1]) < minimum {
            return;
        }
        if packet[1] == 200 {
            let count = u32::from_be_bytes(packet[20..24].try_into().unwrap());
            if let Some((previous, at)) = report.previous {
                let delta = count.wrapping_sub(previous);
                // A reordered SR can have an older cumulative count.
                if delta >= 1 << 31 {
                    return;
                }
                if delta > 0 && self.last_rtp.is_none_or(|t| t < at) {
                    self.missing_rtp_since.get_or_insert(at);
                }
            }
            report.previous = Some((count, now));
        }
        // A PLI emitted during a complete outage may never have reached the
        // peer. When only control returns, ask again on the recovered path.
        if self.probe_sent.is_some()
            && now.saturating_sub(self.last_activity) >= Duration::from_secs(6)
        {
            self.refresh_on_return = true;
            self.missing_rtp_since = None;
        }
        self.last_activity = now;
        if self.missing_rtp_since.is_none() {
            self.probe_sent = None;
        }
    }

    /// Poll after the first complete display. One PLI probes an apparently
    /// silent path without discarding the last picture or decoder references.
    pub fn check(&mut self, now: Duration) -> VideoHealth {
        if std::mem::take(&mut self.refresh_on_return) {
            return VideoHealth::RefreshPicture;
        }
        let gap = now.saturating_sub(self.missing_rtp_since.unwrap_or(self.last_activity));
        if self
            .probe_sent
            .is_some_and(|sent| now.saturating_sub(sent) >= Duration::from_secs(9))
        {
            VideoHealth::Unavailable
        } else if gap >= Duration::from_secs(6) && self.probe_sent.is_none() {
            self.probe_sent = Some(now);
            VideoHealth::RequestPicture
        } else {
            VideoHealth::Receiving
        }
    }
}
