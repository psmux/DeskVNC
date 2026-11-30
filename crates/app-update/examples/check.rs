//! Ask GitHub for the releases the way the app does, and print what an update
//! check would decide. For trying the check on a machine by hand:
//!
//!     cargo run -p app-update --example check -- 0.36.9

#[tokio::main(flavor = "current_thread")]
async fn main() {
    let current = std::env::args()
        .nth(1)
        .unwrap_or_else(|| env!("CARGO_PKG_VERSION").into());
    let gh = app_update::github::GitHub::new(&format!("DeskVNCViewer/{current}")).expect("client");
    match gh.releases(None).await {
        Ok(cache) => {
            println!("{} releases, etag {:?}", cache.releases.len(), cache.etag);
            match app_update::release::latest_stable(&cache.releases) {
                Some(r) => {
                    let v = r.version().unwrap_or_default();
                    println!(
                        "latest stable {v}: newer than {current}: {}",
                        app_update::version::is_newer(&v, &current)
                    );
                    println!("notes {}", r.html_url);
                    println!(
                        "installer {:?}",
                        app_update::release::windows_installer(r, std::env::consts::ARCH)
                            .map(|a| &a.name)
                    );
                }
                None => println!("no stable release"),
            }
            match gh.releases(Some(&cache)).await {
                Ok(again) => println!(
                    "second check, with the etag: {} releases",
                    again.releases.len()
                ),
                Err(e) => println!("second check failed: {e}"),
            }
        }
        Err(e) => println!("check failed: {e}"),
    }
}
