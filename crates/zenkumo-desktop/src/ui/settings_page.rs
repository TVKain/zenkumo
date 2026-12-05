//! The Settings page: the Replication Factor, your Password, the
//! Passphrase, starting at login, and signing out.

use super::clickable::{Busy, Clickable, button};
use std::path::PathBuf;
use std::sync::Arc;

use gpui_kit::assets::IconName;
use gpui_kit::component::button::ButtonVariants;
use gpui_kit::component::input::{Input, InputState};
use gpui_kit::component::radio::RadioGroup;
use gpui_kit::component::switch::Switch;
use gpui_kit::component::{ActiveTheme, WindowExt, h_flex, v_flex};
use gpui_kit::{
    AnyElement, App, AppContext, Context, Entity, FontWeight, IntoElement, ParentElement, Render,
    Role, SharedString, Styled, TestSupportExt, WeakEntity, Window, div, prelude::*, px,
};
use zenkumo_instance::Client;

use super::notice::{Kind, notice};
use super::{InstanceView, Main, Screen, field, hinted, muted, unreachable, watch};
use crate::autostart::Autostart;
use crate::form::{Checks, first_wrong};
use crate::settings::{self, PASSPHRASE_FIELDS, PassphraseField, PassphraseForm, check_passphrase};
use crate::theme::ThemeChoice;
use crate::users::{self, PasswordForm};

/// How this computer starts the app at login. Set only where the app has a
/// tray to start into; without it, Settings has no switch for it.
pub struct LaunchAtLogin {
    pub autostart: Autostart,
    /// The app, as the OS should start it.
    pub app: PathBuf,
}

impl gpui_kit::Global for LaunchAtLogin {}

pub(super) fn render(main: &Main, address: &str, cx: &mut Context<InstanceView>) -> AnyElement {
    let mut page = v_flex().gap_6();
    if let Some(why) = &main.unreachable {
        page = page.child(unreachable(why, main.as_of, address, main.retrying, cx));
    }
    if let Some(settings) = &main.settings {
        page = page.child(settings.clone());
    }
    page.into_any_element()
}

/// One titled part of the page.
fn section(title: &str, about: &str, body: impl IntoElement, cx: &App) -> impl IntoElement {
    v_flex()
        .gap_3()
        .pb_6()
        .border_b_1()
        .border_color(cx.theme().border)
        .child(
            div()
                .text_base()
                .font_weight(FontWeight::SEMIBOLD)
                .child(title.to_owned()),
        )
        .child(muted(about.to_owned(), cx))
        .child(body)
}

impl InstanceView {
    /// Makes the Settings page's state the first time it is shown.
    pub(super) fn open_settings(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(client) = self.client.clone() else {
            return;
        };
        let app = cx.entity().downgrade();
        if let Screen::Main(main) = &mut self.screen
            && main.settings.is_none()
        {
            main.settings = Some(cx.new(|cx| SettingsPage::new(app, client, window, cx)));
        }
    }

    /// The Replication Factor and the number of Storage Accounts, as the
    /// Instance last said.
    /// Whether the Instance unlocks itself at every start, once known.
    fn unlocks_itself(&self) -> Option<bool> {
        match &self.screen {
            Screen::Main(main) => main.overview.as_ref().map(|o| o.unlocks_itself),
            _ => None,
        }
    }

    fn replication(&self) -> Option<(u32, usize)> {
        match &self.screen {
            Screen::Main(main) => main
                .overview
                .as_ref()
                .map(|o| (o.replication_factor, o.storage_accounts)),
            _ => None,
        }
    }
}

/// The Unlock automatically switch's state (ADR 0014).
struct UnlockItself {
    /// Asked for to turn it on.
    passphrase: Entity<InputState>,
    /// Turning it on: the Passphrase is being asked for.
    asking: bool,
    busy: bool,
    problem: Option<String>,
}

/// The Your Password section's state.
struct YourPassword {
    /// The one you have now, the new one, and it again.
    inputs: [Entity<InputState>; 3],
    changing: bool,
    checks: Checks<users::Field>,
    changed: bool,
}

