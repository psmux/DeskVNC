//! H.264 on a Mac through VideoToolbox, in hardware where the Mac has it.
//!
//! Every VideoToolbox and CoreMedia function and constant is looked up by
//! name when first used rather than linked. An earlier ScreenCaptureKit
//! binding linked a CoreMedia symbol that resolved to the Swift overlay on
//! Intel Macs and crashed there (see `sck::image_buffer_fn`), so this file
//! takes no chance with the same frameworks: a symbol that is missing makes
//! the encoder unavailable, and the session sends tiles instead.
//!
//! The encoder is asked for Constrained Baseline, and its first keyframe is
//! read back before it is used: one that makes anything else is passed
//! over, so the session falls back to OpenH264. Apple's software encoder on
//! the Intel i9 iMac made Main with CABAC when asked for Main, and OpenH264,
//! which decodes on every helper that is not a Mac, refused every picture
//! from the fifth until the next keyframe ten seconds later.
use anyhow::{Context, Result, bail, ensure};
use boundary_session::{
    Frame,
    video::{Encoded, VideoEncoder},
};
use std::ffi::{CStr, c_void};
use std::sync::{Mutex, OnceLock};
use std::time::Instant;

type CFTypeRef = *const c_void;
type CFStringRef = *const c_void;
type CFDictionaryRef = *const c_void;
type CFAllocatorRef = *const c_void;
type OSStatus = i32;

#[repr(C)]
#[derive(Clone, Copy)]
struct CMTime {
    value: i64,
    timescale: i32,
    flags: u32,
    epoch: i64,
}
const INVALID_TIME: CMTime = CMTime {
    value: 0,
    timescale: 0,
    flags: 0,
    epoch: 0,
};

/// `'avc1'`
const CODEC_H264: u32 = 0x6176_6331;
/// `'BGRA'`
const PIXEL_BGRA: u32 = 0x4247_5241;
const CF_NUMBER_SINT32: isize = 3;
const CF_NUMBER_FLOAT64: isize = 6;

type OutputCallback = unsafe extern "C" fn(*mut c_void, *mut c_void, OSStatus, u32, *const c_void);

#[link(name = "CoreFoundation", kind = "framework")]
unsafe extern "C" {
    static kCFBooleanTrue: CFTypeRef;
    static kCFBooleanFalse: CFTypeRef;
    static kCFTypeDictionaryKeyCallBacks: c_void;
    static kCFTypeDictionaryValueCallBacks: c_void;
    static kCFTypeArrayCallBacks: c_void;
    fn CFRelease(value: CFTypeRef);
    fn CFNumberCreate(allocator: CFAllocatorRef, kind: isize, value: *const c_void) -> CFTypeRef;
    fn CFDictionaryCreate(
        allocator: CFAllocatorRef,
        keys: *const CFTypeRef,
        values: *const CFTypeRef,
        count: isize,
        key_callbacks: *const c_void,
        value_callbacks: *const c_void,
    ) -> CFDictionaryRef;
    fn CFArrayCreate(
        allocator: CFAllocatorRef,
        values: *const CFTypeRef,
        count: isize,
        callbacks: *const c_void,
    ) -> CFTypeRef;
    fn CFBooleanGetValue(boolean: CFTypeRef) -> u8;
}

/// The functions and constants used here, found once.
struct Api {
    create: unsafe extern "C" fn(
        CFAllocatorRef,
        i32,
        i32,
        u32,
        CFDictionaryRef,
        CFDictionaryRef,
        CFAllocatorRef,
        Option<OutputCallback>,
        *mut c_void,
        *mut *mut c_void,
    ) -> OSStatus,
    set_property: unsafe extern "C" fn(*mut c_void, CFStringRef, CFTypeRef) -> OSStatus,
    copy_property:
        unsafe extern "C" fn(*mut c_void, CFStringRef, CFAllocatorRef, *mut CFTypeRef) -> OSStatus,
    prepare: unsafe extern "C" fn(*mut c_void) -> OSStatus,
    encode_frame: unsafe extern "C" fn(
        *mut c_void,
        *mut c_void,
        CMTime,
        CMTime,
        CFDictionaryRef,
        *mut c_void,
        *mut u32,
    ) -> OSStatus,
    complete: unsafe extern "C" fn(*mut c_void, CMTime) -> OSStatus,
    invalidate: unsafe extern "C" fn(*mut c_void),
    pool: unsafe extern "C" fn(*mut c_void) -> *mut c_void,
    pool_buffer: unsafe extern "C" fn(CFAllocatorRef, *mut c_void, *mut *mut c_void) -> i32,
    lock: unsafe extern "C" fn(*mut c_void, u64) -> i32,
    unlock: unsafe extern "C" fn(*mut c_void, u64) -> i32,
    base: unsafe extern "C" fn(*mut c_void) -> *mut u8,
    stride: unsafe extern "C" fn(*mut c_void) -> usize,
    data_buffer: unsafe extern "C" fn(*const c_void) -> *mut c_void,
    data_length: unsafe extern "C" fn(*mut c_void) -> usize,
    copy_bytes: unsafe extern "C" fn(*mut c_void, usize, usize, *mut u8) -> OSStatus,
    format: unsafe extern "C" fn(*const c_void) -> *const c_void,
    parameter_set: unsafe extern "C" fn(
        *const c_void,
        usize,
        *mut *const u8,
        *mut usize,
        *mut usize,
        *mut i32,
    ) -> OSStatus,
    keys: Keys,
}
/// Constant names, each a `CFStringRef` VideoToolbox, CoreMedia or
/// CoreVideo exports. Optional ones are newer than some Macs.
struct Keys {
    real_time: CFStringRef,
    allow_reordering: CFStringRef,
    max_delay: Option<CFStringRef>,
    average_bit_rate: CFStringRef,
    data_rate_limits: Option<CFStringRef>,
    expected_frame_rate: Option<CFStringRef>,
    max_key_interval_duration: Option<CFStringRef>,
    profile_level: CFStringRef,
    profile_baseline: CFStringRef,
    profile_constrained_baseline: Option<CFStringRef>,
    force_key_frame: CFStringRef,
    enable_hardware: Option<CFStringRef>,
    low_latency: Option<CFStringRef>,
    using_hardware: Option<CFStringRef>,
    pixel_format: CFStringRef,
    width: CFStringRef,
    height: CFStringRef,
    color: Option<[CFStringRef; 6]>,
}
// SAFETY: the pointers are immutable, process wide constants and functions.
unsafe impl Send for Api {}
unsafe impl Sync for Api {}

