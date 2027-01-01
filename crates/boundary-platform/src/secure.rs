//! The secure desktop while somebody is signed in, on Windows.
//!
//! A UAC prompt, the lock screen and the Ctrl+Alt+Del screen are drawn on
//! the secure desktop, which a program the person runs can neither see nor
//! type on. The app in the tray is such a program. So the service starts a
//! copy of the app as SYSTEM in the console session, which can, and serves
//! the screen and input from it over a pipe while, and only while, the input
//! desktop is not the person's own, and types for it while an elevated
//! window has the foreground. The app in the tray keeps the session,
//! its stream and its encoder: it asks the SYSTEM copy for the picture and
//! hands it input until the person's desktop comes back, then captures
//! itself again. The helper sees no reconnect.
//!
//! Who may use the pipe:
//! * Only the person signed in to the console and SYSTEM may open it at all
//!   (its security descriptor), and never from another computer.
//! * The SYSTEM copy serves only a process in its own session whose program
//!   is the very same file as its own (the app in the tray, same version),
//!   or is signed by the same publisher with a signature Windows trusts
//!   (DeskVNC's viewer, whose Get help hosts a session itself when the app
//!   in the tray is not running). A build that is not signed serves only
//!   itself.
//! * It captures only while the input desktop is a secure one.
//! * For a helper allowed every window ([`Request::InputAlways`]) it types
//!   every event, on whichever desktop has the input, moving to it first.
//!   It runs at the system's integrity level, which no window is above, so
//!   elevated programs, UAC prompts and csrss.exe's error boxes all take it,
//!   and no foreground check can race the event (see `route.rs`).
//! * For [`Request::Input`], what clients before that send, it types on the
//!   person's own desktop only while the window with the foreground belongs
//!   to a process above the client's integrity level. Otherwise it answers
//!   [`Reply::Normal`] and does nothing.
//! * The app in the tray makes sure the other end is not a program of the
//!   person's own account posing as the SYSTEM copy before it sends a key.
//!
//! The app in the tray opens the pipe only for a helper it has already let
//! in. A program running as the person could start a copy of the app and
//! drive it, as it could drive the app itself: the account is the boundary
//! here, as it is for every remote support tool that shows UAC prompts.
use crate::secure_wire::{Reply, Request};
use crate::system;
use anyhow::{Context, Result, bail, ensure};
use boundary_session::{Desktop, Frame, Input, Rect};
use std::fs::File;
use std::io::{BufReader, BufWriter};
use std::os::windows::io::{AsRawHandle, FromRawHandle};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};
use windows_sys::Win32::Foundation::{
    CloseHandle, ERROR_PIPE_CONNECTED, GetLastError, HANDLE, INVALID_HANDLE_VALUE, LocalFree,
};
use windows_sys::Win32::Security::Authorization::{
    ConvertSidToStringSidW, ConvertStringSecurityDescriptorToSecurityDescriptorW, GetSecurityInfo,
    SDDL_REVISION_1, SE_KERNEL_OBJECT,
};
use windows_sys::Win32::Security::{
    GetTokenInformation, IsWellKnownSid, OWNER_SECURITY_INFORMATION, PSECURITY_DESCRIPTOR, PSID,
    SECURITY_ATTRIBUTES, TOKEN_QUERY, TOKEN_USER, TokenUser, WinLocalSystemSid,
};
use windows_sys::Win32::Storage::FileSystem::{FILE_FLAG_FIRST_PIPE_INSTANCE, PIPE_ACCESS_DUPLEX};
use windows_sys::Win32::System::Pipes::{
    ConnectNamedPipe, CreateNamedPipeW, GetNamedPipeClientProcessId, GetNamedPipeServerSessionId,
    PIPE_REJECT_REMOTE_CLIENTS, PIPE_TYPE_BYTE, PIPE_UNLIMITED_INSTANCES, PIPE_WAIT,
};
use windows_sys::Win32::System::RemoteDesktop::{ProcessIdToSessionId, WTSQueryUserToken};
use windows_sys::Win32::System::Threading::{
    OpenProcess, OpenProcessToken, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION,
    QueryFullProcessImageNameW,
};

/// The pipe the SYSTEM copy in `session` serves.
fn pipe_name(session: u32) -> String {
    format!(r"\\.\pipe\{}.secure-desktop.{session}", system::SERVICE)
}

/// Buffer sizes of the pipe. A whole 1920 by 1200 screen is 9 MB and goes
/// through in pieces this big.
const PIPE_BUFFER: u32 = 1 << 20;

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(Some(0)).collect()
}

/// A kernel handle closed when dropped.
struct Owned(HANDLE);
impl Drop for Owned {
    fn drop(&mut self) {
        // SAFETY: owned, closed once.
        unsafe {
            CloseHandle(self.0);
        }
    }
}

/// The session a process runs in.
fn process_session(pid: u32) -> Option<u32> {
    let mut session = 0u32;
    // SAFETY: a valid out pointer.
    (unsafe { ProcessIdToSessionId(pid, &mut session) } != 0).then_some(session)
}

fn open_process(pid: u32) -> Option<Owned> {
    // SAFETY: no pointers.
    let handle = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
    (!handle.is_null()).then_some(Owned(handle))
}

/// The program a process runs.
fn process_image(pid: u32) -> Option<PathBuf> {
    let process = open_process(pid)?;
    let mut buffer = vec![0u16; 32768];
    let mut size = buffer.len() as u32;
    // SAFETY: the buffer and its size match.
    let ok = unsafe {
        QueryFullProcessImageNameW(
            process.0,
            PROCESS_NAME_WIN32,
            buffer.as_mut_ptr(),
            &mut size,
        )
    };
    (ok != 0).then(|| PathBuf::from(String::from_utf16_lossy(&buffer[..size as usize])))
}

