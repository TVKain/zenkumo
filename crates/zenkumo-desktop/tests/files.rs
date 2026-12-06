//! The Files page's folder paths and order (#163).

use std::time::{Duration, SystemTime};

use zenkumo_desktop::files::{
    Column, Pick, Selection, Sort, child, crumbs, deleted, deleting, parent, sorted,
};
use zenkumo_instance::files::{Entry, Kind};

fn entry(name: &str, kind: Kind, size: u64, age_secs: u64) -> Entry {
    Entry {
        name: name.into(),
        kind,
        size,
        modified: SystemTime::UNIX_EPOCH + Duration::from_secs(1_000_000 - age_secs),
    }
}

fn listing() -> Vec<Entry> {
    vec![
        entry("b.txt", Kind::File, 300, 10),
        entry("Zoo", Kind::Folder, 0, 5),
        entry("a.txt", Kind::File, 20, 30),
        entry("apples", Kind::Folder, 0, 50),
        entry("C.txt", Kind::File, 1, 20),
    ]
}

fn names(sort: Sort) -> Vec<String> {
    let mut entries = listing();
    sorted(&mut entries, sort);
    entries.into_iter().map(|e| e.name).collect()
}

#[test]
fn folders_come_first_then_names_whatever_their_case() {
    assert_eq!(
        names(Sort::default()),
        ["apples", "Zoo", "a.txt", "b.txt", "C.txt"]
    );
}

#[test]
fn a_header_sorts_by_its_column_and_again_reverses_it() {
    let by_size = Sort::default().by(Column::Size);
    assert_eq!(names(by_size), ["apples", "Zoo", "C.txt", "a.txt", "b.txt"]);
    assert_eq!(
        names(by_size.by(Column::Size)),
        ["Zoo", "apples", "b.txt", "a.txt", "C.txt"]
    );
    // Newest first is what a click on Modified is for.
    assert_eq!(
        names(Sort::default().by(Column::Modified)),
        ["Zoo", "apples", "b.txt", "C.txt", "a.txt"]
    );
    assert_eq!(
        names(Sort::default().by(Column::Name)),
        ["Zoo", "apples", "C.txt", "b.txt", "a.txt"]
    );
}

#[test]
fn a_folder_has_its_children_parent_and_crumbs() {
    assert_eq!(child("/", "Photos"), "/Photos");
    assert_eq!(child("/Photos", "Summer"), "/Photos/Summer");
    assert_eq!(parent("/Photos/Summer").as_deref(), Some("/Photos"));
    assert_eq!(parent("/Photos").as_deref(), Some("/"));
    assert_eq!(parent("/"), None);
    assert_eq!(crumbs("/"), [("Virtual Drive".to_owned(), "/".to_owned())]);
    assert_eq!(
        crumbs("/Photos/Summer"),
        [
            ("Virtual Drive".to_owned(), "/".to_owned()),
            ("Photos".to_owned(), "/Photos".to_owned()),
            ("Summer".to_owned(), "/Photos/Summer".to_owned()),
        ]
    );
}

#[test]
fn a_recent_change_is_said_by_how_long_ago_and_an_older_one_by_its_date() {
    use zenkumo_desktop::words::modified;
    let now = SystemTime::now();
    assert_eq!(modified(now), "just now");
    assert_eq!(modified(now - Duration::from_hours(3 * 24)), "3 days ago");
    // 01:00 on 2024-02-29, a leap day, in UTC.
    let leap = SystemTime::UNIX_EPOCH
        + Duration::from_hours(1_709_164_800 / 3600)
        + Duration::from_hours(1);
    assert_eq!(modified(leap), "2024-02-29");
}

#[test]
fn keeping_both_numbers_the_name_before_its_extension() {
    use zenkumo_desktop::files::kept_both;
    assert_eq!(kept_both("notes.txt", 1), "notes (1).txt");
    assert_eq!(kept_both("archive.tar.gz", 2), "archive.tar (2).gz");
    assert_eq!(kept_both("Photos", 1), "Photos (1)");
    assert_eq!(kept_both(".bashrc", 1), ".bashrc (1)");
}

fn order() -> Vec<String> {
    ["A", "B", "C", "D", "E"].map(String::from).to_vec()
}

fn picked(selection: &Selection) -> Vec<&str> {
    selection.names().iter().map(String::as_str).collect()
}

#[test]
fn a_click_selects_one_row_and_ctrl_click_adds_or_takes_away() {
    let order = order();
    let mut s = Selection::default();
    s.pick("B", Pick::Only, &order);
    assert_eq!(picked(&s), ["B"]);
    s.pick("D", Pick::Toggle, &order);
    assert_eq!(picked(&s), ["B", "D"]);
    s.pick("B", Pick::Toggle, &order);
    assert_eq!(picked(&s), ["D"]);
    assert_eq!(s.cursor(), Some("B"));
    s.pick("A", Pick::Only, &order);
    assert_eq!(picked(&s), ["A"]);
}

#[test]
fn shift_click_selects_the_rows_between() {
    let order = order();
    let mut s = Selection::default();
    s.pick("B", Pick::Only, &order);
    s.pick("D", Pick::Range, &order);
    assert_eq!(picked(&s), ["B", "C", "D"]);
    // From the same anchor, the other way.
    s.pick("A", Pick::Range, &order);
    assert_eq!(picked(&s), ["A", "B"]);
    assert_eq!(s.cursor(), Some("A"));
}

#[test]
fn the_arrow_keys_move_and_shift_extends() {
    let order = order();
    let mut s = Selection::default();
    // Nothing selected: the first row.
    s.step(1, false, &order);
    assert_eq!(picked(&s), ["A"]);
    s.step(1, false, &order);
    assert_eq!(picked(&s), ["B"]);
    s.step(1, true, &order);
    s.step(1, true, &order);
    assert_eq!(picked(&s), ["B", "C", "D"]);
    s.step(-1, true, &order);
    assert_eq!(picked(&s), ["B", "C"]);
    // Past the end stays on the last row.
    s.step(9, false, &order);
    assert_eq!(picked(&s), ["E"]);
}

#[test]
fn rows_gone_from_the_folder_are_no_longer_selected() {
    let order = order();
    let mut s = Selection::default();
    s.pick("B", Pick::Only, &order);
    s.pick("D", Pick::Range, &order);
    s.keep_only(&["A".to_owned(), "C".to_owned()]);
    assert_eq!(picked(&s), ["C"]);
    assert_eq!(s.cursor(), None);
}

#[test]
fn a_delete_of_several_items_says_how_far_it_has_got() {
    assert_eq!(deleting(0, 1), None, "the greyed row says enough");
    assert_eq!(deleting(0, 40).as_deref(), Some("Deleting 1 of 40"));
    assert_eq!(deleting(2, 40).as_deref(), Some("Deleting 3 of 40"));
    assert_eq!(deleting(40, 40).as_deref(), Some("Deleting 40 of 40"));
}

#[test]
fn a_finished_delete_says_what_it_deleted() {
    let names = |n: &[&str]| n.iter().map(|&s| s.to_owned()).collect::<Vec<_>>();
    assert_eq!(deleted(&[]), None);
    assert_eq!(
        deleted(&names(&["a.txt"])).as_deref(),
        Some("Deleted a.txt")
    );
    assert_eq!(
        deleted(&names(&["a", "b", "c"])).as_deref(),
        Some("Deleted 3 items")
    );
}
