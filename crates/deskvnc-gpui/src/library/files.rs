use std::{path::PathBuf, sync::Arc};

use gpui::{div, prelude::*, px, rgb, AnyElement, Context, PathPromptOptions, Task, Window};
use remote_core::{ProtocolKind, SshAuthKind};
use tokio_util::{sync::CancellationToken, task::AbortOnDropHandle};
use vnc_files::{
    ConflictPolicy, FileTransferConfig, RemoteEntry, SftpSession, SshAuth, TransferEvent,
};

use super::{
    editor_view::labeled,
    overlays::dialog,
    view::{button, error_line},
    Field, Library,
};
use crate::ssh_host_keys::Keys;

pub(super) struct Panel {
    host: String,
    pub user: String,
    pub port: String,
    profile: Option<String>,
    connection: Option<Arc<SftpSession>>,
    path: String,
    rows: Vec<RemoteEntry>,
    selected: Option<usize>,
    key: Option<FirstKey>,
    status: String,
    error: Option<String>,
    work: Option<Task<()>>,
    transfer: Option<CancellationToken>,
    pub edit: Option<FileEdit>,
    conflict: ConflictPolicy,
}

pub(super) struct FileEdit {
    pub name: String,
    kind: EditKind,
}

enum EditKind {
    NewFolder,
    Rename(RemoteEntry),
    Remove(RemoteEntry),
}

struct FirstKey {
    host: String,
    port: u16,
    key_type: String,
    fingerprint: String,
}

impl Drop for Panel {
    fn drop(&mut self) {
        if let Some(transfer) = &self.transfer {
            transfer.cancel();
        }
    }
}

impl Library {
    pub(super) fn open_files(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(viewer) = self.viewer() else { return };
        let user = viewer
            .ssh_user
            .clone()
            .or_else(|| {
                std::env::var("USER")
                    .or_else(|_| std::env::var("USERNAME"))
                    .ok()
            })
            .unwrap_or_default();
        let port = if viewer.kind() == ProtocolKind::Ssh {
            viewer.endpoint.1
        } else {
            22
        };
        self.files = Some(Panel {
            host: viewer.endpoint.0.clone(),
            user,
            port: port.to_string(),
            profile: viewer.profile_id.clone(),
            connection: None,
            path: String::new(),
            rows: Vec::new(),
            selected: None,
            key: None,
            status: String::new(),
            error: None,
            work: None,
            transfer: None,
            edit: None,
            conflict: ConflictPolicy::Rename,
        });
        self.release_viewer_input(cx);
        self.select(Field::FileUser, window, cx);
    }

    pub(super) fn close_files(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.files = None;
        self.reset_tab_focus(window, cx);
        cx.notify();
    }

    pub(super) fn file_editing(&self) -> bool {
        self.files
            .as_ref()
            .is_some_and(|panel| panel.edit.is_some())
    }

    pub(super) fn cancel_file_edit(&mut self, cx: &mut Context<Self>) {
        if let Some(panel) = &mut self.files {
            panel.edit = None;
        }
        self.field = None;
        cx.notify();
    }

    fn begin_file_edit(&mut self, kind: EditKind, window: &mut Window, cx: &mut Context<Self>) {
        let Some(panel) = &mut self.files else { return };
        if panel.work.is_some() {
            return;
        }
        let name = match &kind {
            EditKind::NewFolder => String::new(),
            EditKind::Rename(entry) | EditKind::Remove(entry) => entry.name.clone(),
        };
        let focus = !matches!(kind, EditKind::Remove(_));
        panel.error = None;
        panel.edit = Some(FileEdit { name, kind });
        if focus {
            self.select(Field::FileName, window, cx);
        } else {
            cx.notify();
        }
    }

    pub(super) fn submit_file_name(&mut self, window: &Window, cx: &mut Context<Self>) {
        if self
            .files
            .as_ref()
            .and_then(|panel| panel.edit.as_ref())
            .is_some_and(|edit| !matches!(edit.kind, EditKind::Remove(_)))
        {
            self.save_file_edit(window, cx);
        }
    }