/// Whether the other end of a pipe can be trusted as the SYSTEM copy: it is
/// served from this session, and the pipe belongs to the system account.
///
/// The app in the tray usually runs without administrator rights, and then
/// Windows lets it neither open the SYSTEM copy's process nor ask which
/// session that process is in, so the pipe itself is asked. Its owner is set
/// by whoever makes it, and only a program running as the system account
/// can make the system account the owner (see [`pipe_security`]): a program
/// of the person's own account that made a pipe of this name first would
/// own it itself.
fn trusted_pipe(pipe: HANDLE) -> bool {
    let mut session = 0u32;
    // SAFETY: an open pipe and a valid out pointer.
    if unsafe { GetNamedPipeServerSessionId(pipe, &mut session) } == 0
        || Some(session) != system::own_session()
    {
        return false;
    }
    owned_by_system(pipe)
}

/// Whether a kernel object's owner is the system account.
fn owned_by_system(handle: HANDLE) -> bool {
    let mut owner: PSID = std::ptr::null_mut();
    let mut descriptor: PSECURITY_DESCRIPTOR = std::ptr::null_mut();
    // SAFETY: valid out pointers; the descriptor is freed below.
    let status = unsafe {
        GetSecurityInfo(
            handle,
            SE_KERNEL_OBJECT,
            OWNER_SECURITY_INFORMATION,
            &mut owner,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            &mut descriptor,
        )
    };
    if status != 0 {
        return false;
    }
    // SAFETY: `owner` points into `descriptor`, which is still allocated.
    let system = !owner.is_null() && unsafe { IsWellKnownSid(owner, WinLocalSystemSid) } != 0;
    // SAFETY: allocated by GetSecurityInfo.
    unsafe {
        LocalFree(descriptor);
    }
    system
}

/// The security descriptor of the SYSTEM copy's pipe, in SDDL: owned by the
/// system account, which is what the app in the tray checks; SYSTEM and the
/// person signed in (`sid`) may read and write; nobody else may open it.
fn pipe_security(sid: &str) -> String {
    format!("O:SYD:P(A;;GA;;;SY)(A;;GRGW;;;{sid})")
}

/// The integrity level of a token, as the last part of its label: 0x2000
/// medium, 0x3000 high (elevated), 0x4000 system.
fn token_integrity(token: HANDLE) -> Option<u32> {
    use windows_sys::Win32::Security::{
        GetSidSubAuthority, GetSidSubAuthorityCount, TOKEN_MANDATORY_LABEL, TokenIntegrityLevel,
    };
    let mut needed = 0u32;
    // SAFETY: asking for the size only.
    unsafe {
        GetTokenInformation(
            token,
            TokenIntegrityLevel,
            std::ptr::null_mut(),
            0,
            &mut needed,
        )
    };
    if needed == 0 {
        return None;
    }
    let mut buffer = vec![0u64; (needed as usize).div_ceil(8)];
    // SAFETY: the buffer holds `needed` bytes, aligned for the label.
    let ok = unsafe {
        GetTokenInformation(
            token,
            TokenIntegrityLevel,
            buffer.as_mut_ptr().cast(),
            needed,
            &mut needed,
        )
    };
    if ok == 0 {
        return None;
    }
    // SAFETY: filled in above; the SID it points to is inside `buffer`.
    unsafe {
        let label = &*(buffer.as_ptr() as *const TOKEN_MANDATORY_LABEL);
        let sid = label.Label.Sid;
        let count = *GetSidSubAuthorityCount(sid);
        (count > 0).then(|| *GetSidSubAuthority(sid, count as u32 - 1))
    }
}

/// A process's integrity level, or `None` when its token is out of reach,
/// as an elevated process's is from the person's own.
fn process_integrity(pid: u32) -> Option<u32> {
    let process = open_process(pid)?;
    let mut token: HANDLE = std::ptr::null_mut();
    // SAFETY: a valid out pointer; closed below.
    if unsafe { OpenProcessToken(process.0, TOKEN_QUERY, &mut token) } == 0 {
        return None;
    }
    let token = Owned(token);
    token_integrity(token.0)
}

/// This process's integrity level.
pub fn own_integrity() -> u32 {
    static LEVEL: std::sync::OnceLock<u32> = std::sync::OnceLock::new();
    *LEVEL.get_or_init(|| process_integrity(std::process::id()).unwrap_or(0x2000))
}

/// Whether the window with the foreground belongs to a process above
/// `level`, such as an elevated program above the app in the tray. Windows
/// then drops input sent from below it, for every window on the desktop, not
/// only that one. A process whose level cannot be read counts as above.
fn foreground_above(level: u32) -> bool {
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        GetForegroundWindow, GetWindowThreadProcessId,
    };
    // SAFETY: no pointers.
    let window = unsafe { GetForegroundWindow() };
    if window.is_null() {
        return false;
    }
    let mut pid = 0u32;
    // SAFETY: a window handle and a valid out pointer.
    unsafe { GetWindowThreadProcessId(window, &mut pid) };
    if pid == 0 {
        return false;
    }
    process_integrity(pid).is_none_or(|other| other > level)
}

/// Whether input from this process would be dropped by Windows right now,
/// because an elevated window has the foreground.
pub(crate) fn input_blocked() -> bool {
    foreground_above(own_integrity())
}

