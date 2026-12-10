use std::future::Future;

use crate::host::{AuthMethod, Host};
use crate::ssh::sftp::{FileMeta, SftpClient};
use crate::ssh::session::SshSession;
use crate::ssh::{join_remote, parent_remote};
use crate::vault::Vault;
use gpui_kit::gpui::prelude::*;
use gpui_kit::gpui::*;
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::{h_flex, v_flex, ActiveTheme, Disableable};

struct Browser {
    session: u64,
    conn: Option<SftpClient>,
    host_name: String,
    path: String,
    entries: Vec<FileMeta>,
    busy: bool,
    status: Option<String>,
}

struct Listing {
    path: String,
    entries: Vec<FileMeta>,
}

struct IoDone {
    conn: SftpClient,
    status: Option<String>,
    listing: Option<Listing>,
}

pub struct HostListView {
    vault: Vault,
    name_input: Entity<InputState>,
    address_input: Entity<InputState>,
    username_input: Entity<InputState>,
    password_input: Entity<InputState>,
    status: Option<String>,
    connecting: bool,
    session_counter: u64,
    browser: Option<Browser>,
}

impl HostListView {
    pub fn new(vault: Vault, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let name_input = cx.new(|cx| InputState::new(window, cx).placeholder("Name"));
        let address_input =
            cx.new(|cx| InputState::new(window, cx).placeholder("host.example.com"));
        let username_input = cx.new(|cx| InputState::new(window, cx).placeholder("Username"));
        let password_input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("Password")
                .masked(true)
        });

        for input in [&name_input, &address_input, &username_input, &password_input] {
            cx.subscribe_in(input, window, |this, _, event, window, cx| {
                if matches!(event, InputEvent::PressEnter { .. }) {
                    this.add_host(window, cx);
                }
            })
            .detach();
        }

        Self {
            vault,
            name_input,
            address_input,
            username_input,
            password_input,
            status: None,
            connecting: false,
            session_counter: 0,
            browser: None,
        }
    }

    fn add_host(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let name = self.name_input.read(cx).value().trim().to_string();
        let address = self.address_input.read(cx).value().trim().to_string();
        let username = self.username_input.read(cx).value().trim().to_string();
        let password = self.password_input.read(cx).value().to_string();

        if name.is_empty() || address.is_empty() {
            self.status = Some("Name and address are required".into());
            cx.notify();
            return;
        }

        // Fixed port 22 + password auth to keep the form short.
        let host = Host::new(
            name,
            address,
            22,
            username,
            AuthMethod::Password(crate::secret::SecretString::new(password)),
        );
        match self.vault.add_host(host) {
            Ok(()) => {
                self.status = None;
                for input in [
                    &self.name_input,
                    &self.address_input,
                    &self.username_input,
                    &self.password_input,
                ] {
                    input.update(cx, |input, cx| input.set_value("", window, cx));
                }
            }
            Err(e) => self.status = Some(format!("Could not save host: {e}")),
        }
        cx.notify();
    }

    fn connect_sftp(&mut self, host: Host, cx: &mut Context<Self>) {
        if self.connecting || self.browser.as_ref().is_some_and(|browser| browser.busy) {
            return;
        }
        self.connecting = true;
        self.status = Some(format!("Connecting to {}…", host.name));
        cx.notify();

        let host_name = host.name.clone();
        cx.spawn(async move |this, cx| {
            let result = tokio::spawn(async move {
                let (tx, rx) = tokio::sync::oneshot::channel();
                // This view has no host-key dialog, so an unknown key is refused.
                tx.send(false)
                    .map_err(|_| anyhow::anyhow!("host-key approval channel closed"))?;
                let session = SshSession::connect(&host, rx).await?;
                let conn = SftpClient::open(session.handle.clone()).await?;
                let path = ".".to_string();
                let entries = conn.list_dir(&path).await?;
                Ok::<_, anyhow::Error>((conn, path, entries))
            })
            .await;

            this.update(cx, |this, cx| {
                this.connecting = false;
                match result {
                    Ok(Ok((conn, path, entries))) => {
                        this.session_counter += 1;
                        this.browser = Some(Browser {
                            session: this.session_counter,
                            conn: Some(conn),
                            host_name: host_name.clone(),
                            path,
                            entries,
                            busy: false,
                            status: None,
                        });
                        this.status = None;
                    }
                    Ok(Err(error)) => {
                        this.status = Some(format!("Could not connect to {host_name}: {error}"));
                    }
                    Err(error) => {
                        this.status = Some(format!("Could not connect to {host_name}: {error}"));
                    }
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn disconnect(&mut self, cx: &mut Context<Self>) {
        self.browser = None;
        cx.notify();
    }

    /// Take the live session for one background operation.
    fn begin_io(&mut self) -> Option<(u64, SftpClient, String)> {
        let browser = self.browser.as_mut()?;
        if browser.busy {
            return None;
        }
        let conn = browser.conn.take()?;
        browser.busy = true;
        browser.status = None;
        Some((browser.session, conn, browser.path.clone()))
    }

    fn open_dir(&mut self, name: String, cx: &mut Context<Self>) {
        let Some((session, conn, dir)) = self.begin_io() else {
            return;
        };
        let path = join_remote(&dir, &name);
        cx.notify();
        self.spawn_list(session, conn, path, cx);
    }

    fn go_up(&mut self, cx: &mut Context<Self>) {
        let Some((session, conn, dir)) = self.begin_io() else {
            return;
        };
        if dir == "/" {
            self.finish_without_work(session, conn, cx);
            return;
        }
        let path = parent_remote(&dir);
        cx.notify();
        self.spawn_list(session, conn, path, cx);
    }

    fn finish_without_work(&mut self, session: u64, conn: SftpClient, cx: &mut Context<Self>) {
        self.apply_io(
            session,
            IoDone {
                conn,
                status: None,
                listing: None,
            },
        );
        cx.notify();
    }

    fn download(&mut self, name: String, cx: &mut Context<Self>) {
        let Some((session, conn, dir)) = self.begin_io() else {
            return;
        };
        let remote = join_remote(&dir, &name);
        cx.notify();
        self.spawn_io(
            session,
            async move {
                let picked = rfd::AsyncFileDialog::new()
                    .set_file_name(&name)
                    .save_file()
                    .await;
                let Some(file) = picked else {
                    return IoDone {
                        conn,
                        status: Some("Save cancelled".into()),
                        listing: None,
                    };
                };
                let message = match conn
                    .download(
                        &remote,
                        file.path(),
                        |_| {},
                        tokio_util::sync::CancellationToken::new(),
                    )
                    .await
                {
                    Ok(()) => format!("Downloaded {name}"),
                    Err(error) => format!("Download failed: {error}"),
                };
                listed(conn, dir, Some(message)).await
            },
            cx,
        );
    }

    fn upload(&mut self, cx: &mut Context<Self>) {
        let Some((session, conn, dir)) = self.begin_io() else {
            return;
        };
        cx.notify();
        self.spawn_io(
            session,
            async move {
                let picked = rfd::AsyncFileDialog::new().pick_file().await;
                let Some(file) = picked else {
                    return IoDone {
                        conn,
                        status: Some("Open cancelled".into()),
                        listing: None,
                    };
                };
                let filename = file.file_name();
                if filename.is_empty() {
                    return IoDone {
                        conn,
                        status: Some("Could not read the selected file name".into()),
                        listing: None,
                    };
                }
                let remote = join_remote(&dir, &filename);
                let message = match conn
                    .upload(
                        file.path(),
                        &remote,
                        |_| {},
                        tokio_util::sync::CancellationToken::new(),
                    )
                    .await
                {
                    Ok(()) => format!("Uploaded {filename}"),
                    Err(error) => format!("Upload failed: {error}"),
                };
                listed(conn, dir, Some(message)).await
            },
            cx,
        );
    }

    fn spawn_list(&self, session: u64, conn: SftpClient, path: String, cx: &mut Context<Self>) {
        self.spawn_io(
            session,
            async move { listed(conn, path, None).await },
            cx,
        );
    }

    fn spawn_io(
        &self,
        session: u64,
        work: impl Future<Output = IoDone> + Send + 'static,
        cx: &mut Context<Self>,
    ) {
        cx.spawn(async move |this, cx| {
            let outcome = tokio::spawn(work).await;
            this.update(cx, |this, cx| {
                match outcome {
                    Ok(done) => this.apply_io(session, done),
                    Err(_) => this.fail_io(session, "Background task failed".into()),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn apply_io(&mut self, session: u64, done: IoDone) {
        let Some(browser) = self.browser.as_mut() else {
            return;
        };
        if browser.session != session {
            return;
        }
        browser.conn = Some(done.conn);
        browser.busy = false;
        if let Some(listing) = done.listing {
            browser.path = listing.path;
            browser.entries = listing.entries;
        }
        browser.status = done.status;
    }

    fn fail_io(&mut self, session: u64, message: String) {
        let Some(browser) = self.browser.as_mut() else {
            return;
        };
        if browser.session != session {
            return;
        }
        browser.busy = false;
        browser.conn = None;
        browser.status = Some(message);
    }
}

async fn listed(conn: SftpClient, path: String, status: Option<String>) -> IoDone {
    match conn.list_dir(&path).await {
        Ok(entries) => IoDone {
            conn,
            status,
            listing: Some(Listing { path, entries }),
        },
        Err(error) => {
            let status = Some(match status {
                Some(message) => format!("{message}. Refresh failed: {error}"),
                None => format!("Could not open {path}: {error}"),
            });
            IoDone {
                conn,
                status,
                listing: None,
            }
        }
    }
}

fn format_size(size: u64) -> String {
    const UNITS: [&str; 5] = ["B", "KB", "MB", "GB", "TB"];
    let mut value = size as f64;
    let mut unit = 0;
    while value >= 1024.0 && unit < UNITS.len() - 1 {
        value /= 1024.0;
        unit += 1;
    }
    if unit == 0 {
        format!("{size} B")
    } else {
        format!("{value:.1} {}", UNITS[unit])
    }
}

impl Render for HostListView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let hosts = self.vault.hosts().to_vec();
        let connecting = self.connecting;
        let status = self.status.clone();
        let browser_busy = self.browser.as_ref().is_some_and(|browser| browser.busy);
        let locked = connecting || browser_busy;
        let snapshot = self.browser.as_ref().map(|browser| BrowserSnapshot {
            host_name: browser.host_name.clone(),
            path: browser.path.clone(),
            entries: browser.entries.clone(),
            busy: browser.busy,
            status: browser.status.clone(),
        });

        let hosts_pane = self.render_hosts(hosts, locked, status, cx);
        let browser_pane = self.render_browser(snapshot, connecting, cx);

        h_flex()
            .size_full()
            .bg(cx.theme().background)
            .text_color(cx.theme().foreground)
            .child(hosts_pane)
            .child(browser_pane)
    }
}

struct BrowserSnapshot {
    host_name: String,
    path: String,
    entries: Vec<FileMeta>,
    busy: bool,
    status: Option<String>,
}

impl HostListView {
    fn render_hosts(
        &mut self,
        hosts: Vec<Host>,
        locked: bool,
        status: Option<String>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        v_flex()
            .w(px(380.))
            .h_full()
            .flex_shrink_0()
            .bg(cx.theme().sidebar)
            .border_r_1()
            .border_color(cx.theme().border)
            .child(
                div()
                    .px_4()
                    .pt_4()
                    .pb_2()
                    .text_xl()
                    .child("Hosts"),
            )
            .child(
                v_flex()
                    .flex_1()
                    .id("host_list_scroll")
                    .overflow_y_scroll()
                    .px_4()
                    .pb_2()
                    .gap_2()
                    .children(hosts.into_iter().map(|host| {
                        let host_for_click = host.clone();
                        h_flex()
                            .justify_between()
                            .items_center()
                            .gap_2()
                            .p_2()
                            .rounded_md()
                            .bg(cx.theme().colors.list)
                            .border_1()
                            .border_color(cx.theme().border)
                            .child(
                                v_flex().overflow_hidden().child(div().child(host.name.clone())).child(
                                    div()
                                        .text_sm()
                                        .text_color(cx.theme().muted_foreground)
                                        .child(format!("{}@{}", host.username, host.address)),
                                ),
                            )
                            .child(
                                Button::new(SharedString::from(format!("connect-{}", host.id)))
                                    .label("Open SFTP")
                                    .compact()
                                    .primary().cursor_pointer()
                                    .disabled(locked)
                                    .on_click(cx.listener(move |this, _event, _window, cx| {
                                        this.connect_sftp(host_for_click.clone(), cx);
                                    })),
                            )
                    })),
            )
            .child(
                v_flex()
                    .gap_2()
                    .p_4()
                    .border_t_1()
                    .border_color(cx.theme().border)
                    .child(div().text_lg().child("Add host"))
                    .child(Input::new(&self.name_input))
                    .child(Input::new(&self.address_input))
                    .child(Input::new(&self.username_input))
                    .child(Input::new(&self.password_input))
                    .child(
                        Button::new("add-host-btn")
                            .label("Save host")
                            .on_click(cx.listener(|this, _event, window, cx| {
                                this.add_host(window, cx);
                            })),
                    )
                    .when_some(status, |this, status| {
                        this.child(div().text_sm().text_color(cx.theme().danger).child(status))
                    }),
            )
            .into_any_element()
    }

    fn render_browser(
        &mut self,
        snapshot: Option<BrowserSnapshot>,
        connecting: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let Some(snapshot) = snapshot else {
            let message = if connecting {
                "Connecting…"
            } else {
                "Open SFTP on a host to browse files."
            };
            return v_flex()
                .flex_1()
                .h_full()
                .items_center()
                .justify_center()
                .px_6()
                .child(
                    div()
                        .text_color(cx.theme().muted_foreground)
                        .child(message),
                )
                .into_any_element();
        };

        let at_root = snapshot.path == "/";
        let busy = snapshot.busy;

        v_flex()
            .flex_1()
            .h_full()
            .min_w(px(0.))
            .child(
                v_flex()
                    .gap_2()
                    .p_4()
                    .border_b_1()
                    .border_color(cx.theme().border)
                    .child(
                        h_flex()
                            .justify_between()
                            .items_center()
                            .gap_3()
                            .child(
                                v_flex().overflow_hidden().child(
                                    div().text_lg().child(snapshot.host_name.clone()),
                                ).child(
                                    div()
                                        .text_sm()
                                        .text_color(cx.theme().muted_foreground)
                                        .child(snapshot.path.clone()),
                                ),
                            )
                            .child(
                                h_flex()
                                    .gap_2()
                                    .flex_shrink_0()
                                    .child(
                                        Button::new("sftp-up")
                                            .label("Up")
                                            .disabled(busy || at_root)
                                            .on_click(cx.listener(|this, _, _, cx| this.go_up(cx))),
                                    )
                                    .child(
                                        Button::new("sftp-upload")
                                            .label("Upload")
                                            .disabled(busy)
                                            .on_click(cx.listener(|this, _, _, cx| this.upload(cx))),
                                    )
                                    .child(
                                        Button::new("sftp-disconnect")
                                            .label("Disconnect")
                                            .disabled(busy)
                                            .on_click(cx.listener(|this, _, _, cx| {
                                                this.disconnect(cx);
                                            })),
                                    ),
                            ),
                    )
                    .when(busy, |this| {
                        this.child(
                            div()
                                .text_sm()
                                .text_color(cx.theme().muted_foreground)
                                .child("Working…"),
                        )
                    })
                    .when_some(snapshot.status.clone(), |this, status| {
                        this.child(div().text_sm().child(status))
                    }),
            )
            .child(if snapshot.entries.is_empty() {
                div()
                    .flex_1()
                    .p_4()
                    .text_color(cx.theme().muted_foreground)
                    .child("This directory is empty.")
                    .into_any_element()
            } else {
                v_flex()
                    .id("sftp-entries")
                    .flex_1()
                    .overflow_y_scroll()
                    .px_4()
                    .py_2()
                    .gap_1()
                    .children(snapshot.entries.iter().cloned().enumerate().map(|(index, entry)| {
                        self.render_entry(index, entry, busy, cx)
                    }))
                    .into_any_element()
            })
            .into_any_element()
    }

    fn render_entry(
        &mut self,
        index: usize,
        entry: FileMeta,
        busy: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let name = entry.name.clone();
        let is_dir = entry.is_dir;
        let detail = if is_dir {
            "Folder".to_string()
        } else {
            format_size(entry.len)
        };

        let row = h_flex()
            .id(SharedString::from(format!("sftp-row-{index}")))
            .justify_between()
            .items_center()
            .gap_3()
            .px_2()
            .py_1()
            .rounded_md()
            .child(
                v_flex().overflow_hidden().child(div().child(name.clone())).child(
                    div()
                        .text_sm()
                        .text_color(cx.theme().muted_foreground)
                        .child(detail),
                ),
            );

        if is_dir {
            let name_for_click = name;
            row.cursor_pointer()
                .on_click(cx.listener(move |this, _, _, cx| {
                    if !busy {
                        this.open_dir(name_for_click.clone(), cx);
                    }
                }))
                .into_any_element()
        } else {
            let name_for_click = name;
            row.child(
                Button::new(SharedString::from(format!("download-{index}")))
                    .label("Download")
                    .compact()
                    .disabled(busy)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.download(name_for_click.clone(), cx);
                    })),
            )
            .into_any_element()
        }
    }
}
