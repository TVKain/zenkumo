//! New folder, Rename and Delete on the Files page (#166).

use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::{ActiveTheme, WindowExt, h_flex, v_flex};
use gpui_kit::{
    App, AppContext, Context, Entity, ParentElement, SharedString, Styled, TestSupportExt, Window,
    div, prelude::*, px,
};
use zenkumo_instance::ClientError;
use zenkumo_instance::files::Kind as EntryKind;

use super::{Screen, ZenkumoApp, muted};
use crate::files::{child, kept_both};

/// The row being renamed, and the field its new name is typed in.
pub(super) struct Renaming {
    pub name: String,
    pub input: Entity<InputState>,
}

/// The New folder dialog's field, and what is wrong with the name in it.
pub(super) struct NewFolder {
    input: Entity<InputState>,
    error: Option<String>,
}

/// Why `name` cannot be a name in a folder, if it cannot.
fn refused(name: &str) -> Option<String> {
    if name.is_empty() {
        Some("Give it a name".to_owned())
    } else if name.contains('/') {
        Some("A name cannot have \u{201c}/\u{201d} in it".to_owned())
    } else if name == "." || name == ".." {
        Some(format!("\u{201c}{name}\u{201d} cannot be a name"))
    } else {
        None
    }
}

fn already_there(name: &str) -> String {
    format!("\u{201c}{name}\u{201d} is already in this folder")
}

/// What the Delete confirmation says about `picked`.
fn delete_warning(picked: &[(String, EntryKind)]) -> String {
    const NO_TRASH: &str = "The drive has no trash, so this cannot be undone.";
    let folders = picked
        .iter()
        .filter(|(_, k)| *k == EntryKind::Folder)
        .count();
    match picked {
        [(name, EntryKind::File)] => format!("Delete \u{201c}{name}\u{201d}? {NO_TRASH}"),
        [(name, EntryKind::Folder)] => {
            format!("Delete the folder \u{201c}{name}\u{201d} and everything in it? {NO_TRASH}")
        }
        _ if folders == 0 => format!("Delete {} items? {NO_TRASH}", picked.len()),
        _ => format!(
            "Delete {} items, including {folders} folder{} and everything in {}? {NO_TRASH}",
            picked.len(),
            if folders == 1 { "" } else { "s" },
            if folders == 1 { "it" } else { "them" },
        ),
    }
}

impl ZenkumoApp {
    /// Asks for a name, then makes that folder in the folder shown.
    pub(super) fn new_folder(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Screen::Main(main) = &self.screen else {
            return;
        };
        let taken: Vec<&str> = main
            .files
            .listing
            .iter()
            .flatten()
            .map(|e| e.name.as_str())
            .collect();
        let mut name = "New folder".to_owned();
        let mut n = 1;
        while taken.contains(&name.as_str()) {
            name = kept_both("New folder", n);
            n += 1;
        }
        let input = cx.new(|cx| InputState::new(window, cx).default_value(name));
        cx.subscribe_in(&input, window, |this, _, event, window, cx| {
            if matches!(event, InputEvent::PressEnter { .. }) {
                this.create_folder(window, cx);
            }
        })
        .detach();
        self.naming = Some(NewFolder {
            input: input.clone(),
            error: None,
        });
        let app = cx.entity().downgrade();
        window.open_dialog(cx, move |dialog, _, cx| {
            let Some((input, error)) = app.upgrade().and_then(|app| {
                let naming = app.read(cx).naming.as_ref()?;
                Some((naming.input.clone(), naming.error.clone()))
            }) else {
                return dialog;
            };
            let mut body = v_flex().gap_2().child(
                Input::new(&input)
                    .id("new-folder-name")
                    .aria_label("Folder name"),
            );
            if let Some(error) = error {
                body = body.child(
                    div()
                        .id("new-folder-error")
                        .test_support()
                        .aria_label(SharedString::from(error.clone()))
                        .text_sm()
                        .text_color(cx.theme().danger)
                        .child(error),
                );
            }
            let (cancel, create) = (app.clone(), app.clone());
            dialog.title("New folder").w(px(420.)).child(body).footer(
                h_flex()
                    .gap_2()
                    .justify_end()
                    .child(
                        Button::new("cancel-new-folder")
                            .ghost()
                            .label("Cancel")
                            .on_click(move |_, window, cx| {
                                window.close_dialog(cx);
                                cancel.update(cx, |this, _| this.naming = None).ok();
                            }),
                    )
                    .child(
                        Button::new("create-folder")
                            .primary()
                            .label("Create")
                            .on_click(move |_, window, cx| {
                                create
                                    .update(cx, |this, cx| this.create_folder(window, cx))
                                    .ok();
                            }),
                    ),
            )
        });
        // The dialog takes focus as it opens, so the field asks for it after.
        input.update(cx, |input, cx| {
            input.select_all(window, cx);
            input.focus(window, cx);
        });
    }

