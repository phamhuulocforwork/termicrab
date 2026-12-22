//! Host list sidebar.

use std::collections::{HashMap, HashSet};
use std::time::Duration;

use gpui_kit::assets::IconName as AssetIconName;
use gpui_kit::gpui::prelude::*;
use gpui_kit::gpui::{
    Animation, AnimationExt, AnyElement, Context, Entity, EventEmitter, FocusHandle, Hsla, Render,
    StatefulInteractiveElement, Window, div, px,
};
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::input::{Input, InputState};
use gpui_kit::component::{ActiveTheme, Icon, IconName, h_flex, v_flex};
use uuid::Uuid;

use crate::host::{Host, HostTag};

pub enum SidebarEvent {
    Add,
    /// Open the add-host dialog for a specific list position (gap index).
    InsertHost(usize),
    Settings,
    Edit(Host),
    Delete(Host),
    OpenTerminal(Host),
    OpenSftp(Host),
    /// Vault host order after a drag-and-drop reorder.
    Reorder(Vec<Uuid>),
}

impl EventEmitter<SidebarEvent> for SidebarView {}

/// Connection state shown as a dot on a host card.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum HostStatus {
    #[default]
    Unknown,
    Connecting,
    Online,
    Offline,
}

#[derive(Clone)]
struct HostCardDrag {
    host_id: Uuid,
}

struct HostCardDragGhost;
impl Render for HostCardDragGhost {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
    }
}

pub struct SidebarView {
    query: Entity<InputState>,
    hosts: Vec<Host>,
    active_host_id: Option<Uuid>,
    host_statuses: HashMap<Uuid, HostStatus>,
    /// Per-card toggle to show full IPv4 (in-memory only).
    reveal_address: HashSet<Uuid>,
    _focus: FocusHandle,
}

impl SidebarView {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        Self {
            query: cx.new(|cx| InputState::new(window, cx).placeholder("Search hosts...")),
            hosts: Vec::new(),
            active_host_id: None,
            host_statuses: HashMap::new(),
            reveal_address: HashSet::new(),
            _focus: cx.focus_handle(),
        }
    }

    pub fn set_hosts(&mut self, hosts: Vec<Host>, cx: &mut Context<Self>) {
        self.hosts = hosts;
        cx.notify();
    }

    pub fn set_active_host(&mut self, host_id: Option<Uuid>, cx: &mut Context<Self>) {
        if self.active_host_id != host_id {
            self.active_host_id = host_id;
            cx.notify();
        }
    }

    pub fn set_host_statuses(
        &mut self,
        statuses: HashMap<Uuid, HostStatus>,
        cx: &mut Context<Self>,
    ) {
        if self.host_statuses != statuses {
            self.host_statuses = statuses;
            cx.notify();
        }
    }

    fn emit_host(&self, event: SidebarEvent, cx: &mut Context<Self>) {
        cx.emit(event);
    }

    fn reorder_host_to(&self, from_id: Uuid, boundary: usize, cx: &mut Context<Self>) {
        let order: Vec<Uuid> = self.hosts.iter().map(|h| h.id).collect();
        if let Some(order) = reorder_order(&order, from_id, boundary) {
            self.emit_host(SidebarEvent::Reorder(order), cx);
        }
    }

    /// Gap between two host cards: hover shows an inline insert button when
    /// `insertable`, a card drag always shows the drop zone.
    fn host_gap(
        boundary: usize,
        filter_active: bool,
        insertable: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let muted = cx.theme().muted_foreground;
        let primary = cx.theme().primary;
        let line = |color: Hsla| {
            div()
                .flex_1()
                .border_t_2()
                .border_dashed()
                .border_color(color)
        };

        let gap = div()
            .id(("host-gap", boundary))
            .relative()
            .h(px(16.))
            .w_full();
        if filter_active {
            return gap.into_any_element();
        }

        gap.when(insertable, |gap| {
            gap.child(
                h_flex()
                    .absolute()
                    .inset_0()
                    .items_center()
                    .opacity(0.)
                    .hover(|style| style.opacity(1.))
                    .child(line(muted))
                    .child(
                        div()
                            .id(("host-gap-insert", boundary))
                            .flex_shrink_0()
                            .cursor_pointer()
                            .text_color(muted)
                            .child(Icon::new(AssetIconName::CirclePlus).size(px(14.)))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.emit_host(SidebarEvent::InsertHost(boundary), cx);
                            })),
                    )
                    .child(line(muted)),
            )
        })
        .child(
            h_flex()
                .absolute()
                .inset_0()
                .items_center()
                .opacity(0.)
                .drag_over::<HostCardDrag>(|style, _, _, _| style.opacity(1.))
                .child(line(primary))
                .child(
                    div().flex_shrink_0().text_color(primary).child(
                        Icon::default()
                            .data(include_bytes!(
                                "../../assets/icons/arrows-from-axis-dashed-horizontal.svg"
                            ))
                            .size(px(14.)),
                    ),
                )
                .child(line(primary)),
        )
        .on_drop(cx.listener(move |this, drag: &HostCardDrag, _, cx| {
            this.reorder_host_to(drag.host_id, boundary, cx);
        }))
        .into_any_element()
    }
}

