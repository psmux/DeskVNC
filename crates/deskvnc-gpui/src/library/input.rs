use std::mem;

use gpui::{ClipboardItem, Context, KeyDownEvent, Window};
use remote_core::credentials::CredentialKind;
use remote_input::SignInControl;

use super::{app_menu::Command, Field, Library};

#[derive(Default)]
pub(super) struct TextHistory {
    field: Option<Field>,
    undo: Vec<String>,
    redo: Vec<String>,
}

impl TextHistory {
    fn record(&mut self, field: Field, previous: String) {
        if self.field != Some(field) {
            *self = Self {
                field: Some(field),
                ..Self::default()
            };
        }
        if self.undo.len() == 64 {
            self.undo.remove(0);
        }
        self.undo.push(previous);
        self.redo.clear();
    }
}

impl Library {
    pub(super) fn on_key(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let shortcut = self.app_shortcut(&event.keystroke);
        if self.connection_info {
            cx.stop_propagation();
            if matches!(
                event.keystroke.key.as_str(),
                "escape" | "enter" | "return" | "space"
            ) {
                self.connection_info = false;
                cx.notify();
            }
            return;
        }
        if self.clipboard_settings {
            cx.stop_propagation();
            if event.keystroke.key == "escape" {
                self.clipboard_settings = false;
                cx.notify();
            }
            return;
        }
        if self.support.is_some() {
            cx.stop_propagation();
            if event.keystroke.key == "escape" {
                self.close_support(window, cx);
            } else if let Some(command) = shortcut.filter(|cmd| self.can_edit_field(*cmd)) {
                self.edit_field(command, cx);
            } else {
                self.on_text_key(event, cx);
            }
            return;
        }
        if self.files.is_some() {
            cx.stop_propagation();
            match event.keystroke.key.as_str() {
                "escape" if self.file_editing() => self.cancel_file_edit(cx),
                "escape" => self.close_files(window, cx),
                "enter" | "return" if self.file_editing() => self.submit_file_name(window, cx),
                "enter" | "return" => self.connect_files(window, cx),
                _ => {
                    if let Some(command) = shortcut.filter(|cmd| self.can_edit_field(*cmd)) {
                        self.edit_field(command, cx);
                    } else {
                        self.on_text_key(event, cx);
                    }
                }
            }
            return;
        }
        if self.confirm_disconnect {
            cx.stop_propagation();
            if event.keystroke.key == "escape" {
                self.confirm_disconnect = false;
                cx.notify();
            }
            return;
        }
        if self.help_form.is_some() {
            cx.stop_propagation();
            match event.keystroke.key.as_str() {
                "escape" => self.close_help(window, cx),
                "enter" | "return" => self.submit_help(window, cx),
                _ if self.help_task.is_none() => {
                    if let Some(command) = shortcut.filter(|cmd| self.can_edit_field(*cmd)) {
                        self.edit_field(command, cx);
                    } else {
                        self.on_text_key(event, cx);
                    }
                }
                _ => {}
            }
            return;
        }
        if self.ssh_trust.is_some() || self.ssh_check.is_some() {
            cx.stop_propagation();
            if event.keystroke.key == "escape" {
                self.dismiss_ssh_trust(window, cx);
            }
            return;
        }
        if self.unlock.is_some() {
            cx.stop_propagation();
            match event.keystroke.key.as_str() {
                "escape" => self.close_unlock(window, cx),
                "enter" | "return" | "space" | " " if self.field == Some(Field::CancelUnlock) => {
                    self.close_unlock(window, cx)
                }
                "space" | " " if self.field == Some(Field::SubmitUnlock) => {
                    self.submit_unlock(window, cx)
                }
                "enter" | "return" => self.submit_unlock(window, cx),
                "tab" => self.tab_unlock(event.keystroke.modifiers.shift, window, cx),
                _ => {
                    if let Some(command) = shortcut.filter(|cmd| self.can_edit_field(*cmd)) {
                        self.edit_field(command, cx);
                    } else {
                        self.on_text_key(event, cx);
                    }
                }
            }
            return;
        }
        if self.credential_editor.is_some() {
            cx.stop_propagation();
            match event.keystroke.key.as_str() {
                "escape" => self.close_credential_editor(window, cx),
                "enter" | "return" => self.save_credential_editor(window, cx),
                "tab" if !self.credential_editor_busy() => {
                    let key = self.credential_editor.as_ref().is_some_and(|form| {
                        form.profile.credential_kind() == Some(vnc_store::CredentialKind::SshKey)
                    });
                    self.tab_fields(
                        &[
                            Field::CredentialName,
                            Field::CredentialUser,
                            if key {
                                Field::CredentialKey
                            } else {
                                Field::CredentialDomain
                            },
                            Field::CredentialSecret,
                        ],
                        event.keystroke.modifiers.shift,
                        window,
                        cx,
                    );
                }
                _ if !self.credential_editor_busy() => {
                    if let Some(command) = shortcut.filter(|cmd| self.can_edit_field(*cmd)) {
                        self.edit_field(command, cx);
                    } else {
                        self.on_text_key(event, cx);
                    }
                }
                _ => {}
            }
            return;
        }
        if self.command_palette.is_some() {
            cx.stop_propagation();
            if !self.command_palette_key(&event.keystroke.key, window, cx) {
                if let Some(command) = shortcut.filter(|cmd| self.can_edit_field(*cmd)) {
                    self.edit_field(command, cx);
                } else {
                    self.on_text_key(event, cx);
                }
            }
            return;
        }
        if self.preferences.is_some() {
            cx.stop_propagation();
            if event.keystroke.key == "escape" {
                self.close_preferences(window, cx);
            } else {
                self.scroll_preferences(&event.keystroke.key, window);
            }
            return;
        }
        if self.about.open {
            cx.stop_propagation();
            if event.keystroke.key == "escape" {
                self.close_about(window, cx);
            }
            return;
        }
        if self.editor.is_some() {
            cx.stop_propagation();
            let key = &event.keystroke;
            match key.key.as_str() {
                "escape" if self.catalog.menu.take().is_none() => self.dismiss_editor(cx),
                "escape" => cx.notify(),
                "tab" => self.tab_editor(key.modifiers.shift, window, cx),
                key if self.editor_control_key(key, window, cx) => {}
                "enter" | "return" => {
                    let result = self.save_host(window, cx);
                    self.set_result(result, cx);
                }
                _ => {
                    if let Some(command) = shortcut.filter(|cmd| self.can_edit_field(*cmd)) {
                        self.edit_field(command, cx);
                    } else {
                        self.on_text_key(event, cx);
                    }
                }
            }
            return;
        }
        if self.sign_in_key(event, shortcut, window, cx) {
            return;
        }
        if let Some(command) = shortcut.filter(|command| !command.is_edit()) {
            cx.stop_propagation();
            if !event.is_held {
                self.run_menu(command, window, cx);
            }
            return;
        }
        if self.onboarding.is_some() {
            if event.keystroke.key == "tab" {
                if event.keystroke.modifiers.shift {
                    window.focus_prev();
                } else {
                    window.focus_next();
                }
                cx.stop_propagation();
            }
            return;
        }
        if self.scan_key(&event.keystroke.key, window, cx) {
            cx.stop_propagation();
            return;
        }
        if event.keystroke.key == "tab"
            && self.tabs.active().is_none()
            && self.scan_picker.range.is_none()
            && self.organizer.form.is_none()
        {
            cx.stop_propagation();
            self.tab_fields(
                &[Field::Search, Field::ScanButton, Field::QuickConnect],
                event.keystroke.modifiers.shift,
                window,
                cx,
            );
            return;
        }
        if window.is_window_active() && event.keystroke.key.eq_ignore_ascii_case("f9") {
            if let Some(viewer) = self.viewer_mut() {
                cx.stop_propagation();
                if !event.is_held {
                    viewer.show_stats = !viewer.show_stats;
                    cx.notify();
                }
                return;
            }
        }
        let modifiers = event.keystroke.modifiers;
        let primary = if cfg!(target_os = "macos") {
            modifiers.platform
        } else {
            modifiers.control
        };
        if primary && !modifiers.shift && !modifiers.alt && !event.is_held {
            if let Ok(number @ 1..=9) = event.keystroke.key.parse::<usize>() {
                if self.select_numbered_tab(number, window, cx) {
                    cx.stop_propagation();
                    return;
                }
            }
        }
        if self.route_session_key(&event.keystroke, true, window, cx) {
            return;
        }
        if let Some(command) = shortcut {
            cx.stop_propagation();
            if !event.is_held {
                self.run_menu(command, window, cx);
            }
            return;
        }
        if self.field == Some(Field::QuickConnect)
            && self.quick_key(&event.keystroke.key, window, cx)
        {
            cx.stop_propagation();
            return;
        }
        let key = &event.keystroke;
        if key.key == "escape" {
            if self.catalog.menu.take().is_some() || self.dismiss_tab_menu() {
                self.menu_path.clear();
                cx.notify();
                return;
            }
            if self.organizer.form.is_some() {
                self.close_name_prompt(cx);
                return;
            }
            if self.scan_picker.range.is_some() {
                self.close_scan_range(cx);
                return;
            }
            if self.scan_progress_active() && self.tabs.active().is_none() {
                self.stop_scan(cx);
                return;
            }
            if self.field == Some(Field::PaneQuery) {
                if let Some(target) = self.focused_pane() {
                    self.close_pane(target, window, cx);
                    return;
                }
            }
        }
        if let Some(viewer) = self.viewer() {
            if viewer.presentation.closed
                && matches!(key.key.as_str(), "enter" | "return" | "space" | " ")
            {
                cx.stop_propagation();
                if viewer.can_retry() {
                    let result = self.retry_viewer(window, cx);
                    self.set_result(result, cx);
                } else {
                    self.close_viewer(window, cx);
                }
                return;
            }
            if key.key == "escape"
                && (viewer.presentation.closed
                    || viewer.presentation.trust.is_some()
                    || viewer.credential_prompt.pending().is_some()
                    || viewer.presentation.mac_session.is_some())
            {
                cx.stop_propagation();
                self.close_viewer(window, cx);
                return;
            }
            return;
        }
        if self.tabs.active().is_none()
            && self.editor.is_none()
            && (key.modifiers.control || key.modifiers.platform)
        {
            if key.key == "," {
                self.open_preferences(cx);
                return;
            }
            if key.key == "k" {
                self.open_command_palette(window, cx);
                return;
            }
            if key.key == "f" {
                return self.select(Field::Search, window, cx);
            }
        }
        if self.field.is_none() && self.tabs.active().is_none() {
            match key.key.as_str() {
                "a" if key.modifiers.control || key.modifiers.platform => {
                    self.select_visible_hosts(cx)
                }
                "escape" => self.clear_host_selection(cx),
                "delete" => self
                    .delete_selection(self.host_selection.selected.iter().cloned().collect(), cx),
                _ => {}
            }
            return;
        }
        let Some(field) = self.field else { return };
        if matches!(key.key.as_str(), "enter" | "return") {
            if field == Field::CategoryName {
                self.save_category(cx);
                return;
            }
            if field == Field::ScanRange {
                self.submit_scan_range(window, cx);
                return;
            }
            let result = if field == Field::PaneQuery {
                self.connect_from_picker(window, cx)
            } else {
                return;
            };
            self.set_result(result, cx);
            return;
        }
        self.on_text_key(event, cx);
    }

