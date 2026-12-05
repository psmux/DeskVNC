//! JSON-RPC message handling over a dvvp.v1 stream.

use std::{future::Future, io};

use serde_json::{json, Value};
use tokio::io::{AsyncRead, AsyncWrite, AsyncWriteExt};
use tokio_util::sync::CancellationToken;

use crate::wire::{encode, read_message, MSG_JSONRPC};

#[cfg(any(unix, windows))]
use crate::local_listener::LocalListener;

/// A connection's request dispatcher and authorization state.
pub trait RequestHandler {
    /// Return a result or the JSON-RPC error object for a single method.
    fn dispatch(
        &mut self,
        method: &str,
        params: &Value,
    ) -> impl Future<Output = Result<Value, Value>> + Send;
}

/// Accept local clients and create an independent request handler for each.
#[cfg(any(unix, windows))]
pub async fn serve_local<H: RequestHandler + Send + 'static>(
    mut listener: LocalListener,
    new_handler: impl Fn() -> H,
    cancel: CancellationToken,
) {
    loop {
        tokio::select! {
            _ = cancel.cancelled() => return,
            accepted = listener.accept() => match accepted {
                Ok(stream) => {
                    let handler = new_handler();
                    let cancel = cancel.clone();
                    tokio::spawn(async move {
                        if let Err(error) = serve(stream, handler, cancel).await {
                            tracing::debug!(%error, "agent connection ended");
                        }
                    });
                }
                Err(error) => {
                    tracing::warn!(%error, "the agent listener could not accept, trying again");
                    tokio::select! {
                        _ = cancel.cancelled() => return,
                        _ = tokio::time::sleep(std::time::Duration::from_millis(250)) => {}
                    }
                }
            },
        }
    }
}

/// Serve a single stream, ignoring future envelope types and replying to requests with IDs.
pub async fn serve(
    stream: impl AsyncRead + AsyncWrite,
    mut handler: impl RequestHandler,
    cancel: CancellationToken,
) -> io::Result<()> {
    let (mut reader, mut writer) = tokio::io::split(stream);
    loop {
        let message = tokio::select! {
            _ = cancel.cancelled() => return Ok(()),
            message = read_message(&mut reader) => message?,
        };
        let Some((kind, payload)) = message else {
            return Ok(());
        };
        if kind != MSG_JSONRPC {
            continue;
        }
        let Some(reply) = handle_one(&mut handler, &payload).await else {
            continue;
        };
        let encoded = serde_json::to_vec(&reply).map_err(io::Error::other)?;
        tokio::select! {
            _ = cancel.cancelled() => return Ok(()),
            result = async {
                writer.write_all(&encode(MSG_JSONRPC, &encoded)).await?;
                writer.flush().await
            } => result?,
        }
    }
}

async fn handle_one(handler: &mut impl RequestHandler, payload: &[u8]) -> Option<Value> {
    let request: Value = match serde_json::from_slice(payload) {
        Ok(request) => request,
        Err(error) => {
            return Some(json!({
                "jsonrpc": "2.0",
                "id": Value::Null,
                "error": { "code": -32700, "message": format!("that was not JSON: {error}") },
            }))
        }
    };
    let method = request
        .get("method")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let params = request.get("params").cloned().unwrap_or_else(|| json!({}));
    let answer = handler.dispatch(method, &params).await;
    let id = request.get("id")?;
    Some(match answer {
        Ok(result) => json!({ "jsonrpc": "2.0", "id": id, "result": result }),
        Err(error) => json!({ "jsonrpc": "2.0", "id": id, "error": error }),
    })
}