/// The SID of the person signed in to `session`, as text. Only SYSTEM may
/// ask.
fn session_user_sid(session: u32) -> Result<String> {
    let mut token: HANDLE = std::ptr::null_mut();
    // SAFETY: a valid out pointer; closed below.
    if unsafe { WTSQueryUserToken(session, &mut token) } == 0 {
        bail!(
            "Nobody is signed in to session {session}: {}",
            std::io::Error::last_os_error()
        );
    }
    let token = Owned(token);
    let mut needed = 0u32;
    // SAFETY: asking for the size only.
    unsafe { GetTokenInformation(token.0, TokenUser, std::ptr::null_mut(), 0, &mut needed) };
    let mut buffer = vec![0u64; (needed as usize).div_ceil(8).max(1)];
    // SAFETY: the buffer holds `needed` bytes, aligned for TOKEN_USER.
    let ok = unsafe {
        GetTokenInformation(
            token.0,
            TokenUser,
            buffer.as_mut_ptr().cast(),
            needed,
            &mut needed,
        )
    };
    ensure!(ok != 0, "Cannot read who is signed in");
    // SAFETY: filled in above; the SID it points to is inside `buffer`.
    let user = unsafe { &*(buffer.as_ptr() as *const TOKEN_USER) };
    let mut text: *mut u16 = std::ptr::null_mut();
    // SAFETY: a valid SID; the string is freed below.
    ensure!(
        unsafe { ConvertSidToStringSidW(user.User.Sid, &mut text) } != 0,
        "Cannot spell who is signed in"
    );
    // SAFETY: a NUL terminated string from the call above.
    let sid = unsafe {
        let len = (0..).take_while(|&i| *text.add(i) != 0).count();
        String::from_utf16_lossy(std::slice::from_raw_parts(text, len))
    };
    // SAFETY: allocated by ConvertSidToStringSidW.
    unsafe {
        LocalFree(text.cast());
    }
    ensure!(
        sid.starts_with("S-1-") && sid[4..].chars().all(|c| c.is_ascii_digit() || c == '-'),
        "An odd SID: {sid}"
    );
    Ok(sid)
}

/// Programs found to be the same file as this one, so each is read once.
static SAME: std::sync::Mutex<Vec<(PathBuf, u64, std::time::SystemTime)>> =
    std::sync::Mutex::new(Vec::new());

/// Whether `other` is the same program as the one this process runs: the
/// same path, or a byte for byte copy, as the app in the tray is of the copy
/// the service runs from Program Files.
fn same_program(other: &Path) -> Result<bool> {
    let own = std::env::current_exe()?;
    if own == other {
        return Ok(true);
    }
    let meta = std::fs::metadata(other)?;
    let key = (other.to_path_buf(), meta.len(), meta.modified()?);
    let mut same = SAME.lock().unwrap_or_else(|e| e.into_inner());
    if same.contains(&key) {
        return Ok(true);
    }
    if std::fs::metadata(&own)?.len() != meta.len() {
        return Ok(false);
    }
    let equal = std::fs::read(&own)? == std::fs::read(other)?;
    if equal {
        same.push(key);
    }
    Ok(equal)
}

/// Who signed a program: its signing certificate's subject and issuer, as
/// encoded, when Windows trusts the signature. `None` for a program that is
/// not signed, as a build of one's own is not.
fn signer(program: &Path) -> Option<(Vec<u8>, Vec<u8>)> {
    use windows_sys::Win32::Security::WinTrust::{
        WINTRUST_ACTION_GENERIC_VERIFY_V2, WINTRUST_DATA, WINTRUST_FILE_INFO,
        WTD_CACHE_ONLY_URL_RETRIEVAL, WTD_CHOICE_FILE, WTD_REVOKE_NONE, WTD_STATEACTION_CLOSE,
        WTD_STATEACTION_VERIFY, WTD_UI_NONE, WTHelperGetProvCertFromChain,
        WTHelperGetProvSignerFromChain, WTHelperProvDataFromStateData, WinVerifyTrust,
    };
    let path = wide(&program.to_string_lossy());
    let mut file = WINTRUST_FILE_INFO {
        cbStruct: std::mem::size_of::<WINTRUST_FILE_INFO>() as u32,
        pcwszFilePath: path.as_ptr(),
        ..Default::default()
    };
    let mut data = WINTRUST_DATA {
        cbStruct: std::mem::size_of::<WINTRUST_DATA>() as u32,
        dwUIChoice: WTD_UI_NONE,
        fdwRevocationChecks: WTD_REVOKE_NONE,
        dwUnionChoice: WTD_CHOICE_FILE,
        dwStateAction: WTD_STATEACTION_VERIFY,
        // Never fetch anything from the network to decide this.
        dwProvFlags: WTD_CACHE_ONLY_URL_RETRIEVAL,
        ..Default::default()
    };
    data.Anonymous.pFile = &mut file;
    let mut action = WINTRUST_ACTION_GENERIC_VERIFY_V2;
    // SAFETY: every structure is filled in as the call requires and outlives
    // it; the state it keeps is closed below.
    let trusted = unsafe {
        WinVerifyTrust(
            std::ptr::null_mut(),
            &mut action,
            (&mut data as *mut WINTRUST_DATA).cast(),
        )
    } == 0;
    let names = trusted
        .then(|| {
            // SAFETY: the state is open until closed below; each pointer is
            // checked before it is followed, and the bytes are copied out.
            unsafe {
                let provider = WTHelperProvDataFromStateData(data.hWVTStateData);
                if provider.is_null() {
                    return None;
                }
                let signer = WTHelperGetProvSignerFromChain(provider, 0, 0, 0);
                if signer.is_null() {
                    return None;
                }
                let cert = WTHelperGetProvCertFromChain(signer, 0);
                if cert.is_null() || (*cert).pCert.is_null() {
                    return None;
                }
                let info = (*(*cert).pCert).pCertInfo;
                if info.is_null() {
                    return None;
                }
                let blob = |b: &windows_sys::Win32::Security::Cryptography::CRYPT_INTEGER_BLOB| {
                    std::slice::from_raw_parts(b.pbData, b.cbData as usize).to_vec()
                };
                Some((blob(&(*info).Subject), blob(&(*info).Issuer)))
            }
        })
        .flatten();
    data.dwStateAction = WTD_STATEACTION_CLOSE;
    // SAFETY: closes the state the first call opened.
    unsafe {
        WinVerifyTrust(
            std::ptr::null_mut(),
            &mut action,
            (&mut data as *mut WINTRUST_DATA).cast(),
        );
    }
    names
}

