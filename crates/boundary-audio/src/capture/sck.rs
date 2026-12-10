//! What a Mac plays, through ScreenCaptureKit (macOS 13 and later).
//!
//! A stream of its own, apart from the one the screen comes through, so that
//! sound starts and stops with a helper's mute without touching the screen.
//! It asks for the smallest picture ScreenCaptureKit allows, once a second,
//! and adds no screen output, so the picture side costs next to nothing.
//! DeskVNC Support's own sounds are left out.
use super::Chunks;
use crate::frames::Chunk;
use anyhow::{Context, Result, bail, ensure};
use dispatch2::{DispatchQueue, DispatchQueueAttr};
use objc2::{
    AllocAnyThread, DefinedClass, define_class, msg_send,
    rc::Retained,
    runtime::{NSObject, NSObjectProtocol, ProtocolObject},
};
use objc2_core_media::{CMSampleBuffer, CMTime, CMTimeFlags};
use objc2_foundation::{NSArray, NSError, NSProcessInfo};
use objc2_screen_capture_kit::{
    SCContentFilter, SCShareableContent, SCStream, SCStreamConfiguration, SCStreamDelegate,
    SCStreamOutput, SCStreamOutputType,
};
use std::ffi::c_void;
use std::sync::{Arc, Mutex, OnceLock, mpsc};
use std::time::{Duration, Instant};

struct Shared {
    chunks: Chunks,
    error: Mutex<Option<String>>,
}

define_class!(
    #[unsafe(super(NSObject))]
    #[name = "BoundarySoundOutput"]
    #[ivars = Arc<Shared>]
    struct Output;

    unsafe impl NSObjectProtocol for Output {}

    unsafe impl SCStreamOutput for Output {
        #[unsafe(method(stream:didOutputSampleBuffer:ofType:))]
        unsafe fn stream_did_output(
            &self,
            _stream: &SCStream,
            sample: &CMSampleBuffer,
            kind: SCStreamOutputType,
        ) {
            if kind != SCStreamOutputType::Audio {
                return;
            }
            if let Some(chunk) = unsafe { copy(sample) } {
                let _ = self.ivars().chunks.try_send(chunk);
            }
        }
    }

    unsafe impl SCStreamDelegate for Output {
        #[unsafe(method(stream:didStopWithError:))]
        unsafe fn stream_did_stop(&self, _stream: &SCStream, error: &NSError) {
            *self.ivars().error.lock().unwrap_or_else(|e| e.into_inner()) =
                Some(format!("Sound capture stopped: {}", error.localizedDescription()));
        }
    }
);

impl Output {
    fn new(shared: Arc<Shared>) -> Retained<Self> {
        let this = Self::alloc().set_ivars(shared);
        unsafe { msg_send![super(this), init] }
    }
}

/// `AudioStreamBasicDescription`.
#[repr(C)]
#[derive(Clone, Copy)]
struct Description {
    sample_rate: f64,
    format_id: u32,
    format_flags: u32,
    bytes_per_packet: u32,
    frames_per_packet: u32,
    bytes_per_frame: u32,
    channels_per_frame: u32,
    bits_per_channel: u32,
    reserved: u32,
}
/// `AudioBuffer`.
#[repr(C)]
#[derive(Clone, Copy)]
struct Buffer {
    channels: u32,
    bytes: u32,
    data: *mut c_void,
}
/// `AudioBufferList` with room for one buffer a channel of stereo.
#[repr(C)]
struct BufferList {
    count: u32,
    buffers: [Buffer; 2],
}
const FORMAT_LINEAR_PCM: u32 = u32::from_be_bytes(*b"lpcm");
const FLAG_FLOAT: u32 = 1;
const FLAG_NON_INTERLEAVED: u32 = 1 << 5;
/// `kCMSampleBufferFlag_AudioBufferList_Assure16ByteAlignment`.
const ASSURE_ALIGNMENT: u32 = 1;

type GetFormat = unsafe extern "C" fn(*const CMSampleBuffer) -> *const c_void;
type GetDescription = unsafe extern "C" fn(*const c_void) -> *const Description;
type GetBufferList = unsafe extern "C" fn(
    *const CMSampleBuffer,
    *mut usize,
    *mut BufferList,
    usize,
    *const c_void,
    *const c_void,
    u32,
    *mut *const c_void,
) -> i32;
type Release = unsafe extern "C" fn(*const c_void);

