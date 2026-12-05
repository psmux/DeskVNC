use std::{collections::HashSet, fs::File, io::Read, path::Path};

use gpui::{Context, PathPromptOptions, Window};
use vnc_store::{CredentialProfile, Group, HostProfile, Store, Tag};

use super::Library;

const FAVORITES_KEY: &str = "gpui-favorites";

#[derive(Clone, PartialEq, Eq, Default)]
pub enum HostFilter {
    #[default]
    All,
    Nearby,
    Favorites,
    Recents,
    Group(String),
}

#[derive(Clone, Copy, PartialEq, Eq, Default)]
pub enum Sort {
    #[default]
    Name,
    Recent,
    Frequency,
    Group,
}

impl Sort {
    pub fn label(self) -> &'static str {
        match self {
            Self::Name => "Name",
            Self::Recent => "Last connected",
            Self::Frequency => "Most used",
            Self::Group => "Group",
        }
    }

    const KEY: &str = "gpui-library-sort";
    fn setting(self) -> &'static str {
        match self {
            Self::Name => "name",
            Self::Recent => "last-connected",
            Self::Frequency => "frequency",
            Self::Group => "group",
        }
    }

    fn load(value: Option<&str>) -> Self {
        [Self::Name, Self::Recent, Self::Frequency, Self::Group]
            .into_iter()
            .find(|sort| Some(sort.setting()) == value)
            .unwrap_or_default()
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Menu {
    #[cfg(target_os = "macos")]
    Application,
    File,
    Edit,
    Connection,
    View,
    Session,
    Window,
    Help,
    Sort,
    Scan,
    Displays,
    SessionStatus,
    SessionScale,
    SessionQuality,
    SessionKeyboard,
    SessionPointer,
    Os,
    Group,
    Credential,
    HostOption(super::editor_graphical::HostOption),
}

pub struct Catalog {
    pub filter: HostFilter,
    pub list: bool,
    pub sort: Sort,
    pub live_previews: bool,
    pub(super) menu: Option<Menu>,
    pub groups: Vec<Group>,
    pub credentials: Vec<CredentialProfile>,
    pub tags: Vec<Tag>,
    pub selected_tags: HashSet<String>,
    pub any_tag: bool,
    pub favorites: HashSet<String>,
    pub nearby: Vec<HostProfile>,
}

impl Catalog {
    pub fn load(store: &Store) -> anyhow::Result<Self> {
        Ok(Self {
            filter: HostFilter::All,
            list: store.get_setting("gpui-library-layout")?.as_deref() == Some("list"),
            sort: Sort::load(store.get_setting(Sort::KEY)?.as_deref()),
            live_previews: store.get_setting("livePreviews")?.as_deref() == Some("true"),
            menu: None,
            groups: store.list_groups()?,
            credentials: store.list_credentials()?,
            tags: store.list_tags()?,
            selected_tags: HashSet::new(),
            any_tag: false,
            favorites: store
                .get_setting(FAVORITES_KEY)?
                .unwrap_or_default()
                .split('\n')
                .filter(|id| !id.is_empty())
                .map(str::to_owned)
                .collect(),
            nearby: Vec::new(),
        })
    }

    pub fn in_group(&self, host: &HostProfile, group: &str) -> bool {
        let Some(id) = host.group_id.as_deref() else {
            return false;
        };
        id == group
            || self
                .groups
                .iter()
                .any(|child| child.id == id && child.parent_id.as_deref() == Some(group))
    }

    fn matches_library_query(&self, host: &HostProfile, query: &str) -> bool {
        if query.is_empty() {
            return true;
        }
        let names = self
            .tags
            .iter()
            .filter(|tag| host.tags.contains(&tag.id))
            .map(|tag| tag.name.as_str())
            .collect::<Vec<_>>()
            .join(" ");
        fuzzy_score(
            query,
            &format!("{} {} {names}", host.friendly_name, host.address),
        )
        .is_some()
    }

    pub fn hosts<'a>(&self, hosts: &'a [HostProfile], query: &str) -> Vec<&'a HostProfile> {
        let query = query.trim().to_lowercase();
        let mut hosts: Vec<_> = hosts
            .iter()
            .filter(|host| {
                let category = match &self.filter {
                    HostFilter::All => true,
                    HostFilter::Nearby => false,
                    HostFilter::Favorites => self.favorites.contains(&host.id),
                    HostFilter::Recents => host.last_connected.is_some(),
                    HostFilter::Group(id) => self.in_group(host, id),
                };
                let tags_match = self.selected_tags.is_empty()
                    || if self.any_tag {
                        self.selected_tags.iter().any(|tag| host.tags.contains(tag))
                    } else {
                        self.selected_tags.iter().all(|tag| host.tags.contains(tag))
                    };
                category && tags_match && self.matches_library_query(host, &query)
            })
            .collect();

        self.sort_hosts(&mut hosts);
        hosts
    }

    pub fn sort_hosts(&self, hosts: &mut [&HostProfile]) {
        let group = |host: &HostProfile| {
            host.group_id
                .as_ref()
                .and_then(|id| self.groups.iter().find(|group| &group.id == id))
                .map_or("\u{ffff}", |group| group.name.as_str())
        };
        let sort = if self.filter == HostFilter::Recents {
            Sort::Recent
        } else {
            self.sort
        };
        hosts.sort_by_cached_key(|host| match sort {
            Sort::Recent => (
                host.last_connected.unwrap_or(0).saturating_neg(),
                String::new(),
                String::new(),
            ),
            Sort::Frequency => (
                host.connect_count.saturating_neg(),
                String::new(),
                String::new(),
            ),
            Sort::Group => (
                0,
                group(host).to_lowercase(),
                host.friendly_name.to_lowercase(),
            ),
            Sort::Name => (0, String::new(), host.friendly_name.to_lowercase()),
        });
    }
}