    fn create_folder(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (Some(client), Some(naming), Screen::Main(main)) =
            (self.client.clone(), &mut self.naming, &self.screen)
        else {
            return;
        };
        let name = naming.input.read(cx).value().trim().to_owned();
        if let Some(why) = refused(&name) {
            naming.error = Some(why);
            cx.notify();
            return;
        }
        let path = child(&main.files.folder, &name);
        cx.spawn_in(window, async move |this, cx| {
            let made = cx
                .background_spawn(async move { client.make_folder(&path) })
                .await;
            this.update_in(cx, |this, window, cx| {
                let error = match made {
                    Ok(()) => {
                        this.naming = None;
                        window.close_dialog(cx);
                        this.reload_selecting(name, window, cx);
                        return;
                    }
                    Err(ClientError::AlreadyThere(_)) => already_there(&name),
                    Err(e) => e.to_string(),
                };
                if let Some(naming) = &mut this.naming {
                    naming.error = Some(error);
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// Lists the folder shown again, with `name` the one row selected.
    fn reload_selecting(&mut self, name: String, window: &mut Window, cx: &mut Context<Self>) {
        if let Screen::Main(main) = &mut self.screen {
            main.files.then_select = Some(name);
        }
        self.load_files(window, cx);
    }

    /// Turns the selected row's name into a field to type its new name in.
    pub(super) fn start_rename(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Screen::Main(main) = &self.screen else {
            return;
        };
        let browser = &main.files;
        let Some(entry) = browser.listing.as_ref().and_then(|l| {
            l.iter()
                .find(|e| Some(e.name.as_str()) == browser.selection.cursor())
        }) else {
            return;
        };
        let name = entry.name.clone();
        // A file's extension stays unless it is typed over on purpose.
        let chosen = match name.rfind('.') {
            Some(dot) if dot > 0 && entry.kind == EntryKind::File => 0..dot,
            _ => 0..name.len(),
        };
        let input = cx.new(|cx| InputState::new(window, cx).default_value(name.clone()));
        input.update(cx, |input, cx| {
            input.set_selected_range(chosen, cx);
            input.focus(window, cx);
        });
        cx.subscribe_in(&input, window, |this, _, event, window, cx| {
            if matches!(event, InputEvent::PressEnter { .. } | InputEvent::Blur) {
                this.finish_rename(window, cx);
            }
        })
        .detach();
        if let Screen::Main(main) = &mut self.screen {
            main.files.renaming = Some(Renaming { name, input });
        }
        cx.notify();
    }

    /// Leaves the name as it was.
    pub(super) fn cancel_rename(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let Screen::Main(main) = &mut self.screen else {
            return false;
        };
        if main.files.renaming.take().is_none() {
            return false;
        }
        self.files_focus.focus(window, cx);
        cx.notify();
        true
    }

    fn finish_rename(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (Some(client), Screen::Main(main)) = (self.client.clone(), &mut self.screen) else {
            return;
        };
        let Some(Renaming { name, input }) = main.files.renaming.take() else {
            return;
        };
        let folder = main.files.folder.clone();
        self.files_focus.focus(window, cx);
        cx.notify();
        let new = input.read(cx).value().trim().to_owned();
        if new == name {
            return;
        }
        if let Some(why) = refused(&new) {
            self.files_problem(format!("{name} was not renamed: {why}"), cx);
            return;
        }
        let (from, to) = (child(&folder, &name), child(&folder, &new));
        cx.spawn_in(window, async move |this, cx| {
            let moved = cx
                .background_spawn(async move { client.move_to(&from, &to, false) })
                .await;
            this.update_in(cx, |this, window, cx| match moved {
                Ok(()) => this.reload_selecting(new, window, cx),
                Err(ClientError::AlreadyThere(_)) => this.files_problem(
                    format!(
                        "{name} was not renamed: {}; pick another name",
                        already_there(&new)
                    ),
                    cx,
                ),
                Err(e) => this.files_problem(format!("{name} was not renamed: {e}"), cx),
            })
            .ok();
        })
        .detach();
    }

    /// Asks whether to delete the selected rows, saying the drive has no
    /// trash, then deletes them.
    pub(super) fn ask_delete(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Screen::Main(main) = &self.screen else {
            return;
        };
        let browser = &main.files;
        let Some(listing) = &browser.listing else {
            return;
        };
        let picked: Vec<(String, EntryKind)> = browser
            .selection
            .names()
            .iter()
            .filter_map(|n| listing.iter().find(|e| &e.name == n))
            .map(|e| (e.name.clone(), e.kind))
            .collect();
        if picked.is_empty() {
            return;
        }
        let warning = delete_warning(&picked);
        let paths: Vec<String> = picked
            .iter()
            .map(|(name, _)| child(&browser.folder, name))
            .collect();
        let app = cx.entity().downgrade();
        window.open_dialog(cx, move |dialog, _, cx| {
            let (app, paths) = (app.clone(), paths.clone());
            dialog
                .title("Delete?")
                .w(px(480.))
                .child(
                    div()
                        .id("delete-warning")
                        .test_support()
                        .aria_label(SharedString::from(warning.clone()))
                        .child(muted(warning.clone(), cx)),
                )
                .footer(
                    h_flex()
                        .gap_2()
                        .justify_end()
                        .child(
                            Button::new("keep")
                                .ghost()
                                .label("Keep")
                                .on_click(|_, window, cx| window.close_dialog(cx)),
                        )
                        .child(
                            Button::new("confirm-delete")
                                .danger()
                                .label("Delete")
                                .on_click(move |_, window, cx| {
                                    window.close_dialog(cx);
                                    let paths = paths.clone();
                                    app.update(cx, |this, cx| this.delete(paths, window, cx))
                                        .ok();
                                }),
                        ),
                )
        });
    }

    fn delete(&mut self, paths: Vec<String>, window: &mut Window, cx: &mut Context<Self>) {
        let Some(client) = self.client.clone() else {
            return;
        };
        cx.spawn_in(window, async move |this, cx| {
            let failed = cx
                .background_spawn(async move {
                    paths
                        .iter()
                        .filter_map(|p| client.delete(p).err().map(|e| (p.clone(), e)))
                        .collect::<Vec<_>>()
                })
                .await;
            this.update_in(cx, |this, window, cx| {
                if let Some((path, e)) = failed.first() {
                    let others = failed.len() - 1;
                    let more = if others == 0 {
                        String::new()
                    } else {
                        format!(", nor {others} more")
                    };
                    this.files_problem(format!("{path} was not deleted{more}: {e}"), cx);
                }
                this.load_files(window, cx);
            })
            .ok();
        })
        .detach();
    }
}

/// A menu item's click, which runs `then` on the app.
pub(super) fn on_app(
    app: &gpui_kit::WeakEntity<ZenkumoApp>,
    then: impl Fn(&mut ZenkumoApp, &mut Window, &mut Context<ZenkumoApp>) + 'static,
) -> impl Fn(&gpui_kit::ClickEvent, &mut Window, &mut App) + 'static {
    let app = app.clone();
    move |_, window, cx| {
        app.update(cx, |this, cx| then(this, window, cx)).ok();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_delete_warning_says_what_goes_and_that_there_is_no_trash() {
        let file = |n: &str| (n.to_owned(), EntryKind::File);
        let folder = |n: &str| (n.to_owned(), EntryKind::Folder);
        assert_eq!(
            delete_warning(&[file("a.txt")]),
            "Delete \u{201c}a.txt\u{201d}? The drive has no trash, so this cannot be undone."
        );
        assert_eq!(
            delete_warning(&[folder("Photos")]),
            "Delete the folder \u{201c}Photos\u{201d} and everything in it? The drive has no trash, so this cannot be undone."
        );
        assert_eq!(
            delete_warning(&[file("a"), file("b")]),
            "Delete 2 items? The drive has no trash, so this cannot be undone."
        );
        assert_eq!(
            delete_warning(&[folder("A"), folder("B"), file("c")]),
            "Delete 3 items, including 2 folders and everything in them? The drive has no trash, so this cannot be undone."
        );
    }
}
