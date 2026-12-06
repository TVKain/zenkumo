//! The Files page: the Virtual Drive's folders and files, browsed a folder
//! at a time (#163).

use super::clickable::{Clickable, button};
use gpui_kit::assets::IconName;
use gpui_kit::component::button::ButtonVariants;
use gpui_kit::component::input::{Input, InputState};
use gpui_kit::component::menu::{ContextMenuExt, PopupMenuItem};
use gpui_kit::component::{ActiveTheme, Icon, Selectable, Sizable, h_flex, v_flex};
use gpui_kit::{
    AnyElement, App, ClickEvent, Context, Entity, ExternalPaths, FocusHandle, FontWeight,
    IntoElement, KeyBinding, MouseButton, ParentElement, Role, SharedString, Styled,
    TestSupportExt, Window, div, prelude::*, px,
};
use zenkumo_instance::ClientError;
use zenkumo_instance::files::{Entry, Kind as EntryKind};

use super::manage::{Renaming, on_app};
use super::moves::Dragged;
use super::notice::{Kind, notice};
use super::{InstanceView, Main, Page, Screen, muted, unreachable};
use crate::files::{Column, Pick, Selection, Sort, child, crumbs, deleting, parent, sorted};
use crate::overview::no_room;
use crate::words::{modified, size};

gpui_kit::actions!(
    files,
    [
        /// Open the selected folder.
        OpenSelected,
        /// Go up to the folder this one is in.
        GoUp,
        /// Select the next row.
        SelectNext,
        /// Select the row before.
        SelectPrevious,
        /// Add the next row to the selection.
        ExtendNext,
        /// Add the row before to the selection.
        ExtendPrevious,
        /// Rename the selected row in place.
        Rename,
        /// Delete the selected rows, after asking.
        DeleteSelected,
        /// Leave a rename unfinished.
        CancelRename
    ]
);

/// The key context of the Files page's list.
const CONTEXT: &str = "Files";

pub(super) fn bind_keys(cx: &mut App) {
    cx.bind_keys([
        KeyBinding::new("enter", OpenSelected, Some(CONTEXT)),
        KeyBinding::new("backspace", GoUp, Some(CONTEXT)),
        KeyBinding::new("down", SelectNext, Some(CONTEXT)),
        KeyBinding::new("up", SelectPrevious, Some(CONTEXT)),
        KeyBinding::new("shift-down", ExtendNext, Some(CONTEXT)),
        KeyBinding::new("shift-up", ExtendPrevious, Some(CONTEXT)),
        KeyBinding::new("f2", Rename, Some(CONTEXT)),
        KeyBinding::new("delete", DeleteSelected, Some(CONTEXT)),
        #[cfg(target_os = "macos")]
        KeyBinding::new("cmd-backspace", DeleteSelected, Some(CONTEXT)),
        KeyBinding::new("escape", CancelRename, Some(CONTEXT)),
    ]);
}

/// The folder shown, and what the Instance last said is in it.
pub(super) struct Browser {
    pub folder: String,
    /// The folder's folders and files in `sort` order, once listed.
    pub listing: Option<Vec<Entry>>,
    pub sort: Sort,
    /// The selected rows.
    pub selection: Selection,
    /// Why the folder could not be listed.
    pub problem: Option<String>,
    /// The row being renamed.
    pub renaming: Option<Renaming>,
    /// The row to select once the folder is listed again.
    pub then_select: Option<String>,
    /// The Delete under way in this folder, if any (#267).
    pub deleting: Option<Deleting>,
    /// What the last Delete in this folder deleted, in words.
    pub deleted: Option<String>,
}

/// The rows being deleted, greyed until the Instance answers, and how many
/// it has answered for.
pub(super) struct Deleting {
    pub names: Vec<String>,
    pub done: usize,
}

impl Default for Browser {
    fn default() -> Self {
        Browser {
            folder: "/".to_owned(),
            listing: None,
            sort: Sort::default(),
            selection: Selection::default(),
            problem: None,
            renaming: None,
            then_select: None,
            deleting: None,
            deleted: None,
        }
    }
}

