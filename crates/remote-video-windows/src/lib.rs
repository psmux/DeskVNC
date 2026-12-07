#![cfg(windows)]
//! Local H.264 playback through Windows decoder surfaces and a D3D11 render target.

mod decode;
mod live;
pub use live::{GpuPicture, LiveDecoder, LiveFrame};
mod playback;
pub use playback::{Playback, PlaybackStatus, VideoPane};
mod render;

use std::time::{Duration, Instant};

use anyhow::{ensure, Context, Result};
use decode::{Decoder, MediaFoundation};
use render::{Device, Target};

pub const MAX_RECORDING_BYTES: usize = 32 * 1024 * 1024;
const MAX_FRAMES: usize = 3600;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DecodePath {
    Cpu,
    Dxgi,
}

#[derive(Debug)]
pub struct Run {
    pub frames: usize,
    pub size: (u32, u32),
    pub adapter: String,
    pub elapsed: Duration,
    pub first_frame: Duration,
    pub warm_frames: usize,
    pub warm_elapsed: Duration,
    pub p95: Duration,
    pub p99: Duration,
    pub upload_bytes: u64,
    pub uploads: usize,
    pub readbacks: usize,
    pub gpu_conversions: usize,
}

/// Measure serial decode and GPU completion, starting with the first sample read.
/// The input is a bounded local H.264 MP4 fixture and the output stays on the GPU.
pub fn measure(recording: &[u8], adapter_index: u32, path: DecodePath) -> Result<Run> {
    ensure!(
        !recording.is_empty() && recording.len() <= MAX_RECORDING_BYTES,
        "Expected a recording of 1 through {MAX_RECORDING_BYTES} bytes"
    );
    let media = MediaFoundation::start()?;
    let device = Device::open(adapter_index)?;
    let mut decoder =
        Decoder::open(&media, recording, &device, path).context("Opening the H.264 decoder")?;
    let size = decoder.size;
    let mut target = Target::new(&device, size)?;
    let mut samples = Vec::new();
    let mut uploads = 0;
    let mut upload_bytes = 0;
    let start = Instant::now();

    loop {
        let start_sample = Instant::now();
        let Some(frame) = decoder.next().context("Decoding the next sample")? else {
            break;
        };
        ensure!(
            samples.len() < MAX_FRAMES,
            "Recording exceeds {MAX_FRAMES} frames"
        );
        match path {
            DecodePath::Cpu => {
                let coded_size = decoder.coded_size;
                let pixels = frame.cpu_nv12(decoder.cpu_pixels())?;
                target.upload(coded_size, pixels)?;
                uploads += 1;
                upload_bytes += pixels.len() as u64;
            }
            DecodePath::Dxgi => {
                let surface = frame.surface()?;
                target
                    .convert(&surface.texture, surface.subresource)
                    .context("Converting the DXGI sample")?;
            }
        }
        target.finish()?;
        drop(frame);
        samples.push(start_sample.elapsed());
    }

    let elapsed = start.elapsed();
    let frames = samples.len();
    ensure!(frames > 0, "Recording yielded no video frames");
    let first_frame = samples[0];
    let discard = if frames > 12 { 12 } else { 0 };
    let warm = &mut samples[discard..];
    let warm_frames = warm.len();
    let warm_elapsed = warm.iter().sum();
    warm.sort_unstable();
    let percentile = |p: usize| warm[(warm_frames * p).div_ceil(100) - 1];
    Ok(Run {
        frames,
        size,
        adapter: device.name,
        elapsed,
        first_frame,
        warm_frames,
        warm_elapsed,
        p95: percentile(95),
        p99: percentile(99),
        upload_bytes,
        uploads,
        readbacks: 0,
        gpu_conversions: frames,
    })
}