pub fn matches_query(host: &HostProfile, query: &str) -> bool {
    fuzzy_score(query, &format!("{} {}", host.friendly_name, host.address)).is_some()
}

pub(super) fn fuzzy_score(query: &str, value: &str) -> Option<i32> {
    let mut query = query.to_lowercase().chars().collect::<Vec<_>>().into_iter();
    let mut next = query.next();
    let mut streak = 0;
    let mut score = 0;
    let mut boundary = true;
    let value = value.to_lowercase();
    for character in value.chars() {
        if next.is_none() {
            break;
        }
        if next == Some(character) {
            streak += 1;
            score += 1 + 2 * streak + if boundary { 6 } else { 0 };
            next = query.next();
        } else {
            streak = 0;
        }
        boundary = matches!(character, ' ' | '-' | '.');
    }
    next.is_none()
        .then_some(score - (value.chars().count() / 8) as i32)
}

impl Library {
    pub(super) fn unsaved_nearby(&self) -> impl Iterator<Item = &HostProfile> {
        self.catalog.nearby.iter().filter(|nearby| {
            !self.hosts.iter().any(|saved| {
                saved.protocol == nearby.protocol
                    && saved.port == nearby.port
                    && vnc_store::normalize_address(&saved.address)
                        == vnc_store::normalize_address(&nearby.address)
            })
        })
    }

    pub(super) fn refresh_demo_nearby(&mut self) {
        self.catalog.nearby = crate::demo::nearby_hosts()
            .into_iter()
            .filter(|nearby| {
                !self
                    .hosts
                    .iter()
                    .any(|host| host.address == nearby.address && host.port == nearby.port)
            })
            .collect();
    }

    pub(super) fn set_list_view(&mut self, list: bool, cx: &mut Context<Self>) {
        let result = self
            .store
            .set_setting("gpui-library-layout", if list { "list" } else { "grid" });
        if result.is_ok() {
            self.catalog.list = list;
        }
        self.catalog.menu = None;
        self.set_result(result.map_err(Into::into), cx);
    }

    pub(super) fn set_sort(&mut self, sort: Sort, cx: &mut Context<Self>) {
        let result = self.store.set_setting(Sort::KEY, sort.setting());
        if result.is_ok() {
            self.catalog.sort = sort;
        }
        self.catalog.menu = None;
        self.set_result(result.map_err(Into::into), cx);
    }

    pub(super) fn set_live_previews(&mut self, enabled: bool, cx: &mut Context<Self>) {
        let result = self
            .store
            .set_setting("livePreviews", if enabled { "true" } else { "false" });
        if result.is_ok() {
            self.catalog.live_previews = enabled;
        }
        self.set_result(result.map_err(Into::into), cx);
    }

    pub(super) fn set_filter(&mut self, filter: HostFilter, cx: &mut Context<Self>) {
        self.catalog.filter = filter;
        self.clear_host_selection(cx);
        self.catalog.menu = None;
        self.field = None;
        cx.notify();
    }

    pub(super) fn toggle_favorite(&mut self, id: &str, cx: &mut Context<Self>) {
        let mut favorites = self.catalog.favorites.clone();
        if !favorites.remove(id) {
            favorites.insert(id.to_owned());
        }
        let mut saved: Vec<_> = favorites.iter().map(String::as_str).collect();
        saved.sort_unstable();
        let result = self.store.set_setting(FAVORITES_KEY, &saved.join("\n"));
        if result.is_ok() {
            self.catalog.favorites = favorites;
        }
        self.set_result(result.map_err(Into::into), cx);
    }

    pub(super) fn add_nearby(
        &mut self,
        nearby: &HostProfile,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let mut profile = nearby.clone();
        profile.id = HostProfile::default().id;
        self.open_editor(profile, false, window, cx);
    }

    pub(super) fn import_rdp(&mut self, window: &Window, cx: &mut Context<Self>) {
        self.catalog.menu = None;
        let selection = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some("Import Remote Desktop Profile".into()),
        });
        cx.spawn_in(window, async move |entity, async_cx| {
            let selected = match selection.await {
                Ok(Ok(Some(paths))) => paths.into_iter().next(),
                Ok(Ok(None)) | Err(_) => None,
                Ok(Err(error)) => {
                    let _ = async_cx.update(|_, app| {
                        entity.update(app, |view, cx| {
                            view.set_result(Err(error), cx);
                        })
                    });
                    return;
                }
            };
            let Some(path) = selected else { return };
            let result = async_cx
                .background_executor()
                .spawn(async move { read_rdp_profile(&path) })
                .await;
            let _ = async_cx.update(|window, app| {
                entity.update(app, |view, cx| match result {
                    Ok(import) => view.open_import(import, window, cx),
                    Err(error) => view.set_result(Err(error), cx),
                })
            });
        })
        .detach();
        cx.notify();
    }
}

fn read_rdp_profile(path: &Path) -> anyhow::Result<vnc_store::RdpImport> {
    anyhow::ensure!(
        path.extension()
            .and_then(|ext| ext.to_str())
            .is_some_and(|ext| ext.eq_ignore_ascii_case("rdp")),
        "Choose an .rdp file."
    );
    let mut bytes = Vec::new();
    File::open(path)?
        .take((vnc_store::MAX_RDP_FILE_BYTES + 1) as u64)
        .read_to_end(&mut bytes)?;
    let name = path.file_name().and_then(|name| name.to_str());
    Ok(vnc_store::parse_rdp_file(&bytes, name)?)
}
