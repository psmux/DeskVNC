use std::{
    sync::{mpsc, Arc},
    thread,
};

use anyhow::{Context, Result};
use gpui::RenderImage;
use remote_core::{DecodedRect, Rect, RectPayload};
use remote_video_decode::H264AccessUnit;
use remote_video_windows::{GpuPicture, LiveDecoder, LiveFrame};
use tokio::sync::oneshot;

use crate::frame_image::{FrameImage, ImageTile};

struct Picture(GpuPicture);

impl gpui::WindowsSharedImage for Picture {
    fn dimensions(&self) -> (u32, u32) {
        self.0.size()
    }
    fn shared_handle(&self) -> isize {
        self.0.shared_handle()
    }
    fn read_bgra(&self) -> Result<Vec<u8>> {
        self.0.read_bgra()
    }
}

struct Request {
    size: (u16, u16),
    data: Vec<u8>,
    reset: bool,
    present: bool,
    reply: oneshot::Sender<Result<LiveFrame>>,
}

/// The COM apartment, transform, and output fence stay on one thread. The
/// session awaits each result, so at most one compressed picture is in flight.
pub(super) struct VideoWorker {
    requests: mpsc::SyncSender<Request>,
    buffered: u8,
}

impl VideoWorker {
    pub fn start(luid: u64) -> Result<Self> {
        let adapter = LiveDecoder::adapter_index(luid)?;
        Self::spawn(adapter, None)
    }

    pub fn gamestream(options: &mut remote_core::ConnectOptions, adapter: u32) -> Result<Self> {
        let remote_core::options::ProtocolOptions::GameStream(mode) = options.protocol else {
            anyhow::bail!("Expected GameStream");
        };
        anyhow::ensure!(
            std::env::var_os("DESKVNC_GAMESTREAM_DECODER").is_none_or(|v| v != "software"),
            "Software decoder selected"
        );
        let worker = Self::spawn(adapter, Some(mode.dimensions()))?;
        options.gamestream_hevc = true;
        Ok(worker)
    }

    fn spawn(adapter: u32, hevc_size: Option<(u16, u16)>) -> Result<Self> {
        let (ready, startup) = mpsc::sync_channel(1);
        let (sender, receiver) = mpsc::sync_channel::<Request>(1);
        thread::Builder::new()
            .name("deskvnc-live-dxva".into())
            .spawn(move || {
                let mut active: Option<((u16, u16), LiveDecoder)> = None;
                let mut hevc = match hevc_size
                    .map(|size| LiveDecoder::new_hevc(size, adapter))
                    .transpose()
                {
                    Ok(decoder) => {
                        let _ = ready.send(Ok(()));
                        decoder
                    }
                    Err(e) => {
                        let _ = ready.send(Err(e));
                        return;
                    }
                };
                while let Ok(request) = receiver.recv() {
                    let result = (|| {
                        if let Some(decoder) = &mut hevc {
                            let unit = remote_video_decode::hevc::HevcAnnexB::parse(
                                &request.data,
                                request.size,
                            )?;
                            return decoder.decode_hevc(&unit, request.present);
                        }
                        let unit = H264AccessUnit::parse(&request.data, request.size)?;
                        if active
                            .as_ref()
                            .is_none_or(|(size, _)| *size != request.size)
                        {
                            anyhow::ensure!(
                                unit.can_start_decoder(),
                                "Missing independent H.264 picture"
                            );
                            let decoder = LiveDecoder::new(request.size, adapter)
                                .context("Starting DXVA on the display adapter")?;
                            active = Some((request.size, decoder));
                        } else if request.reset {
                            active.as_mut().context("Missing live decoder")?.1.reset()?;
                        }
                        active
                            .as_mut()
                            .context("Missing live decoder")?
                            .1
                            .decode(&unit)
                            .map(|p| p.map_or(LiveFrame::Buffered, LiveFrame::Picture))
                            .context("Decoding H.264 to a shared texture")
                    })();
                    if request.reply.send(result).is_err() {
                        break;
                    }
                }
            })?;
        startup.recv().context("Starting video worker")??;
        Ok(Self {
            requests: sender,
            buffered: 0,
        })
    }

    pub fn supports(rects: &[DecodedRect], size: (u16, u16)) -> bool {
        matches!(rects, [DecodedRect {rect, payload:RectPayload::H264 { flags:0, context_id:0, data, .. }}]
            if *rect == Rect::new(0,0,size.0,size.1) && !data.is_empty())
    }

    pub async fn decode(&mut self, update: &DecodedRect) -> Result<Option<FrameImage>> {
        let RectPayload::H264 { data, reset, .. } = &update.payload else {
            anyhow::bail!("Expected H.264")
        };
        self.submit(update.rect, data.clone(), *reset, true).await
    }

    pub async fn hevc(
        &mut self,
        size: (u16, u16),
        data: Vec<u8>,
        present: bool,
    ) -> Result<Option<FrameImage>> {
        self.submit(Rect::new(0, 0, size.0, size.1), data, false, present)
            .await
    }

    async fn submit(
        &mut self,
        rect: Rect,
        data: Vec<u8>,
        reset: bool,
        present: bool,
    ) -> Result<Option<FrameImage>> {
        let (reply, completed) = oneshot::channel();
        self.requests
            .try_send(Request {
                size: (rect.width, rect.height),
                data,
                reset,
                present,
                reply,
            })
            .map_err(|_| anyhow::anyhow!("Live decoder worker unavailable"))?;
        let picture = completed.await.context("Live decoder stopped")??;
        if reset {
            self.buffered = 0;
        }
        let picture = match picture {
            LiveFrame::Buffered => {
                self.buffered += 1;
                anyhow::ensure!(self.buffered <= 16, "DXVA buffered more than 16 pictures");
                return Ok(None);
            }
            LiveFrame::Reference => {
                self.buffered = 0;
                return Ok(None);
            }
            LiveFrame::Picture(picture) => picture,
        };
        self.buffered = 0;
        Ok(Some(FrameImage {
            gpu: true,
            width: rect.width,
            height: rect.height,
            tiles: vec![ImageTile {
                geometry: remote_video_render::SurfaceTile {
                    visible: rect,
                    source: rect,
                },
                image: Arc::new(RenderImage::from_windows_texture(Arc::new(Picture(
                    picture,
                )))),
            }],
        }))
    }
}
