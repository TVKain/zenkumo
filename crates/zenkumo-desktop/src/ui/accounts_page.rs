//! The Storage Accounts page: the table, the Add and Edit dialog, and the
//! confirmations for removing one or marking it Lost.

use super::clickable::{Busy, Clickable, button};
use std::sync::Arc;
use std::time::{Duration, Instant};

use gpui_kit::assets::IconName;
use gpui_kit::component::button::ButtonVariants;
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::menu::{DropdownMenu, PopupMenuItem};
use gpui_kit::component::progress::Progress;
use gpui_kit::component::spinner::Spinner;
use gpui_kit::component::tag::Tag;
use gpui_kit::component::{ActiveTheme, Selectable, WindowExt, h_flex, v_flex};
use gpui_kit::{
    AnyElement, App, AppContext, ClipboardItem, Context, Entity, FontWeight, IntoElement,
    ParentElement, Render, Role, SharedString, Styled, TestSupportExt, WeakEntity, Window, div,
    prelude::*, px,
};
use zenkumo_core::{DISCORD_CHANNELS, DISCORD_MAX_CHANNELS, StorageAccountState};
use zenkumo_instance::admin::Account;
use zenkumo_instance::{Client, Upkeep, UpkeepJob};

use super::notice::{Kind, notice, titled};
use super::{InstanceView, Main, field, muted, unreachable, watch};
use crate::accounts::{
    self, AccountForm, Field, OwnedElsewhere, Provider, TakeOver, force_remove, mark_lost,
    names_match,
};
use crate::form::{Checks, first_wrong};
use crate::upkeep::how_far;
use crate::words::size;

/// A Storage Account being Drained and removed, and since when.
pub(super) struct Removing {
    pub name: String,
    pub since: Instant,
}

fn state_word(state: StorageAccountState) -> &'static str {
    match state {
        StorageAccountState::Available => "Available",
        StorageAccountState::Full => "Full",
        StorageAccountState::Unavailable => "Unavailable",
        StorageAccountState::TakenOver => "Taken Over",
        StorageAccountState::Lost => "Lost",
    }
}

fn state_tag(state: StorageAccountState) -> Tag {
    let tag = match state {
        StorageAccountState::Available => Tag::success(),
        StorageAccountState::Full => Tag::warning(),
        StorageAccountState::Unavailable
        | StorageAccountState::TakenOver
        | StorageAccountState::Lost => Tag::danger(),
    };
    tag.child(state_word(state))
}

fn provider_title(account: &Account) -> String {
    Provider::of(account).map_or_else(|| account.provider.clone(), |p| p.title().to_owned())
}

/// `1:05` for 65 seconds.
pub(super) fn elapsed(since: Instant) -> String {
    let s = since.elapsed().as_secs();
    format!("{}:{:02}", s / 60, s % 60)
}

/// The row's figures, said in words, the way a screen reader reads it.
fn row_label(a: &Account) -> String {
    let used = match a.capacity_cap {
        Some(cap) => format!("{} used of {}", size(a.used_bytes), size(cap)),
        None => format!("{} used, no Capacity Cap", size(a.used_bytes)),
    };
    let room = a.room.map_or_else(|| "unlimited".to_owned(), size);
    let reserve = match a.reserve {
        0 => "none".to_owned(),
        r => size(r),
    };
    format!(
        "{}, {}, {}, {used}, Room {room}, Reserve {reserve}",
        a.name,
        provider_title(a),
        state_word(a.state)
    )
}

// Fits a 960 px window beside the sidebar: the Provider shows under the
// name, and the Reserve under the Room.
const STATE_W: f32 = 104.;
const USED_W: f32 = 136.;
const ROOM_W: f32 = 100.;
const ACTIONS_W: f32 = 104.;

