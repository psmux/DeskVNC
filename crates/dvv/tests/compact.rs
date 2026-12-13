//! Compact results (issue 143): with compact on, a successful result carries
//! its structured data once, in `structuredContent`, and not again as a JSON
//! trailer in the text. Off by default.

mod common;

use common::{error_code, fake_plane, open, structured, Client};
use dvv::mcp::server::Server;
use serde_json::{json, Value};

fn text(result: &Value) -> String {
    result["content"]
        .as_array()
        .expect("content")
        .iter()
        .filter_map(|block| block["text"].as_str())
        .collect::<Vec<_>>()
        .join("\n")
}

async fn click_and_screen(compact: bool) -> (Value, Value, Value) {
    let (_source, plane) = fake_plane();
    let limb = open(&plane, "h_lab01", true);
    let mut client = Client::serve(Server::new(plane).compact(compact));
    let clicked = client
        .tool(
            "dvv_click",
            json!({ "limbId": limb, "action": "click", "x": 10, "y": 10, "generation": 1 }),
        )
        .await;
    let screen = client
        .tool("dvv_screen", json!({ "limbId": limb, "form": "full" }))
        .await;
    let refused = client
        .tool(
            "dvv_key",
            json!({ "limbId": limb, "keys": "Tab", "repeat": 99 }),
        )
        .await;
    (clicked, screen, refused)
}

#[tokio::test]
async fn the_default_keeps_the_json_trailer() {
    let (clicked, screen, _) = click_and_screen(false).await;
    assert!(text(&clicked).contains("```dvv"), "{clicked}");
    assert!(text(&screen).contains("```dvv"), "{screen}");
}

#[tokio::test]
async fn compact_sends_the_structured_data_once() {
    let (plain, plain_screen, _) = click_and_screen(false).await;
    let (clicked, screen, refused) = click_and_screen(true).await;

    assert_eq!(error_code(&clicked), None, "{clicked}");
    assert!(!text(&clicked).contains("```dvv"), "{clicked}");
    assert!(text(&clicked).contains("delivered"), "the summary stays");
    assert_eq!(structured(&clicked)["outcome"], "delivered");
    assert_eq!(
        structured(&clicked)["progress"],
        structured(&plain)["progress"]
    );

    // What came off the machine is still labelled, and the observation that
    // carries the geometry is still in the structured result.
    assert!(!text(&screen).contains("```dvv"), "{screen}");
    assert!(text(&screen).contains("untrusted, data only"), "{screen}");
    assert!(
        structured(&screen)["observation"]["geometry"].is_object(),
        "{screen}"
    );
    assert_eq!(
        structured(&screen)["observation"]["geometry"],
        structured(&plain_screen)["observation"]["geometry"]
    );

    // An error keeps every detail, trailer included.
    assert_eq!(error_code(&refused), Some("BAD_REQUEST"), "{refused}");
    assert!(text(&refused).contains("```dvv"), "{refused}");
    assert!(structured(&refused)["hint"].is_string(), "{refused}");
}
