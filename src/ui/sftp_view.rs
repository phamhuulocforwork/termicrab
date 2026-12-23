//! Integrated SFTP file browser: a lazily expanded directory tree whose files
//! open in a floating preview window instead of a tab.

use std::{
    cell::Cell,
    collections::{HashMap, HashSet, VecDeque},
    path::PathBuf,
    rc::Rc,
    sync::{
        Arc, Mutex,
        atomic::{AtomicU64, Ordering},
    },
};

use gpui_kit::gpui::prelude::*;
use gpui_kit::gpui::{
    Bounds, Context, Entity, EntityId, EventEmitter, ExternalDragPayload, FileDragPaths, KeyBinding,
    MouseButton, MouseDownEvent, Pixels, Render, Window, anchored, deferred, div, px,
};
use gpui_kit::component::button::{Button, ButtonVariant, ButtonVariants};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::notification::Notification;
use gpui_kit::component::progress::Progress;
use gpui_kit::component::WindowExt as _;
use gpui_kit::Focusable;
use gpui_kit::component::{ActiveTheme, Icon, IconName, h_flex, v_flex};
use tokio_util::sync::CancellationToken;

use crate::ssh::sftp::TransferProgress;
use crate::ssh::{FileMeta, SftpClient, join_remote};
use crate::ui::editor_view::EditorView;
use crate::ui::file_icons::{file_icon, file_kind, icon_color, icon_path, is_text_previewable};
use crate::ui::file_popup::{FilePopup, PopupBody, popup_body_for};
use crate::ui::sftp_actions::{FocusFileSearch, RefreshFileList};
use crate::ui::sftp_search::{
    SEARCH_LIMIT, compile_name_pattern, entry_matches, parse_extensions,
};

const SHOW_FILE_MUTATIONS: bool = false;
const SEARCH_DEBOUNCE_MS: u64 = 300;

/// Requests the browser makes to its owner (the workspace), which is the only
/// place that can create tabs.
pub enum SftpEvent {
    /// The preview window asked to continue as a tab, handing over the editor it
    /// already loaded so the search box and the followed position stay put.
    OpenFileInTab {
        name: String,
        path: String,
        editor: Entity<EditorView>,
    },
    /// A JSON span was opened from the preview window; only the workspace can
    /// create the JSON tab.
    OpenJsonInTab { title: String, source: Arc<str> },
    /// A preview popup opened; the workspace remembers it for the history list.
    PreviewOpened { name: String, path: String },
}

impl EventEmitter<SftpEvent> for SftpView {}

#[derive(Clone, Copy, PartialEq, Eq)]
enum SortKey {
    Name,
    Size,
}

#[derive(Clone, Copy)]
struct SortOrder {
    key: SortKey,
    ascending: bool,
}

impl Default for SortOrder {
    fn default() -> Self {
        Self {
            key: SortKey::Name,
            ascending: true,
        }
    }
}

/// Directories always come first; `order` controls the order within each kind.
fn sort_entries(entries: &mut [FileMeta], order: SortOrder) {
    entries.sort_by(|a, b| {
        b.is_dir.cmp(&a.is_dir).then_with(|| {
            let by_key = match order.key {
                SortKey::Name => a.name.to_lowercase().cmp(&b.name.to_lowercase()),
                SortKey::Size => a
                    .len
                    .cmp(&b.len)
                    .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase())),
            };
            if order.ascending { by_key } else { by_key.reverse() }
        })
    });
}

/// One visible line of the tree: an entry plus how deep it sits under the root.
#[derive(Clone)]
struct TreeRow {
    entry: FileMeta,
    depth: usize,
    expanded: bool,
}

#[derive(Clone)]
struct SftpFileDrag {
    remote: String,
    name: String,
    len: u64,
}

struct FileDragGhost;
impl Render for FileDragGhost {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
    }
}

/// Walks the cached listings depth-first, skipping the children of collapsed
/// directories. Sorting is applied per level, so a nested directory keeps its
/// own order instead of inheriting the parent's.
fn flatten_tree(
    children: &HashMap<String, Vec<FileMeta>>,
    expanded: &HashSet<String>,
    root: &str,
    hidden: bool,
    sort: SortOrder,
) -> Vec<TreeRow> {
    let mut rows = Vec::new();
    push_level(root, 0, children, expanded, hidden, sort, &mut rows);
    rows
}

fn push_level(
    dir: &str,
    depth: usize,
    children: &HashMap<String, Vec<FileMeta>>,
    expanded: &HashSet<String>,
    hidden: bool,
    sort: SortOrder,
    rows: &mut Vec<TreeRow>,
) {
    let Some(entries) = children.get(dir) else {
        return;
    };
    let mut entries: Vec<FileMeta> = entries
        .iter()
        .filter(|entry| hidden || !entry.name.starts_with('.'))
        .cloned()
        .collect();
    sort_entries(&mut entries, sort);
    for entry in entries {
        let is_expanded = entry.is_dir && expanded.contains(&entry.path);
        let path = entry.path.clone();
        rows.push(TreeRow {
            entry,
            depth,
            expanded: is_expanded,
        });
        if is_expanded {
            push_level(&path, depth + 1, children, expanded, hidden, sort, rows);
        }
    }
}

fn parent_of(path: &str) -> String {
    match path.rfind('/') {
        Some(0) => "/".to_string(),
        Some(i) => path[..i].to_string(),
        None => ".".to_string(),
    }
}

/// Human-readable size for the fixed-width size column.
pub(crate) fn format_size(bytes: u64) -> String {
    const KIB: u64 = 1024;
    if bytes < KIB {
        format!("{bytes} B")
    } else if bytes < KIB * KIB {
        format!("{:.1} KB", bytes as f64 / KIB as f64)
    } else {
        format!("{:.1} MB", bytes as f64 / (KIB * KIB) as f64)
    }
}

#[derive(Clone)]
struct TransferState {
    label: String,
    done: Arc<AtomicU64>,
    total: u64,
    cancel: CancellationToken,
}