fn mask_ipv4_address(address: &str) -> String {
    if let Ok(ip) = address.parse::<std::net::Ipv4Addr>() {
        let octets = ip.octets();
        return format!("***.***.***.{}", octets[3]);
    }
    address.to_string()
}

fn format_endpoint(host: &Host, reveal: bool) -> String {
    let address = if reveal {
        host.address.as_str()
    } else {
        &mask_ipv4_address(&host.address)
    };
    format!("{}@{}:{}", host.username, address, host.port)
}

fn tag_badge(tag: &HostTag) -> impl IntoElement {
    let color = tag.color.rgba();
    h_flex()
        .flex_shrink_0()
        .items_center()
        .px(px(6.))
        .py(px(2.))
        .rounded(px(4.))
        .bg(color.opacity(0.18))
        .text_xs()
        .font_weight(gpui_kit::gpui::FontWeight::MEDIUM)
        .text_color(color)
        .child(tag.name.clone())
}

/// New host order after dropping `from_id` on the gap at `boundary`
/// (gap indices run from 0 before the first card to len after the last).
fn reorder_order(order: &[Uuid], from_id: Uuid, boundary: usize) -> Option<Vec<Uuid>> {
    let from = order.iter().position(|id| *id == from_id)?;
    let boundary = boundary.min(order.len());
    let to = if from < boundary { boundary - 1 } else { boundary };
    if to == from {
        return None;
    }
    let mut order = order.to_vec();
    let id = order.remove(from);
    order.insert(to, id);
    Some(order)
}

