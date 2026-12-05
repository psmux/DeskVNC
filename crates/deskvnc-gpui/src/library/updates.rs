use std::time::{Duration, SystemTime, UNIX_EPOCH};

use app_update::{
    github::{Cache, CheckError, GitHub},
    release::{latest_stable, Release},
    version::is_newer,
};
use gpui::{div, prelude::*, rgb, Context, Div, Task};
use serde::{Deserialize, Serialize};

use super::{view::button, Library};

const CURRENT: &str = env!("CARGO_PKG_VERSION");
const AUTO: &str = "update_auto_check";
const CACHE: &str = "update_cache";
const NOTIFIED: &str = "update_notified_version";

#[derive(Clone, Default, Deserialize, Serialize)]
struct Checked {
    at: u64,
    cache: Cache,
}

#[derive(Default)]
pub(super) struct Updates {
    check: Option<Task<()>>,
    error: Option<anyhow::Error>,
}

impl Library {
    pub(super) fn start_update_schedule(&self, cx: &mut Context<Self>) {
        cx.spawn(async move |entity, async_cx| {
            let timer = async_cx.background_executor().clone();
            timer.timer(Duration::from_secs(45)).await;
            loop {
                if entity
                    .update(async_cx, |view, cx| {
                        if view.preference(AUTO, true)
                            && now().saturating_sub(view.update_cache().at) >= 86400
                        {
                            view.check_updates(true, cx);
                        }
                    })
                    .is_err()
                {
                    break;
                }
                timer.timer(Duration::from_secs(3600)).await;
            }
        })
        .detach();
    }

    fn update_cache(&self) -> Checked {
        self.store
            .get_setting(CACHE)
            .ok()
            .flatten()
            .and_then(|value| serde_json::from_str(&value).ok())
            .unwrap_or_default()
    }

    pub(super) fn check_updates(&mut self, automatic: bool, cx: &mut Context<Self>) {
        if self.updates.check.is_some() {
            return;
        }
        self.updates.error = None;
        let cached = self.update_cache();
        let request = tokio_util::task::AbortOnDropHandle::new(self.runtime.spawn(async move {
            let client = GitHub::new(&format!(
                "DeskVNCViewer/{CURRENT} (+{})",
                app_update::RELEASES_PAGE
            ))?;
            client.releases(Some(&cached.cache)).await
        }));
        self.updates.check = Some(cx.spawn(async move |entity, async_cx| {
            let completed = request
                .await
                .map_err(anyhow::Error::from)
                .and_then(|result| result.map_err(Into::into));
            let _ = entity.update(async_cx, |view, cx| {
                view.updates.check = None;
                let result = completed.and_then(|cache| {
                    let checked = Checked { at: now(), cache };
                    view.store
                        .set_setting(CACHE, &serde_json::to_string(&checked)?)?;
                    let release = latest_stable(&checked.cache.releases);
                    if let Some(newer) = release
                        .and_then(Release::version)
                        .filter(|latest| automatic && is_newer(latest, CURRENT))
                    {
                        if view.store.get_setting(NOTIFIED)?.as_deref() != Some(&newer) {
                            view.store.set_setting(NOTIFIED, &newer)?;
                            view.show_release_notice(&newer, release_page(release).to_owned(), cx);
                        }
                    }
                    Ok(())
                });
                view.updates.error = result.err();
                cx.notify();
            });
        }));
        cx.notify();
    }

    pub(super) fn update_preferences(&self, cx: &Context<Self>) -> Div {
        let palette = self.palette;
        let checked = self.update_cache();
        let latest = latest_stable(&checked.cache.releases);
        let version = latest.and_then(Release::version);
        let available = version
            .as_deref()
            .filter(|version| is_newer(version, CURRENT));
        let url = release_page(latest.filter(|_| available.is_some())).to_owned();
        let checking = self.updates.check.is_some();
        let headline = if checking {
            "Checking for updates".to_owned()
        } else if let Some(error) = &self.updates.error {
            update_error(error).to_owned()
        } else if let Some(version) = &available {
            format!("Version {version} is available. Download it from the release page on GitHub.")
        } else if checked.at != 0 {
            "You have the newest version.".to_owned()
        } else {
            "Not checked yet.".to_owned()
        };
        let checked_at = i64::try_from(checked.at)
            .ok()
            .filter(|at| *at != 0)
            .and_then(|at| chrono::DateTime::from_timestamp(at, 0));
        div()
            .flex()
            .flex_col()
            .gap_3()
            .child(
                div().child(format!("Installed version {CURRENT}")).child(
                    div()
                        .text_sm()
                        .text_color(rgb(palette.secondary))
                        .children(version.as_deref().map(|version| {
                            div().child(format!("Newest release: version {version}"))
                        }))
                        .children(checked_at.map(|at| {
                            let at = at.with_timezone(&chrono::Local).format("%b %-d, %Y, %H:%M");
                            div().child(format!("Last checked {at}"))
                        })),
                ),
            )
            .child(headline)
            .children(
                self.updates
                    .error
                    .as_ref()
                    .filter(|_| !checking)
                    .map(|error| {
                        div()
                            .text_xs()
                            .text_color(rgb(palette.secondary))
                            .child(error.to_string())
                    }),
            )
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .gap_2()
                    .child(
                        button(palette, "check-updates", "Check for updates", false)
                            .when(checking, |button| button.opacity(0.55).cursor_default())
                            .when(!checking, |button| {
                                button.on_click(
                                    cx.listener(|this, _, _, cx| this.check_updates(false, cx)),
                                )
                            }),
                    )
                    .child(
                        button(
                            palette,
                            "release-page",
                            "Open the release page on GitHub",
                            available.is_some(),
                        )
                        .on_click(move |_, _, cx| cx.open_url(&url)),
                    ),
            )
            .child(div().mt_2().child("Automatic checks"))
            .child(self.preference_toggle(AUTO, "Check for updates automatically", true, cx))
    }
}

fn release_page(release: Option<&Release>) -> &str {
    release
        .map(|release| release.html_url.as_str())
        .filter(|url| app_update::is_release_page(url))
        .unwrap_or(app_update::RELEASES_PAGE)
}

fn update_error(error: &anyhow::Error) -> &'static str {
    match error.downcast_ref::<CheckError>() {
        Some(CheckError::Offline(_)) => {
            "GitHub could not be reached. Check the connection and try again."
        }
        Some(CheckError::RateLimited { .. }) => {
            "GitHub is limiting requests from this network for now. Try again in an hour."
        }
        _ => "The update check did not work. Try again later.",
    }
}

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |time| time.as_secs())
}
