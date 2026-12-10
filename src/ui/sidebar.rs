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
            query: cx.new(|cx| InputState::new(window, cx).placeholder("Search hosts...")),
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
        let has_hosts = !self.hosts.is_empty();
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
                    .py(px(8.))
                    .border_b_1()
                    .border_color(border)
                    .child(
                        v_flex()
                            .gap(px(4.))
                            .child(
                                div()
                                    .min_w_0()
                                    .truncate()
                                    .text_sm()
                                    .text_color(foreground)
                                    .child(host.name.clone()),
                            )
                            .child(
                                div()
                                    .min_w_0()
                                    .truncate()
                                    .text_xs()
                                    .text_color(muted)
                                    .child(format!(
                                        "{}@{}:{}",
                                        host.username, host.address, host.port
                                    )),
                            )
                            .when_some(tags, |this, tags| this.child(tags)),
                    )
                    .child(
                        h_flex()
                            .gap(px(8.))
                            .child(
                                div()
                                    .debug_selector(move || format!("#host-action-terminal-{i}"))
                                    .child(
                                        Button::new(("term", i))
                                            .icon(gpui_kit::assets::IconName::SquareTerminal)
                                            .tooltip("Open terminal")
                                            .ghost().cursor_pointer()
                                            .compact()
                                            .on_click(cx.listener({
                                                let host = host.clone();
                                                move |this, _, _, cx| {
                                                    this.emit_host(
                                                        SidebarEvent::OpenTerminal(host.clone()),
                                                        cx,
                                                    )
                                                }
                                            })),
                                    ),
                            )
                            .child(
                                div()
                                    .debug_selector(move || format!("#host-action-sftp-{i}"))
                                    .child(
                                        Button::new(("sftp", i))
                                            .icon(gpui_kit::assets::IconName::FolderOpen)
                                            .tooltip("Browse SFTP")
                                            .ghost().cursor_pointer()
                                            .compact()
                                            .on_click(cx.listener({
                                                let host = host.clone();
                                                move |this, _, _, cx| {
                                                    this.emit_host(
                                                        SidebarEvent::OpenSftp(host.clone()),
                                                        cx,
                                                    )
                                                }
                                            })),
                                    ),
                            )
                            .child(
                                div()
                                    .debug_selector(move || format!("#host-action-edit-{i}"))
                                    .child(
                                        Button::new(("edit", i))
                                            .icon(gpui_kit::assets::IconName::SquarePen)
                                            .tooltip("Edit host")
                                            .ghost().cursor_pointer()
                                            .compact()
                                            .on_click(cx.listener({
                                                let host = host.clone();
                                                move |this, _, _, cx| {
                                                    this.emit_host(
                                                        SidebarEvent::Edit(host.clone()),
                                                        cx,
                                                    )
                                                }
                                            })),
                                    ),
                            )
                            .child(
                                div()
                                    .debug_selector(move || format!("#host-action-delete-{i}"))
                                    .child(
                                        Button::new(("del", i))
                                            .icon(gpui_kit::assets::IconName::Trash)
                                            .tooltip("Delete host")
                                            .danger().cursor_pointer()
                                            .compact()
                                            .on_click(cx.listener({
                                                let host = host.clone();
                                                move |this, _, _, cx| {
                                                    this.emit_host(
                                                        SidebarEvent::Delete(host.clone()),
                                                        cx,
                                                    )
                                                }
                                            })),
                                    ),
                            ),
                    )
                    .into_any()
            })
            .collect::<Vec<_>>();

        let list = if items.is_empty() {
            let message = if has_hosts {
                "No hosts match your search."
            } else {
                "No hosts yet."
            };
            div()
                .py(px(16.))
                .text_sm()
                .text_color(muted)
                .child(message)
        } else {
            div().children(items)
        };

        v_flex()
            .w(px(280.))
            .h_full()
            .p(px(16.))
            .gap(px(12.))
            .border_r_1()
            .border_color(cx.theme().border)
            .bg(cx.theme().sidebar)
            .child(
                h_flex()
                    .justify_between()
                    .child(div().text_xs().text_color(muted).child("Hosts"))
                    .child(
                        Button::new("add-host")
                            .label("Add host")
                            .icon(IconName::Plus)
                            .primary().cursor_pointer()
                            .compact()
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.emit_host(SidebarEvent::Add, cx)
                            })),
                    ),
            )
            .child(Input::new(&self.query).prefix(Icon::new(IconName::Search)))
            .child(
                div()
                    .id("sidebar-scroll")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .child(list),
            )
    }
}
