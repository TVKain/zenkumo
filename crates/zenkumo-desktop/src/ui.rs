//! The window: sign in, unlock, then the drive's control panel.

use std::sync::Arc;

use gpui_kit::assets::IconName;
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::sidebar::{Sidebar, SidebarMenu, SidebarMenuItem};
use gpui_kit::component::{ActiveTheme, h_flex, v_flex};
use gpui_kit::{
    AnyElement, App, AppContext, Context, Entity, FontWeight, IntoElement, ParentElement, Render,
    Role, SharedString, Styled, TestSupportExt, Window, div, prelude::*, px,
};
use zenkumo_instance::{Client, ClientError};

use crate::overview::{self, Loaded, Overview, Room};
use crate::remember::Remembered;
use crate::sign_in::{Field, FieldError, InstanceAddress, Reached, sign_in};
use crate::words::{ago, size};

/// The sidebar's pages.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Page {
    Overview,
    StorageAccounts,
    Devices,
    Settings,
}

impl Page {
    const ALL: [Page; 4] = [
        Page::Overview,
        Page::StorageAccounts,
        Page::Devices,
        Page::Settings,
    ];

    fn title(self) -> &'static str {
        match self {
            Page::Overview => "Overview",
            Page::StorageAccounts => "Storage Accounts",
            Page::Devices => "Devices",
            Page::Settings => "Settings",
        }
    }

    fn icon(self) -> IconName {
        match self {
            Page::Overview => IconName::LayoutDashboard,
            Page::StorageAccounts => IconName::HardDrive,
            Page::Devices => IconName::Laptop,
            Page::Settings => IconName::Settings,
        }
    }
}

enum Screen {
    /// Reaching the remembered Instance.
    Connecting,
    SignIn(SignInForm),
    Unlock(UnlockForm),
    Main(Main),
}

struct SignInForm {
    address: Entity<InputState>,
    token: Entity<InputState>,
    allow_plain_http: bool,
    error: Option<FieldError>,
    busy: bool,
}

struct UnlockForm {
    passphrase: Entity<InputState>,
    error: Option<String>,
    busy: bool,
}

struct Main {
    page: Page,
    overview: Option<Overview>,
    error: Option<String>,
}

/// The whole window.
pub struct ZenkumoApp {
    remembered: Remembered,
    instance: Option<InstanceAddress>,
    client: Option<Arc<Client>>,
    screen: Screen,
}

impl ZenkumoApp {
    /// Signs in to the remembered Instance with the remembered Device Token,
    /// or asks for both.
    pub fn new(remembered: Remembered, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let instance = remembered.settings.instance();
        let token = remembered.tokens.get();
        let mut app = ZenkumoApp {
            remembered,
            instance: instance.clone(),
            client: None,
            screen: Screen::Connecting,
        };
        match (instance, token) {
            (Some(instance), Some(token)) => Self::reach(instance, token, window, cx),
            _ => app.show_sign_in(None, window, cx),
        }
        app
    }

