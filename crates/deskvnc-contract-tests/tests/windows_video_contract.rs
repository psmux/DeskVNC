use remote_video_windows::{measure, DecodePath};

#[test]
#[ignore = "requires a Windows DXVA H.264 decoder"]
fn dxva_moving_window_restores_background_in_picture_order() {
    use crate::h264_fixture::{assert_window_position, moving_window, MOVING_SIZE};
    use remote_video_decode::H264AccessUnit;
    use remote_video_windows::LiveDecoder;
    let size = MOVING_SIZE;
    let mut decoder = LiveDecoder::new(size, 0).unwrap();
    let mut outputs = 0;
    for data in moving_window() {
        let unit = H264AccessUnit::parse(data, size).unwrap();
        if let Some(frame) = decoder.decode(&unit).unwrap() {
            assert_window_position(&frame.read_bgra().unwrap(), outputs);
            outputs += 1;
        }
    }
    assert!(outputs > 1, "expected motion on the GPU");
}

#[test]
fn empty_recording_is_rejected_before_hardware_initialization() {
    let error = measure(&[], u32::MAX, DecodePath::Dxgi).unwrap_err();
    assert!(error.to_string().contains("Expected a recording"));
}

#[test]
#[ignore = "requires a Windows D3D11 adapter with H.264 DXVA and NV12 video processing"]
fn dxgi_path_keeps_decoded_pixels_on_the_device() {
    let adapter = std::env::var("DESKVNC_VIDEO_ADAPTER").map_or(0, |value| {
        value.parse().expect("numeric DXGI adapter index")
    });
    // Synthetic FFmpeg testsrc2, 128x96, 12 frames, H.264 with no B-frames.
    let recording = include_bytes!("fixtures/h264-128x96.mp4");
    let cpu = measure(recording, adapter, DecodePath::Cpu).unwrap();
    let dxgi = measure(recording, adapter, DecodePath::Dxgi).unwrap();
    assert_eq!(cpu.adapter, dxgi.adapter);
    assert_eq!(cpu.size, (128, 96));
    assert_eq!(dxgi.size, cpu.size);
    assert_eq!(cpu.frames, 12);
    assert_eq!(dxgi.frames, cpu.frames);
    assert_eq!(dxgi.gpu_conversions, dxgi.frames);
    assert_eq!(dxgi.readbacks, 0);
    assert_eq!(dxgi.uploads, 0);
    assert_eq!(dxgi.upload_bytes, 0);
    assert_eq!(cpu.uploads, cpu.frames);
    assert_eq!(cpu.upload_bytes, 12 * 128 * 96 * 3 / 2);
}

#[test]
#[ignore = "requires a Windows DXVA H.264 decoder"]
fn live_annex_b_pictures_are_published_immediately_and_keep_their_own_pixels() {
    use remote_video_decode::H264AccessUnit;
    use remote_video_windows::LiveDecoder;
    let size = (128, 96);
    let stream = include_bytes!("fixtures/h264-red-blue-128x96.264");
    let (idr, delta) = stream.split_at(707);
    let mut decoder = LiveDecoder::new(size, 0).unwrap();
    let first = decoder
        .decode(&H264AccessUnit::parse(idr, size).unwrap())
        .unwrap()
        .expect("first IDR without another packet");
    let second = decoder
        .decode(&H264AccessUnit::parse(delta, size).unwrap())
        .unwrap()
        .expect("dependent picture");
    decoder.reset().unwrap();
    assert!(decoder
        .decode(&H264AccessUnit::parse(delta, size).unwrap())
        .is_err());
    assert!(decoder
        .decode(&H264AccessUnit::parse(idr, size).unwrap())
        .unwrap()
        .is_some());
    drop(decoder);
    assert_ne!(first.shared_handle(), second.shared_handle());
    for (frame, red) in [(first, true), (second, false)] {
        assert_eq!(frame.size(), (128, 96));
        let bgra = frame.read_bgra().unwrap();
        assert_eq!(bgra.len(), 128 * 96 * 4);
        for p in bgra.as_chunks::<4>().0 {
            assert!(if red {
                p[2] > 200 && p[0] < 35
            } else {
                p[0] > 200 && p[2] < 35
            });
            assert_eq!(p[3], 255);
        }
    }
}

