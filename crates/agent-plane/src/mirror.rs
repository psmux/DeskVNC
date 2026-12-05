//! The framebuffer mirrors the plane keeps, one per session that asked for
//! one, and the `00 R6` negotiation that has to happen before any of them is
//! worth reading.
//!
//! ## The trap this module is built around
//!
//! `Framebuffer::apply`'s H.264 arm is a documented no-op
//! (`crates/vnc-core/src/pixel/framebuffer.rs:90`) and the webview decodes
//! those rectangles itself. A framebuffer mirror built beside it therefore
//! holds stale pixels in exactly the region that is moving, with no error
//! anywhere, and an agent looking at that sees a video player that never
//! started. That is worse than having no screenshot at all, because there is
//! no signal to act on.
//!
//! `encodings_for` puts `OPEN_H264` in the SetEncodings list whenever
//! `settings.allow_h264 && caps.supports_h264`
//! (`crates/vnc-core/src/quality/mod.rs:373`), `supports_h264` is true for
//! nearly every server, and Auto, Medium and Low all set `allow_h264: true`.
//! So the DEFAULT preset on a capable server gets H.264.
//! [`agent_perception::mirror_safety`] is the predicate that says so and
//! [`negotiation`] is the sequence that answers it.
//!
//! Two mechanisms answer the trap and both are load bearing.
//!
//! 1. **Negotiate it away first.** [`priming_order`] is what goes on the wire
//!    the moment a mirror is attached: on VNC the preset moves to
//!    [`QualityPreset::High`], which is the only preset that clears
//!    `allow_h264` without dropping the session to a palette, and then a
//!    `Refresh` repaints every region a live decoder context owned.
//! 2. **Poison what arrives anyway.** A renegotiation is not instant and a
//!    server may keep an in flight H.264 rectangle coming. `agent-perception`
//!    marks the region of every H.264 rectangle stale as it is applied, and a
//!    read of a stale region refuses with `STALE_REGION` rather than handing
//!    back the pixels that were underneath. Neither mechanism alone is enough:
//!    the first closes the window and the second is what makes the window
//!    itself safe.
//!
//! ## What renegotiating costs the PERSON, stated once and honestly
//!
//! A pane somebody is watching is a session, and the session has one quality
//! preset. Attaching a mirror to it moves that preset to High, so a person
//! watching sees the picture get SHARPER and the bandwidth go UP, and on a
//! link that was on Auto because it needed to be they may see the frame rate
//! drop. It is not a black screen and it is not a colour loss: `Low` and
//! `BlackAndWhite` also clear `allow_h264` and both cost colour, which is why
//! `03 §3.4` names High.
//!
//! So it happens **only when a mirror is actually requested**, and
//! [`Mirrors::detach`] hands back the preset to restore. `AGENT_BRIEF` D2 is
//! the rule that forces both halves: the interactive product does not regress
//! because an agent looked once.
//!
//! **The restore is honest about what it can know.** The shell keeps no record
//! of the preset a live session is currently on: `SessionFacts` carries the
//! lifecycle state and the framebuffer size and nothing else, and a person's
//! quality change goes straight from the toolbar to
//! `commands::session::set_quality` without passing through here. So the
//! preset restored is the one the session CONNECTED with, read from the saved
//! profile's `quality_pref`, or Auto for an ad-hoc connect. A person who
//! picked Medium by hand mid session and then had an agent attach and detach
//! ends up back on their profile's preset rather than on Medium. That is a
//! real gap, it is named in the attach reply as `restoreOnDetach` so nobody
//! has to guess, and closing it needs a field on `SessionFacts`.

use std::collections::HashMap;

use agent_perception::{
    mirror_safety, DamageDelta, DamageLog, MirrorBudget, MirrorSafety, MirrorSlot, PerceptionError,
    Read, ReadRequest, ReaderId,
};
use limb_core::fence::{ContentFence, ContentGeneration, ContentRejected};
use limb_core::observation::Timestamp;
use parking_lot::Mutex;
use remote_core::geometry::GeometryGeneration;
use remote_core::{ClientCommand, DecodedRect, ProtocolKind, QualityPreset, Rect};