    pub(super) fn tab_fields(
        &mut self,
        fields: &[Field],
        backwards: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let next = match fields.iter().position(|&field| self.field == Some(field)) {
            Some(index) if backwards => (index + fields.len() - 1) % fields.len(),
            Some(index) => (index + 1) % fields.len(),
            None if backwards => fields.len() - 1,
            None => 0,
        };
        self.select(fields[next], window, cx);
    }

    fn sign_in_key(
        &mut self,
        event: &KeyDownEvent,
        shortcut: Option<Command>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(slot) = self.active_session() else {
            return false;
        };
        let Some(request) = slot.viewer.credential_prompt.pending() else {
            return false;
        };
        let can_submit = !slot.credentials.password.is_empty();
        cx.stop_propagation();
        match event.keystroke.key.as_str() {
            "escape" => self.cancel_sign_in(cx),
            "tab" => {
                let current = match self.field {
                    Some(Field::Username) => Some(SignInControl::Username),
                    Some(Field::LoginDomain) => Some(SignInControl::Domain),
                    Some(Field::Password) => Some(SignInControl::Password),
                    Some(Field::RememberLogin) => Some(SignInControl::Remember),
                    Some(Field::CancelLogin) => Some(SignInControl::Cancel),
                    Some(Field::SubmitLogin) => Some(SignInControl::Connect),
                    _ => None,
                };
                let next = SignInControl::tab(
                    current,
                    event.keystroke.modifiers.shift,
                    request.kind == CredentialKind::UsernameAndPassword,
                    request.kind == CredentialKind::UsernameAndPassword
                        && slot.viewer.kind() == remote_core::ProtocolKind::Rdp,
                    can_submit,
                );
                self.select(
                    match next {
                        SignInControl::Username => Field::Username,
                        SignInControl::Domain => Field::LoginDomain,
                        SignInControl::Password => Field::Password,
                        SignInControl::Remember => Field::RememberLogin,
                        SignInControl::Cancel => Field::CancelLogin,
                        SignInControl::Connect => Field::SubmitLogin,
                    },
                    window,
                    cx,
                );
            }
            "space" | " " | "enter" | "return" if self.field == Some(Field::CancelLogin) => {
                self.cancel_sign_in(cx)
            }
            "space" | " " | "enter" | "return" if self.field == Some(Field::RememberLogin) => {
                if !event.is_held {
                    self.toggle_remember_login(cx);
                }
            }
            "enter" | "return" if can_submit => self.submit_credentials(cx),
            "space" | " " if self.field == Some(Field::SubmitLogin) && can_submit => {
                self.submit_credentials(cx)
            }
            _ => {
                if let Some(command) = shortcut.filter(|cmd| self.can_edit_field(*cmd)) {
                    self.edit_field(command, cx);
                } else {
                    self.on_text_key(event, cx);
                }
            }
        }
        true
    }