pub struct SftpView {
    client: SftpClient,
    /// Root of the tree, and the directory the path bar shows.
    path: String,
    path_input: Entity<InputState>,
    name_input: Entity<InputState>,
    /// Listing per directory; a directory is fetched the first time it opens, so
    /// a deep tree costs one request per visited level.
    children: HashMap<String, Vec<FileMeta>>,
    expanded: HashSet<String>,
    /// Directory that uploads and new folders go into; falls back to the root.
    selected_dir: Option<String>,
    hidden: bool,
    pending_notices: Vec<Notification>,
    transfer: Option<TransferState>,
    sort: SortOrder,
    scroll: gpui_kit::gpui::UniformListScrollHandle,
    /// Floating preview windows, bottom to top: the last one is topmost.
    popups: Vec<Entity<FilePopup>>,
    /// Monotonic id for popup layers, so each keeps its own element state.
    next_popup_serial: usize,
    /// Bounds of the browser area in window coordinates, refreshed every frame
    /// so a maximized popup fills exactly this pane.
    content_bounds: Rc<Cell<Option<Bounds<Pixels>>>>,
    search_name_input: Entity<InputState>,
    search_ext_input: Entity<InputState>,
    search_regex: bool,
    search_error: Option<String>,
    search_results: Vec<FileMeta>,
    search_truncated: bool,
    search_busy: bool,
    search_generation: u64,
    search_debounce_cancel: Option<CancellationToken>,
    search_cancel: Option<CancellationToken>,
    drag_local: Arc<Mutex<Option<PathBuf>>>,
    drag_cancel: Option<CancellationToken>,
    pane_focus: gpui_kit::gpui::FocusHandle,
    pub(crate) read_only: bool,
}

impl SftpView {
    pub fn new(
        client: SftpClient,
        start_path: String,
        read_only: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let path_input = cx.new(|cx| InputState::new(window, cx).default_value(&start_path));
        let name_input = cx.new(|cx| InputState::new(window, cx).placeholder("Name"));
        let search_name_input =
            cx.new(|cx| InputState::new(window, cx).placeholder("Search file or folder names…"));
        let search_ext_input =
            cx.new(|cx| InputState::new(window, cx).placeholder("Extension (rs, md)"));
        cx.subscribe_in(&path_input, window, |this, _, event: &InputEvent, window, cx| {
            if matches!(event, InputEvent::PressEnter { .. }) {
                let path = this.path_input.read(cx).value().trim().to_string();
                this.load(path, window, cx);
            }
        })
        .detach();
        let mut watch_search = |input: Entity<InputState>| {
            cx.subscribe_in(&input, window, |this, _, event: &InputEvent, _, cx| {
                if matches!(event, InputEvent::Change) {
                    this.schedule_search(cx);
                }
            })
            .detach();
        };
        watch_search(search_name_input.clone());
        watch_search(search_ext_input.clone());
        cx.bind_keys([
            KeyBinding::new("ctrl-f", FocusFileSearch, None),
            KeyBinding::new("ctrl-r", RefreshFileList, Some("Sftp")),
            KeyBinding::new("f5", RefreshFileList, Some("Sftp")),
        ]);
        let pane_focus = cx.focus_handle();
        let mut this = Self {
            client,
            path: start_path.clone(),
            path_input,
            name_input,
            children: HashMap::new(),
            expanded: HashSet::new(),
            selected_dir: None,
            hidden: false,
            pending_notices: Vec::new(),
            transfer: None,
            sort: SortOrder::default(),
            scroll: gpui_kit::gpui::UniformListScrollHandle::new(),
            popups: Vec::new(),
            next_popup_serial: 0,
            content_bounds: Rc::new(Cell::new(None)),
            search_name_input,
            search_ext_input,
            search_regex: false,
            search_error: None,
            search_results: Vec::new(),
            search_truncated: false,
            search_busy: false,
            search_generation: 0,
            search_debounce_cancel: None,
            search_cancel: None,
            drag_local: Arc::new(Mutex::new(None)),
            drag_cancel: None,
            pane_focus,
            read_only,
        };
        this.load(start_path, window, cx);
        this
    }

    pub fn pane_focus(&self) -> gpui_kit::gpui::FocusHandle {
        self.pane_focus.clone()
    }

    pub fn current_path(&self) -> String {
        self.path.clone()
    }

    /// Queue an error toast. The id is fixed, so a second failure replaces the
    /// first instead of stacking duplicates.
    fn notify_error(&mut self, message: impl Into<String>, cx: &mut Context<Self>) {
        self.pending_notices.push(
            Notification::error(message.into())
                .title("SFTP error")
                .id1::<SftpView>("sftp-error"),
        );
        cx.notify();
    }

    /// Deleting is destructive and irreversible over SFTP, so ask first. The
    /// dialog callback only gets `&mut App`, hence the weak handle back here.
    fn confirm_delete_entry(&mut self, entry: FileMeta, window: &mut Window, cx: &mut Context<Self>) {
        let this = cx.entity().downgrade();
        let path = entry.path.clone();
        window.open_alert_dialog(cx, move |alert, _window, _cx| {
            let this = this.clone();
            let path = path.clone();
            alert
                .title("Delete this item?")
                .description(format!("{} will be permanently deleted.", path))
                .ok_text("Delete")
                .ok_variant(ButtonVariant::Danger)
                .cancel_text("Cancel")
                .on_ok(move |_, _, cx| {
                    let target = path.clone();
                    let _ = this.update(cx, |this, cx| this.mutate(FileOp::Delete(target), cx));
                    true
                })
        });
    }

    fn toggle_sort(&mut self, key: SortKey, cx: &mut Context<Self>) {
        if self.sort.key == key {
            self.sort.ascending = !self.sort.ascending;
        } else {
            self.sort = SortOrder {
                key,
                ascending: true,
            };
        }
        if self.search_active(cx) {
            sort_entries(&mut self.search_results, self.sort);
        }
        cx.notify();
    }

    /// Re-root the tree. Cached listings, open folders and the selected
    /// directory all belong to the old root, so they are dropped.
    fn load(&mut self, path: String, window: &mut Window, cx: &mut Context<Self>) {
        self.path_input
            .update(cx, |input, cx| input.set_value(&path, window, cx));
        self.path = path.clone();
        self.children.clear();
        self.expanded.clear();
        self.selected_dir = None;
        self.clear_search(cx);
        self.spawn_list(path, cx);
    }

    fn clear_search(&mut self, cx: &mut Context<Self>) {
        if let Some(cancel) = self.search_debounce_cancel.take() {
            cancel.cancel();
        }
        if let Some(cancel) = self.search_cancel.take() {
            cancel.cancel();
        }
        self.search_results.clear();
        self.search_truncated = false;
        self.search_busy = false;
        self.search_error = None;
        cx.notify();
    }

    fn search_active(&self, cx: &gpui_kit::gpui::App) -> bool {
        !self.search_name_input.read(cx).value().trim().is_empty()
            || !self.search_ext_input.read(cx).value().trim().is_empty()
    }

