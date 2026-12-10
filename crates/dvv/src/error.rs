//! Error codes, the hint that goes with each one, and the exit code the CLI
//! leaves behind.
//!
//! ## Why the code is a string and not an enum
//!
//! Three vocabularies meet here and none of them is a superset of the others.
//! `02 §3.4`'s [`RefusalCode`] is eleven canonical codes and is
//! `#[non_exhaustive]`. `agent-plane`'s [`RefusalReason`] adds five the runtime
//! genuinely has to make and that `02` predates. `04 §4.4` names ten for the
//! MCP boundary, and two of those (`CREDENTIALS_REQUIRED`, `WRONG_PROTOCOL`)
//! exist nowhere below.
//!
//! An enum here would be a fourth vocabulary plus three mappings, and every
//! mapping is a place the sets drift. So the code an agent matches on is the
//! plane's own string, passed through verbatim, which is `06 §5.5`'s rule: a
//! model that has to parse prose to find out what happened will parse it wrong
//! on the day the prose is edited. [`hint_for`] is the one table, keyed on the
//! string, with a default that is still useful.
//!
//! [`RefusalCode`]: limb_core::observation::RefusalCode
//! [`RefusalReason`]: agent_plane::RefusalReason

use agent_plane::{PlaneError, RefusalReason};

/// The version this build reports in `server/discover` and in `dvv version`.
pub const DVV_VERSION: &str = env!("CARGO_PKG_VERSION");

/// The codes this adapter mints itself, beside the ones the plane produces.
///
/// Named constants rather than literals so a grep finds every site, and
/// `04 §4.4`'s list is the reason each one exists.
pub mod codes {
    /// The grant does not carry what the call costs, or there is no grant yet.
    pub const POLICY_DENIED: &str = "POLICY_DENIED";
    /// Built, wired to nothing. The honest answer while the shell wiring is
    /// owed, and the only answer that does not waste an agent's turn.
    pub const NOT_IMPLEMENTED: &str = "NOT_IMPLEMENTED";
    /// The connection id resolved to nothing, or the selector named none.
    ///
    /// The code keeps its old spelling on purpose: clients match on codes, and
    /// renaming one breaks every client that does. Only the message says
    /// connection.
    pub const LIMB_GONE: &str = "LIMB_GONE";
    /// A desktop verb on a terminal limb, or the reverse.
    pub const WRONG_PROTOCOL: &str = "WRONG_PROTOCOL";
    /// The machine is asking a PERSON for a password. `04 §4.4` gives this one
    /// its hint verbatim and it is the whole of D7 in a sentence.
    pub const CREDENTIALS_REQUIRED: &str = "CREDENTIALS_REQUIRED";
    /// The arguments do not describe a call this tool can make.
    pub const BAD_REQUEST: &str = "BAD_REQUEST";
    /// A wait or a control acquire ran out of time with nothing settled.
    pub const TIMEOUT: &str = "TIMEOUT";
    /// Arbitration said no.
    pub const LEASE_NOT_HELD: &str = "LEASE_NOT_HELD";
    /// The lease went away underneath a call that had it.
    pub const LEASE_REVOKED: &str = "LEASE_REVOKED";
    /// The remote desktop is not taking input now, and the message says why,
    /// such as a window that runs as administrator in front.
    pub const INPUT_BLOCKED: &str = "INPUT_BLOCKED";
    /// Text was about to be typed into a screen this attachment has not read.
    ///
    /// The content fence, `limb_core::fence::ContentFence`. Minted by the shell
    /// and carried through here unchanged, so the sentence an agent reads is
    /// the one written where both numbers live.
    pub const SCREEN_CHANGED: &str = "SCREEN_CHANGED";
    /// Every connection this agent may drive at once is attached, and each
    /// one is a connection it opened or is driving. Spelled as before, like
    /// LIMB_GONE, because clients match on it.
    pub const TOO_MANY_LIMBS: &str = "TOO_MANY_LIMBS";
    /// The application's mirror budget refused a framebuffer mirror.
    pub const BUDGET_REFUSED: &str = "BUDGET_REFUSED";
}

