use anyhow::{bail, ensure, Context, Result};
use windows::core::Interface;
use windows::Win32::{
    Graphics::Direct3D11::ID3D11Texture2D,
    Media::MediaFoundation::*,
    System::Com::{
        CoInitializeEx, CoUninitialize, StructuredStorage::CreateStreamOnHGlobal,
        COINIT_MULTITHREADED, STREAM_SEEK_SET,
    },
};

use crate::{render::Device, DecodePath};

const VIDEO_STREAM: u32 = MF_SOURCE_READER_FIRST_VIDEO_STREAM.0 as u32;

pub(super) struct MediaFoundation;

impl MediaFoundation {
    pub fn start() -> Result<Self> {
        // This thread is dedicated to a synchronous playback run.
        unsafe {
            CoInitializeEx(None, COINIT_MULTITHREADED).ok()?;
            if let Err(error) = MFStartup(MF_VERSION, MFSTARTUP_FULL) {
                CoUninitialize();
                return Err(error.into());
            }
        }
        Ok(Self)
    }
}

impl Drop for MediaFoundation {
    fn drop(&mut self) {
        unsafe {
            let _ = MFShutdown();
            CoUninitialize();
        }
    }
}

pub(super) struct Decoder<'a> {
    reader: IMFSourceReader,
    _device_manager: Option<IMFDXGIDeviceManager>,
    _media: &'a MediaFoundation,
    pub size: (u32, u32),
    pub coded_size: (u32, u32),
    cpu_pixels: Vec<u8>,
}

impl<'a> Decoder<'a> {
    pub fn open(
        media: &'a MediaFoundation,
        recording: &[u8],
        device: &Device,
        path: DecodePath,
    ) -> Result<Self> {
        // COM methods are used with owned interfaces and bounded input. The
        // source reads from an in-memory stream and never resolves a URI.
        unsafe {
            let input = CreateStreamOnHGlobal(Default::default(), true)?;
            let mut written = 0;
            input
                .Write(
                    recording.as_ptr().cast(),
                    recording.len() as u32,
                    Some(&mut written),
                )
                .ok()?;
            ensure!(
                written as usize == recording.len(),
                "Incomplete recording stream"
            );
            input.Seek(0, STREAM_SEEK_SET, None)?;
            let input = MFCreateMFByteStreamOnStream(&input)?;
            let input_type: IMFAttributes = input.cast()?;
            input_type.SetString(&MF_BYTESTREAM_CONTENT_TYPE, windows::core::w!("video/mp4"))?;
            let mut attrs = None;
            MFCreateAttributes(&mut attrs, 3)?;
            let attrs = attrs.context("Media Foundation attributes")?;
            let mut manager = None;
            match path {
                DecodePath::Cpu => attrs.SetUINT32(&MF_SOURCE_READER_DISABLE_DXVA, 1)?,
                DecodePath::Dxgi => {
                    let mut token = 0;
                    MFCreateDXGIDeviceManager(&mut token, &mut manager)?;
                    let dxgi = manager.as_ref().context("DXGI device manager")?;
                    dxgi.ResetDevice(&device.raw, token)?;
                    attrs.SetUnknown(&MF_SOURCE_READER_D3D_MANAGER, dxgi)?;
                }
            }

            let reader = MFCreateSourceReaderFromByteStream(&input, &attrs)?;
            let source = reader.GetNativeMediaType(VIDEO_STREAM, 0)?;
            ensure!(
                source.GetGUID(&MF_MT_SUBTYPE)? == MFVideoFormat_H264,
                "Expected H.264 video"
            );
            let size = frame_size(&source)?;
            reader.SetStreamSelection(MF_SOURCE_READER_ALL_STREAMS.0 as u32, false)?;
            reader.SetStreamSelection(VIDEO_STREAM, true)?;
            let output = MFCreateMediaType()?;
            output.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
            output.SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_NV12)?;
            reader.SetCurrentMediaType(VIDEO_STREAM, None, &output)?;
            let coded_size = nv12_size(&reader.GetCurrentMediaType(VIDEO_STREAM)?, size)?;

            Ok(Self {
                reader,
                _device_manager: manager,
                _media: media,
                size,
                coded_size,
                cpu_pixels: Vec::new(),
            })
        }
    }

    pub fn next(&mut self) -> Result<Option<Frame>> {
        // Sample ownership is transferred to Frame. Keep it alive until the
        // consumer's fence completes, so the decoder cannot recycle its slot.
        unsafe {
            for _ in 0..64 {
                let mut sample = None;
                let mut flags = 0;
                let mut timestamp = 0;
                self.reader.ReadSample(
                    VIDEO_STREAM,
                    0,
                    None,
                    Some(&mut flags),
                    Some(&mut timestamp),
                    Some(&mut sample),
                )?;
                ensure!(
                    flags & MF_SOURCE_READERF_ERROR.0 as u32 == 0,
                    "Reader error flag"
                );
                let changed = MF_SOURCE_READERF_NATIVEMEDIATYPECHANGED.0
                    | MF_SOURCE_READERF_CURRENTMEDIATYPECHANGED.0;
                if flags & changed as u32 != 0 {
                    self.coded_size =
                        nv12_size(&self.reader.GetCurrentMediaType(VIDEO_STREAM)?, self.size)?;
                }
                if let Some(sample) = sample {
                    return Ok(Some(Frame(sample, timestamp)));
                }
                if flags & MF_SOURCE_READERF_ENDOFSTREAM.0 as u32 != 0 {
                    return Ok(None);
                }
            }
        }
        bail!("Decoder returned too many empty samples");
    }

    pub fn cpu_pixels(&mut self) -> &mut [u8] {
        let (w, h) = self.coded_size;
        self.cpu_pixels.resize((w * h * 3 / 2) as usize, 0);
        &mut self.cpu_pixels
    }
}

