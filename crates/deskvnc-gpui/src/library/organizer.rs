use gpui::{div, prelude::*, px, rgb, AnyElement, Context, Div, Window};
use vnc_store::{Group, Tag};

use crate::icons::icon;

use super::{
    catalog::HostFilter,
    catalog_view::icon_button,
    overlays::{dialog, NoticeKind},
    view::button,
    Field, Library,
};

const COLORS: [u32; 6] = [0xe5544b, 0xe5a53a, 0x34c26b, 0x4f8ef7, 0x8a63e8, 0xe560a8];

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum CategoryKind {
    Group,
    Tag,
}

pub(super) struct NameForm {
    kind: CategoryKind,
    pub name: String,
    color: u32,
}

pub(super) struct Organizer {
    pub groups_visible: bool,
    pub tags_visible: bool,
    pub form: Option<NameForm>,
}

impl Default for Organizer {
    fn default() -> Self {
        Self {
            groups_visible: true,
            tags_visible: true,
            form: None,
        }
    }
}

impl Library {
    pub(super) fn group_rows(
        &self,
        parent: Option<&str>,
        depth: usize,
        cx: &Context<Self>,
    ) -> Vec<AnyElement> {
        let mut groups: Vec<_> = self
            .catalog
            .groups
            .iter()
            .filter(|group| group.parent_id.as_deref() == parent)
            .collect();
        groups.sort_by_key(|group| group.sort);
        let mut rows = Vec::new();
        for group in groups {
            let id = group.id.clone();
            let count = self
                .hosts
                .iter()
                .filter(|host| self.catalog.in_group(host, &group.id))
                .count();
            rows.push(
                self.nav_item(
                    HostFilter::Group(group.id.clone()),
                    &group.name,
                    "folder",
                    Some(count),
                    cx,
                )
                .id(gpui::SharedString::from(group.id.clone()))
                .ml(px((depth * 12) as f32))
                .on_mouse_down(
                    gpui::MouseButton::Right,
                    cx.listener(move |this, event: &gpui::MouseDownEvent, _, cx| {
                        this.open_group_context(id.clone(), event.position, cx);
                    }),
                )
                .into_any_element(),
            );
            if depth == 0 {
                rows.extend(self.group_rows(Some(&group.id), depth + 1, cx));
            }
        }
        rows
    }

