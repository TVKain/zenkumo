//! The Sign-ins page: the machines this User is signed in on, each signed
//! out alone, or all at once; and the App Passwords file managers use.

use super::clickable::button;
use gpui_kit::component::button::ButtonVariants;
use gpui_kit::component::tag::Tag;
use gpui_kit::component::{ActiveTheme, WindowExt, h_flex, v_flex};
use gpui_kit::{
    AnyElement, Context, FontWeight, IntoElement, ParentElement, Role, SharedString, Styled,
    TestSupportExt, Window, div, prelude::*, px,
};
use zenkumo_instance::{AppPassword, ClientError, SignIn};

use super::notice::{Kind, notice};
use super::{InstanceView, Main, Screen, muted, unreachable};
use crate::remember::KeptAppPassword;
use crate::words::ago;
use crate::{sign_ins, users};

/// Which Sign-ins a sign-out is for.
#[derive(Clone)]
enum Out {
    One {
        id: String,
        machine: String,
        this_one: bool,
    },
    Everywhere,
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
                "The computers you are signed in on. Signing one out ends its access at once; it comes back by signing in with your name and Password.",
                cx,
            )))
            .child(
                button("sign-out-everywhere")
                    .outline()
                    .label("Sign out everywhere\u{2026}")
                    .on_click(cx.listener(|_, _, window, cx| {
                        InstanceView::confirm_sign_out(Out::Everywhere, window, cx);
                    })),
            ),
    );
    if let Some(problem) = &main.sign_in_problem {
        page = page.child(notice(
            "sign-in-problem",
            Kind::Problem,
            problem.clone(),
            cx,
        ));
    }
    let Some(listed) = &main.sign_ins else {
        if main.unreachable.is_none() {
            page = page.child(muted("Loading\u{2026}", cx));
        }
        return page.into_any_element();
    };
    let mut table = v_flex();
    for sign_in in &listed.sign_ins {
        table = table.child(row(sign_in, sign_in.id == listed.this_sign_in, cx));
    }
    if main.unreachable.is_some() {
        table = table.opacity(0.6);
    }
    page = page.child(table);
    if let Some(app_passwords) = &main.app_passwords {
        page = page.child(app_passwords_section(app_passwords, main, cx));
    }
    page.into_any_element()
}

fn app_passwords_section(
    app_passwords: &[AppPassword],
    main: &Main,
    cx: &mut Context<InstanceView>,
) -> AnyElement {
    let kept = main.kept_app_password.as_deref();
    let mut section = v_flex()
        .gap_3()
        .pt_4()
        .child(
            div()
                .text_base()
                .font_weight(FontWeight::SEMIBOLD)
                .child("App Passwords"),
        )
        .child(muted(
            "File managers open the drive with your name and an App Password. Revoking one shuts that file manager out at once.",
            cx,
        ));
    if let Some(problem) = &main.app_password_problem {
        section = section.child(notice(
            "app-password-problem",
            Kind::Problem,
            problem.clone(),
            cx,
        ));
    }
    if app_passwords.is_empty() {
        return section
            .child(muted("You have no App Passwords.", cx))
            .into_any_element();
    }
    let mut table = v_flex();
    for app_password in app_passwords {
        table = table.child(app_password_row(
            app_password,
            kept == Some(app_password.id.as_str()),
            cx,
        ));
    }
    section.child(table).into_any_element()
}

fn app_password_row(
    app_password: &AppPassword,
    this_drive: bool,
    cx: &mut Context<InstanceView>,
) -> AnyElement {
    let name = app_password.name.clone();
    let made = ago(sign_ins::when(app_password.created_at));
    let mut label = format!("{name}, made {made}");
    if app_password.last_used > 0 {
        let used = ago(sign_ins::when(app_password.last_used));
        label = format!("{label}, last used {used}");
    }
    if this_drive {
        label = format!("{label}, this computer's drive");
    }
    let mut what = h_flex().flex_1().min_w_0().gap_2().child(
        div()
            .font_weight(FontWeight::MEDIUM)
            .overflow_hidden()
            .text_ellipsis()
            .child(name.clone()),
    );
    if this_drive {
        what = what.child(Tag::secondary().child("This computer's drive"));
    }
    let revoke = Revoking {
        id: app_password.id.clone(),
        name: name.clone(),
        this_drive,
    };
    h_flex()
        .id(SharedString::from(format!(
            "app-password-{}",
            app_password.id
        )))
        .role(Role::ListItem)
        .test_support()
        .aria_label(SharedString::from(label))
        .py_2()
        .gap_3()
        .border_b_1()
        .border_color(cx.theme().border)
        .child(what)
        .child(muted(format!("Made {made}"), cx))
        .child(
            button(SharedString::from(format!(
                "revoke-app-password-{}",
                app_password.id
            )))
            .ghost()
            .label("Revoke\u{2026}")
            .accessibility_label(SharedString::from(format!("Revoke {name}\u{2026}")))
            .on_click(cx.listener(move |_, _, window, cx| {
                InstanceView::confirm_revoke(revoke.clone(), window, cx);
            })),
        )
        .into_any_element()
}

