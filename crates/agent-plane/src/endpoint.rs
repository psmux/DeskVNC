//! Address selection shared by the viewer and its local `dvv` client.

/// Address on which the viewer serves clients in its current session.
pub fn viewer_address() -> String {
    #[cfg(windows)]
    {
        windows_address(local_pipe::current_session())
    }
    #[cfg(not(windows))]
    {
        socket_address()
    }
}

/// Address reached by `dvv`, including the console fallback from session zero.
pub fn client_address() -> String {
    #[cfg(windows)]
    {
        windows_address(local_pipe::plane_session())
    }
    #[cfg(not(windows))]
    {
        socket_address()
    }
}

#[cfg(windows)]
fn windows_address(session: u32) -> String {
    let user = std::env::var("USERNAME").unwrap_or_default();
    local_pipe::plane_pipe_name(&user, session)
}

#[cfg(target_os = "macos")]
fn socket_address() -> String {
    let home = std::env::var("HOME").unwrap_or_default();
    format!("{home}/Library/Application Support/DeskVNCViewer/agent.sock")
}

#[cfg(target_os = "linux")]
fn socket_address() -> String {
    if let Ok(runtime) = std::env::var("XDG_RUNTIME_DIR") {
        let runtime = runtime.trim();
        if !runtime.is_empty() {
            return format!("{runtime}/deskvncviewer/agent.sock");
        }
    }
    let home = std::env::var("HOME").unwrap_or_default();
    format!("{home}/.local/share/DeskVNCViewer/agent.sock")
}

#[cfg(not(any(windows, target_os = "macos", target_os = "linux")))]
fn socket_address() -> String {
    "agent.sock".to_owned()
}
