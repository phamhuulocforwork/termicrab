//! Add/edit host dialog.

use gpui::prelude::*;
use gpui::{Context, Entity, EventEmitter, FocusHandle, Window, div, px};
use gpui_component::button::{Button, ButtonVariants};
use gpui_component::input::{Input, InputState};
use gpui_component::{ActiveTheme, Icon, IconName, h_flex, v_flex};
use uuid::Uuid;

use crate::host::{AuthMethod, Host};

pub fn validate(name: &str, address: &str, port: u16, username: &str) -> Result<(), String> {
    if name.trim().is_empty() {
        return Err("Tên host không được trống".into());
    }
    if address.trim().is_empty() {
        return Err("Địa chỉ không được trống".into());
    }
    if username.trim().is_empty() {
        return Err("Tên người dùng không được trống".into());
    }
    if port == 0 {
        return Err("Port không hợp lệ".into());
    }
    Ok(())
}

/// Parse the port field. An empty or malformed value is an error instead of
/// silently falling back to 22.
pub fn parse_port(raw: &str) -> Result<u16, String> {
    raw.trim()
        .parse::<u16>()
        .ok()
        .filter(|port| *port != 0)
        .ok_or_else(|| "Port không hợp lệ".into())
}

/// Keep an existing key passphrase when the (masked) field was left blank
/// while editing a key-based host.
pub fn resolve_passphrase(entered: &str, original: Option<&str>) -> Option<String> {
    let entered = entered.trim();
    if entered.is_empty() {
        original.map(str::to_string)
    } else {
        Some(entered.to_string())
    }
}

#[derive(Clone, Copy, Debug)]
pub enum HostDialogMode {
    Add,
    Edit(Uuid),
}

pub enum HostDialogEvent {
    Save(Host),
    Cancel,
}

impl EventEmitter<HostDialogEvent> for HostDialog {}

pub struct HostDialog {
    mode: HostDialogMode,
    name: Entity<InputState>,
    address: Entity<InputState>,
    port: Entity<InputState>,
    username: Entity<InputState>,
    password: Entity<InputState>,
    key_path: Entity<InputState>,
    key_passphrase: Entity<InputState>,
    tags: Entity<InputState>,
    error: Option<String>,
    original_passphrase: Option<String>,
    _focus: FocusHandle,
}

impl HostDialog {
    pub fn new(mode: HostDialogMode, window: &mut Window, cx: &mut Context<Self>) -> Self {
        Self {
            mode,
            name: cx.new(|cx| InputState::new(window, cx).placeholder("Name")),
            address: cx.new(|cx| InputState::new(window, cx).placeholder("example.com")),
            port: cx.new(|cx| InputState::new(window, cx).placeholder("22").default_value("22")),
            username: cx.new(|cx| InputState::new(window, cx).placeholder("root")),
            password: cx.new(|cx| InputState::new(window, cx).placeholder("Password").masked(true)),
            key_path: cx.new(|cx| InputState::new(window, cx).placeholder("~/.ssh/id_ed25519")),
            key_passphrase: cx.new(|cx| InputState::new(window, cx).placeholder("Key passphrase (optional)").masked(true)),
            tags: cx.new(|cx| InputState::new(window, cx).placeholder("prod, web")),
            error: None,
            original_passphrase: None,
            _focus: cx.focus_handle(),
        }
    }

    pub fn with_host(&mut self, host: &Host, window: &mut Window, cx: &mut Context<Self>) {
        let pass = match &host.auth {
            AuthMethod::Password(p) => p.clone(),
            AuthMethod::PrivateKey { passphrase, .. } => passphrase.clone().unwrap_or_default(),
        };
        let key_path = match &host.auth {
            AuthMethod::PrivateKey { path, .. } => path.clone(),
            AuthMethod::Password(_) => String::new(),
        };
        self.original_passphrase = match &host.auth {
            AuthMethod::PrivateKey { passphrase, .. } => passphrase.clone(),
            AuthMethod::Password(_) => None,
        };
        self.name.update(cx, |i, cx| i.set_value(host.name.clone(), window, cx));
        self.address.update(cx, |i, cx| i.set_value(host.address.clone(), window, cx));
        self.port.update(cx, |i, cx| i.set_value(host.port.to_string(), window, cx));
        self.username.update(cx, |i, cx| i.set_value(host.username.clone(), window, cx));
        self.password.update(cx, |i, cx| i.set_value(pass, window, cx));
        self.key_path.update(cx, |i, cx| i.set_value(key_path, window, cx));
        self.key_passphrase.update(cx, |i, cx| i.set_value(String::new(), window, cx));
        self.tags.update(cx, |i, cx| i.set_value(host.tags.join(", "), window, cx));
    }