pub(super) fn render(
    main: &Main,
    focus: &FocusHandle,
    address: &str,
    cx: &mut Context<InstanceView>,
) -> AnyElement {
    let browser = &main.files;
    let mut page = v_flex()
        .id("files")
        .test_support()
        .key_context(CONTEXT)
        .track_focus(focus)
        .on_action(cx.listener(|this, _: &OpenSelected, window, cx| {
            this.open_selected(window, cx);
        }))
        .on_action(cx.listener(|this, _: &GoUp, window, cx| this.go_up(window, cx)))
        .on_action(cx.listener(|this, _: &SelectNext, _, cx| this.select_next(1, false, cx)))
        .on_action(cx.listener(|this, _: &SelectPrevious, _, cx| {
            this.select_next(-1, false, cx);
        }))
        .on_action(cx.listener(|this, _: &ExtendNext, _, cx| this.select_next(1, true, cx)))
        .on_action(cx.listener(|this, _: &ExtendPrevious, _, cx| {
            this.select_next(-1, true, cx);
        }))
        .on_action(cx.listener(|this, _: &Rename, window, cx| this.start_rename(window, cx)))
        .on_action(cx.listener(|this, _: &DeleteSelected, window, cx| {
            this.ask_delete(window, cx);
        }))
        .on_action(cx.listener(|this, _: &CancelRename, window, cx| {
            if !this.cancel_rename(window, cx) {
                cx.propagate();
            }
        }))
        .on_drop(cx.listener(|this, paths: &ExternalPaths, window, cx| {
            if let Screen::Main(main) = &this.screen {
                let folder = main.files.folder.clone();
                this.upload(paths.paths().to_vec(), folder, window, cx);
            }
        }))
        .gap_4();
    if let Some(why) = &main.unreachable {
        page = page.child(unreachable(why, main.as_of, address, main.retrying, cx));
    }
    if let Some(warning) = main.overview.as_ref().and_then(no_room) {
        page = page.child(no_room_banner(warning, cx));
    }
    page = page
        .child(actions(browser, cx))
        .child(breadcrumb(&browser.folder, cx));
    if let Some(problem) = &browser.problem {
        page = page.child(notice("files-problem", Kind::Problem, problem.clone(), cx));
    }
    if let Some(status) = delete_status(browser, cx) {
        page = page.child(status);
    }
    let Some(listing) = &browser.listing else {
        if main.unreachable.is_none() && browser.problem.is_none() {
            page = page.child(muted("Loading\u{2026}", cx));
        }
        return page.into_any_element();
    };
    page = page.child(header(browser.sort, cx));
    if listing.is_empty() {
        return page
            .child(
                div()
                    .id("empty-folder")
                    .role(Role::Status)
                    .test_support()
                    .aria_label("This folder is empty")
                    .py_6()
                    .child(muted("This folder is empty", cx)),
            )
            .into_any_element();
    }
    let mut list = v_flex()
        .id("files-list")
        .role(Role::ListBox)
        .test_support()
        .aria_label(SharedString::from(format!(
            "{}, {} item{}",
            folder_name(&browser.folder),
            listing.len(),
            if listing.len() == 1 { "" } else { "s" }
        )));
    for entry in listing {
        list = list.child(entry_row(browser, entry, cx));
    }
    if main.unreachable.is_some() {
        list = list.opacity(0.6);
    }
    page.child(list).into_any_element()
}

/// How a delete under way has got on, or what the last one deleted.
fn delete_status(browser: &Browser, cx: &mut Context<InstanceView>) -> Option<AnyElement> {
    if let Some(said) = browser
        .deleting
        .as_ref()
        .and_then(|d| deleting(d.done, d.names.len()))
    {
        return Some(
            div()
                .id("deleting")
                .role(Role::Status)
                .test_support()
                .aria_label(SharedString::from(said.clone()))
                .child(muted(said, cx))
                .into_any_element(),
        );
    }
    let done = browser.deleted.as_ref()?;
    Some(notice("files-deleted", Kind::Done, done.clone(), cx).into_any_element())
}

fn entry_row(browser: &Browser, entry: &Entry, cx: &mut Context<InstanceView>) -> AnyElement {
    let selected = browser.selection.contains(&entry.name);
    let renaming = browser
        .renaming
        .as_ref()
        .filter(|r| r.name == entry.name)
        .map(|r| &r.input);
    // A selected row takes the other selected rows along.
    let dragged = Dragged {
        from: browser.folder.clone(),
        names: if selected {
            browser.selection.names().to_vec()
        } else {
            vec![entry.name.clone()]
        },
    };
    let being_deleted = browser
        .deleting
        .as_ref()
        .is_some_and(|d| d.names.contains(&entry.name));
    row(entry, selected, renaming, being_deleted, dragged, cx).into_any_element()
}

