//! The toolbar's "Open in Finder / Explorer / Files": mounts the Virtual
//! Drive with the OS's own WebDAV client and opens it, then says where it
//! is mounted, with Open and Unmount.

use super::clickable::{Busy, Clickable, button};
use std::time::Duration;

use gpui_kit::assets::IconName;
use gpui_kit::component::button::ButtonVariants;
use gpui_kit::component::{ActiveTheme, h_flex, v_flex};
use gpui_kit::{
    AnyElement, ClipboardItem, Context, IntoElement, ParentElement, Role, SharedString, Styled,
    TestSupportExt, Window, div, prelude::*,
};

use super::notice::{Kind, notice, titled};
use super::{Main, Screen, ZenkumoApp, muted};
use crate::app_password;
use crate::mount::{self, ALLOW_BASIC_AUTH, DavLogin, MountError, Mounted, Os};
use crate::remember::KeptAppPassword;

/// How long the App Password stays on the clipboard for Finder to be
/// given it.
pub(super) const TOKEN_ON_CLIPBOARD: Duration = Duration::from_secs(60);

/// Why the last mount or unmount failed.
pub(super) enum DriveProblem {
    Said(String),
    /// Windows won't give a plain-HTTP Instance the App Password.
    PlainHttpOnWindows,
}

/// The mounted Virtual Drive, kept app-wide: it stays mounted when the
/// window closes to the tray, a window opened later shows it, and the
/// tray's "Open the drive" opens it.
#[derive(Default)]
pub struct KeptDrive(Option<Mounted>);

impl gpui_kit::Global for KeptDrive {}

/// The Virtual Drive this app mounted, if it is mounted.
#[must_use]
pub fn kept_drive(cx: &gpui_kit::App) -> Option<Mounted> {
    cx.try_global::<KeptDrive>().and_then(|k| k.0.clone())
}

pub(super) fn keep_drive(mounted: Option<Mounted>, cx: &mut gpui_kit::App) {
    cx.set_global(KeptDrive(mounted));
}

/// Whether the Virtual Drive is mounted on this computer.
#[derive(Default)]
pub(super) enum DriveState {
    #[default]
    Unmounted,
    Mounting,
    Mounted(Mounted),
    Unmounting(Mounted),
}

fn open_label(os: Os) -> &'static str {
    match os {
        Os::Windows => "Open in Explorer",
        Os::MacOs => "Open in Finder",
        Os::Linux => "Open in Files",
    }
}

/// The toolbar's part: Open in …, or where it is mounted with Open and
/// Unmount.
pub(super) fn toolbar(main: &Main, os: Os, cx: &mut Context<ZenkumoApp>) -> AnyElement {
    match &main.drive {
        DriveState::Unmounted | DriveState::Mounting => {
            let mounting = matches!(main.drive, DriveState::Mounting);
            let mut bar = h_flex().gap_2();
            if mounting && os.asks_for_the_app_password() {
                bar = bar.child(muted(
                    "App Password copied: paste it as the password when Finder asks",
                    cx,
                ));
            }
            bar.child(
                button("open-drive")
                    .outline()
                    .icon(IconName::Folder)
                    .label(open_label(os))
                    .busy_when(mounting)
                    .off_when(mounting || main.unreachable.is_some())
                    .on_click(cx.listener(|this, _, window, cx| this.mount_drive(window, cx))),
            )
            .into_any_element()
        }
        DriveState::Mounted(m) | DriveState::Unmounting(m) => {
            let unmounting = matches!(main.drive, DriveState::Unmounting(_));
            let said = format!("Mounted at {}", m.at);
            h_flex()
                .gap_2()
                .child(
                    div()
                        .id("drive-mounted")
                        .role(Role::Status)
                        .test_support()
                        .aria_label(SharedString::from(said.clone()))
                        .text_sm()
                        .max_w_48()
                        .truncate()
                        .child(said),
                )
                .child(
                    button("open-mounted")
                        .ghost()
                        .icon(IconName::ExternalLink)
                        .label("Open")
                        .off_when(unmounting)
                        .on_click(cx.listener(|this, _, _, _| this.open_mounted())),
                )
                .child(
                    button("unmount")
                        .outline()
                        .label("Unmount")
                        .busy_when(unmounting)
                        .off_when(unmounting)
                        .on_click(
                            cx.listener(|this, _, window, cx| this.unmount_drive(window, cx)),
                        ),
                )
                .into_any_element()
        }
    }
}

/// Why the last mount or unmount failed, above the page.
pub(super) fn problem(main: &Main, cx: &mut Context<ZenkumoApp>) -> Option<AnyElement> {
    let shown = match main.drive_problem.as_ref()? {
        DriveProblem::Said(why) => notice("drive-problem", Kind::Problem, why.clone(), cx),
        DriveProblem::PlainHttpOnWindows => v_flex()
            .gap_2()
            .child(titled(
                "drive-problem",
                Kind::Problem,
                Some("Windows won't open a plain-HTTP drive".into()),
                "It sends the App Password only over HTTPS. Put HTTPS in front of the \
                 Instance, or, on a network you trust, run this in PowerShell as \
                 administrator, then try again:",
                cx,
            ))
            .child(
                h_flex()
                    .gap_2()
                    .items_start()
                    .child(
                        div()
                            .id("basic-auth-fix")
                            .test_support()
                            .aria_label(ALLOW_BASIC_AUTH)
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
                            .child(ALLOW_BASIC_AUTH),
                    )
                    .child(
                        button("copy-basic-auth-fix")
                            .outline()
                            .icon(IconName::Copy)
                            .label("Copy command")
                            .on_click(cx.listener(|_, _, _, cx| {
                                cx.write_to_clipboard(ClipboardItem::new_string(
                                    ALLOW_BASIC_AUTH.to_owned(),
                                ));
                            })),
                    ),
            )
            .into_any_element(),
    };
    Some(div().mb_4().child(shown).into_any_element())
}