/// Who signed `program`, as [`signer`] reads it: the subject and issuer of
/// the certificate of a signature Windows trusts, or `None`. The service
/// takes an update of itself only from a program signed by the same.
pub fn signer_of(program: &Path) -> Option<(Vec<u8>, Vec<u8>)> {
    signer(program)
}

/// Make `dir` a plain folder that only SYSTEM and the Administrators group
/// can open, with nothing left in it. The service copies a program a person
/// pointed it at here before checking it: anywhere a person could read, a
/// copy of a file only SYSTEM may read would be theirs to read until the
/// check refused it. The permissions are set again every time, and a link,
/// junction or mount point in its place is refused.
pub fn admin_only_folder(dir: &Path) -> Result<()> {
    use std::os::windows::fs::MetadataExt;
    use windows_sys::Win32::Security::{
        DACL_SECURITY_INFORMATION, PROTECTED_DACL_SECURITY_INFORMATION, SetFileSecurityW,
    };
    use windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_REPARSE_POINT;
    match std::fs::symlink_metadata(dir) {
        Ok(meta) => ensure!(
            meta.is_dir() && meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT == 0,
            "{} is not a plain folder",
            dir.display()
        ),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            std::fs::create_dir(dir).with_context(|| format!("Cannot make {}", dir.display()))?
        }
        Err(error) => return Err(error.into()),
    }
    // Full control for SYSTEM and Administrators, inherited by what is made
    // inside, and nothing inherited from Program Files.
    let sddl = wide("D:P(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)");
    let mut descriptor: PSECURITY_DESCRIPTOR = std::ptr::null_mut();
    // SAFETY: a NUL terminated string and a valid out pointer; the
    // descriptor is freed below.
    ensure!(
        unsafe {
            ConvertStringSecurityDescriptorToSecurityDescriptorW(
                sddl.as_ptr(),
                SDDL_REVISION_1,
                &mut descriptor,
                std::ptr::null_mut(),
            )
        } != 0,
        "Cannot make the folder's permissions: {}",
        std::io::Error::last_os_error()
    );
    let path = wide(&dir.to_string_lossy());
    // SAFETY: both pointers are valid for the call.
    let set = unsafe {
        SetFileSecurityW(
            path.as_ptr(),
            DACL_SECURITY_INFORMATION | PROTECTED_DACL_SECURITY_INFORMATION,
            descriptor,
        )
    } != 0;
    let error = std::io::Error::last_os_error();
    // SAFETY: allocated by ConvertStringSecurityDescriptorToSecurityDescriptorW.
    unsafe {
        LocalFree(descriptor);
    }
    ensure!(
        set,
        "Cannot keep {} to administrators: {error}",
        dir.display()
    );
    for entry in std::fs::read_dir(dir)?.flatten() {
        let _ = std::fs::remove_file(entry.path());
    }
    Ok(())
}

/// Programs found to be signed by whoever signed this one.
static SIGNED: std::sync::Mutex<Vec<(PathBuf, u64, std::time::SystemTime)>> =
    std::sync::Mutex::new(Vec::new());

/// Whether `other` carries a signature Windows trusts from the same
/// publisher as this program: DeskVNC's viewer, whose Get help hosts a
/// session itself when DeskVNC Support is not running. Never true for a
/// build that is not signed.
fn same_publisher(other: &Path) -> Result<bool> {
    let meta = std::fs::metadata(other)?;
    let key = (other.to_path_buf(), meta.len(), meta.modified()?);
    let mut signed = SIGNED.lock().unwrap_or_else(|e| e.into_inner());
    if signed.contains(&key) {
        return Ok(true);
    }
    static OWN: std::sync::OnceLock<Option<(Vec<u8>, Vec<u8>)>> = std::sync::OnceLock::new();
    let own = OWN.get_or_init(|| std::env::current_exe().ok().and_then(|own| signer(&own)));
    let Some(own) = own else {
        return Ok(false);
    };
    let same = signer(other).as_ref() == Some(own);
    if same {
        signed.push(key);
    }
    Ok(same)
}

/// A pipe handle as a file, for reads and writes.
fn file(handle: HANDLE) -> File {
    // SAFETY: the handle is open and owned from here on by the file.
    unsafe { File::from_raw_handle(handle as _) }
}

/// Serve the secure desktop to the app in the tray, as the SYSTEM copy the
/// service starts in the console session. Runs until the process is ended.
pub fn serve() -> Result<()> {
    system::follow_input_desktop();
    let session = system::own_session().context("Cannot tell which session this is")?;
    let sid = session_user_sid(session)?;
    let sddl = wide(&pipe_security(&sid));
    let mut descriptor: PSECURITY_DESCRIPTOR = std::ptr::null_mut();
    // SAFETY: a NUL terminated string; the descriptor is freed at the end.
    ensure!(
        unsafe {
            ConvertStringSecurityDescriptorToSecurityDescriptorW(
                sddl.as_ptr(),
                SDDL_REVISION_1,
                &mut descriptor,
                std::ptr::null_mut(),
            )
        } != 0,
        "Cannot make the pipe's permissions: {}",
        std::io::Error::last_os_error()
    );
    let attributes = SECURITY_ATTRIBUTES {
        nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32,
        lpSecurityDescriptor: descriptor,
        bInheritHandle: 0,
    };
    let name = wide(&pipe_name(session));
    eprintln!("Serving the secure desktop for session {session}");
    let mut first = true;
    let result = loop {
        // SAFETY: the name and attributes outlive the call.
        let pipe = unsafe {
            CreateNamedPipeW(
                name.as_ptr(),
                PIPE_ACCESS_DUPLEX
                    | if first {
                        FILE_FLAG_FIRST_PIPE_INSTANCE
                    } else {
                        0
                    },
                PIPE_TYPE_BYTE | PIPE_WAIT | PIPE_REJECT_REMOTE_CLIENTS,
                PIPE_UNLIMITED_INSTANCES,
                PIPE_BUFFER,
                PIPE_BUFFER,
                0,
                &attributes,
            )
        };
        if pipe == INVALID_HANDLE_VALUE {
            // The first instance failing means something else made a pipe of
            // this name first.
            break Err(anyhow::anyhow!(
                "Cannot serve the secure desktop: {}",
                std::io::Error::last_os_error()
            ));
        }
        first = false;
        // SAFETY: a pipe made above; blocks until a client connects.
        let connected = unsafe { ConnectNamedPipe(pipe, std::ptr::null_mut()) } != 0
            || unsafe { GetLastError() } == ERROR_PIPE_CONNECTED;
        let pipe = file(pipe);
        if !connected {
            continue;
        }
        std::thread::spawn(move || {
            if let Err(error) = client(pipe) {
                eprintln!("A secure desktop client went: {error:#}");
            }
        });
    };
    // SAFETY: allocated by ConvertStringSecurityDescriptorToSecurityDescriptorW.
    unsafe {
        LocalFree(descriptor);
    }
    result
}

