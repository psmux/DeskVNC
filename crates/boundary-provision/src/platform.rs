//! Platform adapters contain installation and process paths only.
//! Account provisioning never depends on a particular operating system.
use crate::{Provider, process};
use anyhow::{Context, Result, bail, ensure};
use std::{
    path::{Path, PathBuf},
    time::Duration,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Platform {
    MacOS,
    Windows,
    Linux,
}
impl Platform {
    pub fn current() -> Result<Self> {
        match std::env::consts::OS {
            "macos" => Ok(Self::MacOS),
            "windows" => Ok(Self::Windows),
            "linux" => Ok(Self::Linux),
            _ => bail!("This operating system has no provider installer"),
        }
    }
}
pub fn data_dir() -> Result<PathBuf> {
    let home = || {
        std::env::var_os("HOME")
            .map(PathBuf::from)
            .context("Cannot locate the user data directory")
    };
    Ok(match Platform::current()? {
        // The copy at the sign in screen runs with root's home and is given
        // the person's.
        Platform::MacOS => mac_data_dir(
            &boundary_session::owned::person_home()
                .context("Cannot locate the user data directory")?
                .join("Library/Application Support"),
            boundary_session::owned::is_root(),
        ),
        Platform::Windows => {
            PathBuf::from(std::env::var_os("LOCALAPPDATA").context("LOCALAPPDATA is unavailable")?)
                .join("Boundary")
        }
        Platform::Linux => std::env::var_os("XDG_DATA_HOME")
            .map(PathBuf::from)
            .map_or_else(|| home().map(|path| path.join(".local/share")), Ok)?
            .join("boundary"),
    })
}
/// The folder name the macOS data lives under.
const MAC_DATA: &str = "com.psmux.deskvnc.boundary";

/// The macOS data folder inside `support` (the person's Application
/// Support). Early builds used a folder named after another bundle id
/// ending in `.boundary`; the person's own process moves it here once. The
/// copy at the sign in screen runs as root and never moves anything in the
/// person's folder, so until the person's app has run it reads the old one.
fn mac_data_dir(support: &Path, root: bool) -> PathBuf {
    let current = support.join(MAC_DATA);
    if current.exists() {
        return current;
    }
    let Some(old) = legacy_mac_data_dir(support) else {
        return current;
    };
    if root {
        return old;
    }
    // If the move fails, keep using the old folder where it is.
    if std::fs::rename(&old, &current).is_ok() {
        current
    } else {
        old
    }
}

/// An early build's data folder: `com.<one name>.boundary`, a real folder.
fn legacy_mac_data_dir(support: &Path) -> Option<PathBuf> {
    let mut found: Vec<PathBuf> = std::fs::read_dir(support)
        .ok()?
        .flatten()
        .filter(|entry| {
            let name = entry.file_name();
            let Some(name) = name.to_str() else {
                return false;
            };
            let parts: Vec<&str> = name.split('.').collect();
            name != MAC_DATA
                && parts.len() == 3
                && parts[0] == "com"
                && parts[2] == "boundary"
                && !parts[1].is_empty()
                && entry.file_type().is_ok_and(|kind| kind.is_dir())
        })
        .map(|entry| entry.path())
        .collect();
    found.sort();
    (found.len() == 1).then(|| found.remove(0))
}

/// What to call this computer when a helper saves it.
pub fn computer_name() -> String {
    boundary_session::nearby::computer_name()
}
/// Claim this computer's unattended listener for this process.
///
/// DeskVNC and DeskVNC Support share one identity, so only one of them may
/// listen as it. `Ok(None)` means another app on this computer is listening
/// now. The claim lasts as long as the returned file is held, and ends with
/// the process however it ends.
pub fn claim_unattended() -> Result<Option<std::fs::File>> {
    let file = unattended_lock(&data_dir()?)?;
    match file.try_lock() {
        Ok(()) => Ok(Some(file)),
        Err(std::fs::TryLockError::WouldBlock) => Ok(None),
        Err(std::fs::TryLockError::Error(error)) => {
            Err(error).context("Cannot take the unattended access lock")
        }
    }
}

/// Whether anybody holds the claim [`claim_unattended`] takes, in the data
/// folder `dir`. For the Windows service, which runs as SYSTEM with
/// another folder of its own: it opens the lock exactly as the claim does
/// and lets go of it at once.
pub fn unattended_held(dir: &Path) -> Result<bool> {
    let file = unattended_lock(dir)?;
    match file.try_lock() {
        Ok(()) => {
            let _ = file.unlock();
            Ok(false)
        }
        Err(std::fs::TryLockError::WouldBlock) => Ok(true),
        Err(std::fs::TryLockError::Error(error)) => {
            Err(error).context("Cannot look at the unattended access lock")
        }
    }
}

fn unattended_lock(dir: &Path) -> Result<std::fs::File> {
    // On macOS the copy at the login window runs as root in the person's
    // folder, and on Windows as SYSTEM, so it makes nothing there and never follows a link to the
    // lock. A lock needs no writing, so one an older version made as root
    // opens too.
    boundary_session::owned::Folder::create(dir)
        .and_then(|folder| folder.lock("unattended.lock"))
        .context("Cannot open the unattended access lock")
}
pub fn candidates(platform: Platform, provider: Provider) -> Vec<PathBuf> {
    let paths: &[&str] = match (platform, provider) {
        (Platform::MacOS, Provider::Tailscale) => &[
            "/Applications/Tailscale.app/Contents/MacOS/Tailscale",
            "/opt/homebrew/bin/tailscale",
            "/usr/local/bin/tailscale",
        ],
        (Platform::MacOS, Provider::Cloudflare) => &[
            "/Applications/Cloudflare WARP.app/Contents/Resources/warp-cli",
            "/usr/local/bin/warp-cli",
        ],
        (Platform::Linux, Provider::Tailscale) => {
            &["/usr/bin/tailscale", "/usr/local/bin/tailscale"]
        }
        (Platform::Linux, Provider::Cloudflare) => {
            &["/usr/bin/warp-cli", "/usr/local/bin/warp-cli"]
        }
        (Platform::Windows, _) => &[],
    };
    if platform == Platform::Windows {
        let base = std::env::var_os("ProgramFiles")
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from(r"C:\Program Files"));
        return vec![base.join(match provider {
            Provider::Tailscale => r"Tailscale\tailscale.exe",
            Provider::Cloudflare => r"Cloudflare\Cloudflare WARP\warp-cli.exe",
        })];
    }
    paths.iter().map(PathBuf::from).collect()
}
pub fn client_path(provider: Provider) -> Option<PathBuf> {
    candidates(Platform::current().ok()?, provider)
        .into_iter()
        .find(|path| path.is_file())
}
pub async fn open_provider(provider: Provider) -> Result<()> {
    if Platform::current()? == Platform::MacOS {
        let app = match provider {
            Provider::Tailscale => "Tailscale",
            Provider::Cloudflare => "Cloudflare WARP",
        };
        process::output(
            Path::new("/usr/bin/open"),
            &["-a", app],
            Duration::from_secs(10),
        )
        .await?;
    }
    Ok(())
}
pub async fn install(provider: Provider) -> Result<()> {
    match Platform::current()? {
        Platform::MacOS => install_mac(provider).await,
        Platform::Windows => install_windows(provider).await,
        Platform::Linux => install_linux(provider).await,
    }
}
/// The Windows Firewall rule that lets helpers reach unattended access by
/// this computer's address, named after this copy of the app so two installs
/// never fight over one rule.
fn direct_rule() -> Result<(String, String)> {
    use std::hash::{Hash, Hasher};
    let executable = std::env::current_exe()?;
    let executable = executable
        .to_str()
        .context("Invalid application path")?
        .to_string();
    let mut hash = std::collections::hash_map::DefaultHasher::new();
    executable.hash(&mut hash);
    Ok((
        format!("Boundary-direct-{:016x}", hash.finish()),
        executable,
    ))
}

