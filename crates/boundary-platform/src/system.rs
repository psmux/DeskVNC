//! Windows before anyone signs in.
//!
//! The sign in screen belongs to no user, so nothing a user starts can show
//! it. A service, running as SYSTEM, watches the console and starts a copy of
//! the support app in the console session, also as SYSTEM, while nobody is
//! signed in there or the session is locked. That copy draws and types on
//! whichever desktop has the input, which at the sign in screen and the lock
//! screen is Winlogon rather than Default.

use anyhow::{Context, Result, bail};
use std::ffi::c_void;
use std::path::Path;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, Ordering};
use windows_sys::Win32::Foundation::{CloseHandle, GENERIC_ALL, HANDLE, NO_ERROR, WAIT_TIMEOUT};
use windows_sys::Win32::Security::{
    DuplicateTokenEx, SecurityImpersonation, SetTokenInformation, TOKEN_ALL_ACCESS, TokenPrimary,
    TokenSessionId,
};
use windows_sys::Win32::System::RemoteDesktop::{
    ProcessIdToSessionId, WTS_CURRENT_SERVER_HANDLE, WTSFreeMemory, WTSGetActiveConsoleSessionId,
    WTSINFOEXW, WTSQuerySessionInformationW, WTSSessionInfoEx,
};
use windows_sys::Win32::System::Services::{
    RegisterServiceCtrlHandlerExW, SERVICE_ACCEPT_SHUTDOWN, SERVICE_ACCEPT_STOP,
    SERVICE_CONTROL_SHUTDOWN, SERVICE_CONTROL_STOP, SERVICE_RUNNING, SERVICE_STATUS,
    SERVICE_STATUS_CURRENT_STATE, SERVICE_STATUS_HANDLE, SERVICE_STOPPED, SERVICE_TABLE_ENTRYW,
    SERVICE_WIN32_OWN_PROCESS, SetServiceStatus, StartServiceCtrlDispatcherW,
};
use windows_sys::Win32::System::StationsAndDesktops::{
    CloseDesktop, GetUserObjectInformationW, HDESK, OpenInputDesktop, SetThreadDesktop, UOI_NAME,
};
use windows_sys::Win32::System::Threading::{
    CREATE_NO_WINDOW, CREATE_UNICODE_ENVIRONMENT, CreateProcessAsUserW, GetCurrentProcess,
    GetCurrentProcessId, OpenProcessToken, PROCESS_INFORMATION, STARTUPINFOW, TerminateProcess,
    WaitForSingleObject,
};

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(Some(0)).collect()
}

/// The session on the physical screen.
pub struct Console {
    pub session: u32,
    /// Somebody is signed in to it.
    pub signed_in: bool,
    /// It shows the lock screen, which like the sign in screen is on the
    /// secure desktop where a person's own programs cannot see.
    pub locked: bool,
}

/// Keep this process's own standard input, output and error from passing
/// to every program it starts. Windows hands a new process every handle
/// that may be inherited, not only the ones given to it, so an app started
/// from `--update-installed` or `--set-up` held the pipes DeskVNC reads
/// those runs' answers from, and DeskVNC waited for as long as that app
/// ran. A handle given to a child on purpose is still passed: the standard
/// library makes its own inheritable copy for that.
pub fn keep_std_handles_to_self() {
    use windows_sys::Win32::Foundation::{
        HANDLE_FLAG_INHERIT, INVALID_HANDLE_VALUE, SetHandleInformation,
    };
    use windows_sys::Win32::System::Console::{
        GetStdHandle, STD_ERROR_HANDLE, STD_INPUT_HANDLE, STD_OUTPUT_HANDLE,
    };
    for which in [STD_INPUT_HANDLE, STD_OUTPUT_HANDLE, STD_ERROR_HANDLE] {
        // SAFETY: GetStdHandle only reads this process's table, and the flag
        // is changed on a handle it returned, which stays open.
        unsafe {
            let handle = GetStdHandle(which);
            if !handle.is_null() && handle != INVALID_HANDLE_VALUE {
                SetHandleInformation(handle, HANDLE_FLAG_INHERIT, 0);
            }
        }
    }
}

/// The console session, or `None` while there is none, as during a switch.
pub fn console() -> Option<Console> {
    // SAFETY: no arguments.
    let session = unsafe { WTSGetActiveConsoleSessionId() };
    if session == u32::MAX {
        return None;
    }
    let mut buffer: *mut u16 = std::ptr::null_mut();
    let mut bytes = 0u32;
    // SAFETY: the out pointers are valid; the buffer is freed below.
    let ok = unsafe {
        WTSQuerySessionInformationW(
            WTS_CURRENT_SERVER_HANDLE,
            session,
            WTSSessionInfoEx,
            &mut buffer,
            &mut bytes,
        )
    };
    if ok == 0 {
        return None;
    }
    let buffer = std::ptr::NonNull::new(buffer)?;
    // SAFETY: on success WTSQuerySessionInformationW hands back a buffer of
    // `bytes` bytes that stays valid until WTSFreeMemory, called right after.
    let state = unsafe { session_state(buffer.cast::<u8>().as_ptr(), bytes as usize) };
    // SAFETY: the buffer came from WTSQuerySessionInformationW and is freed
    // once, here, after the last read above.
    unsafe { WTSFreeMemory(buffer.as_ptr().cast()) };
    let (signed_in, locked) = state?;
    Some(Console {
        session,
        signed_in,
        locked,
    })
}