    fn show_sign_in(
        &mut self,
        error: Option<FieldError>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let url = self
            .instance
            .as_ref()
            .map(|i| i.url.clone())
            .unwrap_or_default();
        let address = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("https://zenkumo.example.com")
                .default_value(url)
        });
        let token = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("Device Token")
                .masked(true)
        });
        for input in [&address, &token] {
            cx.subscribe_in(input, window, |this, _, event, window, cx| {
                if matches!(event, InputEvent::PressEnter { .. }) {
                    this.submit_sign_in(window, cx);
                }
            })
            .detach();
        }
        let focus = match error.as_ref().map(|e| e.field) {
            Some(Field::DeviceToken) => &token,
            _ => &address,
        };
        focus.update(cx, |input, cx| input.focus(window, cx));
        self.screen = Screen::SignIn(SignInForm {
            address,
            token,
            allow_plain_http: self.instance.as_ref().is_some_and(|i| i.allow_plain_http),
            error,
            busy: false,
        });
        cx.notify();
    }

    fn submit_sign_in(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Screen::SignIn(form) = &mut self.screen else {
            return;
        };
        if form.busy {
            return;
        }
        let instance = InstanceAddress {
            url: form.address.read(cx).value().trim().to_owned(),
            allow_plain_http: form.allow_plain_http,
        };
        let token = form.token.read(cx).value().trim().to_owned();
        form.busy = true;
        form.error = None;
        cx.notify();
        Self::reach(instance, token, window, cx);
    }

    /// Signs in in the background; a wrong address or Device Token goes
    /// back to the sign-in form, said next to its field.
    fn reach(
        instance: InstanceAddress,
        token: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        cx.spawn_in(window, async move |this, cx| {
            let tried = instance.clone();
            let kept = token.clone();
            let result = cx
                .background_spawn(async move { sign_in(&tried, &token) })
                .await;
            this.update_in(cx, |this, window, cx| match result {
                Ok((client, reached)) => {
                    // Losing the settings file only means asking again
                    // at the next launch.
                    let _ = this.remembered.settings.remember(&instance);
                    let _ = this.remembered.tokens.set(&kept);
                    this.instance = Some(instance);
                    this.client = Some(Arc::new(client));
                    match reached {
                        Reached::Locked => this.show_unlock(None, window, cx),
                        Reached::Unlocked => this.show_main(window, cx),
                    }
                }
                Err(error) => {
                    this.instance = Some(instance);
                    this.show_sign_in(Some(error), window, cx);
                }
            })
            .ok();
        })
        .detach();
    }

    fn show_unlock(&mut self, error: Option<String>, window: &mut Window, cx: &mut Context<Self>) {
        let passphrase = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("Passphrase")
                .masked(true)
        });
        cx.subscribe_in(&passphrase, window, |this, _, event, window, cx| {
            if matches!(event, InputEvent::PressEnter { .. }) {
                this.submit_unlock(window, cx);
            }
        })
        .detach();
        passphrase.update(cx, |input, cx| input.focus(window, cx));
        self.screen = Screen::Unlock(UnlockForm {
            passphrase,
            error,
            busy: false,
        });
        cx.notify();
    }

    fn submit_unlock(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (Screen::Unlock(form), Some(client)) = (&mut self.screen, &self.client) else {
            return;
        };
        if form.busy {
            return;
        }
        let passphrase = form.passphrase.read(cx).value().to_string();
        if passphrase.is_empty() {
            form.error = Some("Give the drive's Passphrase".into());
            cx.notify();
            return;
        }
        form.busy = true;
        form.error = None;
        cx.notify();
        let client = client.clone();
        cx.spawn_in(window, async move |this, cx| {
            let result = cx
                .background_spawn(async move { client.unlock(&passphrase) })
                .await;
            this.update_in(cx, |this, window, cx| match result {
                Ok(()) => this.show_main(window, cx),
                Err(ClientError::WrongPassphrase(_)) => this.show_unlock(
                    Some("That is not this drive's Passphrase".into()),
                    window,
                    cx,
                ),
                Err(e) => this.show_unlock(Some(e.to_string()), window, cx),
            })
            .ok();
        })
        .detach();
    }

    fn show_main(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.screen = Screen::Main(Main {
            page: Page::Overview,
            overview: None,
            error: None,
        });
        cx.notify();
        self.load_overview(window, cx);
    }

    fn load_overview(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(client) = self.client.clone() else {
            return;
        };
        cx.spawn_in(window, async move |this, cx| {
            let result = cx
                .background_spawn(async move { overview::load(&client) })
                .await;
            this.update_in(cx, |this, window, cx| match result {
                Ok(Loaded::Locked) => this.show_unlock(None, window, cx),
                Ok(Loaded::Ready(overview)) => {
                    if let Screen::Main(main) = &mut this.screen {
                        main.overview = Some(overview);
                        main.error = None;
                        cx.notify();
                    }
                }
                Err(e) => {
                    if let Screen::Main(main) = &mut this.screen {
                        main.error = Some(e.to_string());
                        cx.notify();
                    }
                }
            })
            .ok();
        })
        .detach();
    }

    /// Forgets the Instance and the Device Token.
    fn sign_out(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.remembered.forget();
        self.instance = None;
        self.client = None;
        self.show_sign_in(None, window, cx);
    }

    fn go_to(&mut self, page: Page, cx: &mut Context<Self>) {
        if let Screen::Main(main) = &mut self.screen {
            main.page = page;
            cx.notify();
        }
    }

    fn render_sign_in(&self, form: &SignInForm, cx: &mut Context<Self>) -> AnyElement {
        let error_on = |field| {
            form.error
                .as_ref()
                .filter(|e| e.field == field)
                .map(|e| e.message.clone())
        };
        let mut card = v_flex()
            .w(px(440.))
            .gap_4()
            .child(heading("Sign in to your Instance"))
            .child(muted(
                "This computer becomes one of the drive's Devices. Make its Device Token on the Instance with `zenkumo device add <name>`.",
                cx,
            ))
            .child(field(
                "Instance address",
                Input::new(&form.address).id("address").aria_label("Instance address"),
                error_on(Field::Address),
                "address-error",
                cx,
            ))
            .child(field(
                "Device Token",
                Input::new(&form.token)
                    .id("device-token")
                    .aria_label("Device Token")
                    .mask_toggle(),
                error_on(Field::DeviceToken),
                "device-token-error",
                cx,
            ))
            .child(
                Checkbox::new("allow-plain-http")
                    .label("Allow plain HTTP (private network such as Tailscale)")
                    .checked(form.allow_plain_http)
                    .on_change(cx.listener(|this, checked: &bool, _, cx| {
                        if let Screen::SignIn(form) = &mut this.screen {
                            form.allow_plain_http = *checked;
                            cx.notify();
                        }
                    })),
            );
        if form.allow_plain_http {
            card = card.child(warning(
                "Over plain HTTP the Device Token and Passphrase cross the network unprotected. Tick this only on a private network such as Tailscale.",
                cx,
            ));
        }
        if let Some(why) = &self.remembered.no_keychain {
            card = card.child(muted(
                format!("This computer has no keychain to keep the Device Token in ({why}), so you will be asked for it at each launch."),
                cx,
            ));
        }
        card = card.child(
            Button::new("sign-in")
                .primary()
                .label("Sign in")
                .loading(form.busy)
                .on_click(cx.listener(|this, _, window, cx| this.submit_sign_in(window, cx))),
        );
        centered(card, cx)
    }

    fn render_unlock(&self, form: &UnlockForm, cx: &mut Context<Self>) -> AnyElement {
        let address = self
            .instance
            .as_ref()
            .map(|i| i.url.clone())
            .unwrap_or_default();
        let card = v_flex()
            .w(px(400.))
            .gap_4()
            .child(heading("The drive is locked"))
            .child(muted(
                format!("The Instance at {address} serves nothing until it is unlocked with the drive's Passphrase."),
                cx,
            ))
            .child(field(
                "Passphrase",
                Input::new(&form.passphrase)
                    .id("passphrase")
                    .aria_label("Passphrase")
                    .mask_toggle(),
                form.error.clone(),
                "passphrase-error",
                cx,
            ))
            .child(
                h_flex()
                    .gap_2()
                    .child(
                        Button::new("unlock")
                            .primary()
                            .label("Unlock")
                            .loading(form.busy)
                            .on_click(cx.listener(|this, _, window, cx| this.submit_unlock(window, cx))),
                    )
                    .child(
                        Button::new("sign-out")
                            .ghost()
                            .label("Sign out")
                            .on_click(cx.listener(|this, _, window, cx| this.sign_out(window, cx))),
                    ),
            );
        centered(card, cx)
    }

    fn render_main(&self, main: &Main, cx: &mut Context<Self>) -> AnyElement {
        let mut menu = SidebarMenu::new();
        for page in Page::ALL {
            menu = menu.child(
                SidebarMenuItem::new(page.title())
                    .icon(page.icon())
                    .active(main.page == page)
                    .on_click(cx.listener(move |this, _, _, cx| this.go_to(page, cx))),
            );
        }
        let sidebar = Sidebar::new("sidebar")
            .header(
                div()
                    .p_2()
                    .font_weight(FontWeight::SEMIBOLD)
                    .child("Zenkumo"),
            )
            .child(menu);
        let address = self
            .instance
            .as_ref()
            .map(|i| i.url.clone())
            .unwrap_or_default();
        let toolbar =
            h_flex()
                .id("toolbar")
                .h(px(44.))
                .px_4()
                .gap_3()
                .justify_between()
                .border_b_1()
                .border_color(cx.theme().border)
                .child(
                    h_flex()
                        .gap_2()
                        .child(
                            div()
                                .font_weight(FontWeight::SEMIBOLD)
                                .child(main.page.title()),
                        )
                        .child(muted(address, cx)),
                )
                .child(
                    h_flex()
                        .gap_2()
                        .child(status_text("lock-state", "Unlocked", cx))
                        .child(Button::new("sign-out").ghost().label("Sign out").on_click(
                            cx.listener(|this, _, window, cx| this.sign_out(window, cx)),
                        )),
                );
        let body = match main.page {
            Page::Overview => render_overview(main, cx),
            page => muted(format!("{} arrives in a later release.", page.title()), cx),
        };
        h_flex()
            .size_full()
            .child(sidebar)
            .child(
                v_flex()
                    .flex_1()
                    .h_full()
                    .child(toolbar)
                    .child(div().id("page").flex_1().p_6().child(body)),
            )
            .into_any_element()
    }
}

