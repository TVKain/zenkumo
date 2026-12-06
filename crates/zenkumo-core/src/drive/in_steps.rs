//! Scrub, Repair and Drain made a Chunk at a time (#143), so that whoever
//! holds the Drive can let other work run between Chunks. Each can take
//! hours on a large drive, and an Instance would otherwise keep every other
//! request waiting until it ends.
//!
//! Each begins with the Chunks there are now, and each step looks again at
//! the Chunk it reaches: one whose file went meanwhile is passed over, and
//! one added meanwhile is left for the next run, as a whole run would.

use std::collections::{HashMap, HashSet, VecDeque};
use std::fmt;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::SystemTime;

use super::accounts::{Ownership, StorageAccount};
use super::purge::{PurgeTurn, PurgeTurnDone};
use super::reach::{Hold, Placed, Placing, Sources};
use super::{
    ChunkFailure, DrainedReplica, Drive, FetchedChunk, LastScrub, Removal, RemovalReport,
    RepairReport, ReplicaRead, ScrubReport, Shortfall,
};
use crate::catalog::{HeldReplica, ReplicaRef};
use crate::provider::{Locator, Login, ProviderError};
use crate::{Error, Result, owner_marker, snapshot};

/// The Storage Accounts being Drained, which take no new Replicas.
#[derive(Clone, Default)]
pub(super) struct Draining(Arc<Mutex<HashSet<i64>>>);

impl Draining {
    pub(super) fn holds(&self, account_id: i64) -> bool {
        self.lock().contains(&account_id)
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, HashSet<i64>> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// How far a Scrub, Repair or Drain has got: `done` of `of` Chunks (for a
/// Drain, Replicas), counted from when it began.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Progress {
    pub done: u64,
    pub of: u64,
}

impl Progress {
    fn left(of: u64, left: usize) -> Progress {
        Progress {
            done: of.saturating_sub(left as u64),
            of,
        }
    }
}

/// A Scrub begun with [`Drive::begin_scrub`].
pub struct ScrubInProgress {
    chunks: VecDeque<String>,
    total: u64,
    report: ScrubReport,
}

/// A Repair begun with [`Drive::begin_repair`].
pub struct RepairInProgress {
    chunks: VecDeque<String>,
    total: u64,
    report: RepairReport,
    /// Storage Accounts a Provider call failed on; this Repair places
    /// nothing more on them.
    excluded: HashSet<i64>,
    /// Each account's ownership check, made once.
    ownership: HashMap<i64, bool>,
}

/// A removal begun with [`Drive::begin_removal`]. Dropping it unfinished
/// leaves the account in place, taking new Replicas again; the Replicas
/// already moved stay where they went.
pub struct RemovalInProgress {
    account_id: i64,
    name: String,
    removal: Removal,
    /// Replicas still to move, for a Drain.
    replicas: VecDeque<HeldReplica>,
    total: u64,
    replicas_added: u64,
    excluded: HashSet<i64>,
    draining: Draining,
}

impl RemovalInProgress {
    /// Whether every Replica is moved and it waits only for uploads still
    /// under way to the account.
    #[must_use]
    pub fn waits_for_uploads(&self) -> bool {
        self.replicas.is_empty()
    }
}

impl ScrubInProgress {
    #[must_use]
    pub fn progress(&self) -> Progress {
        Progress::left(self.total, self.chunks.len())
    }
}

impl RepairInProgress {
    #[must_use]
    pub fn progress(&self) -> Progress {
        Progress::left(self.total, self.chunks.len())
    }
}

impl RemovalInProgress {
    /// Replicas moved off the account; nothing to move for a forced
    /// removal.
    #[must_use]
    pub fn progress(&self) -> Progress {
        Progress::left(self.total, self.replicas.len())
    }
}

impl fmt::Debug for ScrubInProgress {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ScrubInProgress")
            .field("chunks_left", &self.chunks.len())
            .finish_non_exhaustive()
    }
}

impl fmt::Debug for RepairInProgress {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RepairInProgress")
            .field("chunks_left", &self.chunks.len())
            .finish_non_exhaustive()
    }
}