/// Whether somebody is signed in and whether the session is locked, read from
/// the `WTSSessionInfoEx` answer at `buffer`, or `None` when the answer is too
/// short to hold a `WTSINFOEXW` or is not the level 1 form this reads.
///
/// The record is copied out with an unaligned read rather than referenced in
/// place, and its length is checked first, so a short or oddly aligned buffer
/// is refused instead of read past its end.
///
/// # Safety
///
/// `buffer` must be valid for reads of `bytes` bytes.
unsafe fn session_state(buffer: *const u8, bytes: usize) -> Option<(bool, bool)> {
    if bytes < std::mem::size_of::<WTSINFOEXW>() {
        return None;
    }
    // SAFETY: the caller vouches for `bytes` readable bytes, and there are at
    // least as many as a WTSINFOEXW, which is plain data valid for any bits.
    let info = unsafe { std::ptr::read_unaligned(buffer.cast::<WTSINFOEXW>()) };
    if info.Level != 1 {
        return None;
    }
    // SAFETY: Level 1 says the union holds WTSInfoExLevel1.
    let level = unsafe { info.Data.WTSInfoExLevel1 };
    let signed_in = level.UserName[0] != 0;
    // WTS_SESSIONSTATE_LOCK is 0; UNLOCK is 1 and UNKNOWN is -1.
    let locked = level.SessionFlags == 0;
    Some((signed_in, locked))
}

/// The session this process runs in.
pub fn own_session() -> Option<u32> {
    let mut session = 0u32;
    // SAFETY: a valid out pointer.
    (unsafe { ProcessIdToSessionId(GetCurrentProcessId(), &mut session) } != 0).then_some(session)
}

/// A process started by [`spawn_in_session`].
pub struct Child(HANDLE);
// SAFETY: a process handle may be used from any thread.
unsafe impl Send for Child {}
impl Child {
    pub fn running(&self) -> bool {
        // SAFETY: the handle is open for as long as self.
        unsafe { WaitForSingleObject(self.0, 0) == WAIT_TIMEOUT }
    }
    pub fn kill(&self) {
        // SAFETY: as above.
        unsafe {
            TerminateProcess(self.0, 0);
        }
    }
    /// End it and wait up to `most` for it to be gone, so whatever it held
    /// (the claim on the ID, its port) is free before anything else starts.
    /// Whether it is gone.
    pub fn end(&self, most: std::time::Duration) -> bool {
        self.kill();
        // SAFETY: the handle is open for as long as self.
        unsafe {
            WaitForSingleObject(self.0, most.as_millis().min(u32::MAX as u128) as u32)
                != WAIT_TIMEOUT
        }
    }
}
impl Drop for Child {
    fn drop(&mut self) {
        // SAFETY: closed once, here.
        unsafe {
            CloseHandle(self.0);
        }
    }
}

/// Start `exe` with `args` in `session`, as SYSTEM, with `env` added to this
/// process's environment. Only a SYSTEM service may do this.
pub fn spawn_in_session(
    session: u32,
    exe: &Path,
    args: &str,
    env: &[(&str, &str)],
) -> Result<Child> {
    let mut token: HANDLE = std::ptr::null_mut();
    let mut primary: HANDLE = std::ptr::null_mut();
    // SAFETY: valid out pointers; each handle is closed below.
    unsafe {
        if OpenProcessToken(GetCurrentProcess(), TOKEN_ALL_ACCESS, &mut token) == 0 {
            bail!(
                "Cannot read this service's token: {}",
                std::io::Error::last_os_error()
            );
        }
        let duplicated = DuplicateTokenEx(
            token,
            TOKEN_ALL_ACCESS,
            std::ptr::null(),
            SecurityImpersonation,
            TokenPrimary,
            &mut primary,
        );
        CloseHandle(token);
        if duplicated == 0 {
            bail!(
                "Cannot copy this service's token: {}",
                std::io::Error::last_os_error()
            );
        }
    }
    struct Token(HANDLE);
    impl Drop for Token {
        fn drop(&mut self) {
            // SAFETY: closed once, here.
            unsafe {
                CloseHandle(self.0);
            }
        }
    }
    let primary = Token(primary);
    // SAFETY: a u32 session id, as TokenSessionId takes.
    let moved = unsafe {
        SetTokenInformation(
            primary.0,
            TokenSessionId,
            (&session as *const u32).cast(),
            4,
        )
    };
    if moved == 0 {
        bail!(
            "Cannot move to session {session}: {}",
            std::io::Error::last_os_error()
        );
    }
    let mut block: Vec<u16> = Vec::new();
    for (key, value) in std::env::vars() {
        if env.iter().any(|(k, _)| k.eq_ignore_ascii_case(&key)) {
            continue;
        }
        block.extend(format!("{key}={value}").encode_utf16().chain(Some(0)));
    }
    for (key, value) in env {
        block.extend(format!("{key}={value}").encode_utf16().chain(Some(0)));
    }
    block.push(0);
    let mut line = wide(&format!("\"{}\" {args}", exe.display()));
    let mut desktop = wide("winsta0\\default");
    // SAFETY: a zeroed STARTUPINFOW with its size set is a valid one.
    let mut startup: STARTUPINFOW = unsafe { std::mem::zeroed() };
    startup.cb = std::mem::size_of::<STARTUPINFOW>() as u32;
    startup.lpDesktop = desktop.as_mut_ptr();
    // SAFETY: filled in by the call.
    let mut info: PROCESS_INFORMATION = unsafe { std::mem::zeroed() };
    // SAFETY: every buffer outlives the call; the command line is mutable as
    // the call requires.
    let started = unsafe {
        CreateProcessAsUserW(
            primary.0,
            std::ptr::null(),
            line.as_mut_ptr(),
            std::ptr::null(),
            std::ptr::null(),
            0,
            CREATE_UNICODE_ENVIRONMENT | CREATE_NO_WINDOW,
            block.as_ptr().cast::<c_void>(),
            std::ptr::null(),
            &startup,
            &mut info,
        )
    };
    if started == 0 {
        bail!(
            "Cannot start in session {session}: {}",
            std::io::Error::last_os_error()
        );
    }
    // SAFETY: the thread handle is not needed.
    unsafe {
        CloseHandle(info.hThread);
    }
    Ok(Child(info.hProcess))
}