pub(super) fn render(main: &Main, address: &str, cx: &mut Context<InstanceView>) -> AnyElement {
    let mut page = v_flex().gap_4();
    if let Some(why) = &main.unreachable {
        page = page.child(unreachable(why, main.as_of, address, main.retrying, cx));
    }
    page = page.child(
        h_flex()
            .gap_4()
            .justify_between()
            .child(div().flex_1().min_w_0().child(muted(
                "Where the drive keeps its Replicas. Each file is kept on as many of them as the Replication Factor says.",
                cx,
            )))
            .child(
                button("add-account")
                    .primary()
                    .icon(IconName::Plus)
                    .label("Add Storage Account")
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.open_account_dialog(None, window, cx);
                    })),
            ),
    );
    if let Some(problem) = &main.account_problem {
        page = page.child(notice(
            "account-problem",
            Kind::Problem,
            problem.clone(),
            cx,
        ));
    }
    let Some(overview) = &main.overview else {
        if main.unreachable.is_none() {
            page = page.child(muted("Loading\u{2026}", cx));
        }
        return page.into_any_element();
    };
    if overview.accounts.is_empty() {
        return page
            .child(div().id("no-accounts").child(muted(
                "No Storage Accounts yet. Add one to give the drive somewhere to keep Replicas.",
                cx,
            )))
            .into_any_element();
    }
    let header = |text: &'static str, w: Option<f32>| {
        let cell = div()
            .text_sm()
            .font_weight(FontWeight::MEDIUM)
            .text_color(cx.theme().muted_foreground)
            .child(text);
        match w {
            Some(w) => cell.w(px(w)).flex_shrink_0(),
            None => cell.flex_1().min_w_0(),
        }
    };
    let mut table = v_flex().child(
        h_flex()
            .py_2()
            .gap_3()
            .border_b_1()
            .border_color(cx.theme().border)
            .child(header("Name", None))
            .child(header("State", Some(STATE_W)))
            .child(header("Used / Cap", Some(USED_W)))
            .child(header("Room", Some(ROOM_W)))
            .child(div().w(px(ACTIONS_W)).flex_shrink_0()),
    );
    for account in &overview.accounts {
        let removing = main.removing.iter().find(|r| r.name == account.name);
        let draining = overview
            .upkeep
            .as_ref()
            .filter(|u| matches!(&u.job, UpkeepJob::Drain { account: a } if *a == account.name));
        table = table.child(row(account, removing, draining, cx));
    }
    if main.unreachable.is_some() {
        table = table.opacity(0.6);
    }
    page.child(table).into_any_element()
}

/// A Draining account's cell: how long it has taken and, once the Instance
/// says, how far it has got. Also what to say of it.
fn draining_cell(
    name: &str,
    removing: &Removing,
    draining: Option<&Upkeep>,
    cx: &App,
) -> (AnyElement, String) {
    let mut said = format!("Draining for {}", elapsed(removing.since));
    let far = draining.map(how_far);
    if let Some((far, _)) = &far {
        said = format!("{said}, {far}");
    }
    let mut el = v_flex()
        .id(SharedString::from(format!("busy-{name}")))
        .w(px(ACTIONS_W))
        .flex_shrink_0()
        .gap_1()
        .child(
            h_flex()
                .gap_2()
                .text_sm()
                .child(Spinner::new())
                .child(format!("Draining {}", elapsed(removing.since))),
        );
    if let Some((far, percent)) = far {
        el = el
            .child(
                Progress::new(SharedString::from(format!("drain-progress-{name}")))
                    .value(percent)
                    .accessibility_label(SharedString::from(format!("{name} Drained"))),
            )
            .child(
                div()
                    .text_xs()
                    .text_color(cx.theme().muted_foreground)
                    .child(far),
            );
    }
    (el.into_any_element(), said)
}

