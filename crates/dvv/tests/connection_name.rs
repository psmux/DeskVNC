//! A limb is called a connection now, and the old names keep working.
//!
//! `dvv_connections` is the listed tool and `connectionId` the argument. For a
//! couple of releases `dvv_limbs` still answers without being listed,
//! `limbId` is still read, and every id in a result is given under both names,
//! so a script written before the rename runs unchanged.

mod common;

use common::{error_code, fake_plane, open, structured, Client};
use serde_json::json;

#[tokio::test]
async fn connections_is_listed_and_limbs_is_not_but_both_answer() {
    let (_source, plane) = fake_plane();
    let limb = open(&plane, "h_lab01", false);
    let mut client = Client::connect(plane);

    let listed = client.call("tools/list", json!({})).await;
    let names: Vec<&str> = listed["result"]["tools"]
        .as_array()
        .expect("a tool list")
        .iter()
        .filter_map(|tool| tool["name"].as_str())
        .collect();
    assert!(names.contains(&"dvv_connections"), "{names:?}");
    assert!(!names.contains(&"dvv_limbs"), "{names:?}");

    let new = client.tool("dvv_connections", json!({})).await;
    assert_eq!(error_code(&new), None, "{new}");
    assert_eq!(
        structured(&new)["connections"][0]["connection_id"],
        limb,
        "{new}"
    );
    assert_eq!(structured(&new)["connections"][0]["limb_id"], limb, "{new}");

    // The older name answers in its older shape, so a script that read
    // `limbs` from it still finds them there.
    let old = client.tool("dvv_limbs", json!({})).await;
    assert_eq!(error_code(&old), None, "{old}");
    assert_eq!(structured(&old)["limbs"][0]["limb_id"], limb, "{old}");
    assert_eq!(structured(&old)["limbs"][0]["connection_id"], limb, "{old}");
}

#[tokio::test]
async fn connection_id_and_the_older_limb_id_both_select_a_connection() {
    let (_source, plane) = fake_plane();
    let first = open(&plane, "h_lab01", false);
    let second = open(&plane, "h_lab02", false);
    let mut client = Client::connect(plane);

    // Two are open, so the selector has to name one: neither name may be
    // ignored and fall back to a default.
    let by_new = client
        .tool("dvv_signals", json!({ "connectionId": second }))
        .await;
    assert_eq!(error_code(&by_new), None, "{by_new}");
    assert_eq!(structured(&by_new)["connectionId"], second, "{by_new}");
    assert_eq!(structured(&by_new)["limbId"], second, "{by_new}");

    let by_old = client.tool("dvv_signals", json!({ "limbId": first })).await;
    assert_eq!(error_code(&by_old), None, "{by_old}");
    assert_eq!(structured(&by_old)["connectionId"], first, "{by_old}");
    assert_eq!(structured(&by_old)["limbId"], first, "{by_old}");

    // Both, agreeing, is fine.
    let both = client
        .tool(
            "dvv_signals",
            json!({ "connectionId": first, "limbId": first }),
        )
        .await;
    assert_eq!(error_code(&both), None, "{both}");
    assert_eq!(structured(&both)["connectionId"], first, "{both}");
}

#[tokio::test]
async fn connection_id_and_limb_id_that_disagree_are_refused() {
    let (_source, plane) = fake_plane();
    let first = open(&plane, "h_lab01", false);
    let second = open(&plane, "h_lab02", false);
    let mut client = Client::connect(plane);

    let refused = client
        .tool(
            "dvv_status",
            json!({ "connectionId": first, "limbId": second }),
        )
        .await;
    assert_eq!(error_code(&refused), Some("BAD_REQUEST"), "{refused}");
    let message = structured(&refused)["message"].as_str().expect("a message");
    assert!(message.contains("different connections"), "{message}");
}

#[tokio::test]
async fn close_takes_either_name_and_answers_with_both() {
    let (_source, plane) = fake_plane();
    let limb = open(&plane, "h_lab01", false);
    let mut client = Client::connect(plane.clone());

    let closed = client
        .tool("dvv_close", json!({ "connectionId": limb }))
        .await;
    assert_eq!(error_code(&closed), None, "{closed}");
    assert_eq!(structured(&closed)["connectionId"], limb, "{closed}");
    assert_eq!(structured(&closed)["limbId"], limb, "{closed}");
    assert!(plane.limbs().is_empty());

    let missing = client.tool("dvv_close", json!({})).await;
    assert_eq!(error_code(&missing), Some("BAD_REQUEST"), "{missing}");
    let message = structured(&missing)["message"].as_str().expect("a message");
    assert!(message.contains("connectionId"), "{message}");
}

#[tokio::test]
async fn the_status_observation_carries_both_names() {
    let (_source, plane) = fake_plane();
    let limb = open(&plane, "h_lab01", false);
    let mut client = Client::connect(plane);

    let status = client
        .tool("dvv_status", json!({ "connectionId": limb }))
        .await;
    assert_eq!(error_code(&status), None, "{status}");
    assert_eq!(structured(&status)["connection_id"], limb, "{status}");
    assert_eq!(structured(&status)["limb_id"], limb, "{status}");
}
