//! Main application shell: host list, tabs, sessions and connection prompts.

use std::{
    collections::{HashMap, HashSet},
    rc::Rc,
    sync::Arc,
    time::{Duration, Instant},
};

use gpui_kit::assets::IconName as AssetIconName;
use gpui_kit::gpui::prelude::*;use gpui_kit::gpui::{
    App, Context, Entity, EntityId, EventEmitter, FocusHandle, Focusable, Hsla, InteractiveElement, KeyBinding,
    ObjectFit, Render, SharedString, StyledImage, Window, div, img, px, relative,
    Image, ImageFormat, Rgba,
};
use gpui_kit::component::button::{Button, ButtonVariant, ButtonVariants};
use gpui_kit::component::dock::{
    DockArea, DockPlacement, DockSkin, PaneRef, PanelId, PanelStyle, panel_handle,
};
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
        FileMeta, HostKeyChanged, HostStats, KeyPrompt, Pty, SftpClient, SshSession,
    },
    terminal::TerminalEngine,
    theme,
    update::UpdateInfo,
    vault::{RecentFile, Vault},
};

use super::{
    app_panel::{AppPanel, AppPanelView, PanelRemoved, TabRequest},
    command_palette::{
        CommandPalette, CommandPaletteEntry, CommandPaletteEvent, PaletteAction,
    },
    host_dialog::{HostDialog, HostDialogEvent, HostDialogMode},
    file_popup::{PopupBody, popup_body_for},
    macro_runner,
    settings_view::{SettingsView, SettingsViewEvent},
    sftp_view::{SftpEvent, SftpView, format_size},
    sidebar::{HostStatus, RecentEntry, SidebarEvent, SidebarView},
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

/// A file read for a history entry, waiting for the next frame to become a tab.
struct PendingFileOpen {
    host_id: Uuid,
    client: SftpClient,
    entry: FileMeta,
}

/// Events the workspace raises to the root view.
pub enum WorkspaceEvent {
    /// The user asked to log out: drop the workspace and show the lock screen.
    LockRequested,
}

impl EventEmitter<WorkspaceEvent> for WorkspaceView {}

pub struct WorkspaceView {
    vault: Vault,
    sessions: HashMap<Uuid, Arc<SshSession>>,
    /// The dock holding every open tab as a panel; it owns ordering, splits,
    /// drag/drop and focus.
    dock: Entity<DockArea>,
    /// Open panels in creation order, for host lookups and reconnect specs.
    panels: Vec<Entity<AppPanel>>,
    sidebar: Entity<SidebarView>,
    notice_tx: mpsc::UnboundedSender<KeyPrompt>,
    /// Host-key prompts are queued so a second request cannot overwrite an
    /// unanswered first one. The id addresses one entry from its buttons.
    pending_prompt: Vec<(u64, KeyPrompt)>,
    /// Changed-key warnings. Same overlay as prompts, but only a dismiss button.
    pending_warnings: Vec<(u64, String)>,
    next_prompt_id: u64,
    pending_sftp: Vec<PendingSftp>,
    pending_file_opens: Vec<PendingFileOpen>,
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
    settings_panel: Option<Entity<SettingsView>>,
    /// Where the add-host dialog should insert the new host, if it was opened
    /// from a gap in the sidebar host list.
    pending_host_insert: Option<usize>,
    command_palette: Option<Entity<CommandPalette>>,
    /// Panel focused when the palette opened, restored when it closes.
    palette_return_panel: Option<PanelId>,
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
        let (dock, dock_skin) = DockSkin::dock_area("workspace", None, window, cx);
        dock_skin.set_close_button_visible(true, cx);
        dock_skin.set_panel_style(PanelStyle::TabBar, cx);
        let mut this = Self {
            vault,
            sessions: HashMap::new(),
            dock,
            panels: Vec::new(),
            sidebar,
            notice_tx,
            pending_prompt: Vec::new(),
            pending_warnings: Vec::new(),
            next_prompt_id: 0,
            pending_sftp: Vec::new(),
            pending_file_opens: Vec::new(),
            disconnected: Vec::new(),
            suppress_auto_reconnect: Vec::new(),
            reconnect_attempts: HashMap::new(),
            pending_notices: Vec::new(),
            shell_focus,
            settings_panel: None,
            pending_host_insert: None,
            command_palette: None,
            palette_return_panel: None,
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
        this.watch_connections(window, cx);
        this.watch_host_stats(cx);
        this.watch_host_ping(cx);
        this.sync_sidebar_statuses(cx);

        // Own the focus as soon as the workspace exists. Without a focused node
        // gpui dispatches keys only to the window root, so the shell bindings
        // (registered on the workspace root element) never see them until the
        // user clicks somewhere.
        let shell_focus = this.shell_focus.clone();
        cx.defer_in(window, move |_, window, cx| shell_focus.focus(window, cx));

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
                        this.open_host_terminal(host.clone(), window, cx);
                    }
                }
                SidebarEvent::OpenSftp(host) => {
                    if this.dismiss_settings_panel(cx) {
                        this.open_host_sftp(host.clone(), window, cx);
                    }
                }
                SidebarEvent::Reorder(order) => {
                    if let Err(err) = this.vault.reorder_hosts(order) {
                        this.notify_error(format!("Could not reorder hosts: {err}"), cx);
                    } else {
                        this.refresh_hosts(cx);
                    }
                }
                SidebarEvent::OpenRecent { host_id, path } => {
                    if this.dismiss_settings_panel(cx) {
                        this.open_recent_file(*host_id, path.clone(), window, cx);
                    }
                }
                SidebarEvent::ClearRecent => {
                    if let Err(err) = this.vault.clear_recent_files() {
                        this.notify_error(format!("Could not clear history: {err}"), cx);
                    } else {
                        this.refresh_recent_files(cx);
                    }
                }
                SidebarEvent::Logout => {
                    if this.dismiss_settings_panel(cx) {
                        this.confirm_logout(window, cx);
                    }
                }
            }
        })
        .detach();
        this
    }

    /// Cycle tabs inside the focused pane (or the last pane when focus is
    /// elsewhere), wrapping around.
    fn select_relative_panel(&mut self, delta: isize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(current) = self
            .focused_panel_id(window, cx)
            .or_else(|| self.first_active_panel(cx))
        else {
            return;
        };
        let Some(next) = self.neighbor_panel_id(current, delta, cx) else {
            return;
        };
        self.focus_panel(next, window, cx);
        self.sync_sidebar_active_host(cx);
    }

    /// The next/previous tab in the same tab group as `current`, wrapping
    /// around. Relative to `current`, not to the group's active tab.
    fn neighbor_panel_id(&self, current: PanelId, delta: isize, cx: &App) -> Option<PanelId> {
        let tree = self.dock.read(cx).layout(DockPlacement::Center)?;
        let group = tree.find_node(tree.find_panel_node(current)?)?;
        let PaneRef::Tabs { panels, .. } = group.kind() else {
            return None;
        };
        let len = panels.len() as isize;
        let current_ix = panels.iter().position(|panel| *panel == current)? as isize;
        let next = (current_ix + delta).rem_euclid(len) as usize;
        panels.get(next).copied()
    }

    /// Select `panel_id` in the dock and move keyboard focus into its content.
    ///
    /// `DockArea::select_panel` only changes the layout's active tab; focus is
    /// reconciled a frame later, so nudge it like `open_panel` does.
    fn focus_panel(&self, panel_id: PanelId, window: &mut Window, cx: &mut Context<Self>) {
        let Some(panel) = self
            .panels
            .iter()
            .find(|panel| PanelId::from(panel.entity_id()) == panel_id)
        else {
            return;
        };
        let focus = panel.read(cx).focus_handle(cx);
        self.dock
            .update(cx, |dock, cx| dock.select_panel(panel_id, window, cx));
        cx.defer_in(window, move |_, window, cx| focus.focus(window, cx));
    }

    /// The panel whose content currently holds focus, if any.
    fn focused_panel(&self, window: &Window, cx: &App) -> Option<Entity<AppPanel>> {
        self.panels
            .iter()
            .find(|panel| panel.read(cx).focus_handle(cx).is_focused(window))
            .cloned()
    }

    fn focused_panel_id(&self, window: &Window, cx: &App) -> Option<PanelId> {
        self.focused_panel(window, cx)
            .map(|panel| PanelId::from(panel.entity_id()))
    }

    /// Active tab of the first tab group, used when nothing is focused yet.
    fn first_active_panel(&self, cx: &App) -> Option<PanelId> {
        let tree = self.dock.read(cx).layout(DockPlacement::Center)?;
        let mut first = None;
        tree.root().walk(&mut |node| {
            if first.is_some() {
                return;
            }
            if let PaneRef::Tabs { panels, active_ix } = node.kind() {
                first = panels.get(active_ix).copied();
            }
        });
        first
    }

    /// Host of the focused panel, falling back to the most recently opened one.
    fn active_host_id(&self, window: &Window, cx: &App) -> Option<Uuid> {
        self.focused_panel(window, cx)
            .or_else(|| self.panels.last().cloned())
            .map(|panel| panel.read(cx).host_id())
    }

    fn panel_for_view(&self, view_id: EntityId, cx: &App) -> Option<Entity<AppPanel>> {
        self.panels
            .iter()
            .find(|panel| panel.read(cx).view_entity_id() == view_id)
            .cloned()
    }

    fn wire_terminal_tab(
        &self,
        view: Entity<TerminalView>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        cx.subscribe_in(&view, window, move |this, view, event, window, cx| {
            if !matches!(event, TerminalEvent::PtyClosed) {
                return;
            }
            let Some(panel) = this.panel_for_view(view.entity_id(), cx) else {
                return;
            };
            let host_id = panel.read(cx).host_id();
            let session_open = this
                .sessions
                .get(&host_id)
                .is_some_and(|session| !session.handle.is_closed());
            if !session_open {
                return;
            }
            let panel_id = PanelId::from(panel.entity_id());
            this.close_panel(panel_id, window, cx);
        })
        .detach();
    }

    /// Close the focused panel (or the first active one) from the app side.
    ///
    /// The dock's own `ClosePanel` refuses to close a group's last visible
    /// panel, so ctrl-w goes through this instead.
    fn close_active_panel(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(panel_id) = self
            .focused_panel_id(window, cx)
            .or_else(|| self.first_active_panel(cx))
        else {
            return;
        };
        self.close_panel(panel_id, window, cx);
    }

    /// Close a panel from the app side: release its resources, drop the record,
    /// then let the dock remove it.
    fn close_panel(
        &mut self,
        panel_id: PanelId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(index) = self
            .panels
            .iter()
            .position(|panel| PanelId::from(panel.entity_id()) == panel_id)
        else {
            return false;
        };
        let panel = self.panels.remove(index);
        if !panel.update(cx, |panel, cx| panel.release(cx)) {
            self.panels.insert(index, panel);
            return false;
        }
        self.dock
            .update(cx, |dock, cx| dock.remove_panel(panel, window, cx));
        self.sync_sidebar_active_host(cx);
        cx.notify();
        true
    }

    /// A panel the dock closed on its own (tab close button, context menu,
    /// drag away). Runs deferred, after the dock's update; the panel is still
    /// borrowed then, so only its record is dropped here.
    fn on_dock_removed(&mut self, panel_id: PanelId, cx: &mut Context<Self>) {
        let Some(index) = self
            .panels
            .iter()
            .position(|panel| PanelId::from(panel.entity_id()) == panel_id)
        else {
            return;
        };
        self.panels.remove(index);
        self.sync_sidebar_active_host(cx);
        cx.notify();
    }

    /// Wrap a tab view in a dock panel and open it in the center area.
    fn open_panel(
        &mut self,
        view: AppPanelView,
        host_id: Uuid,
        request: TabRequest,
        title: impl Into<SharedString>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> PanelId {
        let title = title.into();
        let accent_rgb = self.host_accent_rgb(host_id);
        let workspace = cx.weak_entity();
        let on_removed: PanelRemoved = Rc::new(move |panel_id, cx| {
            if let Some(workspace) = workspace.upgrade() {
                workspace.update(cx, |workspace, cx| workspace.on_dock_removed(panel_id, cx));
            }
        });
        let panel = cx.new(|cx| {
            AppPanel::new(host_id, request, title, accent_rgb, view, Some(on_removed), cx)
        });
        let panel_id = PanelId::from(panel.entity_id());
        let focus = panel.read(cx).focus_handle(cx);
        self.panels.push(panel.clone());
        let handle = panel_handle(panel);
        self.dock.update(cx, |dock, cx| {
            dock.add_panel_view(handle, DockPlacement::Center, None, window, cx);
        });
        // The dock activates the tab, but activation is reconciled a frame
        // later; focus the new content now so shortcuts land in it.
        cx.defer_in(window, move |_, window, cx| focus.focus(window, cx));
        self.sync_sidebar_active_host(cx);
        cx.notify();
        panel_id
    }

    fn open_json_tab(
        &mut self,
        action: &OpenJsonPreview,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(host_id) = self.active_host_id(window, cx) else {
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
        self.open_panel(
            AppPanelView::Json(view),
            host_id,
            TabRequest::File,
            title,
            window,
            cx,
        );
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

    fn refresh_hosts(&mut self, cx: &mut Context<Self>) {
        let hosts = self.vault.hosts().to_vec();
        self.sidebar.update(cx, |sidebar, cx| sidebar.set_hosts(hosts, cx));
        self.refresh_recent_files(cx);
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
        // Without a window this is the best available approximation; open and
        // close paths update it right after the dock change.
        let active = self.panels.last().map(|panel| panel.read(cx).host_id());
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

    /// Terminal used for macro actions: the focused terminal when there is
    /// one, otherwise the first terminal panel (host macros follow it).
    fn macro_target_tab(
        &self,
        window: &Window,
        cx: &App,
    ) -> Option<(Uuid, Entity<TerminalView>)> {
        let terminal_of = |panel: &Entity<AppPanel>| match panel.read(cx).view() {
            AppPanelView::Terminal(view) => Some((panel.read(cx).host_id(), view.clone())),
            _ => None,
        };
        self.focused_panel(window, cx)
            .as_ref()
            .and_then(terminal_of)
            .or_else(|| self.panels.iter().find_map(terminal_of))
    }

    fn run_macro_enabled(&self, window: &Window, cx: &App) -> bool {
        let Some((host_id, _)) = self.macro_target_tab(window, cx) else {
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

    fn build_palette_actions(&self, window: &Window, cx: &App) -> Vec<PaletteAction> {
        let settings = Settings::load();
        let mut actions = Vec::new();
        // Only offer the macro action when it can actually run; a greyed-out
        // row is noise.
        if self.run_macro_enabled(window, cx) && settings.palette_action_enabled("run-macro") {
            actions.push(PaletteAction {
                id: "run-macro",
                label: "Run macro",
                icon: Some(AssetIconName::Play),
                enabled: true,
            });
        }
        actions.extend([
            PaletteAction {
                id: "open-terminal",
                label: "Open terminal",
                icon: Some(AssetIconName::SquareTerminal),
                enabled: self.vault.hosts().iter().any(|host| host.terminal_enabled),
            },
            PaletteAction {
                id: "open-sftp",
                label: "Open SFTP",
                icon: Some(AssetIconName::Folder),
                enabled: self.vault.hosts().iter().any(|host| host.sftp_enabled),
            },
            PaletteAction {
                id: "logout",
                label: "Log out",
                icon: Some(AssetIconName::LogOut),
                enabled: true,
            },
        ]);
        actions
    }

    /// Macros that apply to the host owning the active terminal.
    fn macro_palette_entries(
        &self,
        window: &Window,
        cx: &App,
    ) -> Vec<CommandPaletteEntry> {
        let Some((host_id, _)) = self.macro_target_tab(window, cx) else {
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

    /// Recent files as launcher rows, newest first.
    fn history_palette_entries(&self) -> Vec<CommandPaletteEntry> {
        self.vault
            .recent_files()
            .iter()
            .map(|recent| CommandPaletteEntry {
                id: format!("recent:{}:{}", recent.host_id, recent.path),
                label: recent.name.clone(),
                icon: Some(AssetIconName::FileText),
                detail: Some(
                    self.vault
                        .hosts()
                        .iter()
                        .find(|host| host.id == recent.host_id)
                        .map(|host| host.name.clone())
                        .unwrap_or_else(|| "Host".to_string()),
                ),
                enabled: true,
            })
            .collect()
    }

    /// Hosts for the terminal or SFTP picker.
    fn host_palette_entries(&self, sftp: bool) -> Vec<CommandPaletteEntry> {
        self.vault
            .hosts()
            .iter()
            .filter(|host| {
                if sftp {
                    host.sftp_enabled
                } else {
                    host.terminal_enabled
                }
            })
            .map(|host| CommandPaletteEntry {
                id: format!(
                    "host-{}:{}",
                    if sftp { "sftp" } else { "terminal" },
                    host.id
                ),
                label: host.name.clone(),
                icon: Some(if sftp {
                    AssetIconName::Folder
                } else {
                    AssetIconName::SquareTerminal
                }),
                detail: Some(format!("{}@{}:{}", host.username, host.address, host.port)),
                enabled: true,
            })
            .collect()
    }

    fn open_command_palette(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(existing) = &self.command_palette {
            let existing = existing.clone();
            cx.defer_in(window, move |_, window, cx| {
                existing.update(cx, |palette, cx| palette.focus_query(window, cx));
            });
            return;
        }
        self.palette_return_panel = self.focused_panel_id(window, cx);
        let history = self.history_palette_entries();
        let commands: Vec<CommandPaletteEntry> = self
            .build_palette_actions(window, cx)
            .into_iter()
            .map(PaletteAction::to_entry)
            .collect();
        let palette =
            cx.new(|cx| CommandPalette::new("Commands", history, commands, window, cx));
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
                        let Some((_, _)) = this.macro_target_tab(window, cx) else {
                            this.command_palette = None;
                            this.focus_after_palette(window, cx);
                            cx.notify();
                            return;
                        };
                        let macro_entries = this.macro_palette_entries(window, cx);
                        palette_handle.update(cx, |palette, cx| {
                            palette.configure("Run macro", macro_entries, window, cx);
                        });
                        return;
                    }
                    if id == "logout" {
                        this.command_palette = None;
                        this.focus_after_palette(window, cx);
                        this.confirm_logout(window, cx);
                        cx.notify();
                        return;
                    }
                    if id == "open-terminal" || id == "open-sftp" {
                        let sftp = id == "open-sftp";
                        let entries = this.host_palette_entries(sftp);
                        let title = if sftp { "Open SFTP" } else { "Open terminal" };
                        palette_handle.update(cx, |palette, cx| {
                            palette.configure(title, entries, window, cx);
                        });
                        return;
                    }
                    if let Some(raw_id) = id.strip_prefix("host-") {
                        let Some((kind, raw_uuid)) = raw_id.split_once(':') else {
                            return;
                        };
                        let Ok(host_id) = Uuid::parse_str(raw_uuid) else {
                            return;
                        };
                        let Some(host) = this
                            .vault
                            .hosts()
                            .iter()
                            .find(|host| host.id == host_id)
                            .cloned()
                        else {
                            return;
                        };
                        let sftp = kind == "sftp";
                        this.command_palette = None;
                        let can_open = this.dismiss_settings_panel(cx);
                        this.focus_after_palette(window, cx);
                        cx.notify();
                        if can_open {
                            if sftp {
                                this.open_host_sftp(host, window, cx);
                            } else {
                                this.open_host_terminal(host, window, cx);
                            }
                        }
                        return;
                    }
                    if let Some(raw_id) = id.strip_prefix("recent:") {
                        let Some((raw_host, path)) = raw_id.split_once(':') else {
                            return;
                        };
                        let Ok(host_id) = Uuid::parse_str(raw_host) else {
                            return;
                        };
                        this.command_palette = None;
                        let can_open = this.dismiss_settings_panel(cx);
                        this.focus_after_palette(window, cx);
                        cx.notify();
                        if can_open {
                            this.open_recent_file(host_id, path.to_string(), window, cx);
                        }
                        return;
                    }
                    if let Some(raw_id) = id.strip_prefix("macro:") {
                        let Ok(macro_id) = Uuid::parse_str(raw_id) else {
                            return;
                        };
                        let Some((host_id, terminal)) = this.macro_target_tab(window, cx) else {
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
        let target = self
            .palette_return_panel
            .take()
            .filter(|panel_id| {
                self.panels
                    .iter()
                    .any(|panel| PanelId::from(panel.entity_id()) == *panel_id)
            })
            .or_else(|| self.first_active_panel(cx));
        if let Some(panel_id) = target {
            self.focus_panel(panel_id, window, cx);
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
        if let Some(panel_id) = self.settings_panel_id(cx) {
            self.focus_panel(panel_id, window, cx);
            self.sync_sidebar_active_host(cx);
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
                } else if let Some(panel_id) = this.settings_panel_id(cx) {
                    this.close_panel(panel_id, window, cx);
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

    fn settings_panel_id(&self, cx: &App) -> Option<PanelId> {
        self.panels.iter().find_map(|panel| {
            matches!(panel.read(cx).view(), AppPanelView::Settings(_))
                .then(|| PanelId::from(panel.entity_id()))
        })
    }

    /// Move the settings popup into a workspace tab, or focus the settings tab
    /// that is already open. The same view entity is reused, so its pending
    /// edits and subscriptions carry over.
    fn open_settings_as_tab(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(panel_id) = self.settings_panel_id(cx) {
            if !self.dismiss_settings_panel(cx) {
                return;
            }
            self.focus_panel(panel_id, window, cx);
            self.sync_sidebar_active_host(cx);
            return;
        }
        let Some(settings) = self.settings_panel.take() else {
            return;
        };
        settings.update(cx, |view, _| view.set_compact(false));
        let host_id = self.active_host_id(window, cx).unwrap_or_default();
        self.open_panel(
            AppPanelView::Settings(settings),
            host_id,
            TabRequest::Settings,
            "Settings",
            window,
            cx,
        );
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
        let terminal_close = terminal.downgrade();
        let workspace = cx.entity().downgrade();
        window.open_alert_dialog(cx, move |alert, _, _| {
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
                .on_close({
                    let terminal_close = terminal_close.clone();
                    move |_, window, cx| {
                        // The dialog keeps focus while it is open; hand it back
                        // to the terminal once it closes (Run or Cancel).
                        if let Some(terminal) = terminal_close.upgrade() {
                            terminal.read(cx).pane_focus().focus(window, cx);
                        }
                    }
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

    fn confirm_logout(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let this = cx.entity().downgrade();
        window.open_alert_dialog(cx, move |alert, _, _| {
            let this = this.clone();
            alert
                .title("Log out?")
                .description("All open tabs and SSH sessions will be closed.")
                .ok_text("Log out")
                .ok_variant(ButtonVariant::Danger)
                .cancel_text("Cancel")
                .on_ok(move |_, _, cx| {
                    this.update(cx, |_, cx| cx.emit(WorkspaceEvent::LockRequested))
                        .ok();
                    true
                })
        });
    }

    /// Poll the live sessions so a dropped SSH connection actually surfaces a
    /// toast with a reconnect action instead of going unnoticed.
    fn watch_connections(&self, window: &mut Window, cx: &mut Context<Self>) {
        cx.spawn_in(window, async move |this, cx| loop {
            tokio::time::sleep(std::time::Duration::from_secs(2)).await;
            let updated = this.update_in(cx, |this, window, cx| {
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
                        this.on_session_lost(host_id, window, cx);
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

    fn on_session_lost(&mut self, host_id: Uuid, window: &mut Window, cx: &mut Context<Self>) {
        self.mark_disconnected(host_id);
        self.push_disconnect_toast(host_id, cx);
        self.schedule_auto_reconnect(host_id, window, cx);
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
                                let this_handle = this_handle.clone();
                                window.defer(cx, move |window, cx| {
                                    let updated = this_handle.update(cx, |this, cx| {
                                        this.reconnect_attempts.remove(&id);
                                        let open = this
                                            .panels
                                            .iter()
                                            .any(|panel| panel.read(cx).host_id() == id);
                                        if open {
                                            this.reconnect_host(id, window, cx);
                                        } else if let Some(host) = this
                                            .vault
                                            .hosts()
                                            .iter()
                                            .find(|host| host.id == id)
                                            .cloned()
                                        {
                                            this.open_host_terminal(host, window, cx);
                                        }
                                    });
                                    if updated.is_err() {
                                        log::warn!("reconnect click: workspace is gone");
                                    }
                                });
                            })
                    }
                }),
        );
        cx.notify();
    }

    fn schedule_auto_reconnect(
        &mut self,
        host_id: Uuid,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        const MAX_ATTEMPTS: u32 = 5;
        let attempt = self.reconnect_attempts.entry(host_id).or_insert(0);
        if *attempt >= MAX_ATTEMPTS {
            return;
        }
        *attempt += 1;
        let delay_secs = 2u64.saturating_pow((*attempt - 1).min(4));
        cx.spawn_in(window, async move |this, cx| {
            tokio::time::sleep(std::time::Duration::from_secs(delay_secs)).await;
            let updated = this.update_in(cx, |this, window, cx| {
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
                this.reconnect_host(host_id, window, cx);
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

    pub fn open_host_terminal(
        &mut self,
        host: Host,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let sessions = self.sessions.clone();
        let notice = self.notice_tx.clone();
        let terminal_cwd = host.terminal_cwd.clone();
        if let Some(session) = self.session_for(&host) {
            self.push_terminal_tab(&host, session, window, cx);
            return;
        }
        self.connecting.insert(host.id);
        self.sync_sidebar_statuses(cx);
        cx.spawn_in(window, async move |this, cx| {
            let session = match Self::connect_session_static(&host, sessions, notice).await {
                Ok(session) => session,
                Err(err) => {
                    let _ = this.update_in(cx, |this, _window, cx| {
                        this.report_connect_failure(host.id, &host.name, err, cx);
                    });
                    return;
                }
            };
            let pty = match Pty::open(session.handle.as_ref(), 80, 24).await {
                Ok(pty) => pty,
                Err(err) => {
                    let _ = this.update_in(cx, |this, _window, cx| {
                        this.sessions.remove(&host.id);
                        this.mark_disconnected(host.id);
                        this.notify_error(format!("{}: {}", host.name, err), cx);
                    });
                    return;
                }
            };
            let _ = this.update_in(cx, |this, window, cx| {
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
                this.wire_terminal_tab(view.clone(), window, cx);
                this.open_panel(
                    AppPanelView::Terminal(view),
                    host.id,
                    TabRequest::Terminal,
                    host.name.clone(),
                    window,
                    cx,
                );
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

    fn push_terminal_tab(
        &mut self,
        host: &Host,
        session: Arc<SshSession>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let handle = session.handle.clone();
        let name = host.name.clone();
        let id = host.id;
        let terminal_cwd = host.terminal_cwd.clone();
        cx.spawn_in(window, async move |this, cx| {
            let pty = match Pty::open(handle.as_ref(), 80, 24).await {
                Ok(pty) => pty,
                Err(err) => {
                    let _ = this.update_in(cx, |this, _window, cx| {
                        this.sessions.remove(&id);
                        this.mark_disconnected(id);
                        this.notify_error(format!("{name}: {err}"), cx);
                    });
                    return;
                }
            };
            let _ = this.update_in(cx, |this, window, cx| {
                let view = cx.new(|cx| TerminalView::new(TerminalEngine::new(80, 24), cx));
                view.update(cx, |view, cx| {
                    view.attach_pty(pty, cx);
                    if let Some(dir) = terminal_cwd.as_deref() {
                        view.write_to_pty(Self::cd_command(dir), cx);
                    }
                });
                this.wire_terminal_tab(view.clone(), window, cx);
                this.open_panel(
                    AppPanelView::Terminal(view),
                    id,
                    TabRequest::Terminal,
                    name,
                    window,
                    cx,
                );
            });
        })
        .detach();
    }

    pub fn open_host_sftp(&mut self, host: Host, window: &mut Window, cx: &mut Context<Self>) {
        let path = host.sftp_cwd.clone().unwrap_or_else(|| ".".to_string());
        self.open_host_sftp_at(host, path, window, cx);
    }

    /// What to reopen for a panel after a reconnect: terminals always, SFTP
    /// tabs at their current directory, file previews and settings never.
    fn reconnect_spec(request: &TabRequest, sftp_path: Option<String>) -> Option<TabRequest> {
        match request {
            TabRequest::Terminal => Some(TabRequest::Terminal),
            TabRequest::Sftp(_) => sftp_path.map(TabRequest::Sftp),
            TabRequest::File | TabRequest::Settings => None,
        }
    }

    pub fn reconnect_host(
        &mut self,
        host_id: Uuid,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(host) = self.vault.hosts().iter().find(|h| h.id == host_id).cloned() else {
            return;
        };
        log::debug!("reconnecting host {} ({})", host.name, host_id);
        // Preserve each SFTP panel's current directory before tearing it down.
        let specs: Vec<TabRequest> = self
            .panels
            .iter()
            .filter(|panel| panel.read(cx).host_id() == host_id)
            .filter_map(|panel| {
                let panel = panel.read(cx);
                Self::reconnect_spec(panel.request(), panel.sftp_path(cx))
            })
            .collect();
        self.sessions.remove(&host_id);
        let panel_ids: Vec<PanelId> = self
            .panels
            .iter()
            .filter(|panel| panel.read(cx).host_id() == host_id)
            .map(|panel| PanelId::from(panel.entity_id()))
            .collect();
        for panel_id in panel_ids {
            self.close_panel(panel_id, window, cx);
        }
        self.pending_sftp.retain(|pending| pending.host_id != host_id);
        self.disconnected.retain(|id| *id != host_id);
        for spec in specs {
            match spec {
                TabRequest::Terminal => self.open_host_terminal(host.clone(), window, cx),
                TabRequest::Sftp(path) => self.open_host_sftp_at(host.clone(), path, window, cx),
                TabRequest::File | TabRequest::Settings => {}
            }
        }
    }

    fn open_host_sftp_at(
        &mut self,
        host: Host,
        path: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let name = host.name.clone();
        let host_id = host.id;
        let sessions = self.sessions.clone();
        let notice = self.notice_tx.clone();
        self.connecting.insert(host_id);
        self.sync_sidebar_statuses(cx);
        cx.spawn_in(window, async move |this, cx| {
            let session = match Self::connect_session_static(&host, sessions, notice).await {
                Ok(session) => session,
                Err(err) => {
                    let _ = this.update_in(cx, |this, _window, cx| {
                        this.report_connect_failure(host_id, &name, err, cx);
                    });
                    return;
                }
            };
            let client = match SftpClient::open(session.handle.clone()).await {
                Ok(client) => client,
                Err(err) => {
                    let _ = this.update_in(cx, |this, _window, cx| {
                        this.connecting.remove(&host_id);
                        this.mark_disconnected(host_id);
                        this.notify_error(format!("{name}: {err}"), cx);
                    });
                    return;
                }
            };
            let _ = this.update_in(cx, |this, _window, cx| {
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
                SftpEvent::OpenFileInTab { name, path, editor } => {
                    this.open_panel(
                        AppPanelView::File(editor.clone()),
                        host_id,
                        TabRequest::File,
                        file_tab_title(name, editor, cx),
                        window,
                        cx,
                    );
                    this.record_recent_file(host_id, path.clone(), name.clone(), cx);
                }
                SftpEvent::OpenJsonInTab { title, source } => {
                    this.push_json_tab(host_id, title.clone(), source.clone(), window, cx);
                }
                SftpEvent::PreviewOpened { name, path } => {
                    this.record_recent_file(host_id, path.clone(), name.clone(), cx);
                }
            }
        })
        .detach();
        self.open_panel(
            AppPanelView::Sftp(view),
            host_id,
            TabRequest::Sftp(path),
            host_title,
            window,
            cx,
        );
    }

    fn refresh_recent_files(&mut self, cx: &mut Context<Self>) {
        let entries: Vec<RecentEntry> = self
            .vault
            .recent_files()
            .iter()
            .map(|recent| RecentEntry {
                host_id: recent.host_id,
                host_name: self
                    .vault
                    .hosts()
                    .iter()
                    .find(|host| host.id == recent.host_id)
                    .map(|host| host.name.clone())
                    .unwrap_or_else(|| "Host".to_string()),
                path: recent.path.clone(),
                name: recent.name.clone(),
                opened_at: recent.opened_at,
            })
            .collect();
        self.sidebar.update(cx, |sidebar, cx| sidebar.set_recent_files(entries, cx));
    }

    fn record_recent_file(
        &mut self,
        host_id: Uuid,
        path: String,
        name: String,
        cx: &mut Context<Self>,
    ) {
        let opened_at = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|elapsed| elapsed.as_secs())
            .unwrap_or_default();
        let entry = RecentFile {
            host_id,
            path,
            name,
            opened_at,
        };
        if let Err(err) = self.vault.record_recent_file(entry) {
            self.notify_error(format!("Could not save history: {err}"), cx);
        } else {
            self.refresh_recent_files(cx);
        }
    }

    /// Reopen a file from the history list as a tab, skipping the SFTP browser.
    fn open_recent_file(
        &mut self,
        host_id: Uuid,
        path: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(host) = self
            .vault
            .hosts()
            .iter()
            .find(|host| host.id == host_id)
            .cloned()
        else {
            self.notify_error("Host no longer exists", cx);
            return;
        };
        let name = host.name.clone();
        let sessions = self.sessions.clone();
        let notice = self.notice_tx.clone();
        self.connecting.insert(host_id);
        self.sync_sidebar_statuses(cx);
        cx.spawn_in(window, async move |this, cx| {
            let session = match Self::connect_session_static(&host, sessions, notice).await {
                Ok(session) => session,
                Err(err) => {
                    let _ = this.update_in(cx, |this, _window, cx| {
                        this.report_connect_failure(host_id, &name, err, cx);
                    });
                    return;
                }
            };
            let client = match SftpClient::open(session.handle.clone()).await {
                Ok(client) => client,
                Err(err) => {
                    let _ = this.update_in(cx, |this, _window, cx| {
                        this.connecting.remove(&host_id);
                        this.mark_disconnected(host_id);
                        this.notify_error(format!("{name}: {err}"), cx);
                    });
                    return;
                }
            };
            let entry = match client.metadata(&path).await {
                Ok(entry) => entry,
                Err(err) => {
                    let _ = this.update_in(cx, |this, _window, cx| {
                        this.connecting.remove(&host_id);
                        this.notify_error(format!("{name}: {err}"), cx);
                    });
                    return;
                }
            };
            let _ = this.update_in(cx, |this, _window, cx| {
                this.connecting.remove(&host_id);
                this.sessions.insert(host_id, session);
                this.disconnected.retain(|id| *id != host_id);
                this.reconnect_attempts.remove(&host_id);
                this.suppress_auto_reconnect.retain(|id| *id != host_id);
                this.pending_file_opens.push(PendingFileOpen {
                    host_id,
                    client,
                    entry,
                });
                cx.notify();
            });
        })
        .detach();
    }

    fn install_file_tab(
        &mut self,
        pending: PendingFileOpen,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let PendingFileOpen {
            host_id,
            client,
            entry,
        } = pending;
        let read_only = self
            .vault
            .hosts()
            .iter()
            .find(|host| host.id == host_id)
            .is_some_and(|host| host.read_only);
        match popup_body_for(entry.clone(), client, read_only, window, cx) {
            PopupBody::Text(editor) => {
                let title = file_tab_title(&entry.name, &editor, cx);
                self.open_panel(
                    AppPanelView::File(editor),
                    host_id,
                    TabRequest::File,
                    title,
                    window,
                    cx,
                );
                self.record_recent_file(host_id, entry.path, entry.name, cx);
            }
            PopupBody::Json(view) => {
                self.open_panel(
                    AppPanelView::Json(view),
                    host_id,
                    TabRequest::File,
                    entry.name.clone(),
                    window,
                    cx,
                );
                self.record_recent_file(host_id, entry.path, entry.name, cx);
            }
            PopupBody::Binary => {
                self.notify_error(format!("{}: can't preview this file", entry.name), cx);
            }
        }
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
        if !self.pending_sftp.is_empty() {
            let pending = std::mem::take(&mut self.pending_sftp);
            cx.defer_in(window, move |this, window, cx| {
                for pending in pending {
                    this.install_sftp(pending, window, cx);
                }
            });
        }
        if !self.pending_file_opens.is_empty() {
            let pending = std::mem::take(&mut self.pending_file_opens);
            cx.defer_in(window, move |this, window, cx| {
                for pending in pending {
                    this.install_file_tab(pending, window, cx);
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
            .active_host_id(window, cx)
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
        let content_column = v_flex()
            .debug_selector(|| "#content-column".to_string())
            .flex_1()
            .min_w_0()
            .h_full()
            .relative()
            .child(header_top)
            .child(if self.panels.is_empty() {
                div().flex_1().min_h_0().child(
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
                        ),
                )
            } else {
                div()
                    .debug_selector(|| "#dock-area".to_string())
                    .flex_1()
                    .min_h_0()
                    .child(self.dock.clone())
            });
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
        // The palette is anchored to the whole window (not the content column)
        // so it stays centered over the app, Zed-style. It is added after the
        // settings overlay so it paints, and receives input, on top of it.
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
            this.close_active_panel(window, cx);
        }))
        .on_action(cx.listener(|this, _: &NextTab, window, cx| {
            this.select_relative_panel(1, window, cx);
        }))
        .on_action(cx.listener(|this, _: &ToggleSidebar, _, cx| {
            this.sidebar_collapsed = !this.sidebar_collapsed;
            cx.notify();
        }))
        .on_action(cx.listener(|this, _: &PrevTab, window, cx| {
            this.select_relative_panel(-1, window, cx);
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
    use gpui_kit::component::Placement;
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

        view.update_in(cx, |this, window, cx| {
            let terminal = cx.new(|cx| TerminalView::new(TerminalEngine::new(80, 24), cx));
            this.open_panel(
                AppPanelView::Terminal(terminal),
                Uuid::new_v4(),
                TabRequest::Terminal,
                "test",
                window,
                cx,
            );
        });
        cx.run_until_parked();

        let column = cx
            .debug_bounds("#content-column")
            .expect("content column must be rendered");
        let header = cx
            .debug_bounds("#workspace-header")
            .expect("workspace header must be rendered");
        let dock = cx
            .debug_bounds("#dock-area")
            .expect("dock area must be rendered once a panel is open");

        assert!(
            header.origin.y - column.origin.y <= px(2.),
            "header must sit at the top of the content column, \
             got header={header:?} column={column:?}"
        );
        assert!(
            dock.origin.y >= header.bottom() - px(2.),
            "dock must sit below the workspace header, \
             got header={header:?} dock={dock:?}"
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
    async fn opening_two_panels_keeps_them_in_one_tab_group() {
        let _guard = tokio::runtime::Handle::current().enter();
        let mut cx = TestAppContext::single();
        cx.update(gpui_kit::component::init);
        let dir = std::env::temp_dir().join(format!("termicrab-dock-tabs-{}", Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let vault = Vault::create_at(dir.join("vault.bin"), "pw").unwrap();
        let (view, cx) = open_workspace(&mut cx, vault);

        view.update_in(cx, |this, window, cx| {
            for _ in 0..2 {
                let terminal = cx.new(|cx| TerminalView::new(TerminalEngine::new(80, 24), cx));
                this.open_panel(
                    AppPanelView::Terminal(terminal),
                    Uuid::new_v4(),
                    TabRequest::Terminal,
                    "test",
                    window,
                    cx,
                );
            }
        });
        cx.run_until_parked();

        view.update(cx, |this, cx| {
            let tree = this
                .dock
                .read(cx)
                .layout(DockPlacement::Center)
                .expect("center layout");
            let mut groups = Vec::new();
            tree.root().walk(&mut |node| {
                if let PaneRef::Tabs { panels, active_ix } = node.kind() {
                    groups.push((panels.len(), active_ix));
                }
            });
            assert_eq!(
                groups,
                vec![(2, 1)],
                "both panels must share one tab group with the newest active"
            );
        });
        std::fs::remove_dir_all(dir).ok();
    }

    #[tokio::test]
    async fn opening_a_panel_focuses_it() {
        let _guard = tokio::runtime::Handle::current().enter();
        let mut cx = TestAppContext::single();
        cx.update(gpui_kit::component::init);
        let dir = std::env::temp_dir().join(format!("termicrab-dock-focus-{}", Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let vault = Vault::create_at(dir.join("vault.bin"), "pw").unwrap();
        let (view, cx) = open_workspace(&mut cx, vault);

        view.update_in(cx, |this, window, cx| {
            let terminal = cx.new(|cx| TerminalView::new(TerminalEngine::new(80, 24), cx));
            this.open_panel(
                AppPanelView::Terminal(terminal),
                Uuid::new_v4(),
                TabRequest::Terminal,
                "test",
                window,
                cx,
            );
        });
        cx.run_until_parked();

        view.update_in(cx, |this, window, cx| {
            assert_eq!(
                this.focused_panel_id(window, cx),
                Some(PanelId::from(this.panels[0].entity_id())),
                "a newly opened panel must take focus"
            );
        });
        std::fs::remove_dir_all(dir).ok();
    }

    #[tokio::test]
    async fn selecting_the_next_tab_moves_focus() {
        let _guard = tokio::runtime::Handle::current().enter();
        let mut cx = TestAppContext::single();
        cx.update(gpui_kit::component::init);
        let dir = std::env::temp_dir().join(format!("termicrab-dock-next-{}", Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let vault = Vault::create_at(dir.join("vault.bin"), "pw").unwrap();
        let (view, cx) = open_workspace(&mut cx, vault);

        view.update_in(cx, |this, window, cx| {
            for _ in 0..2 {
                let terminal = cx.new(|cx| TerminalView::new(TerminalEngine::new(80, 24), cx));
                this.open_panel(
                    AppPanelView::Terminal(terminal),
                    Uuid::new_v4(),
                    TabRequest::Terminal,
                    "test",
                    window,
                    cx,
                );
            }
        });
        cx.run_until_parked();

        view.update_in(cx, |this, window, cx| this.select_relative_panel(1, window, cx));
        cx.run_until_parked();

        view.update_in(cx, |this, window, cx| {
            assert_eq!(
                this.focused_panel_id(window, cx),
                Some(PanelId::from(this.panels[0].entity_id())),
                "switching tabs must move keyboard focus onto the newly active tab"
            );
        });
        std::fs::remove_dir_all(dir).ok();
    }

    #[tokio::test]
    async fn neighbor_panel_id_is_relative_to_the_given_panel() {
        let _guard = tokio::runtime::Handle::current().enter();
        let mut cx = TestAppContext::single();
        cx.update(gpui_kit::component::init);
        let dir = std::env::temp_dir().join(format!("termicrab-dock-neighbor-{}", Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let vault = Vault::create_at(dir.join("vault.bin"), "pw").unwrap();
        let (view, cx) = open_workspace(&mut cx, vault);

        view.update_in(cx, |this, window, cx| {
            for _ in 0..2 {
                let terminal = cx.new(|cx| TerminalView::new(TerminalEngine::new(80, 24), cx));
                this.open_panel(
                    AppPanelView::Terminal(terminal),
                    Uuid::new_v4(),
                    TabRequest::Terminal,
                    "test",
                    window,
                    cx,
                );
            }
        });
        cx.run_until_parked();

        view.update(cx, |this, cx| {
            let first = PanelId::from(this.panels[0].entity_id());
            let second = PanelId::from(this.panels[1].entity_id());
            assert_eq!(
                this.neighbor_panel_id(first, 1, cx),
                Some(second),
                "the next tab after the first is the second, even when another is active"
            );
            assert_eq!(
                this.neighbor_panel_id(first, -1, cx),
                Some(second),
                "previous wraps from the first tab to the last"
            );
            assert_eq!(
                this.neighbor_panel_id(second, 1, cx),
                Some(first),
                "next wraps from the last tab to the first"
            );
        });
        std::fs::remove_dir_all(dir).ok();
    }

    #[tokio::test]
    async fn ctrl_w_closes_the_last_panel() {
        let _guard = tokio::runtime::Handle::current().enter();
        let mut cx = TestAppContext::single();
        cx.update(gpui_kit::component::init);
        let dir = std::env::temp_dir().join(format!("termicrab-dock-ctrl-w-{}", Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let vault = Vault::create_at(dir.join("vault.bin"), "pw").unwrap();
        let (view, cx) = open_workspace(&mut cx, vault);

        view.update_in(cx, |this, window, cx| {
            let terminal = cx.new(|cx| TerminalView::new(TerminalEngine::new(80, 24), cx));
            this.open_panel(
                AppPanelView::Terminal(terminal),
                Uuid::new_v4(),
                TabRequest::Terminal,
                "test",
                window,
                cx,
            );
        });
        cx.run_until_parked();

        view.update_in(cx, |this, window, cx| this.close_active_panel(window, cx));
        cx.run_until_parked();

        assert_eq!(
            view.read_with(cx, |this, _| this.panels.len()),
            0,
            "ctrl-w must close the workspace's last remaining tab"
        );
        std::fs::remove_dir_all(dir).ok();
    }

    #[tokio::test]
    async fn tab_bar_renders_the_panel_title_element() {
        let _guard = tokio::runtime::Handle::current().enter();
        let mut cx = TestAppContext::single();
        cx.update(gpui_kit::component::init);
        let dir = std::env::temp_dir().join(format!("termicrab-dock-title-{}", Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let vault = Vault::create_at(dir.join("vault.bin"), "pw").unwrap();
        let (view, cx) = open_workspace(&mut cx, vault);

        view.update_in(cx, |this, window, cx| {
            let terminal = cx.new(|cx| TerminalView::new(TerminalEngine::new(80, 24), cx));
            this.open_panel(
                AppPanelView::Terminal(terminal),
                Uuid::new_v4(),
                TabRequest::Terminal,
                "test",
                window,
                cx,
            );
        });
        cx.run_until_parked();

        assert!(
            cx.debug_bounds("#app-panel-title").is_some(),
            "the tab bar must draw the panel's title element (icon, accent), not just its name"
        );
        std::fs::remove_dir_all(dir).ok();
    }

    #[tokio::test]
    async fn asking_for_the_active_host_inside_a_view_update_does_not_lease_it() {
        let _guard = tokio::runtime::Handle::current().enter();
        let mut cx = TestAppContext::single();
        cx.update(gpui_kit::component::init);
        let dir = std::env::temp_dir().join(format!("termicrab-dock-lease-{}", Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let vault = Vault::create_at(dir.join("vault.bin"), "pw").unwrap();
        let (view, cx) = open_workspace(&mut cx, vault);

        view.update_in(cx, |this, window, cx| {
            let terminal = cx.new(|cx| TerminalView::new(TerminalEngine::new(80, 24), cx));
            this.open_panel(
                AppPanelView::Terminal(terminal),
                Uuid::new_v4(),
                TabRequest::Terminal,
                "test",
                window,
                cx,
            );
        });
        cx.run_until_parked();
        let terminal = view.read_with(cx, |this, cx| match this.panels[0].read(cx).view() {
            AppPanelView::Terminal(view) => view.clone(),
            _ => unreachable!("expected a terminal panel"),
        });

        // Ctrl+click on a JSON span dispatches an action from inside the
        // editor's own update; the workspace listener then asks which panel is
        // focused. That must not read the view that is mid-update.
        terminal.update_in(cx, |_, window, cx| {
            view.update(cx, |this, cx| {
                let _ = this.active_host_id(window, cx);
            });
        });
        std::fs::remove_dir_all(dir).ok();
    }

    #[tokio::test]
    async fn moving_a_panel_to_a_split_creates_two_groups() {
        let _guard = tokio::runtime::Handle::current().enter();
        let mut cx = TestAppContext::single();
        cx.update(gpui_kit::component::init);
        let dir = std::env::temp_dir().join(format!("termicrab-dock-split-{}", Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let vault = Vault::create_at(dir.join("vault.bin"), "pw").unwrap();
        let (view, cx) = open_workspace(&mut cx, vault);

        view.update_in(cx, |this, window, cx| {
            for _ in 0..2 {
                let terminal = cx.new(|cx| TerminalView::new(TerminalEngine::new(80, 24), cx));
                this.open_panel(
                    AppPanelView::Terminal(terminal),
                    Uuid::new_v4(),
                    TabRequest::Terminal,
                    "test",
                    window,
                    cx,
                );
            }
            let first_id = PanelId::from(this.panels[0].entity_id());
            let second_id = PanelId::from(this.panels[1].entity_id());
            let node = {
                let dock = this.dock.read(cx);
                let tree = dock.layout(DockPlacement::Center).expect("center layout");
                tree.find_panel_node(first_id).expect("first panel node")
            };
            this.dock.update(cx, |dock, cx| {
                dock.split_at(node, second_id, Placement::Right, window, cx)
            });
        });
        cx.run_until_parked();

        view.update(cx, |this, cx| {
            let tree = this
                .dock
                .read(cx)
                .layout(DockPlacement::Center)
                .expect("center layout");
            let PaneRef::Split { children, .. } = tree.root().kind() else {
                panic!("a split pane must become a split root");
            };
            assert_eq!(children.len(), 2, "the split must hold two tab groups");
            for child in children {
                assert!(
                    matches!(child.kind(), PaneRef::Tabs { .. }),
                    "each side of the split must be a tab group"
                );
            }
        });
        std::fs::remove_dir_all(dir).ok();
    }

    #[tokio::test]
    async fn macro_action_is_hidden_without_a_terminal_tab() {
        let _guard = tokio::runtime::Handle::current().enter();
        let mut cx = TestAppContext::single();
        cx.update(gpui_kit::component::init);
        let dir = std::env::temp_dir().join(format!("termicrab-macro-hide-{}", Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let vault = Vault::create_at(dir.join("vault.bin"), "pw").unwrap();
        let (view, cx) = open_workspace(&mut cx, vault);

        view.update_in(cx, |this, window, cx| this.open_command_palette(window, cx));
        cx.run_until_parked();
        cx.simulate_input(">");
        cx.run_until_parked();
        let labels = view.update_in(cx, |this, _window, cx| {
            this.command_palette
                .as_ref()
                .expect("the palette is open")
                .read(cx)
                .visible_labels(cx)
        });

        assert!(
            !labels.iter().any(|label| label == "Run macro"),
            "Run macro must be hidden when it cannot run"
        );
        assert!(
            labels.iter().any(|label| label == "Open terminal"),
            "the other actions stay listed"
        );
        std::fs::remove_dir_all(dir).ok();
    }

    #[tokio::test]
    async fn command_palette_opens_everywhere_and_routes_hosts() {
        let _guard = tokio::runtime::Handle::current().enter();
        let mut cx = TestAppContext::single();
        cx.update(gpui_kit::component::init);
        let dir = std::env::temp_dir().join(format!("termicrab-palette-{}", Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let mut vault = Vault::create_at(dir.join("vault.bin"), "pw").unwrap();
        let mut enabled = Host::new(
            "DIGIN VN",
            "127.0.0.1",
            22,
            "root",
            AuthMethod::Password(crate::secret::SecretString::new("pw")),
        );
        enabled.terminal_enabled = true;
        let disabled = Host::new(
            "DIGIN API",
            "127.0.0.2",
            22,
            "deploy",
            AuthMethod::Password(crate::secret::SecretString::new("pw")),
        );
        vault.add_host(enabled).unwrap();
        vault.add_host(disabled).unwrap();
        let (view, cx) = open_workspace(&mut cx, vault);

        assert!(cx.debug_bounds("#command-palette").is_none());
        view.update_in(cx, |this, window, cx| this.open_command_palette(window, cx));
        cx.run_until_parked();
        assert!(
            cx.debug_bounds("#command-palette").is_some(),
            "the palette must open without a terminal tab"
        );
        assert!(
            !cx.update(|window, cx| window.has_active_dialog(cx)),
            "the command palette must float over the workspace, not open a modal dialog"
        );

        cx.simulate_input(">terminal");
        cx.run_until_parked();
        cx.simulate_keystrokes("enter");
        cx.run_until_parked();
        let labels = view.update_in(cx, |this, _window, cx| {
            this.command_palette
                .as_ref()
                .expect("the palette stays open on the host list")
                .read(cx)
                .visible_labels(cx)
        });
        assert_eq!(
            labels,
            vec!["DIGIN VN".to_string()],
            "only terminal-enabled hosts are listed"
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
    async fn palette_shortcut_works_right_after_the_workspace_opens() {
        let _guard = tokio::runtime::Handle::current().enter();
        let mut cx = TestAppContext::single();
        cx.update(gpui_kit::component::init);
        let dir = std::env::temp_dir().join(format!("termicrab-palette-focus-{}", Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let vault = Vault::create_at(dir.join("vault.bin"), "pw").unwrap();
        let (_view, cx) = open_workspace(&mut cx, vault);

        assert!(cx.debug_bounds("#command-palette").is_none());
        cx.simulate_keystrokes(&Settings::load().normalized_palette_shortcut());
        cx.run_until_parked();
        assert!(
            cx.debug_bounds("#command-palette").is_some(),
            "the palette shortcut must work as soon as the workspace opens"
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
        view.update(cx, |this, cx| {
            assert!(
                this.settings_panel.is_none(),
                "popup must close when settings move into a tab"
            );
            assert!(this.settings_panel_id(cx).is_some());
        });

        // Opening again focuses the existing tab instead of adding another.
        let panel_count = view.update(cx, |this, _| this.panels.len());
        view.update_in(cx, |this, window, cx| this.open_settings_as_tab(window, cx));
        assert_eq!(view.update(cx, |this, _| this.panels.len()), panel_count);

        view.update_in(cx, |this, window, cx| {
            let panel_id = this.settings_panel_id(cx).expect("settings panel");
            assert!(this.close_panel(panel_id, window, cx));
            assert!(this.settings_panel_id(cx).is_none());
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

    #[test]
    fn reconnect_specs_keep_terminals_and_live_sftp_paths() {
        assert!(matches!(
            WorkspaceView::reconnect_spec(&TabRequest::Terminal, None),
            Some(TabRequest::Terminal)
        ));
        let spec = WorkspaceView::reconnect_spec(
            &TabRequest::Sftp(".".into()),
            Some("/srv/app".into()),
        );
        assert!(
            matches!(spec, Some(TabRequest::Sftp(path)) if path == "/srv/app"),
            "an SFTP tab must reopen at its current directory"
        );
        assert!(
            WorkspaceView::reconnect_spec(&TabRequest::Sftp(".".into()), None).is_none(),
            "an SFTP tab without a live view has nothing to reopen"
        );
        assert!(WorkspaceView::reconnect_spec(&TabRequest::File, None).is_none());
        assert!(WorkspaceView::reconnect_spec(&TabRequest::Settings, None).is_none());
    }

    #[tokio::test]
    async fn dock_close_removes_the_panel_record() {
        let _guard = tokio::runtime::Handle::current().enter();
        let mut cx = TestAppContext::single();
        cx.update(gpui_kit::component::init);
        let dir = std::env::temp_dir().join(format!("termicrab-dock-close-{}", Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let vault = Vault::create_at(dir.join("vault.bin"), "pw").unwrap();
        let (view, cx) = open_workspace(&mut cx, vault);

        view.update_in(cx, |this, window, cx| {
            let terminal = cx.new(|cx| TerminalView::new(TerminalEngine::new(80, 24), cx));
            this.open_panel(
                AppPanelView::Terminal(terminal),
                Uuid::new_v4(),
                TabRequest::Terminal,
                "test",
                window,
                cx,
            );
        });
        cx.run_until_parked();
        assert_eq!(view.read_with(cx, |this, _| this.panels.len()), 1);

        // Removing through the dock (not the app) must reach the workspace
        // through the deferred `on_removed` callback.
        let panel = view.read_with(cx, |this, _| this.panels[0].clone());
        view.update_in(cx, |this, window, cx| {
            this.dock
                .update(cx, |dock, cx| dock.remove_panel(panel, window, cx));
        });
        cx.run_until_parked();

        assert_eq!(
            view.read_with(cx, |this, _| this.panels.len()),
            0,
            "a dock-initiated close must drop the workspace record"
        );
        std::fs::remove_dir_all(dir).ok();
    }

    #[tokio::test]
    async fn logout_asks_for_confirmation_first() {
        let _guard = tokio::runtime::Handle::current().enter();
        let mut cx = TestAppContext::single();
        cx.update(gpui_kit::component::init);
        let dir = std::env::temp_dir().join(format!("termicrab-logout-{}", Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let vault = Vault::create_at(dir.join("vault.bin"), "pw").unwrap();
        let (view, cx) = open_workspace(&mut cx, vault);

        view.update_in(cx, |this, _window, cx| {
            this.sidebar
                .update(cx, |_, cx| cx.emit(SidebarEvent::Logout));
        });
        cx.run_until_parked();

        assert!(
            cx.update(|window, cx| window.has_active_dialog(cx)),
            "logging out must ask for confirmation first"
        );
        std::fs::remove_dir_all(dir).ok();
    }
}
