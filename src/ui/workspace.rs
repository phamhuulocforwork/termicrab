//! Main application shell: host list, tabs, sessions and connection prompts.

use std::{
    collections::{HashMap, HashSet},
    sync::Arc,
    time::{Duration, Instant},
};

use gpui_kit::assets::IconName as AssetIconName;
use gpui_kit::gpui::prelude::*;use gpui_kit::gpui::{
    Context, Entity, FocusHandle, Hsla, InteractiveElement, KeyBinding, ObjectFit, Render,
    StyledImage, Window, div, img, px, relative,
    Image, ImageFormat, Rgba,
};
use gpui_kit::component::button::{Button, ButtonVariant, ButtonVariants};
use gpui_kit::component::input::Escape;
use gpui_kit::component::notification::Notification;
use gpui_kit::component::WindowExt as _;
use gpui_kit::component::{ActiveTheme, Icon, IconName, h_flex, v_flex};
use tokio::sync::{Mutex, mpsc};
use uuid::Uuid;

use crate::{
    assets::splash_logo,
    host::{Host, Macro, MacroScope},
    settings::{Settings, ThemeId},
    ssh::{
        known_hosts::{host_key_changed_message, known_hosts_path},
        HostKeyChanged, HostStats, KeyPrompt, Pty, SftpClient, SshSession,
    },
    terminal::TerminalEngine,
    theme,
    update::UpdateInfo,
    vault::Vault,
};

use super::{
    command_palette::{
        CommandPalette, CommandPaletteEntry, CommandPaletteEvent, PaletteAction,
    },
    host_dialog::{HostDialog, HostDialogEvent, HostDialogMode},
    macro_runner,
    settings_view::{SettingsView, SettingsViewEvent},
    sftp_view::{SftpEvent, SftpView, format_size},
    sidebar::{HostStatus, SidebarEvent, SidebarView},
    tabs::{AppTab, TabKind, TabStrip, TabsEvent},
    editor_actions::OpenJsonPreview,
    editor_view::EditorView,
    json_view::JsonView,
    terminal_view::{TerminalEvent, TerminalView},
    workspace_actions::{
        CloseActiveTab, NextTab, OpenCommandPalette, OpenSettings, PrevTab, ToggleSidebar,
    },
    update_status,
};

fn file_tab_title(name: &str, editor: &Entity<EditorView>, cx: &gpui_kit::gpui::App) -> String {
    let trimmed = name.trim();
    if !trimmed.is_empty() {
        return trimmed.to_string();
    }
    file_name_from_path(editor.read(cx).path())
}

#[cfg(test)]
mod workspace_tab_title_tests {
    use super::*;

    #[test]
    fn file_name_from_path_uses_last_segment() {
        assert_eq!(file_name_from_path("/var/log/app.log"), "app.log");
        assert_eq!(file_name_from_path("readme.md"), "readme.md");
    }
}

fn file_name_from_path(path: &str) -> String {
    path.trim_end_matches('/')
        .rsplit('/')
        .next()
        .filter(|segment| !segment.is_empty())
        .unwrap_or(path)
        .to_string()
}

struct PendingSftp {
    host_id: Uuid,
    client: SftpClient,
    path: String,
}

#[derive(Clone)]
enum TabRequest {
    Terminal,
    Sftp(String),
    /// A preview tab; it keeps `requests` aligned with `tabs` but is not
    /// reopened after a reconnect (it is just a file view).
    File,
    /// The settings tab; kept aligned, not reopened after a reconnect.
    Settings,
}

pub struct WorkspaceView {
    vault: Vault,
    sessions: HashMap<Uuid, Arc<SshSession>>,
    tabs: Vec<AppTab>,
    requests: Vec<TabRequest>,
    active: Option<usize>,
    sidebar: Entity<SidebarView>,
    tab_strip: Entity<TabStrip>,
    notice_tx: mpsc::UnboundedSender<KeyPrompt>,
    /// Host-key prompts are queued so a second request cannot overwrite an
    /// unanswered first one. The id addresses one entry from its buttons.
    pending_prompt: Vec<(u64, KeyPrompt)>,
    /// Changed-key warnings. Same overlay as prompts, but only a dismiss button.
    pending_warnings: Vec<(u64, String)>,
    next_prompt_id: u64,
    pending_sftp: Vec<PendingSftp>,
    disconnected: Vec<Uuid>,
    /// User chose Disconnect: do not auto-reconnect when the handle closes.
    suppress_auto_reconnect: Vec<Uuid>,
    reconnect_attempts: HashMap<Uuid, u32>,
    /// Notices raised where no `Window` is available (async tasks). They are
    /// flushed as toasts at the top of `render`.
    pending_notices: Vec<Notification>,
    /// Keyboard dispatch target when no nested input should keep focus (tab
    /// shortcuts, and after switching away from an unmounted tab).
    shell_focus: FocusHandle,
    /// Set when a tab becomes active outside a `Window` task; flushed in `render`.
    pending_content_focus: bool,
    settings_panel: Option<Entity<SettingsView>>,
    /// Where the add-host dialog should insert the new host, if it was opened
    /// from a gap in the sidebar host list.
    pending_host_insert: Option<usize>,
    command_palette: Option<Entity<CommandPalette>>,
    sidebar_collapsed: bool,
    /// Startup update prompt: shown once per session when a newer release is found.
    update_prompted: bool,
    /// Restart notice after an install completed, once per session.
    restart_prompted: bool,
    /// An install is running, so a following Error belongs to it and is worth a dialog.
    update_installing: bool,
    /// Latest resource sample per connected host, shown in the header.
    host_stats: HashMap<Uuid, HostStats>,
    /// Hosts with a stats command in flight, to avoid overlapping samples.
    stats_in_flight: HashSet<Uuid>,
    /// Hosts with a connection attempt in flight.
    connecting: HashSet<Uuid>,
    /// Last TCP probe result per host without a session.
    host_ping: HashMap<Uuid, bool>,
    ping_in_flight: HashSet<Uuid>,
    host_probe_at: HashMap<Uuid, Instant>,
    logo_cache: Option<(String, Arc<Image>)>,
}

fn stats_chip(
    label: &'static str,
    icon: &'static [u8],
    value: Option<f32>,
    detail: Option<String>,
    muted: Hsla,
    danger: Hsla,
) -> impl IntoElement {
    let over = value.is_some_and(|value| value > 90.0);
    h_flex()
        .items_center()
        .gap(px(4.))
        .text_xs()
        .text_color(if over { danger } else { muted })
        .child(Icon::default().data(icon).size(px(12.)))
        .child(label)
        .child(match value {
            Some(value) => match detail {
                Some(detail) => format!("{value:.0}% ({detail})"),
                None => format!("{value:.0}%"),
            },
            None => "-".to_string(),
        })
}

/// Small dot separating two header stats.
fn stats_dot(muted: Hsla) -> impl IntoElement {
    div()
        .size(px(3.))
        .flex_shrink_0()
        .rounded_full()
        .bg(muted.opacity(0.4))
}

impl WorkspaceView {
    pub fn new(vault: Vault, window: &mut Window, cx: &mut Context<Self>) -> Self {
        update_status::init(cx);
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

        let shell_focus = cx.focus_handle();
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
            notice_tx,
            pending_prompt: Vec::new(),
            pending_warnings: Vec::new(),
            next_prompt_id: 0,
            pending_sftp: Vec::new(),
            disconnected: Vec::new(),
            suppress_auto_reconnect: Vec::new(),
            reconnect_attempts: HashMap::new(),
            pending_notices: Vec::new(),
            shell_focus,
            pending_content_focus: false,
            settings_panel: None,
            pending_host_insert: None,
            command_palette: None,
            sidebar_collapsed: false,
            update_prompted: false,
            restart_prompted: false,
            update_installing: false,
            host_stats: HashMap::new(),
            stats_in_flight: HashSet::new(),
            connecting: HashSet::new(),
            host_ping: HashMap::new(),
            ping_in_flight: HashSet::new(),
            host_probe_at: HashMap::new(),
            logo_cache: None,
        };
        this.bind_shell_keys(cx);
        this.refresh_hosts(cx);
        this.watch_connections(cx);
        this.watch_host_stats(cx);
        this.watch_host_ping(cx);
        this.sync_sidebar_statuses(cx);

        let update = update_status::entity(cx);
        cx.subscribe_in(
            &update,
            window,
            |this, _, _: &update_status::UpdateStatusChanged, window, cx| {
                this.on_update_changed(window, cx);
            },
        )
        .detach();
        this.on_update_changed(window, cx);

