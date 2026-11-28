//! The Devices page: the Devices allowed to reach the Instance, adding one
//! (its Device Token shown this once) and revoking one.

use std::sync::Arc;
use std::time::{Duration, Instant};

use gpui_kit::assets::IconName;
use gpui_kit::component::alert::Alert;
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::tag::Tag;
use gpui_kit::component::{ActiveTheme, WindowExt, h_flex, v_flex};
use gpui_kit::{
    AnyElement, AppContext, ClipboardItem, Context, Entity, FontWeight, IntoElement, ParentElement,
    Render, Role, SharedString, Styled, Task, TestSupportExt, WeakEntity, Window, div, prelude::*,
    px,
};
use zenkumo_core::DeviceToken;
use zenkumo_instance::{Client, ClientError};

use super::{Main, Screen, ZenkumoApp, field, muted, unreachable};
use crate::devices;

/// `1:05` for 65 seconds.
fn countdown(left: Duration) -> String {
    let s = left.as_secs();
    format!("{}:{:02}", s / 60, s % 60)
}

pub(super) fn render(main: &Main, address: &str, cx: &mut Context<ZenkumoApp>) -> AnyElement {
    let mut page = v_flex().gap_4();
    if let Some(why) = &main.unreachable {
        page = page.child(unreachable(why, main.as_of, address, main.retrying, cx));
    }
    page = page.child(
        h_flex()
            .gap_4()
            .justify_between()
            .child(div().flex_1().min_w_0().child(muted(
                "The computers and phones allowed to reach this Instance, each with its own Device Token. Revoking one shuts out that Device alone.",
                cx,
            )))
            .child(
                Button::new("add-device")
                    .primary()
                    .icon(IconName::Plus)
                    .label("Add Device")
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.open_device_dialog(window, cx);
                    })),
            ),
    );
    if let Some(problem) = &main.device_problem {
        page = page.child(
            div()
                .id("device-problem")
                .role(Role::Alert)
                .test_support()
                .aria_label(SharedString::from(problem.clone()))
                .child(Alert::error("device-problem-alert", problem.clone())),
        );
    }
    let Some(listed) = &main.devices else {
        if main.unreachable.is_none() {
            page = page.child(muted("Loading\u{2026}", cx));
        }
        return page.into_any_element();
    };
    let mut table = v_flex();
    for name in &listed.names {
        let this_one = listed.this_device.as_ref() == Some(name);
        table = table.child(row(name, this_one, cx));
    }
    if main.unreachable.is_some() {
        table = table.opacity(0.6);
    }
    page.child(table).into_any_element()
}

fn row(name: &str, this_one: bool, cx: &mut Context<ZenkumoApp>) -> AnyElement {
    let label = if this_one {
        format!("{name}, this computer")
    } else {
        name.to_owned()
    };
    let mut who = h_flex().flex_1().min_w_0().gap_2().child(
        div()
            .font_weight(FontWeight::MEDIUM)
            .overflow_hidden()
            .text_ellipsis()
            .child(name.to_owned()),
    );
    if this_one {
        who = who.child(Tag::secondary().child("This computer"));
    }
    let revoking = name.to_owned();
    h_flex()
        .id(SharedString::from(format!("device-{name}")))
        .test_support()
        .aria_label(SharedString::from(label))
        .py_2()
        .gap_3()
        .border_b_1()
        .border_color(cx.theme().border)
        .child(who)
        .child(
            Button::new(SharedString::from(format!("revoke-{name}")))
                .ghost()
                .label("Revoke\u{2026}")
                .on_click(cx.listener(move |_, _, window, cx| {
                    ZenkumoApp::confirm_revoke(revoking.clone(), this_one, window, cx);
                })),
        )
        .into_any_element()
}