struct Functions {
    format: GetFormat,
    description: GetDescription,
    buffer_list: GetBufferList,
    release: Release,
}

/// CoreMedia's functions, found when first used, for the reason the screen
/// capture in boundary-platform gives: linked the ordinary way they bound
/// to Swift's overlay, which an Intel Mac does not provide when the app runs.
fn functions() -> Option<&'static Functions> {
    static FOUND: OnceLock<Option<Functions>> = OnceLock::new();
    FOUND
        .get_or_init(|| unsafe {
            let media = libc::dlopen(
                c"/System/Library/Frameworks/CoreMedia.framework/CoreMedia".as_ptr(),
                libc::RTLD_LAZY,
            );
            let foundation = libc::dlopen(
                c"/System/Library/Frameworks/CoreFoundation.framework/CoreFoundation".as_ptr(),
                libc::RTLD_LAZY,
            );
            if media.is_null() || foundation.is_null() {
                return None;
            }
            let find = |lib, name: &std::ffi::CStr| {
                let address = libc::dlsym(lib, name.as_ptr());
                (!address.is_null()).then_some(address)
            };
            // SAFETY: each symbol has the C signature of its type in every
            // CoreMedia and CoreFoundation since macOS 10.7.
            Some(Functions {
                format: std::mem::transmute::<*mut c_void, GetFormat>(find(
                    media,
                    c"CMSampleBufferGetFormatDescription",
                )?),
                description: std::mem::transmute::<*mut c_void, GetDescription>(find(
                    media,
                    c"CMAudioFormatDescriptionGetStreamBasicDescription",
                )?),
                buffer_list: std::mem::transmute::<*mut c_void, GetBufferList>(find(
                    media,
                    c"CMSampleBufferGetAudioBufferListWithRetainedBlockBuffer",
                )?),
                release: std::mem::transmute::<*mut c_void, Release>(find(
                    foundation,
                    c"CFRelease",
                )?),
            })
        })
        .as_ref()
}

/// The samples of one sound sample buffer, interleaved.
///
/// # Safety
/// `sample` must be an audio sample from ScreenCaptureKit.
unsafe fn copy(sample: &CMSampleBuffer) -> Option<Chunk> {
    let arrived = Instant::now();
    let f = functions()?;
    let format = unsafe { (f.format)(sample) };
    if format.is_null() {
        return None;
    }
    let description = unsafe { (f.description)(format).as_ref()? };
    if description.format_id != FORMAT_LINEAR_PCM
        || description.format_flags & FLAG_FLOAT == 0
        || description.bits_per_channel != 32
    {
        return None;
    }
    let channels = description.channels_per_frame as usize;
    if channels == 0 || channels > 2 {
        return None;
    }
    let mut list = BufferList {
        count: 0,
        buffers: [Buffer {
            channels: 0,
            bytes: 0,
            data: std::ptr::null_mut(),
        }; 2],
    };
    let mut block: *const c_void = std::ptr::null();
    let status = unsafe {
        (f.buffer_list)(
            sample,
            std::ptr::null_mut(),
            &mut list,
            std::mem::size_of::<BufferList>(),
            std::ptr::null(),
            std::ptr::null(),
            ASSURE_ALIGNMENT,
            &mut block,
        )
    };
    if status != 0 {
        return None;
    }
    let read = |b: &Buffer| -> &[f32] {
        if b.data.is_null() {
            return &[];
        }
        // SAFETY: the block buffer retained above holds `bytes` of f32.
        unsafe { std::slice::from_raw_parts(b.data as *const f32, b.bytes as usize / 4) }
    };
    let samples = if description.format_flags & FLAG_NON_INTERLEAVED != 0 && channels == 2 {
        let (left, right) = (read(&list.buffers[0]), read(&list.buffers[1]));
        left.iter()
            .zip(right)
            .flat_map(|(l, r)| [*l, *r])
            .collect::<Vec<f32>>()
    } else {
        read(&list.buffers[0]).to_vec()
    };
    if !block.is_null() {
        unsafe { (f.release)(block) };
    }
    let frames = samples.len() / channels;
    let rate = description.sample_rate.round() as u32;
    if frames == 0 || rate == 0 {
        return None;
    }
    // The last sample was captured about as it was handed over.
    let length = Duration::from_micros(frames as u64 * 1_000_000 / rate as u64);
    Some(Chunk {
        at: arrived.checked_sub(length).unwrap_or(arrived),
        rate,
        channels,
        samples,
    })
}

