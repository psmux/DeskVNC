use std::sync::Arc;

use gpui::{px, Bounds, ContentMask, Pixels, RenderImage, Window};
use image::{Frame, ImageBuffer};
use remote_core::{DecodedRect, Rect, RectPayload};
use remote_input::Viewport;
use remote_video_render::{Framebuffer, SurfaceTile};

// GPUI 0.2 has no portable per-window texture limit API. Keep each upload
// within the common desktop texture budget and tile larger framebuffers.
const MAX_TEXTURE_SIDE: u16 = 4096;
const WIDE_DESKTOP_TILE_SIDE: u16 = 1024;

#[derive(PartialEq, Eq)]
pub(crate) struct ImageTile {
    pub geometry: SurfaceTile,
    pub image: Arc<RenderImage>,
}

#[derive(PartialEq, Eq)]
pub(crate) struct FrameImage {
    pub gpu: bool,
    pub width: u16,
    pub height: u16,
    pub tiles: Vec<ImageTile>,
    #[cfg(target_os = "macos")]
    surface: Option<remote_video_render::stream::Surface>,
}

impl FrameImage {
    pub fn from_picture(
        width: u16,
        height: u16,
        picture: remote_video_render::stream::Picture,
    ) -> Self {
        use remote_video_render::stream::Picture;
        match picture {
            #[cfg(target_os = "macos")]
            Picture::Surface(surface) => Self {
                gpu: true,
                width,
                height,
                tiles: Vec::new(),
                surface: Some(surface),
            },
            Picture::Rgba(mut rgba) => {
                for pixel in rgba.as_chunks_mut::<4>().0 {
                    pixel.swap(0, 2);
                }
                let buffer = ImageBuffer::from_raw(width.into(), height.into(), rgba)
                    .expect("decoder output geometry");
                let rect = Rect::new(0, 0, width, height);
                Self {
                    gpu: false,
                    width,
                    height,
                    tiles: vec![ImageTile {
                        geometry: SurfaceTile {
                            visible: rect,
                            source: rect,
                        },
                        image: Arc::new(RenderImage::new([Frame::new(buffer)])),
                    }],
                    #[cfg(target_os = "macos")]
                    surface: None,
                }
            }
        }
    }

    pub fn from_framebuffer(
        framebuffer: &Framebuffer,
        previous: Option<&Self>,
        damage: Rect,
        media_rects: Option<&[DecodedRect]>,
    ) -> (Self, usize) {
        let (width, height) = (framebuffer.width(), framebuffer.height());
        let edge = if width.max(height) <= MAX_TEXTURE_SIDE {
            MAX_TEXTURE_SIDE
        } else {
            WIDE_DESKTOP_TILE_SIDE
        };
        let previous = previous.filter(|frame| frame.width == width && frame.height == height);
        let mut copied = 0;
        let strip = (height / 4).next_multiple_of(16);
        let strips = media_rects.filter(|rects| {
            width <= MAX_TEXTURE_SIDE
                && strip >= 4
                && !rects.is_empty()
                && rects.iter().all(|r| {
                    r.rect.x == 0
                        && r.rect.width == width
                        && r.rect.y < height
                        && r.rect.y.is_multiple_of(strip)
                        && r.rect.height == strip.min(height - r.rect.y)
                        && matches!(r.payload, RectPayload::Rgba(_))
                })
        });
        let layout = if strips.is_some() {
            framebuffer.strip_tiles(strip)
        } else {
            framebuffer.surface_tiles(edge)
        };
        let tiles = layout
            .into_iter()
            .enumerate()
            .map(|(index, geometry)| {
                if let Some(tile) =
                    previous
                        .and_then(|frame| frame.tiles.get(index))
                        .filter(|tile| {
                            damage.area() != 0
                                && tile.geometry == geometry
                                && strips.map_or_else(
                                    || geometry.source.intersect(&damage).is_empty(),
                                    |rects| {
                                        rects
                                            .iter()
                                            .all(|r| geometry.source.intersect(&r.rect).is_empty())
                                    },
                                )
                        })
                {
                    return ImageTile {
                        geometry,
                        image: tile.image.clone(),
                    };
                }
                let source = geometry.source;
                let pixels = framebuffer.copy_bgra(source).expect("bounded surface tile");
                copied += pixels.len();
                let buffer = ImageBuffer::from_raw(
                    u32::from(source.width),
                    u32::from(source.height),
                    pixels,
                )
                .expect("matching surface geometry");
                ImageTile {
                    geometry,
                    image: Arc::new(RenderImage::new([Frame::new(buffer)])),
                }
            })
            .collect();
        (
            Self {
                gpu: false,
                width,
                height,
                tiles,
                #[cfg(target_os = "macos")]
                surface: None,
            },
            copied,
        )
    }