impl ZenkumoApp {
    pub(super) fn load_devices(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(client) = self.client.clone() else {
            return;
        };
        cx.spawn_in(window, async move |this, cx| {
            let result = cx
                .background_spawn(async move { devices::list(&client) })
                .await;
            this.update_in(cx, |this, _, cx| {
                let Screen::Main(main) = &mut this.screen else {
                    return;
                };
                match result {
                    Ok(listed) => main.devices = Some(listed),
                    // The Overview's next look says what is wrong, and
                    // signs out a revoked Device Token.
                    Err(ClientError::UnknownDeviceToken(_)) => {}
                    Err(e) => main.unreachable = Some(e.to_string()),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn open_device_dialog(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(client) = self.client.clone() else {
            return;
        };
        let app = cx.entity().downgrade();
        let form = cx.new(|cx| DeviceDialog::new(app, client, window, cx));
        // The token is shown only once, so only the dialog's own buttons
        // close it.
        window.open_dialog(cx, move |dialog, _, cx| {
            dialog
                .title(form.read(cx).title())
                .w(px(520.))
                .overlay_closable(false)
                .keyboard(false)
                .close_button(false)
                .child(form.clone())
        });
    }

    fn confirm_revoke(name: String, this_one: bool, window: &mut Window, cx: &mut Context<Self>) {
        let app = cx.entity().downgrade();
        let warning = if this_one {
            format!(
                "{name} is this computer: revoking its Device Token signs this app out, and it can only come back with a new Device Token."
            )
        } else {
            format!(
                "{name} is shut out at once, and can only come back with a new Device Token. Every other Device keeps its access."
            )
        };
        window.open_dialog(cx, move |dialog, _, cx| {
            let (app, name) = (app.clone(), name.clone());
            dialog
                .title(SharedString::from(format!("Revoke {name}?")))
                .w(px(480.))
                .child(
                    div()
                        .id("revoke-warning")
                        .test_support()
                        .aria_label(SharedString::from(warning.clone()))
                        .child(muted(warning.clone(), cx)),
                )
                .footer(
                    h_flex()
                        .gap_2()
                        .justify_end()
                        .child(
                            Button::new("cancel-revoke")
                                .ghost()
                                .label("Cancel")
                                .on_click(|_, window, cx| window.close_dialog(cx)),
                        )
                        .child(
                            Button::new("confirm-revoke")
                                .danger()
                                .label("Revoke")
                                .on_click(move |_, window, cx| {
                                    window.close_dialog(cx);
                                    app.update(cx, |this, cx| {
                                        this.revoke(name.clone(), this_one, window, cx);
                                    })
                                    .ok();
                                }),
                        ),
                )
        });
    }

    fn revoke(
        &mut self,
        name: String,
        this_one: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(client) = self.client.clone() else {
            return;
        };
        if let Screen::Main(main) = &mut self.screen {
            main.device_problem = None;
        }
        cx.spawn_in(window, async move |this, cx| {
            let revoking = name.clone();
            let result = cx
                .background_spawn(async move { devices::revoke(&client, &revoking) })
                .await;
            this.update_in(cx, |this, window, cx| match result {
                Ok(()) if this_one => this.sign_out(window, cx),
                Ok(()) => this.load_devices(window, cx),
                Err(e) => {
                    if let Screen::Main(main) = &mut this.screen {
                        main.device_problem = Some(format!("Couldn't revoke {name}: {e}"));
                    }
                    cx.notify();
                }
            })
            .ok();
        })
        .detach();
    }

    /// Puts `token` on the clipboard, and takes it off again later if it
    /// is still there; how long it stays.
    fn copy_token(&mut self, token: String, cx: &mut Context<Self>) -> Duration {
        cx.write_to_clipboard(ClipboardItem::new_string(token.clone()));
        let after = self.clipboard_clears_after;
        self.clearing_clipboard = Some(cx.spawn(async move |_, cx| {
            cx.background_executor().timer(after).await;
            cx.update(|cx| {
                let still = cx.read_from_clipboard().and_then(|c| c.text());
                if still.as_deref() == Some(token.as_str()) {
                    cx.write_to_clipboard(ClipboardItem::new_string(String::new()));
                }
            });
        }));
        after
    }
}

/// A Device just added, with its Device Token.
struct Added {
    name: String,
    token: DeviceToken,
}

/// The Add Device dialog: a name, then the new Device Token.
struct DeviceDialog {
    app: WeakEntity<ZenkumoApp>,
    client: Arc<Client>,
    name: Entity<InputState>,
    error: Option<String>,
    busy: bool,
    added: Option<Added>,
    /// When the token goes off the clipboard, once copied.
    clears_at: Option<Instant>,
    /// Done was pressed before the token was copied.
    not_copied: bool,
    /// Moves the clipboard countdown on.
    ticking: Option<Task<()>>,
}

impl DeviceDialog {
    fn new(
        app: WeakEntity<ZenkumoApp>,
        client: Arc<Client>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let name = cx.new(|cx| InputState::new(window, cx).placeholder("e.g. laptop"));
        cx.subscribe_in(&name, window, |this: &mut Self, _, event, window, cx| {
            if matches!(event, InputEvent::PressEnter { .. }) {
                this.add(window, cx);
            }
        })
        .detach();
        name.update(cx, |input, cx| input.focus(window, cx));
        DeviceDialog {
            app,
            client,
            name,
            error: None,
            busy: false,
            added: None,
            clears_at: None,
            not_copied: false,
            ticking: None,
        }
    }

    fn title(&self) -> SharedString {
        match &self.added {
            None => "Add a Device".into(),
            Some(added) => format!("Device Token for {}", added.name).into(),
        }
    }

    fn add(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.busy || self.added.is_some() {
            return;
        }
        let name = self.name.read(cx).value().trim().to_owned();
        let client = self.client.clone();
        self.busy = true;
        self.error = None;
        cx.notify();
        cx.spawn_in(window, async move |this, cx| {
            let adding = name.clone();
            let result = cx
                .background_spawn(async move { devices::add(&client, &adding) })
                .await;
            this.update_in(cx, |this, window, cx| {
                this.busy = false;
                match result {
                    Ok(token) => {
                        this.added = Some(Added { name, token });
                        this.app
                            .update(cx, |app, cx| app.load_devices(window, cx))
                            .ok();
                    }
                    Err(e) => this.error = Some(e),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn copy(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(added) = &self.added else {
            return;
        };
        let token = added.token.expose().to_owned();
        let Ok(after) = self.app.update(cx, |app, cx| app.copy_token(token, cx)) else {
            return;
        };
        self.clears_at = Some(Instant::now() + after);
        self.not_copied = false;
        self.ticking = Some(cx.spawn_in(window, async move |this, cx| {
            loop {
                cx.background_executor().timer(Duration::from_secs(1)).await;
                if this.update(cx, |_, cx| cx.notify()).is_err() {
                    return;
                }
            }
        }));
        cx.notify();
    }

    fn done(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.clears_at.is_none() && !self.not_copied {
            self.not_copied = true;
            cx.notify();
            return;
        }
        window.close_dialog(cx);
    }

    fn naming(&self, cx: &mut Context<Self>) -> AnyElement {
        v_flex()
            .gap_4()
            .child(muted(
                "Name it after the computer or phone it is for. Its Device Token is shown next, once.",
                cx,
            ))
            .child(field(
                "Name",
                Input::new(&self.name).id("device-name").aria_label("Name"),
                self.error.clone(),
                "device-name-error",
                cx,
            ))
            .child(
                h_flex()
                    .gap_2()
                    .justify_end()
                    .child(
                        Button::new("cancel-device")
                            .ghost()
                            .label("Cancel")
                            .on_click(|_, window, cx| window.close_dialog(cx)),
                    )
                    .child(
                        Button::new("save-device")
                            .primary()
                            .label("Add")
                            .loading(self.busy)
                            .on_click(cx.listener(|this, _, window, cx| this.add(window, cx))),
                    ),
            )
            .into_any_element()
    }

    fn showing(&self, added: &Added, cx: &mut Context<Self>) -> AnyElement {
        let token = added.token.expose().to_owned();
        let mut column = v_flex()
            .gap_4()
            .child(Alert::warning(
                "token-once",
                format!(
                    "Shown only this once. Copy it now and paste it into Zenkumo on {}.",
                    added.name
                ),
            ))
            .child(
                h_flex()
                    .gap_2()
                    .child(
                        div()
                            .id("new-device-token")
                            .test_support()
                            .aria_label(SharedString::from(token.clone()))
                            .flex_1()
                            .min_w_0()
                            .px_3()
                            .py_2()
                            .rounded_md()
                            .border_1()
                            .border_color(cx.theme().border)
                            .bg(cx.theme().muted)
                            .font_family(cx.theme().mono_font_family.clone())
                            .text_sm()
                            .overflow_hidden()
                            .text_ellipsis()
                            .child(token),
                    )
                    .child(
                        Button::new("copy-token")
                            .outline()
                            .icon(if self.clears_at.is_some() {
                                IconName::CopyCheck
                            } else {
                                IconName::Copy
                            })
                            .label(if self.clears_at.is_some() {
                                "Copied"
                            } else {
                                "Copy"
                            })
                            .on_click(cx.listener(|this, _, window, cx| this.copy(window, cx))),
                    ),
            );
        if let Some(at) = self.clears_at {
            let left = at.saturating_duration_since(Instant::now());
            column = column.child(muted(
                format!("On the clipboard; it clears in {}.", countdown(left)),
                cx,
            ));
        }
        if self.not_copied {
            column = column.child(
                h_flex()
                    .id("not-copied")
                    .role(Role::Alert)
                    .test_support()
                    .aria_label("Not copied yet, and it can't be shown again")
                    .gap_2()
                    .justify_between()
                    .child(
                        div()
                            .text_sm()
                            .text_color(cx.theme().danger)
                            .child("Not copied yet, and it can't be shown again."),
                    )
                    .child(
                        Button::new("close-anyway")
                            .ghost()
                            .label("Close anyway")
                            .on_click(|_, window, cx| window.close_dialog(cx)),
                    ),
            );
        }
        column
            .child(
                h_flex().justify_end().child(
                    Button::new("done-device")
                        .primary()
                        .label("Done")
                        .on_click(cx.listener(|this, _, window, cx| this.done(window, cx))),
                ),
            )
            .into_any_element()
    }
}

impl Render for DeviceDialog {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        match &self.added {
            None => self.naming(cx),
            Some(added) => self.showing(added, cx),
        }
    }
}
