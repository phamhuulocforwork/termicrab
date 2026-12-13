//! Add/edit host dialog.

use gpui_kit::gpui::prelude::*;
use gpui_kit::gpui::{Context, Entity, EventEmitter, FocusHandle, Window, div, px, rgb};
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::input::{Input, InputState};
use gpui_kit::component::switch::Switch;
use gpui_kit::component::{ActiveTheme, Icon, IconName, h_flex, v_flex};
use uuid::Uuid;

use crate::host::{AuthMethod, Host, HostTag, TagColor};
use crate::secret::SecretString;

pub fn validate(name: &str, address: &str, port: u16, username: &str) -> Result<(), String> {
    if name.trim().is_empty() {
        return Err("Host name is required".into());
    }
    if address.trim().is_empty() {
        return Err("Address is required".into());
    }
    if username.trim().is_empty() {
        return Err("Username is required".into());
    }
    if port == 0 {
        return Err("Invalid port".into());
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
        .ok_or_else(|| "Invalid port".into())
}

/// Keep an existing key passphrase when the (masked) field was left blank
/// while editing a key-based host.
pub fn resolve_passphrase(entered: &str, original: Option<&SecretString>) -> Option<SecretString> {
    let entered = entered.trim();
    if entered.is_empty() {
        original.cloned()
    } else {
        Some(SecretString::new(entered))
    }
}

/// Parse the comma-separated tag field. The first tag takes `first_color`;
/// other tags keep the color they already had (matched by name) or default.
pub fn parse_tags(raw: &str, first_color: TagColor, existing: &[HostTag]) -> Vec<HostTag> {
    raw.split(',')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .enumerate()
        .map(|(i, name)| {
            let color = if i == 0 {
                first_color
            } else {
                existing
                    .iter()
                    .find(|t| t.name == name)
                    .map(|t| t.color)
                    .unwrap_or_default()
            };
            HostTag::new(name, color)
        })
        .collect()
}

#[derive(Clone, Copy, Debug)]
pub enum HostDialogMode {
    Add,
    Edit(Uuid),
}

// `Host` grew with macros/cwds; boxing would change the event API consumed by workspace.rs.
#[allow(clippy::large_enum_variant)]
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
    first_tag_color: TagColor,
    read_only: bool,
    /// Host being edited; fields without a form control (cwds, macros, tag
    /// colors) are carried over on save.
    original: Option<Host>,
    error: Option<String>,
    original_passphrase: Option<SecretString>,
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
            first_tag_color: TagColor::default(),
            read_only: true,
            original: None,
            error: None,
            original_passphrase: None,
            _focus: cx.focus_handle(),
        }
    }

    pub fn with_host(&mut self, host: &Host, window: &mut Window, cx: &mut Context<Self>) {
        let pass = match &host.auth {
            AuthMethod::Password(p) => p.to_string(),
            AuthMethod::PrivateKey { passphrase, .. } => {
                passphrase.as_ref().map(|p| p.to_string()).unwrap_or_default()
            }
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
        let tags = host.tags.iter().map(|t| t.name.as_str()).collect::<Vec<_>>().join(", ");
        self.tags.update(cx, |i, cx| i.set_value(tags, window, cx));
        self.first_tag_color = host.tags.first().map(|t| t.color).unwrap_or_default();
        self.read_only = host.read_only;
        self.original = Some(host.clone());
        cx.notify();
    }

    /// Surface a failure that happened outside the dialog (for example the
    /// vault refusing to save) without closing it.
    pub fn show_error(&mut self, message: impl Into<String>, cx: &mut Context<Self>) {
        self.error = Some(message.into());
        cx.notify();
    }

    fn save(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.error = None;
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
            AuthMethod::Password(SecretString::new(
                self.password.read(cx).value().to_string(),
            ))
        } else {
            let pass = self.key_passphrase.read(cx).value().to_string();
            AuthMethod::PrivateKey {
                path: key_path,
                passphrase: resolve_passphrase(&pass, self.original_passphrase.as_ref()),
            }
        };
        let existing = self.original.as_ref().map(|h| h.tags.as_slice()).unwrap_or(&[]);
        let tags = parse_tags(&self.tags.read(cx).value(), self.first_tag_color, existing);
        let id = match self.mode {
            HostDialogMode::Add => Uuid::new_v4(),
            HostDialogMode::Edit(id) => id,
        };
        let mut host = Host::new(name, address, port, username, auth);
        host.id = id;
        host.tags = tags;
        host.read_only = self.read_only;
        if let Some(original) = &self.original {
            host.terminal_cwd = original.terminal_cwd.clone();
            host.sftp_cwd = original.sftp_cwd.clone();
            host.terminal_enabled = original.terminal_enabled;
            host.sftp_enabled = original.sftp_enabled;
        }
        cx.emit(HostDialogEvent::Save(host));
        cx.notify();
        let _ = window;
    }
}

