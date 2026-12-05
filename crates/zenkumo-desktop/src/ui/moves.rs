//! Moves on the Files page (#167): rows dragged onto a folder row or a
//! breadcrumb segment, or sent with Move to…, which picks the folder in a
//! dialog.

use super::clickable::{Clickable, button};
use gpui_kit::component::button::ButtonVariants;
use gpui_kit::component::{ActiveTheme, Icon, Selectable, WindowExt, h_flex, v_flex};
use gpui_kit::{
    App, ClickEvent, Context, IntoElement, ParentElement, Render, Role, SharedString, Styled,
    TestSupportExt, WeakEntity, Window, div, prelude::*, px,
};
use zenkumo_instance::ClientError;
use zenkumo_instance::files::Kind as EntryKind;

use super::uploads::Source;
use super::{InstanceView, Screen, muted};
use crate::files::{child, crumbs};
use gpui_kit::assets::IconName;

/// Rows being dragged, from the folder they are in.
#[derive(Clone)]
pub(super) struct Dragged {
    pub from: String,
    pub names: Vec<String>,
}

impl Dragged {
    /// What follows the pointer while the rows are dragged.
    pub fn preview(&self, cx: &mut App) -> gpui_kit::Entity<Preview> {
        let said = match self.names.as_slice() {
            [one] => one.clone(),
            many => format!("{} items", many.len()),
        };
        cx.new(|_| Preview(said.into()))
    }
}

/// The chip that follows the pointer while rows are dragged.
pub(super) struct Preview(SharedString);

impl Render for Preview {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        div()
            .px_3()
            .py_1()
            .rounded_md()
            .bg(theme.popover)
            .border_1()
            .border_color(theme.border)
            .text_sm()
            .child(self.0.clone())
    }
}

/// Why `names` in `from` cannot go into `to`, if they cannot.
fn refused(from: &str, names: &[String], to: &str) -> Option<&'static str> {
    if from == to {
        return Some("They are already in this folder");
    }
    let inside = |path: &str| to == path || to.starts_with(&format!("{path}/"));
    names
        .iter()
        .any(|name| inside(&child(from, name)))
        .then_some("A folder cannot go into itself")
}

/// The Move to… dialog: the folder it shows, its folders, and what moves.
pub(super) struct Picking {
    at: String,
    folders: Option<Vec<String>>,
    from: String,
    names: Vec<String>,
    problem: Option<String>,
}

impl InstanceView {
    /// Moves `names` in `from` into the folder `to`, asking first about any
    /// name already there.
    pub(super) fn move_rows(
        &mut self,
        names: Vec<String>,
        from: &str,
        to: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if from == to {
            return;
        }
        if let Some(why) = refused(from, &names, &to) {
            self.files_problem(format!("Nothing was moved: {why}"), cx);
            return;
        }
        let items = names
            .into_iter()
            .map(|name| (Source::Drive(child(from, &name)), name))
            .collect();
        self.arrive(items, to, window, cx);
    }

    /// Moves each item into `folder` under its name, then lists the
    /// folder shown again.
    pub(super) fn start_moves(
        &mut self,
        folder: &str,
        items: Vec<(String, String, bool)>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(client) = self.client.clone() else {
            return;
        };
        if items.is_empty() {
            return;
        }
        let folder = folder.to_owned();
        cx.spawn_in(window, async move |this, cx| {
            let failed = cx
                .background_spawn(async move {
                    items
                        .iter()
                        .filter_map(|(from, name, replace)| {
                            let to = child(&folder, name);
                            client.move_to(from, &to, *replace).err().map(|e| match e {
                                ClientError::AlreadyThere(_) => format!(
                                    "{from} was not moved: \u{201c}{name}\u{201d} is already there"
                                ),
                                e => format!("{from} was not moved: {e}"),
                            })
                        })
                        .collect::<Vec<_>>()
                })
                .await;
            this.update_in(cx, |this, window, cx| {
                if let Some(first) = failed.first() {
                    let others = failed.len() - 1;
                    let more = if others == 0 {
                        String::new()
                    } else {
                        format!(" (and {others} more)")
                    };
                    this.files_problem(format!("{first}{more}"), cx);
                }
                this.load_files(window, cx);
            })
            .ok();
        })
        .detach();
    }

    /// Opens Move to… for the selected rows, on the folder they are in.
    pub(super) fn ask_move(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Screen::Main(main) = &self.screen else {
            return;
        };
        let names = main.files.selection.names().to_vec();
        if names.is_empty() {
            return;
        }
        let from = main.files.folder.clone();
        self.picking = Some(Picking {
            at: from.clone(),
            folders: None,
            from: from.clone(),
            names,
            problem: None,
        });
        self.pick_folder(from, window, cx);
        let app = cx.entity().downgrade();
        window.open_dialog(cx, move |dialog, _, cx| {
            let body = app
                .upgrade()
                .map(|this| picker(&app, this.read(cx).picking.as_ref(), cx));
            let (here, go) = (app.clone(), app.clone());
            let blocked = app
                .upgrade()
                .and_then(|this| {
                    let p = this.read(cx).picking.as_ref()?;
                    Some(p.folders.is_none() || refused(&p.from, &p.names, &p.at).is_some())
                })
                .unwrap_or(true);
            dialog.title("Move to").w(px(480.)).children(body).footer(
                h_flex()
                    .gap_2()
                    .justify_end()
                    .child(button("cancel-move").ghost().label("Cancel").on_click(
                        move |_, window, cx| {
                            window.close_dialog(cx);
                            here.update(cx, |this, _| this.picking = None).ok();
                        },
                    ))
                    .child(
                        button("move-here")
                            .primary()
                            .label("Move here")
                            .off_when(blocked)
                            .on_click(move |_, window, cx| {
                                window.close_dialog(cx);
                                go.update(cx, |this, cx| {
                                    if let Some(p) = this.picking.take() {
                                        this.move_rows(p.names, &p.from, p.at, window, cx);
                                    }
                                })
                                .ok();
                            }),
                    ),
            )
        });
    }

