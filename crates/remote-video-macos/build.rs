fn main() {
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("macos") {
        println!("cargo:rerun-if-changed=src/video.m");
        cc::Build::new()
            .file("src/video.m")
            .flag("-fobjc-arc")
            .compile("desktop_vt");
        for framework in [
            "VideoToolbox",
            "CoreMedia",
            "CoreVideo",
            "Foundation",
            "CoreImage",
            "CoreGraphics",
        ] {
            println!("cargo:rustc-link-lib=framework={framework}");
        }
    }
}
