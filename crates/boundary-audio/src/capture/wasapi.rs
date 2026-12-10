//! What Windows plays, through WASAPI loopback of the default output device.
//!
//! cpal opens an output device for input as a loopback capture, event
//! driven, a packet every device period (10 ms on most machines), and a
//! stream opened on the default device follows the default when the person
//! changes it. A stream that fails any other way is opened again.
use super::Chunks;
use crate::frames::Chunk;
use anyhow::{Context, Result, anyhow, bail};
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicBool, Ordering},
    mpsc,
};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

/// Times a failed stream is opened again before capture gives up.
const REOPENS: u32 = 5;

pub(crate) struct Source {
    stop: Arc<AtomicBool>,
    error: Arc<Mutex<Option<String>>>,
    thread: Option<JoinHandle<()>>,
}

impl Source {
    /// Start capturing, once the first stream is open.
    pub(crate) fn open(chunks: Chunks) -> Result<Self> {
        let stop = Arc::new(AtomicBool::new(false));
        let error = Arc::new(Mutex::new(None));
        let (opened_tx, opened) = mpsc::channel();
        // cpal's stream stays on the thread that made it.
        let thread = std::thread::Builder::new()
            .name("boundary sound capture".into())
            .spawn({
                let (stop, error) = (stop.clone(), error.clone());
                move || run(chunks, &stop, &error, opened_tx)
            })?;
        opened
            .recv_timeout(Duration::from_secs(5))
            .map_err(|_| anyhow!("The sound device did not open"))?
            .map_err(anyhow::Error::msg)?;
        Ok(Self {
            stop,
            error,
            thread: Some(thread),
        })
    }

    /// An error if capture has given up.
    pub(crate) fn check(&self) -> Result<()> {
        if let Some(error) = self.error.lock().unwrap_or_else(|e| e.into_inner()).clone() {
            bail!("{error}");
        }
        Ok(())
    }
}

impl Drop for Source {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

fn run(
    chunks: Chunks,
    stop: &AtomicBool,
    error: &Mutex<Option<String>>,
    opened: mpsc::Sender<Result<(), String>>,
) {
    let mut opened = Some(opened);
    let mut reopens = 0;
    while !stop.load(Ordering::Relaxed) {
        let failed = Arc::new(AtomicBool::new(false));
        let stream = match open_stream(chunks.clone(), failed.clone()) {
            Ok(stream) => stream,
            Err(e) => {
                let message = format!("{e:#}");
                match opened.take() {
                    Some(opened) => {
                        let _ = opened.send(Err(message));
                        return;
                    }
                    None if reopens < REOPENS => {
                        reopens += 1;
                        std::thread::sleep(Duration::from_millis(500));
                        continue;
                    }
                    None => {
                        *error.lock().unwrap_or_else(|e| e.into_inner()) = Some(message);
                        return;
                    }
                }
            }
        };
        if let Some(opened) = opened.take() {
            let _ = opened.send(Ok(()));
        }
        while !stop.load(Ordering::Relaxed) && !failed.load(Ordering::Relaxed) {
            std::thread::sleep(Duration::from_millis(20));
        }
        drop(stream);
    }
}

fn open_stream(chunks: Chunks, failed: Arc<AtomicBool>) -> Result<cpal::Stream> {
    let device = cpal::default_host()
        .default_output_device()
        .context("This computer has no sound output")?;
    let config = device
        .default_output_config()
        .context("Cannot read the sound output's format")?;
    let format = config.sample_format();
    let mut config = config.config();
    // Loopback hands over a packet each device period whatever is asked;
    // this only keeps WASAPI's own buffer short.
    config.buffer_size = cpal::BufferSize::Fixed(crate::FRAME as u32);
    let stream =
        build_any(&device, &config, format, chunks.clone(), failed.clone()).or_else(|_| {
            // Some drivers refuse a fixed buffer.
            config.buffer_size = cpal::BufferSize::Default;
            build_any(&device, &config, format, chunks, failed)
        })?;
    stream.play().context("Cannot start capturing sound")?;
    Ok(stream)
}

fn build_any(
    device: &cpal::Device,
    config: &cpal::StreamConfig,
    format: cpal::SampleFormat,
    chunks: Chunks,
    failed: Arc<AtomicBool>,
) -> Result<cpal::Stream> {
    match format {
        cpal::SampleFormat::F32 => build::<f32>(device, config, chunks, failed),
        cpal::SampleFormat::I16 => build::<i16>(device, config, chunks, failed),
        cpal::SampleFormat::I32 => build::<i32>(device, config, chunks, failed),
        other => bail!("Sound output format {other} is not supported"),
    }
}

fn build<T>(
    device: &cpal::Device,
    config: &cpal::StreamConfig,
    chunks: Chunks,
    failed: Arc<AtomicBool>,
) -> Result<cpal::Stream>
where
    T: cpal::SizedSample,
    f32: cpal::FromSample<T>,
{
    let (rate, channels) = (config.sample_rate, config.channels as usize);
    device
        .build_input_stream::<T, _, _>(
            *config,
            move |data: &[T], info: &cpal::InputCallbackInfo| {
                let stamp = info.timestamp();
                // How long ago the first sample was captured.
                let age = stamp.callback.saturating_duration_since(stamp.capture);
                let now = Instant::now();
                let at = now.checked_sub(age).unwrap_or(now);
                let samples = data
                    .iter()
                    .map(|s| <f32 as cpal::FromSample<T>>::from_sample_(*s))
                    .collect();
                // A full queue means the encoder is far behind: drop.
                let _ = chunks.try_send(Chunk {
                    at,
                    rate,
                    channels,
                    samples,
                });
            },
            move |error: cpal::Error| {
                // Following the default device, and a glitch, which loopback
                // reports each time sound starts after silence, are not
                // failures. Opening the stream again for a glitch lost the
                // sound after it.
                use cpal::ErrorKind::*;
                if matches!(
                    error.kind(),
                    DeviceNotAvailable
                        | StreamInvalidated
                        | BackendError
                        | ResourceExhausted
                        | Other
                ) {
                    eprintln!("Sound capture: {error}");
                    failed.store(true, Ordering::Relaxed);
                }
            },
            Some(Duration::from_secs(3)),
        )
        .context("Cannot capture what this computer plays")
}