fn row(
    account: &Account,
    removing: Option<&Removing>,
    draining: Option<&Upkeep>,
    cx: &mut Context<InstanceView>,
) -> AnyElement {
    let name = account.name.clone();
    let used = match account.capacity_cap {
        Some(cap) => format!("{} / {}", size(account.used_bytes), size(cap)),
        None => format!("{} / no cap", size(account.used_bytes)),
    };
    let room = account.room.map_or_else(|| "unlimited".to_owned(), size);
    let reserve = match account.reserve {
        0 => "no Reserve".to_owned(),
        r => format!("{} Reserve", size(r)),
    };
    let small = |text: String, cx: &App| {
        div()
            .text_xs()
            .text_color(cx.theme().muted_foreground)
            .child(text)
    };
    let mut label = row_label(account);
    let actions = if let Some(removing) = removing {
        let (actions, said) = draining_cell(&name, removing, draining, cx);
        label = format!("{label}, {said}");
        actions
    } else {
        let app = cx.entity().downgrade();
        let edit = account.clone();
        h_flex()
            .w(px(ACTIONS_W))
            .flex_shrink_0()
            .gap_1()
            .justify_end()
            .child(
                button(SharedString::from(format!("edit-{name}")))
                    .ghost()
                    .label("Edit")
                    .accessibility_label(SharedString::from(format!("Edit {name}")))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.open_account_dialog(Some(edit.clone()), window, cx);
                    })),
            )
            .child(
                button(SharedString::from(format!("more-{name}")))
                    .ghost()
                    .icon(IconName::Ellipsis)
                    .tooltip(format!("More for {name}"))
                    .accessibility_label(SharedString::from(format!("More for {name}")))
                    .dropdown_menu(move |menu, _, _| more_menu(menu, &app, &name)),
            )
            .into_any_element()
    };
    h_flex()
        .id(SharedString::from(format!("account-{}", account.name)))
        .role(Role::ListItem)
        .test_support()
        .aria_label(SharedString::from(label))
        .py_2()
        .gap_3()
        .border_b_1()
        .border_color(cx.theme().border)
        .child(
            v_flex()
                .flex_1()
                .min_w_0()
                .child(
                    div()
                        .font_weight(FontWeight::MEDIUM)
                        .overflow_hidden()
                        .text_ellipsis()
                        .child(account.name.clone()),
                )
                .child(small(provider_title(account), cx)),
        )
        .child(
            div()
                .w(px(STATE_W))
                .flex_shrink_0()
                .child(state_tag(account.state)),
        )
        .child(div().w(px(USED_W)).flex_shrink_0().child(used))
        .child(
            v_flex()
                .w(px(ROOM_W))
                .flex_shrink_0()
                .child(room)
                .child(small(reserve, cx)),
        )
        .child(actions)
        .into_any_element()
}

/// Remove…, then the two that can lose Replicas, in red.
fn more_menu(
    menu: gpui_kit::component::menu::PopupMenu,
    app: &WeakEntity<InstanceView>,
    name: &str,
) -> gpui_kit::component::menu::PopupMenu {
    let on = |danger: Option<Danger>| {
        let (app, name) = (app.clone(), name.to_owned());
        move |_: &gpui_kit::ClickEvent, window: &mut Window, cx: &mut App| match danger {
            None => InstanceView::confirm_remove(app.clone(), name.clone(), window, cx),
            Some(danger) => {
                app.update(cx, |this, cx| {
                    this.confirm_by_name(name.clone(), danger, window, cx);
                })
                .ok();
            }
        }
    };
    let red = |text: &'static str| {
        move |_: &mut Window, cx: &mut App| div().text_color(cx.theme().danger).child(text)
    };
    menu.item(PopupMenuItem::new("Remove\u{2026}").on_click(on(None)))
        .separator()
        .item(PopupMenuItem::element(red("Mark Lost\u{2026}")).on_click(on(Some(Danger::MarkLost))))
        .item(
            PopupMenuItem::element(red("Force remove\u{2026}"))
                .on_click(on(Some(Danger::ForceRemove))),
        )
}

impl InstanceView {
    pub(super) fn open_account_dialog(
        &mut self,
        editing: Option<Account>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(client) = self.client.clone() else {
            return;
        };
        let app = cx.entity().downgrade();
        let title: SharedString = match &editing {
            Some(a) => format!("Edit {}", a.name).into(),
            None => "Add a Storage Account".into(),
        };
        let form = cx.new(|cx| AccountDialog::new(app, client, editing, window, cx));
        window.open_dialog(cx, move |dialog, _, _| {
            dialog.title(title.clone()).w(px(520.)).child(form.clone())
        });
    }

    fn confirm_remove(
        app: WeakEntity<InstanceView>,
        name: String,
        window: &mut Window,
        cx: &mut App,
    ) {
        window.open_dialog(cx, move |dialog, _, cx| {
            let (app, name) = (app.clone(), name.clone());
            dialog
                .title(SharedString::from(format!("Remove {name}?")))
                .w(px(480.))
                .child(muted(
                    format!("Its Replicas are first copied to the other Storage Accounts (Drained), which may take a while; then {name} is removed. Nothing on it is lost."),
                    cx,
                ))
                .footer(
                    h_flex()
                        .gap_2()
                        .justify_end()
                        .child(
                            button("cancel-remove")
                                .ghost()
                                .label("Cancel")
                                .on_click(|_, window, cx| window.close_dialog(cx)),
                        )
                        .child(
                            button("confirm-remove")
                                .primary()
                                .label("Drain and remove")
                                .on_click(move |_, window, cx| {
                                    window.close_dialog(cx);
                                    app.update(cx, |this, cx| {
                                        this.start_remove(name.clone(), window, cx);
                                    })
                                    .ok();
                                }),
                        ),
                )
        });
    }