impl Render for SidebarView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let query = self.query.read(cx).value().to_lowercase();
        let filter_active = !query.is_empty();
        let has_hosts = !self.hosts.is_empty();
        let hosts: Vec<&Host> = self
            .hosts
            .iter()
            .filter(|h| {
                query.is_empty()
                    || h.name.to_lowercase().contains(&query)
                    || h.address.to_lowercase().contains(&query)
                    || h.tags.iter().any(|t| t.name.to_lowercase().contains(&query))
            })
            .collect();
        let muted = cx.theme().muted_foreground;
        let foreground = cx.theme().foreground;
        let border = cx.theme().border;
        let surface = cx.theme().sidebar;
        let surface_alt = cx.theme().secondary;
        let accent_border = cx.theme().primary;
        let success = cx.theme().success;
        let danger = cx.theme().danger;
        let primary = cx.theme().primary;

        let cards = hosts
            .into_iter()
            .enumerate()
            .map(|(i, host)| {
                let host_id = host.id;
                let reveal = self.reveal_address.contains(&host_id);
                let is_ipv4 = host.address.parse::<std::net::Ipv4Addr>().is_ok();
                let is_active = self.active_host_id == Some(host_id);
                let first_tag = host.tags.first();
                let status = self
                    .host_statuses
                    .get(&host_id)
                    .copied()
                    .unwrap_or_default();
                let status_color = match status {
                    HostStatus::Online => success,
                    HostStatus::Offline => danger,
                    HostStatus::Connecting => primary,
                    HostStatus::Unknown => muted.opacity(0.4),
                };

                let name_row = h_flex()
                    .gap(px(6.))
                    .items_center()
                    .min_w_0()
                    .flex_1()
                    .when_some(first_tag, |this, tag| this.child(tag_badge(tag)))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_sm()
                            .font_weight(gpui_kit::gpui::FontWeight::MEDIUM)
                            .text_color(foreground)
                            .child(host.name.clone()),
                    )
                    .child({
                        let ping = matches!(
                            status,
                            HostStatus::Online | HostStatus::Connecting
                        );
                        div()
                            .id(("host-status", i))
                            .relative()
                            .size(px(8.))
                            .flex_shrink_0()
                            .when(ping, |dot| {
                                dot.child(
                                    div().absolute().rounded_full().bg(status_color).with_animation(
                                        ("host-status-ping", i),
                                        Animation::new(Duration::from_secs(1))
                                            .repeat()
                                            .with_easing(gpui_kit::gpui::ease_out_quint()),
                                        move |ring, delta| {
                                            let size = 8.0 + 8.0 * delta;
                                            ring.size(px(size))
                                                .left(px((8.0 - size) / 2.0))
                                                .top(px((8.0 - size) / 2.0))
                                                .bg(status_color.opacity(1.0 - delta))
                                        },
                                    ),
                                )
                            })
                            .child(div().size(px(8.)).rounded_full().bg(status_color))
                    });

                let endpoint = format_endpoint(host, reveal);
                let eye = is_ipv4.then(|| {
                    Button::new(("toggle-ip", i))
                        .icon(if reveal {
                            IconName::EyeOff
                        } else {
                            IconName::Eye
                        })
                        .tooltip(if reveal {
                            "Hide address"
                        } else {
                            "Show address"
                        })
                        .ghost()
                        .cursor_pointer()
                        .compact()
                        .on_click(cx.listener(move |this, _, _, cx| {
                            if reveal {
                                this.reveal_address.remove(&host_id);
                            } else {
                                this.reveal_address.insert(host_id);
                            }
                            cx.notify();
                        }))
                });

                let actions = h_flex()
                    .gap(px(4.))
                    .justify_end()
                    .when(host.terminal_enabled, |row| {
                        row.child(
                            div()
                                .debug_selector(move || format!("#host-action-terminal-{i}"))
                                .child(
                                    Button::new(("term", i))
                                        .icon(AssetIconName::SquareTerminal)
                                        .tooltip("Open terminal")
                                        .ghost()
                                        .cursor_pointer()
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
                    })
                    .when(host.sftp_enabled, |row| {
                        row.child(
                            div()
                                .debug_selector(move || format!("#host-action-sftp-{i}"))
                                .child(
                                    Button::new(("sftp", i))
                                        .icon(AssetIconName::FolderOpen)
                                        .tooltip("Browse SFTP")
                                        .ghost()
                                        .cursor_pointer()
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
                    })
                    .child(
                        div()
                            .debug_selector(move || format!("#host-action-edit-{i}"))
                            .child(
                                Button::new(("edit", i))
                                    .icon(AssetIconName::SquarePen)
                                    .tooltip("Edit host")
                                    .ghost()
                                    .cursor_pointer()
                                    .compact()
                                    .on_click(cx.listener({
                                        let host = host.clone();
                                        move |this, _, _, cx| {
                                            this.emit_host(SidebarEvent::Edit(host.clone()), cx)
                                        }
                                    })),
                            ),
                    )
                    .child(
                        div()
                            .debug_selector(move || format!("#host-action-delete-{i}"))
                            .child(
                                Button::new(("del", i))
                                    .icon(AssetIconName::Trash)
                                    .tooltip("Delete host")
                                    .danger()
                                    .cursor_pointer()
                                    .compact()
                                    .on_click(cx.listener({
                                        let host = host.clone();
                                        move |this, _, _, cx| {
                                            this.emit_host(SidebarEvent::Delete(host.clone()), cx)
                                        }
                                    })),
                            ),
                    );

                let grip: gpui_kit::gpui::AnyElement = if filter_active {
                    div().w(px(16.)).into_any_element()
                } else {
                    div()
                        .id(("host-grip", i))
                        .flex_shrink_0()
                        .cursor_grab()
                        .text_color(muted)
                        .child(Icon::new(AssetIconName::GripVertical).size(px(16.)))
                        .on_drag(
                            HostCardDrag { host_id },
                            |_, _, _, cx| cx.new(|_| HostCardDragGhost),
                        )
                        .into_any_element()
                };

                v_flex()
                    .gap(px(6.))
                    .p(px(10.))
                    .rounded(cx.theme().radius_lg)
                    .border_1()
                    .border_color(if is_active {
                        first_tag
                            .map(|t| gpui_kit::gpui::Hsla::from(t.color.rgba()))
                            .unwrap_or(accent_border)
                    } else {
                        border
                    })
                    .bg(if is_active {
                        surface_alt
                    } else {
                        surface
                    })
                    .child(
                        h_flex()
                            .gap(px(8.))
                            .items_center()
                            .min_w_0()
                            .child(grip)
                            .child(name_row),
                    )
                    .child(
                        h_flex()
                            .gap(px(4.))
                            .items_center()
                            .min_w_0()
                            .pl(px(24.))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .truncate()
                                    .text_xs()
                                    .text_color(muted)
                                    .child(endpoint),
                            )
                            .when_some(eye, |row, btn| row.child(btn)),
                    )
                    .child(actions)
                    .into_any()
            })
            .collect::<Vec<_>>();

        let host_count = cards.len();
        let mut items: Vec<AnyElement> = Vec::with_capacity(host_count * 2 + 1);
        for (boundary, card) in cards.into_iter().enumerate() {
            let insertable = boundary > 0 && boundary < host_count;
            items.push(Self::host_gap(boundary, filter_active, insertable, cx));
            items.push(card);
        }
        if host_count > 0 {
            items.push(Self::host_gap(host_count, filter_active, false, cx));
        }

        let list = if host_count == 0 {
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
            v_flex().children(items)
        };

        v_flex()
            .w(px(320.))
            .h_full()
            .p(px(16.))
            .gap(px(12.))
            .border_r_1()
            .border_color(cx.theme().border)
            .bg(cx.theme().sidebar)
            .child(
                h_flex()
                    .justify_between()
                    .items_center()
                    .gap(px(8.))
                    .child(div().text_xs().text_color(muted).child("Hosts"))
                    .child(
                        h_flex()
                            .gap(px(6.))
                            .child(
                                Button::new("open-settings")
                                    .icon(IconName::Settings)
                                    .tooltip("Settings (Ctrl+,)")
                                    .ghost()
                                    .cursor_pointer()
                                    .compact()
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.emit_host(SidebarEvent::Settings, cx)
                                    })),
                            )
                            .child(
                                Button::new("add-host")
                                    .label("Add host")
                                    .icon(IconName::Plus)
                                    .primary()
                                    .cursor_pointer()
                                    .compact()
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.emit_host(SidebarEvent::Add, cx)
                                    })),
                            ),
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
            .child(
                div()
                    .text_xs()
                    .text_color(muted)
                    .child(concat!("Termicrab v", env!("CARGO_PKG_VERSION"))),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn masks_ipv4_last_octet_only() {
        assert_eq!(mask_ipv4_address("203.0.113.10"), "***.***.***.10");
        assert_eq!(mask_ipv4_address("example.com"), "example.com");
    }

    #[test]
    fn gap_drop_maps_boundary_to_host_order() {
        let a = Uuid::new_v4();
        let b = Uuid::new_v4();
        let c = Uuid::new_v4();
        let order = [a, b, c];

        // Dropping onto your own edges is a no-op.
        assert_eq!(reorder_order(&order, a, 0), None);
        assert_eq!(reorder_order(&order, b, 1), None);

        // Dropping below the dragged card lands in the earlier gap.
        assert_eq!(reorder_order(&order, a, 2), Some(vec![b, a, c]));
        assert_eq!(reorder_order(&order, a, 3), Some(vec![b, c, a]));
        // Dropping above it lands in the later gap.
        assert_eq!(reorder_order(&order, c, 0), Some(vec![c, a, b]));
        assert_eq!(reorder_order(&order, b, 0), Some(vec![b, a, c]));
    }
}