    fn save(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let name = self.name.read(cx).value().trim().to_string();
        let address = self.address.read(cx).value().trim().to_string();
        let username = self.username.read(cx).value().trim().to_string();
        let port_raw = self.port.read(cx).value();
        let port = match parse_port(&port_raw) {
            Ok(port) => port,
            Err(e) => {
                self.error = Some(e);
                cx.notify();
                return;
            }
        };
        if let Err(e) = validate(&name, &address, port, &username) {
            self.error = Some(e);
            cx.notify();
            return;
        }
        let key_path = self.key_path.read(cx).value().trim().to_string();
        let auth = if key_path.is_empty() {
            AuthMethod::Password(self.password.read(cx).value().to_string())
        } else {
            let pass = self.key_passphrase.read(cx).value().to_string();
            AuthMethod::PrivateKey {
                path: key_path,
                passphrase: resolve_passphrase(&pass, self.original_passphrase.as_deref()),
            }
        };
        let tags = self
            .tags
            .read(cx)
            .value()
            .split(',')
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .collect();
        let id = match self.mode {
            HostDialogMode::Add => Uuid::new_v4(),
            HostDialogMode::Edit(id) => id,
        };
        let host = Host {
            id,
            name,
            address,
            port,
            username,
            auth,
            tags,
        };
        cx.emit(HostDialogEvent::Save(host));
        cx.notify();
        let _ = window;
    }
}

impl gpui::Render for HostDialog {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let error = self.error.clone().unwrap_or_default();
        let muted = cx.theme().muted_foreground;
        let foreground = cx.theme().foreground;
        let danger = cx.theme().danger;
        let field = |label: &'static str, input: &Entity<InputState>| {
            v_flex()
                .gap(px(4.))
                .child(div().text_sm().text_color(muted).child(label))
                .child(Input::new(input))
        };
        v_flex()
            .id("host-dialog")
            .debug_selector(|| "#host-dialog".to_string())
            .p(px(20.))
            .gap(px(12.))
            .w(px(420.))
            .bg(cx.theme().background)
            .border_1()
            .border_color(cx.theme().border)
            .rounded(px(8.))
            .child(
                v_flex()
                    .gap(px(4.))
                    .child(div().text_xl().text_color(foreground).child("Host"))
                    .child(
                        div()
                            .text_xs()
                            .text_color(muted)
                            .child("Thông tin kết nối SSH"),
                    ),
            )
            .child(field("Tên host", &self.name))
            .child(field("Địa chỉ", &self.address))
            .child(
                h_flex()
                    .gap(px(12.))
                    .child(field("Port", &self.port))
                    .child(field("Tên người dùng", &self.username)),
            )
            .child(field("Mật khẩu", &self.password))
            .child(field("Đường dẫn key", &self.key_path))
            .child(field("Mật khẩu key", &self.key_passphrase))
            .child(field("Tags (phân cách bằng dấu phẩy)", &self.tags))
            .child(if error.is_empty() {
                div().into_any()
            } else {
                h_flex()
                    .items_start()
                    .gap(px(8.))
                    .text_xs()
                    .text_color(danger)
                    .child(Icon::new(IconName::TriangleAlert))
                    .child(format!("{error}. Kiểm tra lại thông tin rồi thử lại."))
                    .into_any()
            })
            .child(
                h_flex()
                    .gap(px(8.))
                    .justify_end()
                    .child(
                        Button::new("cancel-host")
                            .label("Huỷ")
                            .ghost()
                            .on_click(cx.listener(|_, _, _, cx| cx.emit(HostDialogEvent::Cancel))),
                    )
                    .child(
                        Button::new("save-host")
                            .label("Lưu")
                            .primary()
                            .on_click(cx.listener(|this, _, window, cx| this.save(window, cx))),
                    ),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::{parse_port, resolve_passphrase, validate};

    #[test]
    fn validate_rejects_empty_fields() {
        assert!(validate("", "host", 22, "user").is_err());
        assert!(validate("name", "", 22, "user").is_err());
        assert!(validate("name", "host", 22, "").is_err());
    }

    #[test]
    fn validate_rejects_invalid_port() {
        assert!(validate("name", "host", 0, "user").is_err());
    }

    #[test]
    fn validate_accepts_valid_host() {
        assert!(validate("name", "host", 22, "user").is_ok());
    }

    #[test]
    fn parse_port_rejects_malformed_values() {
        assert!(parse_port("").is_err());
        assert!(parse_port("abc").is_err());
        assert!(parse_port("0").is_err());
        assert!(parse_port("70000").is_err());
        assert!(parse_port("-22").is_err());
    }

    #[test]
    fn parse_port_accepts_valid_values() {
        assert_eq!(parse_port("22").unwrap(), 22);
        assert_eq!(parse_port(" 2222 ").unwrap(), 2222);
        assert_eq!(parse_port("65535").unwrap(), 65535);
    }

    #[test]
    fn blank_passphrase_keeps_original() {
        assert_eq!(resolve_passphrase("", Some("secret")), Some("secret".to_string()));
        assert_eq!(resolve_passphrase("   ", Some("secret")), Some("secret".to_string()));
        assert_eq!(resolve_passphrase("new", Some("secret")), Some("new".to_string()));
        assert_eq!(resolve_passphrase("", None), None);
    }
}