/// A tool execution error: something the model can read and self correct from.
///
/// Not a protocol error. `04 §4.4` keeps the specification's own division: a
/// malformed call is a JSON-RPC error object, and everything else is an
/// ordinary result carrying `isError: true`, because a model that is handed a
/// transport failure for a refusal it caused cannot tell the two apart.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{code}: {message}")]
pub struct ToolError {
    /// The identifier an agent matches on, in capitals.
    pub code: String,
    /// The sentence an agent reads. Never a code repeated: an agent told "no"
    /// learns nothing, an agent told "a PTY has no pointer, use type" stops
    /// asking.
    pub message: String,
}

impl ToolError {
    /// An error with an explicit code.
    pub fn new(code: impl Into<String>, message: impl Into<String>) -> ToolError {
        ToolError {
            code: code.into(),
            message: message.into(),
        }
    }

    /// The arguments do not describe a call this tool can make.
    pub fn bad_request(message: impl Into<String>) -> ToolError {
        ToolError::new(codes::BAD_REQUEST, message)
    }

    /// Built, wired to nothing, with a sentence naming what is missing.
    pub fn not_implemented(message: impl Into<String>) -> ToolError {
        ToolError::new(codes::NOT_IMPLEMENTED, message)
    }

    /// The next action, per code (`04 §4.4`).
    pub fn hint(&self) -> &'static str {
        hint_for(&self.code)
    }

    /// What `dvv` exits with when this error ends a CLI verb (`04 §7.2`).
    pub fn exit_code(&self) -> i32 {
        exit_code_for(&self.code)
    }
}

impl From<PlaneError> for ToolError {
    /// A plane operation was refused.
    ///
    /// The sentence is the error's own `Display`, which every variant of
    /// [`PlaneError`] already writes with the repair in it, so nothing is
    /// rewritten here and nothing can be softened on the way out.
    fn from(error: PlaneError) -> ToolError {
        let code = match &error {
            PlaneError::TooManyLimbs { .. } => codes::TOO_MANY_LIMBS,
            PlaneError::HostNotInGrant { .. } | PlaneError::MissingCapability { .. } => {
                codes::POLICY_DENIED
            }
            PlaneError::NoSuchLimb { .. } | PlaneError::IdentityCollision { .. } => {
                codes::LIMB_GONE
            }
            PlaneError::SlotRefused(_) => "SLOT_REFUSED",
            PlaneError::BadLimbId(_) => codes::BAD_REQUEST,
            PlaneError::Lease(_) => codes::LEASE_NOT_HELD,
            // `PlaneError` is `#[non_exhaustive]`, so a variant added by a
            // later build lands here. `BAD_REQUEST` is the wrong guess to make
            // in that position, since a new plane refusal is far more likely to
            // be a policy one, and a wrong hint sends an agent to fix the call
            // rather than the grant.
            _ => codes::POLICY_DENIED,
        };
        ToolError::new(code, error.to_string())
    }
}

/// The code a settlement's refusal reports at this boundary.
///
/// The plane's own precise reason wins where it has one, because it is the
/// name with the repair attached. See [`RefusalReason::as_str`], whose values
/// are exactly `02 §3.4`'s eleven plus the five `08 §4.6` and `09 §2` needed.
pub fn code_for_refusal(reason: RefusalReason) -> &'static str {
    reason.as_str()
}

