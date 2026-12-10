//! A session's sound: muted until the person unmutes it in the session
//! toolbar, and while muted the computer captures and sends nothing.
//!
//! Unmuting tells the computer to start at once and opens the speakers
//! meanwhile, so the two take the time of the slower rather than both.
use anyhow::Result;
use boundary_session::Session;
use parking_lot::Mutex;
use remote_core::SessionEvent;
use std::{collections::HashMap, sync::Arc, time::Instant};
use tokio::sync::{mpsc, watch};

/// Whether the person wants each session's sound, by session ID. Kept across
/// the reconnects of one session, so a link that drops does not mute it.
pub(crate) type Registry = Arc<Mutex<HashMap<String, watch::Sender<bool>>>>;

#[cfg(any(windows, target_os = "macos"))]
type Player = boundary_audio::Player;

/// How often what the player measured is logged while it plays.
const LOG_EVERY: std::time::Duration = std::time::Duration::from_secs(10);

pub(crate) struct Sound {
    wanted: watch::Receiver<bool>,
    offered: watch::Receiver<Option<bool>>,
    #[cfg(any(windows, target_os = "macos"))]
    player: Option<Arc<Player>>,
    /// The speakers being opened, on a thread of their own.
    #[cfg(any(windows, target_os = "macos"))]
    opening: Option<tokio::task::JoinHandle<Result<Player>>>,
    /// The speakers, once opened, before they are put to use.
    #[cfg(any(windows, target_os = "macos"))]
    opened: Option<Result<Player>>,
    /// When the person last unmuted, to say how long sound took to come.
    asked: Option<Instant>,
    /// The speakers are open but stopped, while muted.
    #[cfg(any(windows, target_os = "macos"))]
    paused: bool,
    logged: Instant,
    /// What the window was last told: available, allowed, on.
    told: Option<(bool, bool, bool)>,
}

impl Sound {
    pub(crate) fn new(session: &Session, wanted: watch::Receiver<bool>) -> Self {
        Self {
            wanted,
            offered: session.sound_offered(),
            #[cfg(any(windows, target_os = "macos"))]
            player: None,
            #[cfg(any(windows, target_os = "macos"))]
            opening: None,
            #[cfg(any(windows, target_os = "macos"))]
            opened: None,
            asked: None,
            #[cfg(any(windows, target_os = "macos"))]
            paused: false,
            logged: Instant::now(),
            told: None,
        }
    }

    /// Wait for something that changes what should play: the person's mute,
    /// the computer's word, or the speakers having opened.
    pub(crate) async fn changed(&mut self) {
        #[cfg(any(windows, target_os = "macos"))]
        if let Some(opening) = self.opening.as_mut() {
            let opened = tokio::select! {
                _ = self.wanted.changed() => None,
                _ = self.offered.changed() => None,
                opened = opening => Some(opened),
            };
            if let Some(opened) = opened {
                self.opening = None;
                self.opened = Some(
                    opened.unwrap_or_else(|_| Err(anyhow::anyhow!("Opening the speakers stopped"))),
                );
            }
            return;
        }
        tokio::select! {
            changed = self.wanted.changed() => if changed.is_err() { std::future::pending::<()>().await },
            changed = self.offered.changed() => if changed.is_err() { std::future::pending::<()>().await },
        }
    }

    /// Start or stop sound to match, and tell the window.
    pub(crate) async fn apply(
        &mut self,
        session: &Session,
        events: &mpsc::Sender<SessionEvent>,
    ) -> Result<()> {
        let offered = *self.offered.borrow_and_update();
        let wanted = *self.wanted.borrow_and_update();
        let available = offered.is_some() && cfg!(any(windows, target_os = "macos"));
        let allowed = offered == Some(true);
        let play = wanted && available && allowed;
        self.start_or_stop(session, play).await;
        let now = (available, allowed, wanted);
        if self.told != Some(now) {
            self.told = Some(now);
            super::emit(
                events,
                SessionEvent::Protocol(remote_core::ProtocolEvent::BoundarySound {
                    available,
                    allowed,
                    on: wanted,
                }),
            )
            .await?;
        }
        Ok(())
    }

    #[cfg(any(windows, target_os = "macos"))]
    async fn start_or_stop(&mut self, session: &Session, play: bool) {
        if !play {
            self.opened = None;
            if let Some(opening) = self.opening.take() {
                opening.abort();
                session.set_listening(false);
            }
            // Muted: the computer stops capturing and sending. The speakers
            // stay open, stopped, so unmuting again is quick.
            if let Some(player) = self.player.as_ref().filter(|_| !self.paused) {
                session.set_listening(false);
                log_stats(player, "muted");
                player.pause();
                self.paused = true;
            }
            return;
        }
        if let Some(player) = self.player.as_ref() {
            if self.paused {
                self.paused = false;
                self.asked = Some(Instant::now());
                player.resume();
                session.set_listening(true);
            }
            return;
        }
        if self.opening.is_some() {
            return;
        }
        if let Some(opened) = self.opened.take() {
            match opened {
                Ok(player) => {
                    let player = Arc::new(player);
                    session.set_audio_sink(Some(player.clone()));
                    self.player = Some(player);
                    if let Some(asked) = self.asked {
                        tracing::info!(took = ?asked.elapsed(), "boundary sound: speakers open after unmute");
                    }
                }
                Err(error) => {
                    tracing::warn!(error = %format!("{error:#}"), "boundary sound: cannot play on this computer");
                    session.set_listening(false);
                }
            }
            return;
        }
        // The computer is told first, so its capture starts while the
        // speakers here open.
        self.asked = Some(Instant::now());
        session.set_listening(true);
        self.opening = Some(tokio::task::spawn_blocking(Player::open));
    }

    #[cfg(not(any(windows, target_os = "macos")))]
    async fn start_or_stop(&mut self, _session: &Session, _play: bool) {}

    /// A picture arrived, taken at `captured` on the computer's session
    /// clock: sound lines itself up with it.
    pub(crate) fn video(&mut self, captured: Option<u64>) {
        #[cfg(any(windows, target_os = "macos"))]
        if let (Some(player), Some(captured)) = (self.player.as_ref(), captured) {
            player.video(captured, Instant::now());
            if self.logged.elapsed() >= LOG_EVERY {
                self.logged = Instant::now();
                log_stats(player, "playing");
            }
        }
        #[cfg(not(any(windows, target_os = "macos")))]
        let _ = (captured, LOG_EVERY, &self.logged, &self.asked);
    }
}

#[cfg(any(windows, target_os = "macos"))]
fn log_stats(player: &Player, when: &str) {
    let s = player.stats();
    tracing::info!(
        when,
        received = s.counts.received,
        played = s.counts.played,
        late = s.counts.late,
        recovered = s.counts.recovered,
        concealed = s.counts.concealed,
        restarts = s.counts.restarts,
        dropped = s.counts.dropped,
        underruns = s.underruns,
        target_ms = s.target_ms,
        device_ms = s.device_ms,
        delay_ms = s.delay_ms,
        video_ms = ?s.video_ms,
        av_offset_ms = ?s.av_offset_ms,
        "boundary sound"
    );
}

#[cfg(any(windows, target_os = "macos"))]
impl Drop for Sound {
    fn drop(&mut self) {
        if let Some(opening) = self.opening.take() {
            opening.abort();
        }
        if let Some(player) = self.player.as_ref() {
            log_stats(player, "ended");
        }
    }
}