/// An Objective-C object handed from a completion handler to the thread
/// that waits for it.
struct Handed<T>(T);
// SAFETY: shareable content and errors are immutable once made and Apple
// documents them as usable from any thread.
unsafe impl<T> Send for Handed<T> {}

pub(crate) struct Source {
    stream: Retained<SCStream>,
    _output: Retained<Output>,
    _queue: dispatch2::DispatchRetained<DispatchQueue>,
    shared: Arc<Shared>,
}
// SAFETY: SCStream may be stopped from any thread, and that is all this side
// does with it; the sound crosses over on a channel.
unsafe impl Send for Source {}

impl Source {
    pub(crate) fn open(chunks: Chunks) -> Result<Self> {
        let version = NSProcessInfo::processInfo().operatingSystemVersion();
        ensure!(
            version.majorVersion >= 13,
            "Sound needs macOS 13 or later on the shared Mac"
        );
        ensure!(functions().is_some(), "CoreMedia is not available");
        let (tx, rx) = mpsc::channel();
        let handler = block2::RcBlock::new(
            move |content: *mut SCShareableContent, error: *mut NSError| {
                let content = unsafe { Retained::retain(content) };
                let _ = tx.send(Handed(content.ok_or_else(|| {
                    let error = unsafe { Retained::retain(error) };
                    error.map_or("Screen capture is not available".into(), |e| {
                        e.localizedDescription().to_string()
                    })
                })));
            },
        );
        unsafe { SCShareableContent::getShareableContentWithCompletionHandler(&handler) };
        let content = rx
            .recv_timeout(Duration::from_secs(5))
            .context("Screen capture did not answer")?
            .0
            .map_err(anyhow::Error::msg)?;
        let displays = unsafe { content.displays() };
        let display = displays
            .firstObject()
            .context("No display to capture sound with")?;
        let filter = unsafe {
            SCContentFilter::initWithDisplay_excludingWindows(
                SCContentFilter::alloc(),
                &display,
                &NSArray::new(),
            )
        };
        let config = unsafe { SCStreamConfiguration::new() };
        unsafe {
            config.setCapturesAudio(true);
            config.setExcludesCurrentProcessAudio(true);
            config.setSampleRate(crate::SAMPLE_RATE as isize);
            config.setChannelCount(crate::CHANNELS as isize);
            // The picture side, which nothing reads: as small and rare as
            // ScreenCaptureKit allows.
            config.setWidth(2);
            config.setHeight(2);
            config.setMinimumFrameInterval(CMTime {
                value: 1,
                timescale: 1,
                flags: CMTimeFlags::Valid,
                epoch: 0,
            });
            config.setShowsCursor(false);
        }
        let shared = Arc::new(Shared {
            chunks,
            error: Mutex::new(None),
        });
        let output = Output::new(shared.clone());
        let delegate = ProtocolObject::<dyn SCStreamDelegate>::from_ref(&*output);
        let stream = unsafe {
            SCStream::initWithFilter_configuration_delegate(
                SCStream::alloc(),
                &filter,
                &config,
                Some(delegate),
            )
        };
        let queue = DispatchQueue::new("boundary.sound", DispatchQueueAttr::SERIAL);
        unsafe {
            stream.addStreamOutput_type_sampleHandlerQueue_error(
                ProtocolObject::from_ref(&*output),
                SCStreamOutputType::Audio,
                Some(&queue),
            )
        }
        .map_err(|e| anyhow::anyhow!("{}", e.localizedDescription()))?;
        let (tx, rx) = mpsc::channel();
        let started = block2::RcBlock::new(move |error: *mut NSError| {
            let error = unsafe { Retained::retain(error) };
            let _ = tx.send(Handed(error.map(|e| e.localizedDescription().to_string())));
        });
        unsafe { stream.startCaptureWithCompletionHandler(Some(&started)) };
        if let Some(error) = rx
            .recv_timeout(Duration::from_secs(5))
            .context("Sound capture did not start")?
            .0
        {
            bail!("Sound capture did not start: {error}");
        }
        Ok(Self {
            stream,
            _output: output,
            _queue: queue,
            shared,
        })
    }

    pub(crate) fn check(&self) -> Result<()> {
        if let Some(error) = self
            .shared
            .error
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
        {
            bail!("{error}");
        }
        Ok(())
    }
}

impl Drop for Source {
    fn drop(&mut self) {
        unsafe { self.stream.stopCaptureWithCompletionHandler(None) };
    }
}