    fn start_remove(&mut self, name: String, window: &mut Window, cx: &mut Context<Self>) {
        let (super::Screen::Main(main), Some(client)) = (&mut self.screen, self.client.clone())
        else {
            return;
        };
        if main.removing.iter().any(|r| r.name == name) {
            return;
        }
        main.removing.push(Removing {
            name: name.clone(),
            since: Instant::now(),
        });
        main.account_problem = None;
        cx.notify();
        // Moves the elapsed time on while it Drains.
        let ticking = name.clone();
        self.watch_upkeep(cx);
        cx.spawn_in(window, async move |this, cx| {
            loop {
                cx.background_executor().timer(Duration::from_secs(1)).await;
                let still = this.update(cx, |this, cx| {
                    cx.notify();
                    this.is_removing(&ticking)
                });
                if !matches!(still, Ok(true)) {
                    return;
                }
            }
        })
        .detach();
        cx.spawn_in(window, async move |this, cx| {
            let drained = name.clone();
            let result = cx
                .background_spawn(async move { accounts::remove(&client, &drained) })
                .await;
            this.update_in(cx, |this, window, cx| {
                if let super::Screen::Main(main) = &mut this.screen {
                    main.removing.retain(|r| r.name != name);
                    if let Err(e) = result {
                        main.account_problem = Some(format!("Couldn't remove {name}: {e}"));
                    }
                }
                this.load_overview(window, cx);
            })
            .ok();
        })
        .detach();
    }

    fn is_removing(&self, name: &str) -> bool {
        matches!(&self.screen, super::Screen::Main(main) if main.removing.iter().any(|r| r.name == name))
    }

    fn confirm_by_name(
        &mut self,
        name: String,
        danger: Danger,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(client) = self.client.clone() else {
            return;
        };
        let app = cx.entity().downgrade();
        let title: SharedString = match danger {
            Danger::MarkLost => format!("Mark {name} Lost?").into(),
            Danger::ForceRemove => format!("Remove {name} without Draining?").into(),
        };
        let confirm = cx.new(|cx| ConfirmByName::new(app, client, name, danger, window, cx));
        window.open_dialog(cx, move |dialog, _, _| {
            dialog
                .title(title.clone())
                .w(px(480.))
                .child(confirm.clone())
        });
    }
}

/// The two steps that can lose Replicas, so are confirmed by typing the
/// Storage Account's name.
#[derive(Debug, Clone, Copy)]
pub(super) enum Danger {
    MarkLost,
    ForceRemove,
}

/// The Add or Edit dialog's form.
struct AccountDialog {
    app: WeakEntity<InstanceView>,
    client: Arc<Client>,
    /// The Storage Account being edited, or `None` when adding.
    editing: Option<Account>,
    provider: Provider,
    name: Entity<InputState>,
    bot_token: Entity<InputState>,
    server: Entity<InputState>,
    channel: Entity<InputState>,
    channels: Entity<InputState>,
    cap: Entity<InputState>,
    checks: Checks<Field>,
    busy: bool,
    /// The Instance refused because another Instance owns the account: the
    /// form offers to take it over (#258).
    owned_elsewhere: Option<OwnedElsewhere>,
    /// Asking to confirm taking it over.
    confirming_take_over: bool,
    /// The account's name typed, to Purge one holding another drive's
    /// files.
    purge_typed: Entity<InputState>,
}

#[allow(
    clippy::unnecessary_wraps,
    reason = "watch takes one shape of finder; some forms close"
)]
fn account_checks(dialog: &mut AccountDialog) -> Option<&mut Checks<Field>> {
    Some(&mut dialog.checks)
}