/// What a caller asked for when it attached.
///
/// Three values rather than a boolean because `00 R5` splits perception in two
/// and the split is not a convenience: damage rectangles leak geometry and
/// timing and no content at all, and `03 §9 A5` makes it an acceptance
/// criterion that a client which only watches for change has **nothing
/// allocated on its behalf**. [`Perceive::Damage`] is that client, and it
/// costs a rectangle log and not a framebuffer.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Perceive {
    /// No mirror and no damage log. The default, and the only setting that
    /// changes nothing about the session a person is watching.
    #[default]
    None,
    /// Rung 1 only. Costs no framebuffer and sends no command.
    Damage,
    /// Rungs 2 to 4. Allocates a mirror and renegotiates the session.
    Frames,
}

impl Perceive {
    /// Read the `perceive` parameter, which is a boolean or one of three
    /// words.
    ///
    /// Anything unrecognised is [`Perceive::None`], so a malformed setting
    /// leaves the session on the default with no observation.
    pub fn parse(value: Option<&serde_json::Value>) -> Perceive {
        match value {
            Some(serde_json::Value::Bool(true)) => Perceive::Frames,
            Some(serde_json::Value::String(word)) => match word.as_str() {
                "frames" | "true" => Perceive::Frames,
                "damage" => Perceive::Damage,
                _ => Perceive::None,
            },
            _ => Perceive::None,
        }
    }

    pub fn wants_mirror(self) -> bool {
        matches!(self, Perceive::Frames)
    }
}

/// The commands that have to go out, in order, before a mirror may be
/// attached to a VNC session.
///
/// `03 §3.4` fixes the order and the order is the whole of it: clear
/// `allow_h264`, send SetEncodings, send `Refresh`. Turning H.264 off without
/// the refresh leaves every region a live decoder context owned holding
/// whatever the mirror last put there, which is black.
///
/// [`ClientCommand::SetQuality`] is how those first two steps are spelled from
/// the shell, because there is no command that sets `allow_h264` on its own:
/// the flag lives inside a preset, the preset drives `encodings_for`, and
/// changing the preset is what makes SetEncodings go out again.
/// [`QualityPreset::High`] is the only preset that clears the flag without
/// also dropping the session to a palette, so it is the one this returns, and
/// that is a real cost to whoever is watching the window: `Low` and
/// `BlackAndWhite` clear it too and both cost colour.
///
/// `None` when nothing needs to be done, which is a session already on a
/// preset with `allow_h264` false, or a server that never offered it.
pub fn negotiation(allow_h264: bool, server_supports_h264: bool) -> Option<[ClientCommand; 2]> {
    match mirror_safety(allow_h264, server_supports_h264) {
        MirrorSafety::Safe => None,
        MirrorSafety::H264Advertised => Some([
            ClientCommand::SetQuality(QualityPreset::High),
            ClientCommand::Refresh,
        ]),
    }
}

/// Everything that goes on one session's wire when a mirror is attached to it.
///
/// The H.264 half is asked for in its WORST case on VNC, and that is
/// deliberate rather than lazy. [`mirror_safety`] wants the session's
/// `allow_h264` and the server's `supports_h264`, and the shell records
/// neither: the quality preset lives inside the session task and
/// `ServerCapabilities` never leaves the handshake. Guessing "safe" would be
/// guessing in the direction `00 R6` says is silent, so this guesses in the
/// direction that costs the person some bandwidth and nothing else.
///
/// RDP and SSH get no `SetQuality`. No RDP encoder in this build produces
/// `RectPayload::H264` and a terminal has no framebuffer at all, so the preset
/// change would be a cost with nothing bought by it.
///
/// The `Refresh` is on every protocol and is not optional. A mirror allocated
/// against a session that has been connected for ten minutes starts as opaque
/// black; only a full non incremental update fills it, and until it does every
/// read refuses with [`PerceptionError::Priming`] rather than returning the
/// black (`03 §9 A3`).
pub fn priming_order(kind: ProtocolKind) -> Vec<ClientCommand> {
    match kind {
        ProtocolKind::Vnc => negotiation(true, true)
            .map(|steps| steps.to_vec())
            .unwrap_or_else(|| vec![ClientCommand::Refresh]),
        _ => vec![ClientCommand::Refresh],
    }
}

