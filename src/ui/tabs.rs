//! Tab strip and tab payloads.

use gpui_kit::gpui::prelude::*;
use gpui_kit::gpui::{Context, Entity, Render, Window};
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::tab::{Tab, TabBar};
use gpui_kit::component::IconName;
use uuid::Uuid;

use super::editor_view::EditorView;
use super::sftp_view::SftpView;
use super::terminal_view::TerminalView;

pub enum TabKind {
    Terminal(Entity<TerminalView>),
    Sftp(Entity<SftpView>),
    File(Entity<EditorView>),
}

pub struct AppTab {
    pub host_id: Uuid,
    pub title: String,
    pub kind: TabKind,
    /// Remote path for file tabs, so opening the same `(host, path)` focuses
    /// the existing viewer instead of creating a duplicate.
    pub file_path: Option<String>,
}

pub enum TabsEvent {
    Select(usize),
    Close(usize),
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
        let tabs = self.tabs.iter().enumerate().map(|(i, tab)| {
            let icon = match &tab.kind {
                TabKind::Terminal(_) => IconName::SquareTerminal,
                TabKind::Sftp(_) => IconName::Folder,
                TabKind::File(_) => IconName::FileText,
            };
            let close = Button::new(("close-tab", i))
                .icon(IconName::Close)
                .tooltip("Đóng tab")
                .ghost().cursor_pointer()
                .compact()
                .on_click(cx.listener(move |_this, _, _, cx| {
                    // The close button lives inside the Tab, whose own click
                    // handler selects the tab. Without this, one close click
                    // emits Close followed by Select with the stale index.
                    cx.stop_propagation();
                    cx.emit(TabsEvent::Close(i));
                }));
            let strip = cx.entity();
            Tab::new()
                .label(tab.title.clone())
                .icon(icon)
                .suffix(close)
                .on_click(move |_, _, cx| {
                    strip.update(cx, |_this, cx| cx.emit(TabsEvent::Select(i)));
                })
        });
        TabBar::new("app-tabs")
            .underline()
            .selected_index(self.active.unwrap_or(0))
            .children(tabs)
    }
}