    pub(super) fn toggle_remember_login(&mut self, cx: &mut Context<Self>) {
        if let Some(slot) = self
            .active_session_mut()
            .filter(|slot| slot.viewer.credential_prompt.pending().is_some())
        {
            slot.credentials.remember = !slot.credentials.remember;
            cx.notify();
        }
    }

    fn on_text_key(&mut self, event: &KeyDownEvent, cx: &mut Context<Self>) {
        let key = &event.keystroke;
        let Some(field) = self.field else { return };
        let Some(value) = self.field_text(field) else {
            return;
        };
        let length = value.chars().count();
        let cursor = self.cursor.unwrap_or(length).min(length);
        match key.key.as_str() {
            "left" | "right" | "home" | "end" => {
                let position = match key.key.as_str() {
                    "left" if self.select_all => 0,
                    "right" if self.select_all => length,
                    "left" => cursor.saturating_sub(1),
                    "right" => (cursor + 1).min(length),
                    "home" => 0,
                    _ => length,
                };
                self.select_all = false;
                self.cursor = Some(position);
            }
            "backspace" | "delete" => {
                let (start, end) = if self.select_all {
                    (0, length)
                } else if key.key == "backspace" {
                    (cursor.saturating_sub(1), cursor)
                } else {
                    (cursor, (cursor + 1).min(length))
                };
                self.change_field(field, start, end, "");
            }
            _ if !key.modifiers.control && !key.modifiers.platform => {
                let printable = key.key_char.as_deref().or_else(|| match key.key.as_str() {
                    "space" => Some(" "),
                    key if key.chars().count() == 1 => Some(key),
                    _ => None,
                });
                if let Some(text) = printable.filter(|text| !text.chars().any(char::is_control)) {
                    self.insert_field(field, text);
                }
            }
            _ => {}
        }

        cx.notify();
    }

