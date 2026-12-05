//! The app in the background (#139): what it tells the user while its
//! window is closed, and what its tray says, from what it sees of the
//! Instance each time it looks.

use std::time::{Duration, Instant};

use zenkumo_core::{LastScrub, StorageAccountState};
use zenkumo_instance::{Client, ClientError};

use crate::overview::{Loaded, load};

/// How long the Instance can be out of reach before the user is told: a
/// restart or a laptop waking up should pass unremarked.
pub const UNREACHABLE_FOR: Duration = Duration::from_secs(60);

/// What the Instance said when the app looked.
#[derive(Debug, Clone)]
pub enum Seen {
    Ready(Snapshot),
    /// The Instance answered, but its Virtual Drive is locked.
    Locked,
    /// It did not answer.
    Unreachable,
}

/// The parts of an unlocked Instance's state the user is told about.
#[derive(Debug, Clone, Default)]
pub struct Snapshot {
    /// Each Storage Account by name, and its state.
    pub accounts: Vec<(String, StorageAccountState)>,
    pub under_replicated_files: u64,
    pub last_scrub: Option<LastScrub>,
}

/// Looks at the Instance through `client`. `None` when what it said is
/// nothing to tell: this computer was signed out, which the window says.
#[must_use]
pub fn look(client: &Client) -> Option<Seen> {
    match load(client) {
        Ok(Loaded::Locked) => Some(Seen::Locked),
        Ok(Loaded::Ready(overview)) => Some(Seen::Ready(Snapshot {
            accounts: overview
                .accounts
                .into_iter()
                .map(|a| (a.name, a.state))
                .collect(),
            under_replicated_files: overview.under_replicated_files,
            last_scrub: overview.last_scrub,
        })),
        Err(ClientError::NotSignedIn(_)) => None,
        Err(_) => Some(Seen::Unreachable),
    }
}

/// A desktop notification.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Notice {
    pub title: String,
    pub body: String,
}

impl Notice {
    fn new(title: impl Into<String>, body: impl Into<String>) -> Notice {
        Notice {
            title: title.into(),
            body: body.into(),
        }
    }
}

/// What the app has seen so far. Only a change is told: whatever is
/// already so when the app starts shows in the tray but is not announced.
#[derive(Debug, Default)]
pub struct Watch {
    last: Option<Snapshot>,
    locked: bool,
    /// When the Instance stopped answering, while it does not.
    unreachable_since: Option<Instant>,
    /// Whether the user was told it stopped answering.
    told_unreachable: bool,
}

impl Watch {
    /// Takes in what was `seen` at `now`, and says what to tell the user.
    pub fn saw(&mut self, seen: Seen, now: Instant) -> Vec<Notice> {
        let mut notices = Vec::new();
        if let Seen::Unreachable = seen {
            let since = *self.unreachable_since.get_or_insert(now);
            if !self.told_unreachable && now.duration_since(since) > UNREACHABLE_FOR {
                self.told_unreachable = true;
                notices.push(Notice::new(
                    "Can't reach the Instance",
                    "It hasn't answered for over a minute, so the drive can't open files.",
                ));
            }
            return notices;
        }
        self.unreachable_since = None;
        if std::mem::take(&mut self.told_unreachable) {
            notices.push(Notice::new(
                "The Instance is reachable again",
                "The drive can open files again.",
            ));
        }
        match seen {
            Seen::Locked => self.locked = true,
            Seen::Ready(now_seen) => {
                self.locked = false;
                if let Some(before) = &self.last {
                    notices.extend(changed_accounts(before, &now_seen));
                    notices.extend(new_scrub(before, &now_seen));
                }
                self.last = Some(now_seen);
            }
            Seen::Unreachable => unreachable!("handled above"),
        }
        notices
    }

    /// Whether the tray icon should get its dot.
    #[must_use]
    pub fn needs_attention(&self) -> bool {
        self.told_unreachable
            || self.locked
            || self
                .last
                .as_ref()
                .is_some_and(|s| unavailable(s) > 0 || s.under_replicated_files > 0)
    }

