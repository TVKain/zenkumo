//! The window's Instances (#201): a view of each remembered Instance,
//! one shown at a time, the switcher between them in the sidebar, and
//! closing the window while any of them transfers.

use std::rc::Rc;
use std::time::Duration;

use gpui_kit::assets::IconName;
use gpui_kit::component::button::ButtonVariants;
use gpui_kit::component::{ActiveTheme, Selectable, Sizable, WindowExt, h_flex, v_flex};
use gpui_kit::{
    AnyElement, AppContext, Context, Entity, IntoElement, ParentElement, Render, SharedString,
    Styled, Subscription, TestSupportExt, WeakEntity, Window, div, prelude::*, px,
};

use super::clickable::button;
use super::transfers_panel::{CLOSE_WAITS, REFRESH};
use super::{InstanceView, ViewConfig, bind_page_keys, muted};
use crate::mount::{Os, Runner};
use crate::remember::{KeptInstance, Remembered};

/// The window: the view of each Instance this computer is signed in to,
/// and which one shows.
pub struct ZenkumoApp {
    remembered: Rc<Remembered>,
    views: Vec<Entity<InstanceView>>,
    active: usize,
    config: ViewConfig,
    /// Set once the window is to close when the transfers have stopped.
    closing: bool,
    /// Redraws the window when a view not on screen changes: the switcher
    /// and the transfers panel show them all.
    observing: Vec<Subscription>,
}

impl ZenkumoApp {
    /// Signs in to every remembered Instance with its remembered Sign-in,
    /// showing the one last on screen; with none, asks for one.
    pub fn new(
        remembered: impl Into<Rc<Remembered>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let remembered = remembered.into();
        bind_page_keys(cx);
        crate::theme::start(remembered.settings.theme(), window, cx);
        let this = cx.entity().downgrade();
        window.on_window_should_close(cx, move |window, cx| {
            this.update(cx, |this, cx| this.should_close(window, cx))
                .unwrap_or(true)
        });
        // After the builder's tweaks below, which the views take.
        cx.defer_in(window, Self::open_kept);
        ZenkumoApp {
            remembered,
            views: Vec::new(),
            active: 0,
            config: ViewConfig::default(),
            closing: false,
            observing: Vec::new(),
        }
    }

    /// Looks at each Instance every `every`, not every 30 seconds.
    #[must_use]
    pub fn polling_every(mut self, every: Duration) -> Self {
        self.config.poll_every = every;
        self
    }

    /// Mounts each Virtual Drive as on `os`, running its commands with
    /// `runner`, and takes the App Password off the clipboard after
    /// `token_clears_after` there.
    #[must_use]
    pub fn mounting_with(mut self, os: Os, runner: Runner, token_clears_after: Duration) -> Self {
        self.config.os = os;
        self.config.runner = runner;
        self.config.token_on_clipboard_for = token_clears_after;
        self
    }

    fn open_kept(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let kept = self.remembered.settings.instances();
        let shown = self.remembered.settings.shown();
        if kept.is_empty() {
            self.add_view(None, window, cx);
        } else {
            self.active = shown
                .and_then(|id| kept.iter().position(|k| k.id == id))
                .unwrap_or(0);
            for k in kept {
                self.add_view(Some(k), window, cx);
            }
        }
        self.focus_active(window, cx);
        cx.notify();
    }