impl gpui_kit::gpui::Render for HostDialog {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let error = self.error.clone().unwrap_or_default();
        let muted = cx.theme().muted_foreground;
        let danger = cx.theme().danger;
        let selected_border = cx.theme().foreground;
        let first_tag_color = self.first_tag_color;
        let swatches = TagColor::ALL.into_iter().map(|color| {
            div()
                .id(("tag-color", color as usize))
                .size(px(16.))
                .rounded_full()
                .cursor_pointer()
                .bg(rgb(color.rgb()))
                .border_2()
                .border_color(if color == first_tag_color {
                    selected_border
                } else {
                    gpui_kit::gpui::transparent_black()
                })
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.first_tag_color = color;
                    cx.notify();
                }))
        });
        let field = |label: &'static str, input: &Entity<InputState>| {
            v_flex()
                .gap(px(4.))
                .child(div().text_sm().text_color(muted).child(label))
                .child(Input::new(input))
        };
        // Masked fields get the built-in eye toggle to reveal their value.
        let secret_field = |label: &'static str, input: &Entity<InputState>| {
            v_flex()
                .gap(px(4.))
                .child(div().text_sm().text_color(muted).child(label))
                .child(Input::new(input).mask_toggle())
        };
        v_flex()
            .id("host-dialog")
            .debug_selector(|| "#host-dialog".to_string())
            .gap(px(12.))
            .child(field("Host name", &self.name))
            .child(field("Address", &self.address))
            .child(
                h_flex()
                    .gap(px(12.))
                    .child(div().flex_1().child(field("Port", &self.port)))
                    .child(div().flex_1().child(field("Username", &self.username))),
            )
            .child(secret_field("Password", &self.password))
            .child(field("Key path", &self.key_path))
            .child(secret_field("Key passphrase", &self.key_passphrase))
            .child(field("Tags (comma-separated)", &self.tags))
            .child(
                v_flex()
                    .gap(px(4.))
                    .child(div().text_sm().text_color(muted).child("First tag color"))
                    .child(h_flex().gap(px(6.)).children(swatches)),
            )
            .child(
                Switch::new("host-read-only")
                    .label("Read-only")
                    .checked(self.read_only)
                    .on_click(cx.listener(|this, checked: &bool, _, cx| {
                        this.read_only = *checked;
                        cx.notify();
                    })),
            )
            .child(if error.is_empty() {
                div().into_any()
            } else {
                h_flex()
                    .id("dialog-error")
                    .debug_selector(|| "#dialog-error".to_string())
                    .items_start()
                    .gap(px(8.))
                    .text_sm()
                    .text_color(danger)
                    .child(Icon::new(IconName::TriangleAlert))
                    .child(format!("{error}. Check the fields and try again."))
                    .into_any()
            })
            .child(
                h_flex()
                    .gap(px(8.))
                    .justify_end()
                    .child(
                        Button::new("cancel-host")
                            .label("Cancel").cursor_pointer()
                            .ghost().cursor_pointer()
                            .on_click(cx.listener(|_, _, _, cx| cx.emit(HostDialogEvent::Cancel))),
                    )
                    .child(
                        div()
                            .debug_selector(|| "#save-host".to_string())
                            .child(
                                Button::new("save-host")
                                    .label("Save")
                                    .primary().cursor_pointer()
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.save(window, cx)
                                    })),
                            ),
                    ),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::{parse_port, parse_tags, resolve_passphrase, validate};
    use crate::host::{HostTag, TagColor};
    use crate::secret::SecretString;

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

    #[tokio::test]
    async fn save_emits_the_host_and_shows_then_clears_errors() {
        use std::cell::RefCell;
        use std::rc::Rc;
        use gpui_kit::gpui::AppContext as _;

        let _guard = tokio::runtime::Handle::current().enter();
        let cx = gpui_kit::gpui::TestAppContext::single();
        cx.update(gpui_kit::component::init);
        let (window, dialog) = cx.update(|cx| {
            gpui_kit::open_window(
                gpui_kit::gpui::WindowOptions::default(),
                cx,
                |window, cx| {
                    cx.new(|cx| super::HostDialog::new(super::HostDialogMode::Add, window, cx))
                },
            )
            .expect("open dialog window")
        });
        let cx = gpui_kit::gpui::VisualTestContext::from_window(window, &cx).into_mut();
        cx.run_until_parked();

        let saved = Rc::new(RefCell::new(None));
        let sink = saved.clone();
        cx.update(|_, cx| {
            cx.subscribe(
                &dialog,
                move |_: gpui_kit::gpui::Entity<super::HostDialog>,
                      event: &super::HostDialogEvent,
                      _: &mut gpui_kit::gpui::App| {
                    if let super::HostDialogEvent::Save(host) = event {
                        *sink.borrow_mut() = Some(host.clone());
                    }
                },
            )
            .detach();
        });

        dialog.update_in(cx, |this, window, cx| {
            this.name.update(cx, |i, cx| i.set_value("box", window, cx));
            this.address
                .update(cx, |i, cx| i.set_value("example.com", window, cx));
            this.username
                .update(cx, |i, cx| i.set_value("root", window, cx));
            this.show_error("Vault is locked", cx);
        });
        cx.run_until_parked();
        assert!(
            cx.debug_bounds("#dialog-error").is_some(),
            "the dialog must be able to show a workspace-side failure"
        );

        let save = cx.debug_bounds("#save-host").expect("save button bounds");
        cx.simulate_click(
            save.center(),
            gpui_kit::gpui::Modifiers::default(),
        );
        cx.run_until_parked();

        let host = saved.borrow().clone().expect("Save event");
        assert_eq!(host.name, "box");
        assert_eq!(host.address, "example.com");
        assert_eq!(host.username, "root");
        assert_eq!(host.port, 22);
        assert!(host.read_only, "new hosts default to read-only");
        assert!(
            cx.debug_bounds("#dialog-error").is_none(),
            "a successful save must clear the previous error"
        );
    }

    #[test]
    fn parse_tags_colors_first_and_preserves_others() {
        let existing = [HostTag::new("web", TagColor::Blue)];
        let tags = parse_tags(" prod, web ,, new", TagColor::Red, &existing);
        assert_eq!(
            tags,
            vec![
                HostTag::new("prod", TagColor::Red),
                HostTag::new("web", TagColor::Blue),
                HostTag::new("new", TagColor::Gray),
            ]
        );
    }

    #[test]
    fn parse_port_accepts_valid_values() {
        assert_eq!(parse_port("22").unwrap(), 22);
        assert_eq!(parse_port(" 2222 ").unwrap(), 2222);
        assert_eq!(parse_port("65535").unwrap(), 65535);
    }

    #[test]
    fn blank_passphrase_keeps_original() {
        let original = SecretString::new("secret");
        assert_eq!(
            resolve_passphrase("", Some(&original)),
            Some(SecretString::new("secret"))
        );
        assert_eq!(
            resolve_passphrase("   ", Some(&original)),
            Some(SecretString::new("secret"))
        );
        assert_eq!(
            resolve_passphrase("new", Some(&original)),
            Some(SecretString::new("new"))
        );
        assert_eq!(resolve_passphrase("", None), None);
    }
}
