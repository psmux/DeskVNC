use gpui::{
    div, prelude::*, px, rgb, rgba, AnyElement, Context, Div, FontWeight, Window, WindowAppearance,
};
use vnc_store::HostProfile;

use crate::icons::icon;

use super::{view::error_line, Library};

const ONBOARDED: &str = "onboarded";
const THEME: &str = "theme";

#[derive(Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum Theme {
    #[default]
    System,
    Light,
    Dark,
}
impl gpui::Global for Theme {}

impl Theme {
    fn parse(value: Option<&str>) -> Self {
        match value {
            Some("light") => Self::Light,
            Some("dark") => Self::Dark,
            _ => Self::System,
        }
    }

    fn as_str(self) -> &'static str {
        match self {
            Self::System => "system",
            Self::Light => "light",
            Self::Dark => "dark",
        }
    }

    pub(super) fn dark(self, window: &Window) -> bool {
        match self {
            Self::Light => false,
            Self::Dark => true,
            Self::System => matches!(
                window.appearance(),
                WindowAppearance::Dark | WindowAppearance::VibrantDark
            ),
        }
    }
}

pub(super) struct Onboarding {
    step: u8,
    pub ran_discovery: bool,
    focus: [gpui::FocusHandle; 7],
}

#[derive(Clone, Copy)]
pub(super) struct Palette {
    pub canvas: u32,
    pub surface: u32,
    pub inset: u32,
    border: u32,
    pub primary: u32,
    pub secondary: u32,
    pub tertiary: u32,
    pub accent: u32,
    pub accent_fg: u32,
    pub selected: u32,
    pub outline: u32,
    pub danger: u32,
    pub warning: u32,
}

impl Palette {
    pub fn for_theme(dark: bool) -> Self {
        if dark {
            Self {
                canvas: 0x111318,
                surface: 0x1a1d24,
                inset: 0x0c0e12,
                border: 0xffffff17,
                primary: 0xe9ebef,
                secondary: 0xa4aab6,
                tertiary: 0x757c89,
                accent: 0x5b95f5,
                accent_fg: 0x0b1220,
                selected: 0x202939,
                outline: 0x2f3138,
                danger: 0xf2999f,
                warning: 0xe7b75d,
            }
        } else {
            Self {
                canvas: 0xf4f5f7,
                surface: 0xffffff,
                inset: 0xeceef1,
                border: 0x161a221a,
                primary: 0x1a1d23,
                secondary: 0x4c5361,
                tertiary: 0x878e9b,
                accent: 0x2f6fe4,
                accent_fg: 0xffffff,
                selected: 0xeaf1fc,
                outline: 0xe8e8e9,
                danger: 0xb73343,
                warning: 0x9b650f,
            }
        }
    }
}

impl Library {
    pub fn start_desktop(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let settings = self
            .store
            .get_setting(ONBOARDED)
            .and_then(|completed| Ok((completed, self.store.get_setting(THEME)?)));
        match settings {
            Ok((completed, theme)) => {
                cx.set_global(Theme::parse(theme.as_deref()));
                if completed.as_deref() != Some("true") {
                    self.onboarding = Some(Onboarding {
                        step: 0,
                        ran_discovery: false,
                        focus: std::array::from_fn(|_| cx.focus_handle()),
                    });
                }
            }
            Err(error) => self.error = Some(error.to_string()),
        }
        cx.observe_window_appearance(window, |_, _, cx| cx.notify())
            .detach();
        self.start_discovery(window, cx);
        self.start_update_schedule(cx);
        self.check_vault_at_start(window, cx);
        cx.notify();
    }

    pub(super) fn select_theme(&mut self, theme: Theme, cx: &mut Context<Self>) {
        let result = self.store.set_setting(THEME, theme.as_str());
        if result.is_ok() {
            cx.set_global(theme);
            cx.refresh_windows();
        }
        self.set_result(result.map_err(Into::into), cx);
    }

    pub(super) fn advance_onboarding(&mut self, cx: &mut Context<Self>) {
        if let Some(onboarding) = &mut self.onboarding {
            onboarding.step = (onboarding.step + 1).min(2);
            cx.notify();
        }
    }

    fn finish_onboarding(
        &mut self,
        host: Option<HostProfile>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let result = self.store.set_setting(ONBOARDED, "true");
        if result.is_ok() {
            self.onboarding = None;
            if let Some(profile) = host {
                self.add_nearby(&profile, window, cx);
            }
        }
        self.set_result(result.map_err(Into::into), cx);
    }