    fn add_view(
        &mut self,
        kept: Option<KeptInstance>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> usize {
        let (remembered, shell, config) = (
            self.remembered.clone(),
            cx.entity().downgrade(),
            self.config.clone(),
        );
        let view = cx.new(|cx| InstanceView::new(remembered, kept, shell, &config, window, cx));
        self.observing
            .push(cx.observe(&view, |_, _, cx| cx.notify()));
        self.views.push(view);
        self.views.len() - 1
    }

    fn focus_active(&self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(view) = self.views.get(self.active) {
            let focus = view.read(cx).focus.clone();
            focus.focus(window, cx);
        }
    }

    /// The view of each Instance, in the order the switcher lists them.
    pub(super) fn views(&self) -> &[Entity<InstanceView>] {
        &self.views
    }

    /// Shows the Instance at `index` in the list.
    pub(super) fn switch_to(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(view) = self.views.get(index) else {
            return;
        };
        self.active = index;
        if let Some(id) = view.read(cx).kept() {
            // Losing it only means another shows at the next launch.
            let _ = self.remembered.settings.show(id);
        }
        self.focus_active(window, cx);
        cx.notify();
    }

    /// Shows the remembered Instance `id`: from the tray.
    pub fn show_instance(&mut self, id: u64, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(index) = self
            .views
            .iter()
            .position(|v| v.read(cx).kept() == Some(id))
        {
            self.switch_to(index, window, cx);
        }
    }

    /// Asks for another Instance to sign in to, keeping the others.
    pub(super) fn add_instance(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // One sign-in form for a new Instance is enough.
        let unsaved = self.views.iter().position(|v| v.read(cx).kept().is_none());
        let index = unsaved.unwrap_or_else(|| self.add_view(None, window, cx));
        self.switch_to(index, window, cx);
    }

    /// Drops the new Instance's sign-in form at `index`, back to the
    /// others.
    pub(super) fn cancel_adding(
        &mut self,
        index: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.views.len() < 2 || self.views.get(index).is_none() {
            return;
        }
        self.remove(index);
        self.switch_to(self.active.min(self.views.len() - 1), window, cx);
    }

    fn remove(&mut self, index: usize) {
        self.views.remove(index);
        drop(self.observing.remove(index));
        if self.active > index || self.active >= self.views.len() {
            self.active = self.active.saturating_sub(1);
        }
    }

    /// `view` has signed in to Instance `id` as `user` at `url`: an older
    /// view of the same User on the same Instance ends, so each is listed
    /// once, and, when the user signed in just now (`typed`), it shows.
    ///
    /// Called from within `view`, which is not read here.
    pub(super) fn signed_in(
        &mut self,
        view: &Entity<InstanceView>,
        typed: bool,
        id: Option<u64>,
        user: &str,
        url: &str,
        cx: &mut Context<Self>,
    ) {
        let same = |v: &InstanceView| {
            v.kept().is_some()
                && v.kept() != id
                && v.user.eq_ignore_ascii_case(user)
                && v.instance
                    .as_ref()
                    .is_some_and(|i| i.url.trim_end_matches('/') == url.trim_end_matches('/'))
        };
        let older: Vec<usize> = self
            .views
            .iter()
            .enumerate()
            .filter(|(_, v)| v.entity_id() != view.entity_id() && same(v.read(cx)))
            .map(|(i, _)| i)
            .collect();
        for index in older.into_iter().rev() {
            self.views[index].update(cx, InstanceView::end);
            self.remove(index);
        }
        let index = self
            .views
            .iter()
            .position(|v| v.entity_id() == view.entity_id());
        match index {
            Some(index) if typed => self.active = index,
            // Ending an older view may have moved the one shown.
            _ => {
                self.active = self.active.min(self.views.len().saturating_sub(1));
                cx.notify();
                return;
            }
        }
        if let Some(id) = id {
            // Losing it only means another shows at the next launch.
            let _ = self.remembered.settings.show(id);
        }
        cx.notify();
    }

    /// `view` has signed out: it goes from the list, and another shows,
    /// or the sign-in form when none is left.
    ///
    /// Called from within `view`, which is not read here.
    pub(super) fn removed(
        &mut self,
        view: &Entity<InstanceView>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(index) = self
            .views
            .iter()
            .position(|v| v.entity_id() == view.entity_id())
        {
            self.remove(index);
        }
        if self.views.is_empty() {
            self.active = self.add_view(None, window, cx);
        }
        let active = self.active;
        // The view still being updated can't be read until it is done.
        cx.defer_in(window, move |this, window, cx| {
            this.switch_to(active, window, cx);
        });
        cx.notify();
    }

    /// How many transfers are running, in every Instance.
    fn running(&self, cx: &Context<Self>) -> usize {
        self.views
            .iter()
            .map(|v| v.read(cx).transfers.list.running())
            .sum()
    }

    /// Whether the window may close now: with transfers running, it asks
    /// first.
    fn should_close(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let running = self.running(cx);
        if running == 0 {
            return true;
        }
        if self.closing {
            return false;
        }
        let app = cx.entity().downgrade();
        let warning = format!(
            "{running} transfer{} still running. Closing the window cancels {}, and a cancelled download leaves nothing behind.",
            if running == 1 { " is" } else { "s are" },
            if running == 1 { "it" } else { "them" },
        );
        window.open_dialog(cx, move |dialog, _, cx| {
            let app = app.clone();
            dialog
                .title("Close Zenkumo?")
                .w(px(480.))
                .child(
                    div()
                        .id("close-warning")
                        .test_support()
                        .aria_label(SharedString::from(warning.clone()))
                        .child(muted(warning.clone(), cx)),
                )
                .footer(
                    h_flex()
                        .gap_2()
                        .justify_end()
                        .child(
                            button("keep-open")
                                .ghost()
                                .label("Keep transferring")
                                .on_click(|_, window, cx| window.close_dialog(cx)),
                        )
                        .child(
                            button("cancel-and-close")
                                .danger()
                                .label("Cancel transfers and close")
                                .on_click(move |_, window, cx| {
                                    window.close_dialog(cx);
                                    app.update(cx, |this, cx| this.cancel_and_close(window, cx))
                                        .ok();
                                }),
                        ),
                )
        });
        false
    }

    /// Cancels every transfer, then closes the window once they have
    /// stopped, or after a few seconds regardless.
    fn cancel_and_close(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        for view in &self.views {
            view.read(cx).transfers.list.cancel_all();
        }
        if self.running(cx) == 0 {
            window.remove_window();
            return;
        }
        self.closing = true;
        cx.spawn_in(window, async move |this, cx| {
            for _ in 0..CLOSE_WAITS {
                cx.background_executor().timer(REFRESH).await;
                let running = this.update(cx, |this, cx| this.running(cx)).unwrap_or(0);
                if running == 0 {
                    break;
                }
            }
            this.update_in(cx, |_, window, _| window.remove_window())
                .ok();
        })
        .detach();
    }
}

impl Render for ZenkumoApp {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .size_full()
            .bg(cx.theme().background)
            .text_color(cx.theme().foreground)
            .children(self.views.get(self.active).cloned())
    }
}

