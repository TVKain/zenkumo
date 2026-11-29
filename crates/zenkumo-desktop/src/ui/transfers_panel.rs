//! The downloads and uploads the Files page starts, and the panel at the
//! bottom of the window that shows them (#164, #165).

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::thread;
use std::time::{Duration, Instant};

use gpui_kit::assets::IconName;
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::progress::Progress;
use gpui_kit::component::{ActiveTheme, Icon, Sizable, WindowExt, h_flex, v_flex};
use gpui_kit::{
    AnyElement, App, Context, FontWeight, IntoElement, ParentElement, PathPromptOptions, Role,
    SharedString, Styled, TestSupportExt, Window, div, prelude::*, px,
};
use zenkumo_instance::files::Kind as EntryKind;

use super::{Screen, ZenkumoApp, muted};
use crate::files::child;
use crate::transfers::{self, State, Stopped, Transfer, Transfers, free_path};
use crate::words::size;

/// How often the panel looks at the transfers while any is running.
const REFRESH: Duration = Duration::from_millis(100);

/// How long, in refreshes, closing waits for cancelled transfers to tidy
/// up after themselves before it closes regardless.
const CLOSE_WAITS: u32 = 30;

/// A transfer's id, and how it ended.
type Ended = (u64, Result<(), Stopped>);

/// The transfers of this run of the app, and how the panel shows them.
pub(super) struct TransferPanel {
    pub list: Transfers,
    pub collapsed: bool,
    /// Each transfer's thread says here how it ended.
    ended: (Sender<Ended>, Receiver<Ended>),
    /// Whether the panel is looking at the transfers.
    watching: bool,
    /// Set once the window is to close when the transfers have stopped:
    /// the refreshes waited so far.
    closing: Option<u32>,
    /// Each upload's id, and the folder on the drive it goes into.
    pub into: HashMap<u64, String>,
    /// An upload asking about the names already in its folder.
    pub asking: Option<super::uploads::Asking>,
}

impl Default for TransferPanel {
    fn default() -> Self {
        TransferPanel {
            list: Transfers::default(),
            collapsed: false,
            ended: channel(),
            watching: false,
            closing: None,
            into: HashMap::new(),
            asking: None,
        }
    }
}

/// One thing to download: where it is on the drive, its name, what it is,
/// and where it goes.
struct Item {
    remote: String,
    name: String,
    kind: EntryKind,
    to: PathBuf,
}

/// Where the Save and folder dialogs start.
fn start_dir() -> PathBuf {
    dirs::download_dir()
        .or_else(dirs::home_dir)
        .unwrap_or_else(|| PathBuf::from("."))
}

impl TransferPanel {
    /// Where a transfer's thread says how it ended.
    pub(super) fn ended_sender(&self) -> Sender<Ended> {
        self.ended.0.clone()
    }
}

impl ZenkumoApp {
    /// Asks where the selected rows go, then downloads them: the Save
    /// dialog for one file, a folder picker for a folder or for several.
    pub(super) fn download_selected(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Screen::Main(main) = &self.screen else {
            return;
        };
        let browser = &main.files;
        let Some(listing) = &browser.listing else {
            return;
        };
        let picked: Vec<(String, String, EntryKind)> = browser
            .selection
            .names()
            .iter()
            .filter_map(|n| listing.iter().find(|e| &e.name == n))
            .map(|e| (child(&browser.folder, &e.name), e.name.clone(), e.kind))
            .collect();
        if let [(remote, name, EntryKind::File)] = picked.as_slice() {
            let asked = cx.prompt_for_new_path(&start_dir(), Some(name));
            let (remote, name) = (remote.clone(), name.clone());
            cx.spawn_in(window, async move |this, cx| {
                let answer = asked.await;
                this.update_in(cx, |this, window, cx| match answer {
                    Ok(Ok(Some(to))) => {
                        let item = Item {
                            remote,
                            name,
                            kind: EntryKind::File,
                            to,
                        };
                        this.start_downloads(vec![item], window, cx);
                    }
                    Ok(Err(e)) => {
                        this.files_problem(format!("The Save dialog did not open: {e}"), cx);
                    }
                    _ => {}
                })
                .ok();
            })
            .detach();
        } else if !picked.is_empty() {
            let asked = cx.prompt_for_paths(PathPromptOptions {
                files: false,
                directories: true,
                multiple: false,
                prompt: Some("Download here".into()),
            });
            cx.spawn_in(window, async move |this, cx| {
                let answer = asked.await;
                this.update_in(cx, |this, window, cx| match answer {
                    Ok(Ok(Some(dirs))) => {
                        let Some(dir) = dirs.into_iter().next() else {
                            return;
                        };
                        let items = picked
                            .into_iter()
                            .map(|(remote, name, kind)| Item {
                                to: free_path(&dir, &name),
                                remote,
                                name,
                                kind,
                            })
                            .collect();
                        this.start_downloads(items, window, cx);
                    }
                    Ok(Err(e)) => {
                        this.files_problem(format!("The folder dialog did not open: {e}"), cx);
                    }
                    _ => {}
                })
                .ok();
            })
            .detach();
        }
    }