impl fmt::Debug for RemovalInProgress {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RemovalInProgress")
            .field("name", &self.name)
            .field("replicas_left", &self.replicas.len())
            .finish_non_exhaustive()
    }
}

impl Drop for RemovalInProgress {
    fn drop(&mut self) {
        self.draining.lock().remove(&self.account_id);
    }
}

/// A step of a Scrub, Repair or Drain, prepared on the Drive.
#[allow(
    clippy::large_enum_variant,
    reason = "short-lived, and the turn is the common case"
)]
pub enum Prepared {
    /// It needed only the Catalog, and is done: whether any step is left.
    Done(bool),
    /// It reaches the Storage Accounts: run it without the Drive (ADR 0016),
    /// then record it.
    Reach(UpkeepTurn),
}

/// A step's work on the Storage Accounts, from a `prepare_*_step`.
pub struct UpkeepTurn(Box<Work>);

enum Work {
    /// Check each Replica of a Chunk.
    Check {
        chunk_id: String,
        sources: Sources,
        hold: Hold,
    },
    /// Read a Chunk and copy it to more accounts.
    Copy {
        chunk_id: String,
        sources: Sources,
        placing: Box<Placing>,
        /// The Replica a Drain moves, if it is one.
        drained: Option<HeldReplica>,
    },
    /// Delete what a Purge picked, and list the next blobs.
    Purge(PurgeTurn),
    /// Read a Chunk and upload it again to the same account, off a
    /// channel being retired.
    Move {
        chunk_id: String,
        account: Arc<StorageAccount>,
        sources: Sources,
        hold: Hold,
    },
    /// Delete the channels being retired.
    Retire { account: Arc<StorageAccount> },
}

impl UpkeepTurn {
    pub(super) fn purge(turn: PurgeTurn) -> UpkeepTurn {
        UpkeepTurn(Box::new(Work::Purge(turn)))
    }

    pub(super) fn moving(
        chunk_id: String,
        account: Arc<StorageAccount>,
        sources: Sources,
        hold: Hold,
    ) -> UpkeepTurn {
        UpkeepTurn(Box::new(Work::Move {
            chunk_id,
            account,
            sources,
            hold,
        }))
    }

    pub(super) fn retiring(account: Arc<StorageAccount>) -> UpkeepTurn {
        UpkeepTurn(Box::new(Work::Retire { account }))
    }
}

/// What a move's turn did: where the Chunk went, or why it did not.
pub(super) enum MoveTurnDone {
    Moved {
        chunk_id: String,
        moved: std::result::Result<Locator, ChunkFailure>,
        /// Kept until recorded, so a blob of the Chunk's turned garbage
        /// meanwhile is not deleted before it is pointed at the new one.
        hold: Hold,
    },
    /// The login without the channels, once they are deleted.
    Retired(std::result::Result<Login, ProviderError>),
}

impl UpkeepTurnDone {
    /// What a Purge's turn did; `None` for another's turn.
    pub(super) fn purged(self) -> Option<PurgeTurnDone> {
        match self.0 {
            Done::Purged(done) => Some(done),
            _ => None,
        }
    }

    /// What a move's turn did; `None` for another's turn.
    pub(super) fn moved(self) -> Option<MoveTurnDone> {
        match self.0 {
            Done::Moved(done) => Some(done),
            _ => None,
        }
    }
}

/// What an [`UpkeepTurn`] did, for the matching `record_*_step`.
pub struct UpkeepTurnDone(Done);

enum Done {
    Checked {
        chunk_id: String,
        outcomes: Vec<(i64, Checked)>,
    },
    Copied {
        chunk_id: String,
        /// The blob read, to copy.
        read: std::result::Result<Vec<u8>, ChunkFailure>,
        placed: Box<Placed>,
        drained: Option<HeldReplica>,
    },
    Purged(PurgeTurnDone),
    Moved(MoveTurnDone),
}

/// What checking one Replica found.
enum Checked {
    Intact,
    Corrupt,
    Missing,
    /// Its account could not be reached: it is not counted as checked.
    Unreachable,
}

