//! Protected real-time media packets. Session negotiation, socket ownership
//! and codec packetization belong to the caller.

#![forbid(unsafe_code)]

mod srtp;

pub use srtp::{RtpPacket, SrtcpReceiver, SrtcpSender, SrtpError, SrtpReceiver};
