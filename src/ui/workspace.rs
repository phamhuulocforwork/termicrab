//! Main application shell: host list, tabs, sessions and connection prompts.

use std::{
    collections::HashMap,
    sync::Arc,
};

use gpui::prelude::*;
use gpui::{Context, Entity, Render, Window, div, px};
use gpui_component::button::{Button, ButtonVariants};
use gpui_component::{ActiveTheme, h_flex, v_flex};
use tokio::sync::{Mutex, mpsc};
use uuid::Uuid;

use crate::{
    editor::LogHighlighter,
    host::Host,
    ssh::{KeyPrompt, Pty, SftpClient, SshSession},
    terminal::TerminalEngine,
    vault::Vault,
};

use super::{
    editor_view::EditorView,
    host_dialog::{HostDialog, HostDialogEvent, HostDialogMode},
    sftp_view::{SftpEvent, SftpView},
    sidebar::{SidebarEvent, SidebarView},
    tabs::{AppTab, TabKind, TabStrip, TabsEvent},
    terminal_view::TerminalView,
};

struct PendingSftp {
    host_id: Uuid,
    host_name: String,
    client: SftpClient,
    path: String,
}

struct PendingFile {
    host_id: Uuid,
    host_name: String,
    client: SftpClient,
    path: String,
}

#[derive(Clone)]
enum TabRequest {
    Terminal,
    Sftp(String),
    File(String),
}

pub struct WorkspaceView {
    vault: Vault,
    sessions: HashMap<Uuid, Arc<SshSession>>,
    tabs: Vec<AppTab>,
    requests: Vec<TabRequest>,
    active: Option<usize>,
    sidebar: Entity<SidebarView>,
    tab_strip: Entity<TabStrip>,
    dialog: Option<Entity<HostDialog>>,
    notice_tx: mpsc::UnboundedSender<KeyPrompt>,
    /// Host-key prompts are queued so a second request cannot overwrite an
    /// unanswered first one. The id addresses one entry from its buttons.
    pending_prompt: Vec<(u64, KeyPrompt)>,
    next_prompt_id: u64,
    pending_sftp: Vec<PendingSftp>,
    pending_file: Vec<PendingFile>,
    error: Option<String>,
    disconnected: Vec<Uuid>,
}

impl WorkspaceView {
    pub fn new(vault: Vault, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let (notice_tx, notice_rx) = mpsc::unbounded_channel();
        let rx = Arc::new(Mutex::new(notice_rx));
        let this = cx.spawn(async move |this, cx| loop {
            let prompt = { rx.lock().await.recv().await };
            let Some(prompt) = prompt else { break };
            let _ = this.update(cx, |this, cx| {
                this.next_prompt_id = this.next_prompt_id.wrapping_add(1);
                let id = this.next_prompt_id;
                this.pending_prompt.push((id, prompt));
                cx.notify();
            });
        });
        this.detach();

        let sidebar = cx.new(|cx| SidebarView::new(window, cx));
        let tab_strip = cx.new(|_| TabStrip::new());
        let mut this = Self {
            vault,
            sessions: HashMap::new(),
            tabs: Vec::new(),
            requests: Vec::new(),
            active: None,
            sidebar,
            tab_strip,
            dialog: None,
            notice_tx,
            pending_prompt: Vec::new(),
            next_prompt_id: 0,
            pending_sftp: Vec::new(),
            pending_file: Vec::new(),
            error: None,
            disconnected: Vec::new(),
        };
        this.refresh_hosts(cx);
        this.watch_connections(cx);

        cx.subscribe_in(&this.sidebar, window, |this, _, event, window, cx| {
            match event {
                SidebarEvent::Add => this.open_add_dialog(window, cx),
                SidebarEvent::Edit(host) => this.open_edit_dialog(host.clone(), window, cx),
                SidebarEvent::Delete(host) => {
                    if let Err(err) = this.vault.remove_host(host.id) {
                        this.error = Some(err.to_string());
                    }
                    this.sessions.remove(&host.id);
                    this.disconnected.retain(|id| *id != host.id);
                    this.refresh_hosts(cx);
                }
                SidebarEvent::OpenTerminal(host) => this.open_host_terminal(host.clone(), cx),
                SidebarEvent::OpenSftp(host) => this.open_host_sftp(host.clone(), cx),
            }
        })
        .detach();
        cx.subscribe_in(&this.tab_strip, window, |this, _, event, _, cx| match event {
            TabsEvent::Select(index) => {
                this.active = Some(*index);
                this.sync_tabs(cx);
            }
            TabsEvent::Close(index) => {
                if *index < this.tabs.len() {
                    this.tabs.remove(*index);
                    this.requests.remove(*index);
                    this.active = if this.tabs.is_empty() {
                        None
                    } else {
                        Some((*index).min(this.tabs.len() - 1))
                    };
                    this.sync_tabs(cx);
                }
            }
        })
        .detach();
        this
    }