    fn field_text(&self, field: Field) -> Option<&str> {
        Some(match field {
            Field::MasterPassword => &self.unlock.as_ref().filter(|form| !form.busy)?.password,
            Field::MasterConfirm => &self.unlock.as_ref().filter(|form| !form.busy)?.confirm,
            _ if self.unlock.is_some() || self.about.open => return None,
            Field::Search if self.tabs.active().is_none() => &self.search,
            Field::QuickConnect if self.tabs.active().is_none() => &self.quick_connect,
            Field::CommandQuery => &self.command_palette.as_ref()?.query,
            Field::CategoryName => &self.organizer.form.as_ref()?.name,
            Field::ScanRange => self.scan_picker.range.as_deref()?,
            Field::PaneQuery => &self.tabs.active_workspace()?.focused().query,
            Field::Name => &self.editor.as_ref()?.profile.friendly_name,
            Field::Address => &self.editor.as_ref()?.profile.address,
            Field::Port => &self.editor.as_ref()?.port,
            Field::GatewayHost => {
                &self
                    .editor
                    .as_ref()?
                    .rdp
                    .value
                    .as_ref()
                    .ok()?
                    .options
                    .gateway
                    .as_ref()?
                    .host
            }
            Field::GatewayUser => self
                .editor
                .as_ref()?
                .rdp
                .value
                .as_ref()
                .ok()?
                .options
                .gateway
                .as_ref()?
                .username
                .as_deref()
                .unwrap_or_default(),
            Field::GatewayPassword => &self.editor.as_ref()?.login.gateway_password,
            Field::TunnelHost => &self.editor.as_ref()?.tunnel.value.as_ref().ok()?.host,
            Field::TunnelUser => &self.editor.as_ref()?.tunnel.value.as_ref().ok()?.user,
            Field::TunnelPort => &self.editor.as_ref()?.tunnel_port,
            Field::TunnelKeyPath => self
                .editor
                .as_ref()?
                .tunnel
                .value
                .as_ref()
                .ok()?
                .key_path
                .as_deref()
                .unwrap_or_default(),
            Field::TunnelSecret => &self.editor.as_ref()?.login.tunnel_secret,
            Field::HelpInvite => &self.help_form.as_ref()?.invite,
            Field::HelpName => &self.help_form.as_ref()?.name,
            Field::HelpCodeService => &self.help_form.as_ref()?.service,
            Field::ShareNetwork => &self.support.as_ref()?.network_value,
            Field::ShareCodeService => &self.support.as_ref()?.code_service,
            Field::FileUser => &self.files.as_ref()?.user,
            Field::FilePort => &self.files.as_ref()?.port,
            Field::FileName => &self.files.as_ref()?.edit.as_ref()?.name,
            Field::SshKeyPath => self
                .editor
                .as_ref()?
                .ssh
                .value
                .as_ref()
                .ok()?
                .options
                .key_path
                .as_deref()
                .unwrap_or_default(),
            Field::SshDistro => self
                .editor
                .as_ref()?
                .ssh
                .value
                .as_ref()
                .ok()?
                .options
                .wsl_distro
                .as_deref()
                .unwrap_or_default(),
            Field::SshSessionName => {
                &self
                    .editor
                    .as_ref()?
                    .ssh
                    .value
                    .as_ref()
                    .ok()?
                    .options
                    .session_name
            }
            Field::SshCustomCommand => self
                .editor
                .as_ref()?
                .ssh
                .value
                .as_ref()
                .ok()?
                .options
                .custom_command
                .as_deref()
                .unwrap_or_default(),
            Field::SshStartupCommand => self
                .editor
                .as_ref()?
                .ssh
                .value
                .as_ref()
                .ok()?
                .options
                .startup_command
                .as_deref()
                .unwrap_or_default(),
            Field::CredentialName => &self.credential_editor.as_ref()?.profile.name,
            Field::CredentialUser => self
                .credential_editor
                .as_ref()?
                .profile
                .username
                .as_deref()
                .unwrap_or_default(),
            Field::CredentialDomain => self
                .credential_editor
                .as_ref()?
                .profile
                .domain
                .as_deref()
                .unwrap_or_default(),
            Field::CredentialKey => self
                .credential_editor
                .as_ref()?
                .profile
                .key_path
                .as_deref()
                .unwrap_or_default(),
            Field::CredentialSecret => &self.credential_editor.as_ref()?.secret,
            Field::EditorUsername => &self.editor.as_ref()?.login.username,
            Field::EditorDomain => &self.editor.as_ref()?.login.domain,
            Field::EditorPassword => &self.editor.as_ref()?.login.password,
            Field::WakeMac => self
                .editor
                .as_ref()?
                .profile
                .wol_mac
                .as_deref()
                .unwrap_or_default(),
            Field::Username | Field::LoginDomain | Field::Password => {
                let slot = self.active_session()?;
                slot.viewer.credential_prompt.pending()?;
                match field {
                    Field::Username => &slot.credentials.username,
                    Field::LoginDomain => &slot.credentials.domain,
                    _ => &slot.credentials.password,
                }
            }
            _ => return None,
        })
    }