impl UpkeepTurn {
    /// Reaches the Storage Accounts. Takes no Drive: whoever holds it is
    /// free meanwhile.
    #[must_use]
    pub fn run(self) -> UpkeepTurnDone {
        UpkeepTurnDone(match *self.0 {
            Work::Check {
                chunk_id,
                sources,
                hold,
            } => {
                let outcomes = sources
                    .check_each()
                    .into_iter()
                    .map(|(account_id, read)| {
                        let checked = match read {
                            ReplicaRead::Intact(_) => Checked::Intact,
                            ReplicaRead::Corrupt => Checked::Corrupt,
                            ReplicaRead::Failed(ProviderError::NotFound(_)) => Checked::Missing,
                            ReplicaRead::Failed(_) => Checked::Unreachable,
                        };
                        (account_id, checked)
                    })
                    .collect();
                drop(hold);
                Done::Checked { chunk_id, outcomes }
            }
            Work::Copy {
                chunk_id,
                sources,
                placing,
                drained,
            } => {
                let (read, placed) = match sources.read() {
                    Ok(FetchedChunk { blob, .. }) => {
                        let placed = placing.run(&blob);
                        (Ok(blob), placed)
                    }
                    Err(failure) => (Err(failure), placing.abandon()),
                };
                Done::Copied {
                    chunk_id,
                    read,
                    placed: Box::new(placed),
                    drained,
                }
            }
            Work::Purge(turn) => Done::Purged(turn.run()),
            Work::Move {
                chunk_id,
                account,
                sources,
                hold,
            } => {
                let moved = sources.read().and_then(|FetchedChunk { blob, .. }| {
                    let unavailable = ChunkFailure::Unavailable;
                    match account
                        .provider()
                        .and_then(|p| p.put_blob(&chunk_id, &blob))
                    {
                        Ok(Some(at)) => Ok(at),
                        Ok(None) => Err(unavailable(ProviderError::Unavailable(
                            "the Provider did not say where it put the Chunk".into(),
                        ))),
                        Err(e) => Err(unavailable(e)),
                    }
                });
                Done::Moved(MoveTurnDone::Moved {
                    chunk_id,
                    moved,
                    hold,
                })
            }
            Work::Retire { account } => Done::Moved(MoveTurnDone::Retired(
                account.login().clone().retire_channels(),
            )),
        })
    }
}

impl Drive {
    /// Checks that every Replica in the Catalog still exists and passes its
    /// integrity check. Missing and corrupt Replicas are dropped, which may
    /// leave their Chunks Under-replicated; Replicas on Unavailable Storage
    /// Accounts are skipped and still count.
    pub fn scrub(&mut self) -> Result<ScrubReport> {
        let mut scrub = self.begin_scrub()?;
        while self.scrub_step(&mut scrub)? {}
        self.finish_scrub(scrub)
    }

    /// Begins a [`Drive::scrub`], to be made with [`Drive::scrub_step`] and
    /// [`Drive::finish_scrub`].
    pub fn begin_scrub(&self) -> Result<ScrubInProgress> {
        let chunks: VecDeque<_> = self
            .catalog
            .chunk_replicas()?
            .into_iter()
            .map(|c| c.id)
            .collect();
        Ok(ScrubInProgress {
            total: chunks.len() as u64,
            chunks,
            report: ScrubReport::default(),
        })
    }

    /// Checks the Replicas of the next Chunk. Returns whether any Chunk is
    /// left.
    pub fn scrub_step(&mut self, scrub: &mut ScrubInProgress) -> Result<bool> {
        match self.prepare_scrub_step(scrub)? {
            Prepared::Done(more) => Ok(more),
            Prepared::Reach(turn) => self.record_scrub_step(scrub, turn.run()),
        }
    }

    /// Prepares a [`Drive::scrub_step`]: run the turn without the Drive,
    /// then give it to [`Drive::record_scrub_step`].
    pub fn prepare_scrub_step(&self, scrub: &mut ScrubInProgress) -> Result<Prepared> {
        let Some(chunk_id) = scrub.chunks.pop_front() else {
            return Ok(Prepared::Done(false));
        };
        let holders = self.catalog.holders_of(&chunk_id)?;
        Ok(Prepared::Reach(UpkeepTurn(Box::new(Work::Check {
            sources: self.sources(&chunk_id, &holders),
            hold: Hold::new(&self.pins, &chunk_id),
            chunk_id,
        }))))
    }