/// The next action to take, per code.
///
/// One table, and every entry is an instruction rather than a restatement.
/// `04 §4.4` requires it and `packages/automation/src/mcp/format.ts:52` is
/// where the habit comes from.
pub fn hint_for(code: &str) -> &'static str {
    match code {
        "LEASE_NOT_HELD" => {
            "Somebody else is using this machine right now; the message says who and when it frees up. If it says the person said not now, or that requests are muted until a time, do other work and ask again after that time: asking sooner gets the same answer. Otherwise call dvv_control with action acquire and a reason, which asks the person if one is using it and waits (waitMs, 25 s by default), then carry on. A person gets 20 s after their last input and an agent 8 s after you start waiting. Tell the user only if a person is still using it after a couple of tries."
        }
        "LEASE_REVOKED" => {
            "The person at the remote computer has taken back the helper's tools in DeskVNC Support. Nothing is sent until they allow them again: tell the user, and try again after they have."
        }
        "INPUT_BLOCKED" => {
            "The remote computer said its desktop is not taking your typing and clicks right now, and the message says why: most often a window that runs as administrator is in front, or a lock screen or permission prompt this helper may not use. Nothing was sent. Tell the user the reason and how the person there can allow it; read the screen again later, since it clears by itself once that window or prompt goes."
        }
        "NOT_READY" | "NOT_CONNECTED" => {
            "The machine is not connected yet, or its picture has not filled yet. Call dvv_wait with until connected and try again; if it stays like this, call dvv_reconnect. Do not ask the user to reopen the machine."
        }
        "WRONG_PROTOCOL" => {
            "This verb does not exist on this kind of connection. Call dvv_connections and pick the sibling that does: read through the terminal, act through the desktop."
        }
        "POLICY_DENIED" => {
            "This grant does not carry what the call costs, and a grant's capabilities and hosts are fixed when a person approves it. Tell the user which capability is missing and ask them to reapprove in DeskVNCViewer."
        }
        "HOST_NOT_IN_GRANT" => {
            "The grant names its hosts literally and there is no wildcard, so a different spelling will not work. Tell the user which host you needed."
        }
        "NOT_IMPLEMENTED" | "NOT_SUPPORTED" => {
            "This build cannot do that. The message names what is missing. Do not retry: pick a different tool or a different connection."
        }
        "TIMEOUT" => {
            "Nothing settled inside the window. This is an ordinary result and not a failure: call again, or read dvv_status to see whether the machine is still connected."
        }
        "LIMB_GONE" => {
            "That connection is not attached. Call dvv_connections for the current ids; a connection id is reproducible, so the same machine at the same slot has the same id when it comes back."
        }
        "CREDENTIALS_REQUIRED" => {
            "This machine is asking for a password. You cannot supply one. Tell the user to answer the prompt in DeskVNCViewer, then call dvv_status again."
        }
        "RATE_LIMITED" | "INTENT_IN_FLIGHT" | "INTENT_BLOCKED" => {
            "Slow down. One batch at a time per connection, and the message says which limit was reached. Wait for the call you already made to settle."
        }
        "GEOMETRY_CHANGED" => {
            "The screen resized under this action and nothing was delivered. Call dvv_screen again and recompute the coordinate against the new generation."
        }
        "SCREEN_CHANGED" => {
            "Something large repainted on that machine since you last looked at it. Call dvv_screen once (scale 0.25 is enough), check what has focus and what is selected, then send the same call again. If the message says part of the text went before the refusal, send only the part it says did not. Do not retry without looking: this fires when a window, a dialog or an application has appeared over what you were working on."
        }
        "UNFENCED" => {
            "This action carries a coordinate and no geometry generation. Read the generation from dvv_screen or dvv_status and send it back as generation."
        }
        "OUT_OF_BOUNDS" => {
            "The coordinate is outside the framebuffer and is rejected rather than clamped. Read the size from dvv_status first."
        }
        "UNKNOWN_KEY" => {
            "That key name is not in the fixed table. Use a DOM code or key spelling such as Enter, Escape, Tab, ControlLeft, or a shortcut such as ctrl+c or super+r. Plain text goes through dvv_type. A numeric code is a different action and needs the scancode capability, which is in no role bundle."
        }
        "NOT_EXPRESSIBLE" => {
            "The wire cannot carry what you asked for and the plane will not invent a conversion. The message says what it can carry instead."
        }
        "TOO_MANY_LIMBS" => {
            "Every connection this agent may drive at once is attached. Call dvv_close on a connectionId you are finished with, then try again. Closing a connection the person opened only detaches it: their session stays open."
        }
        "SLOT_REFUSED" => {
            "This protocol will not give you that many concurrent sessions against one machine. Use slot 0, which attaches to whatever is already open."
        }
        "NO_NATIVE_VARIANT" => {
            "The connection serves this intent itself and the wire variant that would carry it does not exist in this build. Do not retry. Use dvv_term_send, which lowers to bytes that do exist."
        }
        "SENSE_ABSENT" => {
            "dvv_plan reads the screen through deskvnc-sense on the remote machine, and none is reachable. Start it there with DESKVNC_SENSE_TOKEN set and --connect pointing at this dvv's DESKVNC_SENSE_LISTEN address, or drive the machine step by step with dvv_key, dvv_type and dvv_click."
        }
        "BAD_REQUEST" => {
            "The arguments do not describe a call this tool can make. The message says which one is wrong."
        }
        _ => "Read the message: it names what happened and what can be done about it.",
    }
}