    pub(super) fn field_text_mut(&mut self, field: Field) -> Option<&mut String> {
        Some(match field {
            Field::MasterPassword => &mut self.unlock.as_mut()?.password,
            Field::MasterConfirm => &mut self.unlock.as_mut()?.confirm,
            Field::Search => &mut self.search,
            Field::QuickConnect => &mut self.quick_connect,
            Field::CommandQuery => &mut self.command_palette.as_mut()?.query,
            Field::CategoryName => &mut self.organizer.form.as_mut()?.name,
            Field::ScanRange => self.scan_picker.range.as_mut()?,
            Field::PaneQuery => {
                let workspace = self.tabs.active_workspace_mut()?;
                &mut workspace.root.pane_mut(workspace.focused)?.query
            }
            Field::Name => &mut self.editor.as_mut()?.profile.friendly_name,
            Field::Address => &mut self.editor.as_mut()?.profile.address,
            Field::Port => &mut self.editor.as_mut()?.port,
            Field::GatewayHost => {
                &mut self
                    .editor
                    .as_mut()?
                    .rdp
                    .edit()?
                    .options
                    .gateway
                    .as_mut()?
                    .host
            }
            Field::GatewayUser => self
                .editor
                .as_mut()?
                .rdp
                .edit()?
                .options
                .gateway
                .as_mut()?
                .username
                .get_or_insert_with(String::new),
            Field::GatewayPassword => &mut self.editor.as_mut()?.login.gateway_password,
            Field::TunnelHost => &mut self.editor.as_mut()?.tunnel.edit()?.host,
            Field::TunnelUser => &mut self.editor.as_mut()?.tunnel.edit()?.user,
            Field::TunnelPort => {
                let editor = self.editor.as_mut()?;
                editor.tunnel.edit()?;
                &mut editor.tunnel_port
            }
            Field::TunnelKeyPath => self
                .editor
                .as_mut()?
                .tunnel
                .edit()?
                .key_path
                .get_or_insert_with(String::new),
            Field::TunnelSecret => &mut self.editor.as_mut()?.login.tunnel_secret,
            Field::HelpInvite => &mut self.help_form.as_mut()?.invite,
            Field::HelpName => &mut self.help_form.as_mut()?.name,
            Field::HelpCodeService => &mut self.help_form.as_mut()?.service,
            Field::ShareNetwork => &mut self.support.as_mut()?.network_value,
            Field::ShareCodeService => &mut self.support.as_mut()?.code_service,
            Field::FileUser => &mut self.files.as_mut()?.user,
            Field::FilePort => &mut self.files.as_mut()?.port,
            Field::FileName => &mut self.files.as_mut()?.edit.as_mut()?.name,
            Field::SshKeyPath => self
                .editor
                .as_mut()?
                .ssh
                .edit()?
                .options
                .key_path
                .get_or_insert_with(String::new),
            Field::SshDistro => self
                .editor
                .as_mut()?
                .ssh
                .edit()?
                .options
                .wsl_distro
                .get_or_insert_with(String::new),
            Field::SshSessionName => &mut self.editor.as_mut()?.ssh.edit()?.options.session_name,
            Field::SshCustomCommand => self
                .editor
                .as_mut()?
                .ssh
                .edit()?
                .options
                .custom_command
                .get_or_insert_with(String::new),
            Field::SshStartupCommand => self
                .editor
                .as_mut()?
                .ssh
                .edit()?
                .options
                .startup_command
                .get_or_insert_with(String::new),
            Field::CredentialName => &mut self.credential_editor.as_mut()?.profile.name,
            Field::CredentialUser => self
                .credential_editor
                .as_mut()?
                .profile
                .username
                .get_or_insert_with(String::new),
            Field::CredentialDomain => self
                .credential_editor
                .as_mut()?
                .profile
                .domain
                .get_or_insert_with(String::new),
            Field::CredentialKey => self
                .credential_editor
                .as_mut()?
                .profile
                .key_path
                .get_or_insert_with(String::new),
            Field::CredentialSecret => &mut self.credential_editor.as_mut()?.secret,
            Field::EditorUsername => &mut self.editor.as_mut()?.login.username,
            Field::EditorDomain => &mut self.editor.as_mut()?.login.domain,
            Field::EditorPassword => &mut self.editor.as_mut()?.login.password,
            Field::WakeMac => self
                .editor
                .as_mut()?
                .profile
                .wol_mac
                .get_or_insert_with(String::new),
            Field::Username => &mut self.active_session_mut()?.credentials.username,
            Field::LoginDomain => &mut self.active_session_mut()?.credentials.domain,
            Field::Password => &mut self.active_session_mut()?.credentials.password,
            Field::RememberLogin
            | Field::CancelLogin
            | Field::SubmitLogin
            | Field::CancelUnlock
            | Field::SubmitUnlock
            | Field::ScanButton
            | Field::EditorScreenMode
            | Field::EditorProtocol
            | Field::EditorCredential
            | Field::EditorGroup
            | Field::EditorOs
            | Field::EditorAdvanced
            | Field::EditorCancel
            | Field::EditorSave => return None,
        })
    }