/// An App Password about to be revoked.
#[derive(Clone)]
struct Revoking {
    id: String,
    name: String,
    /// Whether this app mounts the drive with it.
    this_drive: bool,
}

fn row(sign_in: &SignIn, this_one: bool, cx: &mut Context<InstanceView>) -> AnyElement {
    let machine = sign_in.machine.clone();
    let used = ago(sign_ins::when(sign_in.last_used));
    let label = if this_one {
        format!("{machine}, this computer, last used {used}")
    } else {
        format!("{machine}, last used {used}")
    };
    let mut who = h_flex().flex_1().min_w_0().gap_2().child(
        div()
            .font_weight(FontWeight::MEDIUM)
            .overflow_hidden()
            .text_ellipsis()
            .child(machine.clone()),
    );
    if this_one {
        who = who.child(Tag::secondary().child("This computer"));
    }
    let out = Out::One {
        id: sign_in.id.clone(),
        machine: machine.clone(),
        this_one,
    };
    h_flex()
        .id(SharedString::from(format!("sign-in-{}", sign_in.id)))
        .role(Role::ListItem)
        .test_support()
        .aria_label(SharedString::from(label))
        .py_2()
        .gap_3()
        .border_b_1()
        .border_color(cx.theme().border)
        .child(who)
        .child(muted(format!("Last used {used}"), cx))
        .child(
            button(SharedString::from(format!("sign-out-{}", sign_in.id)))
                .ghost()
                .label("Sign out\u{2026}")
                .accessibility_label(SharedString::from(format!("Sign out {machine}\u{2026}")))
                .on_click(cx.listener(move |_, _, window, cx| {
                    InstanceView::confirm_sign_out(out.clone(), window, cx);
                })),
        )
        .into_any_element()
}

