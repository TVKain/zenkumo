//! The Files page's folder paths and order (#163).

use std::time::{Duration, SystemTime};

use zenkumo_desktop::files::{Column, Sort, child, crumbs, parent, sorted};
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