    pub(super) fn tag_rows(&self, cx: &Context<Self>) -> AnyElement {
        let palette = self.palette;
        div()
            .flex()
            .flex_wrap()
            .gap_1()
            .px_2()
            .py_1()
            .children(self.catalog.tags.iter().map(|tag| {
                let id = tag.id.clone();
                let active = self.catalog.selected_tags.contains(&id);
                let color = u32::from_str_radix(tag.color.trim_start_matches('#'), 16)
                    .unwrap_or(palette.accent);
                div()
                    .id(gpui::SharedString::from(tag.id.clone()))
                    .flex()
                    .items_center()
                    .gap_1()
                    .px_2()
                    .py(px(2.))
                    .rounded_full()
                    .border_1()
                    .border_color(rgb(if active { color } else { palette.outline }))
                    .bg(rgb(if active { color } else { palette.surface }))
                    .text_color(rgb(if active { 0xffffff } else { palette.secondary }))
                    .cursor_pointer()
                    .hover(|chip| chip.border_color(rgb(color)))
                    .child(div().size(px(7.)).rounded_full().bg(rgb(if active {
                        0xffffff
                    } else {
                        color
                    })))
                    .child(tag.name.clone())
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if !this.catalog.selected_tags.remove(&id) {
                            this.catalog.selected_tags.insert(id.clone());
                        }
                        this.catalog.menu = None;
                        this.field = None;
                        cx.notify();
                    }))
            }))
            .into_any_element()
    }

    pub(super) fn organizer_heading(&self, kind: CategoryKind, cx: &Context<Self>) -> Div {
        let palette = self.palette;
        let (id, label, open) = match kind {
            CategoryKind::Group => ("groups", "GROUPS", self.organizer.groups_visible),
            CategoryKind::Tag => ("tags", "TAGS", self.organizer.tags_visible),
        };
        div()
            .flex()
            .items_center()
            .gap_2()
            .mt_2()
            .px_1()
            .child(
                div()
                    .id(id)
                    .flex()
                    .gap_1()
                    .flex_1()
                    .items_center()
                    .px_1()
                    .py_1()
                    .cursor_pointer()
                    .text_color(rgb(palette.secondary))
                    .child(icon(
                        if open { "chevron" } else { "chevron-right" },
                        12.,
                        palette.secondary,
                    ))
                    .child(label)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        match kind {
                            CategoryKind::Group => {
                                this.organizer.groups_visible = !this.organizer.groups_visible
                            }
                            CategoryKind::Tag => {
                                this.organizer.tags_visible = !this.organizer.tags_visible
                            }
                        }
                        cx.notify();
                    })),
            )
            .when(
                kind == CategoryKind::Tag && self.catalog.tags.len() > 1,
                |heading| {
                    heading.child(
                        button(
                            palette,
                            "tag-match",
                            if self.catalog.any_tag { "OR" } else { "AND" },
                            false,
                        )
                        .h(px(23.))
                        .px_2()
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.catalog.any_tag = !this.catalog.any_tag;
                            cx.notify();
                        })),
                    )
                },
            )
            .child(
                icon_button(
                    palette,
                    if kind == CategoryKind::Group {
                        "new-group"
                    } else {
                        "new-tag"
                    },
                    "plus",
                    false,
                )
                .on_click(
                    cx.listener(move |this, _, window, cx| this.open_name_prompt(kind, window, cx)),
                ),
            )
    }

    pub(super) fn sidebar_footer(&self, cx: &Context<Self>) -> Div {
        let palette = self.palette;
        div()
            .flex()
            .flex_col()
            .gap_1()
            .mt_2()
            .child(
                div()
                    .flex()
                    .h(px(30.))
                    .items_center()
                    .gap_2()
                    .px_2()
                    .text_color(rgb(palette.secondary))
                    .child(icon("agent", 14., palette.secondary))
                    .child("AI Agents"),
            )
            .child(
                div()
                    .id("preferences")
                    .flex()
                    .h(px(30.))
                    .items_center()
                    .gap_2()
                    .px_2()
                    .rounded_md()
                    .text_color(rgb(palette.secondary))
                    .child(icon("settings", 14., palette.secondary))
                    .child("Preferences")
                    .cursor_pointer()
                    .hover(|style| style.bg(rgb(palette.inset)))
                    .on_click(cx.listener(|this, _, _, cx| this.open_preferences(cx))),
            )
    }

    fn open_name_prompt(
        &mut self,
        kind: CategoryKind,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.catalog.menu = None;
        self.organizer.form = Some(NameForm {
            kind,
            name: String::new(),
            color: COLORS[3],
        });
        self.select(Field::CategoryName, window, cx);
    }

    pub(super) fn close_name_prompt(&mut self, cx: &mut Context<Self>) {
        self.organizer.form = None;
        self.field = None;
        cx.notify();
    }

    pub(super) fn save_category(&mut self, cx: &mut Context<Self>) {
        let Some(form) = self.organizer.form.as_ref() else {
            return;
        };
        let name = form.name.trim();
        if name.is_empty() {
            return;
        }
        let id = uuid::Uuid::new_v4().to_string();
        let (kind, result) = match form.kind {
            CategoryKind::Group => {
                let group = Group {
                    id,
                    name: name.to_owned(),
                    parent_id: None,
                    sort: 0,
                };
                (
                    "group",
                    self.store
                        .save_group(&group)
                        .and_then(|_| self.store.list_groups())
                        .map(|groups| self.catalog.groups = groups),
                )
            }
            CategoryKind::Tag => {
                let tag = Tag {
                    id,
                    name: name.to_owned(),
                    color: format!("#{:06x}", form.color),
                };
                (
                    "tag",
                    self.store
                        .save_tag(&tag)
                        .and_then(|_| self.store.list_tags())
                        .map(|tags| self.catalog.tags = tags),
                )
            }
        };
        match result {
            Ok(()) => self.show_notice(
                NoticeKind::Success,
                format!("Created the {kind} {name}"),
                false,
                cx,
            ),
            Err(error) => self.show_notice(
                NoticeKind::Error,
                format!("Could not create the {kind}: {error}"),
                false,
                cx,
            ),
        }
        self.close_name_prompt(cx);
    }

    pub(super) fn name_prompt(&self, cx: &Context<Self>) -> Option<AnyElement> {
        let form = self.organizer.form.as_ref()?;
        let tag = form.kind == CategoryKind::Tag;
        let palette = self.palette;
        let content = div()
            .flex()
            .flex_col()
            .gap_3()
            .child(self.field(
                "category-name",
                Field::CategoryName,
                &form.name,
                if tag { "prod" } else { "Office" },
                cx,
            ))
            .when(tag, |body| {
                body.child(div().flex().gap_2().children(COLORS.map(|color| {
                    div()
                        .id(("tag-color", color))
                        .size(px(24.))
                        .rounded_full()
                        .border_2()
                        .bg(rgb(color))
                        .border_color(rgb(if form.color == color {
                            palette.primary
                        } else {
                            color
                        }))
                        .cursor_pointer()
                        .on_click(cx.listener(move |this, _, _, cx| {
                            if let Some(form) = &mut this.organizer.form {
                                form.color = color;
                                cx.notify();
                            }
                        }))
                })))
            })
            .child(
                div()
                    .flex()
                    .justify_end()
                    .gap_2()
                    .child(
                        button(palette, "cancel-category", "Cancel", false)
                            .on_click(cx.listener(|this, _, _, cx| this.close_name_prompt(cx))),
                    )
                    .child(
                        button(palette, "create-category", "Create", true)
                            .when(form.name.trim().is_empty(), |button| {
                                button.opacity(0.5).cursor_default()
                            })
                            .when(!form.name.trim().is_empty(), |button| {
                                button
                                    .on_click(cx.listener(|this, _, _, cx| this.save_category(cx)))
                            }),
                    ),
            );
        Some(dialog(
            palette,
            if tag { "New Tag" } else { "New Group" },
            400.,
            content,
            cx.listener(|this, _, _, cx| this.close_name_prompt(cx)),
        ))
    }
}
