use gpui::{div, prelude::*, px, rgb, Div, Stateful};

use super::onboarding::Palette;
use crate::icons::icon;

pub(super) fn checkbox(
    palette: Palette,
    id: &'static str,
    label: &'static str,
    checked: bool,
    focused: bool,
) -> Stateful<Div> {
    div()
        .id(id)
        .flex()
        .items_center()
        .gap_2()
        .py_1()
        .cursor_pointer()
        .child(
            div()
                .size(px(14.))
                .flex_shrink_0()
                .flex()
                .items_center()
                .justify_center()
                .rounded_sm()
                .border_1()
                .border_color(rgb(if checked || focused {
                    palette.accent
                } else {
                    palette.tertiary
                }))
                .bg(rgb(if checked {
                    palette.accent
                } else {
                    palette.inset
                }))
                .when(focused, |mark| {
                    mark.shadow_sm().border_color(rgb(palette.primary))
                })
                .children(checked.then(|| icon("check", 11., palette.accent_fg))),
        )
        .child(label)
}

pub(super) fn switch(
    palette: Palette,
    id: &'static str,
    label: &'static str,
    on: bool,
) -> Stateful<Div> {
    div()
        .id(id)
        .flex()
        .items_center()
        .justify_between()
        .gap_3()
        .py_1()
        .min_h(px(30.))
        .cursor_pointer()
        .child(div().min_w_0().child(label))
        .child(
            div()
                .w(px(36.))
                .h(px(20.))
                .px(px(2.))
                .flex_shrink_0()
                .flex()
                .items_center()
                .when(on, |track| track.justify_end())
                .rounded_full()
                .bg(rgb(if on { palette.accent } else { palette.outline }))
                .child(div().size(px(16.)).rounded_full().bg(rgb(if on {
                    0xffffff
                } else {
                    palette.secondary
                }))),
        )
}

pub(super) fn segment_group(palette: Palette) -> Div {
    div()
        .flex()
        .flex_shrink_0()
        .rounded_md()
        .border_1()
        .border_color(rgb(palette.outline))
        .bg(rgb(palette.surface))
}

pub(super) fn icon_segment(
    palette: Palette,
    name: &'static str,
    active: bool,
    first: bool,
) -> Stateful<Div> {
    div()
        .id(name)
        .size(px(27.))
        .flex()
        .items_center()
        .justify_center()
        // GPUI clips overflow to a rectangle. Round the painted segments too.
        .rounded_md()
        .when(first, |segment| segment.rounded_r_none())
        .when(!first, |segment| segment.rounded_l_none())
        .cursor_pointer()
        .when(active, |segment| segment.bg(rgb(palette.accent)))
        .hover(move |style| {
            style.bg(rgb(if active {
                palette.accent
            } else {
                palette.inset
            }))
        })
        .child(icon(
            name,
            15.,
            if active {
                palette.accent_fg
            } else {
                palette.secondary
            },
        ))
}