fn open(path: &CStr) -> *mut c_void {
    // SAFETY: a system framework path; RTLD_LAZY loads it once.
    unsafe { libc::dlopen(path.as_ptr(), libc::RTLD_LAZY) }
}
fn symbol(library: *mut c_void, name: &CStr) -> Option<*mut c_void> {
    if library.is_null() {
        return None;
    }
    // SAFETY: looking up a name in a library that is open.
    let found = unsafe { libc::dlsym(library, name.as_ptr()) };
    (!found.is_null()).then_some(found)
}
/// A `CFStringRef` constant: the symbol is the address of the variable.
fn constant(library: *mut c_void, name: &CStr) -> Option<CFStringRef> {
    // SAFETY: the symbol is a `const CFStringRef` variable.
    symbol(library, name).map(|p| unsafe { *(p as *const CFStringRef) })
}

// Each transmute fills a field whose type is the function's signature.
#[allow(clippy::missing_transmute_annotations)]
fn api() -> Option<&'static Api> {
    static API: OnceLock<Option<Api>> = OnceLock::new();
    API.get_or_init(|| {
        let vt = open(c"/System/Library/Frameworks/VideoToolbox.framework/VideoToolbox");
        let cm = open(c"/System/Library/Frameworks/CoreMedia.framework/CoreMedia");
        let cv = open(c"/System/Library/Frameworks/CoreVideo.framework/CoreVideo");
        macro_rules! function {
            ($lib:expr, $name:literal) => {
                // SAFETY: each symbol has the C signature of the field it
                // fills, as declared in the framework headers.
                unsafe { std::mem::transmute::<*mut c_void, _>(symbol($lib, $name)?) }
            };
        }
        let color = (|| {
            Some([
                constant(vt, c"kVTCompressionPropertyKey_ColorPrimaries")?,
                constant(cv, c"kCVImageBufferColorPrimaries_ITU_R_709_2")?,
                constant(vt, c"kVTCompressionPropertyKey_TransferFunction")?,
                constant(cv, c"kCVImageBufferTransferFunction_ITU_R_709_2")?,
                constant(vt, c"kVTCompressionPropertyKey_YCbCrMatrix")?,
                constant(cv, c"kCVImageBufferYCbCrMatrix_ITU_R_709_2")?,
            ])
        })();
        Some(Api {
            create: function!(vt, c"VTCompressionSessionCreate"),
            set_property: function!(vt, c"VTSessionSetProperty"),
            copy_property: function!(vt, c"VTSessionCopyProperty"),
            prepare: function!(vt, c"VTCompressionSessionPrepareToEncodeFrames"),
            encode_frame: function!(vt, c"VTCompressionSessionEncodeFrame"),
            complete: function!(vt, c"VTCompressionSessionCompleteFrames"),
            invalidate: function!(vt, c"VTCompressionSessionInvalidate"),
            pool: function!(vt, c"VTCompressionSessionGetPixelBufferPool"),
            pool_buffer: function!(cv, c"CVPixelBufferPoolCreatePixelBuffer"),
            lock: function!(cv, c"CVPixelBufferLockBaseAddress"),
            unlock: function!(cv, c"CVPixelBufferUnlockBaseAddress"),
            base: function!(cv, c"CVPixelBufferGetBaseAddress"),
            stride: function!(cv, c"CVPixelBufferGetBytesPerRow"),
            data_buffer: function!(cm, c"CMSampleBufferGetDataBuffer"),
            data_length: function!(cm, c"CMBlockBufferGetDataLength"),
            copy_bytes: function!(cm, c"CMBlockBufferCopyDataBytes"),
            format: function!(cm, c"CMSampleBufferGetFormatDescription"),
            parameter_set: function!(cm, c"CMVideoFormatDescriptionGetH264ParameterSetAtIndex"),
            keys: Keys {
                real_time: constant(vt, c"kVTCompressionPropertyKey_RealTime")?,
                allow_reordering: constant(vt, c"kVTCompressionPropertyKey_AllowFrameReordering")?,
                max_delay: constant(vt, c"kVTCompressionPropertyKey_MaxFrameDelayCount"),
                average_bit_rate: constant(vt, c"kVTCompressionPropertyKey_AverageBitRate")?,
                data_rate_limits: constant(vt, c"kVTCompressionPropertyKey_DataRateLimits"),
                expected_frame_rate: constant(vt, c"kVTCompressionPropertyKey_ExpectedFrameRate"),
                max_key_interval_duration: constant(
                    vt,
                    c"kVTCompressionPropertyKey_MaxKeyFrameIntervalDuration",
                ),
                profile_level: constant(vt, c"kVTCompressionPropertyKey_ProfileLevel")?,
                profile_baseline: constant(vt, c"kVTProfileLevel_H264_Baseline_AutoLevel")?,
                profile_constrained_baseline: constant(
                    vt,
                    c"kVTProfileLevel_H264_ConstrainedBaseline_AutoLevel",
                ),
                force_key_frame: constant(vt, c"kVTEncodeFrameOptionKey_ForceKeyFrame")?,
                enable_hardware: constant(
                    vt,
                    c"kVTVideoEncoderSpecification_EnableHardwareAcceleratedVideoEncoder",
                ),
                low_latency: constant(
                    vt,
                    c"kVTVideoEncoderSpecification_EnableLowLatencyRateControl",
                ),
                using_hardware: constant(
                    vt,
                    c"kVTCompressionPropertyKey_UsingHardwareAcceleratedVideoEncoder",
                ),
                pixel_format: constant(cv, c"kCVPixelBufferPixelFormatTypeKey")?,
                width: constant(cv, c"kCVPixelBufferWidthKey")?,
                height: constant(cv, c"kCVPixelBufferHeightKey")?,
                color,
            },
        })
    })
    .as_ref()
}