        cx.subscribe_in(&this.sidebar, window, |this, _, event, window, cx| {
            match event {
                SidebarEvent::Add => {
                    this.pending_host_insert = None;
                    this.open_add_dialog(window, cx)
                }
                SidebarEvent::InsertHost(position) => {
                    this.pending_host_insert = Some(*position);
                    this.open_add_dialog(window, cx)
                }
                SidebarEvent::Settings => this.open_settings(window, cx),
                SidebarEvent::Edit(host) => {
                    if this.dismiss_settings_panel(cx) {
                        this.open_edit_dialog(host.clone(), window, cx);
                    }
                }
                SidebarEvent::Delete(host) => {
                    if this.dismiss_settings_panel(cx) {
                        this.confirm_delete_host(host.clone(), window, cx);
                    }
                }
                SidebarEvent::OpenTerminal(host) => {
                    if this.dismiss_settings_panel(cx) {
                        this.open_host_terminal(host.clone(), cx);
                    }
                }
                SidebarEvent::OpenSftp(host) => {
                    if this.dismiss_settings_panel(cx) {
                        this.open_host_sftp(host.clone(), cx);
                    }
                }
                SidebarEvent::Reorder(order) => {
                    if let Err(err) = this.vault.reorder_hosts(order) {
                        this.notify_error(format!("Could not reorder hosts: {err}"), cx);
                    } else {
                        this.refresh_hosts(cx);
                    }
                }
            }
        })
        .detach();
        cx.subscribe_in(&this.tab_strip, window, |this, _, event, window, cx| match event {
            TabsEvent::Select(index) => {
                // Guard against a stale index emitted while a tab was closing.
                this.active = if this.tabs.is_empty() {
                    None
                } else {
                    Some((*index).min(this.tabs.len() - 1))
                };
                this.sync_tabs(cx);
                this.focus_active_tab_content(window, cx);
            }
            TabsEvent::Close(index) => {
                if *index < this.tabs.len() && this.close_tab(*index, cx) {
                    this.remove_tab(*index, window, cx);
                }
            }
            TabsEvent::Move { from, to } => {
                if *from < this.tabs.len() && *to < this.tabs.len() && from != to {
                    let tab = this.tabs.remove(*from);
                    let req = this.requests.remove(*from);
                    this.tabs.insert(*to, tab);
                    this.requests.insert(*to, req);
                    this.active = this.active.map(|active| {
                        if active == *from {
                            *to
                        } else if *from < active && *to >= active {
                            active - 1
                        } else if *from > active && *to <= active {
                            active + 1
                        } else {
                            active
                        }
                    });
                    this.sync_tabs(cx);
                }
            }
        })
        .detach();
        this
    }

    fn close_active_tab(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(index) = self.active else {
            return;
        };
        if index < self.tabs.len() && self.close_tab(index, cx) {
            self.remove_tab(index, window, cx);
        }
    }

    /// Remove a tab after its view closed cleanly, keeping selection sane.
    fn remove_tab(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        self.tabs.remove(index);
        self.requests.remove(index);
        self.active = if self.tabs.is_empty() {
            None
        } else {
            Some(index.min(self.tabs.len() - 1))
        };
        self.sync_tabs(cx);
        self.focus_active_tab_content(window, cx);
    }

    fn select_relative_tab(&mut self, delta: isize, window: &mut Window, cx: &mut Context<Self>) {
        if self.tabs.is_empty() {
            return;
        }
        let current = self.active.unwrap_or(0);
        let len = self.tabs.len() as isize;
        let next = (current as isize + delta).rem_euclid(len) as usize;
        self.active = Some(next);
        self.sync_tabs(cx);
        self.focus_active_tab_content(window, cx);
    }

    /// Move focus into the active tab so key bindings route through a mounted
    /// dispatch node (Ctrl+clicking a file leaves focus on the SFTP tree that
    /// was just unmounted).
    fn request_content_focus(&mut self, cx: &mut Context<Self>) {
        self.pending_content_focus = true;
        cx.notify();
    }

    fn wire_terminal_tab(&self, view: Entity<TerminalView>, cx: &mut Context<Self>) {
        cx.subscribe(&view, move |this, view, event, cx| {
            if !matches!(event, TerminalEvent::PtyClosed) {
                return;
            }
            let index = this.tabs.iter().position(|tab| {
                matches!(&tab.kind, TabKind::Terminal(entity) if entity == &view)
            });
            let Some(index) = index else {
                return;
            };
            let host_id = this.tabs[index].host_id;
            let session_open = this
                .sessions
                .get(&host_id)
                .is_some_and(|session| !session.handle.is_closed());
            if !session_open {
                return;
            }
            this.close_terminal_tab_at(index, cx);
        })
        .detach();
    }

    /// Close the SSH channel behind a terminal tab before removing it, so the
    /// remote shell exits instead of leaking a server-side session (OpenSSH
    /// allows only `MaxSessions`, 10 by default, per connection).
    fn close_tab_pty(&mut self, index: usize, cx: &mut Context<Self>) {
        let Some(TabKind::Terminal(view)) = self.tabs.get(index).map(|tab| &tab.kind) else {
            return;
        };
        view.update(cx, |view, cx| view.close_pty(cx));
    }

    /// Release what a tab holds before removing it: the SSH channel for a
    /// terminal, the autosave flush for settings. Returns false when the tab
    /// must stay open (settings could not be saved).
    fn close_tab(&mut self, index: usize, cx: &mut Context<Self>) -> bool {
        match self.tabs.get(index).map(|tab| &tab.kind) {
            Some(TabKind::Terminal(_)) => {
                self.close_tab_pty(index, cx);
                true
            }
            Some(TabKind::Settings(view)) => {
                view.update(cx, |view, cx| view.prepare_dismiss(cx))
            }
            _ => true,
        }
    }

    fn close_terminal_tab_at(&mut self, index: usize, cx: &mut Context<Self>) {
        if index >= self.tabs.len() {
            return;
        }
        if !matches!(self.tabs[index].kind, TabKind::Terminal(_)) {
            return;
        }
        self.close_tab_pty(index, cx);
        self.tabs.remove(index);
        self.requests.remove(index);
        self.active = if self.tabs.is_empty() {
            None
        } else {
            Some(index.min(self.tabs.len() - 1))
        };
        self.sync_tabs(cx);
        self.request_content_focus(cx);
    }

    fn open_json_tab(
        &mut self,
        action: &OpenJsonPreview,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(host_id) = self
            .active
            .and_then(|index| self.tabs.get(index))
            .map(|tab| tab.host_id)
        else {
            return;
        };
        self.push_json_tab(
            host_id,
            action.title.to_string(),
            action.source.clone(),
            window,
            cx,
        );
    }

    /// Add a JSON preview tab for `host_id` and focus it.
    fn push_json_tab(
        &mut self,
        host_id: Uuid,
        title: String,
        source: Arc<str>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let view = cx.new(|cx| JsonView::new(source, window, cx));
        self.tabs.push(AppTab {
            host_id,
            title,
            accent_rgb: self.host_accent_rgb(host_id),
            kind: TabKind::Json(view),
        });
        self.requests.push(TabRequest::File);
        self.active = Some(self.tabs.len() - 1);
        self.sync_tabs(cx);
        self.focus_active_tab_content(window, cx);
    }

    /// The brand logo as a full-color image, tinted with the theme text color.
    fn splash_logo_image(&mut self, color: Hsla) -> Arc<Image> {
        let rgba: Rgba = color.into();
        let hex = format!(
            "#{:02x}{:02x}{:02x}",
            (rgba.r * 255.0).round() as u8,
            (rgba.g * 255.0).round() as u8,
            (rgba.b * 255.0).round() as u8
        );
        if let Some((cached, image)) = &self.logo_cache {
            if *cached == hex {
                return image.clone();
            }
        }
        let svg = splash_logo().replace("currentColor", &hex);
        let image = Arc::new(Image::from_bytes(ImageFormat::Svg, svg.into_bytes()));
        self.logo_cache = Some((hex, image.clone()));
        image
    }

    fn focus_active_tab_content(&self, window: &mut Window, cx: &mut Context<Self>) {
        let focus = self.active.and_then(|index| self.tabs.get(index)).map(|tab| {
            match &tab.kind {
                TabKind::Terminal(view) => view.read(cx).pane_focus(),
                TabKind::Sftp(view) => view.read(cx).pane_focus(),
                TabKind::File(view) => view.read(cx).pane_focus(),
                TabKind::Json(view) => view.read(cx).pane_focus(),
                TabKind::Settings(view) => view.read(cx).pane_focus(),
            }
        });
        let Some(focus) = focus else {
            let shell = self.shell_focus.clone();
            cx.defer_in(window, move |_, window, cx| {
                shell.focus(window, cx);
            });
            return;
        };
        cx.defer_in(window, move |_, window, cx| {
            focus.focus(window, cx);
        });
    }

    fn refresh_hosts(&mut self, cx: &mut Context<Self>) {
        let hosts = self.vault.hosts().to_vec();
        self.sidebar.update(cx, |sidebar, cx| sidebar.set_hosts(hosts, cx));
    }

    fn host_accent_rgb(&self, host_id: Uuid) -> Option<u32> {
        self.vault
            .hosts()
            .iter()
            .find(|host| host.id == host_id)
            .and_then(|host| host.tags.first())
            .map(|tag| tag.color.rgb())
    }

    fn sync_sidebar_active_host(&mut self, cx: &mut Context<Self>) {
        let active = self
            .active
            .and_then(|index| self.tabs.get(index))
            .map(|tab| tab.host_id);
        self.sidebar.update(cx, |sidebar, cx| {
            sidebar.set_active_host(active, cx);
        });
    }

    /// Queue an error toast. Async task bodies have no `Window`, so the notice
    /// is held until `render` can flush it.
    fn notify_error(&mut self, message: impl Into<String>, cx: &mut Context<Self>) {
        self.pending_notices
            .push(Notification::error(message.into()).title("Error"));
        cx.notify();
    }

    /// A changed host key is a warning, not a generic connection toast.
    fn report_connect_failure(
        &mut self,
        host_id: Uuid,
        host_name: &str,
        err: anyhow::Error,
        cx: &mut Context<Self>,
    ) {
        self.connecting.remove(&host_id);
        self.mark_disconnected(host_id);
        if let Some(changed) = err.downcast_ref::<HostKeyChanged>() {
            let path = known_hosts_path()
                .map(|path| path.display().to_string())
                .unwrap_or_else(|_| "known_hosts".to_string());
            let body = host_key_changed_message(host_name, &changed.fingerprint, &path);
            self.next_prompt_id = self.next_prompt_id.wrapping_add(1);
            self.pending_warnings.push((self.next_prompt_id, body));
            cx.notify();
        } else {
            self.notify_error(format!("{host_name}: {err}"), cx);
        }
    }

    /// Deleting a host is destructive and irreversible, so it goes through a
    /// modal confirmation instead of a one-click action.
    fn active_terminal_tab(&self) -> Option<(Uuid, Entity<TerminalView>)> {
        let index = self.active?;
        let tab = self.tabs.get(index)?;
        match &tab.kind {
            TabKind::Terminal(view) => Some((tab.host_id, view.clone())),
            _ => None,
        }
    }

    /// Terminal used for macro actions: the active terminal when one is
    /// focused, otherwise the first terminal tab (host macros follow it).
    fn macro_target_tab(&self) -> Option<(Uuid, Entity<TerminalView>)> {
        if let Some(target) = self.active_terminal_tab() {
            return Some(target);
        }
        self.tabs.iter().find_map(|tab| match &tab.kind {
            TabKind::Terminal(view) => Some((tab.host_id, view.clone())),
            _ => None,
        })
    }

    fn run_macro_enabled(&self) -> bool {
        let Some((host_id, _)) = self.macro_target_tab() else {
            return false;
        };
        self.vault.macros_for_host(host_id).next().is_some()
    }

    fn bind_shell_keys(&self, cx: &mut Context<Self>) {
        let palette_shortcut: &'static str =
            Box::leak(Settings::load().normalized_palette_shortcut().into_boxed_str());
        cx.bind_keys([
            KeyBinding::new("ctrl-w", CloseActiveTab, None),
            KeyBinding::new("ctrl-b", ToggleSidebar, None),
            KeyBinding::new("ctrl-tab", NextTab, None),
            KeyBinding::new("ctrl-shift-tab", PrevTab, None),
            KeyBinding::new("ctrl-pagedown", NextTab, None),
            KeyBinding::new("ctrl-pageup", PrevTab, None),
            KeyBinding::new(palette_shortcut, OpenCommandPalette, None),
            KeyBinding::new("ctrl-,", OpenSettings, None),
            KeyBinding::new("escape", Escape, Some("Settings")),
        ]);
    }

    fn build_palette_actions(&self) -> Vec<PaletteAction> {
        let settings = Settings::load();
        vec![PaletteAction {
            id: "run-macro",
            label: "Run macro",
            icon: Some(AssetIconName::Play),
            enabled: self.run_macro_enabled() && settings.palette_action_enabled("run-macro"),
        }]
    }

    /// Macros that apply to the host owning the active terminal.
    fn macro_palette_entries(&self) -> Vec<CommandPaletteEntry> {
        let Some((host_id, _)) = self.macro_target_tab() else {
            return Vec::new();
        };
        let host_name = self
            .vault
            .hosts()
            .iter()
            .find(|host| host.id == host_id)
            .map(|host| host.name.clone())
            .unwrap_or_default();
        let mut entries: Vec<(u8, String, CommandPaletteEntry)> = self
            .vault
            .macros_for_host(host_id)
            .map(|macro_def| {
                let (rank, icon, detail) = match &macro_def.scope {
                    MacroScope::Global => (1, AssetIconName::Globe, "Global".to_string()),
                    MacroScope::Hosts(_) => (0, AssetIconName::Terminal, host_name.clone()),
                };
                (
                    rank,
                    macro_def.name.clone(),
                    CommandPaletteEntry {
                        id: format!("macro:{}", macro_def.id),
                        label: macro_def.name.clone(),
                        icon: Some(icon),
                        detail: Some(detail),
                        enabled: true,
                    },
                )
            })
            .collect();
        // This host's macros first, then global ones; alphabetical within each group.
        entries.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)));
        entries.into_iter().map(|(_, _, entry)| entry).collect()
    }

    fn open_command_palette(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // The palette hosts macro actions; there is nothing to run without a terminal tab.
        if self.macro_target_tab().is_none() {
            return;
        }
        if let Some(existing) = &self.command_palette {
            let existing = existing.clone();
            cx.defer_in(window, move |_, window, cx| {
                existing.update(cx, |palette, cx| palette.focus_query(window, cx));
            });
            return;
        }
        let entries: Vec<CommandPaletteEntry> = self
            .build_palette_actions()
            .into_iter()
            .map(PaletteAction::to_entry)
            .collect();
        let palette = cx.new(|cx| CommandPalette::new("Commands", entries, window, cx));
        let palette_handle = palette.clone();
        cx.subscribe_in(&palette, window, move |this, _, event, window, cx| {
            match event {
                CommandPaletteEvent::Cancel => {
                    this.command_palette = None;
                    this.focus_after_palette(window, cx);
                    cx.notify();
                }
                CommandPaletteEvent::Selected { id } => {
                    if id == "run-macro" {
                        let Some((_, _)) = this.macro_target_tab() else {
                            this.command_palette = None;
                            this.focus_after_palette(window, cx);
                            cx.notify();
                            return;
                        };
                        let macro_entries = this.macro_palette_entries();
                        palette_handle.update(cx, |palette, cx| {
                            palette.configure("Run macro", macro_entries, window, cx);
                        });
                        return;
                    }
                    if let Some(raw_id) = id.strip_prefix("macro:") {
                        let Ok(macro_id) = Uuid::parse_str(raw_id) else {
                            return;
                        };
                        let Some((host_id, terminal)) = this.macro_target_tab() else {
                            this.command_palette = None;
                            this.focus_after_palette(window, cx);
                            cx.notify();
                            return;
                        };
                        let macro_def = this
                            .vault
                            .macros()
                            .iter()
                            .find(|m| m.id == macro_id && m.applies_to(host_id))
                            .cloned();
                        let Some(macro_def) = macro_def else {
                            return;
                        };
                        let host_name = this
                            .vault
                            .hosts()
                            .iter()
                            .find(|h| h.id == host_id)
                            .map(|h| h.name.clone())
                            .unwrap_or_default();
                        this.command_palette = None;
                        this.confirm_run_macro(host_name, macro_def, terminal, window, cx);
                        cx.notify();
                    }
                }
            }
        })
        .detach();
        let focus_palette = palette.clone();
        self.command_palette = Some(palette);
        cx.defer_in(window, move |_, window, cx| {
            focus_palette.update(cx, |palette, cx| palette.focus_query(window, cx));
        });
        cx.notify();
    }

    /// Restore keyboard focus after the command palette closes.
    fn focus_after_palette(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.active.is_some() {
            self.pending_content_focus = true;
        } else {
            self.shell_focus.focus(window, cx);
        }
    }

    /// Flush pending settings edits and close the panel unless a disk save failed.
    fn dismiss_settings_panel(&mut self, cx: &mut Context<Self>) -> bool {
        let Some(settings) = self.settings_panel.clone() else {
            return true;
        };
        let ok = settings.update(cx, |view, cx| view.prepare_dismiss(cx));
        if ok {
            self.settings_panel = None;
            cx.notify();
        }
        ok
    }

    fn open_settings(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.settings_panel.is_some() {
            return;
        }
        if let Some(index) = self.settings_tab_index() {
            self.active = Some(index);
            self.sync_tabs(cx);
            self.focus_active_tab_content(window, cx);
            return;
        }
        let vault = self.vault.clone();
        let settings = cx.new(|cx| SettingsView::new(vault, window, cx));
        settings.update(cx, |view, _| view.set_compact(true));
        cx.subscribe_in(&settings, window, move |this, view, event, window, cx| match event {
            SettingsViewEvent::Close => {
                if this.settings_panel.as_ref() == Some(view) {
                    this.settings_panel = None;
                    cx.notify();
                } else if let Some(index) = this.settings_tab_index() {
                    if this.close_tab(index, cx) {
                        this.remove_tab(index, window, cx);
                    }
                }
            }
            SettingsViewEvent::OpenAsTab => this.open_settings_as_tab(window, cx),
            SettingsViewEvent::SettingsSaved => {
                this.bind_shell_keys(cx);
                cx.notify();
            }
            SettingsViewEvent::HostsChanged => {
                this.refresh_hosts(cx);
                cx.notify();
            }
            SettingsViewEvent::HostSaved(host) => {
                if let Err(error) = this.vault.update_host(host.as_ref().clone()) {
                    log::warn!("could not persist host settings: {error}");
                }
                this.refresh_hosts(cx);
                cx.notify();
            }
            SettingsViewEvent::MacrosSaved(macros) => {
                if let Err(error) = this.vault.set_macros(macros.clone()) {
                    log::warn!("could not persist macros: {error}");
                }
                cx.notify();
            }
        })
        .detach();
        let panel = settings.clone();
        self.settings_panel = Some(settings);
        cx.defer_in(window, move |_, window, cx| {
            panel.update(cx, |view, cx| view.focus_panel(window, cx));
        });
        cx.notify();
    }

    fn settings_tab_index(&self) -> Option<usize> {
        self.tabs
            .iter()
            .position(|tab| matches!(tab.kind, TabKind::Settings(_)))
    }

    /// Move the settings popup into a workspace tab, or focus the settings tab
    /// that is already open. The same view entity is reused, so its pending
    /// edits and subscriptions carry over.
    fn open_settings_as_tab(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(index) = self.settings_tab_index() {
            if !self.dismiss_settings_panel(cx) {
                return;
            }
            self.active = Some(index);
            self.sync_tabs(cx);
            self.focus_active_tab_content(window, cx);
            return;
        }
        let Some(settings) = self.settings_panel.take() else {
            return;
        };
        settings.update(cx, |view, _| view.set_compact(false));
        let host_id = self
            .tabs
            .get(self.active.unwrap_or(0))
            .map(|tab| tab.host_id)
            .unwrap_or_default();
        self.tabs.push(AppTab {
            host_id,
            title: "Settings".to_string(),
            accent_rgb: None,
            kind: TabKind::Settings(settings),
        });
        self.requests.push(TabRequest::Settings);
        self.active = Some(self.tabs.len() - 1);
        self.sync_tabs(cx);
        self.focus_active_tab_content(window, cx);
        cx.notify();
    }

    fn toggle_light_dark_theme(&mut self, cx: &mut Context<Self>) {
        let mut settings = Settings::load();
        if settings.theme.is_light() {
            let dark = settings.dark_theme;
            theme::apply_theme(dark, cx);
            settings.theme = dark;
        } else {
            settings.dark_theme = settings.theme;
            theme::apply_theme(ThemeId::DefaultLight, cx);
            settings.theme = ThemeId::DefaultLight;
        }
        if let Err(error) = settings.save() {
            self.notify_error(
                format!(
                    "Could not save theme preference ({error}). \
                     Check config directory write permissions."
                ),
                cx,
            );
        }
        cx.notify();
    }

    fn confirm_run_macro(
        &mut self,
        host_name: String,
        macro_def: Macro,
        terminal: Entity<TerminalView>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let steps = macro_def.steps.clone();
        let name = macro_def.name.clone();
        let terminal_weak = terminal.downgrade();
        let workspace = cx.entity().downgrade();
        window.open_alert_dialog(cx, move |alert, _, _| {
            let workspace_close = workspace.clone();
            alert
                .title("Run macro?")
                .description(format!(
                    "{host_name}: run \"{name}\" on the active terminal."
                ))
                .ok_text("Run")
                .cancel_text("Cancel")
                .on_ok({
                    let workspace = workspace.clone();
                    let terminal_weak = terminal_weak.clone();
                    let steps = steps.clone();
                    move |_, _, cx| {
                        let terminal_weak = terminal_weak.clone();
                        let steps = steps.clone();
                        workspace
                            .update(cx, |this, cx| {
                                this.spawn_macro(terminal_weak, steps, cx);
                            })
                            .ok();
                        true
                    }
                })
                .on_close(move |_, _, cx| {
                    // The dialog keeps focus while it is open; hand it back to
                    // the terminal once it closes (Run or Cancel).
                    workspace_close
                        .update(cx, |this, cx| this.request_content_focus(cx))
                        .ok();
                })
        });
    }

    fn spawn_macro(
        &mut self,
        terminal: gpui_kit::gpui::WeakEntity<TerminalView>,
        steps: Vec<crate::host::MacroStep>,
        cx: &mut Context<Self>,
    ) {
        let workspace = cx.entity().downgrade();
        cx.spawn(async move |_, cx| {
            let result = macro_runner::run_macro(terminal, steps, cx).await;
            if let Err(err) = result {
                let message = format!("Macro failed: {err}");
                let _ = workspace.update(cx, |this, cx| this.notify_error(message, cx));
            }
        })
        .detach();
    }

    fn confirm_delete_host(&mut self, host: Host, window: &mut Window, cx: &mut Context<Self>) {
        let host_id = host.id;
        let name = host.name.clone();
        let this = cx.entity().downgrade();
        window.open_alert_dialog(cx, move |alert, _, _| {
            let this = this.clone();
            alert
                .title("Delete host?")
                .description(format!("{name}: all configuration will be lost."))
                .ok_text("Delete")
                .ok_variant(ButtonVariant::Danger)
                .cancel_text("Cancel")
                .on_ok(move |_, _, cx| {
                    this.update(cx, |this, cx| this.delete_host(host_id, cx))
                        .ok();
                    true
                })
        });
    }

    /// Poll the live sessions so a dropped SSH connection actually surfaces a
    /// toast with a reconnect action instead of going unnoticed.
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
                    for host_id in newly_closed {
                        if this.suppress_auto_reconnect.contains(&host_id) {
                            this.mark_disconnected(host_id);
                            continue;
                        }
                        this.on_session_lost(host_id, cx);
                    }
                    cx.notify();
                }
                this.sync_sidebar_statuses(cx);
            });
            if updated.is_err() {
                break;
            }
        })
        .detach();
    }

    /// Sample RAM/CPU/DISK for every host with an open session.
    fn watch_host_stats(&self, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| loop {
            tokio::time::sleep(Duration::from_secs(2)).await;
            let jobs: Vec<(Uuid, Arc<SshSession>)> = match this.update(cx, |this, _| {
                let mut jobs = Vec::new();
                for (host_id, session) in &this.sessions {
                    if this.stats_in_flight.insert(*host_id) {
                        jobs.push((*host_id, session.clone()));
                    }
                }
                jobs
            }) {
                Ok(jobs) => jobs,
                Err(_) => break,
            };
            for (host_id, session) in jobs {
                let stats = tokio::time::timeout(
                    Duration::from_secs(5),
                    crate::ssh::stats::fetch(&session),
                )
                .await
                .ok()
                .and_then(|result| result.ok());
                if this
                    .update(cx, |this, cx| {
                        this.stats_in_flight.remove(&host_id);
                        if let Some(stats) = stats {
                            this.host_stats.insert(host_id, stats);
                            cx.notify();
                        }
                    })
                    .is_err()
                {
                    return;
                }
            }
        })
        .detach();
    }

    /// Probe hosts without a session so their cards show a reachable dot.
    fn watch_host_ping(&self, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| loop {
            tokio::time::sleep(Duration::from_secs(5)).await;
            let probes: Vec<(Uuid, String, u16)> = match this.update(cx, |this, _| {
                let now = Instant::now();
                let mut probes = Vec::new();
                for host in this.vault.hosts() {
                    if this.sessions.contains_key(&host.id)
                        || this.ping_in_flight.contains(&host.id)
                    {
                        continue;
                    }
                    let due = this
                        .host_probe_at
                        .get(&host.id)
                        .is_none_or(|at| now.duration_since(*at) >= Duration::from_secs(30));
                    if due {
                        this.host_probe_at.insert(host.id, now);
                        this.ping_in_flight.insert(host.id);
                        probes.push((host.id, host.address.clone(), host.port));
                    }
                }
                this.host_ping.retain(|id, _| !this.sessions.contains_key(id));
                probes
            }) {
                Ok(probes) => probes,
                Err(_) => break,
            };
            for (host_id, address, port) in probes {
                let online = tokio::time::timeout(
                    Duration::from_secs(2),
                    tokio::net::TcpStream::connect((address.as_str(), port)),
                )
                .await
                .is_ok_and(|result| result.is_ok());
                if this
                    .update(cx, |this, _| {
                        this.ping_in_flight.remove(&host_id);
                        this.host_ping.insert(host_id, online);
                    })
                    .is_err()
                {
                    return;
                }
            }
            let _ = this.update(cx, |this, cx| this.sync_sidebar_statuses(cx));
        })
        .detach();
    }

    /// Mirror session/probe state into the dots on the sidebar cards.
    fn sync_sidebar_statuses(&mut self, cx: &mut Context<Self>) {
        let mut statuses = HashMap::new();
        for host in self.vault.hosts() {
            let status = if self.sessions.contains_key(&host.id) {
                HostStatus::Online
            } else if self.disconnected.contains(&host.id) {
                HostStatus::Offline
            } else if self.connecting.contains(&host.id) {
                HostStatus::Connecting
            } else if let Some(online) = self.host_ping.get(&host.id) {
                if *online {
                    HostStatus::Online
                } else {
                    HostStatus::Offline
                }
            } else {
                HostStatus::Unknown
            };
            statuses.insert(host.id, status);
        }
        self.sidebar
            .update(cx, |sidebar, cx| sidebar.set_host_statuses(statuses, cx));
    }

    fn mark_disconnected(&mut self, host_id: Uuid) {
        self.host_stats.remove(&host_id);
        self.connecting.remove(&host_id);
        if !self.disconnected.contains(&host_id) {
            self.disconnected.push(host_id);
        }
    }

    fn on_session_lost(&mut self, host_id: Uuid, cx: &mut Context<Self>) {
        self.mark_disconnected(host_id);
        self.push_disconnect_toast(host_id, cx);
        self.schedule_auto_reconnect(host_id, cx);
    }

    fn push_disconnect_toast(&mut self, host_id: Uuid, cx: &mut Context<Self>) {
        let name = self
            .vault
            .hosts()
            .iter()
            .find(|host| host.id == host_id)
            .map(|host| host.name.clone())
            .unwrap_or_else(|| host_id.to_string());
        let this_handle = cx.entity().downgrade();
        self.pending_notices.push(
            Notification::warning(format!("{name}: connection lost"))
                .title("Disconnected")
                .id1::<WorkspaceView>(format!("disconnect-{host_id}"))
                .action({
                    let id = host_id;
                    move |_, _, _| {
                        let this_handle = this_handle.clone();
                        Button::new(format!("reconnect-{id}"))
                            .label("Reconnect")
                            .warning()
                            .cursor_pointer()
                            .on_click(move |_, window, cx| {
                                window.remove_notification1::<WorkspaceView>(
                                    format!("disconnect-{id}"),
                                    cx,
                                );
                                if this_handle
                                    .update(cx, |this, cx| {
                                        this.reconnect_attempts.remove(&id);
                                        if this.tabs.iter().any(|tab| tab.host_id == id) {
                                            this.reconnect_host(id, cx);
                                        } else if let Some(host) = this
                                            .vault
                                            .hosts()
                                            .iter()
                                            .find(|host| host.id == id)
                                            .cloned()
                                        {
                                            this.open_host_terminal(host, cx);
                                        }
                                    })
                                    .is_err()
                                {
                                    log::warn!("reconnect click: workspace is gone");
                                }
                            })
                    }
                }),
        );
        cx.notify();
    }

    fn schedule_auto_reconnect(&mut self, host_id: Uuid, cx: &mut Context<Self>) {
        const MAX_ATTEMPTS: u32 = 5;
        let attempt = self.reconnect_attempts.entry(host_id).or_insert(0);
        if *attempt >= MAX_ATTEMPTS {
            return;
        }
        *attempt += 1;
        let delay_secs = 2u64.saturating_pow((*attempt - 1).min(4));
        cx.spawn(async move |this, cx| {
            tokio::time::sleep(std::time::Duration::from_secs(delay_secs)).await;
            let updated = this.update(cx, |this, cx| {
                if this.suppress_auto_reconnect.contains(&host_id) {
                    return;
                }
                let closed = this
                    .sessions
                    .get(&host_id)
                    .is_none_or(|session| session.handle.is_closed());
                if !closed {
                    return;
                }
                this.reconnect_host(host_id, cx);
            });
            let _ = updated;
        })
        .detach();
    }

    /// Only the dialog's confirm button removes a host.
    fn delete_host(&mut self, host_id: Uuid, cx: &mut Context<Self>) {
        if let Err(err) = self.vault.remove_host(host_id) {
            self.notify_error(
                format!("Could not delete host: {err}. Check vault write permissions and try again."),
                cx,
            );
        }
        self.sessions.remove(&host_id);
        self.disconnected.retain(|id| *id != host_id);
        self.refresh_hosts(cx);
        cx.notify();
    }

    fn sync_tabs(&mut self, cx: &mut Context<Self>) {
        let tabs = self
            .tabs
            .iter()
            .map(|tab| AppTab {
                host_id: tab.host_id,
                title: tab.title.clone(),
                accent_rgb: self.host_accent_rgb(tab.host_id),
                kind: match &tab.kind {
                    TabKind::Terminal(view) => TabKind::Terminal(view.clone()),
                    TabKind::Sftp(view) => TabKind::Sftp(view.clone()),
                    TabKind::File(view) => TabKind::File(view.clone()),
                    TabKind::Json(view) => TabKind::Json(view.clone()),
                    TabKind::Settings(view) => TabKind::Settings(view.clone()),
                },
            })
            .collect();
        self.tab_strip
            .update(cx, |strip, cx| strip.set_tabs(tabs, self.active, cx));
        self.sync_sidebar_active_host(cx);
        cx.notify();
    }

    fn open_add_dialog(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let dialog = cx.new(|cx| HostDialog::new(HostDialogMode::Add, window, cx));
        self.watch_dialog(dialog, "Add host", window, cx);
    }

    /// Move a host to `position` in the vault order (used after adding one from
    /// a sidebar gap).
    fn move_host_to(&mut self, host_id: Uuid, position: usize) -> anyhow::Result<()> {
        let mut order: Vec<Uuid> = self.vault.hosts().iter().map(|h| h.id).collect();
        let Some(from) = order.iter().position(|id| *id == host_id) else {
            return Ok(());
        };
        let id = order.remove(from);
        let to = position.min(order.len());
        order.insert(to, id);
        self.vault.reorder_hosts(&order)
    }

    fn open_edit_dialog(&mut self, host: Host, window: &mut Window, cx: &mut Context<Self>) {
        let dialog = cx.new(|cx| HostDialog::new(HostDialogMode::Edit(host.id), window, cx));
        dialog.update(cx, |dialog, cx| dialog.with_host(&host, window, cx));
        self.watch_dialog(dialog, "Edit host", window, cx);
    }

    fn watch_dialog(
        &mut self,
        dialog: Entity<HostDialog>,
        title: &'static str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let dialog_handle = dialog.clone();
        cx.subscribe_in(&dialog, window, move |this, _, event, window, cx| match event {
            HostDialogEvent::Save(host) => {
                let existed = this.vault.hosts().iter().any(|h| h.id == host.id);
                let mut result = if existed {
                    this.vault.update_host(host.clone())
                } else {
                    this.vault.add_host(host.clone())
                };
                if result.is_ok() && !existed {
                    if let Some(position) = this.pending_host_insert.take() {
                        result = this.move_host_to(host.id, position);
                    }
                }
                if let Err(err) = result {
                    let message = err.to_string();
                    dialog_handle.update(cx, |dialog, cx| dialog.show_error(message, cx));
                } else {
                    this.refresh_hosts(cx);
                    window.close_dialog(cx);
                    cx.notify();
                }
            }
            HostDialogEvent::Cancel => {
                this.pending_host_insert = None;
                window.close_dialog(cx);
                cx.notify();
            }
        })
        .detach();
        window.open_dialog(cx, move |sheet, _, _| {
            sheet
                .title(title)
                .w(px(520.))
                // A stray click on the scrim must not silently discard a
                // half-filled form; Esc and the close button still cancel.
                .overlay_closable(false)
                .child(dialog.clone())
        });
        cx.notify();
    }

    /// Update-state side effects that need the window: the startup prompt, the
    /// restart notice after an install, and install failures.
    fn on_update_changed(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let state = update_status::entity(cx).read(cx).state().clone();
        match state {
            update_status::UpdateUiState::Available(info) => {
                if self.update_prompted {
                    return;
                }
                self.update_prompted = true;
                self.prompt_update(info, window, cx);
            }
            update_status::UpdateUiState::Installing => self.update_installing = true,
            update_status::UpdateUiState::RestartRequired => {
                if self.restart_prompted {
                    return;
                }
                self.restart_prompted = true;
                window.open_alert_dialog(cx, |alert, _, _| {
                    alert
                        .title("Restart required")
                        .description("Termicrab was updated. Restart the app to use the new version.")
                        .ok_text("OK")
                });
            }
            update_status::UpdateUiState::Error(message) => {
                // Startup check failures are already reported in Settings;
                // only a failed install (which the user asked for) is a dialog.
                if !self.update_installing {
                    return;
                }
                self.update_installing = false;
                window.open_alert_dialog(cx, move |alert, _, _| {
                    alert
                        .title("Update failed")
                        .description(message.clone())
                        .ok_text("OK")
                });
            }
            update_status::UpdateUiState::Checking | update_status::UpdateUiState::UpToDate => {}
        }
    }

    fn prompt_update(&mut self, info: UpdateInfo, window: &mut Window, cx: &mut Context<Self>) {
        let version = info.version.clone();
        let installable = info.install_asset.is_some();
        let release_url = info.release_url.clone();
        window.open_alert_dialog(cx, move |alert, _, _| {
            let release_url = release_url.clone();
            alert
                .title("Update available")
                .description(format!("Termicrab v{version} is available."))
                .ok_text(if installable { "Update now" } else { "Download" })
                .cancel_text("Later")
                .show_cancel(true)
                .on_ok(move |_, _, cx| {
                    if installable {
                        update_status::install(cx);
                    } else {
                        cx.open_url(&release_url);
                    }
                    true
                })
        });
    }

    fn session_for(&self, host: &Host) -> Option<Arc<SshSession>> {
        self.sessions.get(&host.id).cloned()
    }

    /// Bytes that move the remote shell into `path` once the PTY is attached.
    fn cd_command(path: &str) -> Vec<u8> {
        format!("cd -- '{}'\n", path.replace('\'', "'\\''")).into_bytes()
    }

    pub fn open_host_terminal(&mut self, host: Host, cx: &mut Context<Self>) {
        let sessions = self.sessions.clone();
        let notice = self.notice_tx.clone();
        let terminal_cwd = host.terminal_cwd.clone();
        if let Some(session) = self.session_for(&host) {
            self.push_terminal_tab(&host, session, cx);
            return;
        }
        self.connecting.insert(host.id);
        self.sync_sidebar_statuses(cx);
        cx.spawn(async move |this, cx| {
            let session = match Self::connect_session_static(&host, sessions, notice).await {
                Ok(session) => session,
                Err(err) => {
                    let _ = this.update(cx, |this, cx| {
                        this.report_connect_failure(host.id, &host.name, err, cx);
                    });
                    return;
                }
            };
            let pty = match Pty::open(session.handle.as_ref(), 80, 24).await {
                Ok(pty) => pty,
                Err(err) => {
                    let _ = this.update(cx, |this, cx| {
                        this.sessions.remove(&host.id);
                        this.mark_disconnected(host.id);
                        this.notify_error(format!("{}: {}", host.name, err), cx);
                    });
                    return;
                }
            };
            let _ = this.update(cx, |this, cx| {
                this.connecting.remove(&host.id);
                this.sessions.insert(host.id, session);
                this.disconnected.retain(|id| *id != host.id);
                this.reconnect_attempts.remove(&host.id);
                this.suppress_auto_reconnect.retain(|id| *id != host.id);
                let view = cx.new(|cx| TerminalView::new(TerminalEngine::new(80, 24), cx));
                view.update(cx, |view, cx| {
                    view.attach_pty(pty, cx);
                    if let Some(dir) = terminal_cwd.as_deref() {
                        view.write_to_pty(Self::cd_command(dir), cx);
                    }
                });
                this.wire_terminal_tab(view.clone(), cx);
                this.tabs.push(AppTab {
                    host_id: host.id,
                    title: host.name.clone(),
                    accent_rgb: this.host_accent_rgb(host.id),
                    kind: TabKind::Terminal(view),
                });
                this.requests.push(TabRequest::Terminal);
                this.active = Some(this.tabs.len() - 1);
                this.sync_tabs(cx);
                this.request_content_focus(cx);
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
        let terminal_cwd = host.terminal_cwd.clone();
        cx.spawn(async move |this, cx| {
            let pty = match Pty::open(handle.as_ref(), 80, 24).await {
                Ok(pty) => pty,
                Err(err) => {
                    let _ = this.update(cx, |this, cx| {
                        this.sessions.remove(&id);
                        this.mark_disconnected(id);
                        this.notify_error(format!("{name}: {err}"), cx);
                    });
                    return;
                }
            };
            let _ = this.update(cx, |this, cx| {
                let view = cx.new(|cx| TerminalView::new(TerminalEngine::new(80, 24), cx));
                view.update(cx, |view, cx| {
                    view.attach_pty(pty, cx);
                    if let Some(dir) = terminal_cwd.as_deref() {
                        view.write_to_pty(Self::cd_command(dir), cx);
                    }
                });
                this.wire_terminal_tab(view.clone(), cx);
                this.tabs.push(AppTab {
                    host_id: id,
                    title: name,
                    accent_rgb: this.host_accent_rgb(id),
                    kind: TabKind::Terminal(view),
                });
                this.requests.push(TabRequest::Terminal);
                this.active = Some(this.tabs.len() - 1);
                this.sync_tabs(cx);
                this.request_content_focus(cx);
            });
        })
        .detach();
    }

    pub fn open_host_sftp(&mut self, host: Host, cx: &mut Context<Self>) {
        let path = host.sftp_cwd.clone().unwrap_or_else(|| ".".to_string());
        self.open_host_sftp_at(host, path, cx);
    }

    pub fn reconnect_host(&mut self, host_id: Uuid, cx: &mut Context<Self>) {
        let Some(host) = self.vault.hosts().iter().find(|h| h.id == host_id).cloned() else {
            return;
        };
        log::debug!("reconnecting host {} ({})", host.name, host_id);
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
            self.close_tab_pty(index, cx);
            self.tabs.remove(index);
            self.requests.remove(index);
        }
        self.pending_sftp.retain(|pending| pending.host_id != host_id);
        self.active = None;
        self.disconnected.retain(|id| *id != host_id);
        for spec in specs {
            match spec {
                TabRequest::Terminal => self.open_host_terminal(host.clone(), cx),
                TabRequest::Sftp(path) => self.open_host_sftp_at(host.clone(), path, cx),
                TabRequest::File => {}
                TabRequest::Settings => {}
            }
        }
        self.sync_tabs(cx);
    }

    fn open_host_sftp_at(&mut self, host: Host, path: String, cx: &mut Context<Self>) {
        let name = host.name.clone();
        let host_id = host.id;
        let sessions = self.sessions.clone();
        let notice = self.notice_tx.clone();
        self.connecting.insert(host_id);
        self.sync_sidebar_statuses(cx);
        cx.spawn(async move |this, cx| {
            let session = match Self::connect_session_static(&host, sessions, notice).await {
                Ok(session) => session,
                Err(err) => {
                    let _ = this.update(cx, |this, cx| {
                        this.report_connect_failure(host_id, &name, err, cx);
                    });
                    return;
                }
            };
            let client = match SftpClient::open(session.handle.clone()).await {
                Ok(client) => client,
                Err(err) => {
                    let _ = this.update(cx, |this, cx| {
                        this.connecting.remove(&host_id);
                        this.mark_disconnected(host_id);
                        this.notify_error(format!("{name}: {err}"), cx);
                    });
                    return;
                }
            };
            let _ = this.update(cx, |this, cx| {
                this.connecting.remove(&host_id);
                this.sessions.insert(host_id, session);
                this.disconnected.retain(|x| *x != host_id);
                this.reconnect_attempts.remove(&host_id);
                this.suppress_auto_reconnect.retain(|id| *id != host_id);
                this.pending_sftp.push(PendingSftp {
                    host_id,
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
        let PendingSftp { host_id, client, path } = pending;
        let host_title = self
            .vault
            .hosts()
            .iter()
            .find(|host| host.id == host_id)
            .map(|host| host.name.clone())
            .unwrap_or_else(|| "Host".to_string());
        let read_only = self
            .vault
            .hosts()
            .iter()
            .find(|host| host.id == host_id)
            .is_some_and(|host| host.read_only);
        let view = cx.new(|cx| SftpView::new(client, path.clone(), read_only, window, cx));
        // The browser cannot create tabs itself; it asks, and the tab is added
        // here with the host it belongs to.
        cx.subscribe_in(&view, window, move |this, _, event: &SftpEvent, window, cx| {
            match event {
                SftpEvent::OpenFileInTab { name, editor } => {
                    this.tabs.push(AppTab {
                        host_id,
                        title: file_tab_title(name, editor, cx),
                        accent_rgb: this.host_accent_rgb(host_id),
                        kind: TabKind::File(editor.clone()),
                    });
                    this.requests.push(TabRequest::File);
                    this.active = Some(this.tabs.len() - 1);
                    this.sync_tabs(cx);
                    this.focus_active_tab_content(window, cx);
                }
                SftpEvent::OpenJsonInTab { title, source } => {
                    this.push_json_tab(host_id, title.clone(), source.clone(), window, cx);
                }
            }
        })
        .detach();
        self.tabs.push(AppTab {
            host_id,
            title: host_title,
            accent_rgb: self.host_accent_rgb(host_id),
            kind: TabKind::Sftp(view),
        });
        self.requests.push(TabRequest::Sftp(path));
        self.active = Some(self.tabs.len() - 1);
        self.sync_tabs(cx);
        // Opening from the sidebar leaves focus on the sidebar (e.g. its
        // search input, where Ctrl+W deletes a word), so move it into the
        // new tab to make shell shortcuts like Ctrl+W close the tab.
        self.focus_active_tab_content(window, cx);
    }

    fn dismiss_warning(&mut self, id: u64, cx: &mut Context<Self>) {
        self.pending_warnings.retain(|(warning_id, _)| *warning_id != id);
        cx.notify();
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
        if !self.suppress_auto_reconnect.contains(&host_id) {
            self.suppress_auto_reconnect.push(host_id);
        }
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
        if self.pending_content_focus {
            self.pending_content_focus = false;
            cx.defer_in(window, |this, window, cx| {
                this.focus_active_tab_content(window, cx);
            });
        }
        if !self.pending_sftp.is_empty() {
            let pending = std::mem::take(&mut self.pending_sftp);
            cx.defer_in(window, move |this, window, cx| {
                for pending in pending {
                    this.install_sftp(pending, window, cx);
                }
            });
        }
        if !self.pending_notices.is_empty() {
            let notices = std::mem::take(&mut self.pending_notices);
            cx.defer_in(window, move |_, window, cx| {
                for notice in notices {
                    window.push_notification(notice, cx);
                }
            });
        }
        let logo_image = self.splash_logo_image(cx.theme().foreground);
        let content = self.tabs.get(self.active.unwrap_or(0)).map(|tab| match &tab.kind {
            TabKind::Terminal(view) => div().size_full().child(view.clone()),
            TabKind::Sftp(view) => div().size_full().child(view.clone()),
            TabKind::File(view) => div().size_full().child(view.clone()),
            TabKind::Json(view) => div()
                .size_full()
                .min_h_0()
                .flex_1()
                .overflow_hidden()
                .child(view.clone()),
            TabKind::Settings(view) => div()
                .size_full()
                .min_h_0()
                .flex_1()
                .overflow_hidden()
                .child(view.clone()),
        });

        let shell_focus = self.shell_focus.clone();
        let app_settings = Settings::load();
        let mut root = v_flex()
            .track_focus(&shell_focus)
            .size_full()
            .relative()
            .p(px(12.))
            .bg(cx.theme().background)
            .text_color(cx.theme().foreground)
            .text_size(px(app_settings.ui_font_size_px()))
            .font_weight(app_settings.ui_font_weight.to_gpui());
        if let Some(family) = app_settings.ui_font_family() {
            root = root.font_family(family);
        }

        let connected_host = self
            .active
            .and_then(|index| self.tabs.get(index))
            .map(|tab| tab.host_id)
            .filter(|host_id| self.sessions.contains_key(host_id));
        let host_stats = connected_host.and_then(|host_id| self.host_stats.get(&host_id).copied());
        let muted = cx.theme().muted_foreground;
        let danger = cx.theme().danger;
        let current_theme = Settings::load().theme;
        let theme_toggle = if current_theme.is_light() {
            Button::new("theme-dark")
                .icon(IconName::Moon)
                .ghost()
                .cursor_pointer()
                .compact()
                .tooltip("Switch to dark theme")
                .on_click(cx.listener(|this, _, _, cx| this.toggle_light_dark_theme(cx)))
        } else {
            Button::new("theme-light")
                .icon(IconName::Sun)
                .ghost()
                .cursor_pointer()
                .compact()
                .tooltip("Switch to light theme")
                .on_click(cx.listener(|this, _, _, cx| this.toggle_light_dark_theme(cx)))
        };
        let mut header_actions = h_flex().items_center().gap(px(8.)).child(theme_toggle);
        if let Some(host_id) = connected_host {
            header_actions = header_actions.child(
                Button::new("disconnect-host")
                    .label("Disconnect")
                    .cursor_pointer()
                    .icon(IconName::CircleX)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.disconnect_host(host_id, cx)
                    })),
            );
        }
        let sidebar_collapsed = self.sidebar_collapsed;
        let sidebar_expand = Button::new("sidebar-expand")
            .icon(Icon::default().data(include_bytes!("../../assets/icons/panel-left-open.svg")))
            .tooltip("Show sidebar")
            .ghost()
            .compact()
            .cursor_pointer()
            .on_click(cx.listener(|this, _, _, cx| {
                this.sidebar_collapsed = false;
                cx.notify();
            }));
        let header_top = h_flex()
            .debug_selector(|| "#workspace-header".to_string())
            .items_center()
            .min_h(px(40.))
            .px(px(16.))
            .py(px(8.))
            .gap(px(8.))
            .border_b_1()
            .border_color(cx.theme().border)
            .child(
                div()
                    .flex_1()
                    .flex()
                    .items_center()
                    .gap(px(10.))
                    .when(sidebar_collapsed, |row| row.child(sidebar_expand))
                    .when_some(host_stats, |row, stats| {
                        row.child(stats_chip(
                            "CPU",
                            include_bytes!("../../assets/icons/cpu.svg"),
                            Some(stats.cpu),
                            None,
                            muted,
                            danger,
                        ))
                        .child(stats_dot(muted))
                        .child(stats_chip(
                            "RAM",
                            include_bytes!("../../assets/icons/memory-stick.svg"),
                            Some(stats.mem),
                            None,
                            muted,
                            danger,
                        ))
                        .child(stats_dot(muted))
                        .child(stats_chip(
                            "DISK",
                            include_bytes!("../../assets/icons/hard-drive.svg"),
                            stats.disk,
                            stats
                                .disk_used
                                .zip(stats.disk_total)
                                .map(|(used, total)| {
                                    format!("{}/{}", format_size(used), format_size(total))
                                }),
                            muted,
                            danger,
                        ))
                    }),
            )
            .child(header_actions);
        let tab_row = h_flex()
            .debug_selector(|| "#tab-strip".to_string())
            .items_center()
            .min_h(px(36.))
            .px(px(16.))
            .border_b_1()
            .border_color(cx.theme().border)
            .child(div().flex_1().min_w_0().child(self.tab_strip.clone()));

        let content_column = v_flex()
            .debug_selector(|| "#content-column".to_string())
            .flex_1()
            .min_w_0()
            .h_full()
            .relative()
            .child(header_top)
            .child(tab_row)
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .child(content.unwrap_or_else(|| {
                        v_flex()
                            .relative()
                            .size_full()
                            .items_center()
                            .justify_center()
                            .gap(px(12.))
                            .child(
                                img(logo_image)
                                    .w(px(220.))
                                    .h(px(58.))
                                    .object_fit(ObjectFit::Contain),
                            )
                            .child(
                                div()
                                    .text_xl()
                                    .text_color(cx.theme().foreground)
                                    .child("Select a host to get started"),
                            )
                            .child(
                                div()
                                    .text_sm()
                                    .text_color(cx.theme().muted_foreground)
                                    .child("Click + Add host to get started"),
                            )
                            .child(
                                div()
                                    .absolute()
                                    .bottom(px(16.))
                                    .left(px(0.))
                                    .right(px(0.))
                                    .text_center()
                                    .text_xs()
                                    .text_color(cx.theme().muted_foreground)
                                    .child("Pham Huu Loc"),
                            )
                    })),
            );
        let sidebar_close = Button::new("sidebar-close")
            .icon(IconName::ChevronLeft)
            .tooltip("Hide sidebar")
            .ghost()
            .compact()
            .cursor_pointer()
            .on_click(cx.listener(|this, _, _, cx| {
                this.sidebar_collapsed = true;
                cx.notify();
            }));
        root = root.child(
            h_flex()
                .flex_1()
                .min_h_0()
                .relative()
                .child(
                    div()
                        .h_full()
                        .flex_shrink_0()
                        .when(sidebar_collapsed, |lane| lane.w(px(28.)))
                        .when(!sidebar_collapsed, |lane| {
                            lane.w(px(320.)).child(self.sidebar.clone())
                        }),
                )
                .child(content_column)
                // Painted after the content column so the half of the toggle
                // that sits on the content side still receives clicks.
                .when(!sidebar_collapsed, |row| {
                    row.child(
                        div()
                            .absolute()
                            .top(px(86.))
                            .left(px(308.))
                            .w(px(24.))
                            .h(px(24.))
                            .flex()
                            .items_center()
                            .justify_center()
                            .rounded(px(6.))
                            .bg(cx.theme().background)
                            .border_1()
                            .border_color(cx.theme().border)
                            .child(sidebar_close),
                    )
                }),
        );
        // The palette is anchored to the whole window (not the content column)
        // so it stays centered over the app, Zed-style.
        if let Some(palette) = self.command_palette.clone() {
            root = root.child(
                v_flex()
                    .absolute()
                    .inset_0()
                    .items_center()
                    .pt(px(96.))
                    .child(
                        div()
                            .id("command-palette-backdrop")
                            .absolute()
                            .inset_0()
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.command_palette = None;
                                this.focus_after_palette(window, cx);
                                cx.notify();
                            })),
                    )
                    .child(v_flex().w(px(640.)).occlude().child(palette)),
            );
        }
        // Settings floats over the whole app, not just the content column.
        if let Some(settings) = self.settings_panel.clone() {
            root = root.child(
                v_flex()
                    .absolute()
                    .inset_0()
                    .items_center()
                    .justify_center()
                    .child(
                        div()
                            .id("settings-backdrop")
                            .absolute()
                            .inset_0()
                            .bg(Hsla::black().opacity(0.4))
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.dismiss_settings_panel(cx);
                            })),
                    )
                    .child(
                        v_flex()
                            .w(px(920.))
                            .max_w(relative(0.92))
                            .h(px(720.))
                            .max_h(relative(0.88))
                            .rounded(cx.theme().radius_lg)
                            .overflow_hidden()
                            .shadow_lg()
                            .occlude()
                            .child(settings),
                    ),
            );
        }

        // Overlays must be added *after* the main content: GPUI paints children
        // in insertion order, so adding them earlier buries the dialog under it.
        if !self.pending_prompt.is_empty() || !self.pending_warnings.is_empty() {
            let mut dialogs: Vec<gpui_kit::gpui::AnyElement> =
                Vec::with_capacity(self.pending_prompt.len() + self.pending_warnings.len());
            for (id, prompt) in &self.pending_prompt {
                let id = *id;
                let host = prompt.host.clone();
                let fingerprint = prompt.fingerprint.clone();
                dialogs.push(
                    v_flex()
                        .gap(px(12.))
                        .p(px(16.))
                        .max_w(px(520.))
                        .bg(cx.theme().popover)
                        .border_1()
                        .border_color(cx.theme().border)
                        .rounded(cx.theme().radius_lg)
                        .child(div().text_sm().child(format!("New host key for {host}")))
                        .child(
                            div()
                                .text_xs()
                                .text_color(cx.theme().muted_foreground)
                                .child(format!("SHA256: {fingerprint}")),
                        )
                        .child(
                            h_flex()
                                .gap(px(8.))
                                .child(
                                    Button::new(("key-accept", id))
                                        .label("Accept")
                                        .primary().cursor_pointer()
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            this.answer_prompt(id, true, cx)
                                        })),
                                )
                                .child(
                                    Button::new(("key-reject", id))
                                        .label("Reject").cursor_pointer()
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            this.answer_prompt(id, false, cx)
                                        })),
                                ),
                        )
                        .into_any_element(),
                );
            }
            for (id, message) in &self.pending_warnings {
                let id = *id;
                let message = message.clone();
                dialogs.push(
                    v_flex()
                        .gap(px(12.))
                        .p(px(16.))
                        .max_w(px(520.))
                        .bg(cx.theme().popover)
                        .border_1()
                        .border_color(cx.theme().border)
                        .rounded(cx.theme().radius_lg)
                        .child(
                            div()
                                .text_sm()
                                .text_color(cx.theme().danger)
                                .child("Host key has changed"),
                        )
                        .child(
                            div()
                                .text_xs()
                                .text_color(cx.theme().muted_foreground)
                                .child(message),
                        )
                        .child(
                            Button::new(("key-warning-dismiss", id))
                                .label("Close")
                                .cursor_pointer()
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.dismiss_warning(id, cx)
                                })),
                        )
                        .into_any_element(),
                );
            }
            root = root.child(
                div()
                    .absolute()
                    .inset_0()
                    .flex()
                    .items_center()
                    .justify_center()
                    .bg(gpui_kit::gpui::rgba(0x00000099))
                    .child(v_flex().gap(px(12.)).children(dialogs)),
            );
        }

        root.on_action(cx.listener(|this, _: &CloseActiveTab, window, cx| {
            this.close_active_tab(window, cx);
        }))
        .on_action(cx.listener(|this, _: &NextTab, window, cx| {
            this.select_relative_tab(1, window, cx);
        }))
        .on_action(cx.listener(|this, _: &ToggleSidebar, _, cx| {
            this.sidebar_collapsed = !this.sidebar_collapsed;
            cx.notify();
        }))
        .on_action(cx.listener(|this, _: &PrevTab, window, cx| {
            this.select_relative_tab(-1, window, cx);
        }))
        .on_action(cx.listener(|this, _: &OpenCommandPalette, window, cx| {
            this.open_command_palette(window, cx);
        }))
        .on_action(cx.listener(|this, _: &OpenSettings, window, cx| {
            this.open_settings(window, cx);
        }))
        .on_action(cx.listener(|this, action: &OpenJsonPreview, window, cx| {
            this.open_json_tab(action, window, cx);
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::host::AuthMethod;
    use crate::vault::Vault;
    use gpui_kit::gpui::{TestAppContext, VisualTestContext};

    /// Termicrab windows are mounted under gpui-base's `Root` (that is what
    /// `gpui_kit::open_window` does), and that root is what registers the
    /// dialog/notification layers. `TestAppContext::add_window_view` mounts the
    /// view directly, so Kit dialogs panic with "component window state is
    /// missing" unless the test opens the window the way the app does.
    fn open_workspace(
        cx: &mut TestAppContext,
        vault: Vault,
    ) -> (Entity<WorkspaceView>, &'static mut VisualTestContext) {
        let (window, view) = cx.update(|cx| {
            gpui_kit::open_window(
                gpui_kit::gpui::WindowOptions::default(),
                cx,
                |window, cx| cx.new(|cx| WorkspaceView::new(vault, window, cx)),
            )
            .expect("open test window")
        });
        let cx = VisualTestContext::from_window(window, cx).into_mut();
        cx.run_until_parked();
        (view, cx)
    }

    #[tokio::test]
    async fn select_event_with_stale_index_keeps_active_valid() {
        let _guard = tokio::runtime::Handle::current().enter();
        let mut cx = TestAppContext::single();
        cx.update(gpui_kit::component::init);
        let dir = std::env::temp_dir().join(format!("termicrab-stale-select-{}", Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let vault = Vault::create_at(dir.join("vault.bin"), "pw").unwrap();
        let (view, cx) = open_workspace(&mut cx, vault);

        // A close click inside a Tab bubbles to the tab's own click handler in
        // gpui-fast; the stale Select must never point past the tab list.
        view.update(cx, |this, cx| {
            this.tab_strip
                .update(cx, |_, cx| cx.emit(TabsEvent::Select(99)));
        });
        cx.run_until_parked();

        let active = cx.update(|_, app| view.read(app).active);
        assert_eq!(
            active,
            None,
            "selecting a missing tab must leave the workspace on no tab, not a dangling index"
        );
        std::fs::remove_dir_all(dir).ok();
    }

    #[tokio::test]
    async fn add_host_shows_the_dialog() {
        let _guard = tokio::runtime::Handle::current().enter();
        let mut cx = TestAppContext::single();
        cx.update(gpui_kit::component::init);
        let dir = std::env::temp_dir().join(format!("termicrab-add-dialog-{}", Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let vault = Vault::create_at(dir.join("vault.bin"), "pw").unwrap();
        let (view, cx) = open_workspace(&mut cx, vault);

        assert!(cx.debug_bounds("#host-dialog").is_none());
        view.update_in(cx, |this, window, cx| this.open_add_dialog(window, cx));
        cx.run_until_parked();

        assert!(
            cx.debug_bounds("#host-dialog").is_some(),
            "Add host must put the HostDialog into the render tree"
        );
        std::fs::remove_dir_all(dir).ok();
    }

    #[tokio::test]
    async fn deleting_a_host_asks_for_confirmation_first() {
        let _guard = tokio::runtime::Handle::current().enter();
        let mut cx = TestAppContext::single();
        cx.update(gpui_kit::component::init);
        let dir = std::env::temp_dir().join(format!("termicrab-delete-{}", Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let mut vault = Vault::create_at(dir.join("vault.bin"), "pw").unwrap();
        let host = Host::new(
            "demo",
            "example.com",
            22,
            "u",
            AuthMethod::Password(crate::secret::SecretString::new("pw")),
        );
        let host_id = host.id;
        vault.add_host(host.clone()).unwrap();
        let (view, cx) = open_workspace(&mut cx, vault);

        view.update_in(cx, |this, _, cx| {
            this.sidebar
                .update(cx, |_, cx| cx.emit(SidebarEvent::Delete(host.clone())));
        });
        cx.run_until_parked();

        assert!(
            view.read_with(cx, |this, _| this.vault.hosts().iter().any(|h| h.id == host_id)),
            "the sidebar click must not delete the host on its own"
        );
        assert!(
            cx.update(|window, cx| window.has_active_dialog(cx)),
            "deleting a host must open a confirmation dialog"
        );

        view.update_in(cx, |this, _, cx| this.delete_host(host_id, cx));
        cx.run_until_parked();

        assert!(
            view.read_with(cx, |this, _| this.vault.hosts().iter().all(|h| h.id != host_id)),
            "confirming the dialog must delete the host"
        );
        std::fs::remove_dir_all(dir).ok();
    }

    #[tokio::test]
    async fn available_update_is_prompted_once() {
        let _guard = tokio::runtime::Handle::current().enter();
        let mut cx = TestAppContext::single();
        cx.update(gpui_kit::component::init);
        let dir = std::env::temp_dir().join(format!("termicrab-update-{}", Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let vault = Vault::create_at(dir.join("vault.bin"), "pw").unwrap();
        let (_view, cx) = open_workspace(&mut cx, vault);

        let info = crate::update::UpdateInfo {
            tag: "v9.9.9".into(),
            version: "9.9.9".into(),
            release_url: "https://example.com/termicrab".into(),
            install_asset: None,
            checksums_url: None,
        };
        cx.update(|_, cx| {
            update_status::force_state(update_status::UpdateUiState::Available(info.clone()), cx)
        });
        cx.run_until_parked();
        assert!(
            cx.update(|window, cx| window.has_active_dialog(cx)),
            "an available update must open a dialog at startup"
        );

        cx.update(|window, cx| window.close_dialog(cx));
        cx.run_until_parked();
        cx.update(|_, cx| {
            update_status::force_state(update_status::UpdateUiState::Available(info), cx)
        });
        cx.run_until_parked();
        assert!(
            !cx.update(|window, cx| window.has_active_dialog(cx)),
            "the prompt must not reopen after the user dismissed it"
        );
        std::fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn cd_command_quotes_the_path() {
        assert_eq!(WorkspaceView::cd_command("/srv/app"), b"cd -- '/srv/app'\n");
        assert_eq!(
            WorkspaceView::cd_command("/tmp/it's here"),
            b"cd -- '/tmp/it'\\''s here'\n"
        );
    }

    #[tokio::test]
    async fn host_saved_from_settings_updates_the_workspace_vault() {
        let _guard = tokio::runtime::Handle::current().enter();
        let mut cx = TestAppContext::single();
        cx.update(gpui_kit::component::init);
        let dir = std::env::temp_dir().join(format!("termicrab-host-saved-{}", Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let mut vault = Vault::create_at(dir.join("vault.bin"), "pw").unwrap();
        let mut host = Host::new(
            "demo",
            "example.com",
            22,
            "u",
            AuthMethod::Password(crate::secret::SecretString::new("pw")),
        );
        vault.add_host(host.clone()).unwrap();
        let (view, cx) = open_workspace(&mut cx, vault);

        view.update_in(cx, |this, window, cx| this.open_settings(window, cx));
        cx.run_until_parked();

        let settings = view.read_with(cx, |this, _| {
            this.settings_panel.clone().expect("settings panel open")
        });
        host.terminal_cwd = Some("/srv/app".into());
        cx.update(|_, cx| {
            settings.update(cx, |_, cx| {
                cx.emit(SettingsViewEvent::HostSaved(Box::new(host.clone())))
            });
        });
        cx.run_until_parked();

        assert_eq!(
            view.read_with(cx, |this, _| this
                .vault
                .hosts()
                .iter()
                .find(|h| h.id == host.id)
                .and_then(|h| h.terminal_cwd.clone())),
            Some("/srv/app".into()),
            "the workspace vault must adopt a host saved from the settings panel"
        );
        std::fs::remove_dir_all(dir).ok();
    }

    #[tokio::test]
    async fn errors_surface_as_toasts() {
        use gpui_kit::component::WindowExt as _;

        let _guard = tokio::runtime::Handle::current().enter();
        let mut cx = TestAppContext::single();
        cx.update(gpui_kit::component::init);
        let dir = std::env::temp_dir().join(format!("termicrab-error-{}", Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let vault = Vault::create_at(dir.join("vault.bin"), "pw").unwrap();
        let (view, cx) = open_workspace(&mut cx, vault);

        view.update_in(cx, |this, _, cx| {
            this.notify_error("Could not connect", cx);
        });
        cx.run_until_parked();

        let count = cx.update(|window, cx| window.notifications(cx).len());
        assert_eq!(count, 1, "an error must surface as a notification, got {count}");
        std::fs::remove_dir_all(dir).ok();
    }

    #[tokio::test]
    async fn content_column_fills_the_window_height() {
        let _guard = tokio::runtime::Handle::current().enter();
        let mut cx = TestAppContext::single();
        cx.update(gpui_kit::component::init);
        let dir = std::env::temp_dir().join(format!("termicrab-layout-{}", Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let vault = Vault::create_at(dir.join("vault.bin"), "pw").unwrap();
        let (view, cx) = open_workspace(&mut cx, vault);
        cx.run_until_parked();

        let column = cx
            .debug_bounds("#content-column")
            .expect("content column must be rendered");
        let header = cx
            .debug_bounds("#workspace-header")
            .expect("workspace header must be rendered");
        let strip = cx.debug_bounds("#tab-strip").expect("tab strip must be rendered");

        assert!(
            header.origin.y - column.origin.y <= px(2.),
            "header must sit at the top of the content column, \
             got header={header:?} column={column:?}"
        );
        assert!(
            strip.origin.y >= header.bottom() - px(2.),
            "tab strip must sit below the workspace header, \
             got header={header:?} strip={strip:?}"
        );
        assert!(
            column.size.height > px(200.),
            "content column collapsed instead of filling the window: {column:?}"
        );
        assert!(
            column.origin.y <= px(12.),
            "content column must start inside the window padding, got {column:?}"
        );
        let _ = view;
        std::fs::remove_dir_all(dir).ok();
    }

    #[tokio::test]
    async fn command_palette_floats_and_closes_on_escape() {
        let _guard = tokio::runtime::Handle::current().enter();
        let mut cx = TestAppContext::single();
        cx.update(gpui_kit::component::init);
        let dir = std::env::temp_dir().join(format!("termicrab-palette-{}", Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let vault = Vault::create_at(dir.join("vault.bin"), "pw").unwrap();
        let (view, cx) = open_workspace(&mut cx, vault);

        assert!(cx.debug_bounds("#command-palette").is_none());
        // The palette only hosts macro actions: without a terminal tab it stays closed.
        view.update_in(cx, |this, window, cx| this.open_command_palette(window, cx));
        cx.run_until_parked();
        assert!(
            cx.debug_bounds("#command-palette").is_none(),
            "the palette must not open without a terminal tab"
        );

        view.update(cx, |this, cx| {
            let terminal = cx.new(|cx| TerminalView::new(TerminalEngine::new(80, 24), cx));
            this.tabs.push(AppTab {
                host_id: Uuid::new_v4(),
                title: "test".into(),
                accent_rgb: None,
                kind: TabKind::Terminal(terminal),
            });
            this.active = Some(0);
            cx.notify();
        });
        view.update_in(cx, |this, window, cx| this.open_command_palette(window, cx));
        cx.run_until_parked();

        assert!(
            cx.debug_bounds("#command-palette").is_some(),
            "the palette shortcut must render the floating command palette"
        );
        assert!(
            !cx.update(|window, cx| window.has_active_dialog(cx)),
            "the command palette must float over the workspace, not open a modal dialog"
        );

        cx.simulate_keystrokes("escape");
        cx.run_until_parked();

        assert!(
            cx.debug_bounds("#command-palette").is_none(),
            "Escape must close the command palette"
        );
        std::fs::remove_dir_all(dir).ok();
    }

    #[tokio::test]
    async fn settings_popup_is_centered_and_scrolls() {
        let _guard = tokio::runtime::Handle::current().enter();
        let mut cx = TestAppContext::single();
        cx.update(gpui_kit::component::init);
        let dir = std::env::temp_dir().join(format!("termicrab-settings-{}", Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let vault = Vault::create_at(dir.join("vault.bin"), "pw").unwrap();
        let (view, cx) = open_workspace(&mut cx, vault);

        view.update_in(cx, |this, window, cx| this.open_settings(window, cx));
        cx.run_until_parked();

        let viewport = view.update_in(cx, |_, window, _| window.viewport_size());
        let settings = cx
            .debug_bounds("#settings-view")
            .expect("settings view must be rendered");
        let scroll = cx
            .debug_bounds("#settings-scroll-area")
            .expect("settings scroll area must be rendered");

        assert!(
            settings.size.width <= viewport.width && settings.size.height <= viewport.height,
            "settings popup must fit inside the window, got settings={settings:?} viewport={viewport:?}"
        );
        let center = settings.center();
        let dx = (f32::from(center.x) - f32::from(viewport.width) / 2.).abs();
        let dy = (f32::from(center.y) - f32::from(viewport.height) / 2.).abs();
        assert!(
            dx <= 2. && dy <= 2.,
            "settings popup must be centered in the window, got settings={settings:?} viewport={viewport:?}"
        );
        assert!(
            scroll.size.height > px(200.),
            "settings scroll area collapsed instead of filling the page: {scroll:?}"
        );
        std::fs::remove_dir_all(dir).ok();
    }

    #[tokio::test]
    async fn settings_popup_moves_into_a_tab() {
        let _guard = tokio::runtime::Handle::current().enter();
        let mut cx = TestAppContext::single();
        cx.update(gpui_kit::component::init);
        let dir = std::env::temp_dir().join(format!("termicrab-settings-tab-{}", Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let vault = Vault::create_at(dir.join("vault.bin"), "pw").unwrap();
        let (view, cx) = open_workspace(&mut cx, vault);

        view.update_in(cx, |this, window, cx| this.open_settings(window, cx));
        cx.run_until_parked();
        view.update_in(cx, |this, window, cx| this.open_settings_as_tab(window, cx));
        cx.run_until_parked();
        view.update_in(cx, |this, _, _| {
            assert!(
                this.settings_panel.is_none(),
                "popup must close when settings move into a tab"
            );
            assert!(this.settings_tab_index().is_some());
        });

        // Opening again focuses the existing tab instead of adding another.
        let tab_count = view.update(cx, |this, _| this.tabs.len());
        view.update_in(cx, |this, window, cx| this.open_settings_as_tab(window, cx));
        assert_eq!(view.update(cx, |this, _| this.tabs.len()), tab_count);

        view.update_in(cx, |this, window, cx| {
            let index = this.settings_tab_index().expect("settings tab");
            assert!(this.close_tab(index, cx));
            this.remove_tab(index, window, cx);
            assert!(this.settings_tab_index().is_none());
        });
        std::fs::remove_dir_all(dir).ok();
    }

    #[tokio::test]
    async fn escape_closes_settings() {
        let _guard = tokio::runtime::Handle::current().enter();
        let mut cx = TestAppContext::single();
        cx.update(gpui_kit::component::init);
        let dir = std::env::temp_dir().join(format!("termicrab-settings-esc-{}", Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let vault = Vault::create_at(dir.join("vault.bin"), "pw").unwrap();
        let (view, cx) = open_workspace(&mut cx, vault);

        view.update_in(cx, |this, window, cx| this.open_settings(window, cx));
        cx.run_until_parked();
        assert!(
            cx.debug_bounds("#settings-view").is_some(),
            "settings must be open before Escape"
        );

        cx.simulate_keystrokes("escape");
        cx.run_until_parked();

        assert!(
            cx.debug_bounds("#settings-view").is_none(),
            "Escape must close settings"
        );
        std::fs::remove_dir_all(dir).ok();
    }
}
