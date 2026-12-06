//! Changing how many channels a Discord Storage Account has (#286).
//!
//! Raising the count makes more channels at once. Lowering it marks the
//! newest channels but home as leaving, in the account's stored login:
//! they take no new Chunks, and a Move carries the Chunks on them over to
//! the channels left, as upkeep, a Chunk at a time (ADR 0016). Each is
//! uploaded again to the same account and its Locator updated; its old
//! message goes with the channel. Once no Chunk of the drive is left on
//! them and no upload to the account is under way, the channels are
//! deleted: Discord cannot undo that.
//!
//! What is left to move is read from the Catalog, so a Move carries on
//! after a restart.

use std::collections::{HashSet, VecDeque};
use std::fmt;
use std::sync::Arc;

use super::Drive;
use super::in_steps::{MoveTurnDone, Prepared, Progress, UpkeepTurn, UpkeepTurnDone};
use super::reach::Hold;
use crate::catalog::{HeldReplica, ReplicaRef};
use crate::provider::DISCORD_MAX_CHANNELS;
use crate::{Error, Result};

/// A Move under way, from [`Drive::begin_move`].
pub struct MoveInProgress {
    account_id: i64,
    name: String,
    /// The channels being retired.
    channels: u32,
    /// Replicas still to move.
    replicas: VecDeque<HeldReplica>,
    total: u64,
    moved: u64,
    /// The channels are deleted: nothing is left.
    retired: bool,
}

impl fmt::Debug for MoveInProgress {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("MoveInProgress")
            .field("account", &self.name)
            .field("replicas_left", &self.replicas.len())
            .finish_non_exhaustive()
    }
}

impl MoveInProgress {
    /// The Storage Account whose channels are being retired.
    #[must_use]
    pub fn account(&self) -> &str {
        &self.name
    }

    /// How many channels are being retired.
    #[must_use]
    pub fn channels(&self) -> u32 {
        self.channels
    }

    /// Chunks moved off the channels so far, of those found to move.
    #[must_use]
    pub fn progress(&self) -> Progress {
        Progress {
            done: self.moved,
            of: self.total.max(self.moved),
        }
    }

    /// Whether every Chunk is moved and it waits only for uploads still
    /// under way to the account.
    #[must_use]
    pub fn waits_for_uploads(&self) -> bool {
        self.replicas.is_empty()
    }
}

/// What a Move did.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct MoveReport {
    pub account: String,
    /// Channels deleted.
    pub channels: u32,
    /// Chunks moved off them.
    pub moved: u64,
}

impl Drive {
    /// Has the Discord Storage Account `name` use `channels` channels:
    /// more are made at once; fewer leaves the newest but home to be
    /// retired by a Move, as upkeep.
    pub fn set_channels(&mut self, name: &str, channels: u32) -> Result<()> {
        if !(1..=DISCORD_MAX_CHANNELS).contains(&channels) {
            return Err(Error::InvalidChannelCount {
                channels,
                max: DISCORD_MAX_CHANNELS,
            });
        }
        let index = self.storage_account_index(name)?;
        let login = self.accounts[index]
            .login()
            .clone()
            .with_channels(channels)?;
        self.relogin(index, login)
    }

    /// Whether a Storage Account has channels being retired.
    #[must_use]
    pub fn move_pending(&self) -> bool {
        self.accounts.iter().any(|a| retiring(a.login()) > 0)
    }

    /// The next Move to make; `None` if no channels are being retired.
    pub fn begin_move(&mut self) -> Result<Option<MoveInProgress>> {
        let Some(account) = self.accounts.iter().find(|a| retiring(a.login()) > 0) else {
            return Ok(None);
        };
        let (account_id, name, channels) = (
            account.id,
            account.name().to_owned(),
            retiring(account.login()),
        );
        let replicas = self.retiring_replicas(account_id)?;
        Ok(Some(MoveInProgress {
            account_id,
            name,
            channels,
            total: replicas.len() as u64,
            replicas: replicas.into(),
            moved: 0,
            retired: false,
        }))
    }

    /// Takes `moving`'s next step. Returns whether any is left.
    pub fn move_step(&mut self, moving: &mut MoveInProgress) -> Result<bool> {
        match self.prepare_move_step(moving)? {
            Prepared::Done(more) => Ok(more),
            Prepared::Reach(turn) => self.record_move_step(moving, turn.run()),
        }
    }

