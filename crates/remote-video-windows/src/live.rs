//! One checked Annex B access unit per input sample. The live decoder stays
//! on an MTA worker; published BGRA surfaces can be painted on other threads.
use std::{marker::PhantomData, mem::ManuallyDrop, rc::Rc};

use anyhow::{bail, ensure, Context, Result};
use remote_video_decode::H264AccessUnit;
use windows::core::Interface;
use windows::Win32::{
    Graphics::{
        Direct3D11::*,
        Dxgi::{
            Common::{DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_SAMPLE_DESC},
            IDXGIResource,
        },
    },
    Media::MediaFoundation::*,
    System::Com::{CoCreateInstance, CLSCTX_INPROC_SERVER},
};

use crate::{
    decode::Frame,
    render::{Device, Target},
    MediaFoundation,
};

/// A completed, immutable BGRA texture. Its sharing handle is valid for the
/// lifetime of the texture. Screenshots can explicitly read the pixels back.
pub struct GpuPicture {
    device: Device,
    pub(super) texture: ID3D11Texture2D,
    size: (u32, u32),
    handle: isize,
}

impl GpuPicture {
    pub(super) fn allocate(device: &Device, size: (u32, u32)) -> Result<Self> {
        unsafe {
            let desc = D3D11_TEXTURE2D_DESC {
                Width: size.0,
                Height: size.1,
                MipLevels: 1,
                ArraySize: 1,
                Format: DXGI_FORMAT_B8G8R8A8_UNORM,
                SampleDesc: DXGI_SAMPLE_DESC {
                    Count: 1,
                    Quality: 0,
                },
                Usage: D3D11_USAGE_DEFAULT,
                BindFlags: (D3D11_BIND_RENDER_TARGET | D3D11_BIND_SHADER_RESOURCE).0 as u32,
                MiscFlags: D3D11_RESOURCE_MISC_SHARED.0 as u32,
                ..Default::default()
            };
            let mut texture = None;
            device
                .raw
                .CreateTexture2D(&desc, None, Some(&mut texture))?;
            let texture = texture.context("Missing shared video texture")?;
            let handle = texture.cast::<IDXGIResource>()?.GetSharedHandle()?.0 as isize;
            Ok(Self {
                device: device.clone(),
                texture,
                size,
                handle,
            })
        }
    }

    pub fn size(&self) -> (u32, u32) {
        self.size
    }

    /// DXGI resource handle, owned by the texture. Do not call CloseHandle.
    pub fn shared_handle(&self) -> isize {
        self.handle
    }

    pub fn read_bgra(&self) -> Result<Vec<u8>> {
        unsafe {
            let mut desc = D3D11_TEXTURE2D_DESC::default();
            self.texture.GetDesc(&mut desc);
            desc.BindFlags = 0;
            desc.MiscFlags = 0;
            desc.CPUAccessFlags = D3D11_CPU_ACCESS_READ.0 as u32;
            desc.Usage = D3D11_USAGE_STAGING;
            let mut staging = None;
            self.device
                .raw
                .CreateTexture2D(&desc, None, Some(&mut staging))?;
            let staging = staging.context("Missing readback texture")?;
            let (width, height) = self.size;
            let row = width as usize * 4;
            let mut bytes = vec![0; row * height as usize];
            self.device.context.CopyResource(&staging, &self.texture);
            let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
            self.device
                .context
                .Map(&staging, 0, D3D11_MAP_READ, 0, Some(&mut mapped))?;
            let pitch = mapped.RowPitch as usize;
            let valid = !mapped.pData.is_null()
                && pitch >= row
                && pitch
                    .checked_mul(height as usize)
                    .is_some_and(|n| n <= isize::MAX as usize);
            if valid {
                for (y, dst) in bytes.chunks_exact_mut(row).enumerate() {
                    let src = mapped.pData.cast::<u8>().add(y * pitch);
                    dst.copy_from_slice(std::slice::from_raw_parts(src, row));
                }
            }
            self.device.context.Unmap(&staging, 0);
            ensure!(valid, "Invalid mapped BGRA texture");
            Ok(bytes)
        }
    }
}

/// A synchronous DXVA decoder for a single negotiated progressive H.264 stream.
pub struct LiveDecoder {
    transform: IMFTransform,
    _manager: IMFDXGIDeviceManager,
    target: Target,
    size: (u16, u16),
    timestamp: i64,
    started: bool,
    _apartment: MediaFoundation,
    _thread: PhantomData<Rc<()>>,
}

impl LiveDecoder {
    /// Resolve the compositor's adapter on this machine before starting a session.
    pub fn adapter_index(luid: u64) -> Result<u32> {
        use windows::Win32::Graphics::Dxgi::{CreateDXGIFactory1, IDXGIFactory1};
        unsafe {
            let factory: IDXGIFactory1 = CreateDXGIFactory1()?;
            for index in 0.. {
                let id = factory.EnumAdapters1(index)?.GetDesc1()?.AdapterLuid;
                if (u64::from(id.HighPart as u32) << 32) | u64::from(id.LowPart) == luid {
                    return Ok(index);
                }
            }
        }
        bail!("DXGI adapter not found")
    }

    pub fn reset(&mut self) -> Result<()> {
        unsafe {
            self.transform
                .ProcessMessage(MFT_MESSAGE_COMMAND_FLUSH, 0)?;
            self.transform
                .ProcessMessage(MFT_MESSAGE_NOTIFY_START_OF_STREAM, 0)?;
        }
        self.started = false;
        self.timestamp = 0;
        Ok(())
    }