    pub(super) fn can_edit_field(&self, command: Command) -> bool {
        let Some(field) = self.field else {
            return false;
        };
        let Some(text) = self.field_text(field) else {
            return false;
        };
        match command {
            Command::Undo => {
                self.text_history.field == Some(field) && !self.text_history.undo.is_empty()
            }
            Command::Redo => {
                self.text_history.field == Some(field) && !self.text_history.redo.is_empty()
            }
            Command::Copy | Command::Cut => {
                self.select_all && !text.is_empty() && !field.is_secret()
            }
            Command::Paste => true,
            Command::SelectAll => !text.is_empty(),
            _ => false,
        }
    }

    pub(super) fn edit_field(&mut self, command: Command, cx: &mut Context<Self>) {
        let Some(field) = self.field else { return };
        match command {
            Command::Undo | Command::Redo => {
                let restored = if command == Command::Undo {
                    self.text_history.undo.pop()
                } else {
                    self.text_history.redo.pop()
                };
                if let Some(restored) = restored {
                    if let Some(value) = self.field_text_mut(field) {
                        let previous = mem::replace(value, restored);
                        if command == Command::Undo {
                            self.text_history.redo.push(previous);
                        } else {
                            self.text_history.undo.push(previous);
                        }
                        self.cursor = None;
                        self.select_all = false;
                        if field == Field::QuickConnect {
                            self.quick.edited();
                        }
                    }
                }
            }
            Command::Cut | Command::Copy => {
                let Some(value) = self.field_text(field) else {
                    return;
                };
                let length = value.chars().count();
                cx.write_to_clipboard(ClipboardItem::new_string(value.to_owned()));
                if command == Command::Cut {
                    self.change_field(field, 0, length, "");
                }
            }
            Command::Paste => {
                if let Some(text) = cx.read_from_clipboard().and_then(|item| item.text()) {
                    if !text.chars().any(char::is_control) {
                        self.insert_field(field, &text);
                    }
                }
            }
            Command::SelectAll => self.select_all = true,
            _ => {}
        }
        cx.notify();
    }

