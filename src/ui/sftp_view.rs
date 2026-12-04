//! Integrated SFTP file browser.

use std::sync::{
    Arc,
    atomic::{AtomicU64, Ordering},
};

use gpui::prelude::*;
use gpui::{Context, Entity, EventEmitter, MouseButton, MouseDownEvent, Render, Window, div, px};
use gpui_component::button::{Button, ButtonVariants};
use gpui_component::input::{Input, InputEvent, InputState};
use gpui_component::{ActiveTheme, IconName, h_flex, v_flex};
use tokio_util::sync::CancellationToken;

use crate::ssh::sftp::TransferProgress;
use crate::ssh::{FileMeta, SftpClient, join_remote};

pub enum SftpEvent {
    OpenFile(String),
}

fn sort_entries(entries: &mut [FileMeta]) {
    entries.sort_by(|a, b| {
        b.is_dir
            .cmp(&a.is_dir)
            .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
    });
}

fn parent_of(path: &str) -> String {
    match path.rfind('/') {
        Some(0) => "/".to_string(),
        Some(i) => path[..i].to_string(),
        None => ".".to_string(),
    }
}

/// Human-readable size for the fixed-width size column.
fn format_size(bytes: u64) -> String {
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
    path: String,
    path_input: Entity<InputState>,
    name_input: Entity<InputState>,
    entries: Vec<FileMeta>,
    hidden: bool,
    error: Option<String>,
    transfer: Option<TransferState>,
    confirm_delete: Option<String>,
    scroll: gpui::UniformListScrollHandle,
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
            entries: Vec::new(),
            hidden: false,
            error: None,
            transfer: None,
            confirm_delete: None,
            scroll: gpui::UniformListScrollHandle::new(),
        };
        this.load(start_path, window, cx);
        this
    }

    pub fn current_path(&self) -> String {
        self.path.clone()
    }

    fn load(&mut self, path: String, window: &mut Window, cx: &mut Context<Self>) {
        self.path_input
            .update(cx, |input, cx| input.set_value(&path, window, cx));
        self.load_task(path, cx);
    }

    fn load_task(&mut self, path: String, cx: &mut Context<Self>) {
        let client = self.client.clone();
        let load_path = path.clone();
        cx.spawn(async move |this, cx| {
            let result = tokio::spawn(async move { client.list_dir(&load_path).await }).await;
            let _ = this.update(cx, |this, cx| {
                match result {
                    Ok(Ok(entries)) => {
                        this.path = path;
                        this.error = None;
                        this.entries = entries;
                        sort_entries(&mut this.entries);
                    }
                    Ok(Err(err)) => this.error = Some(err.to_string()),
                    Err(err) => this.error = Some(err.to_string()),
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn open(&mut self, entry: &FileMeta, window: &mut Window, cx: &mut Context<Self>) {
        if entry.is_dir {
            self.load(entry.path.clone(), window, cx);
        } else {
            cx.emit(SftpEvent::OpenFile(entry.path.clone()));
        }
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

    fn download(&mut self, entry: FileMeta, cx: &mut Context<Self>) {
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
                    this.error = Some(err.to_string());
                }
                let path = this.path.clone();
                this.load_task(path, cx);
                cx.notify();
            });
        })
        .detach();
    }

    fn upload(&mut self, cx: &mut Context<Self>) {
        let client = self.client.clone();
        let dir = self.path.clone();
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
                    this.error = Some(err.to_string());
                }
                let path = this.path.clone();
                this.load_task(path, cx);
                cx.notify();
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
                    this.error = Some(err.to_string());
                }
                let path = this.path.clone();
                this.load_task(path, cx);
                cx.notify();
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

impl EventEmitter<SftpEvent> for SftpView {}

impl Render for SftpView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl gpui::IntoElement {
        let error = self.error.clone();
        let transfer = self.transfer.clone();
        let this = cx.entity();
        let entries: Vec<FileMeta> = self
            .entries
            .iter()
            .filter(|e| self.hidden || !e.name.starts_with('.'))
            .cloned()
            .collect();
        let hidden = self.hidden;

        let list = v_flex().id("sftp-list").flex_1().overflow_hidden().child(
            gpui::uniform_list("sftp-entries", entries.len(), move |range, window, app| {
                let muted = app.theme().muted_foreground;
                let accent = app.theme().accent;
                let border = app.theme().border;
                let list_hover = app.theme().list_hover;
                range
                    .map(|ix| {
                        let entry = entries[ix].clone();
                        let row = h_flex()
                            .id(("sftp-entry", ix))
                            .items_center()
                            .gap(px(8.))
                            .px(px(12.))
                            .py(px(6.))
                            .border_b_1()
                            .border_color(border)
                            .hover(|style| style.bg(list_hover))
                            .on_mouse_down(MouseButton::Left, window.listener_for(&this, {
                                let entry = entry.clone();
                                move |this: &mut SftpView, event: &MouseDownEvent, window, cx| {
                                    if event.click_count >= 2 {
                                        let entry = entry.clone();
                                        this.open(&entry, window, cx);
                                    }
                                }
                            }))
                            .child(
                                div()
                                    .w(px(32.))
                                    .text_xs()
                                    .text_color(if entry.is_dir { accent } else { muted })
                                    .child(if entry.is_dir { "DIR" } else { "·" }),
                            )
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .text_sm()
                                    .child(entry.name.clone()),
                            )
                            .child(
                                div()
                                    .w(px(88.))
                                    .text_right()
                                    .text_xs()
                                    .text_color(muted)
                                    .child(format_size(entry.len)),
                            )
                            .child(
                                h_flex()
                                    .w(px(120.))
                                    .gap(px(4.))
                                    .child(
                                        Button::new(("sftp-download", ix))
                                            .icon(IconName::ArrowDown)
                                            .tooltip("Tải xuống")
                                            .ghost()
                                            .compact()
                                            .on_click(window.listener_for(&this, {
                                                let entry = entry.clone();
                                                move |this: &mut SftpView, _, _window, cx| {
                                                    this.download(entry.clone(), cx);
                                                }
                                            })),
                                    )
                                    .when(!entry.is_dir, |actions| {
                                        actions
                                            .child(
                                                Button::new(("sftp-rename", ix))
                                                    .icon(IconName::Replace)
                                                    .tooltip("Đổi tên")
                                                    .ghost()
                                                    .compact()
                                                    .on_click(window.listener_for(&this, {
                                                        let entry = entry.clone();
                                                        move |this: &mut SftpView, _, _, cx| {
                                                            let name = this.name_input.read(cx).value().trim().to_string();
                                                            if name.is_empty() {
                                                                this.error = Some("Nhập tên mới".to_string());
                                                                cx.notify();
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
                                                    .icon(IconName::Delete)
                                                    .tooltip("Xoá")
                                                    .ghost()
                                                    .compact()
                                                    .on_click(window.listener_for(&this, {
                                                        let entry = entry.clone();
                                                        move |this: &mut SftpView, _, _, cx| {
                                                            if this.confirm_delete.as_deref() == Some(entry.path.as_str()) {
                                                                let path = entry.path.clone();
                                                                this.confirm_delete = None;
                                                                this.mutate(FileOp::Delete(path), cx);
                                                            } else {
                                                                this.confirm_delete = Some(entry.path.clone());
                                                                cx.notify();
                                                            }
                                                        }
                                                    })),
                                            )
                                    }),
                            );
                        row
                    })
                    .collect::<Vec<_>>()
            })
            .track_scroll(self.scroll.clone())
            .with_horizontal_sizing_behavior(gpui::ListHorizontalSizingBehavior::Unconstrained),
        );

        let mut root = v_flex()
            .id("sftp-view")
            .size_full()
            .gap_2()
            .p_3()
            .child(
                h_flex()
                    .items_center()
                    .gap(px(8.))
                    .child(
                        Button::new("sftp-up")
                            .icon(IconName::ChevronUp)
                            .tooltip("Lên thư mục cha")
                            .ghost()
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
                            .ghost()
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
                            .ghost()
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
                            .tooltip("Tải lên")
                            .ghost()
                            .compact()
                            .on_click(cx.listener(|this, _, _, cx| this.upload(cx))),
                    )
                    .child(
                        Button::new("sftp-mkdir")
                            .icon(IconName::Folder)
                            .tooltip("Tạo thư mục")
                            .ghost()
                            .compact()
                            .on_click(cx.listener(|this, _, _, cx| {
                                let name = this.name_input.read(cx).value().trim().to_string();
                                if name.is_empty() {
                                    this.error = Some("Nhập tên thư mục".to_string());
                                    cx.notify();
                                    return;
                                }
                                let path = this.path.clone();
                                let target = join_remote(&path, &name);
                                this.mutate(FileOp::Mkdir(target), cx);
                            })),
                    ),
            )
            .child(list);

        if let Some(path) = &self.confirm_delete {
            root = root.child(
                div()
                    .px(px(12.))
                    .text_xs()
                    .text_color(cx.theme().warning)
                    .child(format!("Bấm Delete lần nữa để xoá {}", path)),
            );
        }
        if let Some(error) = error {
            root = root.child(
                div()
                    .px(px(12.))
                    .text_xs()
                    .text_color(cx.theme().danger)
                    .child(error),
            );
        }
        if let Some(state) = transfer {
            root = root.child(
                h_flex()
                    .gap(px(8.))
                    .px(px(12.))
                    .text_xs()
                    .child(state.label)
                    .child(format!(
                        "{}/{}",
                        state.done.load(Ordering::Relaxed),
                        state.total
                    ))
                    .child(
                        Button::new("sftp-cancel")
                            .label("Cancel")
                            .on_click(cx.listener(|this, _, _, cx| {
                                if let Some(state) = &this.transfer {
                                    state.cancel.cancel();
                                }
                                cx.notify();
                            })),
                    ),
            );
        }
        root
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
        sort_entries(&mut entries);
        assert_eq!(entries[0].name, "b");
        assert_eq!(entries[1].name, "a.txt");
        assert_eq!(entries[2].name, "z.txt");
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
}
