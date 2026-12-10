//! Integrated SFTP file browser: a lazily expanded directory tree whose files
//! open in a floating preview window instead of a tab.

use std::{
    cell::Cell,
    collections::{HashMap, HashSet},
    rc::Rc,
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
};

use gpui_kit::gpui::prelude::*;
use gpui_kit::gpui::{
    Bounds, Context, Entity, EventEmitter, MouseButton, MouseDownEvent, Pixels, Render, Window,
    anchored, deferred, div, px,
};
use gpui_kit::component::button::{Button, ButtonVariant, ButtonVariants};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::notification::Notification;
use gpui_kit::component::progress::Progress;
use gpui_kit::component::WindowExt as _;
use gpui_kit::component::{ActiveTheme, Icon, IconName, Sizable, h_flex, v_flex};
use tokio_util::sync::CancellationToken;

use crate::ssh::sftp::TransferProgress;
use crate::ssh::{FileMeta, SftpClient, join_remote};
use crate::ui::editor_view::EditorView;
use crate::ui::file_icons::{file_kind, icon_color, icon_for};
use crate::ui::file_popup::FilePopup;

/// Requests the browser makes to its owner (the workspace), which is the only
/// place that can create tabs.
pub enum SftpEvent {
    /// The preview window asked to continue as a tab, handing over the editor it
    /// already loaded so the search box and the followed position stay put.
    OpenFileInTab {
        name: String,
        editor: Entity<EditorView>,
    },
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
    /// The single floating preview window, if one is open.
    popup: Option<Entity<FilePopup>>,
    /// Bounds of the browser area in window coordinates, refreshed every frame
    /// so a maximized popup fills exactly this pane.
    content_bounds: Rc<Cell<Option<Bounds<Pixels>>>>,
}