    fn refresh_hosts(&mut self, cx: &mut Context<Self>) {
        let hosts = self.vault.hosts().to_vec();
        self.sidebar.update(cx, |sidebar, cx| sidebar.set_hosts(hosts, cx));
    }

    /// Poll the live sessions so a dropped SSH connection actually surfaces the
    /// banner + Reconnect button instead of going unnoticed.
    fn watch_connections(&self, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| loop {
            tokio::time::sleep(std::time::Duration::from_secs(2)).await;
            let updated = this.update(cx, |this, cx| {
                let mut newly_closed = Vec::new();
                for (host_id, session) in &this.sessions {
                    if session.handle.is_closed() && !this.disconnected.contains(host_id) {
                        newly_closed.push(*host_id);
                    }
                }
                if !newly_closed.is_empty() {
                    this.disconnected.extend(newly_closed);
                    cx.notify();
                }
            });
            if updated.is_err() {
                break;
            }
        })
        .detach();
    }

    fn mark_disconnected(&mut self, host_id: Uuid) {
        if !self.disconnected.contains(&host_id) {
            self.disconnected.push(host_id);
        }
    }

    fn sync_tabs(&mut self, cx: &mut Context<Self>) {
        let tabs = self
            .tabs
            .iter()
            .map(|tab| AppTab {
                host_id: tab.host_id,
                title: tab.title.clone(),
                kind: match &tab.kind {
                    TabKind::Terminal(view) => TabKind::Terminal(view.clone()),
                    TabKind::Sftp(view) => TabKind::Sftp(view.clone()),
                    TabKind::File(view) => TabKind::File(view.clone()),
                },
                file_path: tab.file_path.clone(),
            })
            .collect();
        self.tab_strip
            .update(cx, |strip, cx| strip.set_tabs(tabs, self.active, cx));
        cx.notify();
    }

    fn open_add_dialog(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let dialog = cx.new(|cx| HostDialog::new(HostDialogMode::Add, window, cx));
        self.watch_dialog(dialog, window, cx);
    }

    fn open_edit_dialog(&mut self, host: Host, window: &mut Window, cx: &mut Context<Self>) {
        let dialog = cx.new(|cx| HostDialog::new(HostDialogMode::Edit(host.id), window, cx));
        dialog.update(cx, |dialog, cx| dialog.with_host(&host, window, cx));
        self.watch_dialog(dialog, window, cx);
    }

    fn watch_dialog(
        &mut self,
        dialog: Entity<HostDialog>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        cx.subscribe_in(&dialog, window, |this, _, event, _, cx| match event {
            HostDialogEvent::Save(host) => {
                let result = if this.vault.hosts().iter().any(|h| h.id == host.id) {
                    this.vault.update_host(host.clone())
                } else {
                    this.vault.add_host(host.clone())
                };
                if let Err(err) = result {
                    this.error = Some(err.to_string());
                } else {
                    this.refresh_hosts(cx);
                    this.dialog = None;
                    cx.notify();
                }
            }
            HostDialogEvent::Cancel => {
                this.dialog = None;
                cx.notify();
            }
        })
        .detach();
        self.dialog = Some(dialog);
        cx.notify();
    }

    fn session_for(&self, host: &Host) -> Option<Arc<SshSession>> {
        self.sessions.get(&host.id).cloned()
    }

    pub fn open_host_terminal(&mut self, host: Host, cx: &mut Context<Self>) {
        let sessions = self.sessions.clone();
        let notice = self.notice_tx.clone();
        if let Some(session) = self.session_for(&host) {
            self.push_terminal_tab(&host, session, cx);
            return;
        }
        cx.spawn(async move |this, cx| {
            let session = match Self::connect_session_static(&host, sessions, notice).await {
                Ok(session) => session,
                Err(err) => {
                    let _ = this.update(cx, |this, cx| {
                        this.mark_disconnected(host.id);
                        this.error = Some(format!("{}: {}", host.name, err));
                        cx.notify();
                    });
                    return;
                }
            };
            let pty = match Pty::open(session.handle.as_ref(), 80, 24).await {
                Ok(pty) => pty,
                Err(err) => {
                    let _ = this.update(cx, |this, cx| {
                        this.mark_disconnected(host.id);
                        this.error = Some(format!("{}: {}", host.name, err));
                        cx.notify();
                    });
                    return;
                }
            };
            let _ = this.update(cx, |this, cx| {
                this.sessions.insert(host.id, session);
                this.disconnected.retain(|id| *id != host.id);
                let view = cx.new(|cx| TerminalView::new(TerminalEngine::new(80, 24), cx));
                view.update(cx, |view, cx| view.attach_pty(pty, cx));
                this.tabs.push(AppTab {
                    host_id: host.id,
                    title: format!("{} — terminal", host.name),
                    kind: TabKind::Terminal(view),
                    file_path: None,
                });
                this.requests.push(TabRequest::Terminal);
                this.active = Some(this.tabs.len() - 1);
                this.sync_tabs(cx);
            });
        })
        .detach();
    }

    async fn connect_session_static(
        host: &Host,
        sessions: HashMap<Uuid, Arc<SshSession>>,
        notice: mpsc::UnboundedSender<KeyPrompt>,
    ) -> anyhow::Result<Arc<SshSession>> {
        if let Some(session) = sessions.get(&host.id) {
            return Ok(session.clone());
        }
        Ok(Arc::new(SshSession::connect_with_notice(host, notice).await?))
    }

    fn push_terminal_tab(&mut self, host: &Host, session: Arc<SshSession>, cx: &mut Context<Self>) {
        let handle = session.handle.clone();
        let name = host.name.clone();
        let id = host.id;
        cx.spawn(async move |this, cx| {
            let pty = match Pty::open(handle.as_ref(), 80, 24).await {
                Ok(pty) => pty,
                Err(err) => {
                    let _ = this.update(cx, |this, cx| {
                        this.mark_disconnected(id);
                        this.error = Some(format!("{name}: {err}"));
                        cx.notify();
                    });
                    return;
                }
            };
            let _ = this.update(cx, |this, cx| {
                let view = cx.new(|cx| TerminalView::new(TerminalEngine::new(80, 24), cx));
                view.update(cx, |view, cx| view.attach_pty(pty, cx));
                this.tabs.push(AppTab {
                    host_id: id,
                    title: format!("{name} — terminal"),
                    kind: TabKind::Terminal(view),
                    file_path: None,
                });
                this.requests.push(TabRequest::Terminal);
                this.active = Some(this.tabs.len() - 1);
                this.sync_tabs(cx);
            });
        })
        .detach();
    }

    pub fn open_host_sftp(&mut self, host: Host, cx: &mut Context<Self>) {
        self.open_host_sftp_at(host, ".".to_string(), cx);
    }

    pub fn reconnect_host(&mut self, host_id: Uuid, cx: &mut Context<Self>) {
        let Some(host) = self.vault.hosts().iter().find(|h| h.id == host_id).cloned() else {
            return;
        };
        // Preserve each SFTP tab's current directory before tearing it down.
        for (index, tab) in self.tabs.iter().enumerate() {
            if let TabKind::Sftp(view) = &tab.kind {
                if let Some(TabRequest::Sftp(path)) = self.requests.get_mut(index) {
                    *path = view.read(cx).current_path();
                }
            }
        }
        let specs: Vec<TabRequest> = self
            .requests
            .iter()
            .enumerate()
            .filter(|(i, _)| self.tabs[*i].host_id == host_id)
            .map(|(_, spec)| spec.clone())
            .collect();
        self.sessions.remove(&host_id);
        let indices: Vec<usize> = (0..self.tabs.len())
            .filter(|i| self.tabs[*i].host_id == host_id)
            .collect();
        for index in indices.into_iter().rev() {
            self.tabs.remove(index);
            self.requests.remove(index);
        }
        self.pending_sftp.retain(|pending| pending.host_id != host_id);
        self.pending_file.retain(|pending| pending.host_id != host_id);
        self.active = None;
        self.disconnected.retain(|id| *id != host_id);
        for spec in specs {
            match spec {
                TabRequest::Terminal => self.open_host_terminal(host.clone(), cx),
                TabRequest::Sftp(path) => self.open_host_sftp_at(host.clone(), path, cx),
                TabRequest::File(path) => self.open_file_at(host.id, path, cx),
            }
        }
        self.sync_tabs(cx);
    }

    fn open_host_sftp_at(&mut self, host: Host, path: String, cx: &mut Context<Self>) {
        let name = host.name.clone();
        let host_id = host.id;
        let sessions = self.sessions.clone();
        let notice = self.notice_tx.clone();
        cx.spawn(async move |this, cx| {
            let session = match Self::connect_session_static(&host, sessions, notice).await {
                Ok(session) => session,
                Err(err) => {
                    let _ = this.update(cx, |this, cx| {
                        this.mark_disconnected(host_id);
                        this.error = Some(format!("{name}: {err}"));
                        cx.notify();
                    });
                    return;
                }
            };
            let client = match SftpClient::open(session.handle.clone()).await {
                Ok(client) => client,
                Err(err) => {
                    let _ = this.update(cx, |this, cx| {
                        this.mark_disconnected(host_id);
                        this.error = Some(format!("{name}: {err}"));
                        cx.notify();
                    });
                    return;
                }
            };
            let _ = this.update(cx, |this, cx| {
                this.sessions.insert(host_id, session);
                this.disconnected.retain(|x| *x != host_id);
                this.pending_sftp.push(PendingSftp {
                    host_id,
                    host_name: name,
                    client,
                    path,
                });
                cx.notify();
            });
        })
        .detach();
    }

    fn install_sftp(
        &mut self,
        pending: PendingSftp,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let PendingSftp { host_id, host_name, client, path } = pending;
        let view = cx.new(|cx| SftpView::new(client, path.clone(), window, cx));
        cx.subscribe_in(&view, window, move |this, _, event: &SftpEvent, _, cx| {
            match event {
                SftpEvent::OpenFile(path) => this.open_file_at(host_id, path.clone(), cx),
            }
        })
        .detach();
        self.tabs.push(AppTab {
            host_id,
            title: format!("{host_name} — SFTP"),
            kind: TabKind::Sftp(view),
            file_path: None,
        });
        self.requests.push(TabRequest::Sftp(path));
        self.active = Some(self.tabs.len() - 1);
        self.sync_tabs(cx);
    }

    fn open_file_at(&mut self, host_id: Uuid, path: String, cx: &mut Context<Self>) {
        // Opening the same remote file twice should focus the existing tab.
        if let Some(index) = self.focus_file_tab(host_id, &path) {
            self.active = Some(index);
            self.sync_tabs(cx);
            return;
        }

        let Some(host) = self.vault.hosts().iter().find(|h| h.id == host_id).cloned() else {
            return;
        };
        let name = host.name.clone();
        let sessions = self.sessions.clone();
        let notice = self.notice_tx.clone();
        cx.spawn(async move |this, cx| {
            let session = match Self::connect_session_static(&host, sessions, notice).await {
                Ok(session) => session,
                Err(err) => {
                    let _ = this.update(cx, |this, cx| {
                        this.mark_disconnected(host_id);
                        this.error = Some(format!("{name}: {err}"));
                        cx.notify();
                    });
                    return;
                }
            };
            let client = match SftpClient::open(session.handle.clone()).await {
                Ok(client) => client,
                Err(err) => {
                    let _ = this.update(cx, |this, cx| {
                        this.mark_disconnected(host_id);
                        this.error = Some(format!("{name}: {err}"));
                        cx.notify();
                    });
                    return;
                }
            };
            let _ = this.update(cx, |this, cx| {
                this.sessions.insert(host_id, session);
                this.disconnected.retain(|id| *id != host_id);
                this.pending_file.push(PendingFile {
                    host_id,
                    host_name: name,
                    client,
                    path,
                });
                cx.notify();
            });
        })
        .detach();
    }

    fn focus_file_tab(&self, host_id: Uuid, path: &str) -> Option<usize> {
        self.tabs
            .iter()
            .position(|tab| tab.host_id == host_id && tab.file_path.as_deref() == Some(path))
    }

    fn install_file(
        &mut self,
        pending: PendingFile,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let PendingFile { host_id, host_name, client, path } = pending;
        // A concurrent open may have installed this file already.
        if let Some(index) = self.focus_file_tab(host_id, &path) {
            self.active = Some(index);
            self.sync_tabs(cx);
            return;
        }
        let view = cx.new(|cx| {
            EditorView::new(
                client,
                path.clone(),
                Arc::new(LogHighlighter::new()),
                window,
                cx,
            )
        });
        let name = path
            .rsplit('/')
            .next()
            .filter(|name| !name.is_empty())
            .map(str::to_string)
            .unwrap_or(host_name);
        self.tabs.push(AppTab {
            host_id,
            title: name,
            kind: TabKind::File(view),
            file_path: Some(path.clone()),
        });
        self.requests.push(TabRequest::File(path));
        self.active = Some(self.tabs.len() - 1);
        self.sync_tabs(cx);
    }

    fn answer_prompt(&mut self, id: u64, accept: bool, cx: &mut Context<Self>) {
        if let Some(index) = self
            .pending_prompt
            .iter()
            .position(|(prompt_id, _)| *prompt_id == id)
        {
            let (_, prompt) = self.pending_prompt.remove(index);
            let _ = prompt.response.send(accept);
            cx.notify();
        }
    }

    fn disconnect_host(&mut self, host_id: Uuid, cx: &mut Context<Self>) {
        if let Some(session) = self.sessions.remove(&host_id) {
            let handle = session.handle.clone();
            cx.spawn(async move |_this, _cx| {
                let _ = handle
                    .disconnect(russh::Disconnect::ByApplication, "", "en")
                    .await;
            })
            .detach();
        }
        self.mark_disconnected(host_id);
        cx.notify();
    }
}