impl AccountDialog {
    fn new(
        app: WeakEntity<InstanceView>,
        client: Arc<Client>,
        editing: Option<Account>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let start = editing.as_ref().map_or_default(AccountForm::editing);
        let mut input = |value: &str, placeholder: &str, masked: bool| {
            let (value, placeholder) = (value.to_owned(), placeholder.to_owned());
            cx.new(|cx| {
                InputState::new(window, cx)
                    .placeholder(placeholder)
                    .masked(masked)
                    .default_value(value)
            })
        };
        let purge_typed = input("", "", false);
        let dialog = AccountDialog {
            purge_typed,
            name: input(&start.name, "e.g. backup-disk", false),
            bot_token: input("", "Bot token", true),
            server: input("", "e.g. 1234567890123456789", false),
            channel: input("", "Optional", false),
            channels: input(&start.channels, &DISCORD_CHANNELS.to_string(), false),
            cap: input(&start.cap, "e.g. 50 GB", false),
            provider: start.provider,
            app,
            client,
            editing,
            checks: Checks::default(),
            busy: false,
            owned_elsewhere: None,
            confirming_take_over: false,
        };
        for f in AccountForm::FIELDS {
            watch(dialog.input(f), f, account_checks, Self::save, window, cx);
        }
        cx.subscribe_in(
            &dialog.purge_typed,
            window,
            |_, _, _: &InputEvent, _, cx| {
                cx.notify();
            },
        )
        .detach();
        dialog.name.update(cx, |input, cx| input.focus(window, cx));
        dialog
    }

    fn form(&self, cx: &App) -> AccountForm {
        let text = |input: &Entity<InputState>| input.read(cx).value().to_string();
        AccountForm {
            provider: self.provider,
            name: text(&self.name),
            bot_token: text(&self.bot_token),
            server: text(&self.server),
            channel: text(&self.channel),
            channels: text(&self.channels),
            cap: text(&self.cap),
        }
    }

    fn save(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.add_or_save(TakeOver::No, window, cx);
    }