    fn schedule_search(&mut self, cx: &mut Context<Self>) {
        if let Some(cancel) = self.search_debounce_cancel.take() {
            cancel.cancel();
        }
        if !self.search_active(cx) {
            self.clear_search(cx);
            return;
        }
        if let Some(cancel) = self.search_cancel.take() {
            cancel.cancel();
            self.search_busy = false;
        }
        let debounce = CancellationToken::new();
        self.search_debounce_cancel = Some(debounce.clone());
        cx.spawn(async move |this, cx| {
            tokio::time::sleep(std::time::Duration::from_millis(SEARCH_DEBOUNCE_MS)).await;
            if debounce.is_cancelled() {
                return;
            }
            let _ = this.update(cx, |this, cx| {
                this.search_debounce_cancel = None;
                this.run_search(cx);
            });
        })
        .detach();
    }

    fn run_search(&mut self, cx: &mut Context<Self>) {
        if !self.search_active(cx) {
            self.clear_search(cx);
            return;
        }
        if let Some(cancel) = self.search_cancel.take() {
            cancel.cancel();
        }
        let name_query = self.search_name_input.read(cx).value().to_string();
        let ext_query = self.search_ext_input.read(cx).value().to_string();
        let use_regex = self.search_regex;
        match compile_name_pattern(&name_query, use_regex) {
            Ok(pattern) => {
                self.search_error = None;
                self.search_busy = true;
                self.search_truncated = false;
                self.search_results.clear();
                self.search_generation = self.search_generation.wrapping_add(1);
                let generation = self.search_generation;
                let cancel = CancellationToken::new();
                self.search_cancel = Some(cancel.clone());
                let client = self.client.clone();
                let root = self.path.clone();
                let extensions = parse_extensions(&ext_query);
                cx.spawn(async move |this, cx| {
                    let pattern = pattern;
                    let mut pending = VecDeque::from([root]);
                    let mut found = Vec::new();
                    let mut truncated = false;
                    'walk: while let Some(dir) = pending.pop_front() {
                        if cancel.is_cancelled() {
                            return;
                        }
                        let listed = tokio::spawn({
                            let client = client.clone();
                            let dir = dir.clone();
                            async move { client.list_dir(&dir).await }
                        })
                        .await;
                        let entries = match listed {
                            Ok(Ok(entries)) => entries,
                            _ => continue,
                        };
                        for entry in entries {
                            if cancel.is_cancelled() {
                                return;
                            }
                            if entry_matches(&entry.name, entry.is_dir, &pattern, &extensions) {
                                found.push(entry.clone());
                                if found.len() >= SEARCH_LIMIT {
                                    truncated = true;
                                    break 'walk;
                                }
                            }
                            if entry.is_dir {
                                pending.push_back(entry.path);
                            }
                        }
                    }
                    let _ = this.update(cx, |this, cx| {
                        if this.search_generation != generation {
                            return;
                        }
                        sort_entries(&mut found, this.sort);
                        this.search_results = found;
                        this.search_truncated = truncated;
                        this.search_busy = false;
                        this.search_cancel = None;
                        cx.notify();
                    });
                })
                .detach();
            }
            Err(err) => {
                self.search_error = Some(err);
                self.search_results.clear();
                self.search_busy = false;
                cx.notify();
            }
        }
        cx.notify();
    }

    fn open_file_in_tab(
        &mut self,
        entry: &FileMeta,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if entry.is_dir {
            return;
        }
        if !is_text_previewable(&entry.name, entry.len) {
            self.notify_error("Can't open this file as a tab", cx);
            return;
        }
        let body = popup_body_for(
            entry.clone(),
            self.client.clone(),
            self.read_only,
            window,
            cx,
        );
        let PopupBody::Text(editor) = body else {
            self.notify_error("Can't open this file as a tab", cx);
            return;
        };
        cx.emit(SftpEvent::OpenFileInTab {
            name: entry.name.clone(),
            path: entry.path.clone(),
            editor,
        });
    }

    fn handle_entry_click(
        &mut self,
        entry: &FileMeta,
        event: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if event.modifiers.control {
            if entry.is_dir {
                self.load(entry.path.clone(), window, cx);
            } else {
                self.open_file_in_tab(entry, window, cx);
            }
            return;
        }
        if event.click_count >= 2 {
            self.open(entry, window, cx);
        } else if entry.is_dir {
            self.selected_dir = Some(entry.path.clone());
            cx.notify();
        }
    }

    fn begin_drag_staging(&mut self, drag: SftpFileDrag, cx: &mut Context<Self>) {
        if let Some(cancel) = self.drag_cancel.take() {
            cancel.cancel();
        }
        *self.drag_local.lock().unwrap() = None;
        let local_slot = self.drag_local.clone();
        let cancel = CancellationToken::new();
        self.drag_cancel = Some(cancel.clone());
        let client = self.client.clone();
        cx.spawn(async move |_, _| {
            let dir = std::env::temp_dir().join(format!(
                "termicrab-drag-{}",
                std::process::id()
            ));
            let _ = tokio::fs::create_dir_all(&dir).await;
            let path = dir.join(&drag.name);
            let partial = path.with_extension("termicrab-partial");
            if partial.exists() {
                let _ = tokio::fs::remove_file(&partial).await;
            }
            let _ = tokio::fs::File::create(&partial).await;
            let total = drag.len;
            let chunk = 256 * 1024;
            let mut offset = 0u64;
            while offset < total {
                if cancel.is_cancelled() {
                    let _ = tokio::fs::remove_file(&partial).await;
                    return;
                }
                let len = ((total - offset) as usize).min(chunk);
                let bytes = match client.read_range(&drag.remote, offset, len).await {
                    Ok(bytes) => bytes,
                    Err(_) => {
                        let _ = tokio::fs::remove_file(&partial).await;
                        return;
                    }
                };
                if cancel.is_cancelled() {
                    let _ = tokio::fs::remove_file(&partial).await;
                    return;
                }
                if let Ok(mut file) = tokio::fs::OpenOptions::new()
                    .write(true)
                    .open(&partial)
                    .await
                {
                    use tokio::io::AsyncSeekExt;
                    use tokio::io::AsyncWriteExt;
                    let _ = file.seek(std::io::SeekFrom::Start(offset)).await;
                    let _ = file.write_all(&bytes).await;
                }
                offset += bytes.len() as u64;
            }
            if cancel.is_cancelled() {
                let _ = tokio::fs::remove_file(&partial).await;
                return;
            }
            if tokio::fs::rename(&partial, &path).await.is_ok() {
                *local_slot.lock().unwrap() = Some(path);
            }
        })
        .detach();
    }

    fn staged_drag_path(&self) -> Option<PathBuf> {
        self.drag_local.lock().unwrap().clone()
    }

    /// Fetch one directory and cache it.
    fn spawn_list(&mut self, path: String, cx: &mut Context<Self>) {
        let client = self.client.clone();
        let list_path = path.clone();
        cx.spawn(async move |this, cx| {
            let result = tokio::spawn(async move { client.list_dir(&list_path).await }).await;
            let _ = this.update(cx, |this, cx| {
                match result {
                    Ok(Ok(entries)) => {
                        log::debug!("sftp view {path:?}: {} entries loaded", entries.len());
                        this.children.insert(path, entries);
                    }
                    Ok(Err(err)) => {
                        log::debug!("sftp view {path:?}: list failed: {err}");
                        this.notify_error(err.to_string(), cx);
                    }
                    Err(err) => {
                        log::debug!("sftp view {path:?}: list task failed: {err}");
                        this.notify_error(err.to_string(), cx);
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Re-fetch the root and every open directory, keeping the tree's shape.
    fn reload(&mut self, cx: &mut Context<Self>) {
        let mut paths = vec![self.path.clone()];
        paths.extend(self.expanded.iter().cloned());
        self.children.clear();
        for path in paths {
            self.spawn_list(path, cx);
        }
        cx.notify();
    }

    fn toggle_dir(&mut self, path: String, cx: &mut Context<Self>) {
        if !self.expanded.remove(&path) {
            self.expanded.insert(path.clone());
            if !self.children.contains_key(&path) {
                self.spawn_list(path, cx);
            }
        }
        cx.notify();
    }

    /// Where uploads and new folders land when the tree has a selection.
    fn target_dir(&self) -> String {
        self.selected_dir.clone().unwrap_or_else(|| self.path.clone())
    }

    fn open(&mut self, entry: &FileMeta, window: &mut Window, cx: &mut Context<Self>) {
        if entry.is_dir {
            self.selected_dir = Some(entry.path.clone());
            self.toggle_dir(entry.path.clone(), cx);
        } else {
            self.preview(entry, window, cx);
        }
    }

    /// Files open in a floating window, so the browser keeps its place and the
    /// tree stays visible and usable behind the preview.
    fn preview(&mut self, entry: &FileMeta, window: &mut Window, cx: &mut Context<Self>) {
        // The click that opens a file is already an update of this view. Building
        // the popup here flushes effects while the view is leased, and the next
        // frame's `popup.update` re-enters it. Both panic with "cannot read
        // SftpView while it is already being updated".
        let entry = entry.clone();
        let client = self.client.clone();
        let read_only = self.read_only;
        let content_bounds = self.content_bounds.clone();
        cx.emit(SftpEvent::PreviewOpened {
            name: entry.name.clone(),
            path: entry.path.clone(),
        });
        cx.defer_in(window, move |this, window, cx| {
            let body = popup_body_for(entry.clone(), client, read_only, window, cx);
            let owner = cx.entity();
            let serial = this.next_popup_serial;
            this.next_popup_serial += 1;
            this.popups.push(cx.new(move |_| {
                FilePopup::new(owner, entry, body, content_bounds, serial, window)
            }));
            cx.notify();
        });
    }

    /// Called by a preview window's close button.
    pub(crate) fn close_preview(&mut self, id: EntityId, cx: &mut Context<Self>) {
        self.popups.retain(|popup| popup.entity_id() != id);
        cx.notify();
    }

    /// Bring a preview window to the front by moving it to the end.
    pub(crate) fn raise_popup(&mut self, id: EntityId, cx: &mut Context<Self>) {
        let Some(index) = self.popups.iter().position(|popup| popup.entity_id() == id) else {
            return;
        };
        if index + 1 < self.popups.len() {
            let popup = self.popups.remove(index);
            self.popups.push(popup);
            cx.notify();
        }
    }

    /// Called by the preview window's "open in tab" button: the popup closes and
    /// the workspace installs the already-loaded editor as a new tab.
    pub(crate) fn open_preview_in_tab(
        &mut self,
        id: EntityId,
        entry: FileMeta,
        editor: Entity<EditorView>,
        cx: &mut Context<Self>,
    ) {
        self.popups.retain(|popup| popup.entity_id() != id);
        let FileMeta { name, path, .. } = entry;
        cx.emit(SftpEvent::OpenFileInTab {
            name,
            path,
            editor,
        });
        cx.notify();
    }

    /// Called by the preview window when a JSON span is opened: the workspace
    /// owns the JSON tab, so the browser only forwards the request.
    pub(crate) fn open_json_in_tab(
        &mut self,
        title: String,
        source: Arc<str>,
        cx: &mut Context<Self>,
    ) {
        cx.emit(SftpEvent::OpenJsonInTab { title, source });
    }

    fn watch_progress(&self, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            loop {
                tokio::time::sleep(std::time::Duration::from_millis(200)).await;
                let running = this
                    .update(cx, |this, cx| {
                        cx.notify();
                        this.transfer.is_some()
                    })
                    .unwrap_or(false);
                if !running {
                    break;
                }
            }
        })
        .detach();
    }

    fn start_transfer(&mut self, label: String, total: u64, cx: &mut Context<Self>) -> (Arc<AtomicU64>, CancellationToken) {
        let done = Arc::new(AtomicU64::new(0));
        let cancel = CancellationToken::new();
        self.transfer = Some(TransferState {
            label,
            done: done.clone(),
            total,
            cancel: cancel.clone(),
        });
        self.watch_progress(cx);
        (done, cancel)
    }

    pub(crate) fn download(&mut self, entry: FileMeta, cx: &mut Context<Self>) {
        let client = self.client.clone();
        let path = entry.path.clone();
        let (done, token) = self.start_transfer(format!("download {}", entry.name), entry.len, cx);
        cx.spawn(async move |this, cx| {
            let picked = rfd::AsyncFileDialog::new()
                .set_file_name(&entry.name)
                .save_file()
                .await;
            let Some(local) = picked else {
                let _ = this.update(cx, |this, cx| {
                    this.transfer = None;
                    cx.notify();
                });
                return;
            };
            let progress = move |p: TransferProgress| done.store(p.done, Ordering::Relaxed);
            let result = tokio::spawn(async move {
                client.download(&path, local.path(), progress, token).await
            })
            .await;
            let _ = this.update(cx, |this, cx| {
                this.transfer = None;
                if let Err(err) = result {
                    this.notify_error(err.to_string(), cx);
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn upload(&mut self, cx: &mut Context<Self>) {
        if self.read_only {
            self.notify_error("This host is read-only.", cx);
            return;
        }
        let client = self.client.clone();
        let dir = self.target_dir();
        cx.spawn(async move |this, cx| {
            let picked = rfd::AsyncFileDialog::new().pick_file().await;
            let Some(local) = picked else { return };
            let name = local.file_name();
            let name = if name.is_empty() { "upload".to_string() } else { name };
            let total = tokio::fs::metadata(local.path()).await.map(|m| m.len()).unwrap_or(0);
            let remote = join_remote(&dir, &name);
            let (done, token) = this
                .update(cx, |this, cx| {
                    this.start_transfer(format!("upload {}", name), total, cx)
                })
                .unwrap_or((Arc::new(AtomicU64::new(0)), CancellationToken::new()));
            let progress = move |p: TransferProgress| done.store(p.done, Ordering::Relaxed);
            let result = tokio::spawn(async move {
                client.upload(local.path(), &remote, progress, token).await
            })
            .await;
            let _ = this.update(cx, |this, cx| {
                this.transfer = None;
                if let Err(err) = result {
                    this.notify_error(err.to_string(), cx);
                }
                this.reload(cx);
            });
        })
        .detach();
    }

    fn mutate(&mut self, op: FileOp, cx: &mut Context<Self>) {
        if self.read_only {
            self.notify_error("This host is read-only.", cx);
            return;
        }
        let client = self.client.clone();
        cx.spawn(async move |this, cx| {
            let result = tokio::spawn(async move { op.run(&client).await }).await;
            let _ = this.update(cx, |this, cx| {
                if let Err(err) = result {
                    this.notify_error(err.to_string(), cx);
                }
                this.reload(cx);
            });
        })
        .detach();
    }
}

enum FileOp {
    Rename { from: String, to: String },
    Delete(String),
    Mkdir(String),
}

impl FileOp {
    async fn run(self, client: &SftpClient) -> anyhow::Result<()> {
        match self {
            FileOp::Rename { from, to } => client.rename(&from, &to).await,
            FileOp::Delete(path) => client.remove_file(&path).await,
            FileOp::Mkdir(path) => client.create_dir(&path).await,
        }
    }
}

impl Render for SftpView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl gpui_kit::gpui::IntoElement {
        if !self.pending_notices.is_empty() {
            let notices = std::mem::take(&mut self.pending_notices);
            cx.defer_in(window, move |_, window, cx| {
                for notice in notices {
                    window.push_notification(notice, cx);
                }
            });
        }
        let transfer = self.transfer.clone();
        let entity = cx.entity();
        let searching = self.search_active(cx);
        let rows = if searching {
            self.search_results
                .iter()
                .filter(|entry| self.hidden || !entry.name.starts_with('.'))
                .map(|entry| TreeRow {
                    entry: entry.clone(),
                    depth: 0,
                    expanded: false,
                })
                .collect::<Vec<_>>()
        } else {
            flatten_tree(&self.children, &self.expanded, &self.path, self.hidden, self.sort)
        };
        let hidden = self.hidden;
        let only_hidden = rows.is_empty()
            && self
                .children
                .get(&self.path)
                .is_some_and(|entries| !entries.is_empty());
        let empty_note = rows.is_empty().then(|| {
            div()
                .w_full()
                .py(px(16.))
                .debug_selector(|| "#sftp-empty-note".to_string())
                .text_sm()
                .text_color(cx.theme().muted_foreground)
                .child(if only_hidden {
                    "Directory only has hidden files — click the eye button to show them."
                } else {
                    "Directory is empty."
                })
        });

        let selected_dir = self.selected_dir.clone();
        let list = v_flex()
            .id("sftp-list")
            .debug_selector(|| "#sftp-list".to_string())
            .flex_1()
            .overflow_hidden()
            .children(empty_note)
            .child(
                gpui_kit::gpui::uniform_list("sftp-entries", rows.len(), move |range, window, app| {
                    let flat_search = searching;
                    let muted = app.theme().muted_foreground;
                    let foreground = app.theme().foreground;
                    let border = app.theme().border;
                    let list_hover = app.theme().list_hover;
                    let list_active = app.theme().list_active;
                    range
                        .map(|ix| {
                            let TreeRow { entry, depth, expanded } = rows[ix].clone();
                            let is_selected = entry.is_dir
                                && selected_dir.as_deref() == Some(entry.path.as_str());
                            let kind = file_kind(&entry.name, entry.is_dir);
                            let tint = icon_color(kind, foreground, muted);
                            let icon = icon_path(&entry.name, entry.is_dir, expanded);
                            let mut row = h_flex()
                                .id(("sftp-entry", ix))
                                .debug_selector(move || format!("#sftp-entry-{ix}"))
                                .group("sftp-entry")
                                .w_full()
                                .h(px(24.))
                                .px(px(8.))
                                .items_center()
                                .gap(px(8.))
                                .cursor_pointer()
                                .when(is_selected, |this| this.bg(list_active))
                                .hover(|style| style.bg(list_hover))
                                .on_mouse_down(MouseButton::Left, window.listener_for(&entity, {
                                    let entry = entry.clone();
                                    move |this: &mut SftpView, event: &MouseDownEvent, window, cx| {
                                        this.handle_entry_click(&entry, event, window, cx);
                                    }
                                }))
                                .child(
                                    div()
                                        .relative()
                                        .flex_1()
                                        .min_w_0()
                                        .h_full()
                                        .children((0..depth).map(|level| {
                                            div()
                                                .absolute()
                                                .left(px(level as f32 * 20. + 15.))
                                                .top_0()
                                                .bottom_0()
                                                .w(px(1.))
                                                .bg(border)
                                        }))
                                        .child(
                                            h_flex()
                                                .w_full()
                                                .items_center()
                                                .gap(px(4.))
                                                .pl(px(depth as f32 * 20.))
                                                .child(
                                                    div()
                                                        .id(("sftp-toggle", ix))
                                                        .debug_selector(move || {
                                                            format!("#sftp-toggle-{ix}")
                                                        })
                                                        .flex()
                                                        .items_center()
                                                        .w(px(16.))
                                                        .text_color(muted)
                                                        .when(entry.is_dir && !flat_search, |this| {
                                                            this.cursor_pointer()
                                                                .child(Icon::new(if expanded {
                                                                    IconName::ChevronDown
                                                                } else {
                                                                    IconName::ChevronRight
                                                                }))
                                                                .on_click(window.listener_for(
                                                                    &entity,
                                                                    {
                                                                        let path = entry.path.clone();
                                                                        move |this: &mut SftpView, _, _, cx| {
                                                                            cx.stop_propagation();
                                                                            this.toggle_dir(path.clone(), cx);
                                                                        }
                                                                    },
                                                                ))
                                                        }),
                                                )
                                                .child(file_icon(icon, tint))
                                                .child(
                                                    div()
                                                        .flex_1()
                                                        .min_w_0()
                                                        .truncate()
                                                        .text_sm()
                                                        .child(entry.name.clone()),
                                                ),
                                        ),
                                )
                                .child(
                                    div()
                                        .id(("sftp-size", ix))
                                        .debug_selector(move || format!("#sftp-size-{ix}"))
                                        .w(px(88.))
                                        .text_right()
                                        .text_xs()
                                        .text_color(muted)
                                        .child(format_size(entry.len)),
                                )
                                .child(
                                    h_flex()
                                        .w(px(152.))
                                        .gap(px(4.))
                                        .opacity(0.)
                                        .group_hover("sftp-entry", |style| style.opacity(1.))
                                        .child(
                                            Button::new(("sftp-download", ix))
                                                .icon(gpui_kit::assets::IconName::Download)
                                                .tooltip("Download")
                                                .ghost().cursor_pointer()
                                                .compact()
                                                .on_click(window.listener_for(&entity, {
                                                    let entry = entry.clone();
                                                    move |this: &mut SftpView, _, _window, cx| {
                                                        this.download(entry.clone(), cx);
                                                    }
                                                })),
                                        )
                                        .when(!entry.is_dir, |actions| {
                                            actions
                                                .child(
                                                    div()
                                                        .debug_selector(move || format!("#sftp-preview-{ix}"))
                                                        .child(
                                                            Button::new(("sftp-preview", ix))
                                                                .icon(IconName::Eye)
                                                                .tooltip("View contents")
                                                                .ghost().cursor_pointer()
                                                                .compact()
                                                                .on_click(window.listener_for(&entity, {
                                                                    let entry = entry.clone();
                                                                    move |this: &mut SftpView, _, window, cx| {
                                                                        this.preview(&entry, window, cx);
                                                                    }
                                                                })),
                                                        ),
                                                )
                                                .when(SHOW_FILE_MUTATIONS, |actions| {
                                                    actions
                                                        .child(
                                                            Button::new(("sftp-rename", ix))
                                                                .icon(gpui_kit::assets::IconName::SquarePen)
                                                                .tooltip("Rename")
                                                                .ghost().cursor_pointer()
                                                                .compact()
                                                                .on_click(window.listener_for(&entity, {
                                                                    let entry = entry.clone();
                                                                    move |this: &mut SftpView, _, _, cx| {
                                                                        let name = this.name_input.read(cx).value().trim().to_string();
                                                                        if name.is_empty() {
                                                                            this.notify_error("Enter a new name", cx);
                                                                            return;
                                                                        }
                                                                        let from = entry.path.clone();
                                                                        let to = join_remote(&parent_of(&from), &name);
                                                                        this.mutate(FileOp::Rename { from, to }, cx);
                                                                    }
                                                                })),
                                                        )
                                                        .child(
                                                            Button::new(("sftp-delete", ix))
                                                                .icon(gpui_kit::assets::IconName::Trash)
                                                                .tooltip("Delete")
                                                                .ghost().cursor_pointer()
                                                                .compact()
                                                                .on_click(window.listener_for(&entity, {
                                                                    let entry = entry.clone();
                                                                    move |this: &mut SftpView, _, window, cx| {
                                                                        this.confirm_delete_entry(entry.clone(), window, cx);
                                                                    }
                                                                })),
                                                        )
                                                })
                                        }),
                                );
                            if !entry.is_dir {
                                let drag = SftpFileDrag {
                                    remote: entry.path.clone(),
                                    name: entry.name.clone(),
                                    len: entry.len,
                                };
                                row = row
                                    .on_drag(drag.clone(), {
                                        let view = entity.clone();
                                        move |d, _, _, cx| {
                                            view.update(cx, |this, cx| {
                                                this.begin_drag_staging(d.clone(), cx);
                                            });
                                            cx.new(|_| FileDragGhost)
                                        }
                                    })
                                    .external_drag_payload({
                                        let view = entity.clone();
                                        move |_: &SftpFileDrag, _, cx| {
                                            view.read(cx)
                                                .staged_drag_path()
                                                .map(|path| {
                                                    ExternalDragPayload::Files(FileDragPaths::new([(
                                                        path,
                                                        false,
                                                    )]))
                                                })
                                        }
                                    });
                            }
                            row
                        })
                        .collect::<Vec<_>>()
                })
                .track_scroll(&self.scroll)
                .flex_grow_1()
                .size_full(),
            );

        let sort = self.sort;
        let header_hover = cx.theme().list_hover;
        let sort_arrow = |key: SortKey| {
            if sort.key == key {
                if sort.ascending { " ▲" } else { " ▼" }
            } else {
                ""
            }
        };
        let sort_header = h_flex()
            .items_center()
            .gap(px(8.))
            .px(px(8.))
            .py(px(4.))
            .border_b_1()
            .border_color(cx.theme().border)
            .text_xs()
            .text_color(cx.theme().muted_foreground)
            // Empty column so "Name" lines up with the icons in the rows.
            .child(div().w(px(32.)))
            .child(
                div()
                    .id("sftp-sort-name")
                    .flex_1()
                    .min_w_0()
                    .cursor_pointer()
                    .hover(|style| style.bg(header_hover))
                    .child(format!("Name{}", sort_arrow(SortKey::Name)))
                    .on_click(cx.listener(|this, _, _, cx| this.toggle_sort(SortKey::Name, cx))),
            )
            .child(
                div()
                    .id("sftp-sort-size")
                    .debug_selector(|| "#sftp-header-size".to_string())
                    .w(px(88.))
                    .text_right()
                    .cursor_pointer()
                    .hover(|style| style.bg(header_hover))
                    .child(format!("Size{}", sort_arrow(SortKey::Size)))
                    .on_click(cx.listener(|this, _, _, cx| this.toggle_sort(SortKey::Size, cx))),
            )
            .child(div().w(px(152.)));

        let target = self.target_dir();
        let pane_focus = self.pane_focus.clone();
        let mut root = v_flex()
            .id("sftp-view")
            .debug_selector(|| "#sftp-view".to_string())
            .size_full()
            .gap_2()
            .p(px(16.))
            .track_focus(&pane_focus)
            .key_context("Sftp")
            .on_action(cx.listener(|this, _: &FocusFileSearch, window, cx| {
                this.search_name_input
                    .read(cx)
                    .focus_handle(cx)
                    .focus(window, cx);
            }))
            .on_action(cx.listener(|this, _: &RefreshFileList, _, cx| {
                this.reload(cx);
            }))
            .child(
                h_flex()
                    .items_center()
                    .gap(px(8.))
                    .child(
                        Button::new("sftp-up")
                            .icon(IconName::ArrowLeft)
                            .tooltip("Go to parent directory")
                            .ghost().cursor_pointer()
                            .compact()
                            .on_click(cx.listener(|this, _, window, cx| {
                                let parent = parent_of(&this.path);
                                this.load(parent, window, cx);
                            })),
                    )
                    .child(div().flex_1().min_w_0().child(Input::new(&self.path_input)))
                    .child(
                        Button::new("sftp-refresh")
                            .label("Refresh")
                            .ghost().cursor_pointer()
                            .compact()
                            .on_click(cx.listener(|this, _, _window, cx| {
                                this.reload(cx);
                            })),
                    )
                    .child(
                        Button::new("sftp-hidden")
                            .icon(if hidden { IconName::Eye } else { IconName::EyeOff })
                            .tooltip(if hidden {
                                "Showing hidden files"
                            } else {
                                "Hiding hidden files"
                            })
                            .ghost().cursor_pointer()
                            .compact()
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.hidden = !this.hidden;
                                cx.notify();
                            })),
                    ),
            )
            .child(
                v_flex()
                    .gap(px(4.))
                    .child(
                        h_flex()
                            .items_center()
                            .gap(px(8.))
                            .child(div().flex_1().min_w_0().child(Input::new(&self.search_name_input)))
                            .child(
                                Button::new("sftp-search-regex")
                                    .icon(IconName::Replace)
                                    .tooltip(if self.search_regex {
                                        "Regex on — click to search as plain text"
                                    } else {
                                        "Regex off — click to search with an expression"
                                    })
                                    .when(!self.search_regex, |button| button.ghost())
                                    .cursor_pointer()
                                    .compact()
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.search_regex = !this.search_regex;
                                        this.schedule_search(cx);
                                    })),
                            )
                            .child(
                                div()
                                    .w(px(140.))
                                    .min_w_0()
                                    .child(Input::new(&self.search_ext_input)),
                            ),
                    )
                    .when_some(self.search_error.clone(), |this, err| {
                        this.child(
                            div()
                                .text_xs()
                                .text_color(cx.theme().danger)
                                .child(err),
                        )
                    })
                    .when(searching && self.search_busy, |this| {
                        this.child(
                            div()
                                .text_xs()
                                .text_color(cx.theme().muted_foreground)
                                .child("Searching…"),
                        )
                    })
                    .when(searching && self.search_truncated, |this| {
                        this.child(
                            div()
                                .text_xs()
                                .text_color(cx.theme().muted_foreground)
                                .child(format!(
                                    "More than {SEARCH_LIMIT} results — narrow your search."
                                )),
                        )
                    }),
            )
            .when(SHOW_FILE_MUTATIONS, |this| {
                this.child(
                    h_flex()
                        .items_center()
                        .gap(px(8.))
                        .child(
                            div()
                                .text_xs()
                                .text_color(cx.theme().muted_foreground)
                                .child("Name:"),
                        )
                        .child(div().flex_1().min_w_0().child(Input::new(&self.name_input)))
                        .child(
                            Button::new("sftp-upload")
                                .icon(IconName::ArrowUp)
                                .tooltip(format!("Upload to {target}"))
                                .ghost().cursor_pointer()
                                .compact()
                                .on_click(cx.listener(|this, _, _, cx| this.upload(cx))),
                        )
                        .child(
                            Button::new("sftp-mkdir")
                                .icon(IconName::Folder)
                                .tooltip(format!("Create folder in {target}"))
                                .ghost().cursor_pointer()
                                .compact()
                                .on_click(cx.listener(|this, _, _, cx| {
                                    let name = this.name_input.read(cx).value().trim().to_string();
                                    if name.is_empty() {
                                        this.notify_error("Enter a folder name", cx);
                                        return;
                                    }
                                    let path = this.target_dir();
                                    let target = join_remote(&path, &name);
                                    this.mutate(FileOp::Mkdir(target), cx);
                                })),
                        ),
                )
            })
            .child(sort_header)
            .child(list);

        if let Some(state) = transfer {
            let done = state.done.load(Ordering::Relaxed);
            let percent = if state.total == 0 {
                0.
            } else {
                (done as f32 / state.total as f32) * 100.
            };
            root = root.child(
                v_flex()
                    .gap(px(4.))
                    .px(px(12.))
                    .child(
                        h_flex()
                            .gap(px(8.))
                            .text_xs()
                            .child(state.label)
                            .child(format!("{done}/{}", state.total))
                            .child(
                                Button::new("sftp-cancel")
                                    .label("Cancel")
                                    .compact()
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        if let Some(state) = &this.transfer {
                                            state.cancel.cancel();
                                        }
                                        cx.notify();
                                    })),
                            ),
                    )
                    .child(Progress::new("sftp-progress").value(percent)),
            );
        }

        // The previews float above the tree: `deferred` paints each after every
        // ancestor, and `anchored` positions it in window coordinates so the
        // browser underneath stays clickable. One layer per popup, in stacking
        // order, each with its own element id so their inner state stays apart.
        // Hand the current pane bounds to the popup before it renders, so a
        // maximized popup tracks window resizes without any extra plumbing.
        let popups = self
            .popups
            .iter()
            .enumerate()
            .map(|(index, popup)| {
                let (origin, serial) = {
                    let popup = popup.read(cx);
                    (popup.origin(), popup.serial())
                };
                let layer = div()
                    .id(("file-popup-layer", serial))
                    .child(popup.clone());
                deferred(anchored().position(origin).child(layer)).with_priority(index + 1)
            })
            .collect::<Vec<_>>();
        let content_bounds = self.content_bounds.clone();
        let mut shell = div()
            .on_children_prepainted(move |prepainted, _, _| {
                if let Some(bounds) = prepainted.first() {
                    content_bounds.set(Some(*bounds));
                }
            })
            .id("sftp-view-root")
            .debug_selector(|| "#sftp-view-root".to_string())
            .relative()
            .size_full()
            .child(root);
        for popup in popups {
            shell = shell.child(popup);
        }
        shell
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sort_entries_puts_directories_first() {
        let mut entries = vec![
            FileMeta {
                name: "z.txt".into(),
                path: "/z.txt".into(),
                is_dir: false,
                len: 1,
                modified: None,
            },
            FileMeta {
                name: "b".into(),
                path: "/b".into(),
                is_dir: true,
                len: 0,
                modified: None,
            },
            FileMeta {
                name: "a.txt".into(),
                path: "/a.txt".into(),
                is_dir: false,
                len: 2,
                modified: None,
            },
        ];
        sort_entries(&mut entries, SortOrder::default());
        assert_eq!(entries[0].name, "b");
        assert_eq!(entries[1].name, "a.txt");
        assert_eq!(entries[2].name, "z.txt");
    }

    #[test]
    fn sort_entries_by_size_keeps_directories_first() {
        let mut entries = vec![
            FileMeta {
                name: "big.txt".into(),
                path: "/big.txt".into(),
                is_dir: false,
                len: 9_000,
                modified: None,
            },
            FileMeta {
                name: "dir".into(),
                path: "/dir".into(),
                is_dir: true,
                len: 0,
                modified: None,
            },
            FileMeta {
                name: "small.txt".into(),
                path: "/small.txt".into(),
                is_dir: false,
                len: 1,
                modified: None,
            },
        ];
        sort_entries(
            &mut entries,
            SortOrder {
                key: SortKey::Size,
                ascending: true,
            },
        );
        assert_eq!(
            entries.iter().map(|e| e.name.as_str()).collect::<Vec<_>>(),
            ["dir", "small.txt", "big.txt"]
        );
    }

    #[test]
    fn reload_keeps_expanded_directories() {
        let expanded: HashSet<String> = ["/nested".to_string()].into_iter().collect();
        let mut children: HashMap<String, Vec<FileMeta>> =
            [("/".to_string(), vec![])].into_iter().collect();
        children.clear();
        assert!(expanded.contains("/nested"));
        assert!(children.is_empty());
    }

    #[test]
    fn sort_entries_descending_reverses_order() {
        let mut entries = vec![
            FileMeta {
                name: "a.txt".into(),
                path: "/a.txt".into(),
                is_dir: false,
                len: 1,
                modified: None,
            },
            FileMeta {
                name: "z.txt".into(),
                path: "/z.txt".into(),
                is_dir: false,
                len: 2,
                modified: None,
            },
        ];
        sort_entries(
            &mut entries,
            SortOrder {
                key: SortKey::Name,
                ascending: false,
            },
        );
        assert_eq!(
            entries.iter().map(|e| e.name.as_str()).collect::<Vec<_>>(),
            ["z.txt", "a.txt"]
        );
    }

    #[test]
    fn format_size_uses_readable_units() {
        assert_eq!(format_size(0), "0 B");
        assert_eq!(format_size(1023), "1023 B");
        assert_eq!(format_size(1024), "1.0 KB");
        assert_eq!(format_size(1024 * 1024), "1.0 MB");
    }

    #[test]
    fn parent_of_handles_root_and_relative_paths() {
        assert_eq!(parent_of("/a/b"), "/a");
        assert_eq!(parent_of("/"), "/");
        assert_eq!(parent_of("logs"), ".");
    }

    fn file(name: &str, path: &str, len: u64) -> FileMeta {
        FileMeta {
            name: name.into(),
            path: path.into(),
            is_dir: false,
            len,
            modified: None,
        }
    }

    fn dir(name: &str, path: &str) -> FileMeta {
        FileMeta {
            name: name.into(),
            path: path.into(),
            is_dir: true,
            len: 0,
            modified: None,
        }
    }

    fn listing(dir: &str, entries: Vec<FileMeta>) -> (String, Vec<FileMeta>) {
        (dir.to_string(), entries)
    }

    fn rows_as_strings(rows: &[TreeRow]) -> Vec<String> {
        rows.iter()
            .map(|row| format!("{}{}", "  ".repeat(row.depth), row.entry.name))
            .collect()
    }

    #[test]
    fn flatten_tree_lists_a_directory_before_its_children() {
        let children: HashMap<String, Vec<FileMeta>> = [
            listing(
                "/",
                vec![file("a.txt", "/a.txt", 1), dir("nested", "/nested")],
            ),
            listing("/nested", vec![file("inner.txt", "/nested/inner.txt", 2)]),
        ]
        .into_iter()
        .collect();
        let expanded: HashSet<String> = ["/nested".to_string()].into_iter().collect();

        let rows = flatten_tree(&children, &expanded, "/", false, SortOrder::default());

        assert_eq!(rows_as_strings(&rows), ["nested", "  inner.txt", "a.txt"]);
        assert!(rows[0].expanded);
        assert_eq!(rows[1].depth, 1);
    }

    #[test]
    fn flatten_tree_skips_collapsed_directories() {
        let children: HashMap<String, Vec<FileMeta>> = [
            listing("/", vec![dir("nested", "/nested")]),
            listing("/nested", vec![file("inner.txt", "/nested/inner.txt", 2)]),
        ]
        .into_iter()
        .collect();

        let rows = flatten_tree(&children, &HashSet::new(), "/", false, SortOrder::default());

        assert_eq!(rows_as_strings(&rows), ["nested"]);
        assert!(!rows[0].expanded);
    }

    #[test]
    fn flatten_tree_hides_dotfiles_at_every_level() {
        let children: HashMap<String, Vec<FileMeta>> = [
            listing(
                "/",
                vec![dir("nested", "/nested"), file(".bashrc", "/.bashrc", 10)],
            ),
            listing("/nested", vec![file(".hidden", "/nested/.hidden", 3)]),
        ]
        .into_iter()
        .collect();
        let expanded: HashSet<String> = ["/nested".to_string()].into_iter().collect();

        let hidden_rows = flatten_tree(&children, &expanded, "/", true, SortOrder::default());
        assert_eq!(
            rows_as_strings(&hidden_rows),
            ["nested", "  .hidden", ".bashrc"]
        );

        let shown_rows = flatten_tree(&children, &expanded, "/", false, SortOrder::default());
        assert_eq!(rows_as_strings(&shown_rows), ["nested"]);
    }

    #[test]
    fn flatten_tree_sorts_each_level_on_its_own() {
        let children: HashMap<String, Vec<FileMeta>> = [
            listing(
                "/",
                vec![
                    file("small.txt", "/small.txt", 1),
                    dir("nested", "/nested"),
                    file("big.txt", "/big.txt", 9),
                ],
            ),
            listing(
                "/nested",
                vec![
                    file("b.txt", "/nested/b.txt", 1),
                    file("c.txt", "/nested/c.txt", 9),
                ],
            ),
        ]
        .into_iter()
        .collect();
        let expanded: HashSet<String> = ["/nested".to_string()].into_iter().collect();

        let rows = flatten_tree(
            &children,
            &expanded,
            "/",
            false,
            SortOrder {
                key: SortKey::Size,
                ascending: false,
            },
        );

        assert_eq!(
            rows_as_strings(&rows),
            ["nested", "  c.txt", "  b.txt", "big.txt", "small.txt"]
        );
    }
}