/// Each of the window's Instances, by its place in the list, with how it
/// is named; `me`'s from `me` itself, which is being drawn.
fn listed(
    me: &InstanceView,
    cx: &Context<InstanceView>,
) -> Option<(WeakEntity<ZenkumoApp>, usize, Vec<String>)> {
    let shell = me.shell.upgrade()?;
    let shell_ref = shell.read(cx);
    let labels = shell_ref
        .views
        .iter()
        .map(|v| {
            if v.entity_id() == cx.entity_id() {
                me.label()
            } else {
                v.read(cx).label()
            }
        })
        .collect();
    Some((me.shell.clone(), shell_ref.active, labels))
}

/// The sidebar's foot: each Instance, *user @ host*, to switch to, and
/// Add an Instance.
pub(super) fn switcher(me: &InstanceView, cx: &mut Context<InstanceView>) -> AnyElement {
    let Some((shell, active, labels)) = listed(me, cx) else {
        return div().into_any_element();
    };
    let mut list = v_flex()
        .id("instances")
        .aria_label("Instances")
        .w_full()
        .gap_1();
    for (index, label) in labels.into_iter().enumerate() {
        let shell = shell.clone();
        list = list.child(
            button(SharedString::from(format!("instance-{index}")))
                .ghost()
                .small()
                .w_full()
                .icon(IconName::HardDrive)
                .label(label)
                .selected(index == active)
                .on_click(move |_, window, cx| {
                    shell
                        .update(cx, |shell, cx| shell.switch_to(index, window, cx))
                        .ok();
                }),
        );
    }
    list.child(
        button("add-instance")
            .ghost()
            .small()
            .w_full()
            .icon(IconName::Plus)
            .label("Add an Instance")
            .on_click(move |_, window, cx| {
                shell
                    .update(cx, |shell, cx| shell.add_instance(window, cx))
                    .ok();
            }),
    )
    .into_any_element()
}

/// On the sign-in form, while other Instances are signed in to: the way
/// back to them.
pub(super) fn others_on_sign_in(
    me: &InstanceView,
    cx: &mut Context<InstanceView>,
) -> Option<AnyElement> {
    let (shell, _, labels) = listed(me, cx)?;
    if labels.len() < 2 {
        return None;
    }
    let mine = shell
        .upgrade()?
        .read(cx)
        .views
        .iter()
        .position(|v| v.entity_id() == cx.entity_id())?;
    let mut others = h_flex()
        .gap_2()
        .flex_wrap()
        .child(muted("Or go back to", cx));
    for (index, label) in labels.into_iter().enumerate().filter(|(i, _)| *i != mine) {
        let shell = shell.clone();
        others = others.child(
            button(SharedString::from(format!("back-to-instance-{index}")))
                .outline()
                .small()
                .label(label)
                .on_click(move |_, window, cx| {
                    shell
                        .update(cx, |shell, cx| {
                            if me_unsaved(shell, mine, cx) {
                                shell.cancel_adding(mine, window, cx);
                                // The list closed up behind the one dropped.
                                let to = if index > mine { index - 1 } else { index };
                                shell.switch_to(to, window, cx);
                            } else {
                                shell.switch_to(index, window, cx);
                            }
                        })
                        .ok();
                }),
        );
    }
    Some(others.into_any_element())
}

/// Whether the view at `index` is a new Instance not yet signed in to.
fn me_unsaved(shell: &ZenkumoApp, index: usize, cx: &Context<ZenkumoApp>) -> bool {
    shell
        .views
        .get(index)
        .is_some_and(|v| v.read(cx).kept().is_none())
}
