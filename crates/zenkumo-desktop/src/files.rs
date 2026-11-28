//! The Files page's folder paths and order (#163).

use std::cmp::Ordering;

use zenkumo_instance::files::{Entry, Kind};

/// A column of the Files page that its header sorts by.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Column {
    Name,
    Size,
    Modified,
}

/// How the Files page orders a folder: folders first, then by a column.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Sort {
    pub column: Column,
    pub descending: bool,
}

impl Default for Sort {
    fn default() -> Self {
        Sort {
            column: Column::Name,
            descending: false,
        }
    }
}

impl Sort {
    /// What a click on `column`'s header makes it: the same column the
    /// other way round, or another column its natural way (newest first
    /// for Modified, A to Z and smallest first otherwise).
    #[must_use]
    pub fn by(self, column: Column) -> Sort {
        if column == self.column {
            Sort {
                column,
                descending: !self.descending,
            }
        } else {
            Sort {
                column,
                descending: column == Column::Modified,
            }
        }
    }
}

/// Orders `entries` by `sort`, folders always first.
pub fn sorted(entries: &mut [Entry], sort: Sort) {
    entries.sort_by(|a, b| {
        let folders_first = (a.kind != Kind::Folder).cmp(&(b.kind != Kind::Folder));
        let by_column = match sort.column {
            Column::Name => Ordering::Equal,
            Column::Size => a.size.cmp(&b.size),
            Column::Modified => a.modified.cmp(&b.modified),
        }
        .then_with(|| by_name(a, b));
        folders_first.then(if sort.descending {
            by_column.reverse()
        } else {
            by_column
        })
    });
}

fn by_name(a: &Entry, b: &Entry) -> Ordering {
    a.name
        .to_lowercase()
        .cmp(&b.name.to_lowercase())
        .then_with(|| a.name.cmp(&b.name))
}

/// The path of `name` in `folder`.
#[must_use]
pub fn child(folder: &str, name: &str) -> String {
    format!("{}/{name}", folder.trim_end_matches('/'))
}

/// The folder `folder` is in, or `None` for the top of the drive.
#[must_use]
pub fn parent(folder: &str) -> Option<String> {
    let trimmed = folder.trim_end_matches('/');
    let (up, _) = trimmed.rsplit_once('/')?;
    Some(if up.is_empty() { "/" } else { up }.to_owned())
}

/// The breadcrumb to `folder`: each folder on the way, by name and path,
/// from the top of the drive.
#[must_use]
pub fn crumbs(folder: &str) -> Vec<(String, String)> {
    let mut path = String::new();
    let mut crumbs = vec![("Virtual Drive".to_owned(), "/".to_owned())];
    for name in folder.split('/').filter(|s| !s.is_empty()) {
        path = format!("{path}/{name}");
        crumbs.push((name.to_owned(), path.clone()));
    }
    crumbs
}