impl InstanceView {
    pub(super) fn load_sign_ins(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(client) = self.client.clone() else {
            return;
        };
        let kept = self
            .app_password_kept()
            .and_then(|k| k.get())
            .as_deref()
            .and_then(KeptAppPassword::read)
            .map(|kept| kept.id);
        cx.spawn_in(window, async move |this, cx| {
            let result = cx
                .background_spawn(async move {
                    let sign_ins = sign_ins::list(&client)?;
                    Ok::<_, ClientError>((sign_ins, users::app_passwords(&client)?))
                })
                .await;
            this.update_in(cx, |this, _, cx| {
                let Screen::Main(main) = &mut this.screen else {
                    return;
                };
                main.kept_app_password = kept;
                match result {
                    Ok((listed, app_passwords)) => {
                        main.sign_ins = Some(listed);
                        main.app_passwords = Some(app_passwords);
                    }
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

    fn confirm_sign_out(out: Out, window: &mut Window, cx: &mut Context<Self>) {
        let app = cx.entity().downgrade();
        let (title, warning) = match &out {
            Out::One {
                machine,
                this_one: true,
                ..
            } => (
                format!("Sign out {machine}?"),
                format!(
                    "{machine} is this computer: the app signs out, and asks for your name and Password again."
                ),
            ),
            Out::One { machine, .. } => (
                format!("Sign out {machine}?"),
                format!("{machine} loses its access at once. Your other computers stay signed in."),
            ),
            Out::Everywhere => (
                "Sign out everywhere?".to_owned(),
                "Every computer you are signed in on loses its access at once, this one too."
                    .to_owned(),
            ),
        };
        window.open_dialog(cx, move |dialog, _, cx| {
            let (app, out) = (app.clone(), out.clone());
            dialog
                .title(SharedString::from(title.clone()))
                .w(px(480.))
                .child(
                    div()
                        .id("sign-out-warning")
                        .test_support()
                        .aria_label(SharedString::from(warning.clone()))
                        .child(muted(warning.clone(), cx)),
                )
                .footer(
                    h_flex()
                        .gap_2()
                        .justify_end()
                        .child(
                            button("cancel-sign-out")
                                .ghost()
                                .label("Cancel")
                                .on_click(|_, window, cx| window.close_dialog(cx)),
                        )
                        .child(
                            button("confirm-sign-out")
                                .danger()
                                .label("Sign out")
                                .on_click(move |_, window, cx| {
                                    window.close_dialog(cx);
                                    app.update(cx, |this, cx| {
                                        this.sign_out_of(out.clone(), window, cx);
                                    })
                                    .ok();
                                }),
                        ),
                )
        });
    }

    fn confirm_revoke(revoking: Revoking, window: &mut Window, cx: &mut Context<Self>) {
        let app = cx.entity().downgrade();
        let name = &revoking.name;
        let title = format!("Revoke {name}?");
        let warning = if revoking.this_drive {
            format!(
                "{name} is the App Password this computer opens the drive with. The drive stops working here; mounting it again makes a new one."
            )
        } else {
            format!("A file manager using {name} is shut out at once.")
        };
        window.open_dialog(cx, move |dialog, _, cx| {
            let (app, revoking) = (app.clone(), revoking.clone());
            dialog
                .title(SharedString::from(title.clone()))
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
                            button("cancel-revoke")
                                .ghost()
                                .label("Cancel")
                                .on_click(|_, window, cx| window.close_dialog(cx)),
                        )
                        .child(button("confirm-revoke").danger().label("Revoke").on_click(
                            move |_, window, cx| {
                                window.close_dialog(cx);
                                app.update(cx, |this, cx| {
                                    this.revoke(revoking.clone(), window, cx);
                                })
                                .ok();
                            },
                        )),
                )
        });
    }

    fn revoke(&mut self, revoking: Revoking, window: &mut Window, cx: &mut Context<Self>) {
        let Some(client) = self.client.clone() else {
            return;
        };
        if let Screen::Main(main) = &mut self.screen {
            main.app_password_problem = None;
        }
        cx.spawn_in(window, async move |this, cx| {
            let id = revoking.id.clone();
            let result = cx
                .background_spawn(async move { users::revoke_app_password(&client, &id) })
                .await;
            this.update_in(cx, |this, window, cx| {
                match result {
                    Ok(()) if revoking.this_drive => {
                        if let Some(kept) = this.app_password_kept() {
                            kept.forget();
                        }
                    }
                    Ok(()) => {}
                    Err(e) => {
                        if let Screen::Main(main) = &mut this.screen {
                            main.app_password_problem =
                                Some(format!("Couldn't revoke {}: {e}", revoking.name));
                        }
                    }
                }
                this.load_sign_ins(window, cx);
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn sign_out_of(&mut self, out: Out, window: &mut Window, cx: &mut Context<Self>) {
        let Some(client) = self.client.clone() else {
            return;
        };
        if let Screen::Main(main) = &mut self.screen {
            main.sign_in_problem = None;
        }
        let this_one = matches!(out, Out::Everywhere | Out::One { this_one: true, .. });
        cx.spawn_in(window, async move |this, cx| {
            let doing = out.clone();
            let result = cx
                .background_spawn(async move {
                    match doing {
                        Out::One { id, .. } => sign_ins::sign_out(&client, &id),
                        Out::Everywhere => sign_ins::sign_out_everywhere(&client),
                    }
                })
                .await;
            this.update_in(cx, |this, window, cx| match result {
                Ok(()) if this_one => this.sign_out(window, cx),
                Ok(()) => this.load_sign_ins(window, cx),
                Err(e) => {
                    if let Screen::Main(main) = &mut this.screen {
                        let what = match &out {
                            Out::One { machine, .. } => machine.as_str(),
                            Out::Everywhere => "everywhere",
                        };
                        main.sign_in_problem = Some(format!("Couldn't sign out {what}: {e}"));
                    }
                    cx.notify();
                }
            })
            .ok();
        })
        .detach();
    }
}