    pub fn drop_images(&self, window: &mut Window) {
        self.drop_replaced(None, window);
    }

    pub fn drop_replaced(&self, current: Option<&Self>, window: &mut Window) {
        for (index, tile) in self.tiles.iter().enumerate() {
            if current
                .and_then(|frame| frame.tiles.get(index))
                .is_none_or(|next| next.image != tile.image)
            {
                let _ = window.drop_image(tile.image.clone());
            }
        }
    }

    pub fn rgba(&self) -> anyhow::Result<Vec<u8>> {
        #[cfg(target_os = "macos")]
        if let Some(surface) = &self.surface {
            return Ok(surface.rgba()?);
        }
        let stride = usize::from(self.width) * 4;
        let mut pixels = vec![0; stride * usize::from(self.height)];
        for tile in &self.tiles {
            let SurfaceTile { visible, source } = tile.geometry;
            let src_stride = usize::from(source.width) * 4;
            let data = tile
                .image
                .as_bytes(0)
                .ok_or_else(|| anyhow::anyhow!("No image is available"))?;
            let src_x = usize::from(visible.x - source.x) * 4;
            let dst_x = usize::from(visible.x) * 4;
            let count = usize::from(visible.width) * 4;
            for y in visible.y..visible.y + visible.height {
                let src = usize::from(y - source.y) * src_stride + src_x;
                let dst = usize::from(y) * stride + dst_x;
                pixels[dst..dst + count].copy_from_slice(&data[src..src + count]);
            }
        }
        for pixel in pixels.as_chunks_mut::<4>().0 {
            pixel.swap(0, 2);
        }
        Ok(pixels)
    }

    pub fn paint(&self, viewport: Viewport, pane: Bounds<Pixels>, window: &mut Window) -> bool {
        let clip_bounds = pane.intersect(&image_bounds(viewport.bounds()));
        #[cfg(target_os = "macos")]
        if let Some(surface) = &self.surface {
            let bounds = image_bounds(viewport.remote_rect((0., 0.), (self.width, self.height)));
            window.with_content_mask(
                Some(ContentMask {
                    bounds: clip_bounds,
                }),
                |window| window.paint_surface(bounds, surface.pixel_buffer()),
            );
            return true;
        }
        let mut painted = false;
        for tile in &self.tiles {
            let bounds_for = |rect: Rect| {
                image_bounds(viewport.remote_rect(
                    (f32::from(rect.x), f32::from(rect.y)),
                    (rect.width, rect.height),
                ))
            };
            let visible = bounds_for(tile.geometry.visible);
            if !visible.intersects(&clip_bounds) {
                continue;
            }
            window.with_content_mask(
                Some(ContentMask {
                    bounds: clip_bounds.intersect(&visible),
                }),
                |window| {
                    painted |= window
                        .paint_image(
                            bounds_for(tile.geometry.source),
                            Default::default(),
                            tile.image.clone(),
                            0,
                            false,
                        )
                        .is_ok();
                },
            );
        }
        painted
    }
}

fn image_bounds(((x, y), (width, height)): ((f32, f32), (f32, f32))) -> Bounds<Pixels> {
    Bounds::new(gpui::point(px(x), px(y)), gpui::size(px(width), px(height)))
}
