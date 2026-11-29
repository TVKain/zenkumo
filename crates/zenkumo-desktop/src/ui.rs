//! The window: sign in, unlock, then the drive's control panel.

use std::sync::Arc;
use std::time::{Duration, SystemTime};

use gpui_kit::assets::IconName;
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::sidebar::{Sidebar, SidebarMenu, SidebarMenuItem};
use gpui_kit::component::{ActiveTheme, h_flex, v_flex};
use gpui_kit::{
    AnyElement, App, AppContext, Context, Entity, FocusHandle, FontWeight, IntoElement, KeyBinding,
    ParentElement, Render, Role, SharedString, Styled, Task, TestSupportExt, Window, div,
    prelude::*, px,
};
use zenkumo_instance::{Client, ClientError, Devices};

use crate::mount::{self, Os, Runner};
use crate::overview::{self, Loaded, Overview, Room, attention};
use crate::remember::Remembered;
use crate::sign_in::{
    Field, FieldError, InstanceAddress, Reached, is_setup_code, sign_in, sign_in_with_setup_code,
    this_computers_name,
};
use crate::words::{ago, size};
use notice::{Kind, notice, titled};

mod accounts_page;
mod devices_page;
mod drive_mount;
pub use drive_mount::kept_drive;
mod files_page;
mod manage;
mod moves;
mod notice;
mod settings_page;
pub use settings_page::LaunchAtLogin;
mod transfers_panel;
mod upkeep_panel;
mod uploads;

/// The sidebar's pages.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Page {
    Files,
    Overview,
    StorageAccounts,
    Devices,
    Settings,
}

gpui_kit::actions!(
    zenkumo,
    [
        /// Show the Files page.
        GoToFiles,
        /// Show the Overview.
        GoToOverview,
        /// Show the Storage Accounts page.
        GoToStorageAccounts,
        /// Show the Devices page.
        GoToDevices,
        /// Show the Settings page.
        GoToSettings
    ]
);

/// The sidebar's items can't take focus, so each page has a key: Ctrl+1 to
/// Ctrl+5, or ⌘1 to ⌘5 on macOS, in sidebar order (#156).
fn bind_page_keys(cx: &mut App) {
    let [one, two, three, four, five] = PAGE_KEYS;
    cx.bind_keys([
        KeyBinding::new(one, GoToFiles, None),
        KeyBinding::new(two, GoToOverview, None),
        KeyBinding::new(three, GoToStorageAccounts, None),
        KeyBinding::new(four, GoToDevices, None),
        KeyBinding::new(five, GoToSettings, None),
    ]);
    files_page::bind_keys(cx);
}

/// The keys to the five pages, in sidebar order.
pub const PAGE_KEYS: [&str; 5] = if cfg!(target_os = "macos") {
    ["cmd-1", "cmd-2", "cmd-3", "cmd-4", "cmd-5"]
} else {
    ["ctrl-1", "ctrl-2", "ctrl-3", "ctrl-4", "ctrl-5"]
};

impl Page {
    const ALL: [Page; 5] = [
        Page::Files,
        Page::Overview,
        Page::StorageAccounts,
        Page::Devices,
        Page::Settings,
    ];