impl Render for ZenkumoApp {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let content = match &self.screen {
            Screen::Connecting => centered(muted("Reaching the Instance\u{2026}", cx), cx),
            Screen::SignIn(form) => self.render_sign_in(form, cx),
            Screen::Unlock(form) => self.render_unlock(form, cx),
            Screen::Main(main) => self.render_main(main, cx),
        };
        div()
            .size_full()
            .bg(cx.theme().background)
            .text_color(cx.theme().foreground)
            .child(content)
    }
}

fn render_overview(main: &Main, cx: &App) -> AnyElement {
    if let Some(error) = &main.error {
        return warning(error.clone(), cx).into_any_element();
    }
    let Some(o) = &main.overview else {
        return muted("Loading\u{2026}", cx);
    };
    let health = if o.under_replicated_files == 0 {
        "Healthy: every file has all its Replicas".to_owned()
    } else {
        format!(
            "{} file(s) Under-replicated: Repair puts the missing Replicas back",
            o.under_replicated_files
        )
    };
    let last_scrub = o.last_scrub.as_ref().map_or_else(
        || "never".to_owned(),
        |s| {
            format!(
                "{}: {} checked, {} missing, {} corrupt",
                ago(s.at),
                s.report.checked,
                s.report.missing,
                s.report.corrupt
            )
        },
    );
    let room = match o.room {
        Room::Unlimited => "unlimited".to_owned(),
        Room::Bytes(b) => size(b),
    };
    v_flex()
        .gap_4()
        .child(stat("health", "Health", health, cx))
        .child(stat(
            "under-replicated",
            "Under-replicated files",
            o.under_replicated_files.to_string(),
            cx,
        ))
        .child(stat(
            "replication-factor",
            "Replication Factor",
            o.replication_factor.to_string(),
            cx,
        ))
        .child(stat("last-scrub", "Last Scrub", last_scrub, cx))
        .child(stat(
            "room",
            "Room",
            format!("{room} across {} Storage Account(s)", o.storage_accounts),
            cx,
        ))
        .into_any_element()
}

