use std::time::Duration;

use gpui::{
    div, prelude::*, px, relative, rgb, rgba, AnyElement, App, ClickEvent, Context, Div,
    FontWeight, IntoElement, MouseButton, Window,
};

use crate::icons::icon;

use super::{
    onboarding::Palette,
    tabs::{next_id, Id},
    view::button,
    Library,
};

pub(super) fn dialog_backdrop() -> Div {
    div()
        .absolute()
        .inset_0()
        .flex()
        .items_center()
        .justify_center()
        .occlude()
        .bg(rgba(0x00000088))
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
}

pub(super) fn dialog(
    palette: Palette,
    title: &'static str,
    width: f32,
    content: impl IntoElement,
    close: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> AnyElement {
    dialog_backdrop()
        .child(
            div()
                .w(px(width))
                .max_w(relative(0.94))
                .max_h(relative(0.85))
                .border_1()
                .border_color(rgb(palette.outline))
                .rounded_xl()
                .bg(rgb(palette.surface))
                .shadow_lg()
                .flex()
                .flex_col()
                .overflow_hidden()
                .child(
                    div()
                        .flex()
                        .flex_shrink_0()
                        .items_center()
                        .justify_between()
                        .px_4()
                        .py_2()
                        .border_b_1()
                        .border_color(rgb(palette.outline))
                        .child(
                            div()
                                .text_size(px(15.))
                                .font_weight(FontWeight::SEMIBOLD)
                                .child(title),
                        )
                        .child(
                            div()
                                .id("dialog-close")
                                .p_2()
                                .cursor_pointer()
                                .rounded_sm()
                                .hover(|style| style.bg(rgb(palette.selected)))
                                .child(icon("close", 14., palette.secondary))
                                .on_click(close),
                        ),
                )
                .child(
                    div()
                        .id("dialog-content")
                        .w_full()
                        .min_h_0()
                        .overflow_y_scroll()
                        .p_5()
                        .child(content),
                ),
        )
        .into_any_element()
}

pub(super) enum NoticeKind {
    Info,
    Success,
    Warning,
    Error,
}

pub(super) struct Notice {
    id: Id,
    kind: NoticeKind,
    message: String,
    action: Option<NoticeAction>,
}

enum NoticeAction {
    Unlock,
    RestoreHosts(Vec<vnc_store::HostProfile>),
    ReleasePage(String),
}

impl Library {
    pub(super) fn show_notice(
        &mut self,
        kind: NoticeKind,
        message: impl Into<String>,
        unlock: bool,
        cx: &mut Context<Self>,
    ) {
        self.push_notice(
            kind,
            message.into(),
            unlock.then_some(NoticeAction::Unlock),
            cx,
        );
    }

    pub(super) fn show_undo_notice(
        &mut self,
        message: String,
        hosts: Vec<vnc_store::HostProfile>,
        cx: &mut Context<Self>,
    ) {
        self.push_notice(
            NoticeKind::Success,
            message,
            Some(NoticeAction::RestoreHosts(hosts)),
            cx,
        );
    }

    pub(super) fn show_release_notice(
        &mut self,
        version: &str,
        url: String,
        cx: &mut Context<Self>,
    ) {
        self.push_notice(
            NoticeKind::Info,
            format!("DeskVNCViewer {version} is available"),
            Some(NoticeAction::ReleasePage(url)),
            cx,
        );
    }

    fn push_notice(
        &mut self,
        kind: NoticeKind,
        message: String,
        action: Option<NoticeAction>,
        cx: &mut Context<Self>,
    ) {
        let id = next_id();
        if self.notices.len() >= 3 {
            self.notices.remove(0);
        }
        self.notices.push(Notice {
            id,
            kind,
            message,
            action,
        });
        cx.spawn(async move |entity, async_cx| {
            async_cx
                .background_executor()
                .timer(Duration::from_secs(4))
                .await;
            let _ = entity.update(async_cx, |this, cx| this.dismiss_notice(id, cx));
        })
        .detach();
        cx.notify();
    }

    fn dismiss_notice(&mut self, id: Id, cx: &mut Context<Self>) {
        self.notices.retain(|notice| notice.id != id);
        cx.notify();
    }

    fn invoke_notice(&mut self, id: Id, window: &mut Window, cx: &mut Context<Self>) {
        let Some(index) = self.notices.iter().position(|notice| notice.id == id) else {
            return;
        };
        let notice = self.notices.remove(index);
        match notice.action {
            Some(NoticeAction::Unlock) => self.request_unlock(window, cx),
            Some(NoticeAction::RestoreHosts(hosts)) => self.restore_deleted_hosts(hosts, cx),
            Some(NoticeAction::ReleasePage(url)) => cx.open_url(&url),
            None => {}
        }
        cx.notify();
    }

    pub(super) fn notifications(&self, cx: &Context<Self>) -> Option<AnyElement> {
        let palette = self.palette;
        (!self.notices.is_empty()).then(|| {
            div()
                .absolute()
                .bottom(px(13.))
                .right(px(16.))
                .w(px(380.))
                .max_w_full()
                .flex()
                .flex_col()
                .gap_2()
                .children(self.notices.iter().map(|notice| {
                    let id = notice.id;
                    let color = match notice.kind {
                        NoticeKind::Info => palette.accent,
                        NoticeKind::Success => 0x58ab7b,
                        NoticeKind::Warning => 0xd9a246,
                        NoticeKind::Error => 0xe16e78,
                    };
                    div()
                        .id(("notice", id))
                        .occlude()
                        .flex()
                        .items_center()
                        .gap_2()
                        .p_2()
                        .rounded_md()
                        .shadow_lg()
                        .border_1()
                        .border_color(rgb(palette.outline))
                        .bg(rgb(palette.surface))
                        .child(
                            div()
                                .size(px(7.))
                                .flex_shrink_0()
                                .rounded_full()
                                .bg(rgb(color)),
                        )
                        .child(div().flex_1().min_w_0().child(notice.message.clone()))
                        .when_some(notice.action.as_ref(), |row, action| {
                            row.child(
                                button(
                                    palette,
                                    "notice-action",
                                    match action {
                                        NoticeAction::Unlock => "Unlock",
                                        NoticeAction::RestoreHosts(_) => "Undo",
                                        NoticeAction::ReleasePage(_) => "Release page",
                                    },
                                    false,
                                )
                                .on_click(cx.listener(
                                    move |this, _, window, cx| {
                                        this.invoke_notice(id, window, cx);
                                    },
                                )),
                            )
                        })
                        .child(
                            div()
                                .id("dismiss-notice")
                                .p_1()
                                .cursor_pointer()
                                .child(icon("close", 13., palette.secondary))
                                .on_click(
                                    cx.listener(move |this, _, _, cx| this.dismiss_notice(id, cx)),
                                ),
                        )
                }))
                .into_any_element()
        })
    }
}
