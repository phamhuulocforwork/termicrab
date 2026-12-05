//! Host list sidebar.

use gpui_kit::gpui::prelude::*;
use gpui_kit::gpui::{Context, Entity, EventEmitter, FocusHandle, Render, Window, div, px};
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::input::{Input, InputState};
use gpui_kit::component::{ActiveTheme, Icon, IconName, h_flex, v_flex};

use crate::host::Host;

pub enum SidebarEvent {
    Add,
    Edit(Host),
    Delete(Host),
    OpenTerminal(Host),
    OpenSftp(Host),
}

impl EventEmitter<SidebarEvent> for SidebarView {}

pub struct SidebarView {
    query: Entity<InputState>,
    hosts: Vec<Host>,
    _focus: FocusHandle,
}

impl SidebarView {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        Self {
            query: cx.new(|cx| InputState::new(window, cx).placeholder("Tìm host...")),
            hosts: Vec::new(),
            _focus: cx.focus_handle(),
        }
    }

    pub fn set_hosts(&mut self, hosts: Vec<Host>, cx: &mut Context<Self>) {
        self.hosts = hosts;
        cx.notify();
    }

    fn emit_host(&self, event: SidebarEvent, cx: &mut Context<Self>) {
        cx.emit(event);
    }
}

impl Render for SidebarView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let query = self.query.read(cx).value().to_lowercase();
        let hosts: Vec<&Host> = self
            .hosts
            .iter()
            .filter(|h| {
                query.is_empty()
                    || h.name.to_lowercase().contains(&query)
                    || h.address.to_lowercase().contains(&query)
                    || h.tags.iter().any(|t| t.to_lowercase().contains(&query))
            })
            .collect();
        let muted = cx.theme().muted_foreground;
        let foreground = cx.theme().foreground;
        let border = cx.theme().border;
        let list_hover = cx.theme().list_hover;

        let items = hosts
            .into_iter()
            .enumerate()
            .map(|(i, host)| {
                let tags = if host.tags.is_empty() {
                    None
                } else {
                    Some(
                        div()
                            .text_xs()
                            .text_color(muted)
                            .child(host.tags.join(" · ")),
                    )
                };
                v_flex()
                    .gap(px(8.))
                    .px(px(8.))
                    .py(px(8.))
                    .border_b_1()
                    .border_color(border)
                    .hover(move |style| style.bg(list_hover))
                    .child(
                        v_flex()
                            .gap(px(4.))
                            .child(
                                div()
                                    .text_sm()
                                    .text_color(foreground)
                                    .child(host.name.clone()),
                            )
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(muted)
                                    .child(format!("{}@{}:{}", host.username, host.address, host.port)),
                            )
                            .when_some(tags, |this, tags| this.child(tags)),
                    )
                    .child(
                        h_flex()
                            .gap(px(6.))
                            .child(Button::new(("term", i)).label("Terminal").icon(IconName::SquareTerminal).compact().on_click(cx.listener({
                                let host = host.clone();
                                move |this, _, _, cx| this.emit_host(SidebarEvent::OpenTerminal(host.clone()), cx)
                            })))
                            .child(Button::new(("sftp", i)).label("SFTP").icon(IconName::FolderOpen).compact().on_click(cx.listener({
                                let host = host.clone();
                                move |this, _, _, cx| this.emit_host(SidebarEvent::OpenSftp(host.clone()), cx)
                            }))),
                    )
                    .child(
                        h_flex()
                            .gap(px(6.))
                            .child(Button::new(("edit", i)).label("Sửa").icon(IconName::Settings2).ghost().compact().on_click(cx.listener({
                                let host = host.clone();
                                move |this, _, _, cx| this.emit_host(SidebarEvent::Edit(host.clone()), cx)
                            })))
                            .child(Button::new(("del", i)).label("Xoá").icon(IconName::Delete).danger().compact().on_click(cx.listener({
                                let host = host.clone();
                                move |this, _, _, cx| this.emit_host(SidebarEvent::Delete(host.clone()), cx)
                            }))),
                    )
                    .into_any()
            })
            .collect::<Vec<_>>();

        v_flex()
            .w(px(280.))
            .h_full()
            .p(px(12.))
            .gap(px(8.))
            .border_r_1()
            .border_color(cx.theme().border)
            .bg(cx.theme().sidebar)
            .child(
                h_flex()
                    .items_center()
                    .justify_between()
                    .gap(px(8.))
                    .child(div().text_xs().text_color(muted).child("Hosts"))
                    .child(
                        Button::new("add-host")
                            .label("Thêm host")
                            .icon(IconName::Plus)
                            .primary()
                            .compact()
                            .on_click(cx.listener(|this, _, _, cx| this.emit_host(SidebarEvent::Add, cx))),
                    ),
            )
            .child(Input::new(&self.query).prefix(Icon::new(IconName::Search)))
            .child(div().id("sidebar-scroll").flex_1().min_h_0().overflow_y_scroll().children(items))
    }
}
