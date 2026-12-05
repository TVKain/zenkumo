//! Uploads from this computer to the Virtual Drive, picked with the Upload
//! buttons or dropped onto the Files page (#165), and the question asked
//! when a name is already in the folder, which moves ask too (#167).

use super::clickable::button;
use std::collections::{HashSet, VecDeque};
use std::path::PathBuf;
use std::thread;

use gpui_kit::component::button::ButtonVariants;
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::{WindowExt, h_flex, v_flex};
use gpui_kit::{
    Context, ParentElement, PathPromptOptions, SharedString, Styled, TestSupportExt, Window, div,
    prelude::*, px,
};

use super::{InstanceView, Screen, muted};
use crate::files::kept_both;
use crate::transfers::{self, Stopped};

/// What to do with an upload whose name is already in the folder.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Resolve {
    Replace,
    KeepBoth,
    Skip,
}

/// Where something going into a folder comes from.
pub(super) enum Source {
    /// A file or folder on this computer, to upload.
    Here(PathBuf),
    /// A file or folder on the drive, to move.
    Drive(String),
}

/// Files and folders going into one folder, while it asks about the names
/// already there.
pub(super) struct Asking {
    folder: String,
    /// What goes in, under the name it takes, and whether it replaces what
    /// has that name.
    ready: Vec<(Source, String, bool)>,
    /// The names already there, first the one asked about now.
    pending: VecDeque<(Source, String)>,
    /// The names in the folder, and those the upload has taken.
    taken: HashSet<String>,
    /// Whether the answer goes for the conflicts after this one too.
    for_all: bool,
}

impl Asking {
    fn resolve(&mut self, how: Resolve) {
        let count = if self.for_all { self.pending.len() } else { 1 };
        for _ in 0..count {
            let Some((from, name)) = self.pending.pop_front() else {
                break;
            };
            match how {
                Resolve::Replace => self.ready.push((from, name, true)),
                Resolve::KeepBoth => {
                    let name = self.free_name(&name);
                    self.taken.insert(name.clone());
                    self.ready.push((from, name, false));
                }
                Resolve::Skip => {}
            }
        }
        self.for_all = false;
    }

    /// `name (1).ext`, or the first such name not yet taken.
    fn free_name(&self, name: &str) -> String {
        let mut n = 1;
        loop {
            let free = kept_both(name, n);
            if !self.taken.contains(&free) {
                return free;
            }
            n += 1;
        }
    }

    /// The name asked about now, how many more after it, and whether the
    /// answer goes for those too.
    fn asked(&self) -> Option<(String, usize, bool)> {
        let (_, name) = self.pending.front()?;
        Some((name.clone(), self.pending.len() - 1, self.for_all))
    }
}

impl InstanceView {
    /// Asks for files, or for folders, to upload into the folder shown.
    pub(super) fn upload_picked(
        &mut self,
        folders: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Screen::Main(main) = &self.screen else {
            return;
        };
        let into = main.files.folder.clone();
        let asked = cx.prompt_for_paths(PathPromptOptions {
            files: !folders,
            directories: folders,
            multiple: true,
            prompt: Some("Upload".into()),
        });
        cx.spawn_in(window, async move |this, cx| {
            let answer = asked.await;
            this.update_in(cx, |this, window, cx| match answer {
                Ok(Ok(Some(paths))) => this.upload(paths, into, window, cx),
                Ok(Err(e)) => {
                    this.files_problem(format!("The open dialog did not open: {e}"), cx);
                }
                _ => {}
            })
            .ok();
        })
        .detach();
    }