    fn add_or_save(&mut self, take_over: TakeOver, window: &mut Window, cx: &mut Context<Self>) {
        if self.busy {
            return;
        }
        self.owned_elsewhere = None;
        self.confirming_take_over = false;
        let form = self.form(cx);
        self.checks.submitted();
        cx.notify();
        if let Some((f, _)) = first_wrong(&AccountForm::FIELDS, |f| form.check(f)) {
            let input = self.input(f).clone();
            input.update(cx, |input, cx| input.focus(window, cx));
            return;
        }
        let (client, current) = (
            self.client.clone(),
            self.editing.as_ref().map(|a| a.name.clone()),
        );
        self.busy = true;
        cx.spawn_in(window, async move |this, cx| {
            let result = cx
                .background_spawn(async move {
                    match current {
                        Some(current) => accounts::edit(&client, &current, &form),
                        None => accounts::add(&client, &form, take_over).map(|()| false),
                    }
                })
                .await;
            this.update_in(cx, |this, window, cx| {
                this.busy = false;
                match result {
                    Ok(moves) => {
                        window.close_dialog(cx);
                        this.app
                            .update(cx, |app, cx| app.load_overview(window, cx))
                            .ok();
                        if moves {
                            this.move_chunks(window, cx);
                        }
                    }
                    Err(e) => {
                        this.owned_elsewhere = e.owned_elsewhere;
                        this.checks.refused(e.field, e.message);
                    }
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// Moves the Chunks off channels an account stopped using, in the
    /// background; the overview shows how far it has got.
    fn move_chunks(&self, window: &mut Window, cx: &mut Context<Self>) {
        let (client, app) = (self.client.clone(), self.app.clone());
        cx.spawn_in(window, async move |_, cx| {
            let moved = cx
                .background_spawn(async move { accounts::move_chunks(&client) })
                .await;
            if let Err(e) = moved {
                eprintln!("zenkumo: moving Chunks off channels failed: {e}");
            }
            app.update_in(cx, super::InstanceView::load_overview).ok();
        })
        .detach();
    }

    fn input(&self, field: Field) -> &Entity<InputState> {
        match field {
            Field::Name => &self.name,
            Field::BotToken => &self.bot_token,
            Field::Server => &self.server,
            Field::Channel => &self.channel,
            Field::Channels => &self.channels,
            Field::Cap => &self.cap,
        }
    }

    fn error_on(&self, field: Field, cx: &App) -> Option<String> {
        let form = self.form(cx);
        self.checks.error_on(field, || form.check(field))
    }

    /// The fields for the Provider's login.
    fn login_fields(&self, cx: &App) -> AnyElement {
        let keeps = self.editing.is_some();
        let keep_note = |cx: &App| {
            muted(
                "Leave empty to keep the login it has; it is never shown back.",
                cx,
            )
        };
        match self.provider {
            Provider::LocalDir => {
                if let Some(folder) = self.editing.as_ref().and_then(|a| a.folder.as_ref()) {
                    return folder_shown(&folder.display().to_string(), cx);
                }
                let kept = "Kept on the Instance's own disk: no copy elsewhere.";
                div()
                    .id("account-kept-here")
                    .test_support()
                    .aria_label(kept)
                    .child(muted(kept, cx))
                    .into_any_element()
            }
            Provider::Discord => v_flex()
                .gap_3()
                .child(
                    v_flex()
                        .gap_1()
                        .child(field(
                            "Bot token",
                            Input::new(&self.bot_token)
                                .id("account-bot-token")
                                .aria_label("Bot token")
                                .mask_toggle(),
                            self.error_on(Field::BotToken, cx),
                            "account-bot-token-error",
                            cx,
                        ))
                        .child(muted(
                            "From the Discord Developer Portal: your application, Bot, Reset Token.",
                            cx,
                        )),
                )
                .child(
                    v_flex()
                        .gap_1()
                        .child(field(
                            "Server ID",
                            Input::new(&self.server)
                                .id("account-server")
                                .aria_label("Server ID"),
                            self.error_on(Field::Server, cx),
                            "account-server-error",
                            cx,
                        ))
                        .child(muted(
                            "The bot makes a private category of channels there, named after the account, or takes over one of that name. It needs Manage Channels. With Developer Mode on, right-click the server and Copy Server ID.",
                            cx,
                        )),
                )
                .child(
                    v_flex()
                        .gap_1()
                        .child(field(
                            "Channel ID",
                            Input::new(&self.channel)
                                .id("account-channel")
                                .aria_label("Channel ID"),
                            self.error_on(Field::Channel, cx),
                            "account-channel-error",
                            cx,
                        ))
                        .child(muted(
                            "Or, instead of a server, one channel you made for the bot: slower. With Developer Mode on, right-click it and Copy Channel ID.",
                            cx,
                        )),
                )
                .when(self.shows_channels(), |c| c.child(self.channels_field(cx)))
                .when(keeps, |c| c.child(keep_note(cx)))
                .into_any_element(),
        }
    }
}

impl AccountDialog {
    /// Whether the form asks how many channels: adding a Discord account,
    /// or editing one with a category of them.
    fn shows_channels(&self) -> bool {
        match &self.editing {
            None => self.provider == Provider::Discord,
            Some(account) => account.channels.is_some(),
        }
    }

    fn channels_field(&self, cx: &App) -> AnyElement {
        let said = format!(
            "1 to {DISCORD_MAX_CHANNELS}, a Discord server's most. More channels, more uploads at once. With fewer, the Chunks on the channels dropped are moved onto the rest, in the background, then those channels are deleted; the home channel stays."
        );
        v_flex()
            .gap_1()
            .child(field(
                "Channels",
                Input::new(&self.channels)
                    .id("account-channels")
                    .aria_label("Channels"),
                self.error_on(Field::Channels, cx),
                "account-channels-error",
                cx,
            ))
            .child(muted(said, cx))
            .into_any_element()
    }
}

impl Render for AccountDialog {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let form = v_flex()
            .gap_4()
            .child(self.provider_choice(cx))
            .child(field(
                "Name",
                Input::new(&self.name).id("account-name").aria_label("Name"),
                self.error_on(Field::Name, cx),
                "account-name-error",
                cx,
            ));
        let login_editable = self
            .editing
            .as_ref()
            .is_none_or(|a| Provider::of(a).is_some());
        let mut form = if login_editable {
            form.child(self.login_fields(cx))
        } else {
            form.child(muted(
                "This Provider's login is changed with the zenkumo CLI.",
                cx,
            ))
        };
        form = form.child(self.limits(cx));
        if let Some(why) = self.checks.whole() {
            form = form.child(notice(
                "account-form-error",
                Kind::Problem,
                why.to_owned(),
                cx,
            ));
        }
        if let Some(owned) = self.owned_elsewhere {
            if self.confirming_take_over {
                return form.child(self.confirm_take_over(owned, cx));
            }
            form = form.child(
                h_flex().justify_end().child(
                    button("take-over-account")
                        .outline()
                        .label("Take over\u{2026}")
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.confirming_take_over = true;
                            cx.notify();
                        })),
                ),
            );
        }
        form.child(
            h_flex()
                .gap_2()
                .justify_end()
                .child(
                    button("cancel-account")
                        .ghost()
                        .label("Cancel")
                        .on_click(|_, window, cx| window.close_dialog(cx)),
                )
                .child(
                    button("save-account")
                        .primary()
                        .label(if self.editing.is_some() {
                            "Save"
                        } else {
                            "Add"
                        })
                        .busy_when(self.busy)
                        .on_click(cx.listener(|this, _, window, cx| this.save(window, cx))),
                ),
        )
    }
}

impl AccountDialog {
    /// What taking the account over means, read in full, with the choice to
    /// keep what the other Instance left there or Purge it, or to keep the
    /// form as it is. A Purge of another drive's files needs the account's
    /// name typed (#265).
    fn confirm_take_over(&self, owned: OwnedElsewhere, cx: &mut Context<Self>) -> AnyElement {
        let name = self.name.read(cx).value().trim().to_owned();
        let mut confirm = v_flex()
            .gap_3()
            .child(titled(
                "take-over-consequences",
                Kind::Warning,
                Some(format!("Taking over {name}").into()),
                owned.consequences(),
                cx,
            ))
            .child(muted(owned.purge_consequences(), cx));
        let typed_ok =
            !owned.holds_another_drive || names_match(&name, &self.purge_typed.read(cx).value());
        if owned.holds_another_drive {
            let ask = format!("To purge, type {name}");
            confirm = confirm.child(field(
                ask.clone(),
                Input::new(&self.purge_typed)
                    .id("purge-typed-name")
                    .aria_label(SharedString::from(ask)),
                None,
                "purge-typed-name-error",
                cx,
            ));
        }
        confirm
            .child(
                h_flex()
                    .gap_2()
                    .justify_end()
                    .child(button("cancel-take-over").ghost().label("Cancel").on_click(
                        cx.listener(|this, _, _, cx| {
                            this.confirming_take_over = false;
                            cx.notify();
                        }),
                    ))
                    .child(
                        button("purge-take-over")
                            .danger()
                            .label("Take over and purge")
                            .off_when(!typed_ok)
                            .busy_when(self.busy)
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.add_or_save(TakeOver::Purge, window, cx);
                            })),
                    )
                    .child(
                        button("confirm-take-over")
                            .primary()
                            .label("Take over, keep its files")
                            .busy_when(self.busy)
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.add_or_save(TakeOver::KeepItsFiles, window, cx);
                            })),
                    ),
            )
            .into_any_element()
    }

    /// Which Provider to add on; an edit keeps the one it has.
    fn provider_choice(&self, cx: &mut Context<Self>) -> AnyElement {
        match &self.editing {
            None => {
                let mut choices = h_flex().gap_2();
                for provider in Provider::ALL {
                    choices = choices.child(
                        button(SharedString::from(format!(
                            "provider-{}",
                            provider.title().to_lowercase()
                        )))
                        .outline()
                        .label(provider.title())
                        .selected(self.provider == provider)
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.provider = provider;
                            this.checks = Checks::default();
                            cx.notify();
                        })),
                    );
                }
                v_flex()
                    .gap_1()
                    .child(
                        div()
                            .text_sm()
                            .font_weight(FontWeight::MEDIUM)
                            .child("Provider"),
                    )
                    .child(choices)
                    .into_any_element()
            }
            Some(account) => muted(format!("Provider: {}", provider_title(account)), cx),
        }
    }

    /// The Capacity Cap, and the Reserve in force when editing.
    fn limits(&self, cx: &App) -> AnyElement {
        let reserve = self
            .editing
            .as_ref()
            .filter(|a| a.reserve > 0)
            .map(|a| format!("Keeps {} of the disk free", size(a.reserve)));
        v_flex()
            .gap_4()
            .child(
                v_flex()
                    .gap_1()
                    .child(field(
                        "Capacity Cap (optional)",
                        Input::new(&self.cap)
                            .id("account-cap")
                            .aria_label("Capacity Cap"),
                        self.error_on(Field::Cap, cx),
                        "account-cap-error",
                        cx,
                    ))
                    .child(muted(
                        "The most the drive may keep here. Empty for no cap.",
                        cx,
                    )),
            )
            .when_some(reserve, |c, reserve| {
                c.child(
                    div()
                        .id("account-reserve")
                        .test_support()
                        .aria_label(SharedString::from(reserve.clone()))
                        .child(muted(reserve, cx)),
                )
            })
            .into_any_element()
    }
}