#[test]
#[ignore = "requires Windows DXVA and a DirectX GPUI compositor"]
fn live_texture_paints_in_a_hidden_gpui_scene_without_readback() {
    use gpui::{canvas, prelude::*, App, Application, Context, RenderImage, Window, WindowOptions};
    use remote_video_decode::H264AccessUnit;
    use remote_video_windows::{GpuPicture, LiveDecoder};
    use std::{
        cell::Cell,
        rc::Rc,
        sync::{
            atomic::{AtomicUsize, Ordering},
            Arc,
        },
    };

    struct Surface(GpuPicture, Arc<AtomicUsize>);
    impl gpui::WindowsSharedImage for Surface {
        fn dimensions(&self) -> (u32, u32) {
            self.0.size()
        }
        fn shared_handle(&self) -> isize {
            self.0.shared_handle()
        }
        fn read_bgra(&self) -> gpui::Result<Vec<u8>> {
            self.1.fetch_add(1, Ordering::Relaxed);
            self.0.read_bgra()
        }
    }

    struct Scene(Arc<RenderImage>, Rc<Cell<bool>>);
    impl Render for Scene {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            let image = self.0.clone();
            let painted = self.1.clone();
            canvas(
                |_, _, _| (),
                move |bounds, (), window, _| {
                    painted.set(
                        window
                            .paint_image(bounds, Default::default(), image.clone(), 0, false)
                            .is_ok(),
                    );
                },
            )
            .size_full()
        }
    }

    let reads = Arc::new(AtomicUsize::new(0));
    let image = Rc::new(std::cell::OnceCell::new());
    let saved = image.clone();
    let source_reads = reads.clone();
    let painted = Rc::new(Cell::new(false));
    let ready = painted.clone();
    Application::new().run(move |cx: &mut App| {
        let options = WindowOptions {
            show: false,
            focus: false,
            ..Default::default()
        };
        if let Ok(handle) = cx.open_window(options, |window, cx| {
            let luid = window.windows_adapter_luid().expect("DirectX compositor");
            let frame = std::thread::spawn(move || {
                let adapter = LiveDecoder::adapter_index(luid).unwrap();
                let size = (128, 96);
                let idr = &include_bytes!("fixtures/h264-red-blue-128x96.264")[..707];
                LiveDecoder::new(size, adapter)
                    .unwrap()
                    .decode(&H264AccessUnit::parse(idr, size).unwrap())
                    .unwrap()
                    .unwrap()
            })
            .join()
            .unwrap();
            let rendered = Arc::new(RenderImage::from_windows_texture(Arc::new(Surface(
                frame,
                source_reads,
            ))));
            saved.set(rendered.clone()).unwrap();
            cx.new(|_| Scene(rendered, ready))
        }) {
            cx.update_window(handle.into(), |_, window, cx| window.draw(cx).clear())
                .unwrap();
        }
        cx.quit();
    });
    let image = image.get().expect("hidden window image");
    assert!(painted.get());
    assert_eq!(
        reads.load(Ordering::Relaxed),
        0,
        "the compositor must import the GPU texture"
    );
    let bytes = image.as_bytes(0).expect("explicit screenshot readback");
    assert!(bytes[2] > 200 && bytes[0] < 35);
    assert!(image.as_bytes(0).is_some());
    assert_eq!(reads.load(Ordering::Relaxed), 1);
}

#[test]
#[ignore = "requires Windows HEVC Main DXVA and a physical D3D11 adapter"]
fn hardware_hevc_main_presents_shared_textures_through_a_burst() {
    use remote_video_decode::hevc::HevcAnnexB;
    use remote_video_windows::{LiveDecoder, LiveFrame};
    let size = (1280, 720);
    let mut decoder = LiveDecoder::new_hevc(size, 0).unwrap();
    let mut pictures = 0;
    let mut references = 0;
    for (i, data) in crate::gamestream_contract::hevc_pictures()
        .into_iter()
        .enumerate()
    {
        let present = i % 2 == 0;
        match decoder
            .decode_hevc(&HevcAnnexB::parse(data, size).unwrap(), present)
            .unwrap()
        {
            LiveFrame::Buffered => {}
            LiveFrame::Reference => {
                assert!(!present);
                references += 1;
            }
            LiveFrame::Picture(frame) => {
                assert!(present);
                assert_ne!(frame.shared_handle(), 0);
                assert!(frame
                    .read_bgra()
                    .unwrap()
                    .chunks_exact(4)
                    .all(|p| p[2] > 180 && p[1] < 40 && p[0] < 40));
                pictures += 1;
            }
        }
    }
    assert!(pictures > 0 && references > 0);
}
