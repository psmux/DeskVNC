fn main() {
    println!("cargo:rerun-if-changed=native");
    match std::env::var("CARGO_CFG_TARGET_OS").as_deref() {
        Ok("macos") => {
            cc::Build::new()
                .file("native/videotoolbox.c")
                .compile("desk_hevc");
            for name in [
                "CoreFoundation",
                "CoreMedia",
                "CoreVideo",
                "VideoToolbox",
                "Accelerate",
            ] {
                println!("cargo:rustc-link-lib=framework={name}");
            }
        }
        Ok("windows") => {
            cc::Build::new().file("native/nvdec.c").compile("desk_hevc");
        }
        _ => {}
    }
}