    fn insert_field(&mut self, field: Field, inserted: &str) {
        let Some(value) = self.field_text(field) else {
            return;
        };
        let length = value.chars().count();
        let cursor = self.cursor.unwrap_or(length).min(length);
        let (start, end) = if self.select_all {
            (0, length)
        } else {
            (cursor, cursor)
        };
        let remaining = 512usize.saturating_sub(length - (end - start));
        let inserted = &inserted[..byte_index(inserted, remaining)];
        self.change_field(field, start, end, inserted);
    }

    fn change_field(&mut self, field: Field, start: usize, end: usize, inserted: &str) {
        let Some(value) = self.field_text_mut(field) else {
            return;
        };
        let range = byte_index(value, start)..byte_index(value, end);
        if &value[range.clone()] != inserted {
            let previous = (!field.is_secret()).then(|| value.clone());
            value.replace_range(range, inserted);
            if field == Field::Port {
                if let Some(editor) = &mut self.editor {
                    editor.port_touched = true;
                }
            }

            if field == Field::CommandQuery {
                if let Some(palette) = &mut self.command_palette {
                    palette.selected = 0;
                }
            }
            if field == Field::QuickConnect {
                self.quick.edited();
            }
            if let Some(previous) = previous {
                self.text_history.record(field, previous);
            }
        }
        self.select_all = false;
        self.cursor = Some(start + inserted.chars().count());
    }
}

pub(super) fn byte_index(value: &str, position: usize) -> usize {
    value
        .char_indices()
        .nth(position)
        .map_or(value.len(), |(index, _)| index)
}

impl Field {
    fn is_secret(self) -> bool {
        matches!(
            self,
            Self::Password
                | Self::EditorPassword
                | Self::CredentialSecret
                | Self::GatewayPassword
                | Self::TunnelSecret
                | Self::HelpInvite
                | Self::MasterPassword
                | Self::MasterConfirm
        )
    }
}
