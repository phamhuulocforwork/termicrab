//! Host list sidebar.

use std::collections::{HashMap, HashSet};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use gpui_kit::assets::IconName as AssetIconName;
use gpui_kit::gpui::prelude::*;
use gpui_kit::gpui::{
    Animation, AnimationExt, AnyElement, Context, Entity, EventEmitter, FocusHandle, Hsla, Render,
    ScrollHandle, StatefulInteractiveElement, Window, div, linear_color_stop, linear_gradient, px,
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
    /// Reopen a file from the history list.
    OpenRecent { host_id: Uuid, path: String },
    /// Clear the history list.
    ClearRecent,
    /// Lock the vault and return to the unlock screen.
    Logout,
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

/// One row of the sidebar history list.
#[derive(Clone)]
pub struct RecentEntry {
    pub host_id: Uuid,
    pub host_name: String,
    pub path: String,
    pub name: String,
    /// Unix seconds when the file was last opened.
    pub opened_at: u64,
}

pub struct SidebarView {
    query: Entity<InputState>,
    hosts: Vec<Host>,
    active_host_id: Option<Uuid>,
    host_statuses: HashMap<Uuid, HostStatus>,
    /// Per-card toggle to show full IPv4 (in-memory only).
    reveal_address: HashSet<Uuid>,
    /// Recently opened files, newest first (shown above the footer).
    recent: Vec<RecentEntry>,
    /// History section collapsed to its header line.
    history_collapsed: bool,
    /// Host list scroll offset, read in render to show the edge fades.
    hosts_scroll: ScrollHandle,
    /// History list scroll offset, read in render to show the edge fades.
    history_scroll: ScrollHandle,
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
            recent: Vec::new(),
            history_collapsed: false,
            hosts_scroll: ScrollHandle::default(),
            history_scroll: ScrollHandle::default(),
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

    pub fn set_recent_files(&mut self, recent: Vec<RecentEntry>, cx: &mut Context<Self>) {
        self.recent = recent;
        cx.notify();
    }

    fn emit_host(&self, event: SidebarEvent, cx: &mut Context<Self>) {
        cx.emit(event);
    }

    /// History section above the footer: a header line that expands into the
    /// list of recently opened files.
    fn render_history(&self, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let (muted, border, foreground, hover) = (
            theme.muted_foreground,
            theme.border,
            theme.foreground,
            theme.list_hover,
        );
        let collapsed = self.history_collapsed;
        let rows = self.recent.iter().enumerate().map(|(index, entry)| {
            let host_id = entry.host_id;
            let path = entry.path.clone();
            h_flex()
                .id(("recent-file", index))
                .px(px(8.))
                .py(px(6.))
                .gap(px(8.))
                .items_center()
                .rounded(px(4.))
                .cursor_pointer()
                .hover(|style| style.bg(hover))
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.emit_host(
                        SidebarEvent::OpenRecent {
                            host_id,
                            path: path.clone(),
                        },
                        cx,
                    )
                }))
                .child(Icon::new(AssetIconName::FileText).size(px(14.)).text_color(muted))
                .child(
                    v_flex()
                        .flex_1()
                        .min_w_0()
                        .gap(px(2.))
                        .child(
                            h_flex()
                                .justify_between()
                                .gap(px(8.))
                                .child(
                                    div()
                                        .text_size(px(13.))
                                        .text_color(foreground)
                                        .truncate()
                                        .child(entry.name.clone()),
                                )
                                .child(
                                    div()
                                        .text_size(px(10.))
                                        .text_color(muted)
                                        .child(format_ago(entry.opened_at)),
                                ),
                        )
                        .child(
                            h_flex()
                                .items_center()
                                .gap(px(4.))
                                .child(
                                    div()
                                        .text_size(px(11.))
                                        .text_color(muted)
                                        .child(entry.host_name.clone()),
                                )
                                .child(
                                    div()
                                        .w(px(3.))
                                        .h(px(3.))
                                        .rounded_full()
                                        .bg(muted.opacity(0.6)),
                                )
                                .child(
                                    div()
                                        .text_size(px(11.))
                                        .text_color(muted)
                                        .truncate()
                                        .child(short_path(&entry.path)),
                                ),
                        ),
                )
        });
        let header = h_flex()
            .h(px(32.))
            .w_full()
            .items_center()
            .gap(px(8.))
            .px(px(4.))
            .child(Icon::new(AssetIconName::Clock).size(px(14.)).text_color(muted))
            .child(div().text_xs().text_color(muted).child("History"))
            .child(div().flex_1())
            .when(!collapsed && !self.recent.is_empty(), |el| {
                el.child(
                    div()
                        .id("history-clear")
                        .text_size(px(11.))
                        .text_color(muted)
                        .cursor_pointer()
                        .hover(|style| style.text_color(foreground))
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.emit_host(SidebarEvent::ClearRecent, cx)
                        }))
                        .child("Clear"),
                )
            })
            .child(
                div()
                    .id("history-toggle")
                    .cursor_pointer()
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.history_collapsed = !this.history_collapsed;
                        cx.notify();
                    }))
                    .child(
                        Icon::new(if collapsed {
                            IconName::ChevronUp
                        } else {
                            IconName::ChevronDown
                        })
                        .size(px(14.))
                        .text_color(muted),
                    ),
            );
        let mut section = v_flex()
            .w_full()
            .border_t_1()
            .border_color(border)
            .child(header);
        if !collapsed && !self.recent.is_empty() {
            let offset = self.history_scroll.offset().y;
            let max = self.history_scroll.max_offset().y;
            let mut area = div()
                .relative()
                .flex_1()
                .min_h_0()
                .child(
                    div()
                        .id("history-scroll")
                        .size_full()
                        .overflow_y_scroll()
                        .track_scroll(&self.history_scroll)
                        .child(v_flex().gap(px(6.)).children(rows)),
                );
            if offset > px(0.) {
                area = area.child(scroll_fade_top(theme.sidebar));
            }
            if offset < max {
                area = area.child(scroll_fade(theme.sidebar));
            }
            section = section.flex_1().min_h_0().child(area);
        }
        section.into_any_element()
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
            .child({
                let sidebar = cx.theme().sidebar;
                let offset = self.hosts_scroll.offset().y;
                let max = self.hosts_scroll.max_offset().y;
                let mut area = div()
                    .relative()
                    .flex_1()
                    .min_h_0()
                    .child(
                        div()
                            .id("sidebar-scroll")
                            .size_full()
                            .overflow_y_scroll()
                            .track_scroll(&self.hosts_scroll)
                            .child(list),
                    );
                if offset > px(0.) {
                    area = area.child(scroll_fade_top(sidebar));
                }
                if offset < max {
                    area = area.child(scroll_fade(sidebar));
                }
                area
            })
            .child(self.render_history(cx))
            .child(
                h_flex()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .text_xs()
                            .text_color(muted)
                            .child(concat!("Termicrab v", env!("CARGO_PKG_VERSION"))),
                    )
                    .child(
                        Button::new("logout")
                            .icon(AssetIconName::LogOut)
                            .tooltip("Log out")
                            .ghost()
                            .cursor_pointer()
                            .compact()
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.emit_host(SidebarEvent::Logout, cx)
                            })),
                    ),
            )
    }
}

