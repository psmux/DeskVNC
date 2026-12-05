use remote_video_windows::{measure, DecodePath};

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