/// A Core Foundation object this code made, released when dropped.
struct Owned(CFTypeRef);
impl Drop for Owned {
    fn drop(&mut self) {
        if !self.0.is_null() {
            // SAFETY: made by a Create function here, released once.
            unsafe { CFRelease(self.0) }
        }
    }
}
fn int(value: i32) -> Owned {
    // SAFETY: a plain number.
    Owned(unsafe {
        CFNumberCreate(
            std::ptr::null(),
            CF_NUMBER_SINT32,
            (&value as *const i32).cast(),
        )
    })
}
fn float(value: f64) -> Owned {
    // SAFETY: a plain number.
    Owned(unsafe {
        CFNumberCreate(
            std::ptr::null(),
            CF_NUMBER_FLOAT64,
            (&value as *const f64).cast(),
        )
    })
}
fn dictionary(pairs: &[(CFStringRef, CFTypeRef)]) -> Owned {
    let keys: Vec<CFTypeRef> = pairs.iter().map(|p| p.0).collect();
    let values: Vec<CFTypeRef> = pairs.iter().map(|p| p.1).collect();
    // SAFETY: the arrays hold `len` live CF objects, retained by the
    // dictionary through the standard callbacks.
    Owned(unsafe {
        CFDictionaryCreate(
            std::ptr::null(),
            keys.as_ptr(),
            values.as_ptr(),
            pairs.len() as isize,
            &kCFTypeDictionaryKeyCallBacks,
            &kCFTypeDictionaryValueCallBacks,
        )
    })
}

/// What the output callback hands back for the picture just encoded.
type Slot = Mutex<Option<Result<Encoded>>>;

pub struct VideoToolbox {
    session: *mut c_void,
    /// Boxed so its address, which VideoToolbox holds, never moves.
    slot: Box<Slot>,
    width: u32,
    height: u32,
    started: Instant,
    /// The last picture's time as VideoToolbox was told it, and the real
    /// time it came, in microseconds since `started`.
    stamped: Option<(i64, i64)>,
    /// One screen's time at the rate last set, in microseconds.
    step: i64,
    hardware: bool,
    low_latency: bool,
}
// SAFETY: a compression session may be used from any thread, one call at a
// time, which `&mut self` guarantees.
unsafe impl Send for VideoToolbox {}

impl VideoToolbox {
    pub fn new(width: u32, height: u32) -> Result<Self> {
        let api = api().context("VideoToolbox is not available")?;
        // Low latency rate control is the mode made for video calls: no
        // frames held back, a rate that follows what it is told at once. It
        // is used on Apple silicon only. On the Intel i9 iMac it cut each
        // picture into slices that OpenH264 would not decode after a dozen
        // pictures and dropped pictures to keep its rate, where the ordinary
        // real time mode measured 30 screens a second across the ocean. A
        // Mac without the mode gets the ordinary one too.
        let hardware = !(cfg!(target_arch = "x86_64") && intra_only(api, width, height));
        let checked = |low_latency| {
            let mut encoder = Self::create(api, width, height, low_latency, hardware)?;
            encoder.check()?;
            anyhow::Ok(encoder)
        };
        match checked(cfg!(target_arch = "aarch64")) {
            Ok(encoder) => Ok(encoder),
            Err(_) => checked(false),
        }
    }

