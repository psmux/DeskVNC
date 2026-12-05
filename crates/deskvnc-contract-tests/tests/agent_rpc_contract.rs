use agent_plane::{
    rpc::{serve, RequestHandler},
    wire::{encode, read_message, MSG_JSONRPC},
};
use serde_json::{json, Value};
use tokio::io::AsyncWriteExt;
use tokio_util::sync::CancellationToken;

#[derive(Default)]
struct Dispatcher {
    calls: usize,
}

impl RequestHandler for Dispatcher {
    async fn dispatch(&mut self, method: &str, params: &Value) -> Result<Value, Value> {
        self.calls += 1;
        match method {
            "count" => Ok(json!({ "calls": self.calls, "params": params })),
            "touch" => Ok(Value::Null),
            _ => Err(json!({ "code": -32601, "message": "method not found" })),
        }
    }
}

#[tokio::test]
async fn rpc_serves_notifications_and_replies_only_on_the_control_lane() {
    let (mut client, server) = tokio::io::duplex(8192);
    let cancel = CancellationToken::new();
    let task = tokio::spawn(serve(server, Dispatcher::default(), cancel.clone()));

    for (kind, frame) in [
        (9, &b"ignored"[..]),
        (MSG_JSONRPC, &br#"{"jsonrpc":"2.0","method":"touch"}"#[..]),
        (
            MSG_JSONRPC,
            &br#"{"jsonrpc":"2.0","method":"count","id":7}"#[..],
        ),
    ] {
        client.write_all(&encode(kind, frame)).await.unwrap();
    }
    let (kind, reply) = read_message(&mut client).await.unwrap().unwrap();
    assert_eq!(kind, MSG_JSONRPC);
    assert_eq!(
        serde_json::from_slice::<Value>(&reply).unwrap(),
        json!({
            "jsonrpc": "2.0", "id": 7, "result": { "calls": 2, "params": {} }
        })
    );

    client.write_all(&encode(MSG_JSONRPC, b"{")).await.unwrap();
    let (_, reply) = read_message(&mut client).await.unwrap().unwrap();
    let error = serde_json::from_slice::<Value>(&reply).unwrap();
    assert_eq!(error["error"]["code"], -32700);
    assert!(error["id"].is_null());

    cancel.cancel();
    task.await.unwrap().unwrap();
}