    pub(super) fn files_problem(&mut self, problem: String, cx: &mut Context<Self>) {
        if let Screen::Main(main) = &mut self.screen {
            main.files.problem = Some(problem);
            cx.notify();
        }
    }

    /// Downloads each item on a thread of its own.
    fn start_downloads(&mut self, items: Vec<Item>, window: &mut Window, cx: &mut Context<Self>) {
        let Some(client) = self.client.clone() else {
            return;
        };
        for item in items {
            let (id, progress) = self.transfers.list.add(&item.name);
            let ended = self.transfers.ended.0.clone();
            let client = client.clone();
            let started = thread::Builder::new()
                .name(format!("download {}", item.name))
                .spawn(move || {
                    let result =
                        transfers::download(&client, &item.remote, item.kind, &item.to, &progress);
                    let _ = ended.send((id, result));
                });
            if let Err(e) = started {
                self.transfers.list.finish(
                    id,
                    Err(Stopped::Failed(format!("the download did not start: {e}"))),
                );
            }
        }
        self.transfers.collapsed = false;
        self.watch_transfers(window, cx);
        cx.notify();
    }

    /// Redraws the panel while any transfer runs, and closes the window
    /// once they have stopped if it was asked to.
    pub(super) fn watch_transfers(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.transfers.watching {
            return;
        }
        self.transfers.watching = true;
        cx.spawn_in(window, async move |this, cx| {
            loop {
                cx.background_executor().timer(REFRESH).await;
                let more = this
                    .update_in(cx, |this, window, cx| {
                        let panel = &mut this.transfers;
                        let mut reload = false;
                        while let Ok((id, result)) = panel.ended.1.try_recv() {
                            panel.list.finish(id, result);
                            if let Some(folder) = panel.into.get(&id) {
                                reload |= matches!(&this.screen, Screen::Main(m) if m.files.folder == *folder);
                            }
                        }
                        if reload {
                            this.load_files(window, cx);
                        }
                        let panel = &mut this.transfers;
                        panel.list.sample(Instant::now());
                        cx.notify();
                        if let Some(waited) = &mut panel.closing {
                            *waited += 1;
                            if panel.list.running() == 0 || *waited >= CLOSE_WAITS {
                                panel.watching = false;
                                window.remove_window();
                                return false;
                            }
                        }
                        let more = panel.list.running() > 0;
                        if !more {
                            panel.watching = false;
                        }
                        more
                    })
                    .unwrap_or(false);
                if !more {
                    break;
                }
            }
        })
        .detach();
    }