    /// Encode a plain screen and read the profile off the keyframe that
    /// comes out, since VideoToolbox may make another than it was asked
    /// for. The next picture the session asks for is a keyframe of its own,
    /// so the helper never sees this one.
    fn check(&mut self) -> Result<()> {
        let frame = Frame {
            width: self.width,
            height: self.height,
            rgba: vec![128; self.width as usize * self.height as usize * 4],
        };
        let unit = self.encode(&frame, true)?;
        let profile =
            crate::video::profile(&unit.data).context("A keyframe without parameter sets")?;
        ensure!(
            profile.baseline(),
            "VideoToolbox made {profile} when asked for Constrained Baseline"
        );
        Ok(())
    }
    fn create(
        api: &'static Api,
        width: u32,
        height: u32,
        low_latency: bool,
        hardware: bool,
    ) -> Result<Self> {
        let k = &api.keys;
        let yes = unsafe { kCFBooleanTrue };
        let mut spec: Vec<(CFStringRef, CFTypeRef)> = Vec::new();
        if let Some(key) = k.enable_hardware {
            spec.push((
                key,
                if hardware {
                    yes
                } else {
                    unsafe { kCFBooleanFalse }
                },
            ));
        }
        if low_latency {
            spec.push((k.low_latency.context("No low latency mode")?, yes));
        }
        let spec = dictionary(&spec);
        // 4:2:0 needs even sides; the extra column or row is cropped off
        // again by the helper, which draws only the screen's own size.
        let (even_w, even_h) = (width.next_multiple_of(2), height.next_multiple_of(2));
        let (w, h, format) = (
            int(even_w as i32),
            int(even_h as i32),
            int(PIXEL_BGRA as i32),
        );
        let source = dictionary(&[(k.pixel_format, format.0), (k.width, w.0), (k.height, h.0)]);
        let slot: Box<Slot> = Box::new(Mutex::new(None));
        let mut session: *mut c_void = std::ptr::null_mut();
        // SAFETY: arguments as the header declares them; the refcon is the
        // boxed slot, which outlives the session (see Drop).
        let status = unsafe {
            (api.create)(
                std::ptr::null(),
                even_w as i32,
                even_h as i32,
                CODEC_H264,
                spec.0,
                source.0,
                std::ptr::null(),
                Some(output),
                (&*slot as *const Slot).cast_mut().cast(),
                &mut session,
            )
        };
        ensure!(
            status == 0 && !session.is_null(),
            "VideoToolbox would not make an H.264 encoder ({status})"
        );
        let mut encoder = Self {
            session,
            slot,
            width,
            height,
            started: Instant::now(),
            stamped: None,
            step: 1_000_000 / 60,
            hardware: false,
            low_latency,
        };
        let set =
            |key: CFStringRef, value: CFTypeRef| unsafe { (api.set_property)(session, key, value) };
        let no = unsafe { kCFBooleanFalse };
        ensure!(set(k.real_time, yes) == 0, "No real time encoding");
        // No B frames: every picture can be shown as soon as it arrives.
        ensure!(
            set(k.allow_reordering, no) == 0,
            "Frames would be reordered"
        );
        if let Some(key) = k.max_delay {
            // One picture in, the same picture out. Not every encoder takes
            // it; one that does not still hands each frame over at once in
            // real time mode, since `encode` waits for it.
            let _ = set(key, int(0).0);
        }
        // Constrained Baseline, which every helper's decoder follows. A Mac
        // that does not know the name gets Baseline, and
        // [`VideoToolbox::check`] reads back what it really makes.
        let constrained = k
            .profile_constrained_baseline
            .is_some_and(|profile| set(k.profile_level, profile) == 0);
        if !constrained {
            let _ = set(k.profile_level, k.profile_baseline);
        }
        if let Some(key) = k.max_key_interval_duration {
            // Keyframes come when video starts; this only bounds how long a
            // decoder that lost its place has to wait.
            let _ = set(key, float(10.0).0);
        }
        if let Some([p, pv, t, tv, m, mv]) = k.color {
            // Say which colours these are, so the helper's decoder turns
            // them back into the same RGB the tiles show.
            let _ = set(p, pv);
            let _ = set(t, tv);
            let _ = set(m, mv);
        }
        if let Some(key) = k.using_hardware {
            let mut value: CFTypeRef = std::ptr::null();
            // SAFETY: a Copy function: the value is released below.
            let status = unsafe { (api.copy_property)(session, key, std::ptr::null(), &mut value) };
            if status == 0 && !value.is_null() {
                encoder.hardware = unsafe { CFBooleanGetValue(value) } != 0;
                drop(Owned(value));
            }
        }
        encoder.set_rate(4_000_000, 30);
        // SAFETY: a live session.
        let _ = unsafe { (api.prepare)(session) };
        Ok(encoder)
    }
}

impl Drop for VideoToolbox {
    fn drop(&mut self) {
        if let Some(api) = api() {
            // SAFETY: the session is live; after invalidating it no callback
            // runs, so the slot can go.
            unsafe {
                (api.invalidate)(self.session);
                CFRelease(self.session);
            }
        }
    }
}