/// Answer one client until it goes.
fn client(pipe: File) -> Result<()> {
    let mut pid = 0u32;
    // SAFETY: a connected pipe and a valid out pointer.
    ensure!(
        unsafe { GetNamedPipeClientProcessId(pipe.as_raw_handle() as HANDLE, &mut pid) } != 0,
        "Cannot tell who connected"
    );
    ensure!(
        process_session(pid) == system::own_session(),
        "A process in another session connected"
    );
    let image = process_image(pid).context("Cannot tell what program connected")?;
    ensure!(
        same_program(&image)? || same_publisher(&image)?,
        "{} is not this program, nor signed by its publisher",
        image.display()
    );
    let level = process_integrity(pid).context("Cannot tell the client's integrity level")?;
    eprintln!("Serving the secure desktop to {}", image.display());
    let mut reader = BufReader::with_capacity(64 * 1024, pipe.try_clone()?);
    let mut writer = BufWriter::with_capacity(PIPE_BUFFER as usize, pipe);
    let mut screen = Screen {
        level,
        ..Screen::default()
    };
    while let Ok(request) = Request::read(&mut reader) {
        let reply = match request {
            Request::Capture { whole } => screen.capture(whole),
            Request::Input(input) => screen.input(input),
            Request::InputAlways {
                display,
                secure,
                input,
            } => screen.input_always(display, secure, input),
            Request::Release => {
                screen.release();
                Reply::Done
            }
        };
        reply.write(&mut writer)?;
    }
    Ok(())
}

/// The secure desktop as the SYSTEM copy captures it for one client.
#[derive(Default)]
struct Screen {
    /// Opened for each spell on the secure desktop, and dropped once the
    /// person's desktop is back, so a picture from an earlier spell is never
    /// handed over as this one's.
    desktop: Option<Box<dyn Desktop>>,
    /// The client holds the last picture handed over.
    based: bool,
    /// Types on the person's own desktop while an elevated window has the
    /// foreground there, which the client's own input cannot reach.
    typist: Option<Box<dyn Desktop>>,
    /// The client's integrity level. Input on the person's own desktop goes
    /// through here only while the foreground window is above it.
    level: u32,
    /// Types every event a client with full access sends, on the display
    /// it shares, opened when first needed.
    typists: Vec<(u32, Box<dyn Desktop>)>,
    /// Control and Alt are held down, for Ctrl+Alt+Del.
    control: bool,
    alt: bool,
}
impl Screen {
    /// Whether `input` completes Ctrl+Alt+Del, which no typed key can make:
    /// Windows takes it only from the system. Asked of every event, to
    /// follow Control and Alt.
    fn attention(&mut self, input: &Input) -> bool {
        use boundary_session::Key;
        match input {
            Input::Key {
                key: Key::Control,
                down,
            } => self.control = *down,
            Input::Key {
                key: Key::Alt,
                down,
            } => self.alt = *down,
            Input::Key {
                key: Key::Delete,
                down: true,
            } => return self.control && self.alt,
            Input::Release => (self.control, self.alt) = (false, false),
            _ => {}
        }
        false
    }
    /// Type `input` on whatever desktop has the input, whatever window is in
    /// front: the way a helper allowed every window types. The thread moves
    /// to the input desktop before each event (see `system::on_input_desktop`),
    /// and this process runs at the system's own integrity level, which no
    /// window is above, csrss.exe's error boxes included.
    fn input_always(&mut self, display: u32, secure: bool, input: Input) -> Reply {
        if self.attention(&input) {
            return match send_sas() {
                Ok(()) => Reply::Done,
                Err(e) => Reply::Failed(format!("{e:#}")),
            };
        }
        let done = match system::on_person_desktop() {
            // Not this helper's: dropped, and the capture tells it soon.
            Some(false) if !secure => Ok(()),
            // The secure desktop is shown from the primary display.
            Some(false) => self.desktop().and_then(|d| d.input(input)),
            Some(true) => self.typist(display).and_then(|d| d.input(input)),
            None => return Reply::Failed("Cannot tell which desktop has the input".into()),
        };
        match done {
            Ok(()) => Reply::Done,
            Err(e) => Reply::Failed(format!("{e:#}")),
        }
    }
    /// The typist for `display`, or for the primary one when that display
    /// cannot be opened here.
    fn typist(&mut self, display: u32) -> Result<&mut Box<dyn Desktop>> {
        if !self.typists.iter().any(|(id, _)| *id == display) {
            let opened = crate::open(display).or_else(|_| crate::open_primary())?;
            self.typists.push((display, opened));
        }
        Ok(&mut self
            .typists
            .iter_mut()
            .find(|(id, _)| *id == display)
            .expect("opened above")
            .1)
    }
    /// Whether the input desktop is a secure one, or the reply to give
    /// instead.
    fn secure(&mut self) -> Result<(), Reply> {
        match system::on_person_desktop() {
            Some(false) => Ok(()),
            Some(true) => {
                self.release();
                self.desktop = None;
                self.based = false;
                Err(Reply::Normal)
            }
            None => Err(Reply::Failed(
                "Cannot tell which desktop has the input".into(),
            )),
        }
    }
    fn desktop(&mut self) -> Result<&mut Box<dyn Desktop>> {
        if self.desktop.is_none() {
            self.desktop = Some(crate::open_primary()?);
        }
        Ok(self.desktop.as_mut().expect("opened above"))
    }
    fn capture(&mut self, whole: bool) -> Reply {
        if let Err(reply) = self.secure() {
            return reply;
        }
        let whole = whole || !self.based;
        let desktop = match self.desktop() {
            Ok(d) => d,
            Err(e) => return Reply::Failed(format!("{e:#}")),
        };
        let reply = match desktop.capture_changed() {
            Ok(Some(frame)) => match desktop.capture_damage() {
                Some(rects) if !whole => Reply::parts(&frame, &rects),
                _ => Reply::whole(&frame),
            },
            // Nothing new, but the client holds nothing: the last picture,
            // from this spell, if there is one yet.
            Ok(None) if whole => match desktop.capture() {
                Ok(frame) => Reply::whole(&frame),
                Err(_) => Reply::Nothing,
            },
            Ok(None) => Reply::Nothing,
            Err(e) => Reply::Failed(format!("{e:#}")),
        };
        if matches!(reply, Reply::Picture { .. }) {
            self.based = true;
        }
        reply
    }
    fn input(&mut self, input: Input) -> Reply {
        if self.attention(&input) && system::on_person_desktop() == Some(false) {
            return match send_sas() {
                Ok(()) => Reply::Done,
                Err(e) => Reply::Failed(format!("{e:#}")),
            };
        }
        let done = match system::on_person_desktop() {
            Some(false) => self.desktop().and_then(|d| d.input(input)),
            // The person's own desktop, where Windows drops the client's
            // input while an elevated window has the foreground, for every
            // window. Typed from here only then. This request says nothing of
            // which display is shown, so pointer moves are across the main
            // one: a client that shows another sends none of them this way
            // (see `Capturer::deliver`), and one that finds this copy sends
            // [`Request::InputAlways`], which names the display.
            Some(true) if foreground_above(self.level) => {
                if self.typist.is_none() {
                    match crate::open_primary() {
                        Ok(typist) => self.typist = Some(typist),
                        Err(e) => return Reply::Failed(format!("{e:#}")),
                    }
                }
                self.typist.as_mut().expect("opened above").input(input)
            }
            Some(true) => return Reply::Normal,
            None => return Reply::Failed("Cannot tell which desktop has the input".into()),
        };
        match done {
            Ok(()) => Reply::Done,
            Err(e) => Reply::Failed(format!("{e:#}")),
        }
    }
    fn release(&mut self) {
        for desktop in [self.desktop.as_mut(), self.typist.as_mut()]
            .into_iter()
            .flatten()
            .chain(self.typists.iter_mut().map(|(_, d)| d))
        {
            desktop.release();
        }
        (self.control, self.alt) = (false, false);
    }
}