    fn save_file_edit(&mut self, window: &Window, cx: &mut Context<Self>) {
        let Some(panel) = &mut self.files else { return };
        let Some(connection) = panel.connection.clone() else {
            return;
        };
        if panel.work.is_some() {
            return;
        }
        let Some(edit) = panel.edit.take() else {
            return;
        };
        let destination = if matches!(edit.kind, EditKind::Remove(_)) {
            String::new()
        } else {
            match vnc_files::path::join_remote(&panel.path, edit.name.trim()) {
                Ok(path) => path,
                Err(error) => {
                    panel.error = Some(error.to_string());
                    panel.edit = Some(edit);
                    cx.notify();
                    return;
                }
            }
        };
        self.field = None;
        panel.error = None;
        let request = AbortOnDropHandle::new(self.runtime.spawn(async move {
            match edit.kind {
                EditKind::NewFolder => connection.mkdir(&destination).await,
                EditKind::Rename(entry) => connection.rename(&entry.path, &destination).await,
                EditKind::Remove(entry) => connection.remove(&entry.path, false).await,
            }
        }));
        panel.work = Some(cx.spawn_in(window, async move |entity, async_cx| {
            let result = request
                .await
                .map_err(anyhow::Error::from)
                .and_then(|result| result.map_err(Into::into));
            let _ = async_cx.update(|window, app| {
                entity.update(app, |view, cx| {
                    let Some(panel) = &mut view.files else { return };
                    panel.work = None;
                    match result {
                        Ok(()) => {
                            let path = panel.path.clone();
                            view.load_remote_dir(path, window, cx);
                        }
                        Err(error) => panel.error = Some(error.to_string()),
                    }
                    cx.notify();
                })
            });
        }));
        cx.notify();
    }

    pub(super) fn connect_files(&mut self, window: &Window, cx: &mut Context<Self>) {
        let Some(panel) = &mut self.files else { return };
        if panel.work.is_some() || panel.connection.is_some() || panel.key.is_some() {
            return;
        }
        let Some(port) = panel
            .port
            .trim()
            .parse::<u16>()
            .ok()
            .filter(|port| *port > 0)
        else {
            panel.error = Some("Enter a valid SSH port.".into());
            cx.notify();
            return;
        };
        let user = panel.user.trim().to_owned();
        if user.is_empty() {
            panel.error = Some("Enter the SSH user name.".into());
            cx.notify();
            return;
        }
        let mut config = FileTransferConfig::new(&panel.host, user);
        config.ssh.port = port;
        config.conflict = panel.conflict;
        let profile = panel.profile.clone();
        let store = self.store.clone();
        let credentials = self.credential_store.clone();
        let pins = cx.global::<Keys>().pins.clone();
        let runtime = self.runtime.clone();
        panel.error = None;
        panel.status = "Connecting…".into();
        panel.work = Some(cx.spawn_in(window, async move |entity, async_cx| {
            config = async_cx
                .background_executor()
                .spawn(async move {
                    if let Some(id) = profile {
                        if let Ok(Some(mut saved)) =
                            vnc_store::resolve_host_credentials(&store, &credentials, &id)
                        {
                            let host = store.get_host(&id).ok().flatten();
                            let settings = host
                                .as_ref()
                                .and_then(|host| vnc_store::effective_ssh_settings(&store, host));
                            let settings = vnc_store::SshSettings::parse(settings.as_deref())
                                .ok()
                                .flatten();
                            config.ssh.auth = match settings.map(|value| value.options) {
                                Some(options) if options.auth == SshAuthKind::KeyFile => options
                                    .key_path
                                    .map_or(SshAuth::Agent, |path| SshAuth::KeyFile {
                                        path: path.into(),
                                        passphrase: saved.ssh_passphrase.take(),
                                    }),
                                Some(options) if options.auth == SshAuthKind::Agent => {
                                    SshAuth::Agent
                                }
                                _ => saved
                                    .ssh_password
                                    .take()
                                    .or_else(|| saved.ssh_passphrase.take())
                                    .map_or(SshAuth::Agent, SshAuth::Password),
                            };
                            zeroize::Zeroize::zeroize(&mut saved);
                        }
                    }
                    config
                })
                .await;
            let request = AbortOnDropHandle::new(runtime.spawn(async move {
                let session = Arc::new(SftpSession::connect(config, pins).await?);
                let path = session.home_dir().await?;
                let entries = session.list_dir(&path).await?;
                Ok::<_, vnc_files::Error>((session, path, entries))
            }));
            let result = request.await;
            let _ = async_cx.update(|_, app| {
                entity.update(app, |view, cx| {
                    let Some(panel) = &mut view.files else { return };
                    panel.work = None;
                    panel.status.clear();
                    match result {
                        Ok(Ok((session, path, entries))) => {
                            panel.connection = Some(session);
                            panel.path = path;
                            panel.rows = entries;
                            view.field = None;
                        }
                        Ok(Err(vnc_files::Error::HostKeyUnknown {
                            host,
                            port,
                            key_type,
                            fingerprint,
                        })) => {
                            panel.key = Some(FirstKey {
                                host,
                                port,
                                key_type,
                                fingerprint,
                            });
                            view.field = None;
                        }
                        Ok(Err(error)) => panel.error = Some(error.to_string()),
                        Err(error) => panel.error = Some(error.to_string()),
                    }
                    cx.notify();
                })
            });
        }));
        cx.notify();
    }

