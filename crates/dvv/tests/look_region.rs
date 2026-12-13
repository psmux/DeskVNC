//! A look with `lookRegion` judges stability inside that region (issue 147).
//!
//! The incident: a click with `lookRegion` returned a picture that showed the
//! change, and `settled: false`, because a clock elsewhere on the desktop kept
//! the whole screen moving. The region the agent asked about had settled.

mod common;

use common::{error_code, fake_plane, open, structured, Client};
use limb_core::Rect;
use serde_json::{json, Value};
use std::time::Duration;

/// Larger than a caret blink, and nowhere near the looked at region.
const ELSEWHERE: Rect = Rect {
    x: 800,
    y: 400,
    width: 200,
    height: 200,
};

/// Click with a look while something keeps repainting at `moving`, and
/// return the result.
async fn look_while_moving(moving: Rect, look_region: Option<Value>) -> Value {
    let (source, plane) = fake_plane();
    let limb = open(&plane, "h_lab01", true);
    let mut client = Client::connect(plane);
    client
        .tool(
            "dvv_control",
            json!({ "limbId": limb, "action": "acquire" }),
        )
        .await;
    let mirror = source.mirror(&limb).expect("a mirror");
    let busy = tokio::spawn(async move {
        loop {
            mirror.damaged(moving);
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    });
    let mut args = json!({
        "limbId": limb,
        "action": "click",
        "x": 10,
        "y": 10,
        "generation": 1,
        "look": true,
        "lookMs": 2000,
    });
    if let Some(region) = look_region {
        args["lookRegion"] = region;
    }
    let looked = client.tool("dvv_click", args).await;
    busy.abort();
    assert_eq!(error_code(&looked), None, "{looked}");
    looked
}

#[tokio::test]
async fn a_look_region_settles_when_the_region_does() {
    let looked = look_while_moving(
        ELSEWHERE,
        Some(json!({ "x": 0, "y": 0, "w": 100, "h": 100 })),
    )
    .await;
    let result = structured(&looked);
    assert_eq!(result["settled"], true, "{result}");
    assert_eq!(result["settledScope"], "region", "{result}");
    assert_eq!(result["action"]["outcome"], "delivered", "{result}");
}

#[tokio::test]
async fn a_whole_screen_look_still_says_the_screen_moved() {
    let looked = look_while_moving(ELSEWHERE, None).await;
    let result = structured(&looked);
    assert_eq!(result["settled"], false, "{result}");
    assert_eq!(result["settledScope"], "screen", "{result}");
}

#[tokio::test]
async fn a_look_region_that_keeps_moving_is_not_settled() {
    let inside = Rect::new(0, 0, 100, 100);
    let looked =
        look_while_moving(inside, Some(json!({ "x": 0, "y": 0, "w": 100, "h": 100 }))).await;
    let result = structured(&looked);
    assert_eq!(result["settled"], false, "{result}");
    assert_eq!(result["settledScope"], "region", "{result}");
}