/// Bottom edge fade hinting that a scroll area has more content below.
fn scroll_fade(color: Hsla) -> impl IntoElement {
    div()
        .absolute()
        .bottom_0()
        .left_0()
        .right_0()
        .h(px(32.))
        .bg(linear_gradient(
            0.,
            linear_color_stop(color, 0.),
            linear_color_stop(color.opacity(0.), 1.),
        ))
}

/// Top edge fade hinting that a scroll area has content above.
fn scroll_fade_top(color: Hsla) -> impl IntoElement {
    div()
        .absolute()
        .top_0()
        .left_0()
        .right_0()
        .h(px(32.))
        .bg(linear_gradient(
            180.,
            linear_color_stop(color, 0.),
            linear_color_stop(color.opacity(0.), 1.),
        ))
}

/// Path shortened to its last two segments: `/home/u/hello.txt` → `.../u/hello.txt`.
fn short_path(path: &str) -> String {
    let parts: Vec<&str> = path.split('/').filter(|part| !part.is_empty()).collect();
    match parts.len() {
        0 => "/".to_string(),
        1 => format!("/{}", parts[0]),
        2 => format!("/{}/{}", parts[0], parts[1]),
        n => format!(".../{}/{}", parts[n - 2], parts[n - 1]),
    }
}

/// Relative age of a unix timestamp, as shown in the history rows.
fn format_ago(opened_at: u64) -> String {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(opened_at);
    humanize_age(now.saturating_sub(opened_at))
}

fn humanize_age(secs: u64) -> String {
    if secs < 60 {
        "now".to_string()
    } else if secs < 3_600 {
        format!("{}m", secs / 60)
    } else if secs < 86_400 {
        format!("{}h", secs / 3_600)
    } else {
        format!("{}d", secs / 86_400)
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
    fn short_path_keeps_last_two_segments() {
        assert_eq!(short_path("/home/sftpuser/hello.txt"), ".../sftpuser/hello.txt");
        assert_eq!(short_path("/etc/hosts.json"), "/etc/hosts.json");
        assert_eq!(short_path("/tmp"), "/tmp");
        assert_eq!(short_path("/"), "/");
    }

    #[test]
    fn age_buckets_read_like_the_history_rows() {
        assert_eq!(humanize_age(30), "now");
        assert_eq!(humanize_age(300), "5m");
        assert_eq!(humanize_age(7_200), "2h");
        assert_eq!(humanize_age(90_000), "1d");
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