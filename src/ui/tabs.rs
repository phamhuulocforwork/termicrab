//! Tab strip and tab payloads.

use gpui_kit::gpui::prelude::*;
use gpui_kit::gpui::{Context, Entity, Render, Window, div};
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::tab::{Tab, TabBar};
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::component::{ActiveTheme, Icon, IconName};
use uuid::Uuid;

use super::editor_view::EditorView;
use super::sftp_view::SftpView;
use super::terminal_view::TerminalView;

pub enum TabKind {
    Terminal(Entity<TerminalView>),
    Sftp(Entity<SftpView>),
    /// A preview opened from the SFTP browser as a full tab.
    File(Entity<EditorView>),
}

pub struct AppTab {
    pub host_id: Uuid,
    pub title: String,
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
        let count = self.tabs.len();
        let tabs = self.tabs.iter().enumerate().map(|(i, tab)| {
            let icon = match &tab.kind {
                TabKind::Terminal(_) => IconName::SquareTerminal,
                TabKind::Sftp(_) => IconName::Folder,
                TabKind::File(_) => IconName::FileText,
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
            let strip = cx.entity();
            let drop_index = i;
            let mut tab_widget = Tab::new()
                .label(if tab.title.is_empty() {
                    "…".to_string()
                } else {
                    tab.title.clone()
                })
                .prefix(Icon::new(icon))
                .suffix(close)
                .group("app-tab");
            if let TabKind::Sftp(view) = &tab.kind {
                let view = view.clone();
                tab_widget = tab_widget.tooltip(move |window, cx| {
                    Tooltip::new(view.read(cx).current_path()).build(window, cx)
                });
            }
            tab_widget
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
                .on_click(move |_, _, cx| {
                    strip.update(cx, |_this, cx| cx.emit(TabsEvent::Select(i)));
                })
        });
        TabBar::new("app-tabs")
            .underline()
            .selected_index(self.active.unwrap_or(0).min(count.saturating_sub(1)))
            .children(tabs)
    }
}