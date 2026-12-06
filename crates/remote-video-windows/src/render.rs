use std::mem::ManuallyDrop;

use anyhow::{ensure, Context, Result};
use windows::core::Interface;
use windows::Win32::{
    Foundation::{CloseHandle, HANDLE, RECT, WAIT_OBJECT_0},
    Graphics::{
        Direct3D::D3D_DRIVER_TYPE_UNKNOWN,
        Direct3D11::*,
        Dxgi::{
            Common::{DXGI_FORMAT, DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_FORMAT_NV12, DXGI_SAMPLE_DESC},
            CreateDXGIFactory1, IDXGIFactory1, DXGI_ADAPTER_FLAG_SOFTWARE,
        },
    },
    System::Threading::{CreateEventW, WaitForSingleObject},
};

#[derive(Clone)]
pub(super) struct Device {
    pub raw: ID3D11Device,
    pub(super) context: ID3D11DeviceContext,
    pub name: String,
}

impl Device {
    pub fn open(index: u32) -> Result<Self> {
        // Select an explicit DXGI adapter. Every subsequent texture is created
        // on this device or validated against it before use.
        unsafe {
            let factory: IDXGIFactory1 = CreateDXGIFactory1()?;
            let adapter = factory.EnumAdapters1(index).context("DXGI adapter index")?;
            let desc = adapter.GetDesc1()?;
            ensure!(
                desc.Flags & DXGI_ADAPTER_FLAG_SOFTWARE.0 as u32 == 0,
                "Software DXGI adapter"
            );
            let name = String::from_utf16_lossy(&desc.Description)
                .trim_end_matches('\0')
                .to_owned();
            let mut raw = None;
            let mut context = None;
            D3D11CreateDevice(
                &adapter,
                D3D_DRIVER_TYPE_UNKNOWN,
                Default::default(),
                D3D11_CREATE_DEVICE_VIDEO_SUPPORT | D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                None,
                D3D11_SDK_VERSION,
                Some(&mut raw),
                None,
                Some(&mut context),
            )
            .with_context(|| format!("Creating the D3D11 device on {name}"))?;
            let raw = raw.context("Missing D3D11 device")?;
            let context = context.context("Missing D3D11 immediate context")?;
            let protection: ID3D11Multithread = context.cast()?;
            let _ = protection.SetMultithreadProtected(true);
            Ok(Self { raw, context, name })
        }
    }

    fn texture(&self, size: (u32, u32), format: DXGI_FORMAT, bind: u32) -> Result<ID3D11Texture2D> {
        let desc = D3D11_TEXTURE2D_DESC {
            Width: size.0,
            Height: size.1,
            MipLevels: 1,
            ArraySize: 1,
            Format: format,
            SampleDesc: DXGI_SAMPLE_DESC {
                Count: 1,
                Quality: 0,
            },
            Usage: D3D11_USAGE_DEFAULT,
            BindFlags: bind,
            ..Default::default()
        };
        let mut texture = None;
        unsafe { self.raw.CreateTexture2D(&desc, None, Some(&mut texture))? };
        texture.context("Missing D3D11 texture")
    }
}

pub(super) struct Target {
    device: Device,
    video_device: ID3D11VideoDevice,
    video_context: ID3D11VideoContext,
    enumerator: ID3D11VideoProcessorEnumerator,
    processor: ID3D11VideoProcessor,
    output: ID3D11VideoProcessorOutputView,
    upload: Option<(ID3D11Texture2D, (u32, u32))>,
    size: (u32, u32),
    sync_context: ID3D11DeviceContext4,
    fence: ID3D11Fence,
    event: Event,
    serial: u64,
}

impl Target {
    pub fn new(device: &Device, size: (u32, u32)) -> Result<Self> {
        Self::with_output(device, size, None)
    }

    pub fn with_output(
        device: &Device,
        size: (u32, u32),
        surface: Option<ID3D11Texture2D>,
    ) -> Result<Self> {
        unsafe {
            let video_device: ID3D11VideoDevice = device.raw.cast()?;
            let video_context: ID3D11VideoContext = device.context.cast()?;
            let enumerator = video_device.CreateVideoProcessorEnumerator(
                &D3D11_VIDEO_PROCESSOR_CONTENT_DESC {
                    InputFrameFormat: D3D11_VIDEO_FRAME_FORMAT_PROGRESSIVE,
                    InputWidth: size.0,
                    InputHeight: size.1,
                    OutputWidth: size.0,
                    OutputHeight: size.1,
                    InputFrameRate: windows::Win32::Graphics::Dxgi::Common::DXGI_RATIONAL {
                        Numerator: 60,
                        Denominator: 1,
                    },
                    OutputFrameRate: windows::Win32::Graphics::Dxgi::Common::DXGI_RATIONAL {
                        Numerator: 60,
                        Denominator: 1,
                    },
                    Usage: D3D11_VIDEO_USAGE_PLAYBACK_NORMAL,
                },
            )?;
            let processor = video_device.CreateVideoProcessor(&enumerator, 0)?;
            let bgra = match surface {
                Some(surface) => surface,
                None => device.texture(
                    size,
                    DXGI_FORMAT_B8G8R8A8_UNORM,
                    D3D11_BIND_RENDER_TARGET.0 as u32,
                )?,
            };
            let output = output_view(&video_device, &enumerator, &bgra)?;
            let area = RECT {
                left: 0,
                top: 0,
                right: size.0 as i32,
                bottom: size.1 as i32,
            };
            video_context.VideoProcessorSetOutputTargetRect(&processor, true, Some(&area));
            video_context.VideoProcessorSetStreamSourceRect(&processor, 0, true, Some(&area));
            video_context.VideoProcessorSetStreamDestRect(&processor, 0, true, Some(&area));
            video_context.VideoProcessorSetStreamAutoProcessingMode(&processor, 0, false);
            let sync_context = device.context.cast()?;
            let fence_device: ID3D11Device5 = device.raw.cast()?;
            let mut fence = None;
            fence_device.CreateFence(0, D3D11_FENCE_FLAG_NONE, &mut fence)?;
            let fence = fence.context("Missing GPU fence")?;
            let event = Event(CreateEventW(None, false, false, None)?);
            Ok(Self {
                device: device.clone(),
                video_device,
                video_context,
                enumerator,
                processor,
                output,
                upload: None,
                size,
                sync_context,
                fence,
                event,
                serial: 0,
            })
        }
    }