/// The `03 §3.4` sequence, named, for a refusal to carry.
///
/// Put on the wire rather than left in a comment because the refusal is read
/// by a model: an agent learns that pixels here are not free and that a
/// session which refuses them is refusing for a reason it can name. Computed
/// from [`negotiation`] so the sentence cannot drift from the code.
pub fn required_order() -> Vec<&'static str> {
    negotiation(true, true)
        .map(|steps| steps.iter().map(step_name).collect())
        .unwrap_or_default()
}

fn step_name(command: &ClientCommand) -> &'static str {
    match command {
        ClientCommand::SetQuality(_) => {
            "set the quality preset to high, which clears allow_h264 and makes SetEncodings go out again"
        }
        ClientCommand::Refresh => {
            "refresh, so every region a live decoder context owned is repainted rather than left black"
        }
        _ => "an unnamed step, which means negotiation() grew one and this list did not",
    }
}

/// A mirror was not attached, with the tag an agent branches on.
///
/// A sentence and a tag rather than a bare string, because `04 §4.4`'s rule is
/// that the code is what an agent matches on and the sentence beside it is
/// what an agent acts on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MirrorRefused {
    pub tag: &'static str,
    pub why: String,
}

/// What an attach still owes the session it attached to.
///
/// What the caller GOT is [`Mirrors::status`], deliberately: a second
/// description of the same mirror computed at a different instant is how the
/// two come to disagree, and the one that matters here is `primed`, which
/// changes underneath both of them the moment the refresh lands.
#[derive(Debug)]
pub struct MirrorAttached {
    /// The `03 §3.4` order, to be put on this session's wire by the caller.
    /// The caller sends it rather than this module because the command channel
    /// lives on the session registry and this module holds no registry.
    pub negotiate: Vec<ClientCommand>,
    /// The preset [`Mirrors::detach`] will hand back.
    pub restore: QualityPreset,
}

/// One session's mirror, its damage log, and what it owes the person.
#[derive(Debug)]
struct SessionMirror {
    slot: MirrorSlot,
    damage: DamageLog,
    reader: ReaderId,
    /// The framebuffer rectangle, kept here as well as in the mirror because a
    /// damage only subscriber has no mirror to read it off (`03 §9 A5`).
    size: (u16, u16),
    generation: GeometryGeneration,
    /// How many times something large has repainted on this screen.
    ///
    /// Beside the geometry generation rather than folded into it, because the
    /// two move on different events and mean different things: a desktop that
    /// never resizes holds one geometry generation for its whole life while a
    /// dozen windows open on top of it, and every one of those is a screen an
    /// agent has not read. [`limb_core::fence::ContentFence`] carries the
    /// incident and the threshold.
    ///
    /// It lives on the SessionMirror and not on the attachment because it is a
    /// fact about the machine: two attachments looking at one desktop are
    /// looking at the same repaints. What is per attachment is how much of it
    /// each has seen, and that is stored with each attachment.
    content: ContentFence,
    /// The preset to put back, and `None` when nothing was changed and there
    /// is therefore nothing to put back.
    restore: Option<QualityPreset>,
}

impl SessionMirror {
    fn bounds(&self) -> Rect {
        Rect::new(0, 0, self.size.0, self.size.1)
    }
}

/// How much of the framebuffer one update painted, in pixels.
///
/// The fallback measure for the content fence, used only when there is no
/// mirror to compare the update against. With a mirror, the fence is fed what
/// actually changed (`agent_perception::Mirror::apply`).
///
/// A plain sum over the rectangles, with no attempt to subtract the overlap
/// between two of them. Overlap makes this an over count, and it over counts in
/// the direction that trips the fence sooner rather than later, which is the
/// safe direction: an overlapping repaint is still a repaint. Deduplicating it
/// properly would be a rectangle union per update on the session's own event
/// path, which is a cost paid on every frame a person is watching to sharpen a
/// number that is compared against a threshold with a wide margin either side.
///
/// Saturating, and not because a framebuffer can overflow a `u64`: a server is
/// free to send a rectangle whose width and height are nonsense, and a wrap
/// here would turn a huge repaint into a small one, which is the one direction
/// this must never fail in.
fn covered_area(rects: &[DecodedRect]) -> u64 {
    rects.iter().fold(0u64, |sum, decoded| {
        sum.saturating_add(u64::from(decoded.rect.width) * u64::from(decoded.rect.height))
    })
}