pub(super) struct SettingsPage {
    app: WeakEntity<InstanceView>,
    client: Arc<Client>,
    /// The Replication Factor being chosen, until it is applied.
    pending: Option<u32>,
    applying: bool,
    rf_done: Option<String>,
    rf_problem: Option<String>,
    current: Entity<InputState>,
    new: Entity<InputState>,
    repeat: Entity<InputState>,
    changing: bool,
    passphrase_checks: Checks<PassphraseField>,
    passphrase_changed: bool,
    password: YourPassword,
    unlocking: UnlockItself,
    /// Why starting at login could not be switched.
    launch_problem: Option<String>,
    /// Why the theme chosen could not be remembered.
    theme_problem: Option<String>,
}

#[allow(
    clippy::unnecessary_wraps,
    reason = "watch takes one shape of finder; some forms close"
)]
fn password_checks(page: &mut SettingsPage) -> Option<&mut Checks<users::Field>> {
    Some(&mut page.password.checks)
}

#[allow(
    clippy::unnecessary_wraps,
    reason = "watch takes one shape of finder; some forms close"
)]
fn passphrase_checks(page: &mut SettingsPage) -> Option<&mut Checks<PassphraseField>> {
    Some(&mut page.passphrase_checks)
}

impl SettingsPage {
    fn password_typed(&self, cx: &App) -> PasswordForm {
        let [current, new, repeat] = &self.password.inputs;
        PasswordForm {
            current: current.read(cx).value().to_string(),
            new: new.read(cx).value().to_string(),
            repeat: repeat.read(cx).value().to_string(),
        }
    }

    fn passphrase_typed(&self, cx: &App) -> PassphraseForm {
        PassphraseForm {
            current: self.current.read(cx).value().to_string(),
            new: self.new.read(cx).value().to_string(),
            repeat: self.repeat.read(cx).value().to_string(),
        }
    }

    fn new(
        app: WeakEntity<InstanceView>,
        client: Arc<Client>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let mut masked = || cx.new(|cx| InputState::new(window, cx).masked(true));
        let (current, new, repeat) = (masked(), masked(), masked());
        let password = YourPassword {
            inputs: [masked(), masked(), masked()],
            changing: false,
            checks: Checks::default(),
            changed: false,
        };
        let unlocking = UnlockItself {
            passphrase: masked(),
            asking: false,
            busy: false,
            problem: None,
        };
        for (input, f) in [&current, &new, &repeat].into_iter().zip(PASSPHRASE_FIELDS) {
            watch(
                input,
                f,
                passphrase_checks,
                Self::change_passphrase,
                window,
                cx,
            );
        }
        for (input, f) in password.inputs.iter().zip(users::CHANGE) {
            watch(input, f, password_checks, Self::change_password, window, cx);
        }
        SettingsPage {
            app,
            client,
            pending: None,
            applying: false,
            rf_done: None,
            rf_problem: None,
            current,
            new,
            repeat,
            changing: false,
            passphrase_checks: Checks::default(),
            passphrase_changed: false,
            password,
            unlocking,
            launch_problem: None,
            theme_problem: None,
        }
    }

    fn step(&mut self, by: i64, now: u32, cx: &mut Context<Self>) {
        let at = i64::from(self.pending.unwrap_or(now)) + by;
        let Ok(at) = u32::try_from(at) else {
            return;
        };
        if at == 0 {
            return;
        }
        self.pending = (at != now).then_some(at);
        self.rf_done = None;
        self.rf_problem = None;
        cx.notify();
    }

    fn apply(&mut self, now: u32, window: &mut Window, cx: &mut Context<Self>) {
        let Some(to) = self.pending else {
            return;
        };
        if to > now {
            self.set_factor(to, window, cx);
            return;
        }
        let page = cx.entity().downgrade();
        let warning = format!(
            "Each file will be kept on {to} Storage Account(s) instead of {now}. Repair then deletes the Replicas beyond {to}, so files survive the loss of fewer Storage Accounts."
        );
        window.open_dialog(cx, move |dialog, _, cx| {
            let page = page.clone();
            dialog
                .title(SharedString::from(format!(
                    "Lower the Replication Factor to {to}?"
                )))
                .w(px(480.))
                .child(
                    div()
                        .id("lower-warning")
                        .test_support()
                        .aria_label(SharedString::from(warning.clone()))
                        .child(muted(warning.clone(), cx)),
                )
                .footer(
                    h_flex()
                        .gap_2()
                        .justify_end()
                        .child(
                            button("cancel-lower")
                                .ghost()
                                .label("Cancel")
                                .on_click(|_, window, cx| window.close_dialog(cx)),
                        )
                        .child(
                            button("confirm-lower")
                                .danger()
                                .label(format!("Lower to {to}"))
                                .on_click(move |_, window, cx| {
                                    window.close_dialog(cx);
                                    page.update(cx, |this, cx| this.set_factor(to, window, cx))
                                        .ok();
                                }),
                        ),
                )
        });
    }

