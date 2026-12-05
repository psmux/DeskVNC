//! Coordinates viewer launches within one user's application directory.
#![deny(unsafe_code)]

use std::fs::{self, File, OpenOptions, TryLockError};
use std::io;
use std::path::{Path, PathBuf};

#[cfg(windows)]
#[allow(unsafe_code)]
mod windows;

#[cfg(windows)]
pub use windows::{activate_window, show_minimized};

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum LaunchMode {
    Foreground,
    Background,
}

pub enum Launch {
    Primary(Instance),
    AlreadyRunning,
}

/// Keeps the OS lock until the running application drops this guard.
pub struct Instance {
    // The owner record is removed before the lock is released.
    #[cfg(windows)]
    _foreground_owner: windows::ForegroundOwner,
    _lock: File,
    activation: PathBuf,
}

impl Instance {
    /// Claim the viewer in this directory. Foreground launches notify an existing owner.
    pub fn claim(directory: &Path, mode: LaunchMode) -> io::Result<Launch> {
        // A console login and an RDP login can use the same profile directory.
        #[cfg(windows)]
        let session_directory =
            directory.join(format!("session-{}", local_pipe::current_session()));
        #[cfg(windows)]
        let directory = session_directory.as_path();
        fs::create_dir_all(directory)?;
        // Keep this file in place. Unlinking a locked file on Unix would let
        // a second process recreate it and lock a different inode.
        let lock = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(directory.join("viewer.lock"))?;
        let activation = directory.join("viewer.activate");
        match lock.try_lock() {
            Ok(()) => Self::own(lock, activation),
            Err(TryLockError::Error(error)) => Err(error),
            Err(TryLockError::WouldBlock) if mode == LaunchMode::Foreground => {
                #[cfg(windows)]
                windows::permit_primary_foreground(&activation.with_extension("pid"));
                match OpenOptions::new()
                    .write(true)
                    .create_new(true)
                    .open(&activation)
                {
                    Ok(_) => {}
                    Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
                    Err(error) => return Err(error),
                }
                // The first process may have quit before this request arrived.
                match lock.try_lock() {
                    Ok(()) => Self::own(lock, activation),
                    Err(TryLockError::WouldBlock) => Ok(Launch::AlreadyRunning),
                    Err(TryLockError::Error(error)) => Err(error),
                }
            }
            Err(TryLockError::WouldBlock) => Ok(Launch::AlreadyRunning),
        }
    }

    fn own(lock: File, activation: PathBuf) -> io::Result<Launch> {
        Ok(Launch::Primary(Self {
            #[cfg(windows)]
            _foreground_owner: windows::ForegroundOwner::publish(activation.with_extension("pid"))?,
            _lock: lock,
            activation,
        }))
    }

    /// Consume one request. Repeated launches can share the same request.
    pub fn take_activation(&self) -> io::Result<bool> {
        match fs::remove_file(&self.activation) {
            Ok(()) => Ok(true),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
            Err(error) => Err(error),
        }
    }
}
