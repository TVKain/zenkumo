//! The Users page: every User with their Role, added, reset and removed by
//! Admins, and handed over by the Owner (#213, ADR 0013).

use super::clickable::{Busy, button};
use gpui_kit::component::button::ButtonVariants;
use gpui_kit::component::input::{Input, InputState};
use gpui_kit::component::tag::Tag;
use gpui_kit::component::{ActiveTheme, WindowExt, h_flex, v_flex};
use gpui_kit::{
    AnyElement, App, AppContext, Context, Entity, FontWeight, IntoElement, ParentElement, Role,
    SharedString, Styled, TestSupportExt, Window, div, prelude::*, px,
};
use zenkumo_core::{Role as UserRole, User};
use zenkumo_instance::ClientError;

use super::notice::{Kind, notice};
use super::{InstanceView, Main, Screen, field, hinted, muted, unreachable, watch};
use crate::form::{Checks, first_wrong};
use crate::users::{self, Field, PasswordForm, RowActions};

/// What the open form does.
#[derive(Clone)]
enum Purpose {
    Add,
    Reset(String),
}

/// The Add User or Reset Password dialog, while it is open.
pub(super) struct UserForm {
    purpose: Purpose,
    name: Entity<InputState>,
    new: Entity<InputState>,
    repeat: Entity<InputState>,
    checks: Checks<Field>,
    busy: bool,
}

impl UserForm {
    fn typed(&self, cx: &App) -> (String, PasswordForm) {
        (
            self.name.read(cx).value().trim().to_owned(),
            PasswordForm {
                current: String::new(),
                new: self.new.read(cx).value().to_string(),
                repeat: self.repeat.read(cx).value().to_string(),
            },
        )
    }

    /// Its fields, in order.
    fn fields(&self) -> &'static [Field] {
        match self.purpose {
            Purpose::Add => &users::ADD,
            Purpose::Reset(_) => &users::RESET,
        }
    }

    fn input(&self, field: Field) -> &Entity<InputState> {
        match field {
            Field::Name => &self.name,
            Field::New | Field::Current => &self.new,
            Field::Repeat => &self.repeat,
        }
    }
}

fn user_form_checks(view: &mut InstanceView) -> Option<&mut Checks<Field>> {
    view.user_form.as_mut().map(|form| &mut form.checks)
}

/// A change to a User that is asked about first.
#[derive(Clone)]
enum Change {
    Remove(String),
    HandOver(String),
}

fn role_words(role: UserRole) -> &'static str {
    match role {
        UserRole::Owner => "the Owner",
        UserRole::Admin => "an Admin",
    }
}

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
                "Everyone who signs in to this Instance. Every User added is an Admin; nothing an Admin does reaches the Owner.",
                cx,
            )))
            .child(
                button("add-user")
                    .outline()
                    .label("Add User\u{2026}")
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.open_user_form(Purpose::Add, window, cx);
                    })),
            ),
    );
    if let Some(done) = &main.users_done {
        page = page.child(notice("users-done", Kind::Done, done.clone(), cx));
    }
    if let Some(problem) = &main.users_problem {
        page = page.child(notice("users-problem", Kind::Problem, problem.clone(), cx));
    }
    let Some(listed) = &main.users else {
        if main.unreachable.is_none() {
            page = page.child(muted("Loading\u{2026}", cx));
        }
        return page.into_any_element();
    };
    let me = listed.mine().cloned();
    let mut table = v_flex();
    for user in &listed.users {
        let actions = me
            .as_ref()
            .map_or_else(RowActions::default, |me| users::actions(me, user));
        let mine = me.as_ref().is_some_and(|me| me.name == user.name);
        table = table.child(row(user, mine, actions, cx));
    }
    if main.unreachable.is_some() {
        table = table.opacity(0.6);
    }
    page.child(table).into_any_element()
}