    /// Prepares `moving`'s next step: a Chunk to move, or, once none is
    /// left and no upload to the account is under way, the channels to
    /// delete; either is a turn to run without the Drive.
    pub fn prepare_move_step(&mut self, moving: &mut MoveInProgress) -> Result<Prepared> {
        let Some(account) = self.storage_account(moving.account_id).cloned() else {
            return Ok(Prepared::Done(false));
        };
        if moving.retired || retiring(account.login()) == 0 {
            return Ok(Prepared::Done(false));
        }
        while let Some(replica) = moving.replicas.pop_front() {
            let at = self.catalog.replica_locator(ReplicaRef {
                chunk_id: &replica.chunk_id,
                account_id: account.id,
            })?;
            // Gone with its file, or taken back with its channel.
            let holders = self.catalog.holders_of(&replica.chunk_id)?;
            if !holders.contains(&account.id) || !account.login().retiring(at.as_ref()) {
                continue;
            }
            // This account's Replica is read first; another's will do.
            let mut sources = vec![account.id];
            sources.extend(holders.into_iter().filter(|&h| h != account.id));
            moving.replicas.push_front(replica);
            let chunk_id = &moving.replicas[0].chunk_id;
            return Ok(Prepared::Reach(UpkeepTurn::moving(
                chunk_id.clone(),
                Arc::clone(&account),
                self.sources(chunk_id, &sources),
                Hold::new(&self.pins, chunk_id),
            )));
        }
        // Any a Put placed there before the channels were marked, and
        // finished since.
        moving.replicas = self.retiring_replicas(account.id)?.into();
        moving.total += moving.replicas.len() as u64;
        if !moving.replicas.is_empty() || self.uploading_to(account.id)? {
            return Ok(Prepared::Done(true));
        }
        Ok(Prepared::Reach(UpkeepTurn::retiring(account)))
    }

    /// Records what `moving`'s turn did. Returns whether any step is left.
    pub fn record_move_step(
        &mut self,
        moving: &mut MoveInProgress,
        done: UpkeepTurnDone,
    ) -> Result<bool> {
        let done = done
            .moved()
            .ok_or_else(|| Error::CorruptCatalog("a Move was given another's turn".into()))?;
        match done {
            MoveTurnDone::Moved {
                chunk_id,
                moved,
                hold,
            } => {
                let replica = moving
                    .replicas
                    .pop_front()
                    .filter(|r| r.chunk_id == chunk_id)
                    .ok_or_else(|| Error::CorruptCatalog("a Move lost its place".into()))?;
                let at = moved.map_err(|failure| Error::MoveInterrupted {
                    name: moving.name.clone(),
                    moved: moving.moved,
                    source: Box::new(failure.for_chunk(replica.path, replica.index)),
                })?;
                self.catalog.set_replica_locator(
                    ReplicaRef {
                        chunk_id: &chunk_id,
                        account_id: moving.account_id,
                    },
                    &at,
                )?;
                drop(hold);
                moving.moved += 1;
                Ok(true)
            }
            MoveTurnDone::Retired(login) => {
                let login = login?;
                let index = self
                    .accounts
                    .iter()
                    .position(|a| a.id == moving.account_id)
                    .ok_or_else(|| Error::UnknownStorageAccount(moving.name.clone()))?;
                // Garbage on the channels went with them.
                let old = self.accounts[index].login().clone();
                for garbage in self.catalog.garbage()? {
                    if garbage.account_id == moving.account_id
                        && old.retiring(garbage.locator.as_ref())
                    {
                        self.catalog.forget_garbage(&garbage)?;
                    }
                }
                self.relogin(index, login)?;
                moving.retired = true;
                Ok(false)
            }
        }
    }

    /// Ends `moving`, saying what it did.
    #[must_use]
    pub fn finish_move(&self, moving: MoveInProgress) -> MoveReport {
        MoveReport {
            account: moving.name,
            channels: if moving.retired { moving.channels } else { 0 },
            moved: moving.moved,
        }
    }

    /// The Replicas on `account_id` whose blobs are on its channels being
    /// retired.
    fn retiring_replicas(&self, account_id: i64) -> Result<Vec<HeldReplica>> {
        let Some(account) = self.storage_account(account_id) else {
            return Ok(Vec::new());
        };
        let login = account.login();
        let retiring: HashSet<String> = self
            .catalog
            .replica_locators_on(account_id)?
            .into_iter()
            .filter(|(_, at)| login.retiring(at.as_ref()))
            .map(|(chunk_id, _)| chunk_id)
            .collect();
        if retiring.is_empty() {
            return Ok(Vec::new());
        }
        Ok(self
            .catalog
            .replicas_on(account_id)?
            .into_iter()
            .filter(|r| retiring.contains(&r.chunk_id))
            .collect())
    }
}

/// How many channels `login` has being retired.
fn retiring(login: &crate::Login) -> u32 {
    login
        .discord_category()
        .map_or(0, |c| u32::try_from(c.leaving.len()).unwrap_or(u32::MAX))
}