    pub(super) fn onboarding_view(
        &self,
        onboarding: &Onboarding,
        window: &Window,
        cx: &Context<Self>,
    ) -> AnyElement {
        let theme = *cx.global::<Theme>();
        let colors = Palette::for_theme(theme.dark(window));
        let (symbol, title, description) = match onboarding.step {
            0 => ("monitor", "Welcome to DeskVNCViewer", "See and control your other computers, fast, secure, and entirely yours. No account, ever."),
            1 => ("bolt", "Find your computers", "DeskVNCViewer listens for computers advertising screen sharing on your local network. Your OS may ask permission to access the local network, that's this feature."),
            _ => ("lock", "Save your first computer", "Give it a friendly name and, if you save a password, it's stored in your system keychain, never in a file."),
        };
        let content = match onboarding.step {
            0 => div()
                .child(div().mb_2().text_size(px(12.)).text_color(rgb(colors.secondary)).child("Appearance"))
                .child(div().flex().gap_2().children([
                    ("follow-system", "Follow System", Theme::System),
                    ("light-theme", "Light", Theme::Light),
                    ("dark-theme", "Dark", Theme::Dark),
                ].into_iter().enumerate().map(|(index, (id, label, choice))| {
                    let selected = theme == choice;
                    control(onboarding_button(colors, id, label, false).flex_1()
                        .when(selected, |button| button.border_color(rgb(colors.accent)).font_weight(FontWeight::MEDIUM)),
                        &onboarding.focus[index], colors, cx, move |view, _, cx| view.select_theme(choice, cx))
                }))).into_any_element(),
            1 if !onboarding.ran_discovery => div().flex().justify_center()
                .child(control(onboarding_button(colors, "onboarding-discover", "Find computers on my network", true)
                    .child(icon("bolt", 14., colors.accent_fg)),
                    &onboarding.focus[0], colors, cx, |view, _, cx| view.start_discovery_scan(cx))).into_any_element(),
            1 => {
                let scanning = self.discovery.as_ref().is_some_and(|discovery| discovery.scan.is_some());
                div().p_3().border_1().border_color(rgba(colors.border)).rounded_md().bg(rgb(colors.inset))
                    .when(scanning, |panel| panel.child(div().mb_2().h(px(2.)).w_1_3().bg(rgb(colors.accent))))
                    .when(self.catalog.nearby.is_empty(), |panel| panel.child(
                        note(colors, if scanning { "Scanning your network…" } else { "Nothing found yet, some computers don't advertise themselves. You can add one manually later." })
                    ))
                    .child(div().id("onboarding-discovered").max_h(px(160.)).overflow_y_scroll()
                        .children(self.catalog.nearby.iter().map(|host| discovered_row(colors, host)))).into_any_element()
            }
            _ => div()
                .when(self.catalog.nearby.is_empty(), |panel| panel.child(note(colors, "No discovered computers to pre-fill, use “+ New Host” in the library instead.")))
                .children(self.catalog.nearby.iter().take(4).enumerate().map(|(index, host)| {
                    let profile = host.clone();
                    control(discovered_row(colors, host).id(("onboarding-save", index)).cursor_pointer()
                        .border_1().border_color(rgba(colors.border)).rounded_md().mb_1()
                        .hover(|row| row.border_color(rgb(colors.accent)))
                        .child(div().text_size(px(12.)).text_color(rgb(colors.accent)).child("Save…")),
                        &onboarding.focus[index], colors, cx, move |view, window, cx| view.finish_onboarding(Some(profile.clone()), window, cx))
                })).into_any_element(),
        };
        let skip = control(
            div()
                .id("onboarding-skip")
                .text_color(rgb(colors.tertiary))
                .cursor_pointer()
                .child("Skip"),
            &onboarding.focus[4],
            colors,
            cx,
            |view, window, cx| view.finish_onboarding(None, window, cx),
        );
        let back = (onboarding.step > 0).then(|| {
            control(
                onboarding_button(colors, "onboarding-back", "Back", false),
                &onboarding.focus[5],
                colors,
                cx,
                |view, _, cx| {
                    if let Some(onboarding) = &mut view.onboarding {
                        onboarding.step = onboarding.step.saturating_sub(1);
                        cx.notify();
                    }
                },
            )
        });
        let next = if onboarding.step < 2 {
            control(
                onboarding_button(colors, "onboarding-continue", "Continue", true),
                &onboarding.focus[6],
                colors,
                cx,
                |view, _, cx| view.advance_onboarding(cx),
            )
        } else {
            control(
                onboarding_button(colors, "onboarding-open", "Open my library", true),
                &onboarding.focus[6],
                colors,
                cx,
                |view, window, cx| view.finish_onboarding(None, window, cx),
            )
        };
        let progress = div().mb_6().flex().gap_2().children((0..3).map(|step| {
            div()
                .h(px(4.))
                .flex_1()
                .rounded_full()
                .bg(rgb(if step <= onboarding.step {
                    colors.accent
                } else {
                    colors.inset
                }))
        }));
        let step = div()
            .flex()
            .flex_col()
            .gap_5()
            .child(
                div()
                    .flex()
                    .justify_center()
                    .child(icon(symbol, 56., colors.accent)),
            )
            .child(
                div()
                    .text_center()
                    .text_size(px(20.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(title),
            )
            .child(
                div()
                    .text_center()
                    .text_color(rgb(colors.secondary))
                    .child(description),
            )
            .child(content);
        div()
            .size_full()
            .tab_group()
            .p_6()
            .flex()
            .items_center()
            .justify_center()
            .bg(rgb(colors.canvas))
            .child(
                div()
                    .w(px(520.))
                    .max_w_full()
                    .p_8()
                    .rounded_lg()
                    .border_1()
                    .border_color(rgba(colors.border))
                    .bg(rgb(colors.surface))
                    .text_color(rgb(colors.primary))
                    .text_size(px(14.))
                    .shadow_lg()
                    .child(progress)
                    .child(step)
                    .children(self.error.as_deref().map(error_line))
                    .child(
                        div()
                            .mt_8()
                            .flex()
                            .items_center()
                            .justify_between()
                            .child(skip)
                            .child(div().flex().gap_2().children(back).child(next)),
                    ),
            )
            .into_any_element()
    }
}

fn control(
    button: gpui::Stateful<Div>,
    focus: &gpui::FocusHandle,
    palette: Palette,
    cx: &Context<Library>,
    action: impl Fn(&mut Library, &mut Window, &mut Context<Library>) + Clone + 'static,
) -> gpui::Stateful<Div> {
    let click = action.clone();
    button
        .track_focus(focus)
        .tab_index(0)
        .focus(|style| style.border_1().border_color(rgb(palette.accent)))
        .on_click(cx.listener(move |view, _, window, cx| click(view, window, cx)))
        .on_key_down(
            cx.listener(move |view, event: &gpui::KeyDownEvent, window, cx| {
                if !event.is_held && matches!(event.keystroke.key.as_str(), "enter" | "space") {
                    cx.stop_propagation();
                    action(view, window, cx);
                }
            }),
        )
}

fn note(palette: Palette, text: &'static str) -> Div {
    div()
        .text_center()
        .text_size(px(12.))
        .text_color(rgb(palette.tertiary))
        .child(text)
}

fn discovered_row(palette: Palette, host: &HostProfile) -> Div {
    let address = host
        .address
        .split_once('@')
        .map_or(host.address.as_str(), |(_, address)| address);
    div()
        .flex()
        .items_center()
        .gap_2()
        .px_2()
        .py_1()
        .child(icon("monitor", 15., palette.tertiary))
        .child(
            div()
                .min_w_0()
                .flex_1()
                .truncate()
                .child(host.friendly_name.clone()),
        )
        .child(
            div()
                .text_size(px(12.))
                .text_color(rgb(palette.tertiary))
                .child(address.to_owned()),
        )
}

fn onboarding_button(
    palette: Palette,
    id: &'static str,
    text: &'static str,
    primary: bool,
) -> gpui::Stateful<Div> {
    div()
        .id(id)
        .flex()
        .items_center()
        .justify_center()
        .gap_2()
        .px_3()
        .py_2()
        .rounded_md()
        .border_1()
        .border_color(if primary {
            rgb(palette.accent)
        } else {
            rgba(palette.border)
        })
        .bg(rgb(if primary {
            palette.accent
        } else {
            palette.surface
        }))
        .text_color(rgb(if primary {
            palette.accent_fg
        } else {
            palette.secondary
        }))
        .cursor_pointer()
        .child(text)
}