/// Says uploads will fail for want of Storage Accounts, with a way to add one.
fn no_room_banner(why: String, cx: &mut Context<InstanceView>) -> AnyElement {
    h_flex()
        .gap_3()
        .child(
            div()
                .flex_1()
                .min_w_0()
                .child(notice("no-room", Kind::Warning, why, cx)),
        )
        .child(
            button("no-room-add")
                .icon(IconName::Plus)
                .label("Add Storage Account")
                .on_click(cx.listener(|this, _, window, cx| {
                    this.go_to(Page::StorageAccounts, window, cx);
                    this.open_account_dialog(None, window, cx);
                })),
        )
        .into_any_element()
}

/// Upload files, Upload folder, and Download.
fn actions(browser: &Browser, cx: &mut Context<InstanceView>) -> AnyElement {
    let picked = browser.selection.names();
    let delete_said = match picked {
        [] => "Delete".to_owned(),
        [one] => format!("Delete {one}"),
        many => format!("Delete {} items", many.len()),
    };
    h_flex()
        .id("files-actions")
        .role(Role::Toolbar)
        .aria_label("Files")
        .gap_2()
        .flex_wrap()
        .child(
            button("new-folder")
                .outline()
                .icon(IconName::FolderPlus)
                .label("New folder")
                .off_when(browser.listing.is_none())
                .on_click(cx.listener(|this, _, window, cx| this.new_folder(window, cx))),
        )
        .child(
            button("upload-files")
                .outline()
                .icon(IconName::Upload)
                .label("Upload files")
                .on_click(cx.listener(|this, _, window, cx| {
                    this.upload_picked(false, window, cx);
                })),
        )
        .child(
            button("upload-folder")
                .outline()
                .icon(IconName::FolderUp)
                .label("Upload folder")
                .on_click(cx.listener(|this, _, window, cx| {
                    this.upload_picked(true, window, cx);
                })),
        )
        .child(download_button(browser, cx))
        .child(
            button("move-to")
                .outline()
                .icon(IconName::FolderInput)
                .label("Move to\u{2026}")
                .off_when(picked.is_empty() || browser.listing.is_none())
                .on_click(cx.listener(|this, _, window, cx| this.ask_move(window, cx))),
        )
        .child(
            button("delete")
                .ghost()
                .icon(IconName::Trash)
                .accessibility_label(SharedString::from(delete_said))
                .tooltip("Delete")
                .off_when(picked.is_empty() || browser.listing.is_none())
                .on_click(cx.listener(|this, _, window, cx| this.ask_delete(window, cx))),
        )
        .into_any_element()
}

/// Downloads the selected rows; said with what it downloads.
fn download_button(browser: &Browser, cx: &mut Context<InstanceView>) -> AnyElement {
    let picked = browser.selection.names();
    let said = match picked {
        [] => "Download".to_owned(),
        [one] => format!("Download {one}"),
        many => format!("Download {} items", many.len()),
    };
    button("download")
        .outline()
        .icon(IconName::Download)
        .label("Download")
        .accessibility_label(SharedString::from(said))
        .off_when(picked.is_empty() || browser.listing.is_none())
        .on_click(cx.listener(|this, _, window, cx| this.download_selected(window, cx)))
        .into_any_element()
}

fn folder_name(folder: &str) -> String {
    crumbs(folder).pop().map_or_default(|(name, _)| name)
}

