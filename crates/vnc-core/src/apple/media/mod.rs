//! Apple High Performance media framing. The RFB control channel sets up
//! the leg, `remote-media-transport` authenticates its datagrams, and the
//! resulting Annex B access units use the shared video decoder contract.

#[cfg(target_os = "macos")]
mod audio;
#[cfg(target_os = "macos")]
pub use audio::AppleAudioStream;
mod answer;
pub use answer::VideoProfile;
mod control;
mod h264;
mod hevc;
mod hevc_live;
mod hevc_worker;
pub use hevc::{HevcStrip, HevcStrips};
mod liveness;
pub use liveness::{AppleVideoLiveness, VideoHealth};
mod live;
pub(crate) use live::{LiveMedia, MediaRoute, MediaUpdate};
mod offer;
mod rate;
mod setup;

pub use control::MediaReply;
pub use h264::{AppleH264Frame, AppleH264Stream, AppleH264StreamError};
pub use offer::MediaLeg;
pub use rate::AppleRateFeedback;
pub use setup::{MediaAgreement, MediaPorts, MediaSetup};
