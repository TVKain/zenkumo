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

/// `name` numbered `n`, as a copy kept next to one of the same name:
/// `notes.txt` is `notes (1).txt`, and `Photos` is `Photos (1)`.
#[must_use]
pub fn kept_both(name: &str, n: u32) -> String {
    match name.rfind('.').filter(|&dot| dot > 0) {
        Some(dot) => format!("{} ({n}){}", &name[..dot], &name[dot..]),
        None => format!("{name} ({n})"),
    }
}

/// How a click picks a row.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Pick {
    /// That row alone.
    Only,
    /// Ctrl- or ⌘-click: adds the row, or takes it away.
    Toggle,
    /// Shift-click: the rows from the anchor to this one.
    Range,
}

/// The selected rows of a folder, the row the keys act on (the cursor),
/// and the row a Shift range starts from (the anchor).
#[derive(Debug, Clone, Default)]
pub struct Selection {
    names: Vec<String>,
    cursor: Option<String>,
    anchor: Option<String>,
}

impl Selection {
    /// The selected names, in the folder's order once picked by range and
    /// in the order picked otherwise.
    #[must_use]
    pub fn names(&self) -> &[String] {
        &self.names
    }

    #[must_use]
    pub fn contains(&self, name: &str) -> bool {
        self.names.iter().any(|n| n == name)
    }

    /// The row Enter opens and the arrows move from.
    #[must_use]
    pub fn cursor(&self) -> Option<&str> {
        self.cursor.as_deref()
    }

    /// Picks `name` as `how` says; `order` is the rows as listed.
    pub fn pick(&mut self, name: &str, how: Pick, order: &[String]) {
        match how {
            Pick::Only => {
                self.names = vec![name.to_owned()];
                self.anchor = Some(name.to_owned());
            }
            Pick::Toggle => {
                if self.contains(name) {
                    self.names.retain(|n| n != name);
                } else {
                    self.names.push(name.to_owned());
                }
                self.anchor = Some(name.to_owned());
            }
            Pick::Range => {
                let anchor = self.anchor.clone().unwrap_or_else(|| name.to_owned());
                self.names = between(&anchor, name, order);
                self.anchor = Some(anchor);
            }
        }
        self.cursor = Some(name.to_owned());
    }

    /// Moves the cursor `by` rows, selecting that row alone or, with
    /// `extend`, the rows from the anchor to it.
    pub fn step(&mut self, by: isize, extend: bool, order: &[String]) {
        if order.is_empty() {
            return;
        }
        let at = self
            .cursor
            .as_ref()
            .and_then(|c| order.iter().position(|n| n == c));
        let next = match at {
            None => 0,
            Some(i) => i.saturating_add_signed(by).min(order.len() - 1),
        };
        let how = if extend && at.is_some() {
            Pick::Range
        } else {
            Pick::Only
        };
        self.pick(&order[next], how, order);
    }

    /// Forgets the rows no longer among `names`.
    pub fn keep_only(&mut self, names: &[String]) {
        let there = |n: &String| names.contains(n);
        self.names.retain(there);
        if !self.cursor.as_ref().is_some_and(there) {
            self.cursor = None;
        }
        if !self.anchor.as_ref().is_some_and(there) {
            self.anchor = None;
        }
    }
}

/// The rows from `a` to `b` in `order`, either way round.
fn between(a: &str, b: &str, order: &[String]) -> Vec<String> {
    let at = |name: &str| order.iter().position(|n| n == name);
    match (at(a), at(b)) {
        (Some(i), Some(j)) => order[i.min(j)..=i.max(j)].to_vec(),
        _ => vec![b.to_owned()],
    }
}

/// How far a Delete of `of` items has got, once it is worth saying: with
/// one item, the greyed row says enough.
#[must_use]
pub fn deleting(done: usize, of: usize) -> Option<String> {
    (of > 1).then(|| format!("Deleting {} of {of}", (done + 1).min(of)))
}

/// What a Delete deleted, by name when it was one item.
#[must_use]
pub fn deleted(names: &[String]) -> Option<String> {
    match names {
        [] => None,
        [one] => Some(format!("Deleted {one}")),
        many => Some(format!("Deleted {} items", many.len())),
    }
}
