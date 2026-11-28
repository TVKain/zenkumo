//! What the Overview shows: the drive's health at a glance.

use zenkumo_core::{LastScrub, StorageAccountState};
use zenkumo_instance::admin::{Admin, Done};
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
    pub room: Room,
}

/// What the Instance gave when asked for the Overview.
#[derive(Debug, Clone)]
pub enum Loaded {
    /// It serves nothing until it is unlocked with the Passphrase.
    Locked,
    Ready(Overview),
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
    Ok(Loaded::Ready(Overview {
        replication_factor: status.replication_factor,
        under_replicated_files: status.under_replicated_files,
        last_scrub: status.last_scrub,
        storage_accounts: accounts.len(),
        room,
    }))
}