/// Whether Windows Firewall lets helpers in on the direct port: `None` off
/// Windows, where nothing needs doing, or when it cannot be told.
pub async fn direct_inbound_allowed() -> Option<bool> {
    if Platform::current().ok()? != Platform::Windows {
        return None;
    }
    let (rule, _) = direct_rule().ok()?;
    let script = format!(
        "if (Get-NetFirewallRule -Name {} -ErrorAction SilentlyContinue) {{ 'yes' }} else {{ 'no' }}",
        powershell_literal(&rule)
    );
    let output = process::output(
        Path::new("powershell.exe"),
        &[
            "-NoProfile",
            "-NonInteractive",
            "-EncodedCommand",
            &encoded_powershell(&script),
        ],
        Duration::from_secs(20),
    )
    .await
    .ok()?;
    Some(String::from_utf8_lossy(&output).trim() == "yes")
}

/// Let helpers reach this computer by address on Windows: allow this app in
/// on `port`, UDP and TCP, on every network profile, and remove the block
/// rules Windows made for this same program when its "allow access" prompt
/// was dismissed, since a block rule beats an allow rule. Asks for
/// administrator rights once. Who may come in is still decided by pairing or
/// the unattended password.
pub async fn allow_direct_inbound(port: u16) -> Result<()> {
    if Platform::current()? != Platform::Windows {
        return Ok(());
    }
    let (rule, executable) = direct_rule()?;
    let script = format!(
        r#"$ErrorActionPreference = 'Stop'
$name = {name}
$program = {program}
Get-NetFirewallApplicationFilter -Program $program -ErrorAction SilentlyContinue | Get-NetFirewallRule | Where-Object {{ $_.Action -eq 'Block' -and $_.Direction -eq 'Inbound' }} | Remove-NetFirewallRule
Get-NetFirewallRule -Name $name, "$name-tcp" -ErrorAction SilentlyContinue | Remove-NetFirewallRule
New-NetFirewallRule -Name $name -DisplayName 'DeskVNC unattended access by address (UDP)' -Group 'Boundary direct access' -Direction Inbound -Action Allow -Protocol UDP -LocalPort {port} -Program $program -Profile Any | Out-Null
New-NetFirewallRule -Name "$name-tcp" -DisplayName 'DeskVNC unattended access by address (TCP)' -Group 'Boundary direct access' -Direction Inbound -Action Allow -Protocol TCP -LocalPort {port} -Program $program -Profile Any | Out-Null
"#,
        name = powershell_literal(&rule),
        program = powershell_literal(&executable),
        port = port,
    );
    let argument = format!(
        "-NoProfile -NonInteractive -EncodedCommand {}",
        encoded_powershell(&script)
    );
    let script = format!(
        r#"$ErrorActionPreference = 'Stop'
$p = Start-Process -FilePath "$env:SystemRoot\System32\WindowsPowerShell\v1.0\powershell.exe" -ArgumentList {} -Verb RunAs -Wait -PassThru
if ($p.ExitCode -ne 0) {{ throw 'Firewall setup failed or was cancelled' }}
"#,
        powershell_literal(&argument)
    );
    process::output(
        Path::new("powershell.exe"),
        &[
            "-NoProfile",
            "-NonInteractive",
            "-EncodedCommand",
            &encoded_powershell(&script),
        ],
        Duration::from_secs(180),
    )
    .await?;
    Ok(())
}
pub async fn allow_private_inbound(provider: Provider, address: std::net::IpAddr) -> Result<()> {
    if Platform::current()? != Platform::Windows {
        return Ok(());
    }
    use std::hash::{Hash, Hasher};
    let executable = std::env::current_exe()?;
    let executable = executable.to_str().context("Invalid application path")?;
    let mut hash = std::collections::hash_map::DefaultHasher::new();
    executable.hash(&mut hash);
    let rule = format!("Boundary-private-{:016x}", hash.finish());
    let range = match provider {
        Provider::Tailscale => "100.64.0.0/10",
        Provider::Cloudflare => "100.96.0.0/12",
    };
    let script = format!(
        r#"$ErrorActionPreference = 'Stop'
$name = {}
$program = {}
$existing = Get-NetFirewallRule -Name $name -ErrorAction SilentlyContinue
if ($existing) {{
    $filter = $existing | Get-NetFirewallApplicationFilter
    if ($filter.Program -ne $program -or $existing.Group -ne 'Boundary private access') {{ throw 'Firewall rule ownership changed' }}
    $existing | Remove-NetFirewallRule
}}
New-NetFirewallRule -Name $name -DisplayName 'Boundary private support' -Group 'Boundary private access' -Direction Inbound -Action Allow -Protocol UDP -Program $program -LocalAddress {} -RemoteAddress {} -Profile Any | Out-Null
"#,
        powershell_literal(&rule),
        powershell_literal(executable),
        powershell_literal(&address.to_string()),
        powershell_literal(range)
    );
    let argument = format!(
        "-NoProfile -NonInteractive -EncodedCommand {}",
        encoded_powershell(&script)
    );
    let script = format!(
        r#"$ErrorActionPreference = 'Stop'
$p = Start-Process -FilePath "$env:SystemRoot\System32\WindowsPowerShell\v1.0\powershell.exe" -ArgumentList {} -Verb RunAs -Wait -PassThru
if ($p.ExitCode -ne 0) {{ throw 'Private firewall setup failed' }}
"#,
        powershell_literal(&argument)
    );
    process::output(
        Path::new("powershell.exe"),
        &[
            "-NoProfile",
            "-NonInteractive",
            "-EncodedCommand",
            &encoded_powershell(&script),
        ],
        Duration::from_secs(180),
    )
    .await?;
    Ok(())
}
async fn install_windows(provider: Provider) -> Result<()> {
    let client = reqwest::Client::builder()
        .https_only(true)
        .timeout(Duration::from_secs(180))
        .build()?;
    let (url, publisher) = match provider {
        Provider::Tailscale => {
            let manifest: serde_json::Value = client
                .get("https://pkgs.tailscale.com/stable/?mode=json")
                .send()
                .await?
                .error_for_status()?
                .json()
                .await?;
            let architecture = match std::env::consts::ARCH {
                "x86_64" => "amd64",
                "aarch64" => "arm64",
                _ => bail!("No Windows installer is available for this architecture"),
            };
            let name = manifest["MSIs"][architecture]
                .as_str()
                .context("Provider did not publish a Windows installer")?;
            ensure!(
                name.starts_with("tailscale-setup-")
                    && name.ends_with(".msi")
                    && name
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b".-".contains(&b)),
                "Invalid installer filename"
            );
            (
                format!("https://pkgs.tailscale.com/stable/{name}"),
                "Tailscale",
            )
        }
        Provider::Cloudflare => (
            "https://downloads.cloudflareclient.com/v1/download/windows/ga".into(),
            "Cloudflare",
        ),
    };
    let directory = tempfile::tempdir()?;
    let package = directory.path().join("provider.msi");
    download(&client, &url, &package).await?;
    // Authenticode checks precede elevation. The OS owns the UAC prompt.
    let script = format!(
        r#"$ErrorActionPreference = 'Stop'
$package = {}
$signature = Get-AuthenticodeSignature -LiteralPath $package
if ($signature.Status -ne 'Valid' -or $signature.SignerCertificate.Subject -notmatch {}) {{ throw 'Provider installer signature rejected' }}
$process = Start-Process -FilePath "$env:SystemRoot\System32\msiexec.exe" -ArgumentList @('/i', ('"' + $package + '"')) -Verb RunAs -Wait -PassThru
if ($process.ExitCode -ne 0 -and $process.ExitCode -ne 3010) {{ throw 'Provider installation did not finish' }}
"#,
        powershell_literal(package.to_str().context("Invalid package path")?),
        powershell_literal(&format!("CN={}([ ,.]|$)", publisher))
    );
    process::output(
        Path::new("powershell.exe"),
        &[
            "-NoProfile",
            "-NonInteractive",
            "-EncodedCommand",
            &encoded_powershell(&script),
        ],
        Duration::from_secs(900),
    )
    .await?;
    Ok(())
}
fn encoded_powershell(script: &str) -> String {
    use base64::Engine;
    let bytes: Vec<u8> = script.encode_utf16().flat_map(u16::to_le_bytes).collect();
    base64::engine::general_purpose::STANDARD.encode(bytes)
}
fn powershell_literal(value: &str) -> String {
    format!("'{}'", value.replace('\'', "''"))
}
async fn download(client: &reqwest::Client, url: &str, path: &Path) -> Result<()> {
    let mut response = client
        .get(url)
        .send()
        .await
        .context("Could not download the provider installer")?
        .error_for_status()?;
    ensure!(
        response.content_length().unwrap_or(0) <= 400 * 1024 * 1024,
        "Provider installer exceeds the download limit"
    );
    use tokio::io::AsyncWriteExt;
    let mut file = tokio::fs::File::create(path).await?;
    let mut size = 0usize;
    while let Some(chunk) = response.chunk().await? {
        size += chunk.len();
        ensure!(
            size <= 400 * 1024 * 1024,
            "Provider installer exceeds the download limit"
        );
        file.write_all(&chunk).await?;
    }
    file.sync_all().await?;
    Ok(())
}
async fn install_mac(provider: Provider) -> Result<()> {
    let client = reqwest::Client::builder()
        .https_only(true)
        .timeout(Duration::from_secs(180))
        .build()?;
    let (url, publisher) = match provider {
        Provider::Tailscale => {
            let manifest: serde_json::Value = client
                .get("https://pkgs.tailscale.com/stable/?mode=json")
                .send()
                .await?
                .error_for_status()?
                .json()
                .await?;
            let name = manifest["MacZips"]["universal-package"]
                .as_str()
                .context("Provider did not publish a macOS installer")?;
            ensure!(
                name.starts_with("Tailscale-")
                    && name.ends_with("-macos.pkg")
                    && name
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b".-".contains(&b)),
                "Invalid installer filename"
            );
            (
                format!("https://pkgs.tailscale.com/stable/{name}"),
                "Tailscale",
            )
        }
        Provider::Cloudflare => (
            "https://downloads.cloudflareclient.com/v1/download/macos/ga".into(),
            "Cloudflare",
        ),
    };
    let directory = tempfile::tempdir()?;
    let package = directory.path().join("provider.pkg");
    let mut response = client
        .get(url)
        .send()
        .await
        .context("Could not download the provider installer")?
        .error_for_status()?;
    ensure!(
        response.content_length().unwrap_or(0) <= 400 * 1024 * 1024,
        "Provider installer exceeds the download limit"
    );
    use tokio::io::AsyncWriteExt;
    let mut file = tokio::fs::File::create(&package).await?;
    let mut size = 0usize;
    while let Some(chunk) = response.chunk().await? {
        size += chunk.len();
        ensure!(
            size <= 400 * 1024 * 1024,
            "Provider installer exceeds the download limit"
        );
        file.write_all(&chunk).await?;
    }
    file.sync_all().await?;
    drop(file);
    let name = package.to_str().context("Invalid package path")?;
    let signature = process::output(
        Path::new("/usr/sbin/pkgutil"),
        &["--check-signature", name],
        Duration::from_secs(30),
    )
    .await?;
    let signature = String::from_utf8_lossy(&signature);
    ensure!(
        signature
            .lines()
            .any(|line| line.contains("Developer ID Installer:") && line.contains(publisher)),
        "Installer publisher does not match the selected provider"
    );
    process::output(
        Path::new("/usr/sbin/spctl"),
        &["--assess", "--type", "install", name],
        Duration::from_secs(45),
    )
    .await
    .context("macOS did not approve the provider installer signature")?;
    // The native installer owns administrator authentication and any vendor agreement.
    // Boundary waits for it, then continues enrollment without manual CLI commands.
    process::output(
        Path::new("/usr/bin/open"),
        &["-W", name],
        Duration::from_secs(900),
    )
    .await?;
    Ok(())
}
async fn install_linux(provider: Provider) -> Result<()> {
    // These are fixed scripts, not downloaded executable scripts. Repositories use
    // the vendor signing key and the system package manager's signature verification.
    let script = linux_install_script(provider);
    use std::io::Write;
    let mut file = tempfile::NamedTempFile::new()?;
    file.write_all(script.as_bytes())?;
    file.flush()?;
    process::output(
        Path::new("pkexec"),
        &[
            "/bin/sh",
            file.path().to_str().context("Invalid installer path")?,
        ],
        Duration::from_secs(900),
    )
    .await?;
    Ok(())
}
pub fn linux_install_script(provider: Provider) -> &'static str {
    match provider {
        Provider::Tailscale => {
            r#"set -eu
. /etc/os-release
case "$ID:$VERSION_CODENAME" in
 ubuntu:jammy|ubuntu:noble|ubuntu:resolute|debian:bookworm|debian:trixie) ;;
 *) echo 'This installer currently supports Ubuntu and Debian releases listed by Boundary'; exit 1 ;;