/// Every mirror this process holds.
///
/// The budget is applied across the set and not per session, which is the
/// half of `00 R5` a per session ceiling alone does not cover: twelve mirrored
/// 4K sessions is 380 MiB and each one of them is individually admissible.
#[derive(Debug, Default)]
pub struct Mirrors {
    inner: Mutex<HashMap<String, SessionMirror>>,
    budget: MirrorBudget,
    next_reader: std::sync::atomic::AtomicU64,
}

impl Mirrors {
    /// Attach, or say why not.
    ///
    /// `size` is the desktop geometry reported by the driver, which is `None` until
    /// the first `DesktopResize`. A mirror cannot be sized without it and this
    /// refuses rather than guessing a resolution, because a mirror of the
    /// wrong size composites every rectangle at the wrong offset and reports
    /// full coverage while doing it.
    ///
    /// # Errors
    ///
    /// A [`MirrorRefused`] naming what would make it work: a terminal session,
    /// a session that has not reported its geometry yet, or a framebuffer over
    /// the pixel budget. **Never a smaller mirror than was asked for**
    /// (`00 R5`).
    pub fn attach(
        &self,
        session_id: &str,
        want: Perceive,
        kind: ProtocolKind,
        size: Option<(u16, u16)>,
        restore: QualityPreset,
        now: Timestamp,
    ) -> Result<MirrorAttached, MirrorRefused> {
        let (width, height) = match (want, size) {
            (Perceive::None, _) => {
                return Ok(MirrorAttached {
                    negotiate: Vec::new(),
                    restore,
                })
            }
            (_, Some(size)) => size,
            (_, None) => {
                return Err(MirrorRefused {
                    tag: "NO_FRAMEBUFFER",
                    why: format!(
                        "{session_id} has reported no framebuffer size, so a mirror cannot be sized. A terminal session never reports one and never will: read it with terminal.read instead. A desktop session reports one as part of connecting, so if this is a desktop, wait for limb.status to carry a size and attach again"
                    ),
                })
            }
        };

        let mut mirrors = self.inner.lock();
        // Every OTHER mirror, which is what the budget wants: this session's
        // own is either absent or about to be replaced by one the same size.
        let others: u64 = mirrors
            .iter()
            .filter(|(id, _)| id.as_str() != session_id)
            .map(|(_, held)| held.slot.bytes())
            .sum();

        let reader = ReaderId(
            self.next_reader
                .fetch_add(1, std::sync::atomic::Ordering::Relaxed),
        );
        let held = mirrors.entry(session_id.to_string()).or_insert_with(|| {
            let mut damage = DamageLog::default();
            // Subscribed here rather than at the first read, because a reader
            // that subscribes late is told nothing was dropped when in fact
            // everything before it was.
            damage.subscribe(reader);
            SessionMirror {
                slot: MirrorSlot::new(self.budget),
                damage,
                reader,
                size: (width, height),
                generation: GeometryGeneration::FIRST,
                content: ContentFence::new(),
                restore: None,
            }
        });
        held.size = (width, height);

        if !want.wants_mirror() {
            return Ok(MirrorAttached {
                negotiate: Vec::new(),
                restore,
            });
        }

        let generation = held.generation;
        // Whether THIS attach allocates the pixels, read before it does. A
        // mirror the idle reaper freed leaves its entry behind, so the entry
        // existing says nothing about whether there is a picture in it.
        let allocating = !held.slot.is_attached();
        held.slot
            .attach(width, height, generation, others, now)
            .map_err(|e| MirrorRefused {
                tag: budget_tag(&e),
                why: e.to_string(),
            })?;

        // Recorded only when this is the attach that allocated, so a second
        // attach on the same session cannot overwrite the preset the first one
        // is holding for the person.
        if held.restore.is_none() {
            held.restore = Some(restore);
        }
        // Primed whenever the pixels are new, and only then. Keying this on
        // `restore` instead was a mirror that never filled: the reaper frees
        // an idle mirror and keeps the entry, the next attach allocates fresh
        // black, sees a preset already recorded, sends no refresh, and on a
        // desktop where nothing moves the tiles are never painted, so every
        // read refuses with PRIMING for as long as the session lives. A mirror
        // that is already allocated is already primed or priming, and sending
        // the order again would be a second full repaint for nothing.
        let negotiate = if allocating {
            priming_order(kind)
        } else {
            Vec::new()
        };

        Ok(MirrorAttached { negotiate, restore })
    }