impl VideoEncoder for VideoToolbox {
    fn name(&self) -> &str {
        match (self.hardware, self.low_latency) {
            (true, true) => "VideoToolbox (hardware, low latency)",
            (true, false) => "VideoToolbox (hardware)",
            (false, true) => "VideoToolbox (low latency)",
            (false, false) => "VideoToolbox (software)",
        }
    }
    fn set_rate(&mut self, bits_per_second: u32, frames_per_second: u32) {
        let Some(api) = api() else { return };
        let k = &api.keys;
        let set = |key: CFStringRef, value: CFTypeRef| unsafe {
            (api.set_property)(self.session, key, value)
        };
        let _ = set(k.average_bit_rate, int(bits_per_second as i32).0);
        if let Some(key) = k.data_rate_limits {
            // A hard ceiling over each second, half again the average, so a
            // burst of motion cannot fill the link's queue.
            let bytes = int((bits_per_second / 8 * 3 / 2) as i32);
            let second = float(1.0);
            let values = [bytes.0, second.0];
            // SAFETY: two live numbers, retained by the array.
            let limits = Owned(unsafe {
                CFArrayCreate(std::ptr::null(), values.as_ptr(), 2, &kCFTypeArrayCallBacks)
            });
            let _ = set(key, limits.0);
        }
        if let Some(key) = k.expected_frame_rate {
            let _ = set(key, int(frames_per_second as i32).0);
        }
        self.step = 1_000_000 / frames_per_second.max(1) as i64;
    }
    fn encode(&mut self, frame: &Frame, keyframe: bool) -> Result<Encoded> {
        let api = api().context("VideoToolbox is not available")?;
        ensure!(
            frame.width == self.width && frame.height == self.height,
            "The screen changed size under the encoder"
        );
        // SAFETY: the pool belongs to the session and lives as long as it.
        let pool = unsafe { (api.pool)(self.session) };
        ensure!(!pool.is_null(), "VideoToolbox has no picture buffers");
        let mut pixels: *mut c_void = std::ptr::null_mut();
        // SAFETY: a Create function: the buffer is released below.
        let status = unsafe { (api.pool_buffer)(std::ptr::null(), pool, &mut pixels) };
        ensure!(
            status == 0 && !pixels.is_null(),
            "No picture buffer ({status})"
        );
        let pixels = Owned(pixels);
        let buffer = pixels.0 as *mut c_void;
        // SAFETY: the buffer is locked while it is written, and holds
        // `height` rows of `stride` bytes of BGRA, both rounded up to even.
        unsafe {
            ensure!((api.lock)(buffer, 0) == 0, "Cannot lock a picture buffer");
            let stride = (api.stride)(buffer);
            let base = (api.base)(buffer);
            let row = self.width as usize * 4;
            let (even_w, even_h) = (
                self.width.next_multiple_of(2) as usize,
                self.height.next_multiple_of(2) as usize,
            );
            if !base.is_null() && stride >= even_w * 4 {
                let out = std::slice::from_raw_parts_mut(base, stride * even_h);
                for (dst, src) in out
                    .chunks_exact_mut(stride)
                    .zip(frame.rgba.chunks_exact(row))
                {
                    swizzle(&mut dst[..row], src);
                    if even_w * 4 != row {
                        // 4:2:0 needs even sides: repeat the last column.
                        dst.copy_within(row - 4..row, row);
                    }
                }
                if even_h != self.height as usize {
                    // And the last row.
                    let last = (self.height as usize - 1) * stride;
                    out.copy_within(last..last + even_w * 4, last + stride);
                }
            }
            (api.unlock)(buffer, 0);
        }
        let force =
            keyframe.then(|| dictionary(&[(api.keys.force_key_frame, unsafe { kCFBooleanTrue })]));
        // VideoToolbox gives a picture the bits of the time since the last
        // one. A picture that waited for a slow link would get the bits of
        // the whole wait, 330 KB after half a second at 4.8 Mbit/s on the
        // Intel i5, which made the next wait longer still. So no picture is
        // stamped more than one screen's time after the last.
        let real = self.started.elapsed().as_micros() as i64;
        let pts = match self.stamped {
            Some((pts, was)) => pts + (real - was).clamp(1, self.step),
            None => real,
        };
        self.stamped = Some((pts, real));
        let now = CMTime {
            value: pts,
            timescale: 1_000_000,
            flags: 1,
            epoch: 0,
        };
        self.slot.lock().unwrap_or_else(|e| e.into_inner()).take();
        // SAFETY: a live session and buffer; VideoToolbox retains the buffer.
        let status = unsafe {
            (api.encode_frame)(
                self.session,
                buffer,
                now,
                INVALID_TIME,
                force.as_ref().map_or(std::ptr::null(), |d| d.0),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
            )
        };
        ensure!(status == 0, "VideoToolbox could not encode ({status})");
        // Wait for this picture: with no frames held back it is the only one.
        // SAFETY: a live session.
        let status = unsafe { (api.complete)(self.session, INVALID_TIME) };
        ensure!(status == 0, "VideoToolbox did not finish ({status})");
        match self.slot.lock().unwrap_or_else(|e| e.into_inner()).take() {
            Some(result) => result,
            None => bail!("VideoToolbox dropped a picture"),
        }
    }
}

/// Whether the hardware encoder makes nothing but keyframes, found once by
/// encoding three pictures of the screen's size: at 256 by 256 the AMD
/// encoder below behaved.
///
/// The AMD Radeon Pro 5300 of a 2020 Intel iMac does: it hands a picture
/// over only when the session is told to finish its frames, and each finish
/// starts it over with an IDR picture. A full screen of motion was 21 to
/// 29 KB a picture and a scroll of text 57 to 73 KB, where Apple's software
/// encoder made 7 to 13 KB and 2 to 7 KB in about 30 ms of the i5's CPU. On
/// a slow link that is the difference between a few screens a second and
/// thirty, so such a Mac encodes in software.
fn intra_only(api: &'static Api, width: u32, height: u32) -> bool {
    static FOUND: OnceLock<bool> = OnceLock::new();
    *FOUND.get_or_init(|| {
        let Ok(mut probe) = VideoToolbox::create(api, width, height, false, true) else {
            return false;
        };
        if !probe.hardware {
            return false;
        }
        let mut last = false;
        for i in 0..3u8 {
            let rgba = (0..width * height)
                .flat_map(|p| {
                    let v = ((p % width) as u8).wrapping_add(i * 16);
                    [v, v / 2, 255 - v, 255]
                })
                .collect();
            let frame = Frame {
                width,
                height,
                rgba,
            };
            match probe.encode(&frame, i == 0) {
                Ok(encoded) => last = encoded.keyframe,
                Err(_) => return false,
            }
        }
        last
    })
}

/// RGBA to the BGRA VideoToolbox takes.
fn swizzle(dst: &mut [u8], src: &[u8]) {
    for (d, s) in dst
        .as_chunks_mut::<4>()
        .0
        .iter_mut()
        .zip(src.as_chunks::<4>().0)
    {
        *d = [s[2], s[1], s[0], 255];
    }
}