    /// The tray menu's first line: the most pressing thing, or that all is
    /// well.
    #[must_use]
    pub fn status_line(&self) -> String {
        if self.told_unreachable {
            return "Can't reach the Instance".into();
        }
        if self.locked {
            return "The drive is locked".into();
        }
        let Some(last) = &self.last else {
            return "Zenkumo".into();
        };
        match (unavailable(last), last.under_replicated_files) {
            (1, _) => "1 Storage Account Unavailable".into(),
            (n @ 2.., _) => format!("{n} Storage Accounts Unavailable"),
            (0, 1) => "1 file Under-replicated".into(),
            (0, n @ 2..) => format!("{n} files Under-replicated"),
            (0, 0) => "All Storage Accounts Available".into(),
        }
    }
}

/// What the tray says of every remembered Instance at once (#201): its
/// first line and whether the icon gets its dot.
///
/// With one Instance, its own line; with several, the one needing
/// attention named, or how many do, or that all is well.
#[must_use]
pub fn summary(watches: &[(String, &Watch)]) -> (String, bool) {
    match watches {
        [] => ("Zenkumo".into(), false),
        [(_, watch)] => (watch.status_line(), watch.needs_attention()),
        _ => {
            let needing: Vec<_> = watches
                .iter()
                .filter(|(_, w)| w.needs_attention())
                .collect();
            match needing.as_slice() {
                [] if watches.iter().all(|(_, w)| w.last.is_some()) => {
                    ("All Storage Accounts Available".into(), false)
                }
                [] => ("Zenkumo".into(), false),
                [(label, watch)] => (format!("{label}: {}", watch.status_line()), true),
                more => (format!("{} Instances need attention", more.len()), true),
            }
        }
    }
}

/// `notice` as told of the Instance named `label`, with several kept: the
/// title says which.
#[must_use]
pub fn of_instance(notice: Notice, label: &str) -> Notice {
    Notice {
        title: format!("{label}: {}", notice.title),
        body: notice.body,
    }
}

fn unavailable(snapshot: &Snapshot) -> usize {
    snapshot
        .accounts
        .iter()
        .filter(|(_, state)| *state == StorageAccountState::Unavailable)
        .count()
}

/// A Storage Account that has become Unavailable, or come back.
fn changed_accounts(before: &Snapshot, now: &Snapshot) -> Vec<Notice> {
    let was = |name: &str| {
        before
            .accounts
            .iter()
            .find(|(n, _)| n == name)
            .map(|(_, state)| *state)
    };
    let mut notices = Vec::new();
    for (name, state) in &now.accounts {
        let Some(was) = was(name) else { continue };
        let (gone, back) = (
            was != StorageAccountState::Unavailable && *state == StorageAccountState::Unavailable,
            was == StorageAccountState::Unavailable && *state != StorageAccountState::Unavailable,
        );
        if gone {
            notices.push(Notice::new(
                format!("Storage Account {name} is Unavailable"),
                "Its Replicas can't be read until it is back; files with a Replica elsewhere still open.",
            ));
        } else if back {
            notices.push(Notice::new(
                format!("Storage Account {name} is Available again"),
                "Its Replicas can be read again.",
            ));
        }
    }
    notices
}

/// A Scrub that ran since the last look and found problems.
fn new_scrub(before: &Snapshot, now: &Snapshot) -> Option<Notice> {
    let at = |s: &Snapshot| s.last_scrub.as_ref().map(|l| l.at);
    let scrub = now.last_scrub.as_ref()?;
    if at(before) >= Some(scrub.at) {
        return None;
    }
    let (missing, corrupt) = (scrub.report.missing, scrub.report.corrupt);
    let found = match (missing, corrupt) {
        (0, 0) => return None,
        (m, 0) => format!("{} missing.", replicas_were(m)),
        (0, c) => format!("{} corrupt.", replicas_were(c)),
        (m, c) => format!("{} missing and {c} corrupt.", replicas_were(m)),
    };
    Some(Notice::new(
        "Scrub found problems",
        format!("{found} Run a Repair to bring every file back to the Replication Factor."),
    ))
}

fn replicas_were(n: u64) -> String {
    if n == 1 {
        "1 Replica was".into()
    } else {
        format!("{n} Replicas were")
    }
}