fn row(user: &User, mine: bool, can: RowActions, cx: &mut Context<InstanceView>) -> AnyElement {
    let name = user.name.clone();
    let role = role_words(user.role);
    let label = if mine {
        format!("{name}, {role}, you")
    } else {
        format!("{name}, {role}")
    };
    let mut who = h_flex().flex_1().min_w_0().gap_2().child(
        div()
            .font_weight(FontWeight::MEDIUM)
            .overflow_hidden()
            .text_ellipsis()
            .child(name.clone()),
    );
    if user.role == UserRole::Owner {
        who = who.child(Tag::secondary().child("Owner"));
    }
    if mine {
        who = who.child(Tag::secondary().child("You"));
    }
    let mut row = h_flex()
        .id(SharedString::from(format!("user-{name}")))
        .role(Role::ListItem)
        .test_support()
        .aria_label(SharedString::from(label))
        .py_2()
        .gap_2()
        .border_b_1()
        .border_color(cx.theme().border)
        .child(who);
    if can.hand_over {
        let to = name.clone();
        row = row.child(
            button(SharedString::from(format!("hand-over-{name}")))
                .ghost()
                .label("Make Owner\u{2026}")
                .accessibility_label(SharedString::from(format!("Make {name} the Owner\u{2026}")))
                .on_click(cx.listener(move |_, _, window, cx| {
                    InstanceView::confirm_user_change(Change::HandOver(to.clone()), window, cx);
                })),
        );
    }
    if can.reset {
        let whose = name.clone();
        row = row.child(
            button(SharedString::from(format!("reset-user-{name}")))
                .ghost()
                .label("Reset Password\u{2026}")
                .accessibility_label(SharedString::from(format!(
                    "Reset {name}'s Password\u{2026}"
                )))
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.open_user_form(Purpose::Reset(whose.clone()), window, cx);
                })),
        );
    }
    if can.remove {
        let gone = name.clone();
        row = row.child(
            button(SharedString::from(format!("remove-user-{name}")))
                .ghost()
                .label("Remove\u{2026}")
                .accessibility_label(SharedString::from(format!("Remove {name}\u{2026}")))
                .on_click(cx.listener(move |_, _, window, cx| {
                    InstanceView::confirm_user_change(Change::Remove(gone.clone()), window, cx);
                })),
        );
    }
    row.into_any_element()
}

