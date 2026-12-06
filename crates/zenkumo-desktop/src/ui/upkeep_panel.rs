//! Scrub and Repair on the Overview: one at a time, busy with the time it
//! has taken, then what it found or did.

use super::clickable::{Clickable, button};
use std::time::{Duration, Instant};

use gpui_kit::component::progress::Progress;
use gpui_kit::component::spinner::Spinner;
use gpui_kit::component::{ActiveTheme, h_flex, v_flex};
use gpui_kit::{
    AnyElement, Context, IntoElement, ParentElement, Role, SharedString, Styled, TestSupportExt,
    Window, div, prelude::*,
};

use super::accounts_page::elapsed;
use super::notice::{Kind, notice};
use super::{InstanceView, Main, Screen};
use crate::upkeep::{self, Upkeep, how_far};
use zenkumo_instance::UpkeepJob;

/// How often a running job's progress is asked for.
const PROGRESS_EVERY: Duration = Duration::from_secs(2);

/// Scrub or Repair running, and since when.
pub(super) struct Running {
    pub upkeep: Upkeep,
    pub since: Instant,
}

/// The Scrub and Repair buttons, or the one running, and the last result.
pub(super) fn render(main: &Main, cx: &mut Context<InstanceView>) -> AnyElement {
    let mut panel = v_flex().gap_2();
    // A Scrub or Repair the Instance says it is running: this one, or its
    // own weekly Scrub, or one started from another computer.
    let on_instance = main
        .overview
        .as_ref()
        .and_then(|o| o.upkeep.as_ref())
        .filter(|u| matches!(u.job, UpkeepJob::Scrub | UpkeepJob::Repair));
    let doing = main
        .upkeep
        .as_ref()
        .map(|r| r.upkeep)
        .or(on_instance.map(|u| match u.job {
            UpkeepJob::Repair => Upkeep::Repair,
            _ => Upkeep::Scrub,
        }));
    let controls = if let Some(doing) = doing {
        let mut busy = doing.doing().to_owned();
        if let Some(running) = &main.upkeep {
            busy = format!("{busy} for {}", elapsed(running.since));
        }
        let far = on_instance.map(how_far);
        let said = match &far {
            Some((far, _)) => format!("{busy}, {far}"),
            None => busy.clone(),
        };
        let mut busy_row = h_flex()
            .id("upkeep-busy")
            .role(Role::Status)
            .test_support()
            .aria_label(SharedString::from(said))
            .gap_2()
            .text_sm()
            .child(Spinner::new())
            .child(busy);
        if let Some((far, _)) = &far {
            busy_row = busy_row.child(
                div()
                    .text_color(cx.theme().muted_foreground)
                    .child(far.clone()),
            );
        }
        let mut busy = v_flex().gap_2().child(busy_row);
        if let Some((_, percent)) = far {
            busy = busy.child(
                Progress::new("upkeep-progress")
                    .value(percent)
                    .accessibility_label(SharedString::from(format!("{} progress", doing.doing()))),
            );
        }
        busy.child(
            div()
                .text_sm()
                .text_color(cx.theme().muted_foreground)
                .child("It goes on on the Instance if this window closes."),
        )
        .into_any_element()
    } else {
        run_buttons(main.unreachable.is_some(), cx)
    };
    panel = panel.child(controls);
    if let Some(left) = main
        .overview
        .as_ref()
        .map(|o| o.garbage_left)
        .filter(|&n| n > 0)
    {
        panel = panel.child(freeing_space_row(left, cx));
    }
    if let Some(done) = &main.upkeep_done {
        panel = panel.child(notice("upkeep-done", Kind::Done, done.clone(), cx));
    }
    if let Some(problem) = &main.upkeep_problem {
        panel = panel.child(notice("upkeep-problem", Kind::Problem, problem.clone(), cx));
    }
    panel.into_any_element()
}

/// The Run Scrub and Run Repair buttons.
fn run_buttons(offline: bool, cx: &mut Context<InstanceView>) -> AnyElement {
    h_flex()
        .gap_2()
        .child(
            button("run-scrub")
                .outline()
                .label("Run Scrub")
                .tooltip("Check every Replica is still there and intact")
                .off_when(offline)
                .on_click(cx.listener(|this, _, window, cx| {
                    this.run_upkeep(Upkeep::Scrub, window, cx);
                })),
        )
        .child(
            button("run-repair")
                .outline()
                .label("Run Repair")
                .tooltip("Bring every file to the Replication Factor")
                .off_when(offline)
                .on_click(cx.listener(|this, _, window, cx| {
                    this.run_upkeep(Upkeep::Repair, window, cx);
                })),
        )
        .into_any_element()
}

/// Says the Instance is deleting `left` blobs of Garbage.
fn freeing_space_row(left: u64, cx: &mut Context<InstanceView>) -> AnyElement {
    let said = freeing_space(left);
    h_flex()
        .id("freeing-space")
        .role(Role::Status)
        .test_support()
        .aria_label(SharedString::from(said.clone()))
        .gap_2()
        .text_sm()
        .text_color(cx.theme().muted_foreground)
        .child(Spinner::new())
        .child(said)
        .into_any_element()
}

/// What the Instance is doing about its Garbage, in words.
fn freeing_space(left: u64) -> String {
    format!(
        "Freeing space: {left} blob{} left",
        if left == 1 { "" } else { "s" }
    )
}

impl InstanceView {
    /// Asks the Instance, every few seconds, what upkeep it is running and
    /// how far it has got, for the progress bars, and how much Garbage it
    /// has left; until it runs none, has none left, and none started here
    /// is still waiting on it.
    pub(super) fn watch_upkeep(&mut self, cx: &mut Context<Self>) {
        let (Screen::Main(main), Some(client)) = (&mut self.screen, self.client.clone()) else {
            return;
        };
        if main.watching_upkeep {
            return;
        }
        main.watching_upkeep = true;
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(PROGRESS_EVERY).await;
                let asked = client.clone();
                let status = cx.background_spawn(async move { asked.status() }).await;
                let more = this.update(cx, |this, cx| {
                    let Screen::Main(main) = &mut this.screen else {
                        return false;
                    };
                    let running = match status {
                        Ok(status) => {
                            let running = status.upkeep.is_some() || status.garbage_left > 0;
                            if let Some(overview) = &mut main.overview {
                                overview.upkeep = status.upkeep;
                                overview.garbage_left = status.garbage_left;
                            }
                            cx.notify();
                            running
                        }
                        // Unreachable or locked: the Overview's own poll says so.
                        Err(_) => false,
                    };
                    let more = running || main.upkeep.is_some() || !main.removing.is_empty();
                    main.watching_upkeep = more;
                    more
                });
                if !matches!(more, Ok(true)) {
                    return;
                }
            }
        })
        .detach();
    }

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
        self.watch_upkeep(cx);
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