/// The event the service waits on to send Ctrl+Alt+Del. Only the system
/// account may open it.
fn sas_event_name() -> Vec<u16> {
    wide(&format!(r"Global\{}.ctrl-alt-del", system::SERVICE))
}

/// Ctrl+Alt+Del for a helper. Windows takes `SendSAS` only from a service,
/// and the SYSTEM copy is a program the service started, not the service,
/// so it asks the service through an event only the system account can
/// open. With no service waiting it tries itself, which a policy may allow.
fn send_sas() -> Result<()> {
    use windows_sys::Win32::System::Threading::{EVENT_MODIFY_STATE, OpenEventW, SetEvent};
    let name = sas_event_name();
    // SAFETY: a NUL terminated name; the handle is closed below.
    let event = unsafe { OpenEventW(EVENT_MODIFY_STATE, 0, name.as_ptr()) };
    if !event.is_null() {
        let event = Owned(event);
        // SAFETY: an open event.
        ensure!(
            unsafe { SetEvent(event.0) } != 0,
            "Cannot ask the service for Ctrl+Alt+Del: {}",
            std::io::Error::last_os_error()
        );
        eprintln!("Asked the service for Ctrl+Alt+Del");
        return Ok(());
    }
    sas_here()
}

/// Answer [`send_sas`] for as long as this process runs: what the service
/// does, on a thread of its own.
pub fn answer_ctrl_alt_del() {
    use windows_sys::Win32::System::Threading::{CreateEventW, INFINITE, WaitForSingleObject};
    std::thread::spawn(|| {
        let sddl = wide("D:P(A;;GA;;;SY)");
        let mut descriptor: PSECURITY_DESCRIPTOR = std::ptr::null_mut();
        // SAFETY: a NUL terminated string; the descriptor lives as long as
        // this thread, which is as long as the event.
        if unsafe {
            ConvertStringSecurityDescriptorToSecurityDescriptorW(
                sddl.as_ptr(),
                SDDL_REVISION_1,
                &mut descriptor,
                std::ptr::null_mut(),
            )
        } == 0
        {
            return;
        }
        let attributes = SECURITY_ATTRIBUTES {
            nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32,
            lpSecurityDescriptor: descriptor,
            bInheritHandle: 0,
        };
        let name = sas_event_name();
        // SAFETY: the name and attributes outlive the call; auto reset.
        let event = unsafe { CreateEventW(&attributes, 0, 0, name.as_ptr()) };
        if event.is_null() {
            eprintln!(
                "Cannot wait for Ctrl+Alt+Del: {}",
                std::io::Error::last_os_error()
            );
            return;
        }
        loop {
            // SAFETY: an open event, kept for the life of the process.
            if unsafe { WaitForSingleObject(event, INFINITE) } != 0 {
                return;
            }
            if let Err(error) = sas_here() {
                eprintln!("{error:#}");
            }
        }
    });
}