    fn set_factor(&mut self, to: u32, window: &mut Window, cx: &mut Context<Self>) {
        let client = self.client.clone();
        self.applying = true;
        self.rf_problem = None;
        cx.notify();
        cx.spawn_in(window, async move |this, cx| {
            let result = cx
                .background_spawn(async move { settings::set_replication_factor(&client, to) })
                .await;
            this.update_in(cx, |this, window, cx| {
                this.applying = false;
                match result {
                    Ok(()) => {
                        this.pending = None;
                        this.rf_done = Some(format!(
                            "The Replication Factor is now {to}. Repair brings every file to {to} Replica(s) in the background."
                        ));
                        this.app
                            .update(cx, |app, cx| app.load_overview(window, cx))
                            .ok();
                    }
                    Err(e) => this.rf_problem = Some(e),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// Turns unlocking itself on, with the Passphrase typed, or off.
    fn set_unlock_itself(&mut self, on: bool, window: &mut Window, cx: &mut Context<Self>) {
        if self.unlocking.busy {
            return;
        }
        let passphrase = on.then(|| self.unlocking.passphrase.read(cx).value().to_string());
        let client = self.client.clone();
        self.unlocking.busy = true;
        self.unlocking.problem = None;
        cx.notify();
        cx.spawn_in(window, async move |this, cx| {
            let result = cx
                .background_spawn(
                    async move { settings::unlock_itself(&client, passphrase.as_deref()) },
                )
                .await;
            this.update_in(cx, |this, window, cx| {
                this.unlocking.busy = false;
                // Typed afresh either way.
                this.unlocking
                    .passphrase
                    .update(cx, |input, cx| input.set_value("", window, cx));
                match result {
                    Ok(_) => {
                        this.unlocking.asking = false;
                        this.app
                            .update(cx, |app, cx| app.load_overview(window, cx))
                            .ok();
                    }
                    Err(e) => this.unlocking.problem = Some(e),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn unlock_itself(&self, cx: &mut Context<Self>) -> AnyElement {
        let Some(on) = self
            .app
            .upgrade()
            .and_then(|app| app.read(cx).unlocks_itself())
        else {
            return muted("Loading\u{2026}", cx).into_any_element();
        };
        let mut body = v_flex().gap_3().max_w(px(420.)).child(
            h_flex().child(
                Switch::new("unlock-itself")
                    .cursor_pointer()
                    .checked(on || self.unlocking.asking)
                    .label("Unlock automatically when the Instance starts")
                    .on_click(cx.listener(|this, on: &bool, window, cx| {
                        if *on {
                            this.unlocking.asking = true;
                            this.unlocking.problem = None;
                            let input = this.unlocking.passphrase.clone();
                            input.update(cx, |input, cx| input.focus(window, cx));
                            cx.notify();
                        } else if this.unlocking.asking {
                            this.unlocking.asking = false;
                            this.unlocking.problem = None;
                            cx.notify();
                        } else {
                            this.set_unlock_itself(false, window, cx);
                        }
                    })),
            ),
        );
        if on || self.unlocking.asking {
            body = body.child(notice(
                "unlock-itself-warning",
                Kind::Warning,
                "The Instance keeps the Passphrase on the computer it runs on. Anyone who takes that computer gets every file.",
                cx,
            ));
        }
        if self.unlocking.asking {
            body = body
                .child(field(
                    "Passphrase",
                    Input::new(&self.unlocking.passphrase)
                        .id("unlock-itself-passphrase")
                        .aria_label("Passphrase to keep")
                        .mask_toggle(),
                    self.unlocking.problem.clone(),
                    "unlock-itself-passphrase-error",
                    cx,
                ))
                .child(
                    h_flex().child(
                        button("turn-on-unlock-itself")
                            .primary()
                            .label("Keep the Passphrase")
                            .busy_when(self.unlocking.busy)
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.set_unlock_itself(true, window, cx);
                            })),
                    ),
                );
        }
        if let Some(why) = self
            .unlocking
            .problem
            .as_ref()
            .filter(|_| !self.unlocking.asking)
        {
            body = body.child(notice(
                "unlock-itself-problem",
                Kind::Problem,
                why.clone(),
                cx,
            ));
        }
        body.into_any_element()
    }

    fn change_passphrase(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.changing {
            return;
        }
        let form = self.passphrase_typed(cx);
        self.passphrase_checks.submitted();
        self.passphrase_changed = false;
        cx.notify();
        if let Some((f, _)) = first_wrong(&PASSPHRASE_FIELDS, |f| check_passphrase(f, &form)) {
            let input = match f {
                PassphraseField::Current => &self.current,
                PassphraseField::New => &self.new,
                PassphraseField::Repeat => &self.repeat,
            }
            .clone();
            input.update(cx, |input, cx| input.focus(window, cx));
            return;
        }
        let client = self.client.clone();
        self.changing = true;
        cx.spawn_in(window, async move |this, cx| {
            let result = cx
                .background_spawn(async move { settings::change_passphrase(&client, &form) })
                .await;
            this.update_in(cx, |this, window, cx| {
                this.changing = false;
                let cleared: Vec<_> = match &result {
                    Ok(()) => vec![this.current.clone(), this.new.clone(), this.repeat.clone()],
                    Err(e) if e.field == Some(PassphraseField::Current) => {
                        vec![this.current.clone()]
                    }
                    Err(_) => Vec::new(),
                };
                for input in cleared {
                    input.update(cx, |input, cx| input.set_value("", window, cx));
                }
                match result {
                    Ok(()) => {
                        this.passphrase_changed = true;
                        this.passphrase_checks = Checks::default();
                    }
                    Err(e) => this.passphrase_checks.refused(e.field, e.message),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn change_password(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.password.changing {
            return;
        }
        let [current, new, repeat] = self.password.inputs.clone();
        let form = self.password_typed(cx);
        self.password.checks.submitted();
        self.password.changed = false;
        cx.notify();
        if let Some((f, _)) = first_wrong(&users::CHANGE, |f| users::check(f, "", &form)) {
            let input = match f {
                users::Field::Current => &current,
                users::Field::Name | users::Field::New => &new,
                users::Field::Repeat => &repeat,
            }
            .clone();
            input.update(cx, |input, cx| input.focus(window, cx));
            return;
        }
        let client = self.client.clone();
        self.password.changing = true;
        cx.spawn_in(window, async move |this, cx| {
            let result = cx
                .background_spawn(async move { users::change_password(&client, &form) })
                .await;
            this.update_in(cx, |this, window, cx| {
                this.password.changing = false;
                let cleared: Vec<_> = match &result {
                    Ok(()) => vec![current, new, repeat],
                    Err(e) if e.field == Some(users::Field::Current) => vec![current],
                    Err(_) => Vec::new(),
                };
                for input in cleared {
                    input.update(cx, |input, cx| input.set_value("", window, cx));
                }
                match result {
                    Ok(()) => {
                        this.password.changed = true;
                        this.password.checks = Checks::default();
                    }
                    Err(e) => this.password.checks.refused(e.field, e.message),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn your_password(&self, cx: &mut Context<Self>) -> AnyElement {
        let typed = self.password_typed(cx);
        let error_on = |field| {
            self.password
                .checks
                .error_on(field, || users::check(field, "", &typed))
        };
        let [current, new, repeat] = &self.password.inputs;
        let mut body = v_flex()
            .gap_3()
            .max_w(px(420.))
            .child(field(
                "Current Password",
                Input::new(current)
                    .id("current-password")
                    .aria_label("Current Password")
                    .mask_toggle(),
                error_on(users::Field::Current),
                "current-password-error",
                cx,
            ))
            .child(hinted(
                "New Password",
                Input::new(new)
                    .id("new-password")
                    .aria_label("New Password")
                    .mask_toggle(),
                Some((crate::form::secret_hint(&typed.new), "new-password-hint")),
                error_on(users::Field::New),
                "new-password-error",
                cx,
            ))
            .child(field(
                "Repeat the new Password",
                Input::new(repeat)
                    .id("repeat-password")
                    .aria_label("Repeat the new Password")
                    .mask_toggle(),
                error_on(users::Field::Repeat),
                "repeat-password-error",
                cx,
            ));
        if let Some(why) = self.password.checks.whole() {
            body = body.child(notice(
                "password-problem",
                Kind::Problem,
                why.to_owned(),
                cx,
            ));
        }
        if self.password.changed {
            body = body.child(notice(
                "password-changed",
                Kind::Done,
                "Password changed. Your other computers are signed out; this one stays signed in.",
                cx,
            ));
        }
        body.child(
            h_flex().child(
                button("change-password")
                    .primary()
                    .label("Change Password")
                    .busy_when(self.password.changing)
                    .on_click(cx.listener(|this, _, window, cx| this.change_password(window, cx))),
            ),
        )
        .into_any_element()
    }

    fn replication_factor(&self, cx: &mut Context<Self>) -> AnyElement {
        let Some((now, accounts)) = self
            .app
            .upgrade()
            .and_then(|app| app.read(cx).replication())
        else {
            return muted("Loading\u{2026}", cx).into_any_element();
        };
        let shown = self.pending.unwrap_or(now);
        let stepper = h_flex()
            .gap_2()
            .child(
                button("rf-lower")
                    .outline()
                    .icon(IconName::Minus)
                    .tooltip("Lower the Replication Factor")
                    .accessibility_label("Lower the Replication Factor")
                    .off_when(shown <= 1 || self.applying)
                    .on_click(cx.listener(move |this, _, _, cx| this.step(-1, now, cx))),
            )
            .child(
                div()
                    .id("rf-value")
                    .role(Role::Status)
                    .test_support()
                    .aria_label(SharedString::from(format!("Replication Factor: {shown}")))
                    .w(px(40.))
                    .text_center()
                    .text_lg()
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(shown.to_string()),
            )
            .child(
                button("rf-raise")
                    .outline()
                    .icon(IconName::Plus)
                    .tooltip("Raise the Replication Factor")
                    .accessibility_label("Raise the Replication Factor")
                    .off_when(self.applying)
                    .on_click(cx.listener(move |this, _, _, cx| this.step(1, now, cx))),
            )
            .child(
                button("rf-apply")
                    .primary()
                    .label("Apply")
                    .busy_when(self.applying)
                    .off_when(self.pending.is_none())
                    .on_click(cx.listener(move |this, _, window, cx| this.apply(now, window, cx))),
            );
        let mut body = v_flex().gap_3().child(stepper);
        if usize::try_from(shown).is_ok_and(|n| n > accounts) {
            body = body.child(notice(
                "rf-too-few",
                Kind::Warning,
                format!(
                    "There are {accounts} Storage Account(s), so files stay Under-replicated until there are {shown}."
                ),
                cx,
            ));
        }
        if let Some(done) = &self.rf_done {
            body = body.child(notice("rf-done", Kind::Done, done.clone(), cx));
        }
        if let Some(problem) = &self.rf_problem {
            body = body.child(notice("rf-problem", Kind::Problem, problem.clone(), cx));
        }
        body.into_any_element()
    }

    fn passphrase(&self, cx: &mut Context<Self>) -> AnyElement {
        let typed = self.passphrase_typed(cx);
        let error_on = |field| {
            self.passphrase_checks
                .error_on(field, || check_passphrase(field, &typed))
        };
        let mut body = v_flex()
            .gap_3()
            .max_w(px(420.))
            .child(field(
                "Current Passphrase",
                Input::new(&self.current)
                    .id("current-passphrase")
                    .aria_label("Current Passphrase")
                    .mask_toggle(),
                error_on(PassphraseField::Current),
                "current-passphrase-error",
                cx,
            ))
            .child(hinted(
                "New Passphrase",
                Input::new(&self.new)
                    .id("new-passphrase")
                    .aria_label("New Passphrase")
                    .mask_toggle(),
                Some((crate::form::secret_hint(&typed.new), "new-passphrase-hint")),
                error_on(PassphraseField::New),
                "new-passphrase-error",
                cx,
            ))
            .child(field(
                "Repeat the new Passphrase",
                Input::new(&self.repeat)
                    .id("repeat-passphrase")
                    .aria_label("Repeat the new Passphrase")
                    .mask_toggle(),
                error_on(PassphraseField::Repeat),
                "repeat-passphrase-error",
                cx,
            ));
        if let Some(why) = self.passphrase_checks.whole() {
            body = body.child(notice(
                "passphrase-problem",
                Kind::Problem,
                why.to_owned(),
                cx,
            ));
        }
        if self.passphrase_changed {
            body = body.child(notice(
                "passphrase-changed",
                Kind::Done,
                "Passphrase changed. Unlock with the new one from now on.",
                cx,
            ));
        }
        body.child(
            h_flex().child(
                button("change-passphrase")
                    .primary()
                    .label("Change Passphrase")
                    .busy_when(self.changing)
                    .on_click(
                        cx.listener(|this, _, window, cx| this.change_passphrase(window, cx)),
                    ),
            ),
        )
        .into_any_element()
    }
}

impl SettingsPage {
    fn theme_choice(&self, cx: &mut Context<Self>) -> AnyElement {
        let Some(app) = self.app.upgrade() else {
            return div().into_any_element();
        };
        let chosen = app.read(cx).remembered.settings.theme();
        let page = cx.entity().downgrade();
        let mut body = v_flex().gap_3().child(
            RadioGroup::horizontal("theme")
                .children(ThemeChoice::ALL.map(ThemeChoice::label))
                .selected_index(ThemeChoice::ALL.iter().position(|c| *c == chosen))
                .on_click(move |index, window, cx| {
                    let choice = ThemeChoice::ALL[*index];
                    crate::theme::choose(choice, window, cx);
                    let kept = app.read(cx).remembered.settings.choose_theme(choice);
                    page.update(cx, |page, cx| {
                        page.theme_problem = kept
                            .err()
                            .map(|e| format!("Couldn't remember the theme: {e}"));
                        cx.notify();
                    })
                    .ok();
                }),
        );
        if let Some(why) = &self.theme_problem {
            body = body.child(notice("theme-problem", Kind::Problem, why.clone(), cx));
        }
        body.into_any_element()
    }

    fn launch_at_login(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let on = cx.try_global::<LaunchAtLogin>()?.autostart.is_on();
        let page = cx.entity().downgrade();
        let mut body = v_flex().gap_3().child(
            h_flex().child(
                Switch::new("launch-at-login")
                    .cursor_pointer()
                    .checked(on)
                    .label("Start Zenkumo at login")
                    .on_click(move |on, _, cx| {
                        let on = *on;
                        page.update(cx, |page, cx| {
                            let launch = cx.global::<LaunchAtLogin>();
                            page.launch_problem = launch.autostart.set(on, &launch.app).err();
                            cx.notify();
                        })
                        .ok();
                    }),
            ),
        );
        if let Some(why) = &self.launch_problem {
            body = body.child(notice("launch-problem", Kind::Problem, why.clone(), cx));
        }
        Some(
            section(
                "Start at login",
                "Starts Zenkumo in the tray when you log in, so it can tell you when a Storage Account becomes Unavailable or the Instance can't be reached.",
                body,
                cx,
            )
            .into_any_element(),
        )
    }
}

impl Render for SettingsPage {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let app = self.app.clone();
        v_flex()
            .gap_6()
            .child(section(
                "Replication Factor",
                "How many Storage Accounts each file is kept on. More survives more lost Storage Accounts, and takes more Room.",
                div().id("rf").child(self.replication_factor(cx)),
                cx,
            ))
            .child(section(
                "Your Password",
                "Signs you in, with your name. Changing it signs out your other computers.",
                self.your_password(cx),
                cx,
            ))
            .child(section(
                "Passphrase",
                "Unlocks the drive. Changing it re-locks the Master Key; no file is re-encrypted. If it is forgotten, the drive can't be recovered.",
                self.passphrase(cx),
                cx,
            ))
            .child(section(
                "Unlock automatically",
                "Off, the Instance starts locked and someone unlocks it with the Passphrase after every restart. On, it keeps the Passphrase and unlocks itself.",
                div().id("unlock-itself-section").child(self.unlock_itself(cx)),
                cx,
            ))
            .child(section(
                "Theme",
                "System follows your computer's light or dark appearance, and changes with it.",
                self.theme_choice(cx),
                cx,
            ))
            .children(self.launch_at_login(cx))
            .child(section(
                "Sign out",
                "Signs this computer out, and forgets this Instance's address on it.",
                h_flex().child(
                    button("settings-sign-out")
                        .outline()
                        .icon(IconName::LogOut)
                        .label("Sign out")
                        .on_click(move |_, window, cx| {
                            app.update(cx, |app, cx| app.sign_out(window, cx)).ok();
                        }),
                ),
                cx,
            ))
    }
}