impl InstanceView {
    pub(super) fn load_users(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(client) = self.client.clone() else {
            return;
        };
        cx.spawn_in(window, async move |this, cx| {
            let result = cx
                .background_spawn(async move { users::list(&client) })
                .await;
            this.update_in(cx, |this, _, cx| {
                let Screen::Main(main) = &mut this.screen else {
                    return;
                };
                match result {
                    Ok(listed) => main.users = Some(listed),
                    // The Overview's next look says what is wrong, and
                    // shows the sign-in form.
                    Err(ClientError::NotSignedIn(_)) => {}
                    Err(e) => main.unreachable = Some(e.to_string()),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn open_user_form(&mut self, purpose: Purpose, window: &mut Window, cx: &mut Context<Self>) {
        let mut input = |masked: bool| cx.new(|cx| InputState::new(window, cx).masked(masked));
        let (name, new, repeat) = (input(false), input(true), input(true));
        for (input, f) in [&name, &new, &repeat].into_iter().zip(users::ADD) {
            watch(
                input,
                f,
                user_form_checks,
                Self::submit_user_form,
                window,
                cx,
            );
        }
        let (title, ids, first) = match &purpose {
            Purpose::Add => ("Add a User".to_owned(), FormIds::ADD, name.clone()),
            Purpose::Reset(name) => (
                format!("Reset {name}'s Password"),
                FormIds::RESET,
                new.clone(),
            ),
        };
        self.user_form = Some(UserForm {
            purpose,
            name,
            new,
            repeat,
            checks: Checks::default(),
            busy: false,
        });
        let app = cx.entity().downgrade();
        window.open_dialog(cx, move |dialog, _, cx| {
            let Some(app) = app.upgrade() else {
                return dialog;
            };
            let Some(form) = app.read(cx).user_form.as_ref() else {
                return dialog;
            };
            let body = form_body(form, ids, cx);
            let busy = form.busy;
            let (cancel, submit) = (app.downgrade(), app.downgrade());
            dialog
                .title(SharedString::from(title.clone()))
                .w(px(440.))
                .child(body)
                .footer(
                    h_flex()
                        .gap_2()
                        .justify_end()
                        .child(button("cancel-user-form").ghost().label("Cancel").on_click(
                            move |_, window, cx| {
                                window.close_dialog(cx);
                                cancel.update(cx, |this, _| this.user_form = None).ok();
                            },
                        ))
                        .child(
                            button(ids.confirm)
                                .primary()
                                .label(ids.confirm_label)
                                .busy_when(busy)
                                .on_click(move |_, window, cx| {
                                    submit
                                        .update(cx, |this, cx| this.submit_user_form(window, cx))
                                        .ok();
                                }),
                        ),
                )
        });
        // The dialog takes focus as it opens, so the field asks for it after.
        first.update(cx, |input, cx| input.focus(window, cx));
    }

    fn submit_user_form(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (Some(client), Some(form)) = (self.client.clone(), &mut self.user_form) else {
            return;
        };
        if form.busy {
            return;
        }
        let purpose = form.purpose.clone();
        let (name, typed) = form.typed(cx);
        form.checks.submitted();
        cx.notify();
        if let Some((f, _)) = first_wrong(form.fields(), |f| users::check(f, &name, &typed)) {
            let input = form.input(f).clone();
            input.update(cx, |input, cx| input.focus(window, cx));
            return;
        }
        form.busy = true;
        cx.spawn_in(window, async move |this, cx| {
            let doing = purpose.clone();
            let named = name.clone();
            let result = cx
                .background_spawn(async move {
                    match &doing {
                        Purpose::Add => users::add_user(&client, &named, &typed),
                        Purpose::Reset(whose) => users::reset_password(&client, whose, &typed),
                    }
                })
                .await;
            this.update_in(cx, |this, window, cx| {
                match result {
                    Ok(()) => {
                        this.user_form = None;
                        window.close_dialog(cx);
                        if let Screen::Main(main) = &mut this.screen {
                            main.users_problem = None;
                            main.users_done = Some(match &purpose {
                                Purpose::Add => format!(
                                    "{name} is added, an Admin. Give them their name and Password."
                                ),
                                Purpose::Reset(whose) => format!(
                                    "{whose}'s Password is reset, and {whose} is signed out everywhere."
                                ),
                            });
                        }
                        this.load_users(window, cx);
                    }
                    Err(e) => {
                        if let Some(form) = &mut this.user_form {
                            form.busy = false;
                            form.checks.refused(e.field, e.message);
                        }
                    }
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn confirm_user_change(change: Change, window: &mut Window, cx: &mut Context<Self>) {
        let app = cx.entity().downgrade();
        let (title, warning, ids) = match &change {
            Change::Remove(name) => (
                format!("Remove {name}?"),
                format!(
                    "{name} is signed out everywhere and can't sign in again. Their App Passwords stop working. The drive's files stay."
                ),
                ("remove-user-warning", "confirm-remove-user", "Remove"),
            ),
            Change::HandOver(name) => (
                format!("Make {name} the Owner?"),
                format!(
                    "{name} becomes the Owner, and you become an Admin. Only {name} can hand it back."
                ),
                ("hand-over-warning", "confirm-hand-over", "Make Owner"),
            ),
        };
        let (warning_id, confirm_id, confirm_label) = ids;
        window.open_dialog(cx, move |dialog, _, cx| {
            let (app, change) = (app.clone(), change.clone());
            dialog
                .title(SharedString::from(title.clone()))
                .w(px(480.))
                .child(
                    div()
                        .id(warning_id)
                        .test_support()
                        .aria_label(SharedString::from(warning.clone()))
                        .child(muted(warning.clone(), cx)),
                )
                .footer(
                    h_flex()
                        .gap_2()
                        .justify_end()
                        .child(
                            button("cancel-user-change")
                                .ghost()
                                .label("Cancel")
                                .on_click(|_, window, cx| window.close_dialog(cx)),
                        )
                        .child(button(confirm_id).danger().label(confirm_label).on_click(
                            move |_, window, cx| {
                                window.close_dialog(cx);
                                app.update(cx, |this, cx| {
                                    this.change_user(change.clone(), window, cx);
                                })
                                .ok();
                            },
                        )),
                )
        });
    }

    fn change_user(&mut self, change: Change, window: &mut Window, cx: &mut Context<Self>) {
        let Some(client) = self.client.clone() else {
            return;
        };
        if let Screen::Main(main) = &mut self.screen {
            main.users_problem = None;
            main.users_done = None;
        }
        cx.spawn_in(window, async move |this, cx| {
            let doing = change.clone();
            let result = cx
                .background_spawn(async move {
                    match &doing {
                        Change::Remove(name) => users::remove(&client, name),
                        Change::HandOver(name) => users::hand_over(&client, name),
                    }
                })
                .await;
            this.update_in(cx, |this, window, cx| {
                if let Screen::Main(main) = &mut this.screen {
                    match (&result, &change) {
                        (Ok(()), Change::Remove(name)) => {
                            main.users_done = Some(format!("{name} is removed."));
                        }
                        (Ok(()), Change::HandOver(name)) => {
                            main.users_done =
                                Some(format!("{name} is the Owner now, and you are an Admin."));
                        }
                        (Err(e), Change::Remove(name)) => {
                            main.users_problem = Some(format!("Couldn't remove {name}: {e}"));
                        }
                        (Err(e), Change::HandOver(name)) => {
                            main.users_problem =
                                Some(format!("Couldn't make {name} the Owner: {e}"));
                        }
                    }
                }
                this.load_users(window, cx);
                cx.notify();
            })
            .ok();
        })
        .detach();
    }
}

/// The Add User or Reset Password form's fields, each with its error.
fn form_body(form: &UserForm, ids: FormIds, cx: &App) -> AnyElement {
    let (name, typed) = form.typed(cx);
    let error_on = |field| {
        form.checks
            .error_on(field, || users::check(field, &name, &typed))
    };
    let mut body = v_flex().gap_3();
    match &form.purpose {
        Purpose::Add => {
            body = body
                .child(muted(
                    "They sign in with this name and Password, and can then change the Password themselves. A name can't be changed later.",
                    cx,
                ))
                .child(field(
                    "Name",
                    Input::new(&form.name).id(ids.name).aria_label("Name"),
                    error_on(Field::Name),
                    "new-user-name-error",
                    cx,
                ));
        }
        Purpose::Reset(name) => {
            body = body.child(muted(
                format!(
                    "{name} is signed out everywhere, and signs in again with the new Password."
                ),
                cx,
            ));
        }
    }
    body = body
        .child(hinted(
            "Password",
            Input::new(&form.new)
                .id(ids.new)
                .aria_label("Password")
                .mask_toggle(),
            Some((crate::form::secret_hint(&typed.new), ids.new_hint)),
            error_on(Field::New),
            ids.new_error,
            cx,
        ))
        .child(field(
            "Repeat the Password",
            Input::new(&form.repeat)
                .id(ids.repeat)
                .aria_label("Repeat the Password")
                .mask_toggle(),
            error_on(Field::Repeat),
            ids.repeat_error,
            cx,
        ));
    if let Some(why) = form.checks.whole() {
        body = body.child(notice(
            "user-form-problem",
            Kind::Problem,
            why.to_owned(),
            cx,
        ));
    }
    body.into_any_element()
}

/// The ids of a form's fields, so tests and screen readers find them.
#[derive(Clone, Copy)]
struct FormIds {
    name: &'static str,
    new: &'static str,
    new_error: &'static str,
    new_hint: &'static str,
    repeat: &'static str,
    repeat_error: &'static str,
    confirm: &'static str,
    confirm_label: &'static str,
}

impl FormIds {
    const ADD: FormIds = FormIds {
        name: "new-user-name",
        new: "new-user-password",
        new_error: "new-user-password-error",
        new_hint: "new-user-password-hint",
        repeat: "new-user-repeat",
        repeat_error: "new-user-repeat-error",
        confirm: "confirm-add-user",
        confirm_label: "Add User",
    };
    const RESET: FormIds = FormIds {
        name: "reset-password-name",
        new: "reset-password-new",
        new_error: "reset-password-new-error",
        new_hint: "reset-password-new-hint",
        repeat: "reset-password-repeat",
        repeat_error: "reset-password-repeat-error",
        confirm: "confirm-reset-password",
        confirm_label: "Reset Password",
    };
}
