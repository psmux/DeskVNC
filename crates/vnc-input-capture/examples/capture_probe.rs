//! Start the native keyboard capture on its own and print every key it
//! swallows, for checking pass-through without the application around it.
//!
//! ```sh
//! cargo run -p vnc-input-capture --example capture_probe -- 20
//! ```
//!
//! On a Mac nothing is swallowed while another application is in front, and a
//! program run from a terminal never is, so that run shows that other
//! applications keep their shortcuts. Add `front` at the end to have the probe
//! bring itself to the front first and see them captured:
//!
//! ```sh
//! cargo run -p vnc-input-capture --example capture_probe -- 20 0 front
//! ```
//!
//! The argument is how many seconds to hold the grab (default 15).
//! Ctrl+Alt+Shift+Esc is never swallowed, and the grab ends by itself.

fn main() {
    // On Windows the backend runs its hook in a copy of this executable, so a
    // copy started as the helper must become the helper and nothing else.
    if let Some(code) = vnc_input_capture::run_helper_if_requested() {
        std::process::exit(code);
    }
    let secs: u64 = std::env::args()
        .nth(1)
        .and_then(|s| s.parse().ok())
        .unwrap_or(15);
    let cycles: u32 = std::env::args()
        .nth(2)
        .and_then(|s| s.parse().ok())
        .unwrap_or(0);
    #[cfg(target_os = "macos")]
    if std::env::args().nth(3).as_deref() == Some("front") {
        come_to_front();
    }
    let (tx, rx) = crossbeam_channel::unbounded();
    let mut capture = vnc_input_capture::create(tx).expect("backend");
    // Optionally arm and release a few times first, the way a window losing
    // and regaining focus does, so a grab that only works on its first
    // installation shows up here.
    for _ in 0..cycles {
        capture.start().expect("start");
        capture.stop();
    }
    capture.start().expect("start");
    println!(
        "capture {:?} for {secs}s after {cycles} stop/start cycles",
        capture.status()
    );
    let until = std::time::Instant::now() + std::time::Duration::from_secs(secs);
    while std::time::Instant::now() < until {
        if let Ok(k) = rx.recv_timeout(std::time::Duration::from_millis(100)) {
            println!(
                "swallowed {} scancode 0x{:02x} keysym 0x{:04x}",
                if k.down { "down" } else { "up  " },
                k.scancode,
                k.keysym
            );
        }
    }
    capture.stop();
    println!("released");
}

/// Become an application with a Dock icon and go to the front.
#[cfg(target_os = "macos")]
fn come_to_front() {
    #[repr(C)]
    struct Psn {
        high: u32,
        low: u32,
    }
    #[link(name = "ApplicationServices", kind = "framework")]
    extern "C" {
        fn TransformProcessType(psn: *const Psn, kind: u32) -> i32;
        fn SetFrontProcess(psn: *const Psn) -> i16;
    }
    // kCurrentProcess
    let me = Psn { high: 0, low: 2 };
    // SAFETY: both calls only read the serial number passed to them.
    let status = unsafe {
        // kProcessTransformToForegroundApplication
        let turned = TransformProcessType(&me, 1);
        std::thread::sleep(std::time::Duration::from_millis(500));
        (turned, SetFrontProcess(&me))
    };
    std::thread::sleep(std::time::Duration::from_millis(500));
    println!("came to the front: {status:?}");
}