/// Where a folder account keeps its Replicas, read-only, with Copy.
fn folder_shown(folder: &str, cx: &App) -> AnyElement {
    let copied = folder.to_owned();
    v_flex()
        .gap_1()
        .child(
            div()
                .text_sm()
                .font_weight(FontWeight::MEDIUM)
                .child("Folder on the Instance's machine"),
        )
        .child(
            h_flex()
                .gap_2()
                .child(
                    div()
                        .id("account-folder")
                        .test_support()
                        .aria_label(SharedString::from(folder.to_owned()))
                        .flex_1()
                        .min_w_0()
                        .text_sm()
                        .font_family(cx.theme().mono_font_family.clone())
                        .overflow_hidden()
                        .text_ellipsis()
                        .child(folder.to_owned()),
                )
                .child(
                    button("copy-account-folder")
                        .ghost()
                        .icon(IconName::Copy)
                        .tooltip("Copy the folder")
                        .accessibility_label("Copy the folder")
                        .on_click(move |_, _, cx| {
                            cx.write_to_clipboard(ClipboardItem::new_string(copied.clone()));
                        }),
                ),
        )
        .into_any_element()
}

/// Confirms a step that can lose Replicas by having the name typed.
struct ConfirmByName {
    app: WeakEntity<InstanceView>,
    client: Arc<Client>,
    name: String,
    danger: Danger,
    typed: Entity<InputState>,
    error: Option<String>,
    busy: bool,
}