impl SftpView {
    pub fn new(
        client: SftpClient,
        start_path: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let path_input = cx.new(|cx| InputState::new(window, cx).default_value(&start_path));
        let name_input = cx.new(|cx| InputState::new(window, cx).placeholder("Name"));
        cx.subscribe_in(&path_input, window, |this, _, event: &InputEvent, window, cx| {
            if matches!(event, InputEvent::PressEnter { .. }) {
                let path = this.path_input.read(cx).value().trim().to_string();
                this.load(path, window, cx);
            }
        })
        .detach();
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
            popup: None,
            content_bounds: Rc::new(Cell::new(None)),
        };
        this.load(start_path, window, cx);
        this
    }

    pub fn current_path(&self) -> String {
        self.path.clone()
    }

    /// Queue an error toast. The id is fixed, so a second failure replaces the
    /// first instead of stacking duplicates.
    fn notify_error(&mut self, message: impl Into<String>, cx: &mut Context<Self>) {
        self.pending_notices.push(
            Notification::error(message.into())
                .title("Lỗi SFTP")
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
                .title("Xoá mục này?")
                .description(format!("{} sẽ bị xoá vĩnh viễn.", path))
                .ok_text("Xoá")
                .ok_variant(ButtonVariant::Danger)
                .cancel_text("Huỷ")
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
        self.spawn_list(path, cx);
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
        if let Some(popup) = self.popup.clone() {
            let entry = entry.clone();
            let client = self.client.clone();
            popup.update(cx, |popup, cx| popup.show(entry, client, window, cx));
            return;
        }
        let owner = cx.entity();
        let client = self.client.clone();
        let entry = entry.clone();
        self.popup = Some(cx.new(move |cx| FilePopup::new(owner, client, entry, window, cx)));
        cx.notify();
    }

    /// Called by the preview window's close button.
    pub(crate) fn close_preview(&mut self, cx: &mut Context<Self>) {
        self.popup = None;
        cx.notify();
    }

    /// Called by the preview window's "open in tab" button: the popup closes and
    /// the workspace installs the already-loaded editor as a new tab.
    pub(crate) fn open_preview_in_tab(
        &mut self,
        entry: FileMeta,
        editor: Entity<EditorView>,
        cx: &mut Context<Self>,
    ) {
        self.popup = None;
        cx.emit(SftpEvent::OpenFileInTab {
            name: entry.name,
            editor,
        });
        cx.notify();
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
        let rows = flatten_tree(&self.children, &self.expanded, &self.path, self.hidden, self.sort);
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
                    "Thư mục chỉ có file ẩn — bấm nút con mắt để hiện."
                } else {
                    "Thư mục trống."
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
                    let muted = app.theme().muted_foreground;
                    let accent = app.theme().accent;
                    let border = app.theme().border;
                    let list_hover = app.theme().list_hover;
                    let list_active = app.theme().list_active;
                    range
                        .map(|ix| {
                            let TreeRow { entry, depth, expanded } = rows[ix].clone();
                            let is_selected = entry.is_dir
                                && selected_dir.as_deref() == Some(entry.path.as_str());
                            let kind = file_kind(&entry.name, entry.is_dir);
                            let tint = icon_color(kind, accent, muted);
                            let type_icon = icon_for(kind, expanded);
                            h_flex()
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
                                        if event.click_count >= 2 {
                                            let entry = entry.clone();
                                            this.open(&entry, window, cx);
                                        } else if entry.is_dir {
                                            this.selected_dir = Some(entry.path.clone());
                                            cx.notify();
                                        }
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
                                                        .when(entry.is_dir, |this| {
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
                                                .child(
                                                    Icon::new(type_icon)
                                                        .with_size(px(16.))
                                                        .text_color(tint),
                                                )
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
                                                .tooltip("Tải xuống")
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
                                                                .tooltip("Xem nội dung")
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
                                                .child(
                                                    Button::new(("sftp-rename", ix))
                                                        .icon(gpui_kit::assets::IconName::SquarePen)
                                                        .tooltip("Đổi tên")
                                                        .ghost().cursor_pointer()
                                                        .compact()
                                                        .on_click(window.listener_for(&entity, {
                                                            let entry = entry.clone();
                                                            move |this: &mut SftpView, _, _, cx| {
                                                                let name = this.name_input.read(cx).value().trim().to_string();
                                                                if name.is_empty() {
                                                                    this.notify_error("Nhập tên mới", cx);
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
                                                        .tooltip("Xoá")
                                                        .ghost().cursor_pointer()
                                                        .compact()
                                                        .on_click(window.listener_for(&entity, {
                                                            let entry = entry.clone();
                                                            move |this: &mut SftpView, _, window, cx| {
                                                                this.confirm_delete_entry(entry.clone(), window, cx);
                                                            }
                                                        })),
                                                )
                                        }),
                                )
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
            // Empty column so "Tên" lines up with the icons in the rows.
            .child(div().w(px(32.)))
            .child(
                div()
                    .id("sftp-sort-name")
                    .flex_1()
                    .min_w_0()
                    .cursor_pointer()
                    .hover(|style| style.bg(header_hover))
                    .child(format!("Tên{}", sort_arrow(SortKey::Name)))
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
                    .child(format!("Kích thước{}", sort_arrow(SortKey::Size)))
                    .on_click(cx.listener(|this, _, _, cx| this.toggle_sort(SortKey::Size, cx))),
            )
            .child(div().w(px(152.)));

        let target = self.target_dir();
        let mut root = v_flex()
            .id("sftp-view")
            .debug_selector(|| "#sftp-view".to_string())
            .size_full()
            .gap_2()
            .p(px(16.))
            .child(
                h_flex()
                    .items_center()
                    .gap(px(8.))
                    .child(
                        Button::new("sftp-up")
                            .icon(IconName::ChevronUp)
                            .tooltip("Lên thư mục cha")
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
                            .on_click(cx.listener(|this, _, window, cx| {
                                let path = this.path.clone();
                                this.load(path, window, cx);
                            })),
                    )
                    .child(
                        Button::new("sftp-hidden")
                            .icon(if hidden { IconName::Eye } else { IconName::EyeOff })
                            .tooltip(if hidden {
                                "Đang hiện file ẩn"
                            } else {
                                "Đang ẩn file ẩn"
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
                h_flex()
                    .items_center()
                    .gap(px(8.))
                    .child(
                        div()
                            .text_xs()
                            .text_color(cx.theme().muted_foreground)
                            .child("Tên:"),
                    )
                    .child(div().flex_1().min_w_0().child(Input::new(&self.name_input)))
                    .child(
                        Button::new("sftp-upload")
                            .icon(IconName::ArrowUp)
                            .tooltip(format!("Tải lên vào {target}"))
                            .ghost().cursor_pointer()
                            .compact()
                            .on_click(cx.listener(|this, _, _, cx| this.upload(cx))),
                    )
                    .child(
                        Button::new("sftp-mkdir")
                            .icon(IconName::Folder)
                            .tooltip(format!("Tạo thư mục trong {target}"))
                            .ghost().cursor_pointer()
                            .compact()
                            .on_click(cx.listener(|this, _, _, cx| {
                                let name = this.name_input.read(cx).value().trim().to_string();
                                if name.is_empty() {
                                    this.notify_error("Nhập tên thư mục", cx);
                                    return;
                                }
                                let path = this.target_dir();
                                let target = join_remote(&path, &name);
                                this.mutate(FileOp::Mkdir(target), cx);
                            })),
                    ),
            )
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

        // The preview floats above the tree: `deferred` paints it after every
        // ancestor, and `anchored` positions it in window coordinates so the
        // browser underneath stays clickable.
        // Hand the current pane bounds to the popup before it renders, so a
        // maximized popup tracks window resizes without any extra plumbing.
        let bounds = self.content_bounds.get();
        let popup = self.popup.clone().map(|popup| {
            popup.update(cx, |popup, _| popup.set_content_bounds(bounds));
            let origin = popup.read(cx).origin();
            deferred(anchored().position(origin).child(popup)).with_priority(1)
        });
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
        if let Some(popup) = popup {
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