    /// Whether the window may close now: with transfers running, it asks
    /// first.
    pub(super) fn should_close(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let running = self.transfers.list.running();
        if running == 0 {
            return true;
        }
        if self.transfers.closing.is_some() {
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
                            Button::new("keep-open")
                                .ghost()
                                .label("Keep transferring")
                                .on_click(|_, window, cx| window.close_dialog(cx)),
                        )
                        .child(
                            Button::new("cancel-and-close")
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

    fn cancel_and_close(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.transfers.list.cancel_all();
        if self.transfers.list.running() == 0 {
            window.remove_window();
            return;
        }
        self.transfers.closing = Some(0);
        self.watch_transfers(window, cx);
    }
}

/// The panel, once there has been a transfer.
pub(super) fn render(panel: &TransferPanel, cx: &mut Context<ZenkumoApp>) -> Option<AnyElement> {
    let mut summary = panel.list.summary()?;
    // Each row has its own; several at once also show what they add up to.
    if panel.list.running() > 1
        && let Some(pace) = panel.list.pace()
    {
        summary = format!("{summary} \u{b7} {pace}");
    }
    let finished = panel.list.iter().any(|t| t.state != State::Running);
    let collapsed = panel.collapsed;
    let theme = cx.theme();
    let mut actions = h_flex().gap_1();
    if finished {
        actions = actions.child(
            Button::new("clear-transfers")
                .ghost()
                .small()
                .label("Clear finished")
                .on_click(cx.listener(|this, _, _, cx| {
                    this.transfers.list.clear_finished();
                    cx.notify();
                })),
        );
    }
    actions = actions.child(
        Button::new("toggle-transfers")
            .ghost()
            .small()
            .icon(if collapsed {
                IconName::ChevronUp
            } else {
                IconName::ChevronDown
            })
            .accessibility_label(if collapsed {
                "Show transfers"
            } else {
                "Hide transfers"
            })
            .on_click(cx.listener(|this, _, _, cx| {
                this.transfers.collapsed = !this.transfers.collapsed;
                cx.notify();
            })),
    );
    let bar = h_flex()
        .px_4()
        .py_1()
        .gap_2()
        .justify_between()
        .child(
            div()
                .id("transfers-summary")
                .role(Role::Status)
                .test_support()
                .aria_label(SharedString::from(summary.clone()))
                .text_sm()
                .font_weight(FontWeight::MEDIUM)
                .child(summary),
        )
        .child(actions);
    let mut el = v_flex()
        .id("transfers")
        .aria_label("Transfers")
        .flex_shrink_0()
        .border_t_1()
        .border_color(theme.border)
        .child(bar);
    if !collapsed {
        let mut rows = v_flex()
            .id("transfer-list")
            .max_h(px(176.))
            .overflow_y_scroll()
            .pb_2();
        for t in panel.list.iter() {
            rows = rows.child(row(t, panel.into.contains_key(&t.id), cx));
        }
        el = el.child(rows);
    }
    Some(el.into_any_element())
}

fn row(t: &Transfer, up: bool, cx: &mut Context<ZenkumoApp>) -> AnyElement {
    let (done, total) = (t.progress.done(), t.progress.total());
    let name = &t.name;
    let percent = match (&t.state, total) {
        (State::Done, _) => 100.,
        (_, 0) => 0.,
        #[allow(clippy::cast_precision_loss)]
        _ => done as f32 / total as f32 * 100.,
    };
    let (said, shown) = match &t.state {
        State::Running => {
            let pace = transfers::pace(t.rate.speed(), total.saturating_sub(done));
            (
                format!("{name}, {} of {}, {pace}", size(done), size(total)),
                format!("{percent:.0}% \u{b7} {pace}"),
            )
        }
        State::Done => (format!("{name}, {}, done", size(total)), size(total)),
        State::Cancelled => (format!("{name}, cancelled"), "Cancelled".to_owned()),
        State::Failed(why) => (format!("{name}, failed: {why}"), "Failed".to_owned()),
    };
    let id = t.id;
    let theme = cx.theme();
    let mut el = h_flex()
        .id(SharedString::from(format!("transfer-{id}")))
        .test_support()
        .aria_label(SharedString::from(said))
        .px_4()
        .py_1()
        .gap_3()
        .child(
            Icon::new(if up {
                IconName::Upload
            } else {
                IconName::Download
            })
            .size_4()
            .text_color(theme.muted_foreground),
        )
        .child(
            div()
                .w(px(200.))
                .min_w_0()
                .truncate()
                .text_sm()
                .child(name.clone()),
        )
        .child(
            div().flex_1().min_w_0().child(
                Progress::new(SharedString::from(format!("transfer-progress-{id}")))
                    .value(percent)
                    .accessibility_label(SharedString::from(format!(
                        "{name} {}",
                        if up { "uploaded" } else { "downloaded" }
                    ))),
            ),
        )
        .child(
            div()
                .w(px(260.))
                .min_w_0()
                .truncate()
                .text_sm()
                .text_color(match t.state {
                    State::Failed(_) => theme.danger,
                    _ => theme.muted_foreground,
                })
                .child(shown),
        );
    el = if t.state == State::Running {
        el.child(
            Button::new(SharedString::from(format!("cancel-transfer-{id}")))
                .ghost()
                .small()
                .icon(IconName::Close)
                .accessibility_label(SharedString::from(format!("Cancel {name}")))
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.transfers.list.cancel(id);
                    cx.notify();
                })),
        )
    } else {
        el.child(div().w(px(28.)))
    };
    let State::Failed(why) = &t.state else {
        return el.into_any_element();
    };
    v_flex()
        .child(el)
        .child(failure(id, why, cx))
        .into_any_element()
}

/// Why a transfer failed, in full, under its name: past the icon and its gap.
fn failure(id: u64, why: &str, cx: &App) -> AnyElement {
    let mut why = why.to_owned();
    if let Some(first) = why.get_mut(..1) {
        first.make_ascii_uppercase();
    }
    div()
        .id(SharedString::from(format!("transfer-{id}-why")))
        .test_support()
        .aria_label(SharedString::from(why.clone()))
        .pl(px(44.))
        .pr_4()
        .pb_1()
        .text_sm()
        .text_color(cx.theme().danger)
        .child(why)
        .into_any_element()
}