    pub fn new(size: (u16, u16), adapter: u32) -> Result<Self> {
        let (w, h) = size;
        ensure!(
            (48..=4096).contains(&w) && (48..=2160).contains(&h) && w % 2 == 0 && h % 2 == 0,
            "Invalid DXVA picture size"
        );
        let media = MediaFoundation::start()?;
        let device = Device::open(adapter)?;
        let target = Target::new(&device, (w.into(), h.into()))?;
        unsafe {
            let transform: IMFTransform =
                CoCreateInstance(&CLSID_MSH264DecoderMFT, None, CLSCTX_INPROC_SERVER)?;
            let attrs = transform.GetAttributes()?;
            attrs.SetUINT32(&CODECAPI_AVLowLatencyMode, 1)?;
            let mut token = 0;
            let mut manager = None;
            MFCreateDXGIDeviceManager(&mut token, &mut manager)?;
            let manager = manager.context("Missing DXVA device manager")?;
            manager.ResetDevice(&device.raw, token)?;
            transform.ProcessMessage(MFT_MESSAGE_SET_D3D_MANAGER, manager.as_raw() as usize)?;
            let input = MFCreateMediaType()?;
            input.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
            input.SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_H264)?;
            input.SetUINT64(&MF_MT_FRAME_SIZE, (u64::from(w) << 32) | u64::from(h))?;
            input.SetUINT64(&MF_MT_FRAME_RATE, (60u64 << 32) | 1)?;
            input.SetUINT64(&MF_MT_PIXEL_ASPECT_RATIO, (1u64 << 32) | 1)?;
            input.SetUINT32(&MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive.0 as u32)?;
            transform.SetInputType(0, &input, 0)?;
            Self::select_nv12(&transform, size)?;
            transform.ProcessMessage(MFT_MESSAGE_NOTIFY_BEGIN_STREAMING, 0)?;
            transform.ProcessMessage(MFT_MESSAGE_NOTIFY_START_OF_STREAM, 0)?;
            Ok(Self {
                transform,
                _manager: manager,
                target,
                size,
                timestamp: 0,
                started: false,
                _apartment: media,
                _thread: PhantomData,
            })
        }
    }

    fn select_nv12(transform: &IMFTransform, size: (u16, u16)) -> Result<()> {
        unsafe {
            for i in 0..32 {
                let output = transform.GetOutputAvailableType(0, i)?;
                if output.GetGUID(&MF_MT_SUBTYPE)? == MFVideoFormat_NV12 {
                    let dims = output.GetUINT64(&MF_MT_FRAME_SIZE)?;
                    let (w, h) = (dims >> 32, dims & 0xffff_ffff);
                    let (width, height) = (u64::from(size.0), u64::from(size.1));
                    ensure!(
                        (width..=width.next_multiple_of(16)).contains(&w)
                            && (height..=height.next_multiple_of(16)).contains(&h),
                        "Unexpected DXVA output geometry"
                    );
                    transform.SetOutputType(0, &output, 0)?;
                    return Ok(());
                }
            }
        }
        bail!("Decoder did not offer NV12")
    }

    pub fn decode(&mut self, unit: &H264AccessUnit<'_>) -> Result<Option<GpuPicture>> {
        ensure!(
            unit.size() == self.size
                && unit.has_picture()
                && (self.started || unit.can_start_decoder()),
            "Expected a validated, decodable H.264 picture"
        );
        unsafe {
            let data = unit.bytes();
            let buffer = MFCreateMemoryBuffer(data.len().try_into()?)?;
            let mut dst = std::ptr::null_mut();
            let mut capacity = 0;
            buffer.Lock(&mut dst, Some(&mut capacity), None)?;
            let valid = !dst.is_null() && capacity as usize >= data.len();
            if valid {
                std::ptr::copy_nonoverlapping(data.as_ptr(), dst, data.len());
            }
            buffer.Unlock()?;
            ensure!(valid, "Invalid H.264 sample buffer");
            buffer.SetCurrentLength(data.len() as u32)?;
            let sample = MFCreateSample()?;
            sample.AddBuffer(&buffer)?;
            sample.SetSampleTime(self.timestamp)?;
            sample.SetSampleDuration(166_667)?;
            if unit.can_start_decoder() {
                sample.SetUINT32(&MFSampleExtension_CleanPoint, 1)?;
            }
            self.transform.ProcessInput(0, &sample, 0)?;
            self.started = true;
            self.timestamp += 166_667;
            for _ in 0..4 {
                let mut out = MFT_OUTPUT_DATA_BUFFER::default();
                let mut status = 0;
                let result =
                    self.transform
                        .ProcessOutput(0, std::slice::from_mut(&mut out), &mut status);
                let sample = ManuallyDrop::take(&mut out.pSample);
                drop(ManuallyDrop::take(&mut out.pEvents));
                match result {
                    Err(e) if e.code() == MF_E_TRANSFORM_NEED_MORE_INPUT => return Ok(None),
                    Err(e) if e.code() == MF_E_TRANSFORM_STREAM_CHANGE => {
                        Self::select_nv12(&self.transform, self.size)?;
                        continue;
                    }
                    other => other?,
                }
                let frame = Frame(sample.context("Missing decoded H.264 sample")?, 0);
                let surface = frame.surface()?;
                return Ok(Some(
                    self.target
                        .convert_shared(&surface.texture, surface.subresource)?,
                ));
            }
        }
        bail!("Repeated DXVA output type changes")
    }
}