impl ZenkumoApp {
    fn mount_drive(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (Some(instance), Some(client)) = (self.instance.clone(), self.client.clone()) else {
            return;
        };
        let kept = self
            .remembered
            .app_password
            .get()
            .as_deref()
            .and_then(KeptAppPassword::read);
        let Screen::Main(main) = &mut self.screen else {
            return;
        };
        if !matches!(main.drive, DriveState::Unmounted) {
            return;
        }
        main.drive = DriveState::Mounting;
        main.drive_problem = None;
        let os = self.os;
        cx.notify();
        let run = self.runner.clone();
        cx.spawn_in(window, async move |this, cx| {
            let login = cx
                .background_spawn(async move { app_password::for_the_file_manager(&client, kept) })
                .await;
            let login = match login {
                Ok(login) => login,
                Err(e) => {
                    this.update(cx, |this, cx| {
                        if let Screen::Main(main) = &mut this.screen {
                            main.drive = DriveState::Unmounted;
                            main.drive_problem = Some(DriveProblem::Said(format!(
                                "Couldn't make an App Password for the file manager: {e}"
                            )));
                        }
                        cx.notify();
                    })
                    .ok();
                    return;
                }
            };
            this.update(cx, |this, cx| {
                if login.made {
                    // If it cannot be kept, the next mount makes another.
                    let _ = this
                        .remembered
                        .app_password
                        .set(&login.app_password.written());
                }
                if os.asks_for_the_app_password() {
                    this.app_password_on_clipboard(login.app_password.secret.clone(), cx);
                }
            })
            .ok();
            let result = cx
                .background_spawn(async move {
                    let dav = DavLogin {
                        user: &login.user,
                        app_password: &login.app_password.secret,
                    };
                    mount::mount(os, &instance.url, &dav, &run)
                })
                .await;
            this.update(cx, |this, cx| {
                if let Screen::Main(main) = &mut this.screen {
                    match result {
                        Ok(m) => {
                            keep_drive(Some(m.clone()), cx);
                            main.drive = DriveState::Mounted(m);
                        }
                        Err(e) => {
                            main.drive = DriveState::Unmounted;
                            main.drive_problem = Some(match e {
                                MountError::PlainHttpOnWindows => DriveProblem::PlainHttpOnWindows,
                                MountError::Failed(e) => DriveProblem::Said(format!(
                                    "Couldn't open the Virtual Drive: {e}"
                                )),
                            });
                        }
                    }
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// Puts the App Password on the clipboard, and takes it off again after
    /// a minute if it is still there.
    fn app_password_on_clipboard(&self, token: String, cx: &mut Context<Self>) {
        cx.write_to_clipboard(ClipboardItem::new_string(token.clone()));
        let after = self.token_on_clipboard_for;
        cx.spawn(async move |_, cx| {
            cx.background_executor().timer(after).await;
            cx.update(|cx| {
                let still = cx.read_from_clipboard().and_then(|c| c.text());
                if still.as_deref() == Some(token.as_str()) {
                    cx.write_to_clipboard(ClipboardItem::new_string(String::new()));
                }
            });
        })
        .detach();
    }

    fn open_mounted(&self) {
        if let Screen::Main(main) = &self.screen
            && let DriveState::Mounted(m) = &main.drive
        {
            let (run, open) = (self.runner.clone(), m.open.clone());
            std::thread::spawn(move || {
                let _ = run(&open);
            });
        }
    }

    fn unmount_drive(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Screen::Main(main) = &mut self.screen else {
            return;
        };
        let DriveState::Mounted(m) = std::mem::take(&mut main.drive) else {
            return;
        };
        main.drive = DriveState::Unmounting(m.clone());
        main.drive_problem = None;
        cx.notify();
        let run = self.runner.clone();
        cx.spawn_in(window, async move |this, cx| {
            let unmount = m.unmount.clone();
            let result = cx.background_spawn(async move { run(&unmount) }).await;
            this.update(cx, |this, cx| {
                if let Screen::Main(main) = &mut this.screen {
                    match result {
                        Ok(_) => {
                            keep_drive(None, cx);
                            main.drive = DriveState::Unmounted;
                        }
                        Err(e) => {
                            main.drive = DriveState::Mounted(m);
                            main.drive_problem = Some(DriveProblem::Said(format!(
                                "Couldn't unmount the Virtual Drive: {e}"
                            )));
                        }
                    }
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// Unmounts the Virtual Drive, if it is mounted, without waiting: on
    /// signing out, since the drive was mounted with this computer's Sign-in.
    pub(super) fn unmount_on_sign_out(&self) {
        if let Screen::Main(main) = &self.screen
            && let DriveState::Mounted(m) = &main.drive
        {
            let (run, unmount) = (self.runner.clone(), m.unmount.clone());
            std::thread::spawn(move || {
                let _ = run(&unmount);
            });
        }
    }
}
