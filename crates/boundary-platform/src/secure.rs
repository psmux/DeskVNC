//! The secure desktop while somebody is signed in, on Windows.
//!
//! A UAC prompt, the lock screen and the Ctrl+Alt+Del screen are drawn on
//! the secure desktop, which a program the person runs can neither see nor
//! type on. The app in the tray is such a program. So the service starts a
//! copy of the app as SYSTEM in the console session, which can, and serves
//! the screen and input from it over a pipe while, and only while, the input
//! desktop is not the person's own. The app in the tray keeps the session,
//! its stream and its encoder: it asks the SYSTEM copy for the picture and
//! hands it input until the person's desktop comes back, then captures
//! itself again. The helper sees no reconnect.
//!
//! Who may use the pipe:
//! * Only the person signed in to the console and SYSTEM may open it at all
//!   (its security descriptor), and never from another computer.
//! * The SYSTEM copy serves only a process in its own session whose program
//!   is the very same file as its own: the app in the tray, same version.
//! * It captures and types only while the input desktop is a secure one.
//!   On the person's own desktop it answers [`Reply::Normal`] and does
//!   nothing, so it cannot be used to type into elevated windows there.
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
    ConvertSidToStringSidW, ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1,
};
use windows_sys::Win32::Security::{
    GetTokenInformation, IsWellKnownSid, PSECURITY_DESCRIPTOR, SECURITY_ATTRIBUTES, TOKEN_QUERY,
    TOKEN_USER, TokenUser, WinLocalSystemSid,
};
use windows_sys::Win32::Storage::FileSystem::{FILE_FLAG_FIRST_PIPE_INSTANCE, PIPE_ACCESS_DUPLEX};
use windows_sys::Win32::System::Pipes::{
    ConnectNamedPipe, CreateNamedPipeW, GetNamedPipeClientProcessId, GetNamedPipeServerProcessId,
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

/// Whether the process at the other end of a pipe can be trusted as the
/// SYSTEM copy: in this session, and not a program of the person's own
/// account. Its token is out of the person's reach unless it is theirs; if
/// it can be read, it must be SYSTEM's.
fn trusted_server(pid: u32) -> bool {
    if process_session(pid) != system::own_session() {
        return false;
    }
    let Some(process) = open_process(pid) else {
        return false;
    };
    let mut token: HANDLE = std::ptr::null_mut();
    // SAFETY: a valid out pointer; closed below.
    if unsafe { OpenProcessToken(process.0, TOKEN_QUERY, &mut token) } == 0 {
        // Refused: a process of another account, here SYSTEM's.
        return true;
    }
    let token = Owned(token);
    is_system_token(token.0)
}

/// Whether a token is LocalSystem's.
fn is_system_token(token: HANDLE) -> bool {
    let mut needed = 0u32;
    // SAFETY: asking for the size only.
    unsafe { GetTokenInformation(token, TokenUser, std::ptr::null_mut(), 0, &mut needed) };
    if needed == 0 {
        return false;
    }
    let mut buffer = vec![0u64; (needed as usize).div_ceil(8)];
    // SAFETY: the buffer holds `needed` bytes, aligned for TOKEN_USER.
    let ok = unsafe {
        GetTokenInformation(
            token,
            TokenUser,
            buffer.as_mut_ptr().cast(),
            needed,
            &mut needed,
        )
    };
    if ok == 0 {
        return false;
    }
    // SAFETY: filled in above; the SID it points to is inside `buffer`.
    let user = unsafe { &*(buffer.as_ptr() as *const TOKEN_USER) };
    // SAFETY: a valid SID from the token.
    unsafe { IsWellKnownSid(user.User.Sid, WinLocalSystemSid) != 0 }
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
    // SYSTEM and the person signed in: read and write. Nobody else.
    let sddl = wide(&format!("D:P(A;;GA;;;SY)(A;;GRGW;;;{sid})"));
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
        same_program(&image)?,
        "{} is not this program, or another version of it",
        image.display()
    );
    eprintln!("Serving the secure desktop to {}", image.display());
    let mut reader = BufReader::with_capacity(64 * 1024, pipe.try_clone()?);
    let mut writer = BufWriter::with_capacity(PIPE_BUFFER as usize, pipe);
    let mut screen = Screen::default();
    while let Ok(request) = Request::read(&mut reader) {
        let reply = match request {
            Request::Capture { whole } => screen.capture(whole),
            Request::Input(input) => screen.input(input),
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
}
impl Screen {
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
        if let Err(reply) = self.secure() {
            return reply;
        }
        match self.desktop().and_then(|d| d.input(input)) {
            Ok(()) => Reply::Done,
            Err(e) => Reply::Failed(format!("{e:#}")),
        }
    }
    fn release(&mut self) {
        if let Some(desktop) = self.desktop.as_mut() {
            desktop.release();
        }
    }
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
}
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
        match self.ask(&Request::Input(input))? {
            Reply::Done => Ok(()),
            Reply::Normal => bail!("The person's own desktop is back"),
            Reply::Failed(why) => bail!("{why}"),
            _ => bail!("An answer out of turn"),
        }
    }
    /// Let go of whatever the helper held down on the secure desktop.
    pub(crate) fn release(&mut self) {
        if self.link.is_some() {
            let _ = self.ask(&Request::Release);
        }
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
    let mut pid = 0u32;
    // SAFETY: an open pipe and a valid out pointer.
    ensure!(
        unsafe { GetNamedPipeServerProcessId(pipe.as_raw_handle() as HANDLE, &mut pid) } != 0,
        "Cannot tell who serves the secure desktop"
    );
    ensure!(
        trusted_server(pid),
        "The secure desktop pipe is not served by DeskVNC Support's service"
    );
    Ok(Link {
        reader: BufReader::with_capacity(PIPE_BUFFER as usize, pipe.try_clone()?),
        writer: BufWriter::with_capacity(64 * 1024, pipe),
    })
}