    /// Drops the Replicas a Scrub's turn found missing or corrupt, unless
    /// they went meanwhile. Returns whether any Chunk is left.
    pub fn record_scrub_step(
        &mut self,
        scrub: &mut ScrubInProgress,
        done: UpkeepTurnDone,
    ) -> Result<bool> {
        let Done::Checked { chunk_id, outcomes } = done.0 else {
            return Err(Error::CorruptCatalog(
                "a Scrub was given another's turn".into(),
            ));
        };
        let holders = self.catalog.holders_of(&chunk_id)?;
        let report = &mut scrub.report;
        for (account_id, outcome) in outcomes {
            if !holders.contains(&account_id) {
                continue;
            }
            let replica = ReplicaRef {
                chunk_id: &chunk_id,
                account_id,
            };
            match outcome {
                Checked::Intact => {}
                Checked::Corrupt => {
                    report.corrupt += 1;
                    self.catalog.discard_replica(replica)?;
                }
                Checked::Missing => {
                    report.missing += 1;
                    self.catalog.forget_replica(replica)?;
                }
                Checked::Unreachable => {
                    report.skipped += 1;
                    continue;
                }
            }
            report.checked += 1;
        }
        Ok(!scrub.chunks.is_empty())
    }

    /// Ends a Scrub, checking whatever Chunks it has left, and remembers
    /// its report as the last Scrub.
    pub fn finish_scrub(&mut self, mut scrub: ScrubInProgress) -> Result<ScrubReport> {
        while self.scrub_step(&mut scrub)? {}
        let mut report = scrub.report;
        self.collect_garbage();
        report.under_replicated_files = self.under_replicated_files()?;
        let last = LastScrub {
            at: SystemTime::now(),
            report: report.clone(),
        };
        let last = serde_json::to_vec(&last)
            .map_err(|e| Error::CorruptCatalog(format!("the last Scrub: {e}")))?;
        self.catalog.set_last_scrub(&last)?;
        self.snapshot_after_change();
        Ok(report)
    }

    /// Makes new Replicas, following the usual placement rules and Room,
    /// until every Chunk meets the Replication Factor, and removes Replicas
    /// beyond it. Chunks that cannot be repaired now (no readable Replica,
    /// or nowhere to put one) are left and counted in the report.
    pub fn repair(&mut self) -> Result<RepairReport> {
        let mut repair = self.begin_repair()?;
        while self.repair_step(&mut repair)? {}
        self.finish_repair(repair)
    }

    /// Begins a [`Drive::repair`], to be made with [`Drive::repair_step`]
    /// and [`Drive::finish_repair`].
    pub fn begin_repair(&self) -> Result<RepairInProgress> {
        let wanted = self.catalog.replication_factor()?.get() as usize;
        let chunks: VecDeque<_> = self
            .catalog
            .chunk_replicas()?
            .into_iter()
            .filter(|c| c.holders.len() != wanted)
            .map(|c| c.id)
            .collect();
        Ok(RepairInProgress {
            total: chunks.len() as u64,
            chunks,
            report: RepairReport::default(),
            excluded: HashSet::new(),
            ownership: HashMap::new(),
        })
    }

    /// Repairs the next Chunk that had too few or too many Replicas.
    /// Returns whether any Chunk is left.
    pub fn repair_step(&mut self, repair: &mut RepairInProgress) -> Result<bool> {
        match self.prepare_repair_step(repair)? {
            Prepared::Done(more) => Ok(more),
            Prepared::Reach(turn) => self.record_repair_step(repair, turn.run()),
        }
    }