    /// Feed one coalesced `SessionEvent::FramebufferUpdate` in.
    ///
    /// **This is the seam.** The plane is the SECOND consumer of that stream
    /// and the webview is the first (`00 R22`), so the shell's own event pump
    /// calls this beside the binary frame it already sends to the window. A
    /// session nobody asked to perceive is not in the map and pays a hash
    /// lookup and nothing else, which is `03 §9 A5`.
    ///
    /// Rect by rect and in order, which is the only order that composites
    /// correctly: a `CopyRect` reads pixels an earlier rect in the same update
    /// wrote. `agent-perception` does that part; this is the plumbing.
    ///
    /// Reached from the session event consumer, which
    /// `commands::session::forward_events` calls for every update.
    pub fn feed(&self, session_id: &str, rects: &[DecodedRect], at: Timestamp) {
        let mut mirrors = self.inner.lock();
        let Some(held) = mirrors.get_mut(session_id) else {
            return;
        };
        let bounds = held.bounds();
        // How much of the picture this update CHANGED, measured by the mirror
        // as it applies it. Rectangle area is only the fallback for a session
        // with no mirror to compare against (one that watches damage only, or
        // whose mirror the idle reaper freed). The area of what a server SENT
        // is not what changed: wayvnc resends large unchanged regions around a
        // blinking caret, and measured by rectangle area every blink tripped
        // the fence, so an agent that had just looked was refused typing on a
        // screen where nothing had moved.
        let changed = held
            .slot
            .apply(rects)
            .unwrap_or_else(|| covered_area(rects));
        held.damage.record(rects, bounds, at);

        // The content fence, fed from the same update and measured PER UPDATE
        // rather than accumulated. Accumulating would eventually trip on a
        // screen that had been quietly redrawing a clock for an hour, and a
        // fence that trips on time passing teaches an agent that the refusal
        // means nothing.
        //
        // This is the second consumer of a stream a person's window is waiting
        // on (`03 §2.1`). The comparison costs one read of bytes the mirror was
        // about to overwrite anyway, and no allocation.
        let area = u64::from(bounds.width) * u64::from(bounds.height);
        if let Some(generation) = held.content.painted(changed, area) {
            // Logged at info, not debug. When an agent is refused with
            // SCREEN_CHANGED the first question anybody asks is what actually
            // repainted, and a counter that moved with no line in the log is a
            // refusal nobody can reconstruct afterwards.
            tracing::info!(
                session = %session_id,
                changed,
                sent = covered_area(rects),
                area,
                "the screen repainted materially: content generation is now {generation}"
            );
        }
    }

    /// The remote desktop changed resolution.
    ///
    /// The generation is bumped whether or not a mirror is attached, because
    /// `00 R10` is about a coordinate computed against a screen that no longer
    /// exists and a damage only reader hands out coordinates too.
    pub fn resize(&self, session_id: &str, width: u16, height: u16) {
        let mut mirrors = self.inner.lock();
        let others: u64 = mirrors
            .iter()
            .filter(|(id, _)| id.as_str() != session_id)
            .map(|(_, held)| held.slot.bytes())
            .sum();
        let Some(held) = mirrors.get_mut(session_id) else {
            return;
        };
        held.size = (width, height);
        held.generation = held.generation.next();
        // The content counter moves too. A desktop that changed resolution has
        // rearranged every window on it, so a screenshot read before the resize
        // says nothing true about what has focus now. It is bumped here rather
        // than left to the repaint that follows, because that repaint arrives
        // as whatever rectangles the server chooses to send and may not clear
        // the threshold in any single one of them.
        held.content.painted(1, 1);
        let generation = held.generation;
        if let Err(e) = held.slot.resize(width, height, generation, others) {
            // The mirror was dropped rather than kept: a session that resizes
            // to something over budget must not go on serving reads from the
            // old picture (`00 R5`). The next read answers `NO_MIRROR`, which
            // says exactly that.
            tracing::warn!(
                session = %session_id,
                "the mirror was freed on resize to {width}x{height}: {e}"
            );
        }
    }