fn frame_size(media: &IMFMediaType) -> Result<(u32, u32)> {
    let packed = unsafe { media.GetUINT64(&MF_MT_FRAME_SIZE)? };
    let (width, height) = ((packed >> 32) as u32, packed as u32);
    ensure!(
        (2..=3840).contains(&width)
            && (2..=2160).contains(&height)
            && width % 2 == 0
            && height % 2 == 0,
        "Unsupported fixture dimensions {width}x{height}"
    );
    Ok((width, height))
}

fn nv12_size(media: &IMFMediaType, visible: (u32, u32)) -> Result<(u32, u32)> {
    let coded = frame_size(media)?;
    // The H.264 decoder may expose whole macroblocks beyond the visible
    // picture. Accept padding up to the next macroblock on either axis.
    ensure!(
        unsafe { media.GetGUID(&MF_MT_SUBTYPE)? } == MFVideoFormat_NV12
            && (visible.0..=visible.0.next_multiple_of(16)).contains(&coded.0)
            && (visible.1..=visible.1.next_multiple_of(16)).contains(&coded.1),
        "Decoder output {coded:?} does not match visible size {visible:?}"
    );
    Ok(coded)
}

pub(super) struct Surface {
    pub texture: ID3D11Texture2D,
    pub subresource: u32,
}

pub(super) struct Frame(pub(super) IMFSample, pub i64);

impl Frame {
    pub fn surface(&self) -> Result<Surface> {
        unsafe {
            ensure!(
                self.0.GetBufferCount()? == 1,
                "Expected one DXGI surface per sample"
            );
            let buffer: IMFDXGIBuffer = self
                .0
                .GetBufferByIndex(0)?
                .cast()
                .context("DXVA path returned a system-memory sample")?;
            let mut texture = std::ptr::null_mut();
            buffer.GetResource(&ID3D11Texture2D::IID, &mut texture)?;
            ensure!(!texture.is_null(), "Missing decoder texture");
            Ok(Surface {
                // GetResource returns an owned reference for the requested IID.
                texture: ID3D11Texture2D::from_raw(texture),
                subresource: buffer.GetSubresourceIndex()?,
            })
        }
    }

    pub fn cpu_nv12<'a>(&self, pixels: &'a mut [u8]) -> Result<&'a [u8]> {
        unsafe {
            ensure!(
                self.0.GetBufferCount()? == 1,
                "Expected one CPU buffer per sample"
            );
            let buffer = self.0.GetBufferByIndex(0)?;
            ensure!(
                buffer.cast::<IMFDXGIBuffer>().is_err(),
                "Expected a software sample"
            );
            let image: IMF2DBuffer = buffer.cast().context("Expected an NV12 image buffer")?;
            let bytes = image.GetContiguousLength()? as usize;
            ensure!(
                bytes == pixels.len(),
                "Unexpected NV12 size {bytes}, expected {}",
                pixels.len()
            );
            image.ContiguousCopyTo(pixels)?;
        }
        Ok(pixels)
    }
}