    /// Prepares a [`Drive::repair_step`]. Extra Replicas are discarded at
    /// once; a missing one is a turn to run without the Drive, then give to
    /// [`Drive::record_repair_step`].
    pub fn prepare_repair_step(&mut self, repair: &mut RepairInProgress) -> Result<Prepared> {
        let Some(chunk_id) = repair.chunks.pop_front() else {
            return Ok(Prepared::Done(false));
        };
        let factor = self.catalog.replication_factor()?;
        let wanted = factor.get() as usize;
        let holders = sorted(self.catalog.holders_of(&chunk_id)?);
        if holders.len() > wanted {
            for account_id in self.extra_replicas(&holders, wanted, &mut repair.ownership) {
                self.catalog.discard_replica(ReplicaRef {
                    chunk_id: &chunk_id,
                    account_id,
                })?;
                repair.report.replicas_removed += 1;
            }
        } else if !holders.is_empty() && holders.len() < wanted {
            let excluded = repair.excluded.iter().map(|&id| (id, None)).collect();
            // Whatever cannot be placed now, the next Repair tries again.
            let placing = self.placing(
                chunk_id.clone(),
                &holders,
                excluded,
                factor,
                Shortfall::Accept,
            )?;
            return Ok(Prepared::Reach(UpkeepTurn(Box::new(Work::Copy {
                sources: self.sources(&chunk_id, &holders),
                placing: Box::new(placing),
                chunk_id,
                drained: None,
            }))));
        }
        Ok(Prepared::Done(!repair.chunks.is_empty()))
    }

    /// Records the Replicas a Repair's turn added. Returns whether any
    /// Chunk is left.
    pub fn record_repair_step(
        &mut self,
        repair: &mut RepairInProgress,
        done: UpkeepTurnDone,
    ) -> Result<bool> {
        let Done::Copied {
            chunk_id,
            read,
            placed,
            ..
        } = done.0
        else {
            return Err(Error::CorruptCatalog(
                "a Repair was given another's turn".into(),
            ));
        };
        let placed = self.record_placed(*placed)?;
        repair
            .excluded
            .extend(placed.excluded.iter().map(|(id, _)| *id));
        // One that cannot be read now, the next Repair tries again.
        if let Ok(blob) = read {
            let added = placed.new_holders?;
            repair.report.replicas_added += self.claim_replicas(&chunk_id, &added, &blob)?;
        }
        Ok(!repair.chunks.is_empty())
    }

    /// Ends a Repair, repairing whatever Chunks it has left.
    pub fn finish_repair(&mut self, mut repair: RepairInProgress) -> Result<RepairReport> {
        while self.repair_step(&mut repair)? {}
        let mut report = repair.report;
        // Uploads that were not recorded are garbage.
        self.collect_garbage();
        self.snapshot_after_change();
        report.under_replicated_files = self.under_replicated_files()?;
        Ok(report)
    }

    /// Removes a Storage Account, first Draining its Replicas onto others
    /// or, with [`Removal::Force`], forgetting them. Its Owner Marker is
    /// deleted if it is still ours.
    pub fn remove_storage_account(
        &mut self,
        name: &str,
        removal: Removal,
    ) -> Result<RemovalReport> {
        let removal = self.begin_removal(name, removal)?;
        self.finish_removal(removal)
    }

    /// Begins a [`Drive::remove_storage_account`], to be made with
    /// [`Drive::drain_step`] and [`Drive::finish_removal`]. A Drain is
    /// planned against live Room first, and refused before anything moves
    /// if its Replicas would not all fit. Until it ends, the account takes
    /// no new Replicas.
    pub fn begin_removal(&mut self, name: &str, removal: Removal) -> Result<RemovalInProgress> {
        let index = self.storage_account_index(name)?;
        let account_id = self.accounts[index].id;
        let mut replicas = VecDeque::new();
        match removal {
            Removal::Drain => {
                let drained = self.drained_replicas(account_id)?;
                let factor = self.catalog.replication_factor()?;
                let chunks_without_room = self.plan_drain(account_id, factor, &drained)?;
                if chunks_without_room > 0 {
                    return Err(Error::NoRoomToDrain {
                        name: name.to_owned(),
                        chunks: chunks_without_room,
                    });
                }
                replicas = drained.into_iter().map(|d| d.replica).collect();
            }
            Removal::Force => {
                let files = self.catalog.files_only_on(account_id)?;
                if files > 0 {
                    return Err(Error::RemovalWouldLoseFiles {
                        name: name.to_owned(),
                        files,
                    });
                }
            }
        }
        self.draining.lock().insert(account_id);
        Ok(RemovalInProgress {
            account_id,
            name: name.to_owned(),
            removal,
            total: replicas.len() as u64,
            replicas,
            replicas_added: 0,
            excluded: HashSet::new(),
            draining: self.draining.clone(),
        })
    }

