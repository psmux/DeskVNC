fn main() {
    println!("cargo:rerun-if-changed=native");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("macos") {
        cc::Build::new()
            .files(["native/eld.c", "native/output.c"])
            .compile("desk_audio");
        println!("cargo:rustc-link-lib=framework=AudioToolbox");
    }
}