    /// Answer one read.
    ///
    /// # Errors
    ///
    /// A [`PerceptionError`]. `PRIMING` and `STALE_REGION` are the two that
    /// matter and they are deliberately different: priming resolves on its own
    /// once the refresh lands, and staleness resolves only when the session
    /// stops advertising H.264, which is the plane's job and not the agent's.
    pub fn read(
        &self,
        session_id: &str,
        request: &ReadRequest,
        now: Timestamp,
    ) -> Result<Read, PerceptionError> {
        let mut mirrors = self.inner.lock();
        let held = mirrors
            .get_mut(session_id)
            .ok_or(PerceptionError::NoMirror)?;
        let damage = &mut held.damage;
        held.slot.read(request, damage, now)
    }

    /// May this attachment type into this session's screen?
    ///
    /// The plane's side of [`ContentFence::admit`], which is the one place the
    /// comparison is written. `observed` is the content generation the asking
    /// attachment last read PIXELS at.
    ///
    /// A session nothing is subscribed to is judged against a fresh fence
    /// rather than waved through, and that is the whole of the rule for an
    /// agent that never looked: an attachment that asked to perceive nothing
    /// has observed nothing, so it is refused and told to attach for frames and
    /// read the screen. The caller decides whether this session HAS a screen at
    /// all before it asks: a terminal has no framebuffer, no damage and nothing
    /// to observe, and fencing it would refuse every SSH session forever.
    ///
    /// # Errors
    ///
    /// A [`ContentRejected`] carrying both numbers, which the socket turns into
    /// `SCREEN_CHANGED`.
    pub fn admit_typing(
        &self,
        session_id: &str,
        observed: Option<ContentGeneration>,
    ) -> Result<(), ContentRejected> {
        let mirrors = self.inner.lock();
        match mirrors.get(session_id) {
            Some(held) => held.content.admit(observed),
            None => ContentFence::new().admit(observed),
        }
    }

    /// This session's reader id, so a rung 4 read names the right cursor.
    pub fn reader(&self, session_id: &str) -> Option<ReaderId> {
        self.inner.lock().get(session_id).map(|held| held.reader)
    }

    /// The damage since this reader last looked, consumed.
    ///
    /// Costs no framebuffer, which is the point of it (`00 R5`, `03 §9 A5`).
    pub fn take_damage(&self, session_id: &str) -> Option<(DamageDelta, Rect, GeometryGeneration)> {
        let mut mirrors = self.inner.lock();
        let held = mirrors.get_mut(session_id)?;
        let bounds = held.bounds();
        let generation = held.generation;
        Some((held.damage.take(held.reader), bounds, generation))
    }

    /// What a caller should be told about this session's pixels right now.
    pub fn status(&self, session_id: &str) -> MirrorStatus {
        let mirrors = self.inner.lock();
        match mirrors.get(session_id) {
            None => MirrorStatus::default(),
            Some(held) => MirrorStatus {
                subscribed: true,
                mirror: held.slot.is_attached(),
                primed: held.slot.get().is_some_and(|m| m.is_primed()),
                bytes: held.slot.bytes(),
                width: held.size.0,
                height: held.size.1,
                generation: held.generation,
                content: held.content.current(),
                h264_rects: held.slot.get().map_or(0, |m| m.signals().h264_rects()),
            },
        }
    }

