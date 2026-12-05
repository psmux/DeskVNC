use std::io::ErrorKind;
use std::path::Path;

use agent_plane::local_listener::LocalListener;
use agent_plane::rpc::{serve_local, RequestHandler};
use agent_plane::wire::{encode, read_message, MSG_JSONRPC};
use serde_json::{json, Value};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::runtime::Handle;
use tokio_util::sync::CancellationToken;

#[cfg(windows)]
fn address(directory: &Path) -> std::path::PathBuf {
    let suite = directory.file_name().unwrap().to_string_lossy();
    format!(r"\\.\pipe\deskvnc-contract-{}-{suite}", std::process::id()).into()
}

#[cfg(unix)]
fn address(directory: &Path) -> std::path::PathBuf {
    directory.join("agent.sock")
}

async fn connect(path: &Path) -> impl AsyncRead + AsyncWrite + Unpin {
    #[cfg(windows)]
    {
        tokio::net::windows::named_pipe::ClientOptions::new()
            .open(path)
            .unwrap()
    }
    #[cfg(unix)]
    {
        tokio::net::UnixStream::connect(path).await.unwrap()
    }
}

#[tokio::test]
async fn listener_accepts_two_local_connections_and_rejects_a_second_owner() {
    let directory = tempfile::tempdir().unwrap();
    let path = address(directory.path());
    let runtime = Handle::current();
    let mut listener = LocalListener::bind(&path, &runtime).unwrap();
    assert!(
        matches!(LocalListener::bind(&path, &runtime), Err(error) if error.kind() == ErrorKind::AddrInUse)
    );

    for payload in [b"first", b"again"] {
        let mut client = connect(&path).await;
        let mut server = listener.accept().await.unwrap();
        client.write_all(payload).await.unwrap();
        let mut received = [0; 5];
        let read = server.read_exact(&mut received).await;
        // Some Unix kernels still report credentials for the closed duplicate
        // bind probe. In that case the first stream returns EOF.
        #[cfg(unix)]
        let read = match read {
            Err(error) if payload == b"first" && error.kind() == ErrorKind::UnexpectedEof => {
                listener
                    .accept()
                    .await
                    .unwrap()
                    .read_exact(&mut received)
                    .await
            }
            result => result,
        };
        read.unwrap();
        assert_eq!(&received, payload);
    }
}

#[derive(Default)]
struct CountCalls(u64);

impl RequestHandler for CountCalls {
    async fn dispatch(&mut self, _: &str, _: &Value) -> Result<Value, Value> {
        self.0 += 1;
        Ok(json!(self.0))
    }
}

async fn call(stream: &mut (impl AsyncRead + AsyncWrite + Unpin)) -> Value {
    let request = br#"{"jsonrpc":"2.0","method":"count","id":1}"#;
    stream
        .write_all(&encode(MSG_JSONRPC, request))
        .await
        .unwrap();
    let (kind, reply) = read_message(stream).await.unwrap().unwrap();
    assert_eq!(kind, MSG_JSONRPC);
    serde_json::from_slice::<Value>(&reply).unwrap()["result"].clone()
}

#[tokio::test]
async fn local_rpc_keeps_connection_state_separate_and_closes_on_stop() {
    let directory = tempfile::tempdir().unwrap();
    let path = address(directory.path());
    let listener = LocalListener::bind(&path, &Handle::current()).unwrap();
    let cancel = CancellationToken::new();
    let service = tokio::spawn(serve_local(listener, CountCalls::default, cancel.clone()));

    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        let mut first = connect(&path).await;
        assert_eq!(call(&mut first).await, 1);
        let mut second = connect(&path).await;
        assert_eq!(call(&mut second).await, 1);
        assert_eq!(call(&mut first).await, 2);

        cancel.cancel();
        service.await.unwrap();
        assert_eq!(first.read(&mut [0]).await.unwrap(), 0);
        assert_eq!(second.read(&mut [0]).await.unwrap(), 0);
    })
    .await
    .unwrap();
}

#[cfg(unix)]
#[tokio::test]
async fn listener_reuses_a_stale_socket_but_preserves_a_non_socket_file() {
    use std::fs;
    use std::os::unix::{fs::PermissionsExt, net::UnixListener};

    let directory = tempfile::tempdir().unwrap();
    let path = address(directory.path());
    fs::write(&path, b"unrelated").unwrap();
    let runtime = Handle::current();
    assert!(
        matches!(LocalListener::bind(&path, &runtime), Err(error) if error.kind() == ErrorKind::AddrInUse)
    );
    assert_eq!(fs::read(&path).unwrap(), b"unrelated");

    fs::remove_file(&path).unwrap();
    drop(UnixListener::bind(&path).unwrap());
    let _listener = LocalListener::bind(&path, &runtime).unwrap();
    assert_eq!(
        fs::metadata(&path).unwrap().permissions().mode() & 0o777,
        0o600
    );
}
