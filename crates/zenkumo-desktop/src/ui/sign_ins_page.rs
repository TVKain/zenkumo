//! The Sign-ins page: the machines this User is signed in on, each signed
//! out alone, or all at once.

use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::tag::Tag;
use gpui_kit::component::{ActiveTheme, WindowExt, h_flex, v_flex};
use gpui_kit::{
    AnyElement, Context, FontWeight, IntoElement, ParentElement, Role, SharedString, Styled,
    TestSupportExt, Window, div, prelude::*, px,
};
use zenkumo_instance::{ClientError, SignIn};

use super::notice::{Kind, notice};
use super::{Main, Screen, ZenkumoApp, muted, unreachable};
use crate::sign_ins;
use crate::words::ago;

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
                "The computers you are signed in on. Signing one out ends its access at once; it comes back by signing in with your name and Password.",
                cx,
            )))
            .child(
                Button::new("sign-out-everywhere")
                    .outline()
                    .label("Sign out everywhere\u{2026}")
                    .on_click(cx.listener(|_, _, window, cx| {
                        ZenkumoApp::confirm_sign_out(Out::Everywhere, window, cx);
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
    page.child(table).into_any_element()
}

fn row(sign_in: &SignIn, this_one: bool, cx: &mut Context<ZenkumoApp>) -> AnyElement {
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
            Button::new(SharedString::from(format!("sign-out-{}", sign_in.id)))
                .ghost()
                .label("Sign out\u{2026}")
                .accessibility_label(SharedString::from(format!("Sign out {machine}\u{2026}")))
                .on_click(cx.listener(move |_, _, window, cx| {
                    ZenkumoApp::confirm_sign_out(out.clone(), window, cx);
                })),
        )
        .into_any_element()
}

impl ZenkumoApp {
    pub(super) fn load_sign_ins(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(client) = self.client.clone() else {
            return;
        };
        cx.spawn_in(window, async move |this, cx| {
            let result = cx
                .background_spawn(async move { sign_ins::list(&client) })
                .await;
            this.update_in(cx, |this, _, cx| {
                let Screen::Main(main) = &mut this.screen else {
                    return;
                };
                match result {
                    Ok(listed) => main.sign_ins = Some(listed),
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
                            Button::new("cancel-sign-out")
                                .ghost()
                                .label("Cancel")
                                .on_click(|_, window, cx| window.close_dialog(cx)),
                        )
                        .child(
                            Button::new("confirm-sign-out")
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
