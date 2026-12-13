//! `dvv_key` with `repeat` (issue 145): a bounded number of presses of one
//! key, each fenced like a single press, and a count of how many went.

mod common;

use common::{error_code, fake_plane, open, structured, Client};
use limb_core::ClientCommand;
use serde_json::json;

fn presses(commands: &[ClientCommand]) -> usize {
    commands
        .iter()
        .filter(|command| matches!(command, ClientCommand::Key { down: true, .. }))
        .count()
}

async fn ready() -> (
    std::sync::Arc<dvv::fake::FakeSource>,
    String,
    Client,
    std::sync::Arc<dvv::fake::Recorder>,
) {
    let (source, plane) = fake_plane();
    let limb = open(&plane, "h_lab01", true);
    let mut client = Client::connect(plane);
    client
        .tool(
            "dvv_control",
            json!({ "limbId": limb, "action": "acquire" }),
        )
        .await;
    let recorder = source.recorder(&limb).expect("a recorder");
    recorder.clear();
    (source, limb, client, recorder)
}

#[tokio::test]
async fn a_repeated_key_is_pressed_that_many_times_and_says_so() {
    let (_source, limb, mut client, recorder) = ready().await;
    let pressed = client
        .tool(
            "dvv_key",
            json!({ "limbId": limb, "keys": "Tab", "repeat": 3 }),
        )
        .await;
    assert_eq!(error_code(&pressed), None, "{pressed}");
    assert_eq!(structured(&pressed)["repeat"]["requested"], 3, "{pressed}");
    assert_eq!(structured(&pressed)["repeat"]["completed"], 3, "{pressed}");
    assert_eq!(presses(&recorder.commands()), 3);
}

#[tokio::test]
async fn a_key_with_no_repeat_is_pressed_once() {
    let (_source, limb, mut client, recorder) = ready().await;
    let pressed = client
        .tool("dvv_key", json!({ "limbId": limb, "keys": "Tab" }))
        .await;
    assert_eq!(error_code(&pressed), None, "{pressed}");
    assert_eq!(presses(&recorder.commands()), 1);
}

#[tokio::test]
async fn a_repeat_above_the_limit_is_refused_before_anything_goes() {
    let (_source, limb, mut client, recorder) = ready().await;
    for repeat in [json!(51), json!(0), json!("three")] {
        let refused = client
            .tool(
                "dvv_key",
                json!({ "limbId": limb, "keys": "Tab", "repeat": repeat }),
            )
            .await;
        assert_eq!(error_code(&refused), Some("BAD_REQUEST"), "{refused}");
        let message = structured(&refused)["message"].as_str().expect("a message");
        assert!(message.contains("50"), "{message}");
    }
    assert!(recorder.commands().is_empty(), "{:?}", recorder.names());
}

#[tokio::test]
async fn a_repeat_the_far_side_refuses_partway_stops_and_counts() {
    let (source, limb, mut client, recorder) = ready().await;
    source.refuse_presses_after(
        &limb,
        2,
        "SCREEN_CHANGED",
        "the screen changed materially since this attachment last read it",
    );
    let cut = client
        .tool(
            "dvv_key",
            json!({ "limbId": limb, "keys": "Tab", "repeat": 5 }),
        )
        .await;
    assert_eq!(error_code(&cut), Some("SCREEN_CHANGED"), "{cut}");
    assert_eq!(structured(&cut)["repeat"]["requested"], 5, "{cut}");
    assert_eq!(structured(&cut)["repeat"]["completed"], 2, "{cut}");
    let message = structured(&cut)["message"].as_str().expect("a message");
    assert!(message.contains("2 of 5"), "{message}");
    assert!(message.contains("ask for repeat 3"), "{message}");
    // The fake's far side refuses a press it has received, so the third is
    // on its wire; the fourth and fifth were never sent.
    assert_eq!(
        presses(&recorder.commands()),
        3,
        "nothing after the refusal"
    );
}