/// VideoToolbox's output callback: one encoded picture, turned into Annex B.
unsafe extern "C" fn output(
    refcon: *mut c_void,
    _frame: *mut c_void,
    status: OSStatus,
    _flags: u32,
    sample: *const c_void,
) {
    // SAFETY: the refcon is the encoder's boxed slot (see `create`).
    let slot = unsafe { &*(refcon as *const Slot) };
    let result = if status != 0 {
        Err(anyhow::anyhow!("VideoToolbox failed to encode ({status})"))
    } else if sample.is_null() {
        // Dropped to keep to the bit rate, which the low latency mode does
        // on an Intel Mac when a picture would not fit: nothing to send.
        Ok(Encoded {
            data: Vec::new(),
            keyframe: false,
        })
    } else {
        // SAFETY: a sample VideoToolbox hands over for this call.
        unsafe { annex_b(sample) }
    };
    *slot.lock().unwrap_or_else(|e| e.into_inner()) = Some(result);
}

/// The sample's NAL units after start codes, with the parameter sets first
/// on a keyframe so a decoder can start there.
///
/// # Safety
/// `sample` must be a live H.264 sample buffer.
unsafe fn annex_b(sample: *const c_void) -> Result<Encoded> {
    let api = api().context("VideoToolbox is not available")?;
    const START: [u8; 4] = [0, 0, 0, 1];
    let format = unsafe { (api.format)(sample) };
    ensure!(!format.is_null(), "An encoded picture without its format");
    let mut count = 0usize;
    let mut length = 0i32;
    let status = unsafe {
        (api.parameter_set)(
            format,
            0,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            &mut count,
            &mut length,
        )
    };
    ensure!(status == 0, "No parameter sets ({status})");
    let header = length.max(1) as usize;
    let block = unsafe { (api.data_buffer)(sample) };
    ensure!(!block.is_null(), "An encoded picture without data");
    let size = unsafe { (api.data_length)(block) };
    let mut avcc = vec![0u8; size];
    let status = unsafe { (api.copy_bytes)(block, 0, size, avcc.as_mut_ptr()) };
    ensure!(status == 0, "Cannot read an encoded picture ({status})");
    let mut units = Vec::new();
    let mut rest = &avcc[..];
    while rest.len() > header {
        let size = rest[..header]
            .iter()
            .fold(0usize, |n, b| (n << 8) | *b as usize);
        rest = &rest[header..];
        ensure!(
            size > 0 && size <= rest.len(),
            "A NAL unit runs past its picture"
        );
        units.push(&rest[..size]);
        rest = &rest[size..];
    }
    // A keyframe is a picture of IDR slices. The sample's NotSync
    // attachment disagreed with that on the Intel i9, so the slices are read.
    let keyframe = units.iter().any(|unit| unit[0] & 31 == 5);
    let mut out = Vec::with_capacity(size + 64);
    if keyframe {
        for i in 0..count {
            let mut pointer: *const u8 = std::ptr::null();
            let mut size = 0usize;
            let status = unsafe {
                (api.parameter_set)(
                    format,
                    i,
                    &mut pointer,
                    &mut size,
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                )
            };
            ensure!(status == 0 && !pointer.is_null(), "Bad parameter set");
            out.extend_from_slice(&START);
            out.extend_from_slice(unsafe { std::slice::from_raw_parts(pointer, size) });
        }
    }
    for unit in units {
        out.extend_from_slice(&START);
        out.extend_from_slice(unit);
    }
    Ok(Encoded {
        data: out,
        keyframe,
    })
}

/// H.264 decoded by VideoToolbox, in hardware, for the host's own copy of
/// what the helper sees (`crate::video` shadow). OpenH264 in software fell
/// behind the encoder at 60 screens a second of 1920 by 1200 on the Intel
/// i9, and a copy that is behind is no use when the screen settles.
pub struct VtDecoder {
    session: *mut c_void,
    format: *const c_void,
    /// The parameter sets the session was made for.
    sets: Vec<Vec<u8>>,
    /// Boxed so its address, which VideoToolbox holds, never moves.
    slot: Box<Mutex<Option<Planes>>>,
}
// SAFETY: a decompression session may be used from any thread, one call at
// a time, which `&mut self` guarantees.
unsafe impl Send for VtDecoder {}

/// A decoded picture as 4:2:0 planes.
pub struct Planes {
    /// The picture's own size in pixels, which may be smaller than the part
    /// of the screen it is drawn over.
    pub width: usize,
    pub height: usize,
    pub luma: Vec<u8>,
    pub stride: usize,
    pub u: Vec<u8>,
    pub v: Vec<u8>,
    pub chroma_stride: usize,
}

struct DecodeApi {
    format_from_sets: unsafe extern "C" fn(
        CFAllocatorRef,
        usize,
        *const *const u8,
        *const usize,
        i32,
        *mut *const c_void,
    ) -> OSStatus,
    create: unsafe extern "C" fn(
        CFAllocatorRef,
        *const c_void,
        CFDictionaryRef,
        CFDictionaryRef,
        *const OutputRecord,
        *mut *mut c_void,
    ) -> OSStatus,
    decode: unsafe extern "C" fn(*mut c_void, *mut c_void, u32, *mut c_void, *mut u32) -> OSStatus,
    wait: unsafe extern "C" fn(*mut c_void) -> OSStatus,
    invalidate: unsafe extern "C" fn(*mut c_void),
    block: unsafe extern "C" fn(
        CFAllocatorRef,
        *mut c_void,
        usize,
        CFAllocatorRef,
        *const c_void,
        usize,
        usize,
        u32,
        *mut *mut c_void,
    ) -> OSStatus,
    sample: unsafe extern "C" fn(
        CFAllocatorRef,
        *mut c_void,
        *const c_void,
        isize,
        isize,
        *const c_void,
        isize,
        *const usize,
        *mut *mut c_void,
    ) -> OSStatus,
    plane_base: unsafe extern "C" fn(*mut c_void, usize) -> *mut u8,
    plane_stride: unsafe extern "C" fn(*mut c_void, usize) -> usize,
    plane_height: unsafe extern "C" fn(*mut c_void, usize) -> usize,
    plane_width: unsafe extern "C" fn(*mut c_void, usize) -> usize,
    lock: unsafe extern "C" fn(*mut c_void, u64) -> i32,
    unlock: unsafe extern "C" fn(*mut c_void, u64) -> i32,
    allocator_null: CFAllocatorRef,
    pixel_format: CFStringRef,
}
// SAFETY: process wide constants and functions.
unsafe impl Send for DecodeApi {}
unsafe impl Sync for DecodeApi {}