fn breadcrumb(folder: &str, cx: &mut Context<InstanceView>) -> AnyElement {
    let crumbs = crumbs(folder);
    let last = crumbs.len() - 1;
    let mut trail = h_flex()
        .id("breadcrumb")
        .role(Role::Navigation)
        .aria_label("Folder")
        .gap_1()
        .flex_wrap();
    for (i, (name, path)) in crumbs.into_iter().enumerate() {
        if i > 0 {
            trail = trail.child(
                Icon::new(IconName::ChevronRight)
                    .size_4()
                    .text_color(cx.theme().muted_foreground),
            );
        }
        let mut crumb = button(SharedString::from(format!("crumb-{i}")))
            .ghost()
            .label(SharedString::from(name.clone()))
            .accessibility_label(SharedString::from(name));
        if i == 0 {
            crumb = crumb.icon(IconName::HardDrive);
        }
        // The folder shown is said, not offered.
        if i == last {
            crumb = crumb.selected(true);
        }
        let into = path.clone();
        let crumb = crumb.on_click(cx.listener(move |this, _, window, cx| {
            this.open_folder(path.clone(), window, cx);
        }));
        trail = trail.child(drop_into(
            div()
                .id(SharedString::from(format!("crumb-drop-{i}")))
                .rounded_md()
                .child(crumb),
            into,
            cx,
        ));
    }
    trail.into_any_element()
}

/// The column headers, each sorting by its column.
fn header(sort: Sort, cx: &mut Context<InstanceView>) -> AnyElement {
    let column =
        |id: &'static str, title: &'static str, which: Column, cx: &mut Context<InstanceView>| {
            // Text buttons have no padding, so each title starts where its
            // column's cells do.
            let mut header = button(id).text().label(title);
            let said = if sort.column == which {
                let (icon, way) = match (which, sort.descending) {
                    (Column::Name, false) => (IconName::ArrowUp, "A to Z"),
                    (Column::Name, true) => (IconName::ArrowDown, "Z to A"),
                    (Column::Size, false) => (IconName::ArrowUp, "smallest first"),
                    (Column::Size, true) => (IconName::ArrowDown, "largest first"),
                    (Column::Modified, false) => (IconName::ArrowUp, "oldest first"),
                    (Column::Modified, true) => (IconName::ArrowDown, "newest first"),
                };
                // After the title, so the title stays put.
                header = header.child(Icon::new(icon).size_3());
                format!("{title}, {way}")
            } else {
                format!("Sort by {title}")
            };
            header
                .accessibility_label(SharedString::from(said))
                .on_click(cx.listener(move |this, _, _, cx| this.sort_by(which, cx)))
        };
    // The rows' padding and border, so the columns line up.
    h_flex()
        .px(px(9.))
        .py_2()
        .gap_3()
        .border_b_1()
        .border_color(cx.theme().border)
        .text_sm()
        .child(
            h_flex()
                .flex_1()
                .min_w_0()
                .child(column("sort-name", "Name", Column::Name, cx)),
        )
        .child(
            h_flex()
                .w(px(110.))
                .child(column("sort-size", "Size", Column::Size, cx)),
        )
        .child(h_flex().w(px(160.)).child(column(
            "sort-modified",
            "Modified",
            Column::Modified,
            cx,
        )))
        .into_any_element()
}

/// What a row shows in its Size column.
fn size_column(entry: &Entry, being_deleted: bool) -> String {
    if being_deleted {
        "Deleting\u{2026}".to_owned()
    } else if entry.kind == EntryKind::Folder {
        "\u{2014}".to_owned()
    } else {
        size(entry.size)
    }
}

