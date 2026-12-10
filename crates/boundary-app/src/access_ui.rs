//! The list of what a helper may do, drawn the same way for this computer,
//! for each paired helper and for the unattended password.

use boundary_session::permissions::{Permission, Permissions};
use eframe::egui;

use crate::theme;

/// What the person did to a list this frame.
#[derive(Default)]
pub struct Changed {
    /// A box other than the system account changed.
    pub any: bool,
    /// They asked to switch running commands as the system account on or
    /// off. That never happens on a click alone: the caller confirms it and
    /// asks for an administrator.
    pub system_tools: Option<bool>,
}

/// Draw `p` with Select all on top. `id` keeps the widgets of two lists
/// apart. `system_row` shows running commands as the system account, which
/// Select all never touches; `system_granted` is whether an administrator's
/// file says yes now.
pub fn list(
    ui: &mut egui::Ui,
    id: &str,
    p: &mut Permissions,
    system_row: bool,
    system_granted: bool,
) -> Changed {
    let mut changed = Changed::default();
    ui.push_id(id, |ui| {
        let mut all = p.all_selected();
        if ui
            .checkbox(&mut all, egui::RichText::new("Select all").strong())
            .on_hover_text("Everything below except running commands as the system account, which always needs its own choice.")
            .changed()
        {
            p.select(all);
            changed.any = true;
        }
        ui.indent("permissions", |ui| {
            for which in Permission::ALL {
                if which == Permission::SystemTools {
                    continue;
                }
                let mut on = p.get(which);
                if ui.checkbox(&mut on, which.label()).changed() {
                    p.set(which, on);
                    changed.any = true;
                }
                theme::small(ui, which.detail());
            }
            if system_row {
                ui.add_space(6.0);
                let mut on = system_granted;
                if ui
                    .checkbox(&mut on, Permission::SystemTools.label())
                    .changed()
                {
                    changed.system_tools = Some(on);
                }
                theme::small(ui, Permission::SystemTools.detail());
            }
        });
    });
    changed
}

/// One line saying whether something is in place, with a button to fix it
/// when it is not. True when the button was clicked.
pub fn state_row(ui: &mut egui::Ui, label: &str, ok: bool, fix: &str) -> bool {
    let mut clicked = false;
    ui.horizontal(|ui| {
        let pal = theme::pal(ui.ctx());
        if ok {
            ui.colored_label(pal.success, "Allowed");
        } else {
            ui.colored_label(pal.danger, "Missing");
        }
        ui.label(label);
        if !ok && ui.button(fix).clicked() {
            clicked = true;
        }
    });
    clicked
}
