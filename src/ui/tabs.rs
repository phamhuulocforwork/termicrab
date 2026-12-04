//! Tab strip and tab payloads.

use gpui::prelude::*;
use gpui::{Context, Entity, Render, Window, px};
use gpui_component::button::Button;
use gpui_component::h_flex;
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

impl gpui::EventEmitter<TabsEvent> for TabStrip {}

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
        let buttons = self
            .tabs
            .iter()
            .enumerate()
            .map(|(i, tab)| {
                h_flex()
                    .gap(px(4.))
                    .child(
                        Button::new(("tab", i))
                            .label(tab.title.clone())
                            .on_click(cx.listener(move |_this, _, _, cx| cx.emit(TabsEvent::Select(i)))),
                    )
                    .child(
                        Button::new(("close-tab", i))
                            .label("×")
                            .on_click(cx.listener(move |_this, _, _, cx| cx.emit(TabsEvent::Close(i)))),
                    )
                    .into_any()
            })
            .collect::<Vec<_>>();
        h_flex().h(px(36.)).gap(px(4.)).children(buttons)
    }
}