impl ConfirmByName {
    fn new(
        app: WeakEntity<InstanceView>,
        client: Arc<Client>,
        name: String,
        danger: Danger,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let typed = cx.new(|cx| InputState::new(window, cx).placeholder(name.clone()));
        cx.subscribe_in(
            &typed,
            window,
            |this: &mut Self, _, event, window, cx| match event {
                InputEvent::PressEnter { .. } => this.confirm(window, cx),
                InputEvent::Change => {
                    // What the Instance said was about the name as it was.
                    this.error = None;
                    cx.notify();
                }
                _ => cx.notify(),
            },
        )
        .detach();
        typed.update(cx, |input, cx| input.focus(window, cx));
        ConfirmByName {
            app,
            client,
            name,
            danger,
            typed,
            error: None,
            busy: false,
        }
    }

    fn typed(&self, cx: &App) -> String {
        self.typed.read(cx).value().to_string()
    }

    fn confirm(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let typed = self.typed(cx);
        if self.busy || !names_match(&self.name, &typed) {
            return;
        }
        self.busy = true;
        self.error = None;
        cx.notify();
        let (client, name, danger) = (self.client.clone(), self.name.clone(), self.danger);
        cx.spawn_in(window, async move |this, cx| {
            let result = cx
                .background_spawn(async move {
                    match danger {
                        Danger::MarkLost => mark_lost(&client, &name, &typed).map(|_| ()),
                        Danger::ForceRemove => force_remove(&client, &name, &typed),
                    }
                })
                .await;
            this.update_in(cx, |this, window, cx| {
                this.busy = false;
                match result {
                    Ok(()) => {
                        window.close_dialog(cx);
                        this.app
                            .update(cx, |app, cx| app.load_overview(window, cx))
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
}

impl Render for ConfirmByName {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let name = &self.name;
        let (what, confirm) = match self.danger {
            Danger::MarkLost => (
                format!(
                    "Do this only when {name} is gone for good. Its Replicas stop counting, so files with too few left become Under-replicated until a Repair copies them to the other Storage Accounts."
                ),
                "Mark Lost",
            ),
            Danger::ForceRemove => (
                format!(
                    "{name} is removed without Draining first. Its Replicas stop counting, so files with too few left become Under-replicated until a Repair."
                ),
                "Remove without Draining",
            ),
        };
        let matched = names_match(name, &self.typed(cx));
        v_flex()
            .gap_4()
            .child(muted(what, cx))
            .child(field(
                format!("To confirm, type {name}"),
                Input::new(&self.typed)
                    .id("typed-name")
                    .aria_label(SharedString::from(format!("To confirm, type {name}"))),
                self.error.clone(),
                "typed-name-error",
                cx,
            ))
            .child(
                h_flex()
                    .gap_2()
                    .justify_end()
                    .child(
                        button("cancel-by-name")
                            .ghost()
                            .label("Cancel")
                            .on_click(|_, window, cx| window.close_dialog(cx)),
                    )
                    .child(
                        button("confirm-by-name")
                            .danger()
                            .label(confirm)
                            .off_when(!matched)
                            .busy_when(self.busy)
                            .on_click(cx.listener(|this, _, window, cx| this.confirm(window, cx))),
                    ),
            )
    }
}