/// Ctrl+Alt+Del, as the system makes it: `SendSAS` from sas.dll, which
/// Windows honours from a service when the SoftwareSASGeneration policy lets
/// services make it (setting up the service sets that).
fn sas_here() -> Result<()> {
    use windows_sys::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryW};
    static SAS: std::sync::OnceLock<Option<unsafe extern "system" fn(i32)>> =
        std::sync::OnceLock::new();
    let sas = SAS.get_or_init(|| {
        let name = wide("sas.dll");
        // SAFETY: a NUL terminated name; the library stays loaded for the
        // life of the process, and SendSAS has this signature.
        unsafe {
            let library = LoadLibraryW(name.as_ptr());
            if library.is_null() {
                return None;
            }
            GetProcAddress(library, c"SendSAS".as_ptr().cast())
                .map(|f| std::mem::transmute::<_, unsafe extern "system" fn(i32)>(f))
        }
    });
    let sas = sas.context("This Windows has no SendSAS, so Ctrl+Alt+Del cannot be sent")?;
    eprintln!("Sending Ctrl+Alt+Del");
    // SAFETY: FALSE: the caller is a service, not the person.
    unsafe { sas(0) };
    Ok(())
}

/// How soon to try the pipe again after it could not be opened.
const RECONNECT: Duration = Duration::from_millis(500);

/// The app in the tray's end of the pipe.
struct Link {
    reader: BufReader<File>,
    writer: BufWriter<File>,
}

/// What the SYSTEM copy answered to a capture.
pub(crate) enum Got {
    /// A picture, whole, and the parts of it that changed.
    Picture(Frame, Vec<Rect>),
    Nothing,
    /// The person's own desktop has the input again.
    Normal,
}

/// The app in the tray's way to the SYSTEM copy, opened when first needed
/// and again after it went.
#[derive(Default)]
pub(crate) struct Linker {
    link: Option<Link>,
    tried: Option<Instant>,
    /// The last picture handed over, which parts are drawn onto.
    base: Option<Frame>,
    /// Why there is no picture from the SYSTEM copy, said once.
    pub(crate) trouble: Option<String>,
    /// Input went through the SYSTEM copy since it was last released.
    lent: bool,
    /// When the SYSTEM copy was found to be from before
    /// [`Request::InputAlways`]. Asked again a while later, since setting
    /// up again replaces it.
    older: Option<Instant>,
}

/// How long a SYSTEM copy found too old is taken as one.
const OLDER_FOR: Duration = Duration::from_secs(60);
impl Linker {
    /// Open the pipe now, if it is not open, so the first switch does not
    /// wait for it.
    pub(crate) fn warm(&mut self) {
        let _ = self.link();
    }
    fn link(&mut self) -> Result<&mut Link> {
        if self.link.is_none() {
            if self.tried.is_some_and(|t| t.elapsed() < RECONNECT) {
                bail!(
                    "{}",
                    self.trouble
                        .clone()
                        .unwrap_or_else(|| "Not connected".into())
                );
            }
            self.tried = Some(Instant::now());
            match connect() {
                Ok(link) => {
                    self.link = Some(link);
                    self.trouble = None;
                }
                Err(e) => {
                    let why = format!("{e:#}");
                    if self.trouble.as_deref() != Some(why.as_str()) {
                        eprintln!("No secure desktop from the service: {why}");
                    }
                    self.trouble = Some(why);
                    return Err(e);
                }
            }
        }
        Ok(self.link.as_mut().expect("opened above"))
    }
    fn ask(&mut self, request: &Request) -> Result<Reply> {
        let link = self.link()?;
        let reply = request
            .write(&mut link.writer)
            .and_then(|()| Reply::read(&mut link.reader));
        if reply.is_err() {
            self.link = None;
            self.base = None;
        }
        reply
    }
    /// The secure desktop's screen if it changed, all of it when `whole`.
    pub(crate) fn capture(&mut self, whole: bool) -> Result<Got> {
        if whole {
            self.base = None;
        }
        let whole = whole || self.base.is_none();
        match self.ask(&Request::Capture { whole })? {
            Reply::Picture {
                width,
                height,
                parts,
            } => {
                let rects = crate::secure_wire::apply(&mut self.base, width, height, parts)
                    .inspect_err(|_| self.base = None)?;
                let frame = self.base.clone().context("No picture")?;
                Ok(Got::Picture(frame, rects))
            }
            Reply::Nothing => Ok(Got::Nothing),
            Reply::Normal => {
                self.base = None;
                Ok(Got::Normal)
            }
            Reply::Failed(why) => bail!("{why}"),
            Reply::Done => bail!("An answer out of turn"),
        }
    }
    pub(crate) fn input(&mut self, input: Input) -> Result<()> {
        self.lent = true;
        match self.ask(&Request::Input(input))? {
            Reply::Done => Ok(()),
            Reply::Normal => bail!("The foreground window is not elevated any more"),
            Reply::Failed(why) => bail!("{why}"),
            _ => bail!("An answer out of turn"),
        }
    }
    /// What the SYSTEM copy can do, for [`crate::route::route`].
    pub(crate) fn state(&self) -> crate::route::Link {
        if self.older.is_some_and(|t| t.elapsed() < OLDER_FOR) {
            crate::route::Link::Older
        } else {
            crate::route::Link::Full
        }
    }
    /// Have the SYSTEM copy type `input` whatever is in front, across
    /// `display`, and on the secure desktop only if `secure`.
    pub(crate) fn input_always(&mut self, display: u32, secure: bool, input: Input) -> Result<()> {
        let request = Request::InputAlways {
            display,
            secure,
            input,
        };
        // A pipe left from before the service restarted fails once: try a
        // fresh one before deciding anything.
        let fresh = self.link.is_none();
        self.link()?;
        let reply = match self.ask(&request) {
            Err(_) if !fresh => {
                self.link()?;
                self.ask(&request)
            }
            other => other,
        };
        match reply {
            Ok(Reply::Done) => {
                self.lent = true;
                self.older = None;
                Ok(())
            }
            Ok(Reply::Failed(why)) => bail!("{why}"),
            Ok(_) => bail!("An answer out of turn"),
            Err(error) => {
                // Connected, and the pipe went at the request: a copy that
                // does not know it.
                eprintln!(
                    "The service's SYSTEM copy is from an earlier version; typing only past elevated windows through it"
                );
                self.older = Some(Instant::now());
                self.tried = None;
                Err(error)
            }
        }
    }
    /// Let go of whatever the helper held down through the SYSTEM copy.
    pub(crate) fn release(&mut self) {
        if self.link.is_some() && std::mem::take(&mut self.lent) {
            let _ = self.ask(&Request::Release);
        }
    }
    /// The secure desktop is gone: forget its picture too.
    pub(crate) fn leave(&mut self) {
        self.release();
        self.base = None;
    }
}

