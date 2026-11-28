//! The toolbar's "Open in Finder / Explorer / Files": mounts the Virtual
//! Drive with the OS's own WebDAV client and opens it, then says where it
//! is mounted, with Open and Unmount.

use std::time::Duration;

use gpui_kit::assets::IconName;
use gpui_kit::component::alert::Alert;
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::{Disableable, h_flex};
use gpui_kit::{
    AnyElement, ClipboardItem, Context, IntoElement, ParentElement, Role, SharedString, Styled,
    TestSupportExt, Window, div, prelude::*,
};

use super::{Main, Screen, ZenkumoApp, muted};
use crate::mount::{self, Mounted, Os};

/// How long the Device Token stays on the clipboard for Finder to be
/// given it.
pub(super) const TOKEN_ON_CLIPBOARD: Duration = Duration::from_secs(60);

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
            if mounting && os.asks_for_the_token() {
                bar = bar.child(muted(
                    "Device Token copied: paste it as the password when Finder asks",
                    cx,
                ));
            }
            bar.child(
                Button::new("open-drive")
                    .outline()
                    .icon(IconName::Folder)
                    .label(open_label(os))
                    .loading(mounting)
                    .disabled(mounting || main.unreachable.is_some())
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
                    Button::new("open-mounted")
                        .ghost()
                        .icon(IconName::ExternalLink)
                        .label("Open")
                        .disabled(unmounting)
                        .on_click(cx.listener(|this, _, _, _| this.open_mounted())),
                )
                .child(
                    Button::new("unmount")
                        .outline()
                        .label("Unmount")
                        .loading(unmounting)
                        .disabled(unmounting)
                        .on_click(
                            cx.listener(|this, _, window, cx| this.unmount_drive(window, cx)),
                        ),
                )
                .into_any_element()
        }
    }
}

/// Why the last mount or unmount failed, above the page.
pub(super) fn problem(main: &Main) -> Option<AnyElement> {
    let problem = main.drive_problem.as_ref()?;
    Some(
        div()
            .id("drive-problem")
            .role(Role::Alert)
            .test_support()
            .aria_label(SharedString::from(problem.clone()))
            .mb_4()
            .child(Alert::error("drive-problem-alert", problem.clone()))
            .into_any_element(),
    )
}

impl ZenkumoApp {
    fn mount_drive(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (Some(instance), Some(token)) = (self.instance.clone(), self.remembered.tokens.get())
        else {
            return;
        };
        let Screen::Main(main) = &mut self.screen else {
            return;
        };
        if !matches!(main.drive, DriveState::Unmounted) {
            return;
        }
        main.drive = DriveState::Mounting;
        main.drive_problem = None;
        let os = self.os;
        if os.asks_for_the_token() {
            self.token_on_clipboard(token.clone(), cx);
        }
        cx.notify();
        let run = self.runner.clone();
        cx.spawn_in(window, async move |this, cx| {
            let result = cx
                .background_spawn(async move { mount::mount(os, &instance.url, &token, &run) })
                .await;
            this.update(cx, |this, cx| {
                if let Screen::Main(main) = &mut this.screen {
                    match result {
                        Ok(m) => main.drive = DriveState::Mounted(m),
                        Err(e) => {
                            main.drive = DriveState::Unmounted;
                            main.drive_problem =
                                Some(format!("Couldn't open the Virtual Drive: {e}"));
                        }
                    }
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// Puts the Device Token on the clipboard, and takes it off again after
    /// a minute if it is still there.
    fn token_on_clipboard(&self, token: String, cx: &mut Context<Self>) {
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
                        Ok(_) => main.drive = DriveState::Unmounted,
                        Err(e) => {
                            main.drive = DriveState::Mounted(m);
                            main.drive_problem =
                                Some(format!("Couldn't unmount the Virtual Drive: {e}"));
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
    /// signing out, since the drive was mounted with this Device's token.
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