#[repr(C)]
struct OutputRecord {
    callback:
        unsafe extern "C" fn(*mut c_void, *mut c_void, OSStatus, u32, *mut c_void, CMTime, CMTime),
    refcon: *mut c_void,
}

/// `'420v'`: NV12, video range.
const PIXEL_NV12: u32 = 0x3432_3076;

#[allow(clippy::missing_transmute_annotations)]
fn decode_api() -> Option<&'static DecodeApi> {
    static API: OnceLock<Option<DecodeApi>> = OnceLock::new();
    API.get_or_init(|| {
        let vt = open(c"/System/Library/Frameworks/VideoToolbox.framework/VideoToolbox");
        let cm = open(c"/System/Library/Frameworks/CoreMedia.framework/CoreMedia");
        let cv = open(c"/System/Library/Frameworks/CoreVideo.framework/CoreVideo");
        let cf = open(c"/System/Library/Frameworks/CoreFoundation.framework/CoreFoundation");
        macro_rules! function {
            ($lib:expr, $name:literal) => {
                // SAFETY: each symbol has the C signature of the field it
                // fills, as declared in the framework headers.
                unsafe { std::mem::transmute::<*mut c_void, _>(symbol($lib, $name)?) }
            };
        }
        Some(DecodeApi {
            format_from_sets: function!(cm, c"CMVideoFormatDescriptionCreateFromH264ParameterSets"),
            create: function!(vt, c"VTDecompressionSessionCreate"),
            decode: function!(vt, c"VTDecompressionSessionDecodeFrame"),
            wait: function!(vt, c"VTDecompressionSessionWaitForAsynchronousFrames"),
            invalidate: function!(vt, c"VTDecompressionSessionInvalidate"),
            block: function!(cm, c"CMBlockBufferCreateWithMemoryBlock"),
            sample: function!(cm, c"CMSampleBufferCreateReady"),
            plane_base: function!(cv, c"CVPixelBufferGetBaseAddressOfPlane"),
            plane_stride: function!(cv, c"CVPixelBufferGetBytesPerRowOfPlane"),
            plane_height: function!(cv, c"CVPixelBufferGetHeightOfPlane"),
            plane_width: function!(cv, c"CVPixelBufferGetWidthOfPlane"),
            lock: function!(cv, c"CVPixelBufferLockBaseAddress"),
            unlock: function!(cv, c"CVPixelBufferUnlockBaseAddress"),
            allocator_null: constant(cf, c"kCFAllocatorNull")?,
            pixel_format: constant(cv, c"kCVPixelBufferPixelFormatTypeKey")?,
        })
    })
    .as_ref()
}

/// The NAL units of an Annex B picture.
fn units(data: &[u8]) -> Vec<&[u8]> {
    let mut out = Vec::new();
    let mut i = 0;
    let mut start = None;
    while i + 3 <= data.len() {
        if data[i] == 0 && data[i + 1] == 0 && data[i + 2] == 1 {
            if let Some(s) = start {
                let mut end = i;
                while end > s && data[end - 1] == 0 {
                    end -= 1;
                }
                out.push(&data[s..end]);
            }
            i += 3;
            start = Some(i);
        } else {
            i += 1;
        }
    }
    if let Some(s) = start
        && s < data.len()
    {
        out.push(&data[s..]);
    }
    out
}