/// Whether the service's SYSTEM copy is there to show this process the
/// secure desktop.
pub fn served() -> bool {
    connect().is_ok()
}

fn connect() -> Result<Link> {
    let session = system::own_session().context("Cannot tell which session this is")?;
    let pipe = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(pipe_name(session))
        .context("DeskVNC Support's service is not serving the secure desktop")?;
    ensure!(
        trusted_pipe(pipe.as_raw_handle() as HANDLE),
        "The secure desktop pipe is not served by DeskVNC Support's service"
    );
    Ok(Link {
        reader: BufReader::with_capacity(PIPE_BUFFER as usize, pipe.try_clone()?),
        writer: BufWriter::with_capacity(64 * 1024, pipe),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows_sys::Win32::Foundation::ERROR_INVALID_OWNER;

    fn pipe(name: &str, sddl: Option<&str>) -> std::io::Result<File> {
        let mut descriptor: PSECURITY_DESCRIPTOR = std::ptr::null_mut();
        if let Some(sddl) = sddl {
            let sddl = wide(sddl);
            // SAFETY: a NUL terminated string; freed below.
            let ok = unsafe {
                ConvertStringSecurityDescriptorToSecurityDescriptorW(
                    sddl.as_ptr(),
                    SDDL_REVISION_1,
                    &mut descriptor,
                    std::ptr::null_mut(),
                )
            };
            assert_ne!(ok, 0, "{}", std::io::Error::last_os_error());
        }
        let attributes = SECURITY_ATTRIBUTES {
            nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32,
            lpSecurityDescriptor: descriptor,
            bInheritHandle: 0,
        };
        let name = wide(name);
        // SAFETY: the name and attributes outlive the call.
        let handle = unsafe {
            CreateNamedPipeW(
                name.as_ptr(),
                PIPE_ACCESS_DUPLEX | FILE_FLAG_FIRST_PIPE_INSTANCE,
                PIPE_TYPE_BYTE | PIPE_WAIT | PIPE_REJECT_REMOTE_CLIENTS,
                1,
                4096,
                4096,
                0,
                &attributes,
            )
        };
        let error = std::io::Error::last_os_error();
        if !descriptor.is_null() {
            // SAFETY: allocated above.
            unsafe {
                LocalFree(descriptor);
            }
        }
        if handle == INVALID_HANDLE_VALUE {
            return Err(error);
        }
        Ok(file(handle))
    }

    fn name(what: &str) -> String {
        format!(r"\\.\pipe\boundary-test-{what}-{}", std::process::id())
    }

    #[test]
    fn a_pipe_made_by_this_account_is_not_taken_for_the_system_copy() {
        let name = name("posing");
        let _server = pipe(&name, None).unwrap();
        let client = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open(&name)
            .unwrap();
        let handle = client.as_raw_handle() as HANDLE;
        let mut session = u32::MAX;
        // SAFETY: an open pipe and a valid out pointer.
        assert_ne!(
            unsafe { GetNamedPipeServerSessionId(handle, &mut session) },
            0,
            "the server's session can be read from the pipe at any integrity level"
        );
        assert_eq!(Some(session), system::own_session());
        if own_integrity() < 0x4000 {
            assert!(!owned_by_system(handle));
            assert!(!trusted_pipe(handle));
        }
    }

    #[test]
    fn a_publisher_is_read_from_a_trusted_signature_only() {
        let windows = std::env::var("SystemRoot").unwrap_or_else(|_| r"C:\Windows".into());
        let system = Path::new(&windows).join("System32");
        // Windows' own programs are signed by Microsoft, through a catalog
        // or in the file. One signed in the file is what is asked here.
        let signed = ["ntoskrnl.exe", "explorer.exe", "notepad.exe"]
            .iter()
            .map(|p| system.join(p))
            .chain(std::iter::once(Path::new(&windows).join("explorer.exe")))
            .filter_map(|p| signer(&p))
            .collect::<Vec<_>>();
        assert!(
            signed
                .iter()
                .all(|(subject, issuer)| { !subject.is_empty() && !issuer.is_empty() })
        );
        eprintln!("{} of Windows' programs read as signed", signed.len());
        // A test build is never signed, so nothing is taken for its
        // publisher's.
        let own = std::env::current_exe().unwrap();
        assert!(signer(&own).is_none());
        assert!(!same_publisher(&system.join("cmd.exe")).unwrap());
    }

    #[test]
    fn only_the_system_account_can_make_the_pipe_its_own() {
        let name = name("owner");
        let made = pipe(&name, Some(&pipe_security("WD")));
        if own_integrity() >= 0x4000 {
            assert!(made.is_ok());
        } else {
            assert_eq!(
                made.err().and_then(|e| e.raw_os_error()),
                Some(ERROR_INVALID_OWNER as i32)
            );
        }
    }
}
