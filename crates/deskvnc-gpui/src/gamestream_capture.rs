use std::{path::Path, sync::Arc, time::Duration};

use anyhow::{bail, Context, Result};
use gamestream_core::GameStreamDriver;
use remote_audio::playout::Playback;
use remote_core::{
    events::ProtocolEvent, ClientCommand, ConnectOptions, ProtocolDriver, RectPayload,
    SessionEvent, SessionState,
};
use remote_video_render::stream::{Picture, StreamDecoder};

/// A view-only diagnostic session using the same paired identity as the viewer.
pub(super) async fn capture(
    host: &str,
    port: u16,
    output: &Path,
    mode: remote_core::options::GameStreamResolution,
) -> Result<()> {
    let dirs = directories::ProjectDirs::from("com", "deskvncviewer", "DeskVNCViewer GPUI")
        .context("No application data directory")?;
    let driver =
        GameStreamDriver::new(Arc::new(crate::gamestream_keys::Keys::new(dirs.data_dir())));
    let (events, mut rx) = tokio::sync::mpsc::channel(32);
    let mut options = ConnectOptions::gamestream(host, port);
    options.protocol = remote_core::options::ProtocolOptions::GameStream(mode);
    #[cfg(windows)]
    let hevc = match crate::windows_video::VideoWorker::gamestream(&mut options, 0) {
        Ok(worker) => Some(worker),
        Err(error) => {
            eprintln!("Using H.264: {error:#}");
            None
        }
    };
    options.view_only = true;
    let playback = Playback::start();
    options.gamestream_audio_output = Some(playback.sender.clone());
    let session = driver.spawn("capture".into(), options, events)?;
    let result = tokio::time::timeout(
        Duration::from_secs(150),
        record(
            &session,
            &mut rx,
            &playback,
            output,
            #[cfg(windows)]
            hevc,
        ),
    )
    .await;
    session.shutdown();
    result.context("Timed out capturing GameStream desktop")?
}

async fn record(
    session: &remote_core::SessionHandle,
    rx: &mut tokio::sync::mpsc::Receiver<SessionEvent>,
    playback: &Playback,
    output: &Path,
    #[cfg(windows)] mut hevc: Option<crate::windows_video::VideoWorker>,
) -> Result<()> {
    let mut decoder = StreamDecoder::new(false);
    #[cfg(windows)]
    let mut gpu_picture = None;
    let mut codec = "H.264";
    let mut frames = 0u64;
    let mut started = None;
    let mut last_picture = None;
    while let Some(event) = rx.recv().await {
        match event {
            SessionEvent::Protocol(ProtocolEvent::GameStreamPairingPin(pin)) => {
                // This is the interactive pairing response on stdout, outside diagnostic logs.
                println!("Sunshine PIN {}", pin.0);
            }
            SessionEvent::StateChanged(SessionState::Connecting) => {
                frames = 0;
                started = None;
                last_picture = None;
                decoder.await_keyframe();
                #[cfg(windows)]
                {
                    gpu_picture = None;
                }
            }
            #[cfg(windows)]
            SessionEvent::Protocol(ProtocolEvent::GameStreamHevc { size, data }) => {
                if let Some(worker) = &mut hevc {
                    match worker.hevc(size, data, true).await {
                        Ok(Some(frame)) => {
                            if started.is_none() {
                                println!("Receiving HEVC DXVA {}x{}", size.0, size.1);
                                started = Some(std::time::Instant::now());
                            }
                            codec = "HEVC DXVA";
                            gpu_picture = Some(frame);
                            frames += 1;
                        }
                        Ok(None) => {}
                        Err(e) => {
                            eprintln!("HEVC failed: {e:#}. Switching to H.264");
                            hevc = None;
                            session
                                .send(ClientCommand::GameStreamFallbackToH264)
                                .await?;
                        }
                    }
                }
            }
            SessionEvent::FramebufferUpdate { rects, .. } => {
                for rect in rects {
                    let RectPayload::H264 { data, .. } = rect.payload else {
                        continue;
                    };
                    let size = (rect.rect.width, rect.rect.height);
                    match decoder.decode(&data, size) {
                        Ok(Some(Picture::Rgba(pixels))) => {
                            if started.is_none() {
                                codec = "H.264";
                                println!("Receiving H.264 {}x{}", size.0, size.1);
                                started = Some(std::time::Instant::now());
                            }
                            last_picture = Some((size, pixels));
                            frames += 1;
                        }
                        Err(_) => {
                            decoder.await_keyframe();
                            let _ = session.try_send(ClientCommand::Refresh);
                        }
                        _ => {}
                    }
                }
            }
            SessionEvent::Stats(stats)
                if started.is_some_and(|t| t.elapsed() >= Duration::from_secs(5)) =>
            {
                #[cfg(windows)]
                if let Some(frame) = gpu_picture.take() {
                    last_picture = Some(((frame.width, frame.height), frame.rgba()?));
                }
                let ((width, height), pixels) = last_picture.context("Missing decoded picture")?;
                image::save_buffer_with_format(
                    output,
                    &pixels,
                    width.into(),
                    height.into(),
                    image::ColorType::Rgba8,
                    image::ImageFormat::Png,
                )?;
                let audio = playback.sample();
                println!("Decoded {frames} {codec} frames, audio packets {}, output frames {}, peak {}, device errors {}", stats.gamestream_audio.map_or(0, |a| a.decoded_packets), audio.rendered_frames, audio.peak, audio.device_errors);
                return Ok(());
            }
            SessionEvent::StateChanged(SessionState::Disconnected { reason, .. }) => {
                bail!("{reason}")
            }
            _ => {}
        }
    }
    bail!("GameStream session ended")
}