    /// Moves the next of a Drain's Replicas onto other Storage Accounts,
    /// read from any good Replica, the draining account's first. Returns
    /// whether any is left. Fails if it cannot be moved; Replicas already
    /// added stay.
    pub fn drain_step(&mut self, removal: &mut RemovalInProgress) -> Result<bool> {
        match self.prepare_drain_step(removal)? {
            Prepared::Done(more) => Ok(more),
            Prepared::Reach(turn) => self.record_drain_step(removal, turn.run()),
        }
    }

    /// Prepares a [`Drive::drain_step`]. A Replica the Chunk can do without
    /// is discarded at once; one to copy first is a turn to run without
    /// the Drive, then give to [`Drive::record_drain_step`].
    pub fn prepare_drain_step(&mut self, removal: &mut RemovalInProgress) -> Result<Prepared> {
        if removal.removal == Removal::Force {
            return Ok(Prepared::Done(false));
        }
        let account_id = removal.account_id;
        if self.storage_account(account_id).is_none() {
            return Err(Error::UnknownStorageAccount(removal.name.clone()));
        }
        if let Some(replica) = removal.replicas.pop_front() {
            let holders = sorted(self.catalog.holders_of(&replica.chunk_id)?);
            // Not there any more: its file went meanwhile.
            if holders.contains(&account_id) {
                let others: Vec<i64> = holders.into_iter().filter(|&h| h != account_id).collect();
                let factor = self.catalog.replication_factor()?;
                if others.len() < factor.get() as usize {
                    let sources: Vec<i64> = std::iter::once(account_id)
                        .chain(others.iter().copied())
                        .collect();
                    let mut excluded: HashMap<i64, Option<ProviderError>> =
                        removal.excluded.iter().map(|&id| (id, None)).collect();
                    excluded.insert(account_id, None);
                    let placing = self.placing(
                        replica.chunk_id.clone(),
                        &others,
                        excluded,
                        factor,
                        Shortfall::Fail,
                    )?;
                    return Ok(Prepared::Reach(UpkeepTurn(Box::new(Work::Copy {
                        sources: self.sources(&replica.chunk_id, &sources),
                        placing: Box::new(placing),
                        chunk_id: replica.chunk_id.clone(),
                        drained: Some(replica),
                    }))));
                }
                self.catalog.discard_replica(ReplicaRef {
                    chunk_id: &replica.chunk_id,
                    account_id,
                })?;
            }
        }
        Ok(Prepared::Done(self.drain_left(removal)?))
    }

    /// Records the Replicas a Drain's turn added, and discards the drained
    /// one. Returns whether any is left. Fails if the Replica could not be
    /// moved; Replicas already added stay.
    pub fn record_drain_step(
        &mut self,
        removal: &mut RemovalInProgress,
        done: UpkeepTurnDone,
    ) -> Result<bool> {
        let Done::Copied {
            chunk_id,
            read,
            placed,
            drained: Some(drained),
        } = done.0
        else {
            return Err(Error::CorruptCatalog(
                "a Drain was given another's turn".into(),
            ));
        };
        let account_id = removal.account_id;
        let interrupted = |removal: &RemovalInProgress, source| Error::DrainInterrupted {
            name: removal.name.clone(),
            replicas_added: removal.replicas_added,
            source: Box::new(source),
        };
        let placed = self.record_placed(*placed)?;
        removal
            .excluded
            .extend(placed.excluded.iter().map(|(id, _)| *id));
        let blob = read.map_err(|failure| {
            interrupted(
                removal,
                failure.for_chunk(drained.path.clone(), drained.index),
            )
        })?;
        let new_holders = placed
            .new_holders
            .map_err(|source| interrupted(removal, source))?;
        removal.replicas_added += self.claim_replicas(&chunk_id, &new_holders, &blob)?;
        self.catalog.discard_replica(ReplicaRef {
            chunk_id: &chunk_id,
            account_id,
        })?;
        self.drain_left(removal)
    }

