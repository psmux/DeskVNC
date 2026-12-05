use std::process::Command;

/// Run `git <args>` in the workspace and return trimmed stdout, or None.
pub fn git(args: &[&str]) -> Option<String> {
    let manifest = std::env::var("CARGO_MANIFEST_DIR").ok()?;
    let out = Command::new("git")
        .args(args)
        .current_dir(manifest)
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let s = String::from_utf8_lossy(&out.stdout).trim().to_string();
    (!s.is_empty()).then_some(s)
}

/// "clean" / "dirty", or None when git could not tell us.
///
/// Deliberately not routed through `git()`: that treats empty output as
/// failure, and `git status --porcelain` prints nothing precisely when the
/// tree is CLEAN. Every clean checkout, which is to say every release build,
/// therefore stamped "unknown" and the About dialog could not tell a pristine
/// build from an unknowable one.
pub fn git_dirty() -> Option<String> {
    let manifest = std::env::var("CARGO_MANIFEST_DIR").ok()?;
    let out = Command::new("git")
        .args(["status", "--porcelain"])
        .current_dir(manifest)
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let clean = out.stdout.iter().all(|b| b.is_ascii_whitespace());
    Some(if clean { "clean" } else { "dirty" }.to_string())
}

fn stamp(key: &str, value: Option<String>) {
    println!(
        "cargo:rustc-env={key}={}",
        value.unwrap_or_else(|| "unknown".into())
    );
}

pub fn stamp_git_provenance() {
    // Re-stamp whenever the checked-out commit or the index changes, so the
    // hash and the dirty flag can never go stale in an incremental build.
    if let Some(git_dir) = git(&["rev-parse", "--absolute-git-dir"]) {
        println!("cargo:rerun-if-changed={git_dir}/HEAD");
        println!("cargo:rerun-if-changed={git_dir}/index");
    }

    stamp("DESKVNC_GIT_HASH", git(&["rev-parse", "HEAD"]));
    stamp(
        "DESKVNC_GIT_HASH_SHORT",
        git(&["rev-parse", "--short=9", "HEAD"]),
    );
    // The single most useful fingerprint: nearest tag, commits since it,
    // short hash, and a -dirty suffix when the tree had local edits.
    stamp(
        "DESKVNC_GIT_DESCRIBE",
        // `--abbrev=9` matches the `--short=9` hash above. Left at git's default
        // (7 on this repo), an untagged commit's describe carried a 7 char hash
        // that the about test could not find inside the 9 char one, so the
        // check only ever passed on a tagged release commit.
        git(&["describe", "--tags", "--always", "--dirty", "--abbrev=9"]),
    );
    stamp(
        "DESKVNC_GIT_BRANCH",
        git(&["rev-parse", "--abbrev-ref", "HEAD"]),
    );
    stamp(
        "DESKVNC_GIT_COMMIT_DATE",
        git(&["log", "-1", "--format=%cd", "--date=format:%Y-%m-%d"]),
    );
    stamp("DESKVNC_GIT_DIRTY", git_dirty());
    stamp(
        "DESKVNC_RUSTC_VERSION",
        std::env::var("RUSTC")
            .ok()
            .and_then(|rustc| Command::new(rustc).arg("-V").output().ok())
            .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string()),
    );
    stamp("DESKVNC_BUILD_PROFILE", std::env::var("PROFILE").ok());
}