    /// Uploads `paths` into `folder`, asking first about any name already
    /// there.
    pub(super) fn upload(
        &mut self,
        paths: Vec<PathBuf>,
        folder: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let mut items = Vec::new();
        for path in paths {
            let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
                self.files_problem(
                    format!("{} has a name the drive cannot take", path.display()),
                    cx,
                );
                return;
            };
            let name = name.to_owned();
            items.push((Source::Here(path), name));
        }
        self.arrive(items, folder, window, cx);
    }

    /// Puts `items` into `folder`, asking first about any name already
    /// there.
    pub(super) fn arrive(
        &mut self,
        items: Vec<(Source, String)>,
        folder: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(client) = self.client.clone() else {
            return;
        };
        if items.is_empty() {
            return;
        }
        let moving = matches!(items[0].0, Source::Drive(_));
        cx.spawn_in(window, async move |this, cx| {
            let asked = folder.clone();
            let listed = cx
                .background_spawn(async move { client.list(&asked) })
                .await;
            this.update_in(cx, |this, window, cx| {
                let entries = match listed {
                    Ok(entries) => entries,
                    Err(e) => {
                        let what = if moving { "moved" } else { "uploaded" };
                        this.files_problem(format!("Nothing was {what}: {e}"), cx);
                        return;
                    }
                };
                let mut taken: HashSet<String> = entries.into_iter().map(|e| e.name).collect();
                let mut asking = Asking {
                    folder,
                    ready: Vec::new(),
                    pending: VecDeque::new(),
                    taken: HashSet::new(),
                    for_all: false,
                };
                for (from, name) in items {
                    if taken.contains(&name) {
                        asking.pending.push_back((from, name));
                    } else {
                        taken.insert(name.clone());
                        asking.ready.push((from, name, false));
                    }
                }
                asking.taken = taken;
                this.transfers.asking = Some(asking);
                this.ask_next(window, cx);
            })
            .ok();
        })
        .detach();
    }

    /// Asks about the next name already there, or starts the uploads once
    /// there are none left.
    fn ask_next(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(asking) = &self.transfers.asking else {
            return;
        };
        if asking.pending.is_empty() {
            if let Some(asking) = self.transfers.asking.take() {
                let (mut ups, mut moves) = (Vec::new(), Vec::new());
                for (from, name, replace) in asking.ready {
                    match from {
                        Source::Here(path) => ups.push((path, name)),
                        Source::Drive(path) => moves.push((path, name, replace)),
                    }
                }
                self.start_uploads(&asking.folder, ups, window, cx);
                self.start_moves(&asking.folder, moves, window, cx);
            }
            return;
        }
        let app = cx.entity().downgrade();
        window.open_dialog(cx, move |dialog, _, cx| {
            let Some((name, others, for_all)) = app
                .upgrade()
                .and_then(|app| app.read(cx).transfers.asking.as_ref()?.asked())
            else {
                return dialog;
            };
            let said = format!("\u{201c}{name}\u{201d} is already in this folder.");
            let answer = |how: Resolve| {
                let app = app.clone();
                move |_: &gpui_kit::ClickEvent, window: &mut Window, cx: &mut gpui_kit::App| {
                    window.close_dialog(cx);
                    app.update(cx, |this, cx| {
                        if let Some(asking) = &mut this.transfers.asking {
                            asking.resolve(how);
                        }
                        this.ask_next(window, cx);
                    })
                    .ok();
                }
            };
            let mut body = v_flex().gap_3().child(
                div()
                    .id("name-conflict")
                    .test_support()
                    .aria_label(SharedString::from(said.clone()))
                    .child(muted(said.clone(), cx)),
            );
            if others > 0 {
                let app = app.clone();
                body = body.child(
                    Checkbox::new("conflict-apply-all")
                        .cursor_pointer()
                        .label(SharedString::from(format!(
                            "Do this for the other {others} conflict{}",
                            if others == 1 { "" } else { "s" }
                        )))
                        .checked(for_all)
                        .on_change(move |checked: &bool, _, cx| {
                            app.update(cx, |this, cx| {
                                if let Some(asking) = &mut this.transfers.asking {
                                    asking.for_all = *checked;
                                }
                                cx.notify();
                            })
                            .ok();
                        }),
                );
            }
            dialog
                .title("Already in this folder")
                .w(px(480.))
                .child(body)
                .footer(
                    h_flex()
                        .gap_2()
                        .justify_end()
                        .child(
                            button("skip")
                                .ghost()
                                .label("Skip")
                                .on_click(answer(Resolve::Skip)),
                        )
                        .child(
                            button("keep-both")
                                .outline()
                                .label("Keep both")
                                .on_click(answer(Resolve::KeepBoth)),
                        )
                        .child(
                            button("replace")
                                .primary()
                                .label("Replace")
                                .on_click(answer(Resolve::Replace)),
                        ),
                )
        });
    }

    /// Uploads each item into `folder` on a thread of its own.
    fn start_uploads(
        &mut self,
        folder: &str,
        items: Vec<(PathBuf, String)>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(client) = self.client.clone() else {
            return;
        };
        if items.is_empty() {
            return;
        }
        for (from, name) in items {
            let (id, progress) = self.transfers.list.add(&name);
            self.transfers.into.insert(id, folder.to_owned());
            let ended = self.transfers.ended_sender();
            let client = client.clone();
            let folder = folder.to_owned();
            let started = thread::Builder::new()
                .name(format!("upload {name}"))
                .spawn(move || {
                    let result = transfers::upload(&client, &from, &folder, &name, &progress);
                    let _ = ended.send((id, result));
                });
            if let Err(e) = started {
                self.transfers.list.finish(
                    id,
                    Err(Stopped::Failed(format!("the upload did not start: {e}"))),
                );
            }
        }
        self.transfers.collapsed = false;
        self.watch_transfers(window, cx);
        cx.notify();
    }
}
