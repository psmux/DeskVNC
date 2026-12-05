//! The local, user-owned listener for the desktop agent service.

use std::{io, path::Path};
use tokio::runtime::Handle;

#[cfg(unix)]
pub type LocalStream = tokio::net::UnixStream;
#[cfg(windows)]
pub type LocalStream = tokio::net::windows::named_pipe::NamedPipeServer;

pub struct LocalListener {
    #[cfg(unix)]
    listener: tokio::net::UnixListener,
    #[cfg(unix)]
    owner_uid: u32,
    #[cfg(windows)]
    pipe: LocalStream,
    #[cfg(windows)]
    name: String,
}

impl LocalListener {
    /// Bind synchronously, including callers that are outside the reactor.
    #[cfg(unix)]
    pub fn bind(path: &Path, runtime: &Handle) -> io::Result<Self> {
        use std::fs;
        use std::os::unix::fs::{FileTypeExt, MetadataExt, PermissionsExt};
        use std::os::unix::net::{UnixListener, UnixStream};

        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        match fs::symlink_metadata(path) {
            Ok(metadata) if !metadata.file_type().is_socket() => return Err(in_use(path)),
            Ok(_) => match UnixStream::connect(path) {
                Ok(_) => return Err(in_use(path)),
                Err(error) if error.kind() == io::ErrorKind::ConnectionRefused => {
                    fs::remove_file(path)?;
                }
                Err(error) if error.kind() == io::ErrorKind::NotFound => {}
                Err(error) => return Err(error),
            },
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(error),
        }
        let listener = UnixListener::bind(path)?;
        fs::set_permissions(path, fs::Permissions::from_mode(0o600))?;
        let owner_uid = fs::metadata(path)?.uid();
        listener.set_nonblocking(true)?;
        let _entered = runtime.enter();
        let listener = tokio::net::UnixListener::from_std(listener)?;
        Ok(Self {
            listener,
            owner_uid,
        })
    }

    /// Bind the first pipe instance with the existing owner-only ACL.
    #[cfg(windows)]
    pub fn bind(path: &Path, runtime: &Handle) -> io::Result<Self> {
        let name = path.to_str().ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::InvalidInput,
                "the agent pipe name must be Unicode",
            )
        })?;
        let _entered = runtime.enter();
        let pipe = local_pipe::create(name, true).map_err(|error| {
            if error.kind() == io::ErrorKind::PermissionDenied {
                in_use(path)
            } else {
                error
            }
        })?;
        Ok(Self {
            pipe,
            name: name.to_owned(),
        })
    }

    #[cfg(unix)]
    pub async fn accept(&mut self) -> io::Result<LocalStream> {
        loop {
            let (stream, _) = self.listener.accept().await?;
            let peer = match stream.peer_cred() {
                // A short-lived client such as bind's liveness probe can close
                // before macOS can read its credentials.
                Err(error) if error.kind() == io::ErrorKind::NotConnected => continue,
                result => result?,
            };
            if peer.uid() != self.owner_uid {
                return Err(io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    "the agent connection belongs to another user",
                ));
            }
            tracing::info!(uid = peer.uid(), "agent attached over dvvp.v1");
            return Ok(stream);
        }
    }

    #[cfg(windows)]
    pub async fn accept(&mut self) -> io::Result<LocalStream> {
        self.pipe.connect().await?;
        let next = local_pipe::create(&self.name, false)?;
        tracing::info!("agent attached over dvvp.v1");
        Ok(std::mem::replace(&mut self.pipe, next))
    }
}

fn in_use(path: &Path) -> io::Error {
    io::Error::new(
        io::ErrorKind::AddrInUse,
        format!(
            "the agent listener address is already in use at {}",
            path.display()
        ),
    )
}
