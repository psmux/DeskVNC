use std::{collections::HashSet, sync::Arc};

use gpui::{div, prelude::*, AnyElement, ClipboardItem, Context};
use remote_core::{ClientCommand, ProtocolKind};

use super::{overlays::dialog, view::button, Library};
use crate::viewer::{Presentation, Viewer};

#[derive(Default)]
pub struct ClipboardPolicies(HashSet<String>);

impl gpui::Global for ClipboardPolicies {}

pub(super) fn restore_policy(viewer: &Viewer, store: &vnc_store::Store, cx: &mut Context<Library>) {
    if let Some(key) = &viewer.clipboard_key {
        let enabled = store.get_setting(key).ok().flatten().as_deref() == Some("true");
        set_policy(key, enabled, cx);
    }
}

fn set_policy(key: &str, enabled: bool, cx: &mut Context<Library>) {
    let policies = cx.global_mut::<ClipboardPolicies>();
    if enabled {
        policies.0.insert(key.to_owned());
    } else {
        policies.0.remove(key);
    }
}

impl Library {
    pub(super) fn clipboard_sync_enabled(&self, cx: &Context<Self>) -> bool {
        self.viewer()
            .and_then(|viewer| viewer.clipboard_key.as_ref())
            .is_some_and(|key| cx.global::<ClipboardPolicies>().0.contains(key))
    }

    pub(super) fn show_clipboard_settings(&mut self, cx: &mut Context<Self>) {
        self.release_viewer_input(cx);
        self.clipboard_settings = true;
        cx.notify();
    }

    pub(super) fn clipboard_dialog(&self, cx: &Context<Self>) -> Option<AnyElement> {
        if !self.clipboard_settings {
            return None;
        }
        let viewer = self.viewer()?;
        let key = viewer.clipboard_key.clone()?;
        let enabled = self.clipboard_sync_enabled(cx);
        let palette = self.palette;
        Some(dialog(
            palette,
            "Clipboard synchronization",
            460.,
            div().flex().flex_col().gap_3()
                .child(viewer.name.clone())
                .child("While remote input is enabled, text copied on this computer is sent when you paste, and text copied on the remote computer updates your clipboard.")
                .child(button(palette, "clipboard-confirm",
                    if enabled { "Disable for this computer" } else { "Enable for this computer" }, !enabled)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        let result = this.store.set_setting(&key, if enabled { "false" } else { "true" });
                        if result.is_ok() { set_policy(&key, !enabled, cx); }
                        this.clipboard_settings = false;
                        this.set_result(result.map_err(Into::into), cx);
                    }))),
            cx.listener(|this, _, _, cx| {
                this.clipboard_settings = false;
                cx.notify();
            }),
        ))
    }

    pub(super) fn send_clipboard(&mut self, force: bool, cx: &mut Context<Self>) -> bool {
        let Some(viewer) = self.viewer_mut() else {
            return true;
        };
        if !viewer.presentation.input_ready
            || viewer.kind() == ProtocolKind::Ssh
            || viewer.kind() == ProtocolKind::Boundary
                && !(viewer.input.active()
                    && viewer.presentation.facts.clipboard_writable(viewer.kind()))
        {
            return true;
        }
        if !force && !viewer.input.active() {
            return true;
        }
        let Some(text) = cx.read_from_clipboard().and_then(|item| item.text()) else {
            return true;
        };
        if !force && viewer.clipboard_echo.as_deref() == Some(text.as_str()) {
            return true;
        }
        let echo: Arc<str> = text.as_str().into();
        match viewer.command(ClientCommand::ClipboardText(text)) {
            Ok(()) => {
                viewer.clipboard_echo = Some(echo);
                true
            }
            Err(error) => {
                self.set_result(Err(error), cx);
                false
            }
        }
    }
}

pub(super) fn update_remote_clipboard(
    viewer: &mut Viewer,
    latest: &Presentation,
    opted_in: bool,
    cx: &mut Context<Library>,
) {
    if latest.input_epoch != viewer.presentation.input_epoch {
        viewer.clipboard_echo = None;
    }
    if opted_in
        && viewer.input.active()
        && latest.input_ready
        && latest.credentials.is_none()
        && latest.trust.is_none()
        && latest.mac_session.is_none()
        && latest.clipboard() != viewer.presentation.clipboard()
    {
        if let Some(text) = latest.clipboard() {
            if cx
                .read_from_clipboard()
                .and_then(|item| item.text())
                .as_deref()
                != Some(text.as_ref())
            {
                cx.write_to_clipboard(ClipboardItem::new_string(text.to_string()));
            }
            viewer.clipboard_echo = Some(text.clone());
        }
    }
}
