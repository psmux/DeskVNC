use std::{
    sync::{mpsc, Arc},
    thread,
};

use anyhow::{Context, Result};
use gpui::RenderImage;
use remote_core::{DecodedRect, Rect, RectPayload};
use remote_video_decode::H264AccessUnit;
use remote_video_windows::{GpuPicture, LiveDecoder};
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
    reply: oneshot::Sender<Result<Option<GpuPicture>>>,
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
        let (sender, receiver) = mpsc::sync_channel::<Request>(1);
        thread::Builder::new()
            .name("deskvnc-live-dxva".into())
            .spawn(move || {
                let mut active: Option<((u16, u16), LiveDecoder)> = None;
                while let Ok(request) = receiver.recv() {
                    let result = (|| {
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
                            .context("Decoding H.264 to a shared texture")
                    })();
                    if request.reply.send(result).is_err() {
                        break;
                    }
                }
            })?;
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
        let rect = update.rect;
        let (reply, completed) = oneshot::channel();
        self.requests
            .try_send(Request {
                size: (rect.width, rect.height),
                data: data.clone(),
                reset: *reset,
                reply,
            })
            .map_err(|_| anyhow::anyhow!("Live decoder worker unavailable"))?;
        let picture = completed.await.context("Live decoder stopped")??;
        if *reset {
            self.buffered = 0;
        }
        let Some(picture) = picture else {
            // Permit decoder startup buffering, but a transform that accepts
            // more than a full AVC picture buffer without output has stalled.
            self.buffered += 1;
            anyhow::ensure!(self.buffered <= 16, "DXVA buffered more than 16 pictures");
            return Ok(None);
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
