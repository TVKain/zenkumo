//! Scrub and Repair on the Overview: one at a time, busy with the time it
//! has taken, then what it found or did.

use std::time::{Duration, Instant};

use gpui_kit::component::alert::Alert;
use gpui_kit::component::button::Button;
use gpui_kit::component::spinner::Spinner;
use gpui_kit::component::{ActiveTheme, Disableable, h_flex, v_flex};
use gpui_kit::{
    AnyElement, Context, IntoElement, ParentElement, Role, SharedString, Styled, TestSupportExt,
    Window, div, prelude::*,
};

use super::accounts_page::elapsed;
use super::{Main, Screen, ZenkumoApp};
use crate::upkeep::{self, Upkeep};

/// Scrub or Repair running, and since when.
pub(super) struct Running {
    pub upkeep: Upkeep,
    pub since: Instant,
}

/// The Scrub and Repair buttons, or the one running, and the last result.
pub(super) fn render(main: &Main, cx: &mut Context<ZenkumoApp>) -> AnyElement {
    let mut panel = v_flex().gap_2();
    let controls = if let Some(running) = &main.upkeep {
        let busy = format!("{} for {}", running.upkeep.doing(), elapsed(running.since));
        h_flex()
            .id("upkeep-busy")
            .role(Role::Status)
            .test_support()
            .aria_label(SharedString::from(busy.clone()))
            .gap_2()
            .text_sm()
            .child(Spinner::new())
            .child(busy)
            .child(
                div()
                    .text_color(cx.theme().muted_foreground)
                    .child("It goes on on the Instance if this window closes."),
            )
            .into_any_element()
    } else {
        let offline = main.unreachable.is_some();
        h_flex()
            .gap_2()
            .child(
                Button::new("run-scrub")
                    .outline()
                    .label("Run Scrub")
                    .tooltip("Check every Replica is still there and intact")
                    .disabled(offline)
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.run_upkeep(Upkeep::Scrub, window, cx);
                    })),
            )
            .child(
                Button::new("run-repair")
                    .outline()
                    .label("Run Repair")
                    .tooltip("Bring every file to the Replication Factor")
                    .disabled(offline)
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.run_upkeep(Upkeep::Repair, window, cx);
                    })),
            )
            .into_any_element()
    };
    panel = panel.child(controls);
    if let Some(done) = &main.upkeep_done {
        panel = panel.child(
            div()
                .id("upkeep-done")
                .role(Role::Status)
                .test_support()
                .aria_label(SharedString::from(done.clone()))
                .child(Alert::success("upkeep-done-alert", done.clone())),
        );
    }
    if let Some(problem) = &main.upkeep_problem {
        panel = panel.child(
            div()
                .id("upkeep-problem")
                .role(Role::Alert)
                .test_support()
                .aria_label(SharedString::from(problem.clone()))
                .child(Alert::error("upkeep-problem-alert", problem.clone())),
        );
    }
    panel.into_any_element()
}

impl ZenkumoApp {
    fn run_upkeep(&mut self, which: Upkeep, window: &mut Window, cx: &mut Context<Self>) {
        let (Screen::Main(main), Some(client)) = (&mut self.screen, self.client.clone()) else {
            return;
        };
        if main.upkeep.is_some() {
            return;
        }
        main.upkeep = Some(Running {
            upkeep: which,
            since: Instant::now(),
        });
        main.upkeep_done = None;
        main.upkeep_problem = None;
        cx.notify();
        // Moves the elapsed time on while it runs.
        cx.spawn_in(window, async move |this, cx| {
            loop {
                cx.background_executor().timer(Duration::from_secs(1)).await;
                let still = this.update(cx, |this, cx| {
                    cx.notify();
                    matches!(&this.screen, Screen::Main(main) if main.upkeep.is_some())
                });
                if !matches!(still, Ok(true)) {
                    return;
                }
            }
        })
        .detach();
        cx.spawn_in(window, async move |this, cx| {
            let result = cx
                .background_spawn(async move { upkeep::run(&client, which) })
                .await;
            this.update_in(cx, |this, window, cx| {
                if let Screen::Main(main) = &mut this.screen {
                    main.upkeep = None;
                    match result {
                        Ok(said) => main.upkeep_done = Some(said),
                        Err(e) => main.upkeep_problem = Some(e.to_string()),
                    }
                }
                this.load_overview(window, cx);
            })
            .ok();
        })
        .detach();
    }
}
