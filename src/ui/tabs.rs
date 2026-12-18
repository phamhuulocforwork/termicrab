//! Tab strip and tab payloads.

use gpui_kit::gpui::prelude::*;
use gpui_kit::gpui::{
    Context, Entity, Render, StatefulInteractiveElement, Window, div, px, rgb,
};
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::component::{ActiveTheme, Icon, IconName, h_flex};
use uuid::Uuid;

use super::editor_view::EditorView;
use super::json_view::JsonView;
use super::settings_view::SettingsView;
use super::sftp_view::SftpView;
use super::terminal_view::TerminalView;

pub enum TabKind {
    Terminal(Entity<TerminalView>),
    Sftp(Entity<SftpView>),
    /// A preview opened from the SFTP browser as a full tab.
    File(Entity<EditorView>),
    Json(Entity<JsonView>),
    /// The settings panel opened as a full tab instead of the popup.
    Settings(Entity<SettingsView>),
}

pub struct AppTab {
    pub host_id: Uuid,
    pub title: String,
    /// First host tag badge color (`0xRRGGBB`), if any.
    pub accent_rgb: Option<u32>,
    pub kind: TabKind,
}

pub enum TabsEvent {
    Select(usize),
    Close(usize),
    Move { from: usize, to: usize },
}

#[derive(Clone)]
struct TabDrag {
    from: usize,
}

struct TabDragGhost;
impl Render for TabDragGhost {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
    }
}

impl gpui_kit::gpui::EventEmitter<TabsEvent> for TabStrip {}

pub struct TabStrip {
    tabs: Vec<AppTab>,
    active: Option<usize>,
}

impl Default for TabStrip {
    fn default() -> Self {
        Self::new()
    }
}

impl TabStrip {
    pub fn new() -> Self {
        Self {
            tabs: Vec::new(),
            active: None,
        }
    }

    pub fn set_tabs(&mut self, tabs: Vec<AppTab>, active: Option<usize>, cx: &mut Context<Self>) {
        self.tabs = tabs;
        self.active = active;
        cx.notify();
    }

    pub fn active(&self) -> Option<usize> {
        self.active
    }
}

impl Render for TabStrip {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let active_ix = self.active;
        let border = cx.theme().border;
        let muted = cx.theme().muted_foreground;
        let foreground = cx.theme().foreground;

        let tabs = self.tabs.iter().enumerate().map(|(i, tab)| {
            let tab_icon = match &tab.kind {
                TabKind::Terminal(_) => Icon::new(IconName::SquareTerminal),
                TabKind::Sftp(_) => Icon::new(IconName::Folder),
                TabKind::File(_) => Icon::new(IconName::FileText),
                TabKind::Json(_) => Icon::default().data(include_bytes!(
                    "../../assets/icons/braces.svg"
                )),
                TabKind::Settings(_) => Icon::new(IconName::Settings),
            };
            let is_active = active_ix == Some(i);
            let underline = tab
                .accent_rgb
                .map(rgb)
                .unwrap_or_else(|| cx.theme().primary.into());
            let title = if tab.title.is_empty() {
                "…".to_string()
            } else {
                tab.title.clone()
            };
            let close = div()
                .opacity(0.)
                .group_hover("app-tab", |style| style.opacity(1.))
                .child(
                    Button::new(("close-tab", i))
                        .icon(IconName::Close)
                        .tooltip("Close tab")
                        .ghost()
                        .cursor_pointer()
                        .compact()
                        .on_click(cx.listener(move |_this, _, _, cx| {
                            cx.stop_propagation();
                            cx.emit(TabsEvent::Close(i));
                        })),
                );
            let drop_index = i;
            let mut tab_row = h_flex()
                .id(("app-tab", i))
                .group("app-tab")
                .flex_shrink_0()
                .items_center()
                .gap(px(6.))
                .px(px(12.))
                .py(px(8.))
                .relative()
                .cursor_pointer()
                .text_sm()
                .text_color(if is_active { foreground } else { muted })
                .child(tab_icon)
                .child(
                    div()
                        .max_w(px(180.))
                        .truncate()
                        .child(title),
                )
                .child(close)
                .on_drag(TabDrag { from: drop_index }, |_, _, _, cx| {
                    cx.new(|_| TabDragGhost)
                })
                .drag_over::<TabDrag>(|style, _, _, cx| style.bg(cx.theme().drop_target))
                .on_drop(cx.listener(move |_this, drag: &TabDrag, _, cx| {
                    let to = drop_index;
                    if drag.from != to {
                        cx.emit(TabsEvent::Move {
                            from: drag.from,
                            to,
                        });
                    }
                }))
                .on_click(cx.listener(move |_, _, _, cx| {
                    cx.emit(TabsEvent::Select(i));
                }));

            if let TabKind::Sftp(view) = &tab.kind {
                let view = view.clone();
                tab_row = tab_row.tooltip(move |window, cx| {
                    Tooltip::new(view.read(cx).current_path()).build(window, cx)
                });
            }

            if is_active {
                tab_row = tab_row.child(
                    div()
                        .absolute()
                        .left_0()
                        .right_0()
                        .bottom_0()
                        .h(px(2.))
                        .bg(underline),
                );
            }

            tab_row
        });

        h_flex()
            .id("app-tabs")
            .w_full()
            .items_end()
            .gap(px(4.))
            .overflow_x_scroll()
            .border_b_1()
            .border_color(border)
            .children(tabs)
    }
}