static FOLLOW: AtomicBool = AtomicBool::new(false);

/// Make capture and input go to whichever desktop has the input, so a copy
/// running at the sign in screen sees Winlogon, and the desktop after it.
pub fn follow_input_desktop() {
    FOLLOW.store(true, Ordering::Relaxed);
}

thread_local! {
    static ATTACHED: std::cell::RefCell<Option<(HDESK, String)>> = const { std::cell::RefCell::new(None) };
}

/// Whether this process follows the input desktop, as the copies the
/// service starts do.
pub(crate) fn following() -> bool {
    FOLLOW.load(Ordering::Relaxed)
}

/// The name of a desktop handle, such as `Default` or `Winlogon`.
fn desktop_name(desk: HDESK) -> String {
    let mut name = [0u16; 128];
    let mut needed = 0u32;
    // SAFETY: the buffer and its size match.
    unsafe {
        GetUserObjectInformationW(
            desk as HANDLE,
            UOI_NAME,
            name.as_mut_ptr().cast(),
            (name.len() * 2) as u32,
            &mut needed,
        );
    }
    let end = name.iter().position(|&c| c == 0).unwrap_or(name.len());
    String::from_utf16_lossy(&name[..end])
}

/// The desktop a person works on. Every other one in the window station,
/// `Winlogon` above all, is a secure desktop.
const PERSON_DESKTOP: &str = "Default";

/// Whether the desktop with the input is the person's own: `Some(false)`
/// on the secure desktop, for a UAC prompt, the lock screen or the
/// Ctrl+Alt+Del screen, and `None` when that cannot be told.
///
/// A program the person runs is not allowed to open the secure desktop at
/// all, and that refusal is the answer here. Costs a few microseconds, so it
/// may be asked on every capture.
pub(crate) fn on_person_desktop() -> Option<bool> {
    use windows_sys::Win32::Foundation::{ERROR_ACCESS_DENIED, GetLastError};
    use windows_sys::Win32::System::StationsAndDesktops::DESKTOP_READOBJECTS;
    // SAFETY: the handle is closed below.
    let desk = unsafe { OpenInputDesktop(0, 0, DESKTOP_READOBJECTS) };
    if desk.is_null() {
        // SAFETY: no arguments.
        return (unsafe { GetLastError() } == ERROR_ACCESS_DENIED).then_some(false);
    }
    let own = desktop_name(desk).eq_ignore_ascii_case(PERSON_DESKTOP);
    // SAFETY: opened above and not kept.
    unsafe {
        CloseDesktop(desk);
    }
    Some(own)
}

/// Attach the calling thread to the input desktop, if it moved. Called before
/// every capture and every input event; a no op unless asked for. True when
/// the thread moved to another desktop just now.
pub(crate) fn on_input_desktop() -> bool {
    if !FOLLOW.load(Ordering::Relaxed) {
        return false;
    }
    // SAFETY: the handle is closed below unless it is kept for the thread.
    let desk = unsafe { OpenInputDesktop(0, 0, GENERIC_ALL) };
    if desk.is_null() {
        return false;
    }
    let name = desktop_name(desk);
    ATTACHED.with(|attached| {
        let mut attached = attached.borrow_mut();
        if attached
            .as_ref()
            .is_some_and(|(_, current)| *current == name)
        {
            // SAFETY: not kept.
            unsafe {
                CloseDesktop(desk);
            }
            return false;
        }
        // SAFETY: a thread with no windows of its own may switch desktops.
        if unsafe { SetThreadDesktop(desk) } == 0 {
            unsafe {
                CloseDesktop(desk);
            }
            return false;
        }
        let moved = attached.is_some();
        if let Some((old, _)) = attached.replace((desk, name)) {
            // SAFETY: the thread no longer uses it.
            unsafe {
                CloseDesktop(old);
            }
        }
        moved
    })
}

/// Whether the calling thread, following the input desktop, is on a secure
/// desktop rather than the person's own.
pub(crate) fn attached_secure() -> bool {
    ATTACHED.with(|attached| {
        attached
            .borrow()
            .as_ref()
            .is_some_and(|(_, name)| !name.eq_ignore_ascii_case(PERSON_DESKTOP))
    })
}

/// The desktop the calling thread last attached to, for the host's log.
pub fn attached_desktop() -> Option<String> {
    ATTACHED.with(|attached| attached.borrow().as_ref().map(|(_, name)| name.clone()))
}

