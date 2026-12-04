//! Host list sidebar.

use gpui::prelude::*;
use gpui::{Context, Entity, EventEmitter, FocusHandle, Render, Window, div, px};
use gpui_component::button::{Button, ButtonVariants};
use gpui_component::input::{Input, InputState};
use gpui_component::{ActiveTheme, h_flex, v_flex};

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
        let items = hosts
            .into_iter()
            .enumerate()
            .map(|(i, host)| {
                v_flex()
                    .gap(px(4.))
                    .p(px(8.))
                    .border_b_1()
                    .border_color(cx.theme().border)
                    .child(
                        div()
                            .text_color(cx.theme().foreground)
                            .child(host.name.clone())
                            .child(div().text_color(cx.theme().muted_foreground).child(format!("{}@{}:{}", host.username, host.address, host.port))),
                    )
                    .child(
                        h_flex()
                            .gap(px(6.))
                            .child(Button::new(("term", i)).label("Terminal").on_click(cx.listener({
                                let host = host.clone();
                                move |this, _, _, cx| this.emit_host(SidebarEvent::OpenTerminal(host.clone()), cx)
                            })))
                            .child(Button::new(("sftp", i)).label("SFTP").on_click(cx.listener({
                                let host = host.clone();
                                move |this, _, _, cx| this.emit_host(SidebarEvent::OpenSftp(host.clone()), cx)
                            })))
                            .child(Button::new(("edit", i)).label("Sửa").on_click(cx.listener({
                                let host = host.clone();
                                move |this, _, _, cx| this.emit_host(SidebarEvent::Edit(host.clone()), cx)
                            })))
                            .child(Button::new(("del", i)).label("Xoá").on_click(cx.listener({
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
            .gap(px(10.))
            .border_r_1()
            .border_color(cx.theme().border)
            .bg(cx.theme().sidebar)
            .child(Input::new(&self.query))
            .child(Button::new("add-host").label("+ Thêm host").primary().on_click(cx.listener(|this, _, _, cx| this.emit_host(SidebarEvent::Add, cx))))
            .child(div().id("sidebar-scroll").flex_1().overflow_y_scroll().children(items))
    }
}