    fn load_remote_dir(&mut self, path: String, window: &Window, cx: &mut Context<Self>) {
        let Some(panel) = &mut self.files else { return };
        let Some(connection) = panel.connection.clone() else {
            return;
        };
        if panel.work.is_some() || panel.edit.is_some() {
            return;
        }
        panel.error = None;
        let request = AbortOnDropHandle::new(self.runtime.spawn(async move {
            let path = connection.resolve(&path).await?;
            let rows = connection.list_dir(&path).await?;
            Ok::<_, vnc_files::Error>((path, rows))
        }));
        panel.work = Some(cx.spawn_in(window, async move |entity, async_cx| {
            let outcome = request
                .await
                .map_err(anyhow::Error::from)
                .and_then(|result| result.map_err(Into::into));
            let _ = async_cx.update(|_, app| {
                entity.update(app, |view, cx| {
                    let Some(panel) = &mut view.files else { return };
                    panel.work = None;
                    match outcome {
                        Ok((path, rows)) => {
                            panel.path = path;
                            panel.rows = rows;
                            panel.selected = None;
                        }
                        Err(error) => panel.error = Some(error.to_string()),
                    }
                    cx.notify();
                })
            });
        }));
        cx.notify();
    }

    fn pick_transfer(&mut self, download: bool, window: &Window, cx: &mut Context<Self>) {
        let Some(panel) = &mut self.files else { return };
        if panel.work.is_some() || panel.edit.is_some() {
            return;
        }
        let Some(connection) = panel.connection.clone() else {
            return;
        };
        let remote = if download {
            let Some(entry) = panel.selected.and_then(|index| panel.rows.get(index)) else {
                return;
            };
            entry.path.clone()
        } else {
            panel.path.clone()
        };
        let picker = cx.prompt_for_paths(PathPromptOptions {
            files: !download,
            directories: download,
            multiple: false,
            prompt: Some(
                if download {
                    "Choose the destination folder"
                } else {
                    "Choose a file to upload"
                }
                .into(),
            ),
        });
        let runtime = self.runtime.clone();
        let cancel = CancellationToken::new();
        panel.transfer = Some(cancel.clone());
        panel.error = None;
        panel.work = Some(cx.spawn_in(window, async move |entity, async_cx| {
            let local = match picker.await {
                Ok(Ok(mut paths)) => paths.as_mut().and_then(Vec::pop),
                _ => None,
            };
            if let Some(local) = local {
                let (events, mut updates) = tokio::sync::mpsc::channel(16);
                // The transfer owns its cancellation token and can finish cleaning up
                // a partially written file if the panel is closed during a write.
                let work = runtime.spawn(async move {
                    transfer(connection, remote, local, download, events, cancel).await
                });
                while let Some(event) = updates.recv().await {
                    let _ = async_cx.update(|_, app| {
                        entity.update(app, |view, cx| {
                            let Some(panel) = &mut view.files else { return };
                            panel.status = match event {
                                TransferEvent::Started { name, .. } => name,
                                TransferEvent::Progress {
                                    transferred, total, ..
                                } => format!("{transferred} / {total} bytes"),
                                TransferEvent::Completed { .. } => "Transfer complete".into(),
                                TransferEvent::Cancelled { .. } => "Transfer cancelled".into(),
                                TransferEvent::Failed { error, .. } => {
                                    panel.error = Some(error);
                                    String::new()
                                }
                            };
                            cx.notify();
                        })
                    });
                }
                let _ = work.await;
            }
            let _ = async_cx.update(|window, app| {
                entity.update(app, |view, cx| {
                    let Some(panel) = &mut view.files else { return };
                    panel.work = None;
                    panel.transfer = None;
                    let path = panel.path.clone();
                    if !download && panel.error.is_none() {
                        view.load_remote_dir(path, window, cx);
                    }
                    cx.notify();
                })
            });
        }));
        cx.notify();
    }