    fn title(self) -> &'static str {
        match self {
            Page::Files => "Files",
            Page::Overview => "Overview",
            Page::StorageAccounts => "Storage Accounts",
            Page::Devices => "Devices",
            Page::Settings => "Settings",
        }
    }

    fn icon(self) -> IconName {
        match self {
            Page::Files => IconName::Folder,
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
    Main(Box<Main>),
}

struct SignInForm {
    address: Entity<InputState>,
    token: Entity<InputState>,
    /// The Device's name, asked only when `token` holds a Setup Code.
    name: Entity<InputState>,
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
    /// The Files page's folder and what is in it.
    files: files_page::Browser,
    /// What the Instance last said; kept, greyed, while it cannot be reached.
    overview: Option<Overview>,
    /// When the Instance last answered.
    as_of: Option<SystemTime>,
    /// Why the Instance cannot be reached right now.
    unreachable: Option<String>,
    retrying: bool,
    /// Storage Accounts being Drained and removed.
    removing: Vec<accounts_page::Removing>,
    /// Whether the Instance is being asked, every few seconds, how far its
    /// running upkeep has got.
    watching_upkeep: bool,
    /// Why the last removal failed.
    account_problem: Option<String>,
    /// The Devices, once the Devices page has loaded them.
    devices: Option<Devices>,
    /// Why the Devices could not be loaded, or the last revoke failed.
    device_problem: Option<String>,
    /// The Settings page, once it has been shown.
    settings: Option<Entity<settings_page::SettingsPage>>,
    /// Whether the Virtual Drive is mounted here.
    drive: drive_mount::DriveState,
    /// Why the last mount or unmount failed.
    drive_problem: Option<drive_mount::DriveProblem>,
    /// Scrub or Repair, while one runs.
    upkeep: Option<upkeep_panel::Running>,
    /// What the last Scrub or Repair found or did.
    upkeep_done: Option<String>,
    /// Why the last Scrub or Repair failed.
    upkeep_problem: Option<String>,
}

/// How often the window looks at the Instance while it is open.
const POLL_EVERY: Duration = Duration::from_secs(30);

/// The whole window.
pub struct ZenkumoApp {
    remembered: Remembered,
    instance: Option<InstanceAddress>,
    client: Option<Arc<Client>>,
    screen: Screen,
    poll_every: Duration,
    /// Looks at the Instance every `poll_every` while the main screen shows.
    polling: Option<Task<()>>,
    /// How long a copied Device Token stays on the clipboard.
    clipboard_clears_after: Duration,
    /// Clears the clipboard of a copied Device Token.
    clearing_clipboard: Option<Task<()>>,
    /// The OS whose WebDAV client mounts the Virtual Drive.
    os: Os,
    /// Runs the commands that mount it.
    runner: Runner,
    /// How long the Device Token stays on the clipboard for Finder.
    token_on_clipboard_for: Duration,
    /// The window's own focus, so the page keys work before any control
    /// has been focused.
    focus: FocusHandle,
    /// The Files page's list, for its keys.
    files_focus: FocusHandle,
    /// The New folder dialog, while it is open.
    naming: Option<manage::NewFolder>,
    /// The Move to… dialog, while it is open.
    picking: Option<moves::Picking>,
    /// The downloads of this run, and the panel that shows them.
    transfers: transfers_panel::TransferPanel,
}

/// What the user signs in with.
enum Credential {
    DeviceToken(String),
    /// A new Instance's Setup Code, and the name this Device takes.
    SetupCode {
        code: String,
        name: String,
    },
}

/// How long a copied Device Token stays on the clipboard.
const CLIPBOARD_CLEARS_AFTER: Duration = Duration::from_secs(120);

impl ZenkumoApp {
    /// Signs in to the remembered Instance with the remembered Device Token,
    /// or asks for both.
    pub fn new(remembered: Remembered, window: &mut Window, cx: &mut Context<Self>) -> Self {
        bind_page_keys(cx);
        let instance = remembered.settings.instance();
        let token = remembered.tokens.get();
        let mut app = ZenkumoApp {
            remembered,
            instance: instance.clone(),
            client: None,
            screen: Screen::Connecting,
            poll_every: POLL_EVERY,
            polling: None,
            clipboard_clears_after: CLIPBOARD_CLEARS_AFTER,
            clearing_clipboard: None,
            os: Os::this(),
            runner: mount::for_real(),
            token_on_clipboard_for: drive_mount::TOKEN_ON_CLIPBOARD,
            focus: cx.focus_handle(),
            files_focus: cx.focus_handle(),
            naming: None,
            picking: None,
            transfers: transfers_panel::TransferPanel::default(),
        };
        let this = cx.entity().downgrade();
        window.on_window_should_close(cx, move |window, cx| {
            this.update(cx, |this, cx| this.should_close(window, cx))
                .unwrap_or(true)
        });
        match (instance, token) {
            (Some(instance), Some(token)) => {
                Self::reach(instance, Credential::DeviceToken(token), window, cx);
            }
            _ => app.show_sign_in(None, window, cx),
        }
        app
    }

    /// Looks at the Instance every `every`, not every 30 seconds.
    #[must_use]
    pub fn polling_every(mut self, every: Duration) -> Self {
        self.poll_every = every;
        self
    }

    /// Clears a copied Device Token from the clipboard after `after`
    /// instead of two minutes.
    #[must_use]
    pub fn clipboard_clears_after(mut self, after: Duration) -> Self {
        self.clipboard_clears_after = after;
        self
    }

    /// Mounts the Virtual Drive as on `os`, running its commands with
    /// `runner`, and takes the Device Token off the clipboard after
    /// `token_clears_after` there.
    #[must_use]
    pub fn mounting_with(mut self, os: Os, runner: Runner, token_clears_after: Duration) -> Self {
        self.os = os;
        self.runner = runner;
        self.token_on_clipboard_for = token_clears_after;
        self
    }

    fn show_sign_in(
        &mut self,
        error: Option<FieldError>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let url = self.instance.as_ref().map_or_default(|i| i.url.clone());
        let address = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("https://zenkumo.example.com")
                .default_value(url)
        });
        let token = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("Setup Code or Device Token")
                .masked(true)
        });
        let name = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("laptop")
                .default_value(this_computers_name())
        });
        // Whether the name is asked depends on what is typed here.
        cx.subscribe_in(&token, window, |_, _, event, _, cx| {
            if matches!(event, InputEvent::Change) {
                cx.notify();
            }
        })
        .detach();
        for input in [&address, &token, &name] {
            cx.subscribe_in(input, window, |this, _, event, window, cx| {
                if matches!(event, InputEvent::PressEnter { .. }) {
                    this.submit_sign_in(window, cx);
                }
            })
            .detach();
        }
        let focus = match error.as_ref().map(|e| e.field) {
            Some(Field::DeviceToken) => &token,
            Some(Field::DeviceName) => &name,
            _ => &address,
        };
        focus.update(cx, |input, cx| input.focus(window, cx));
        self.polling = None;
        self.screen = Screen::SignIn(SignInForm {
            address,
            token,
            name,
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
        let given = form.token.read(cx).value().trim().to_owned();
        let credential = if is_setup_code(&given) {
            Credential::SetupCode {
                code: given,
                name: form.name.read(cx).value().trim().to_owned(),
            }
        } else {
            Credential::DeviceToken(given)
        };
        form.busy = true;
        form.error = None;
        cx.notify();
        Self::reach(instance, credential, window, cx);
    }

    /// Signs in in the background; a wrong address or Device Token goes
    /// back to the sign-in form, said next to its field.
    fn reach(
        instance: InstanceAddress,
        credential: Credential,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        cx.spawn_in(window, async move |this, cx| {
            let tried = instance.clone();
            let result = cx
                .background_spawn(async move {
                    match credential {
                        Credential::DeviceToken(token) => sign_in(&tried, &token)
                            .map(|(client, reached)| (client, reached, token)),
                        Credential::SetupCode { code, name } => sign_in_with_setup_code(
                            &tried, &code, &name,
                        )
                        .map(|(client, reached, token)| {
                            (client, reached, token.expose().to_owned())
                        }),
                    }
                })
                .await;
            this.update_in(cx, |this, window, cx| match result {
                Ok((client, reached, kept)) => {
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
        self.polling = None;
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
        self.focus.focus(window, cx);
        self.screen = Screen::Main(Box::new(Main {
            page: Page::Files,
            files: files_page::Browser::default(),
            overview: None,
            as_of: None,
            unreachable: None,
            retrying: false,
            removing: Vec::new(),
            watching_upkeep: false,
            account_problem: None,
            devices: None,
            device_problem: None,
            settings: None,
            drive: drive_mount::kept_drive(cx).map_or(
                drive_mount::DriveState::Unmounted,
                drive_mount::DriveState::Mounted,
            ),
            drive_problem: None,
            upkeep: None,
            upkeep_done: None,
            upkeep_problem: None,
        }));
        self.files_focus.focus(window, cx);
        cx.notify();
        self.load_overview(window, cx);
        self.load_files(window, cx);
        let every = self.poll_every;
        self.polling = Some(cx.spawn_in(window, async move |this, cx| {
            loop {
                cx.background_executor().timer(every).await;
                let looked = this.update_in(cx, |this, window, cx| {
                    this.load_overview(window, cx);
                    if matches!(&this.screen, Screen::Main(m) if m.page == Page::Devices) {
                        this.load_devices(window, cx);
                    }
                    if this.on_files() {
                        this.load_files(window, cx);
                    }
                });
                if looked.is_err() {
                    return;
                }
            }
        }));
    }

    fn retry(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Screen::Main(main) = &mut self.screen {
            main.retrying = true;
            cx.notify();
        }
        self.load_overview(window, cx);
        if self.on_files() {
            self.load_files(window, cx);
        }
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
                Err(ClientError::UnknownDeviceToken(_)) => this.show_sign_in(
                    Some(FieldError {
                        field: Field::DeviceToken,
                        message: "This Instance no longer knows this Device Token; it may have been revoked".into(),
                    }),
                    window,
                    cx,
                ),
                result => {
                    let Screen::Main(main) = &mut this.screen else {
                        return;
                    };
                    main.retrying = false;
                    let mut running = false;
                    match result {
                        Ok(Loaded::Ready(overview)) => {
                            running = overview.upkeep.is_some();
                            main.overview = Some(overview);
                            main.as_of = Some(SystemTime::now());
                            main.unreachable = None;
                        }
                        Err(e) => main.unreachable = Some(e.to_string()),
                        Ok(Loaded::Locked) => {}
                    }
                    if running {
                        this.watch_upkeep(cx);
                    }
                    cx.notify();
                }
            })
            .ok();
        })
        .detach();
    }

    /// Forgets the Instance and the Device Token.
    fn sign_out(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.unmount_on_sign_out();
        drive_mount::keep_drive(None, cx);
        self.transfers.list.cancel_all();
        self.remembered.forget();
        self.instance = None;
        self.client = None;
        self.show_sign_in(None, window, cx);
    }

    fn go_to(&mut self, page: Page, window: &mut Window, cx: &mut Context<Self>) {
        if let Screen::Main(main) = &mut self.screen {
            main.page = page;
            cx.notify();
        }
        if page == Page::Files {
            self.files_focus.focus(window, cx);
        } else {
            self.focus.focus(window, cx);
        }
        match page {
            Page::Files => self.load_files(window, cx),
            Page::Devices => self.load_devices(window, cx),
            Page::Settings => self.open_settings(window, cx),
            Page::Overview | Page::StorageAccounts => {}
        }
    }

    fn render_sign_in(&self, form: &SignInForm, cx: &mut Context<Self>) -> AnyElement {
        let setting_up = is_setup_code(&form.token.read(cx).value());
        let error_on = |field| {
            form.error
                .as_ref()
                .filter(|e| e.field == field)
                .map(|e| e.message.clone())
        };
        let mut card = v_flex()
            .w(px(440.))
            .gap_4()
            .child(heading("sign-in-heading", "Sign in to your Instance"))
            .child(muted(
                "This computer becomes one of the drive's Devices. For a new Instance, give the Setup Code from its log. Otherwise, make a Device Token for this computer on the Devices page of another of your Devices.",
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
                "Setup Code or Device Token",
                Input::new(&form.token)
                    .id("device-token")
                    .aria_label("Setup Code or Device Token")
                    .mask_toggle(),
                error_on(Field::DeviceToken),
                "device-token-error",
                cx,
            ));
        if setting_up {
            card = card.child(field(
                "Name for this computer",
                Input::new(&form.name)
                    .id("device-name")
                    .aria_label("Name for this computer"),
                error_on(Field::DeviceName),
                "device-name-error",
                cx,
            ));
        }
        card = card.child(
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
        let address = self.instance.as_ref().map_or_default(|i| i.url.clone());
        let card = v_flex()
            .w(px(400.))
            .gap_4()
            .child(heading("unlock-heading", "The drive is locked"))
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
                    .on_click(cx.listener(move |this, _, window, cx| this.go_to(page, window, cx))),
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
        let address = self.instance.as_ref().map_or_default(|i| i.url.clone());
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
                        .min_w_0()
                        .overflow_hidden()
                        .child(
                            div()
                                .id("page-title")
                                .role(Role::Heading)
                                .test_support()
                                .aria_level(1)
                                .aria_label(main.page.title())
                                .flex_shrink_0()
                                .font_weight(FontWeight::SEMIBOLD)
                                .child(main.page.title()),
                        )
                        .child(div().min_w_0().truncate().child(muted(address.clone(), cx))),
                )
                .child(
                    h_flex()
                        .gap_2()
                        .flex_shrink_0()
                        .child(drive_mount::toolbar(main, self.os, cx))
                        .child(status_text("lock-state", "Unlocked", cx))
                        .child(Button::new("sign-out").ghost().label("Sign out").on_click(
                            cx.listener(|this, _, window, cx| this.sign_out(window, cx)),
                        )),
                );
        let body = match main.page {
            Page::Files => files_page::render(main, &self.files_focus, &address, cx),
            Page::Overview => render_overview(main, &address, cx),
            Page::StorageAccounts => accounts_page::render(main, &address, cx),
            Page::Devices => devices_page::render(main, &address, cx),
            Page::Settings => settings_page::render(main, &address, cx),
        };
        h_flex()
            .size_full()
            .child(sidebar)
            .child(
                // min_w_0: without it a long line (an error from the
                // system, say) widens the page past the window instead of
                // wrapping (#158).
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .h_full()
                    .child(toolbar)
                    .child(
                        div()
                            .id("page")
                            .test_support()
                            .flex_1()
                            .min_w_0()
                            .min_h_0()
                            .overflow_y_scroll()
                            .p_6()
                            .children(drive_mount::problem(main, cx))
                            .child(body),
                    )
                    .children(transfers_panel::render(&self.transfers, cx)),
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
            .track_focus(&self.focus)
            .on_action(cx.listener(|this, _: &GoToFiles, window, cx| {
                this.go_to(Page::Files, window, cx);
            }))
            .on_action(cx.listener(|this, _: &GoToOverview, window, cx| {
                this.go_to(Page::Overview, window, cx);
            }))
            .on_action(cx.listener(|this, _: &GoToStorageAccounts, window, cx| {
                this.go_to(Page::StorageAccounts, window, cx);
            }))
            .on_action(cx.listener(|this, _: &GoToDevices, window, cx| {
                this.go_to(Page::Devices, window, cx);
            }))
            .on_action(cx.listener(|this, _: &GoToSettings, window, cx| {
                this.go_to(Page::Settings, window, cx);
            }))
            .bg(cx.theme().background)
            .text_color(cx.theme().foreground)
            .child(content)
    }
}

fn render_overview(main: &Main, address: &str, cx: &mut Context<ZenkumoApp>) -> AnyElement {
    let mut page = v_flex().gap_4();
    if let Some(why) = &main.unreachable {
        page = page.child(unreachable(why, main.as_of, address, main.retrying, cx));
    }
    let Some(o) = &main.overview else {
        if main.unreachable.is_none() {
            page = page.child(muted("Loading\u{2026}", cx));
        }
        return page.into_any_element();
    };
    let needs = attention(o, SystemTime::now());
    for (i, what) in needs.iter().enumerate() {
        page = page.child(notice(
            SharedString::from(format!("attention-{i}")),
            Kind::Warning,
            what.clone(),
            cx,
        ));
    }
    let health = if needs.is_empty() {
        "Healthy: nothing needs you".to_owned()
    } else {
        format!("Needs attention: {} thing(s), said above", needs.len())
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
    let mut figures = v_flex()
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
        ));
    if main.unreachable.is_some() {
        let as_of = format!(
            "As of {}",
            main.as_of.map_or_else(|| "never".to_owned(), ago)
        );
        figures = figures.opacity(0.6).child(
            div()
                .id("as-of")
                .test_support()
                .aria_label(SharedString::from(as_of.clone()))
                .text_sm()
                .text_color(cx.theme().muted_foreground)
                .child(as_of),
        );
    }
    page.child(figures)
        .child(upkeep_panel::render(main, cx))
        .into_any_element()
}

/// Says the Instance cannot be reached, since when, and offers Retry.
fn unreachable(
    why: &str,
    as_of: Option<SystemTime>,
    address: &str,
    retrying: bool,
    cx: &mut Context<ZenkumoApp>,
) -> impl IntoElement {
    let last = as_of.map_or_else(|| "never".to_owned(), ago);
    let title = format!("Can't reach the Instance at {address}");
    v_flex()
        .gap_2()
        .child(titled(
            "unreachable",
            Kind::Problem,
            Some(title.into()),
            format!("Last reached {last}. {why}"),
            cx,
        ))
        .child(
            Button::new("retry")
                .self_start()
                .label("Retry")
                .icon(IconName::RefreshCw)
                .loading(retrying)
                .on_click(cx.listener(|this, _, window, cx| this.retry(window, cx))),
        )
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
    label: impl Into<SharedString>,
    input: Input,
    error: Option<String>,
    error_id: &'static str,
    cx: &App,
) -> impl IntoElement {
    let mut column = v_flex()
        .gap_1()
        .child(
            div()
                .text_sm()
                .font_weight(FontWeight::MEDIUM)
                .child(label.into()),
        )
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

/// A screen's title, which a screen reader can jump to.
fn heading(id: &'static str, text: &'static str) -> impl IntoElement {
    div()
        .id(id)
        .role(Role::Heading)
        .aria_level(1)
        .aria_label(text)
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
