use std::{
    io::{Read, Write},
    process::{Command, Stdio},
};

use anyhow::{Context, Result, ensure};
use openh264::{decoder::Decoder, formats::YUVSource};
use remote_core::{DecodedRect, RectPayload};

/// Keep one bounded, contiguous run from an independent picture. Screen pixels
/// and compressed pictures stay in memory. Report only counts and agreement.
#[derive(Default)]
pub(super) struct Sample {
    pictures: Vec<Vec<u8>>,
    bytes: usize,
    finished: bool,
}

impl Sample {
    pub fn observe(&mut self, rects: &[DecodedRect]) {
        let [
            DecodedRect {
                payload:
                    RectPayload::H264 {
                        data,
                        keyframe,
                        reset,
                        ..
                    },
                ..
            },
        ] = rects
        else {
            self.finished |= !self.pictures.is_empty();
            return;
        };
        if self.finished || (self.pictures.is_empty() && !keyframe) {
            return;
        }
        if self.pictures.len() == 32
            || data.len() > 32 * 1024 * 1024 - self.bytes
            || (*reset && !self.pictures.is_empty())
        {
            self.finished = true;
            return;
        }
        self.bytes += data.len();
        self.pictures.push(data.clone());
    }

    pub fn compare(self) -> Result<()> {
        ensure!(
            !self.pictures.is_empty(),
            "No independent picture to compare"
        );
        let mut child = Command::new("ffmpeg")
            .args([
                "-nostdin",
                "-v",
                "error",
                "-xerror",
                "-err_detect",
                "explode",
                "-f",
                "h264",
                "-i",
                "pipe:0",
                "-map",
                "0:v:0",
                "-fps_mode",
                "passthrough",
                "-c:v",
                "rawvideo",
                "-f",
                "rawvideo",
                "pipe:1",
            ])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .context("Start local FFmpeg to compare decoders")?;
        let mut stdin = child.stdin.take().context("FFmpeg stdin")?;
        let mut stdout = child.stdout.take().context("FFmpeg stdout")?;
        let results = std::thread::scope(|scope| {
            let input = &self.pictures;
            let writer = scope.spawn(move || {
                for data in input {
                    stdin.write_all(data)?;
                }
                Ok::<_, std::io::Error>(())
            });
            let comparison = compare_planes(&self.pictures, &mut stdout);
            // Close the pipe before joining if either decoder returned early.
            drop(stdout);
            let written = writer
                .join()
                .map_err(|_| anyhow::anyhow!("FFmpeg input worker stopped"))?;
            comparison?;
            written?;
            Ok::<_, anyhow::Error>(())
        });
        let status = child.wait()?;
        results?;
        ensure!(status.success(), "FFmpeg decode failed ({status})");
        Ok(())
    }
}

fn compare_planes(pictures: &[Vec<u8>], reference: &mut impl Read) -> Result<()> {
    let mut decoder = Decoder::new()?;
    let mut plane_bytes = Vec::new();
    let mut mismatches = 0;
    for (index, data) in pictures.iter().enumerate() {
        let frame = decoder
            .decode(data)?
            .context("OpenH264 buffered a picture")?;
        let (w, h) = frame.dimensions();
        let (sy, su, sv) = frame.strides();
        let mut peaks = [0u8; 3];
        let mut above = [0usize; 3];
        for (i, (plane, stride, width, height)) in [
            (frame.y(), sy, w, h),
            (frame.u(), su, w / 2, h / 2),
            (frame.v(), sv, w / 2, h / 2),
        ]
        .into_iter()
        .enumerate()
        {
            plane_bytes.resize(width * height, 0);
            reference
                .read_exact(&mut plane_bytes)
                .context("FFmpeg returned fewer samples than OpenH264")?;
            for (row, expected) in plane
                .chunks_exact(stride)
                .take(height)
                .zip(plane_bytes.chunks_exact(width))
            {
                if &row[..width] == expected {
                    continue;
                }
                for (&a, &b) in row.iter().zip(expected) {
                    let delta = a.abs_diff(b);
                    peaks[i] = peaks[i].max(delta);
                    above[i] += usize::from(delta > 16);
                }
            }
        }
        if peaks != [0; 3] {
            mismatches += 1;
            println!(
                "Picture {index}: peak absolute Y/U/V differences {peaks:?}, samples differing by >16 {above:?}."
            );
        }
    }
    ensure!(
        reference.read(&mut [0])? == 0,
        "FFmpeg produced extra pictures"
    );
    println!(
        "Compared {} native YUV pictures; {mismatches} differ.",
        pictures.len()
    );
    ensure!(
        mismatches == 0,
        "Decoders disagree on the same access units"
    );
    Ok(())
}