/// One labelled figure, readable by screen readers as "label: value".
fn stat(id: &'static str, label: &'static str, value: String, cx: &App) -> impl IntoElement {
    v_flex()
        .id(id)
        .role(Role::Status)
        .test_support()
        .aria_label(SharedString::from(format!("{label}: {value}")))
        .gap_1()
        .child(
            div()
                .text_sm()
                .text_color(cx.theme().muted_foreground)
                .child(label),
        )
        .child(div().text_lg().child(value))
}

fn status_text(id: &'static str, text: &'static str, cx: &App) -> impl IntoElement {
    div()
        .id(id)
        .role(Role::Status)
        .test_support()
        .aria_label(text)
        .text_sm()
        .text_color(cx.theme().muted_foreground)
        .child(text)
}

fn field(
    label: &'static str,
    input: Input,
    error: Option<String>,
    error_id: &'static str,
    cx: &App,
) -> impl IntoElement {
    let mut column = v_flex()
        .gap_1()
        .child(div().text_sm().font_weight(FontWeight::MEDIUM).child(label))
        .child(input);
    if let Some(error) = error {
        column = column.child(
            div()
                .id(error_id)
                .role(Role::Alert)
                .test_support()
                .aria_label(SharedString::from(error.clone()))
                .text_sm()
                .text_color(cx.theme().danger)
                .child(error),
        );
    }
    column
}

fn heading(text: &'static str) -> impl IntoElement {
    div()
        .text_xl()
        .font_weight(FontWeight::SEMIBOLD)
        .child(text)
}

fn muted(text: impl Into<SharedString>, cx: &App) -> AnyElement {
    div()
        .text_sm()
        .text_color(cx.theme().muted_foreground)
        .child(text.into())
        .into_any_element()
}

fn warning(text: impl Into<SharedString>, cx: &App) -> impl IntoElement {
    let text = text.into();
    div()
        .id("warning")
        .role(Role::Alert)
        .test_support()
        .aria_label(text.clone())
        .p_3()
        .rounded_md()
        .border_1()
        .border_color(cx.theme().warning)
        .text_sm()
        .child(text)
}

fn centered(content: impl IntoElement, _cx: &App) -> AnyElement {
    div()
        .size_full()
        .flex()
        .items_center()
        .justify_center()
        .child(content)
        .into_any_element()
}