/// The process exit code for a CLI verb that ended with this code.
///
/// `04 §7.2`. Exit codes are the interface: 0 success, 1 a plane error, 2 bad
/// usage, 3 policy denied, 4 lease not held, 5 timed out with nothing settled,
/// 64 and up reserved.
pub fn exit_code_for(code: &str) -> i32 {
    match code {
        "POLICY_DENIED" | "HOST_NOT_IN_GRANT" => 3,
        "LEASE_NOT_HELD" | "LEASE_REVOKED" => 4,
        "TIMEOUT" => 5,
        "BAD_REQUEST" => 2,
        _ => 1,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_hint_is_an_instruction_rather_than_a_restatement() {
        // The failure this guards against is a hint that says "the lease is not
        // held", which is the code again in lower case and tells an agent
        // nothing it did not already have.
        for code in [
            "LEASE_NOT_HELD",
            "LEASE_REVOKED",
            "INPUT_BLOCKED",
            "NOT_READY",
            "WRONG_PROTOCOL",
            "POLICY_DENIED",
            "NOT_IMPLEMENTED",
            "TIMEOUT",
            "LIMB_GONE",
            "CREDENTIALS_REQUIRED",
            "RATE_LIMITED",
            "GEOMETRY_CHANGED",
            "SCREEN_CHANGED",
            "UNFENCED",
            "OUT_OF_BOUNDS",
            "UNKNOWN_KEY",
            "NOT_EXPRESSIBLE",
            "NO_NATIVE_VARIANT",
            "TOO_MANY_LIMBS",
        ] {
            let hint = hint_for(code);
            assert!(hint.len() > 40, "{code} has a hint too short to be advice");
            assert!(
                !hint.contains(code),
                "{code}'s hint repeats the code instead of saying what to do"
            );
        }
    }

    #[test]
    fn the_credentials_hint_is_the_whole_of_d7() {
        // `04 §4.4` writes this one out, because it is the sentence that stops
        // an agent trying to find a password somewhere.
        let hint = hint_for(codes::CREDENTIALS_REQUIRED);
        assert!(hint.contains("You cannot supply one"));
        assert!(hint.contains("DeskVNCViewer"));
    }

    #[test]
    fn exit_codes_follow_the_cli_contract() {
        assert_eq!(exit_code_for("POLICY_DENIED"), 3);
        assert_eq!(exit_code_for("LEASE_NOT_HELD"), 4);
        assert_eq!(exit_code_for("TIMEOUT"), 5);
        assert_eq!(exit_code_for("BAD_REQUEST"), 2);
        assert_eq!(exit_code_for("LIMB_GONE"), 1);
    }
}