impl VtDecoder {
    pub fn new() -> Result<Self> {
        decode_api().context("VideoToolbox decoding is not available")?;
        Ok(Self {
            session: std::ptr::null_mut(),
            format: std::ptr::null(),
            sets: Vec::new(),
            slot: Box::new(Mutex::new(None)),
        })
    }
    fn close(&mut self) {
        let Some(api) = decode_api() else { return };
        // SAFETY: objects this decoder made, released once.
        unsafe {
            if !self.session.is_null() {
                (api.invalidate)(self.session);
                CFRelease(self.session);
                self.session = std::ptr::null_mut();
            }
            if !self.format.is_null() {
                CFRelease(self.format);
                self.format = std::ptr::null();
            }
        }
    }
    /// A session for these parameter sets, made again when they change.
    fn open(&mut self, sets: Vec<Vec<u8>>) -> Result<()> {
        let api = decode_api().context("VideoToolbox decoding is not available")?;
        self.close();
        let pointers: Vec<*const u8> = sets.iter().map(|s| s.as_ptr()).collect();
        let sizes: Vec<usize> = sets.iter().map(|s| s.len()).collect();
        let mut format: *const c_void = std::ptr::null();
        // SAFETY: arrays of `sets.len()` parameter sets that outlive the call.
        let status = unsafe {
            (api.format_from_sets)(
                std::ptr::null(),
                sets.len(),
                pointers.as_ptr(),
                sizes.as_ptr(),
                4,
                &mut format,
            )
        };
        ensure!(
            status == 0 && !format.is_null(),
            "Bad parameter sets ({status})"
        );
        self.format = format;
        let nv12 = int(PIXEL_NV12 as i32);
        let attributes = dictionary(&[(api.pixel_format, nv12.0)]);
        let record = OutputRecord {
            callback: decoded,
            refcon: (&*self.slot as *const Mutex<Option<Planes>>)
                .cast_mut()
                .cast(),
        };
        let mut session: *mut c_void = std::ptr::null_mut();
        // SAFETY: as the header declares; the refcon is the boxed slot,
        // which outlives the session (see `close`).
        let status = unsafe {
            (api.create)(
                std::ptr::null(),
                format,
                std::ptr::null(),
                attributes.0,
                &record,
                &mut session,
            )
        };
        ensure!(
            status == 0 && !session.is_null(),
            "No H.264 decoder ({status})"
        );
        self.session = session;
        self.sets = sets;
        Ok(())
    }
    /// Decode one Annex B picture, and give its planes.
    pub fn decode(&mut self, picture: &[u8]) -> Result<Option<Planes>> {
        let api = decode_api().context("VideoToolbox decoding is not available")?;
        let units = units(picture);
        let sets: Vec<Vec<u8>> = units
            .iter()
            .filter(|u| matches!(u.first().map(|b| b & 31), Some(7 | 8)))
            .map(|u| u.to_vec())
            .collect();
        if !sets.is_empty() && sets != self.sets {
            self.open(sets)?;
        }
        ensure!(!self.session.is_null(), "No keyframe yet");
        let mut avcc = Vec::with_capacity(picture.len() + 16);
        for unit in units
            .iter()
            .filter(|u| !matches!(u.first().map(|b| b & 31), Some(7..=9)))
        {
            avcc.extend_from_slice(&(unit.len() as u32).to_be_bytes());
            avcc.extend_from_slice(unit);
        }
        ensure!(!avcc.is_empty(), "A picture with no slices");
        let mut block: *mut c_void = std::ptr::null_mut();
        // SAFETY: `avcc` outlives the synchronous decode below, and the null
        // allocator tells CoreMedia not to free it.
        let status = unsafe {
            (api.block)(
                std::ptr::null(),
                avcc.as_mut_ptr().cast(),
                avcc.len(),
                api.allocator_null,
                std::ptr::null(),
                0,
                avcc.len(),
                0,
                &mut block,
            )
        };
        ensure!(
            status == 0 && !block.is_null(),
            "No block buffer ({status})"
        );
        let block = Owned(block);
        let size = avcc.len();
        let mut sample: *mut c_void = std::ptr::null_mut();
        // SAFETY: one sample of `size` bytes in a live block and format.
        let status = unsafe {
            (api.sample)(
                std::ptr::null(),
                block.0 as *mut c_void,
                self.format,
                1,
                0,
                std::ptr::null(),
                1,
                &size,
                &mut sample,
            )
        };
        ensure!(
            status == 0 && !sample.is_null(),
            "No sample buffer ({status})"
        );
        let sample = Owned(sample);
        self.slot.lock().unwrap_or_else(|e| e.into_inner()).take();
        // SAFETY: a live session and sample; flags 0 decode synchronously.
        let status = unsafe {
            (api.decode)(
                self.session,
                sample.0 as *mut c_void,
                0,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
            )
        };
        ensure!(status == 0, "VideoToolbox could not decode ({status})");
        // SAFETY: a live session.
        unsafe { (api.wait)(self.session) };
        drop(sample);
        drop(block);
        Ok(self.slot.lock().unwrap_or_else(|e| e.into_inner()).take())
    }
}
impl Drop for VtDecoder {
    fn drop(&mut self) {
        self.close();
    }
}

/// VideoToolbox's decoder callback: copy the planes of the picture out.
unsafe extern "C" fn decoded(
    refcon: *mut c_void,
    _frame: *mut c_void,
    status: OSStatus,
    _flags: u32,
    image: *mut c_void,
    _time: CMTime,
    _duration: CMTime,
) {
    // SAFETY: the refcon is the decoder's boxed slot (see `open`).
    let slot = unsafe { &*(refcon as *const Mutex<Option<Planes>>) };
    let Some(api) = decode_api() else { return };
    if status != 0 || image.is_null() {
        return;
    }
    // SAFETY: an NV12 image buffer VideoToolbox hands over for this call,
    // locked while it is read.
    let planes = unsafe {
        if (api.lock)(image, 1) != 0 {
            return;
        }
        let (stride, height) = ((api.plane_stride)(image, 0), (api.plane_height)(image, 0));
        let width = (api.plane_width)(image, 0);
        let (cstride, cheight) = ((api.plane_stride)(image, 1), (api.plane_height)(image, 1));
        let (y, uv) = ((api.plane_base)(image, 0), (api.plane_base)(image, 1));
        let planes = (!y.is_null() && !uv.is_null()).then(|| {
            let luma = std::slice::from_raw_parts(y, stride * height).to_vec();
            let uv = std::slice::from_raw_parts(uv, cstride * cheight);
            let half = cstride / 2;
            let (mut u, mut v) = (
                Vec::with_capacity(half * cheight),
                Vec::with_capacity(half * cheight),
            );
            for row in uv.chunks_exact(cstride) {
                for pair in row[..half * 2].as_chunks::<2>().0 {
                    u.push(pair[0]);
                    v.push(pair[1]);
                }
            }
            Planes {
                width,
                height,
                luma,
                stride,
                u,
                v,
                chroma_stride: half,
            }
        });
        (api.unlock)(image, 1);
        planes
    };
    *slot.lock().unwrap_or_else(|e| e.into_inner()) = planes;
}