    pub fn upload(&mut self, size: (u32, u32), pixels: &[u8]) -> Result<()> {
        let pitch = size.0;
        ensure!(
            pixels.len() == (pitch * size.1 * 3 / 2) as usize,
            "Invalid NV12 payload size"
        );
        if self
            .upload
            .as_ref()
            .is_none_or(|(_, previous)| *previous != size)
        {
            self.upload = Some((self.device.texture(size, DXGI_FORMAT_NV12, 0)?, size));
        }
        let (texture, _) = self
            .upload
            .as_ref()
            .context("Software upload texture unavailable")?;
        // UpdateSubresource captures the data before returning. The app keeps
        // this upload texture out of use until the conversion fence completes.
        unsafe {
            self.device.context.UpdateSubresource(
                texture,
                0,
                None,
                pixels.as_ptr().cast(),
                pitch,
                0,
            );
        }
        self.convert(texture, 0)
    }

    pub fn convert(&self, texture: &ID3D11Texture2D, subresource: u32) -> Result<()> {
        self.convert_into(texture, subresource, &self.output)
    }

    fn convert_into(
        &self,
        texture: &ID3D11Texture2D,
        subresource: u32,
        output: &ID3D11VideoProcessorOutputView,
    ) -> Result<()> {
        unsafe {
            ensure!(
                texture.GetDevice()? == self.device.raw,
                "Decoder texture belongs to another device"
            );
            let mut desc = D3D11_TEXTURE2D_DESC::default();
            texture.GetDesc(&mut desc);
            ensure!(
                desc.Format == DXGI_FORMAT_NV12
                    && desc.Width >= self.size.0
                    && desc.Height >= self.size.1
                    && desc.MipLevels == 1
                    && subresource < desc.ArraySize,
                "Incompatible NV12 decoder subresource"
            );
            let mut input = None;
            self.video_device.CreateVideoProcessorInputView(
                texture,
                &self.enumerator,
                &D3D11_VIDEO_PROCESSOR_INPUT_VIEW_DESC {
                    FourCC: 0,
                    ViewDimension: D3D11_VPIV_DIMENSION_TEXTURE2D,
                    Anonymous: D3D11_VIDEO_PROCESSOR_INPUT_VIEW_DESC_0 {
                        Texture2D: D3D11_TEX2D_VPIV {
                            MipSlice: 0,
                            ArraySlice: subresource,
                        },
                    },
                },
                Some(&mut input),
            )?;
            let stream = D3D11_VIDEO_PROCESSOR_STREAM {
                Enable: true.into(),
                pInputSurface: ManuallyDrop::new(Some(input.context("Missing video input view")?)),
                ..Default::default()
            };
            let result = self.video_context.VideoProcessorBlt(
                &self.processor,
                output,
                0,
                std::slice::from_ref(&stream),
            );
            drop(ManuallyDrop::into_inner(stream.pInputSurface));
            result?;
        }
        Ok(())
    }

    pub fn convert_shared(
        &mut self,
        texture: &ID3D11Texture2D,
        subresource: u32,
    ) -> Result<crate::GpuPicture> {
        let picture = crate::GpuPicture::allocate(&self.device, self.size)?;
        let view = output_view(&self.video_device, &self.enumerator, &picture.texture)?;
        self.convert_into(texture, subresource, &view)?;
        self.finish()?;
        Ok(picture)
    }

    pub fn finish(&mut self) -> Result<()> {
        self.serial += 1;
        unsafe {
            self.sync_context.Signal(&self.fence, self.serial)?;
            self.fence.SetEventOnCompletion(self.serial, self.event.0)?;
            self.device.context.Flush();
            ensure!(
                WaitForSingleObject(self.event.0, 3000) == WAIT_OBJECT_0,
                "D3D11 conversion fence did not complete"
            );
        }
        Ok(())
    }
}

fn output_view(
    video_device: &ID3D11VideoDevice,
    enumerator: &ID3D11VideoProcessorEnumerator,
    bgra: &ID3D11Texture2D,
) -> Result<ID3D11VideoProcessorOutputView> {
    unsafe {
        let mut output = None;
        video_device.CreateVideoProcessorOutputView(
            bgra,
            enumerator,
            &D3D11_VIDEO_PROCESSOR_OUTPUT_VIEW_DESC {
                ViewDimension: D3D11_VPOV_DIMENSION_TEXTURE2D,
                Anonymous: D3D11_VIDEO_PROCESSOR_OUTPUT_VIEW_DESC_0 {
                    Texture2D: D3D11_TEX2D_VPOV { MipSlice: 0 },
                },
            },
            Some(&mut output),
        )?;
        output.context("Missing video output view")
    }
}

struct Event(HANDLE);

impl Drop for Event {
    fn drop(&mut self) {
        unsafe {
            let _ = CloseHandle(self.0);
        }
    }
}
