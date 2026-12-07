use crate::vault::Vault;
use gpui_kit::gpui::*;
use gpui_kit::gpui::prelude::*;
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::{ActiveTheme, v_flex};

pub enum UnlockEvent {
    Unlocked(Vault),
}

pub struct UnlockView {
    password_input: Entity<InputState>,
    error: Option<String>,
    vault_exists: bool,
}

impl UnlockView {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let password_input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("Master password")
                .masked(true)
        });

        cx.subscribe_in(&password_input, window, |this, _, event, _window, cx| {
            if matches!(event, InputEvent::PressEnter { .. }) {
                this.submit(cx);
            }
        })
        .detach();

        Self {
            password_input,
            error: None,
            vault_exists: Vault::exists(),
        }
    }

    fn submit(&mut self, cx: &mut Context<Self>) {
        let password = self.password_input.read(cx).value().to_string();

        if password.is_empty() {
            self.error = Some("Enter a master password".into());
            cx.notify();
            return;
        }

        let result = if self.vault_exists {
            Vault::unlock(&password)
        } else {
            Vault::create(&password)
        };

        match result {
            Ok(vault) => {
                self.error = None;
                cx.emit(UnlockEvent::Unlocked(vault));
            }
            Err(e) => {
                // AES-GCM's auth check means a wrong password lands here
                // reliably -- see vault/crypto.rs -- so this message is
                // accurate, not a generic catch-all.
                self.error = Some(e.to_string());
                cx.notify();
            }
        }
    }
}

impl EventEmitter<UnlockEvent> for UnlockView {}

impl Render for UnlockView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let title = if self.vault_exists {
            "Unlock vault"
        } else {
            "Create a new vault"
        };
        let label = if self.vault_exists {
            "Unlock"
        } else {
            "Create vault"
        };
        let hint = if self.vault_exists {
            "Enter the master password to decrypt your hosts."
        } else {
            "This password encrypts the host list on disk. It cannot be recovered."
        };

        v_flex()
            .size_full()
            .items_center()
            .justify_center()
            .bg(cx.theme().background)
            .text_color(cx.theme().foreground)
            .child(
                v_flex()
                    .w(px(360.))
                    .gap_3()
                    .p(px(16.))
                    .bg(cx.theme().popover)
                    .border_1()
                    .border_color(cx.theme().border)
                    .rounded(cx.theme().radius_lg)
                    .child(div().text_xl().child(title))
                    .child(
                        div()
                            .text_sm()
                            .text_color(cx.theme().muted_foreground)
                            .child(hint),
                    )
                    .child(Input::new(&self.password_input))
                    .when_some(self.error.clone(), |this, err| {
                        this.child(div().text_sm().text_color(cx.theme().danger).child(err))
                    })
                    .child(
                        Button::new("unlock-btn")
                            .label(label)
                            .primary().cursor_pointer()
                            .w_full()
                            .on_click(cx.listener(|this, _event, _window, cx| {
                                this.submit(cx);
                            })),
                    ),
            )
    }
}