    /// Free this session's mirror and hand back the preset to restore.
    ///
    /// `None` when nothing was renegotiated, which is a session that was never
    /// mirrored or that only ever watched for damage. The caller puts the
    /// preset on the wire; this module holds no command channel.
    pub fn detach(&self, session_id: &str) -> Option<QualityPreset> {
        self.inner
            .lock()
            .remove(session_id)
            .and_then(|held| held.restore)
    }

    /// Free every mirror and hand back every preset that is owed.
    ///
    /// The plane was switched off, or the application is closing. Sessions
    /// outlive both: switching the plane off closes the socket and leaves
    /// every pane exactly where it was, so a person whose session was
    /// renegotiated for a mirror that no longer exists must be given their
    /// preset back here or nowhere.
    pub fn detach_all(&self) -> Vec<(String, QualityPreset)> {
        let mut mirrors = self.inner.lock();
        let owed = mirrors
            .iter()
            .filter_map(|(id, held)| held.restore.map(|preset| (id.clone(), preset)))
            .collect();
        mirrors.clear();
        owed
    }

    /// Bytes every mirror in this process holds together, for `session.stats`
    /// (`03 §2.7` item 4: an operator can answer "why is this process holding
    /// 380 MB" without a profiler).
    pub fn bytes_in_use(&self) -> u64 {
        self.inner
            .lock()
            .values()
            .map(|held| held.slot.bytes())
            .sum()
    }

    /// Free every mirror nothing has read for the idle timeout (`00 R5`).
    ///
    /// The damage log and the subscription survive: a reader that only watches
    /// for change costs nothing to keep and losing its cursor would report the
    /// next change as "everything since the beginning".
    pub fn reap(&self, now: Timestamp) -> u64 {
        self.inner
            .lock()
            .values_mut()
            .map(|held| held.slot.reap(now))
            .sum()
    }

    /// Whether this session has a mirror holding pixels, which is what
    /// decoding its video is for. A session that only watches damage, or
    /// whose mirror the idle reaper freed, has none.
    pub fn wants_pixels(&self, session_id: &str) -> bool {
        self.inner
            .lock()
            .get(session_id)
            .is_some_and(|held| held.slot.get().is_some())
    }

    /// Forget a session that has ended.
    pub fn forget(&self, session_id: &str) {
        self.inner.lock().remove(session_id);
    }
}

/// What `limb.attach` and `limb.status` report about one session's pixels.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MirrorStatus {
    /// This session has a damage subscription, with or without a mirror.
    pub subscribed: bool,
    /// A framebuffer mirror is allocated.
    pub mirror: bool,
    /// Every tile has been painted, so a read can be answered.
    pub primed: bool,
    pub bytes: u64,
    pub width: u16,
    pub height: u16,
    pub generation: GeometryGeneration,
    /// How many times something large has repainted on this screen.
    ///
    /// Published beside the geometry generation so an agent can see the two
    /// counters move independently, and so a caller reading `limb.status` can
    /// tell the screen changed under it without having to be refused first. It
    /// is a number to compare, never one to send back: the content fence takes
    /// no parameter from the agent, because a fence whose other half the agent
    /// supplies is a fence the agent can supply the wrong half of.
    pub content: ContentGeneration,
    /// How many H.264 rectangles have reached this mirror and poisoned their
    /// region. Reported because a non zero count on a session that was
    /// renegotiated is the one number that says the renegotiation did not
    /// take, and nothing else in the response would show it.
    pub h264_rects: u64,
}

/// Nothing is subscribed. Hand written rather than derived because
/// [`GeometryGeneration`] has no `Default` on purpose: a defaulted, never
/// initialised zero in somebody else's struct must not be mistakable for a
/// live generation, so this names `FIRST` explicitly.
impl Default for MirrorStatus {
    fn default() -> Self {
        MirrorStatus {
            subscribed: false,
            mirror: false,
            primed: false,
            bytes: 0,
            width: 0,
            height: 0,
            generation: GeometryGeneration::FIRST,
            content: ContentGeneration::FIRST,
            h264_rects: 0,
        }
    }
}

fn budget_tag(error: &PerceptionError) -> &'static str {
    match error {
        PerceptionError::Budget(_) => "BUDGET_REFUSED",
        _ => "NO_FRAMEBUFFER",
    }
}