static STOP: AtomicBool = AtomicBool::new(false);
static BODY: OnceLock<fn(&'static AtomicBool)> = OnceLock::new();
static STATUS: OnceLock<usize> = OnceLock::new();

fn report(state: SERVICE_STATUS_CURRENT_STATE) {
    let Some(&handle) = STATUS.get() else { return };
    let status = SERVICE_STATUS {
        dwServiceType: SERVICE_WIN32_OWN_PROCESS,
        dwCurrentState: state,
        dwControlsAccepted: if state == SERVICE_RUNNING {
            SERVICE_ACCEPT_STOP | SERVICE_ACCEPT_SHUTDOWN | SERVICE_ACCEPT_SESSIONCHANGE
        } else {
            0
        },
        dwWin32ExitCode: NO_ERROR,
        dwServiceSpecificExitCode: 0,
        dwCheckPoint: 0,
        dwWaitHint: 0,
    };
    // SAFETY: the handle came from RegisterServiceCtrlHandlerExW.
    unsafe {
        SetServiceStatus(handle as SERVICE_STATUS_HANDLE, &status);
    }
}

unsafe extern "system" fn control(code: u32, _: u32, _: *mut c_void, _: *mut c_void) -> u32 {
    if code == SERVICE_CONTROL_STOP || code == SERVICE_CONTROL_SHUTDOWN {
        STOP.store(true, Ordering::Relaxed);
        wake();
    }
    // Somebody signed in or out, locked or unlocked: the service looks at
    // once instead of at its next tick.
    if code == SERVICE_CONTROL_SESSIONCHANGE {
        wake();
    }
    NO_ERROR
}

/// What `SetServiceStatus` is told the service takes. Session changes are
/// how it hears of a sign in, a sign out, a lock and an unlock the moment
/// they happen.
const SERVICE_CONTROL_SESSIONCHANGE: u32 = 0x0000_000E;
const SERVICE_ACCEPT_SESSIONCHANGE: u32 = 0x0000_0080;

/// Set by [`wake`], taken by [`wait_for_change`].
static CHANGED: (std::sync::Mutex<bool>, std::sync::Condvar) =
    (std::sync::Mutex::new(false), std::sync::Condvar::new());

fn wake() {
    let (flag, ready) = &CHANGED;
    if let Ok(mut changed) = flag.lock() {
        *changed = true;
        ready.notify_all();
    }
}

/// Wait up to `most` for a session change or a stop. True when one came.
/// The service's loop waits here rather than sleeping, so a sign in is
/// acted on within milliseconds, and still looks at least every `most`.
pub fn wait_for_change(most: std::time::Duration) -> bool {
    let (flag, ready) = &CHANGED;
    let Ok(changed) = flag.lock() else {
        std::thread::sleep(most);
        return false;
    };
    match ready.wait_timeout_while(changed, most, |changed| !*changed) {
        Ok((mut changed, _)) => std::mem::take(&mut *changed),
        Err(_) => false,
    }
}

/// The full administrator token linked to a person's filtered one, when
/// they are an administrator working without elevation. A caller running as
/// SYSTEM gets a primary token it can start a program with.
fn linked_token(token: HANDLE) -> Option<HANDLE> {
    use windows_sys::Win32::Security::{
        GetTokenInformation, TOKEN_ELEVATION_TYPE, TOKEN_LINKED_TOKEN, TokenElevationType,
        TokenElevationTypeLimited, TokenLinkedToken,
    };
    let mut kind: TOKEN_ELEVATION_TYPE = 0;
    let mut size = 0u32;
    // SAFETY: the buffer and its size match.
    let ok = unsafe {
        GetTokenInformation(
            token,
            TokenElevationType,
            (&mut kind as *mut TOKEN_ELEVATION_TYPE).cast(),
            std::mem::size_of::<TOKEN_ELEVATION_TYPE>() as u32,
            &mut size,
        )
    };
    if ok == 0 || kind != TokenElevationTypeLimited {
        return None;
    }
    let mut linked = TOKEN_LINKED_TOKEN {
        LinkedToken: std::ptr::null_mut(),
    };
    // SAFETY: the buffer and its size match; the handle is the caller's.
    let ok = unsafe {
        GetTokenInformation(
            token,
            TokenLinkedToken,
            (&mut linked as *mut TOKEN_LINKED_TOKEN).cast(),
            std::mem::size_of::<TOKEN_LINKED_TOKEN>() as u32,
            &mut size,
        )
    };
    (ok != 0 && !linked.LinkedToken.is_null()).then_some(linked.LinkedToken)
}

/// Start `exe` with `args` as the person signed in to `session`, with their
/// own environment, on their desktop, as Windows would at sign in. Only a
/// SYSTEM service may do this. Used to start the app in the tray at once,
/// rather than when Windows gets to the programs it starts at sign in,
/// which can be two minutes later.
///
/// With `elevated`, and a person who is an administrator, it starts with
/// their full administrator token, the one a UAC prompt would hand over,
/// and so with no prompt. Windows links that token to the one the person
/// works with; a service running as SYSTEM may use it. A person who is not
/// an administrator has no such token, and the app starts as usual.
pub fn spawn_as_user(session: u32, exe: &Path, args: &str, elevated: bool) -> Result<Child> {
    use windows_sys::Win32::System::Environment::{
        CreateEnvironmentBlock, DestroyEnvironmentBlock,
    };
    use windows_sys::Win32::System::RemoteDesktop::WTSQueryUserToken;
    let mut token: HANDLE = std::ptr::null_mut();
    // SAFETY: a valid out pointer; closed below.
    if unsafe { WTSQueryUserToken(session, &mut token) } == 0 {
        bail!(
            "Cannot read the token of the person in session {session}: {}",
            std::io::Error::last_os_error()
        );
    }
    struct Token(HANDLE);
    impl Drop for Token {
        fn drop(&mut self) {
            // SAFETY: closed once, here.
            unsafe {
                CloseHandle(self.0);
            }
        }
    }
    let mut token = Token(token);
    if elevated && let Some(full) = linked_token(token.0) {
        token = Token(full);
    }
    let mut environment: *mut c_void = std::ptr::null_mut();
    // SAFETY: a valid token and out pointer; destroyed below.
    if unsafe { CreateEnvironmentBlock(&mut environment, token.0, 0) } == 0 {
        environment = std::ptr::null_mut();
    }
    let mut line = wide(&format!("\"{}\" {args}", exe.display()));
    let mut desktop = wide("winsta0\\default");
    let directory = exe.parent().map(|d| wide(&d.to_string_lossy()));
    // SAFETY: a zeroed STARTUPINFOW with its size set is a valid one.
    let mut startup: STARTUPINFOW = unsafe { std::mem::zeroed() };
    startup.cb = std::mem::size_of::<STARTUPINFOW>() as u32;
    startup.lpDesktop = desktop.as_mut_ptr();
    // SAFETY: filled in by the call.
    let mut info: PROCESS_INFORMATION = unsafe { std::mem::zeroed() };
    // SAFETY: every buffer outlives the call; the command line is mutable as
    // the call requires.
    let started = unsafe {
        CreateProcessAsUserW(
            token.0,
            std::ptr::null(),
            line.as_mut_ptr(),
            std::ptr::null(),
            std::ptr::null(),
            0,
            CREATE_UNICODE_ENVIRONMENT,
            environment,
            directory.as_ref().map_or(std::ptr::null(), |d| d.as_ptr()),
            &startup,
            &mut info,
        )
    };
    let error = std::io::Error::last_os_error();
    if !environment.is_null() {
        // SAFETY: made by CreateEnvironmentBlock above, destroyed once.
        unsafe {
            DestroyEnvironmentBlock(environment);
        }
    }
    if started == 0 {
        bail!("Cannot start the app for the person in session {session}: {error}");
    }
    // SAFETY: the thread handle is not needed.
    unsafe {
        CloseHandle(info.hThread);
    }
    Ok(Child(info.hProcess))
}

unsafe extern "system" fn service_main(_: u32, _: *mut *mut u16) {
    let name = wide(SERVICE);
    // SAFETY: the name is NUL terminated; `control` lives forever.
    let handle =
        unsafe { RegisterServiceCtrlHandlerExW(name.as_ptr(), Some(control), std::ptr::null()) };
    if handle.is_null() {
        return;
    }
    let _ = STATUS.set(handle as usize);
    report(SERVICE_RUNNING);
    if let Some(body) = BODY.get() {
        body(&STOP);
    }
    report(SERVICE_STOPPED);
}

/// The service's name, for `sc.exe` and the service control manager.
pub const SERVICE: &str = "DeskVNCSupport";

/// Run as the service: `body` runs until it returns, and is told through its
/// flag when Windows asks the service to stop. Fails when this process was
/// not started by the service control manager.
pub fn run_service(body: fn(&'static AtomicBool)) -> Result<()> {
    let _ = BODY.set(body);
    let mut name = wide(SERVICE);
    let table = [
        SERVICE_TABLE_ENTRYW {
            lpServiceName: name.as_mut_ptr(),
            lpServiceProc: Some(service_main),
        },
        SERVICE_TABLE_ENTRYW {
            lpServiceName: std::ptr::null_mut(),
            lpServiceProc: None,
        },
    ];
    // SAFETY: the table ends with a null entry and outlives the call, which
    // returns when the service stops.
    if unsafe { StartServiceCtrlDispatcherW(table.as_ptr()) } == 0 {
        return Err(std::io::Error::last_os_error()).context("Not started as a service");
    }
    Ok(())
}

/// This process runs in a remote desktop session, which has no display that
/// Desktop Duplication can show.
pub(crate) fn remote_session() -> bool {
    use windows_sys::Win32::UI::WindowsAndMessaging::{GetSystemMetrics, SM_REMOTESESSION};
    // SAFETY: no pointers.
    unsafe { GetSystemMetrics(SM_REMOTESESSION) != 0 }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn record(level: u32, user: &str, flags: i32) -> WTSINFOEXW {
        // SAFETY: WTSINFOEXW is plain data; all zero bits is a valid value.
        let mut info: WTSINFOEXW = unsafe { std::mem::zeroed() };
        info.Level = level;
        // SAFETY: writing the level 1 arm of a zeroed union.
        let one = unsafe { &mut info.Data.WTSInfoExLevel1 };
        for (dst, src) in one.UserName.iter_mut().zip(user.encode_utf16()) {
            *dst = src;
        }
        one.SessionFlags = flags;
        info
    }

    fn read(info: &WTSINFOEXW, bytes: usize) -> Option<(bool, bool)> {
        // SAFETY: `bytes` never exceeds the record's size in these tests.
        unsafe { session_state((info as *const WTSINFOEXW).cast(), bytes) }
    }

    #[test]
    fn reads_a_signed_in_locked_session() {
        let info = record(1, "alice", 0);
        assert_eq!(read(&info, size_of::<WTSINFOEXW>()), Some((true, true)));
    }

    #[test]
    fn reads_the_sign_in_screen() {
        let info = record(1, "", 1);
        assert_eq!(read(&info, size_of::<WTSINFOEXW>()), Some((false, false)));
    }

    #[test]
    fn refuses_a_short_answer() {
        let info = record(1, "alice", 0);
        assert_eq!(read(&info, size_of::<WTSINFOEXW>() - 1), None);
        assert_eq!(read(&info, 0), None);
    }

    #[test]
    fn refuses_a_level_it_does_not_know() {
        let info = record(2, "alice", 0);
        assert_eq!(read(&info, size_of::<WTSINFOEXW>()), None);
    }

    #[test]
    fn reads_from_an_unaligned_buffer() {
        let info = record(1, "bob", 0);
        let size = size_of::<WTSINFOEXW>();
        let mut bytes = vec![0u8; size + 1];
        // SAFETY: copying the record's bytes into a buffer one longer.
        unsafe {
            std::ptr::copy_nonoverlapping(
                (&info as *const WTSINFOEXW).cast::<u8>(),
                bytes.as_mut_ptr().add(1),
                size,
            );
        }
        // SAFETY: `size` bytes from offset 1 are inside the vector.
        let got = unsafe { session_state(bytes.as_ptr().add(1), size) };
        assert_eq!(got, Some((true, true)));
    }
}

/// A token handle, closed when dropped. Usable from any thread.
struct OwnedToken(HANDLE);
// SAFETY: a token handle may be used and closed from any thread.
unsafe impl Send for OwnedToken {}
// SAFETY: as above; nothing here changes the token.
unsafe impl Sync for OwnedToken {}
impl Drop for OwnedToken {
    fn drop(&mut self) {
        // SAFETY: closed once, here.
        unsafe {
            CloseHandle(self.0);
        }
    }
}

/// The person signed in to a session, as an account a helper's commands
/// and files run as while the copy the service starts answers (see
/// `boundary_session::tools::Account`). Made again for every request, so a
/// request never runs with the token of somebody who has since signed out.
pub struct PersonAccount {
    token: OwnedToken,
    environment: Vec<(String, String)>,
    elevated: bool,
}

/// The person signed in to `session`, with their full administrator token
/// when `elevated` and they have one. Only a SYSTEM service, or a program
/// it started as SYSTEM, may do this. Fails when nobody is signed in there.
pub fn person_account(session: u32, elevated: bool) -> Result<PersonAccount> {
    use windows_sys::Win32::System::Environment::{
        CreateEnvironmentBlock, DestroyEnvironmentBlock,
    };
    use windows_sys::Win32::System::RemoteDesktop::WTSQueryUserToken;
    let mut token: HANDLE = std::ptr::null_mut();
    // SAFETY: a valid out pointer; closed by OwnedToken.
    if unsafe { WTSQueryUserToken(session, &mut token) } == 0 {
        bail!(
            "Nobody is signed in on that computer, so commands and files wait until somebody is ({})",
            std::io::Error::last_os_error()
        );
    }
    let mut token = OwnedToken(token);
    let mut is_elevated = false;
    if elevated && let Some(full) = linked_token(token.0) {
        token = OwnedToken(full);
        is_elevated = true;
    }
    let mut block: *mut c_void = std::ptr::null_mut();
    // SAFETY: a valid token and out pointer; destroyed below.
    if unsafe { CreateEnvironmentBlock(&mut block, token.0, 0) } == 0 {
        bail!(
            "Cannot read the environment of the person signed in: {}",
            std::io::Error::last_os_error()
        );
    }
    // SAFETY: the block is a run of NUL terminated UTF-16 strings ending in
    // an empty one, as CreateEnvironmentBlock makes it.
    let environment = unsafe { environment_of(block.cast()) };
    // SAFETY: made above, destroyed once.
    unsafe {
        DestroyEnvironmentBlock(block);
    }
    Ok(PersonAccount {
        token,
        environment,
        elevated: is_elevated,
    })
}

/// The pairs in an environment block.
unsafe fn environment_of(mut at: *const u16) -> Vec<(String, String)> {
    let mut pairs = Vec::new();
    loop {
        let mut len = 0;
        // SAFETY: within the block, which ends with an empty string.
        while unsafe { *at.add(len) } != 0 {
            len += 1;
        }
        if len == 0 {
            return pairs;
        }
        // SAFETY: `len` units were just read.
        let text = String::from_utf16_lossy(unsafe { std::slice::from_raw_parts(at, len) });
        // Entries such as `=C:=C:\` start with `=`: the split skips that one.
        if let Some(split) = text[1..].find('=').map(|i| i + 1) {
            pairs.push((text[..split].to_string(), text[split + 1..].to_string()));
        }
        // SAFETY: past the terminating NUL, still within the block.
        at = unsafe { at.add(len + 1) };
    }
}

/// `environment` with `more` set over it, names compared as Windows does,
/// as a block for CreateProcess.
fn environment_block(environment: &[(String, String)], more: &[(String, String)]) -> Vec<u16> {
    let mut all: Vec<(String, String)> = environment
        .iter()
        .filter(|(name, _)| !more.iter().any(|(m, _)| m.eq_ignore_ascii_case(name)))
        .cloned()
        .collect();
    all.extend(more.iter().cloned());
    all.sort_by_key(|(name, _)| name.to_uppercase());
    let mut block = Vec::new();
    for (name, value) in all {
        block.extend(format!("{name}={value}").encode_utf16());
        block.push(0);
    }
    block.push(0);
    block
}

impl PersonAccount {
    fn variable(&self, name: &str) -> Option<&str> {
        self.environment
            .iter()
            .find(|(n, _)| n.eq_ignore_ascii_case(name))
            .map(|(_, v)| v.as_str())
            .filter(|v| !v.is_empty())
    }
}

impl boundary_session::tools::Account for PersonAccount {
    fn name(&self) -> String {
        let user = self.variable("USERNAME").unwrap_or("the person signed in");
        if self.elevated {
            format!("{user}, with full administrator rights")
        } else {
            user.to_string()
        }
    }

    fn home(&self) -> Result<std::path::PathBuf> {
        self.variable("USERPROFILE")
            .map(std::path::PathBuf::from)
            .context("The person signed in has no home folder")
    }

    fn start(
        &self,
        command: &str,
        dir: &Path,
        env: &[(String, String)],
    ) -> Result<boundary_session::tools::Started> {
        start_as(&self.token, &self.environment, command, dir, env)
    }

    fn act(&self, work: &mut dyn FnMut()) -> Result<()> {
        use windows_sys::Win32::Security::{ImpersonateLoggedOnUser, RevertToSelf};
        // SAFETY: a valid token. Undone below on this same thread.
        if unsafe { ImpersonateLoggedOnUser(self.token.0) } == 0 {
            bail!(
                "Cannot act as the person signed in: {}",
                std::io::Error::last_os_error()
            );
        }
        struct Revert;
        impl Drop for Revert {
            fn drop(&mut self) {
                // SAFETY: ends the impersonation begun above. A thread
                // that cannot go back to the system account must not be
                // handed to anything else, so the process ends instead.
                if unsafe { RevertToSelf() } == 0 {
                    std::process::abort();
                }
            }
        }
        let _revert = Revert;
        work();
        Ok(())
    }
}

/// A handle closed when dropped, unless taken.
struct Owned(HANDLE);
// SAFETY: a process or pipe handle may be used and closed from any thread.
unsafe impl Send for Owned {}
impl Owned {
    fn take(mut self) -> HANDLE {
        std::mem::replace(&mut self.0, std::ptr::null_mut())
    }
}
impl Drop for Owned {
    fn drop(&mut self) {
        if !self.0.is_null() {
            // SAFETY: closed once, here.
            unsafe {
                CloseHandle(self.0);
            }
        }
    }
}

/// A pipe whose `child` end alone is inherited.
fn pipe(child_reads: bool) -> Result<(Owned, Owned)> {
    use windows_sys::Win32::Foundation::{HANDLE_FLAG_INHERIT, SetHandleInformation};
    use windows_sys::Win32::Security::SECURITY_ATTRIBUTES;
    use windows_sys::Win32::System::Pipes::CreatePipe;
    let attributes = SECURITY_ATTRIBUTES {
        nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32,
        lpSecurityDescriptor: std::ptr::null_mut(),
        bInheritHandle: 1,
    };
    let (mut read, mut write): (HANDLE, HANDLE) = (std::ptr::null_mut(), std::ptr::null_mut());
    // SAFETY: valid out pointers; both ends are owned below.
    if unsafe { CreatePipe(&mut read, &mut write, &attributes, 0) } == 0 {
        bail!("Cannot make a pipe: {}", std::io::Error::last_os_error());
    }
    let (read, write) = (Owned(read), Owned(write));
    let (child, parent) = if child_reads {
        (read, write)
    } else {
        (write, read)
    };
    // SAFETY: a valid handle of this process.
    unsafe {
        SetHandleInformation(parent.0, HANDLE_FLAG_INHERIT, 0);
    }
    Ok((child, parent))
}

/// Start `cmd.exe /D /S /C "command"` with `token`, in the person's
/// environment with `env` over it, in `dir`, on their desktop, with no
/// window. Only its three pipe ends are handed to it, named in a handle
/// list, so it inherits nothing else this process has open.
fn start_as(
    token: &OwnedToken,
    environment: &[(String, String)],
    command: &str,
    dir: &Path,
    env: &[(String, String)],
) -> Result<boundary_session::tools::Started> {
    use std::os::windows::io::FromRawHandle;
    use windows_sys::Win32::System::Threading::{
        DeleteProcThreadAttributeList, EXTENDED_STARTUPINFO_PRESENT, GetExitCodeProcess, INFINITE,
        InitializeProcThreadAttributeList, LPPROC_THREAD_ATTRIBUTE_LIST,
        PROC_THREAD_ATTRIBUTE_HANDLE_LIST, STARTF_USESTDHANDLES, STARTUPINFOEXW,
        UpdateProcThreadAttribute,
    };
    let (stdin_child, stdin) = pipe(true)?;
    let (stdout_child, stdout) = pipe(false)?;
    let (stderr_child, stderr) = pipe(false)?;
    let inherited = [stdin_child.0, stdout_child.0, stderr_child.0];
    let mut size = 0usize;
    // SAFETY: asks only for the size.
    unsafe {
        InitializeProcThreadAttributeList(std::ptr::null_mut(), 1, 0, &mut size);
    }
    let mut list = vec![0u8; size];
    let attributes: LPPROC_THREAD_ATTRIBUTE_LIST = list.as_mut_ptr().cast();
    // SAFETY: the buffer is the size asked for; deleted below.
    if unsafe { InitializeProcThreadAttributeList(attributes, 1, 0, &mut size) } == 0 {
        bail!(
            "Cannot prepare the command's handles: {}",
            std::io::Error::last_os_error()
        );
    }
    struct List(LPPROC_THREAD_ATTRIBUTE_LIST);
    impl Drop for List {
        fn drop(&mut self) {
            // SAFETY: initialised above, deleted once.
            unsafe { DeleteProcThreadAttributeList(self.0) }
        }
    }
    let list_guard = List(attributes);
    // SAFETY: `inherited` outlives the process creation below.
    if unsafe {
        UpdateProcThreadAttribute(
            attributes,
            0,
            PROC_THREAD_ATTRIBUTE_HANDLE_LIST as usize,
            inherited.as_ptr().cast(),
            std::mem::size_of_val(&inherited),
            std::ptr::null_mut(),
            std::ptr::null(),
        )
    } == 0
    {
        bail!(
            "Cannot prepare the command's handles: {}",
            std::io::Error::last_os_error()
        );
    }
    let root = std::env::var("SystemRoot").unwrap_or_else(|_| r"C:\Windows".into());
    let shell = wide(&format!(r"{root}\System32\cmd.exe"));
    // `/S` takes the outer quotes off and leaves the command as written, as
    // the helper's tools expect (see boundary_session::tools).
    let mut line = wide(&format!("cmd.exe /D /S /C \"{command}\""));
    let mut desktop = wide("winsta0\\default");
    let directory = wide(&dir.to_string_lossy());
    let mut block = environment_block(environment, env);
    // SAFETY: zeroed is a valid STARTUPINFOEXW to fill in.
    let mut startup: STARTUPINFOEXW = unsafe { std::mem::zeroed() };
    startup.StartupInfo.cb = std::mem::size_of::<STARTUPINFOEXW>() as u32;
    startup.StartupInfo.lpDesktop = desktop.as_mut_ptr();
    startup.StartupInfo.dwFlags = STARTF_USESTDHANDLES;
    startup.StartupInfo.hStdInput = stdin_child.0;
    startup.StartupInfo.hStdOutput = stdout_child.0;
    startup.StartupInfo.hStdError = stderr_child.0;
    startup.lpAttributeList = attributes;
    // SAFETY: filled in by the call.
    let mut info: PROCESS_INFORMATION = unsafe { std::mem::zeroed() };
    // SAFETY: every buffer outlives the call; the command line is mutable as
    // the call requires.
    let started = unsafe {
        CreateProcessAsUserW(
            token.0,
            shell.as_ptr(),
            line.as_mut_ptr(),
            std::ptr::null(),
            std::ptr::null(),
            1,
            CREATE_NO_WINDOW | CREATE_UNICODE_ENVIRONMENT | EXTENDED_STARTUPINFO_PRESENT,
            block.as_mut_ptr().cast(),
            directory.as_ptr(),
            &startup.StartupInfo,
            &mut info,
        )
    };
    let error = std::io::Error::last_os_error();
    drop(list_guard);
    // The child has its own copies now; holding these would keep its
    // output open after it ends.
    drop((stdin_child, stdout_child, stderr_child));
    if started == 0 {
        bail!("Cannot start the command as the person signed in: {error}");
    }
    // SAFETY: the thread handle is not needed.
    unsafe {
        CloseHandle(info.hThread);
    }
    let process = Owned(info.hProcess);
    let file = |handle: Owned| {
        // SAFETY: a pipe end this process owns, handed over whole.
        unsafe { std::fs::File::from_raw_handle(handle.take().cast()) }
    };
    Ok(boundary_session::tools::Started {
        stdin: file(stdin),
        stdout: file(stdout),
        stderr: file(stderr),
        pid: info.dwProcessId,
        wait: Box::new(move || {
            // Taken whole, so the handle is closed when this ends.
            let process = process;
            // SAFETY: the process handle is open until `process` drops.
            unsafe {
                WaitForSingleObject(process.0, INFINITE);
                let mut code = 0u32;
                if GetExitCodeProcess(process.0, &mut code) == 0 {
                    return Err(std::io::Error::last_os_error());
                }
                Ok(code as i32)
            }
        }),
    })
}

#[cfg(test)]
mod person_tests {
    use super::*;

    #[test]
    fn helper_variables_go_over_the_persons_and_the_block_ends_twice() {
        let person = vec![
            ("Path".to_string(), r"C:\Windows".to_string()),
            ("USERPROFILE".to_string(), r"C:\Users\someone".to_string()),
        ];
        let block = environment_block(&person, &[("PATH".into(), r"C:\tools".into())]);
        let text = String::from_utf16(&block).unwrap();
        assert!(text.contains(r"PATH=C:\tools"));
        assert!(!text.contains(r"Path=C:\Windows"));
        assert!(text.ends_with("\0\0"));
        // SAFETY: a block made just above.
        let back = unsafe { environment_of(block.as_ptr()) };
        assert_eq!(back.len(), 2);
        assert!(
            back.iter()
                .any(|(n, v)| n == "USERPROFILE" && v == r"C:\Users\someone")
        );
    }
}