impl Render for WorkspaceView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if !self.pending_sftp.is_empty() {
            let pending = std::mem::take(&mut self.pending_sftp);
            cx.defer_in(window, move |this, window, cx| {
                for pending in pending {
                    this.install_sftp(pending, window, cx);
                }
            });
        }
        if !self.pending_file.is_empty() {
            let pending = std::mem::take(&mut self.pending_file);
            cx.defer_in(window, move |this, window, cx| {
                for pending in pending {
                    this.install_file(pending, window, cx);
                }
            });
        }
        let content = self.tabs.get(self.active.unwrap_or(0)).map(|tab| match &tab.kind {
            TabKind::Terminal(view) => div().size_full().child(view.clone()),
            TabKind::Sftp(view) => div().size_full().child(view.clone()),
            TabKind::File(view) => div().size_full().child(view.clone()),
        });

        let mut root = v_flex()
            .size_full()
            .bg(cx.theme().background)
            .text_color(cx.theme().foreground);

        if let Some(error) = &self.error {
            root = root.child(
                div()
                    .px(px(12.))
                    .py(px(6.))
                    .bg(cx.theme().danger)
                    .text_color(cx.theme().background)
                    .child(error.clone()),
            );
        }
        if let Some(id) = self.disconnected.first().copied() {
            let name = self
                .vault
                .hosts()
                .iter()
                .find(|h| h.id == id)
                .map(|h| h.name.clone())
                .unwrap_or_else(|| id.to_string());
            root = root.child(
                h_flex()
                    .px(px(12.))
                    .py(px(6.))
                    .child(format!("{name}: kết nối mất"))
                    .child(
                        Button::new("reconnect")
                            .label("Reconnect")
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.reconnect_host(id, cx);
                            })),
                    ),
            );
        }

        if let Some(dialog) = &self.dialog {
            root = root.child(
                div()
                    .absolute()
                    .inset_0()
                    .flex()
                    .items_center()
                    .justify_center()
                    .bg(gpui::rgba(0x00000099))
                    .child(dialog.clone()),
            );
        }

        if !self.pending_prompt.is_empty() {
            let mut dialogs = Vec::with_capacity(self.pending_prompt.len());
            for (id, prompt) in &self.pending_prompt {
                let id = *id;
                let host = prompt.host.clone();
                let fingerprint = prompt.fingerprint.clone();
                dialogs.push(
                    v_flex()
                        .gap(px(12.))
                        .p(px(20.))
                        .bg(cx.theme().background)
                        .border_1()
                        .border_color(cx.theme().border)
                        .rounded(px(8.))
                        .child(format!("Host key mới cho {host}"))
                        .child(format!("SHA256: {fingerprint}"))
                        .child(
                            h_flex()
                                .gap(px(8.))
                                .child(
                                    Button::new(("key-accept", id))
                                        .label("Chấp nhận")
                                        .primary()
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            this.answer_prompt(id, true, cx)
                                        })),
                                )
                                .child(
                                    Button::new(("key-reject", id))
                                        .label("Từ chối")
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            this.answer_prompt(id, false, cx)
                                        })),
                                ),
                        ),
                );
            }
            root = root.child(
                div()
                    .absolute()
                    .inset_0()
                    .flex()
                    .items_center()
                    .justify_center()
                    .bg(gpui::rgba(0x00000099))
                    .child(v_flex().gap(px(12.)).children(dialogs)),
            );
        }

        let active_host = self
            .active
            .and_then(|index| self.tabs.get(index))
            .map(|tab| tab.host_id)
            .filter(|host_id| self.sessions.contains_key(host_id));
        let mut strip = h_flex().items_center().child(self.tab_strip.clone());
        if let Some(host_id) = active_host {
            strip = strip.child(
                Button::new("disconnect-host")
                    .label("Disconnect")
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.disconnect_host(host_id, cx)
                    })),
            );
        }

        root.child(h_flex().flex_1().min_h_0().child(self.sidebar.clone()).child(
            v_flex()
                .flex_1()
                .min_w_0()
                .child(strip)
                .child(
                    div()
                        .flex_1()
                        .min_h_0()
                        .child(content.unwrap_or_else(|| {
                            div()
                                .size_full()
                                .flex()
                                .items_center()
                                .justify_center()
                                .text_color(cx.theme().muted_foreground)
                                .child("Chọn một host để bắt đầu")
                        })),
                ),
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::vault::Vault;
    use gpui::TestAppContext;

    #[tokio::test]
    async fn add_host_shows_the_dialog() {
        let _guard = tokio::runtime::Handle::current().enter();
        let mut cx = TestAppContext::single();
        cx.update(gpui_component::init);
        let dir = std::env::temp_dir().join(format!("termicrab-add-dialog-{}", Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let vault = Vault::create_at(dir.join("vault.bin"), "pw").unwrap();
        let (view, cx) = cx.add_window_view(|window, cx| WorkspaceView::new(vault, window, cx));

        assert!(cx.debug_bounds("#host-dialog").is_none());
        view.update_in(cx, |this, window, cx| this.open_add_dialog(window, cx));
        cx.run_until_parked();

        assert!(
            cx.debug_bounds("#host-dialog").is_some(),
            "Add host must put the HostDialog into the render tree"
        );
        std::fs::remove_dir_all(dir).ok();
    }
}
