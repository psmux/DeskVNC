#[cfg(windows)]
fn main() -> anyhow::Result<()> {
    use remote_video_windows::{measure, DecodePath, MAX_RECORDING_BYTES};
    use std::{fs::File, io::Read};

    let mut args = std::env::args_os().skip(1);
    let path = args.next().ok_or_else(|| {
        anyhow::anyhow!("Usage: h264_probe RECORDING.mp4 [ADAPTER_INDEX] [both|cpu|dxgi] [RUNS]")
    })?;
    let adapter = args
        .next()
        .map(|arg| arg.to_string_lossy().parse::<u32>())
        .transpose()?
        .unwrap_or(0);
    let mode = args.next();
    let paths = match mode.as_deref().and_then(std::ffi::OsStr::to_str) {
        Some("cpu") => &[DecodePath::Cpu][..],
        Some("dxgi") => &[DecodePath::Dxgi][..],
        Some("both") | None => &[DecodePath::Cpu, DecodePath::Dxgi][..],
        Some(_) => anyhow::bail!("Expected both, cpu, or dxgi"),
    };
    let repetitions = args
        .next()
        .map(|arg| arg.to_string_lossy().parse::<usize>())
        .transpose()?
        .unwrap_or(1);
    anyhow::ensure!((1..=20).contains(&repetitions), "Choose 1 through 20 runs");
    anyhow::ensure!(args.next().is_none(), "Too many arguments");
    let file = File::open(path)?;
    anyhow::ensure!(file.metadata()?.is_file(), "Expected an ordinary MP4 file");
    let mut recording = Vec::new();
    file.take((MAX_RECORDING_BYTES + 1) as u64)
        .read_to_end(&mut recording)?;

    println!("run,path,adapter,frames,width,height,elapsed_ms,frames_per_second,first_ms,warm_frames,warm_fps,p95_ms,p99_ms,uploads,upload_bytes,readbacks,gpu_conversions");
    for round in 0..repetitions {
        for index in 0..paths.len() {
            let path = paths[if round % 2 == 0 {
                index
            } else {
                paths.len() - 1 - index
            }];
            let run = measure(&recording, adapter, path)?;
            let ms = |d: std::time::Duration| d.as_secs_f64() * 1000.;
            println!(
                "{},{path:?},\"{}\",{},{},{},{:.3},{:.2},{:.3},{},{:.2},{:.3},{:.3},{},{},{},{}",
                round + 1,
                run.adapter.replace('"', "\"\""),
                run.frames,
                run.size.0,
                run.size.1,
                ms(run.elapsed),
                run.frames as f64 / run.elapsed.as_secs_f64(),
                ms(run.first_frame),
                run.warm_frames,
                run.warm_frames as f64 / run.warm_elapsed.as_secs_f64(),
                ms(run.p95),
                ms(run.p99),
                run.uploads,
                run.upload_bytes,
                run.readbacks,
                run.gpu_conversions,
            );
        }
    }
    Ok(())
}

#[cfg(not(windows))]
fn main() {
    eprintln!("The Media Foundation probe requires Windows.");
    std::process::exit(1);
}