    pub(super) fn files_dialog(&self, cx: &Context<Self>) -> Option<AnyElement> {
        let panel = self.files.as_ref()?;
        let palette = self.palette;
        let busy = panel.work.is_some();
        let can_edit = !busy && panel.edit.is_none();
        let selected = panel
            .selected
            .and_then(|index| panel.rows.get(index))
            .cloned();
        let content = div()
            .flex()
            .flex_col()
            .gap_3()
            .child(
                div()
                    .text_color(rgb(palette.secondary))
                    .child(panel.host.clone()),
            )
            .when(panel.connection.is_none() && panel.key.is_none(), |body| {
                let policies = [
                    ("Keep Both", ConflictPolicy::Rename),
                    ("Resume", ConflictPolicy::Resume),
                    ("Skip", ConflictPolicy::Skip),
                ];
                body.child(
                    div()
                        .grid()
                        .grid_cols(2)
                        .gap_2()
                        .child(labeled(
                            palette,
                            "SSH user",
                            self.field("files-user", Field::FileUser, &panel.user, "Username", cx),
                        ))
                        .child(labeled(
                            palette,
                            "SSH port",
                            self.field("files-port", Field::FilePort, &panel.port, "22", cx),
                        )),
                )
                .child(labeled(
                    palette,
                    "If a destination exists",
                    div()
                        .flex()
                        .gap_2()
                        .children(policies.map(|(label, policy)| {
                            button(palette, label, label, panel.conflict == policy).on_click(
                                cx.listener(move |this, _, _, cx| {
                                    if let Some(panel) = &mut this.files {
                                        if panel.work.is_none() {
                                            panel.conflict = policy;
                                        }
                                    }
                                    cx.notify();
                                }),
                            )
                        })),
                ))
                .child(
                    button(
                        palette,
                        "files-connect",
                        if busy { "Connecting…" } else { "Connect" },
                        true,
                    )
                    .on_click(cx.listener(|this, _, window, cx| this.connect_files(window, cx))),
                )
            })
            .children(panel.key.as_ref().map(|key| {
                div()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .child("Verify SSH host key")
                    .child(ssh_transport::host_port(&key.host, key.port))
                    .child(key.key_type.clone())
                    .child(key.fingerprint.clone())
                    .child(
                        button(palette, "files-trust", "Trust and Connect", true).on_click(
                            cx.listener(|this, _, window, cx| {
                                let Some(key) =
                                    this.files.as_mut().and_then(|panel| panel.key.take())
                                else {
                                    return;
                                };
                                let result = cx.global::<Keys>().trust(
                                    &this.store,
                                    &key.host,
                                    key.port,
                                    &key.key_type,
                                    &key.fingerprint,
                                );
                                match result {
                                    Ok(()) => this.connect_files(window, cx),
                                    Err(error) => {
                                        if let Some(panel) = &mut this.files {
                                            panel.error = Some(error.to_string());
                                        }
                                        cx.notify();
                                    }
                                }
                            }),
                        ),
                    )
            }))
            .when(panel.connection.is_some(), |body| {
                let directory = panel.path.clone();
                body.child(
                    div()
                        .flex()
                        .gap_2()
                        .items_center()
                        .child(button(palette, "files-parent", "Parent", false).on_click(
                            cx.listener(|this, _, window, cx| {
                                if let Some(parent) = this.files.as_ref().and_then(|panel| {
                                    vnc_files::path::remote_parent(&panel.path).ok()
                                }) {
                                    this.load_remote_dir(parent, window, cx);
                                }
                            }),
                        ))
                        .child(div().flex_1().child(panel.path.clone()))
                        .child(button(palette, "files-reload", "Refresh", false).on_click(
                            cx.listener(move |this, _, window, cx| {
                                this.load_remote_dir(directory.clone(), window, cx)
                            }),
                        )),
                )
                .child(
                    div()
                        .id("files-entries")
                        .max_h(px(320.))
                        .overflow_y_scroll()
                        .children(panel.rows.iter().enumerate().map(|(index, entry)| {
                            let path = entry.path.clone();
                            div()
                                .id(("file", index))
                                .px_2()
                                .py_1()
                                .flex()
                                .gap_3()
                                .cursor_pointer()
                                .when(panel.selected == Some(index), |row| {
                                    row.bg(rgb(palette.selected))
                                })
                                .child(if entry.is_dir { "Folder" } else { "File" })
                                .child(div().flex_1().child(entry.name.clone()))
                                .child(if entry.is_dir {
                                    String::new()
                                } else {
                                    entry.size.to_string()
                                })
                                .on_click(cx.listener(
                                    move |this, event: &gpui::ClickEvent, window, cx| {
                                        if let Some(panel) = &mut this.files {
                                            panel.selected = Some(index);
                                        }
                                        if event.click_count() > 1 {
                                            if entry_is_directory(this, index) {
                                                this.load_remote_dir(path.clone(), window, cx);
                                            } else {
                                                this.pick_transfer(true, window, cx);
                                            }
                                        }
                                        cx.notify();
                                    },
                                ))
                        })),
                )
                .child(
                    div()
                        .flex()
                        .flex_wrap()
                        .gap_2()
                        .children(can_edit.then(|| {
                            button(palette, "files-upload", "Upload…", false).on_click(cx.listener(
                                |this, _, window, cx| this.pick_transfer(false, window, cx),
                            ))
                        }))
                        .children((can_edit && panel.selected.is_some()).then(|| {
                            button(palette, "files-download", "Download…", false).on_click(
                                cx.listener(|this, _, window, cx| {
                                    this.pick_transfer(true, window, cx)
                                }),
                            )
                        }))
                        .children(can_edit.then(|| {
                            button(palette, "files-new-folder", "New Folder…", false).on_click(
                                cx.listener(|this, _, window, cx| {
                                    this.begin_file_edit(EditKind::NewFolder, window, cx)
                                }),
                            )
                        }))
                        .children(selected.filter(|_| can_edit).map(|entry| {
                            let to_rename = entry.clone();
                            div()
                                .flex()
                                .gap_2()
                                .child(button(palette, "files-rename", "Rename…", false).on_click(
                                    cx.listener(move |this, _, window, cx| {
                                        this.begin_file_edit(
                                            EditKind::Rename(to_rename.clone()),
                                            window,
                                            cx,
                                        );
                                    }),
                                ))
                                .child(button(palette, "files-remove", "Delete…", false).on_click(
                                    cx.listener(move |this, _, window, cx| {
                                        this.begin_file_edit(
                                            EditKind::Remove(entry.clone()),
                                            window,
                                            cx,
                                        );
                                    }),
                                ))
                        }))
                        .children(panel.transfer.as_ref().map(|transfer| {
                            let transfer = transfer.clone();
                            button(palette, "files-cancel-transfer", "Cancel transfer", false)
                                .on_click(move |_, _, _| transfer.cancel())
                        })),
                )
            })
            .children(panel.edit.as_ref().map(|edit| {
                let (title, confirmation) = match &edit.kind {
                    EditKind::NewFolder => ("New Folder", "Create"),
                    EditKind::Rename(_) => ("Rename", "Rename"),
                    EditKind::Remove(_) => ("Delete", "Delete"),
                };
                div()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .rounded_md()
                    .border_1()
                    .border_color(rgb(palette.outline))
                    .p_3()
                    .child(title)
                    .child(match &edit.kind {
                        EditKind::Remove(entry) => div()
                            .child(format!("Delete {} on {}?", entry.path, panel.host))
                            .into_any_element(),
                        _ => self
                            .field("files-name", Field::FileName, &edit.name, "Name", cx)
                            .into_any_element(),
                    })
                    .child(
                        div()
                            .flex()
                            .gap_2()
                            .justify_end()
                            .child(
                                button(palette, "files-edit-cancel", "Cancel", false).on_click(
                                    cx.listener(|this, _, _, cx| this.cancel_file_edit(cx)),
                                ),
                            )
                            .child(
                                button(palette, "files-edit-confirm", confirmation, true).on_click(
                                    cx.listener(|this, _, window, cx| {
                                        this.save_file_edit(window, cx)
                                    }),
                                ),
                            ),
                    )
            }))
            .children((!panel.status.is_empty()).then(|| div().child(panel.status.clone())))
            .children(panel.error.as_deref().map(error_line));
        Some(dialog(
            palette,
            "Files",
            700.,
            content,
            cx.listener(|this, _, window, cx| this.close_files(window, cx)),
        ))
    }
}

fn entry_is_directory(library: &Library, index: usize) -> bool {
    library
        .files
        .as_ref()
        .and_then(|panel| panel.rows.get(index))
        .is_some_and(|entry| entry.is_dir)
}

async fn transfer(
    connection: Arc<SftpSession>,
    remote: String,
    local: PathBuf,
    download: bool,
    events: tokio::sync::mpsc::Sender<TransferEvent>,
    cancel: CancellationToken,
) -> vnc_files::Result<()> {
    let id = uuid::Uuid::new_v4().to_string();
    if download {
        connection
            .download(&remote, &local, id, events, cancel)
            .await
    } else {
        connection.upload(&local, &remote, id, events, cancel).await
    }
}