esac
apt-get update
apt-get install -y ca-certificates curl
install -d -m 0755 /usr/share/keyrings
curl --proto '=https' --tlsv1.2 -fsSL "https://pkgs.tailscale.com/stable/$ID/$VERSION_CODENAME.noarmor.gpg" -o /usr/share/keyrings/boundary-tailscale.gpg
printf 'deb [signed-by=/usr/share/keyrings/boundary-tailscale.gpg] https://pkgs.tailscale.com/stable/%s %s main\n' "$ID" "$VERSION_CODENAME" > /etc/apt/sources.list.d/boundary-tailscale.list
apt-get update
apt-get install -y tailscale
systemctl enable --now tailscaled
"#
        }
        Provider::Cloudflare => {
            r#"set -eu
. /etc/os-release
case "$ID:$VERSION_CODENAME" in
 ubuntu:jammy|ubuntu:noble|ubuntu:resolute|debian:bookworm|debian:trixie) ;;
 *) echo 'This installer currently supports Ubuntu and Debian releases listed by Boundary'; exit 1 ;;
esac
apt-get update
apt-get install -y ca-certificates curl gnupg
install -d -m 0755 /usr/share/keyrings
keyfile=$(mktemp)
trap 'rm -f "$keyfile"' EXIT
curl --proto '=https' --tlsv1.2 -fsSL https://pkg.cloudflareclient.com/pubkey.gpg -o "$keyfile"
gpg --batch --yes --dearmor --output /usr/share/keyrings/boundary-cloudflare.gpg "$keyfile"
printf 'deb [signed-by=/usr/share/keyrings/boundary-cloudflare.gpg] https://pkg.cloudflareclient.com/ %s main\n' "$VERSION_CODENAME" > /etc/apt/sources.list.d/boundary-cloudflare.list
apt-get update
apt-get install -y cloudflare-warp
systemctl enable --now warp-svc
"#
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn mac_data_moves_an_early_folder_once() {
        let support = tempfile::tempdir().unwrap();
        let old = support.path().join("com.example.boundary");
        std::fs::create_dir(&old).unwrap();
        std::fs::write(old.join("network.json"), "{}").unwrap();
        std::fs::create_dir(support.path().join("com.example.other")).unwrap();
        std::fs::write(support.path().join("com.stray.boundary"), "a file").unwrap();

        // The copy at the sign in screen reads the old folder and moves nothing.
        assert_eq!(mac_data_dir(support.path(), true), old);
        assert!(old.exists());

        let current = mac_data_dir(support.path(), false);
        assert_eq!(current, support.path().join(MAC_DATA));
        assert!(current.join("network.json").exists());
        assert!(!old.exists());
        assert_eq!(mac_data_dir(support.path(), true), current);
    }
    #[test]
    fn mac_data_starts_fresh_without_an_early_folder() {
        let support = tempfile::tempdir().unwrap();
        assert_eq!(
            mac_data_dir(support.path(), false),
            support.path().join(MAC_DATA)
        );
        // Two candidates is a guess, so neither is taken.
        std::fs::create_dir(support.path().join("com.one.boundary")).unwrap();
        std::fs::create_dir(support.path().join("com.two.boundary")).unwrap();
        assert_eq!(
            mac_data_dir(support.path(), false),
            support.path().join(MAC_DATA)
        );
    }
    #[test]
    fn providers_have_paths_on_every_target() {
        for os in [Platform::MacOS, Platform::Windows, Platform::Linux] {
            for provider in [Provider::Tailscale, Provider::Cloudflare] {
                assert!(!candidates(os, provider).is_empty());
            }
        }
    }
    #[test]
    fn linux_installers_do_not_disable_package_verification() {
        for provider in [Provider::Tailscale, Provider::Cloudflare] {
            let script = linux_install_script(provider);
            assert!(script.contains("signed-by="));
            assert!(!script.contains("trusted=yes"));
            assert!(!script.contains("curl |"));
        }
    }
}