    /// Shows `folder` in Move to…, listing the folders in it.
    fn pick_folder(&mut self, folder: String, window: &mut Window, cx: &mut Context<Self>) {
        let (Some(client), Some(picking)) = (self.client.clone(), &mut self.picking) else {
            return;
        };
        picking.at.clone_from(&folder);
        picking.folders = None;
        picking.problem = None;
        cx.notify();
        cx.spawn_in(window, async move |this, cx| {
            let asked = folder.clone();
            let listed = cx
                .background_spawn(async move { client.list(&asked) })
                .await;
            this.update(cx, |this, cx| {
                let Some(picking) = this.picking.as_mut().filter(|p| p.at == folder) else {
                    return;
                };
                match listed {
                    Ok(entries) => {
                        let mut folders: Vec<String> = entries
                            .into_iter()
                            .filter(|e| e.kind == EntryKind::Folder)
                            .map(|e| e.name)
                            .collect();
                        folders.sort_by_key(|n| n.to_lowercase());
                        picking.folders = Some(folders);
                    }
                    Err(e) => picking.problem = Some(e.to_string()),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }
}

/// A click that shows `folder` in Move to….
fn go_to(
    app: &WeakEntity<InstanceView>,
    folder: String,
) -> impl Fn(&ClickEvent, &mut Window, &mut App) + 'static {
    let app = app.clone();
    move |_, window, cx| {
        app.update(cx, |this, cx| this.pick_folder(folder.clone(), window, cx))
            .ok();
    }
}

/// The body of Move to…: where it is, the folders there, and why the
/// rows cannot go there, if they cannot.
fn picker(
    app: &WeakEntity<InstanceView>,
    picking: Option<&Picking>,
    cx: &App,
) -> gpui_kit::AnyElement {
    let Some(picking) = picking else {
        return div().into_any_element();
    };
    let theme = cx.theme();
    let trail = crumbs(&picking.at);
    let end = trail.len() - 1;
    let mut path = h_flex().gap_1().flex_wrap();
    for (i, (name, folder)) in trail.into_iter().enumerate() {
        if i > 0 {
            path = path.child(
                Icon::new(IconName::ChevronRight)
                    .size_4()
                    .text_color(theme.muted_foreground),
            );
        }
        path = path.child(
            button(SharedString::from(format!("pick-crumb-{i}")))
                .ghost()
                .label(SharedString::from(name))
                .selected(i == end)
                .on_click(go_to(app, folder)),
        );
    }
    let mut list = v_flex()
        .id("pick-folders")
        .role(Role::ListBox)
        .aria_label("Folders")
        .h(px(240.))
        .overflow_y_scroll()
        .border_1()
        .border_color(theme.border)
        .rounded_md()
        .p_1();
    match &picking.folders {
        None => list = list.child(muted("Listing\u{2026}", cx)),
        Some(folders) if folders.is_empty() => {
            list = list.child(muted("No folders in here", cx));
        }
        Some(folders) => {
            for name in folders {
                list = list.child(
                    h_flex()
                        .id(SharedString::from(format!("pick-{name}")))
                        .role(Role::ListBoxOption)
                        .test_support()
                        .aria_label(SharedString::from(name.clone()))
                        .gap_2()
                        .px_2()
                        .py_2()
                        .rounded_md()
                        .cursor_pointer()
                        .hover(|s| s.bg(theme.list_hover))
                        .child(
                            Icon::new(IconName::Folder)
                                .size_4()
                                .text_color(theme.muted_foreground),
                        )
                        .child(div().flex_1().child(name.clone()))
                        .child(
                            Icon::new(IconName::ChevronRight)
                                .size_4()
                                .text_color(theme.muted_foreground),
                        )
                        .on_click(go_to(app, child(&picking.at, name))),
                );
            }
        }
    }
    let note = picking
        .problem
        .clone()
        .or_else(|| refused(&picking.from, &picking.names, &picking.at).map(str::to_owned));
    let mut body = v_flex().gap_2().child(path).child(list);
    if let Some(note) = note {
        body = body.child(
            div()
                .id("move-note")
                .test_support()
                .aria_label(SharedString::from(note.clone()))
                .child(muted(note, cx)),
        );
    }
    body.into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_folder_cannot_go_into_itself_or_where_it_already_is() {
        let names = |n: &[&str]| n.iter().map(|s| (*s).to_owned()).collect::<Vec<_>>();
        assert_eq!(
            refused("/", &names(&["Photos"]), "/Photos/Summer"),
            Some("A folder cannot go into itself")
        );
        assert_eq!(
            refused("/", &names(&["Photos"]), "/Photos"),
            Some("A folder cannot go into itself")
        );
        assert_eq!(refused("/", &names(&["Photos"]), "/Photos 2"), None);
        assert_eq!(
            refused("/a", &names(&["x"]), "/a"),
            Some("They are already in this folder")
        );
        assert_eq!(refused("/Photos", &names(&["beach.jpg"]), "/"), None);
    }
}
