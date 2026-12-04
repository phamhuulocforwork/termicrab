//! Tab strip and tab payloads.

use gpui::prelude::*;
use gpui::{Context, Entity, Render, Window, div, px};
use gpui_component::button::Button;
use gpui_component::{ActiveTheme, h_flex};
use uuid::Uuid;

use super::sftp_view::SftpView;
use super::terminal_view::TerminalView;

pub struct PlaceholderView {
    message: String,
}

impl PlaceholderView {
    pub fn new(message: impl Into<String>) -> Self {
        Self { message: message.into() }
    }
}

impl Render for PlaceholderView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .size_full()
            .flex()
            .items_center()
            .justify_center()
            .text_color(cx.theme().muted_foreground)
            .child(self.message.clone())
    }
}

pub enum TabKind {
    Terminal(Entity<TerminalView>),
    Sftp(Entity<SftpView>),
    File(Entity<PlaceholderView>),
}

pub struct AppTab {
    pub host_id: Uuid,
    pub title: String,
    pub kind: TabKind,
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
        Self { tabs: Vec::new(), active: None }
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
