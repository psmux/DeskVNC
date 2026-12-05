use std::borrow::Cow;

use gpui::{px, rgb, svg, AssetSource, SharedString, Styled, Svg};

pub struct Icons;

impl AssetSource for Icons {
    fn load(&self, path: &str) -> gpui::Result<Option<Cow<'static, [u8]>>> {
        let artwork = match path {
            "monitor" => {
                r#"<rect x="3" y="4" width="18" height="13" rx="2"/><path d="M12 17v4m-5 0h10"/>"#
            }
            "search" => r#"<circle cx="10.5" cy="10.5" r="6.3"/><path d="m15.2 15.2 4.5 4.5"/>"#,
            "grid" => {
                r#"<rect x="4" y="4" width="6" height="6" rx="1"/><rect x="14" y="4" width="6" height="6" rx="1"/><rect x="4" y="14" width="6" height="6" rx="1"/><rect x="14" y="14" width="6" height="6" rx="1"/>"#
            }
            "windows" => {
                r#"<rect x="3" y="7" width="13" height="13" rx="2"/><path d="M8 3h11a2 2 0 0 1 2 2v10"/>"#
            }
            "tabs" => {
                r#"<rect x="3" y="5" width="18" height="15" rx="2"/><path d="M3 10h18m-9-5v5"/>"#
            }
            "list" => r#"<path d="M8 5h12M8 12h12M8 19h12M4 5h.2M4 12h.2M4 19h.2"/>"#,
            "plus" => r#"<path d="M12 5v14M5 12h14"/>"#,
            "pointer" => r#"<path d="m5 3 14 10-7 1-3 6Z"/>"#,
            "grip" => r#"<path d="M9 5h.1m5.9 0h.1M9 12h.1m5.9 0h.1M9 19h.1m5.9 0h.1"/>"#,
            "check" => r#"<path d="m5 12 4 4L19 6"/>"#,
            "alert" => {
                r#"<path d="M10.3 4a2 2 0 0 1 3.4 0l8 14a2 2 0 0 1-1.7 3H4a2 2 0 0 1-1.7-3ZM12 9v4m0 4h.1"/>"#
            }
            "chevron-right" => r#"<path d="m10 7 5 5-5 5"/>"#,
            "agent" => {
                r#"<rect x="4" y="7" width="16" height="12" rx="2"/><path d="M12 7V4m-4 9h1m6 0h1"/>"#
            }
            "chevron" => r#"<path d="m7 10 5 5 5-5"/>"#,
            "chevron-up" => r#"<path d="m7 14 5-5 5 5"/>"#,
            "fullscreen" => r#"<path d="M9 4H4v5m11-5h5v5M4 15v5h5m11-5v5h-5"/>"#,
            "clipboard" => {
                r#"<rect x="8" y="3" width="8" height="4" rx="1"/><path d="M8 5H5v16h14V5h-3M8 12h8m-8 4h6"/>"#
            }
            "keyboard" => {
                r#"<rect x="2" y="5" width="20" height="14" rx="2"/><path d="M6 9h.1m3.9 0h.1m3.9 0h.1m3.9 0h.1M6 13h.1m3.9 0h.1m3.9 0h.1m3.9 0h.1M8 16h8"/>"#
            }
            "terminal" => {
                r#"<rect x="3" y="5" width="18" height="14" rx="2"/><path d="m7 9 3 3-3 3m6 0h4"/>"#
            }
            "split-right" => {
                r#"<rect x="3" y="5" width="18" height="14" rx="2"/><path d="M12 5v14"/>"#
            }
            "split-down" => {
                r#"<rect x="3" y="5" width="18" height="14" rx="2"/><path d="M3 12h18"/>"#
            }
            "eye" => {
                r#"<path d="M2 12s4-6 10-6 10 6 10 6-4 6-10 6S2 12 2 12Z"/><circle cx="12" cy="12" r="2.5"/>"#
            }
            "refresh" => r#"<path d="M20 5v5h-5m5 0A8 8 0 1 0 20 15"/>"#,
            "pin" => r#"<path d="m15 3 6 6-3 1-3 3v3h-3L8 12V9l3 0 3-3zM10 14l-6 6"/>"#,
            "camera" => {
                r#"<rect x="3" y="7" width="18" height="13" rx="2"/><path d="m8 7 2-3h4l2 3"/><circle cx="12" cy="13.5" r="3"/>"#
            }
            "activity" => r#"<path d="M2 12h5l3-7 4 14 3-7h5"/>"#,
            "stop" => r#"<rect x="5" y="5" width="14" height="14" rx="2"/>"#,
            "bolt" => r#"<path d="m13 2-9 12h7l-1 8 10-12h-8l1-8Z"/>"#,
            "lock" => {
                r#"<rect x="5" y="10" width="14" height="11" rx="2"/><path d="M8 10V7a4 4 0 0 1 8 0v3m-4 5v2"/>"#
            }
            "star" => {
                r#"<path d="m12 3 2.8 5.7 6.2.9-4.5 4.4 1 6.2-5.5-2.9-5.5 2.9 1-6.2L3 9.6l6.2-.9L12 3Z"/>"#
            }
            "clock" => r#"<circle cx="12" cy="12" r="9"/><path d="M12 6v6l4 2"/>"#,
            "folder" => {
                r#"<path d="M3 7a2 2 0 0 1 2-2h5l2 2h7a2 2 0 0 1 2 2v8a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2V7Z"/>"#
            }
            "tag" => r#"<path d="M3 4h8l10 10-7 7L4 11 3 4Z M7 8h.1"/>"#,
            "close" => r#"<path d="m6 6 12 12M18 6 6 18"/>"#,
            "help" => {
                r#"<circle cx="12" cy="12" r="9"/><path d="M9.5 9.1a2.5 2.5 0 1 1 3.9 2c-1 .6-1.4 1-1.4 2.2m0 3.2h.1"/>"#
            }
            "edit" => r#"<path d="m4 16 11-11 4 4L8 20H4v-4Zm9-9 4 4"/>"#,
            "settings" => {
                r#"<path d="M4 6h16M4 12h16M4 18h16"/><circle fill="black" cx="9" cy="6" r="2"/><circle fill="black" cx="15" cy="12" r="2"/><circle fill="black" cx="10" cy="18" r="2"/>"#
            }
            _ => return Ok(None),
        };
        Ok(Some(Cow::Owned(format!(
            r#"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="white" stroke-width="1.7" stroke-linecap="round" stroke-linejoin="round">{artwork}</svg>"#
        ).into_bytes())))
    }

    fn list(&self, _: &str) -> gpui::Result<Vec<SharedString>> {
        Ok(Vec::new())
    }
}

pub fn icon(name: &'static str, size: f32, color: u32) -> Svg {
    svg()
        .path(name)
        .size(px(size))
        .text_color(rgb(color))
        .flex_shrink_0()
}