fn row(
    entry: &Entry,
    selected: bool,
    renaming: Option<&Entity<InputState>>,
    being_deleted: bool,
    dragged: Dragged,
    cx: &mut Context<InstanceView>,
) -> AnyElement {
    let folder = entry.kind == EntryKind::Folder;
    let when = modified(entry.modified);
    let (what, icon) = if folder {
        ("folder".to_owned(), IconName::Folder)
    } else {
        (size(entry.size), IconName::File)
    };
    let label = if being_deleted {
        format!("{}, deleting", entry.name)
    } else {
        format!("{}, {what}, modified {when}", entry.name)
    };
    let name = entry.name.clone();
    let theme = cx.theme();
    let mut row = h_flex()
        .id(SharedString::from(format!("entry-{}", entry.name)))
        .role(Role::ListBoxOption)
        .aria_selected(selected)
        .test_support()
        .aria_label(SharedString::from(label))
        .px_2()
        .py_2()
        .gap_3()
        .rounded_md()
        .cursor_pointer()
        .hover(|s| s.bg(theme.list_hover))
        .child(
            h_flex()
                .id("name")
                .test_support()
                .flex_1()
                .min_w_0()
                .gap_2()
                .child(Icon::new(icon).size_4().text_color(theme.muted_foreground))
                .child(name_cell(entry, renaming)),
        )
        .child(
            div()
                .id("size")
                .test_support()
                .w(px(110.))
                .text_sm()
                .text_color(theme.muted_foreground)
                .child(size_column(entry, being_deleted)),
        )
        .child(
            div()
                .id("modified")
                .test_support()
                .w(px(160.))
                .text_sm()
                .text_color(theme.muted_foreground)
                .child(when),
        );
    if selected {
        row = row
            .bg(theme.list_active)
            .border_1()
            .border_color(theme.list_active_border);
    } else {
        row = row.border_1().border_color(gpui_kit::transparent_black());
    }
    if being_deleted {
        row = row.opacity(0.5);
    }
    if folder {
        row = drop_into(row, child(&dragged.from, &name), cx);
    }
    let editing = renaming.is_some();
    let right = name.clone();
    let row = row
        .on_drag(dragged, |dragged, _, _, cx| dragged.preview(cx))
        .on_mouse_down(
            MouseButton::Right,
            cx.listener(move |this, _, window, cx| {
                if let Screen::Main(main) = &this.screen
                    && !main.files.selection.contains(&right)
                {
                    this.select(&right, Pick::Only, window, cx);
                }
            }),
        )
        .on_click(cx.listener(move |this, event: &ClickEvent, window, cx| {
            // A click in the name being typed stays in it.
            if editing {
                return;
            }
            let modifiers = event.modifiers();
            let how = if modifiers.shift {
                Pick::Range
            } else if modifiers.secondary(cx) {
                Pick::Toggle
            } else {
                Pick::Only
            };
            this.select(&name, how, window, cx);
            if folder && how == Pick::Only && event.click_count() >= 2 {
                this.open_selected(window, cx);
            }
        }));
    with_menu(row, cx)
}

/// `target` taking files dropped from this computer, and rows dragged from
/// the page, into `folder`.
fn drop_into<E: InteractiveElement + 'static>(
    target: E,
    folder: String,
    cx: &mut Context<InstanceView>,
) -> E {
    let hover = cx.theme().drop_target;
    let into = folder.clone();
    target
        .drag_over::<ExternalPaths>(move |style, _, _, _| style.bg(hover))
        .drag_over::<Dragged>(move |style, _, _, _| style.bg(hover))
        .on_drop(cx.listener(move |this, paths: &ExternalPaths, window, cx| {
            this.upload(paths.paths().to_vec(), into.clone(), window, cx);
        }))
        .on_drop(cx.listener(move |this, dragged: &Dragged, window, cx| {
            this.move_rows(
                dragged.names.clone(),
                &dragged.from,
                folder.clone(),
                window,
                cx,
            );
        }))
}

/// A row's name, or the field its new name is typed in while it is renamed.
fn name_cell(entry: &Entry, renaming: Option<&Entity<InputState>>) -> AnyElement {
    match renaming {
        Some(input) => div()
            .flex_1()
            .child(
                Input::new(input)
                    .id("rename-input")
                    .small()
                    .aria_label(SharedString::from(format!("New name for {}", entry.name))),
            )
            .into_any_element(),
        None => div()
            .font_weight(FontWeight::MEDIUM)
            .overflow_hidden()
            .text_ellipsis()
            .whitespace_nowrap()
            .child(entry.name.clone())
            .into_any_element(),
    }
}

/// `row` with the menu a right-click on it opens.
fn with_menu<E: ContextMenuExt + IntoElement + 'static>(
    row: E,
    cx: &mut Context<InstanceView>,
) -> AnyElement {
    let app = cx.entity().downgrade();
    row.context_menu(move |menu, _, _| {
        menu.item(
            PopupMenuItem::new("Download\u{2026}")
                .on_click(on_app(&app, InstanceView::download_selected)),
        )
        .item(PopupMenuItem::new("Rename").on_click(on_app(&app, InstanceView::start_rename)))
        .item(PopupMenuItem::new("Move to\u{2026}").on_click(on_app(&app, InstanceView::ask_move)))
        .separator()
        .item(PopupMenuItem::new("Delete\u{2026}").on_click(on_app(&app, InstanceView::ask_delete)))
    })
    .into_any_element()
}