    /// Whether a Drain has more to do: Replicas to move, including any a
    /// Put placed before the Drain began and finished since, or uploads
    /// to the account still under way, whose Replicas it waits for.
    fn drain_left(&self, removal: &mut RemovalInProgress) -> Result<bool> {
        if removal.replicas.is_empty() {
            removal.replicas = self.catalog.replicas_on(removal.account_id)?.into();
        }
        Ok(!removal.replicas.is_empty() || self.uploading_to(removal.account_id)?)
    }

    /// Records the Replicas of a Chunk a turn uploaded to `new_holders`,
    /// unless its file went meanwhile: those uploads are then garbage.
    /// Returns how many were recorded.
    fn claim_replicas(&self, chunk_id: &str, new_holders: &[i64], blob: &[u8]) -> Result<u64> {
        if self.catalog.holders_of(chunk_id)?.is_empty() {
            return Ok(0);
        }
        let still_there: Vec<i64> = new_holders
            .iter()
            .copied()
            .filter(|&id| self.storage_account(id).is_some())
            .collect();
        self.record_replicas(chunk_id, &still_there, blob)
    }

    /// Whether a blob is being written to the account, without the Drive.
    pub(super) fn uploading_to(&self, account_id: i64) -> Result<bool> {
        Ok(self
            .catalog
            .garbage()?
            .iter()
            .any(|g| g.account_id == account_id && self.pins.holds(&g.blob_id)))
    }

    /// Ends a removal, Draining whatever Replicas are left, and removes the
    /// account.
    pub fn finish_removal(&mut self, mut removal: RemovalInProgress) -> Result<RemovalReport> {
        // Holding the Drive throughout, it cannot wait for uploads.
        while self.drain_step(&mut removal)? && !removal.replicas.is_empty() {}
        let id = removal.account_id;
        let name = removal.name.clone();
        let index = self
            .accounts
            .iter()
            .position(|a| a.id == id)
            .ok_or_else(|| Error::UnknownStorageAccount(name.clone()))?;
        let mut report = RemovalReport {
            replicas_added: removal.replicas_added,
            ..RemovalReport::default()
        };
        // Only a Drain waits until every blob on the account is deleted.
        let refuse_leftover_blobs = match removal.removal {
            Removal::Drain => true,
            Removal::Force => {
                let files = self.catalog.files_only_on(id)?;
                if files > 0 {
                    return Err(Error::RemovalWouldLoseFiles { name, files });
                }
                self.catalog.discard_replicas_on(id)?;
                false
            }
        };
        // Deferred or not: what is left on the account is counted next.
        self.delete_garbage_on(Some(id));
        let account = &self.accounts[index];
        let ownership = account.ownership(&self.instance_id);
        // Blobs left on a Taken Over account are no longer ours to delete
        // (a Lost one has none); anywhere else, removing now would leak them.
        let blobs = self.catalog.garbage_count(id)?;
        if blobs > 0
            && refuse_leftover_blobs
            && matches!(ownership, Ownership::Ours | Ownership::Unavailable)
        {
            return Err(Error::StorageAccountHasGarbage { name, blobs });
        }
        if matches!(ownership, Ownership::Ours) {
            snapshot::remove_all(account.provider()?)?;
            owner_marker::remove(account.provider()?)?;
        }
        report.blobs_left = blobs;
        report.owner_marker_left = matches!(ownership, Ownership::Unavailable);
        self.catalog.remove_storage_account(id)?;
        self.accounts.remove(index);
        self.snapshot_after_change();
        report.under_replicated_files = self.under_replicated_files()?;
        Ok(report)
    }

    /// The Replicas on `account_id`, each with its Chunk's other holders.
    fn drained_replicas(&self, account_id: i64) -> Result<Vec<DrainedReplica>> {
        let mut holders: HashMap<String, Vec<i64>> = self
            .catalog
            .chunk_replicas()?
            .into_iter()
            .map(|c| (c.id, c.holders))
            .collect();
        Ok(self
            .catalog
            .replicas_on(account_id)?
            .into_iter()
            .map(|replica| {
                let mut other_holders = holders.remove(&replica.chunk_id).unwrap_or_default();
                other_holders.retain(|&h| h != account_id);
                DrainedReplica {
                    replica,
                    other_holders,
                }
            })
            .collect())
    }
}

fn sorted(mut ids: Vec<i64>) -> Vec<i64> {
    ids.sort_unstable();
    ids
}
