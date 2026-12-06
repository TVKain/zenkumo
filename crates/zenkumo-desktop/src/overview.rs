//! What the Overview shows: the drive's health at a glance.

use std::time::{Duration, SystemTime};

use zenkumo_core::{LastScrub, StorageAccountState};
use zenkumo_instance::admin::{Account, Admin, Done};
use zenkumo_instance::{Client, ClientError};

/// How many more bytes new Replicas can go to right now, over every
/// Available Storage Account.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Room {
    /// An Available Storage Account has no Capacity Cap on an unmetered
    /// Provider.
    Unlimited,
    Bytes(u64),
}

#[derive(Debug, Clone)]
pub struct Overview {
    pub replication_factor: u32,
    pub under_replicated_files: u64,
    pub last_scrub: Option<LastScrub>,
    pub storage_accounts: usize,
    pub available_accounts: usize,
    pub full_accounts: usize,
    pub unavailable_accounts: usize,
    pub taken_over_accounts: usize,
    pub room: Room,
    /// Every Storage Account, for the Storage Accounts page.
    pub accounts: Vec<Account>,
    /// The Scrub, Repair or Drain running on the Instance, if any, and how
    /// far it has got.
    pub upkeep: Option<zenkumo_instance::Upkeep>,
    /// The Instance keeps the Passphrase and unlocks itself at every start
    /// (ADR 0014).
    pub unlocks_itself: bool,
    /// Blobs of Garbage the Instance has still to delete (#267).
    pub garbage_left: u64,
}

/// What the Instance gave when asked for the Overview.
#[derive(Debug, Clone)]
pub enum Loaded {
    /// It serves nothing until it is unlocked with the Passphrase.
    Locked,
    Ready(Box<Overview>),
}

/// Asks the Instance for everything the Overview shows.
pub fn load(client: &Client) -> Result<Loaded, ClientError> {
    let status = match client.status() {
        Ok(status) => status,
        Err(ClientError::Locked(_)) => return Ok(Loaded::Locked),
        Err(e) => return Err(e),
    };
    let accounts = match client.admin(&Admin::Accounts) {
        Ok(Done::Accounts { accounts }) => accounts,
        Ok(_) => Vec::new(),
        Err(ClientError::Locked(_)) => return Ok(Loaded::Locked),
        Err(e) => return Err(e),
    };
    let room = accounts
        .iter()
        .filter(|a| a.state == StorageAccountState::Available)
        .try_fold(0u64, |total, a| a.room.map(|r| total.saturating_add(r)))
        .map_or(Room::Unlimited, Room::Bytes);
    let count = |state| accounts.iter().filter(|a| a.state == state).count();
    Ok(Loaded::Ready(Box::new(Overview {
        replication_factor: status.replication_factor,
        under_replicated_files: status.under_replicated_files,
        last_scrub: status.last_scrub,
        storage_accounts: accounts.len(),
        available_accounts: count(StorageAccountState::Available),
        full_accounts: count(StorageAccountState::Full),
        unavailable_accounts: count(StorageAccountState::Unavailable),
        taken_over_accounts: count(StorageAccountState::TakenOver),
        room,
        accounts,
        upkeep: status.upkeep,
        unlocks_itself: status.unlocks_itself,
        garbage_left: status.garbage_left,
    })))
}

/// How long after the last Scrub a Scrub is overdue: the Instance Scrubs
/// weekly, and a day more allows for when it was last checked.
const SCRUB_OVERDUE: Duration = Duration::from_hours(8 * 24);

/// Why every upload will fail, if it will: each Replica of a file goes to
/// a different Available Storage Account, and too few are Available.
#[must_use]
pub fn no_room(overview: &Overview) -> Option<String> {
    let needed = overview.replication_factor as usize;
    let have = overview.available_accounts;
    (have < needed).then(|| {
        format!(
            "Uploads will fail: each file needs {needed} Storage Account{} with room; {have} {} room",
            if needed == 1 { "" } else { "s" },
            if have == 1 { "has" } else { "have" },
        )
    })
}

/// Everything about the drive that needs the user, in words, as of `now`.
#[must_use]
pub fn attention(overview: &Overview, now: SystemTime) -> Vec<String> {
    let mut said: Vec<String> = no_room(overview).into_iter().collect();
    if overview.under_replicated_files > 0 {
        said.push(format!(
            "{}: Repair puts the missing Replicas back",
            are(overview.under_replicated_files, "file", "Under-replicated")
        ));
    }
    let accounts = [
        (
            overview.unavailable_accounts,
            "Unavailable: their Replicas cannot be reached",
        ),
        (
            overview.full_accounts,
            "Full: new Replicas go to the others",
        ),
        (
            overview.taken_over_accounts,
            "Taken Over by another Instance: nothing more is written to it",
        ),
    ];
    for (n, what) in accounts {
        if n > 0 {
            said.push(are(n as u64, "Storage Account", what));
        }
    }
    match &overview.last_scrub {
        None => said.push("The drive has never been Scrubbed".to_owned()),
        Some(last) => {
            let since = now.duration_since(last.at).unwrap_or_default();
            if since > SCRUB_OVERDUE {
                said.push(format!(
                    "No Scrub for {} days: the Instance Scrubs weekly, so it may not be looking after the drive",
                    since.as_secs() / 86_400
                ));
            }
        }
    }
    said
}

/// `1 file is X`, `3 files are X`.
fn are(n: u64, thing: &str, what: &str) -> String {
    if n == 1 {
        format!("1 {thing} is {what}")
    } else {
        format!("{n} {thing}s are {what}")
    }
}