impl InstanceView {
    /// Lists the folder shown on the Files page.
    pub(super) fn load_files(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(client) = self.client.clone() else {
            return;
        };
        let Screen::Main(main) = &self.screen else {
            return;
        };
        let folder = main.files.folder.clone();
        cx.spawn_in(window, async move |this, cx| {
            let asked = folder.clone();
            let result = cx
                .background_spawn(async move { client.list(&asked) })
                .await;
            this.update_in(cx, |this, _, cx| {
                let Screen::Main(main) = &mut this.screen else {
                    return;
                };
                let browser = &mut main.files;
                // Another folder has been opened since.
                if browser.folder != folder {
                    return;
                }
                match result {
                    Ok(mut entries) => {
                        sorted(&mut entries, browser.sort);
                        let order = names(&entries);
                        browser.selection.keep_only(&order);
                        if let Some(name) = browser.then_select.take() {
                            browser.selection = Selection::default();
                            browser.selection.pick(&name, Pick::Only, &order);
                        }
                        browser.listing = Some(entries);
                        browser.problem = None;
                    }
                    Err(ClientError::NotFound(_)) => {
                        browser.listing = None;
                        browser.problem = Some(format!(
                            "{folder} is no longer on the drive; it may have been moved or deleted on another computer"
                        ));
                    }
                    // The Overview's next look says what is wrong, and
                    // shows the sign-in form or asks to Unlock.
                    Err(ClientError::NotSignedIn(_) | ClientError::Locked(_)) => {}
                    Err(e) => main.unreachable = Some(e.to_string()),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// Shows `folder` on the Files page and lists it.
    pub(super) fn open_folder(
        &mut self,
        folder: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Screen::Main(main) = &mut self.screen else {
            return;
        };
        if main.files.folder != folder {
            // Coming back up, the folder left is the one selected.
            let mut selection = Selection::default();
            if parent(&main.files.folder).as_deref() == Some(folder.as_str()) {
                selection.pick(&folder_name(&main.files.folder), Pick::Only, &[]);
            }
            main.files = Browser {
                folder,
                sort: main.files.sort,
                selection,
                ..Browser::default()
            };
        }
        cx.notify();
        self.load_files(window, cx);
    }

    fn select(&mut self, name: &str, how: Pick, window: &mut Window, cx: &mut Context<Self>) {
        self.files_focus.focus(window, cx);
        if let Screen::Main(main) = &mut self.screen {
            let browser = &mut main.files;
            let order = browser.listing.as_deref().map_or_default(names);
            browser.selection.pick(name, how, &order);
            cx.notify();
        }
    }

    fn select_next(&mut self, step: isize, extend: bool, cx: &mut Context<Self>) {
        let Screen::Main(main) = &mut self.screen else {
            return;
        };
        let browser = &mut main.files;
        let order = browser.listing.as_deref().map_or_default(names);
        browser.selection.step(step, extend, &order);
        cx.notify();
    }

    fn open_selected(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Screen::Main(main) = &self.screen else {
            return;
        };
        if main.files.renaming.is_some() {
            return;
        }
        let browser = &main.files;
        let Some(entry) = browser.listing.as_ref().and_then(|l| {
            l.iter()
                .find(|e| Some(e.name.as_str()) == browser.selection.cursor())
        }) else {
            return;
        };
        if entry.kind == EntryKind::Folder {
            let folder = child(&browser.folder, &entry.name);
            self.open_folder(folder, window, cx);
        }
    }

    fn go_up(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Screen::Main(main) = &self.screen else {
            return;
        };
        if let Some(up) = parent(&main.files.folder) {
            self.open_folder(up, window, cx);
        }
    }

    fn sort_by(&mut self, column: Column, cx: &mut Context<Self>) {
        let Screen::Main(main) = &mut self.screen else {
            return;
        };
        let browser = &mut main.files;
        browser.sort = browser.sort.by(column);
        if let Some(listing) = &mut browser.listing {
            sorted(listing, browser.sort);
        }
        cx.notify();
    }

    /// Whether the Files page is the one shown.
    pub(super) fn on_files(&self) -> bool {
        matches!(&self.screen, Screen::Main(m) if m.page == Page::Files)
    }
}

fn names(entries: &[Entry]) -> Vec<String> {
    entries.iter().map(|e| e.name.clone()).collect()
}
