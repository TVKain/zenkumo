//! The Virtual Drive: Put, Get, List, Move and Delete over Storage Accounts.

pub mod accounts;
pub mod devices;
pub mod passphrase;
pub mod snapshots;

use std::collections::{BTreeMap, HashMap, HashSet};
use std::fmt;
use std::fs;
use std::io::{self, Read, Write};
use std::num::NonZeroU32;
use std::path::Path;
use std::str::FromStr;
use std::time::SystemTime;

use crate::catalog::{Catalog, HeldReplica, NewChunk, ReplicaRef};
use crate::crypto::{BLOB_OVERHEAD, KdfCost, MasterKey, random_id};
use crate::path::{folder_prefix, normalise};
use crate::provider::{Locator, ProviderError};
use crate::{Error, Result};
use accounts::{LiveRoom, StorageAccount, is_full};

/// Every Chunk holds this many bytes of file content, except a file's last.
pub const CHUNK_SIZE: usize = 8 * 1024 * 1024;

/// Bytes a full Chunk occupies on a Storage Account once encrypted.
const MAX_BLOB_SIZE: u64 = (CHUNK_SIZE + BLOB_OVERHEAD) as u64;

const CATALOG_FILE: &str = "catalog.db";

/// How many Replicas, on distinct Storage Accounts, every Chunk is meant to
/// have; always at least 1.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(transparent)]
pub struct ReplicationFactor(NonZeroU32);

impl ReplicationFactor {
    /// The usual choice: one Storage Account can be lost without losing data.
    pub const DEFAULT: ReplicationFactor = ReplicationFactor(NonZeroU32::new(2).unwrap());

    /// `None` for 0.
    #[must_use]
    pub fn new(factor: u32) -> Option<ReplicationFactor> {
        NonZeroU32::new(factor).map(ReplicationFactor)
    }

    #[must_use]
    pub fn get(self) -> u32 {
        self.0.get()
    }
}

impl fmt::Display for ReplicationFactor {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(f)
    }
}

/// A Replication Factor that is not a whole number of at least 1.
#[derive(Debug, thiserror::Error)]
#[error("the Replication Factor must be a whole number of at least 1")]
pub struct InvalidReplicationFactor;

impl FromStr for ReplicationFactor {
    type Err = InvalidReplicationFactor;

    fn from_str(s: &str) -> std::result::Result<Self, Self::Err> {
        s.parse()
            .ok()
            .and_then(ReplicationFactor::new)
            .ok_or(InvalidReplicationFactor)
    }
}

pub struct InitOptions {
    pub passphrase: String,
    pub kdf: KdfCost,
    pub replication_factor: ReplicationFactor,
}

/// One entry in a folder listing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Entry {
    File { name: String, size: u64 },
    Folder { name: String },
}

/// What is at a path, and when it last changed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Stat {
    /// A file, last Put at `modified`.
    File { size: u64, modified: SystemTime },
    /// A folder, made at `modified`.
    Folder { modified: SystemTime },
}

pub struct Drive {
    catalog: Catalog,
    key: MasterKey,
    /// This Zenkumo Instance's identity, as written in Owner Markers.
    instance_id: String,
    accounts: Vec<StorageAccount>,
    /// Why the last change's Catalog Snapshot was not stored everywhere.
    snapshot_problem: Option<Error>,
    /// Changes not yet in a Catalog Snapshot, when snapshots are deferred.
    unsnapshotted: Option<snapshots::Unsnapshotted>,
    defer_snapshots: bool,
    /// When tests say changes happen.
    #[cfg(test)]
    test_now: Option<std::time::Instant>,
}

/// A Storage Account Put may place Replicas on, and how much more it may
/// take.
struct PlacementTarget<'a> {
    account: &'a StorageAccount,
    room: Option<u64>,
    /// Set once it is Taken Over or a Provider call fails; this Put places
    /// nothing more on it.
    excluded: bool,
    /// The Provider error that excluded it, reported if the Put then cannot
    /// meet the Replication Factor.
    failure: Option<ProviderError>,
}

impl PlacementTarget<'_> {
    /// Whether it may take another Replica, before checking ownership.
    fn has_room(&self) -> bool {
        !self.excluded && !is_full(self.room)
    }

    /// Re-reads the Owner Marker, excluding the target if it is not ours.
    fn still_ours(&mut self, instance_id: &str) -> bool {
        if !self.account.is_ours(instance_id) {
            self.excluded = true;
        }
        !self.excluded
    }

    fn uploaded(&mut self, blob_size: u64) {
        if let Some(room) = &mut self.room {
            *room -= blob_size;
        }
    }
}

/// Picks more Storage Accounts for one Chunk's Replicas, so that with the
/// `placed` ones there are up to `needed`; fewer if that is all there is.
/// Accounts are taken in order, preferring Providers this Chunk has no
/// Replica on yet. Each pick's Owner Marker is checked, so a takeover
/// mid-Put stops writes at once.
fn choose_replica_targets(
    targets: &mut [PlacementTarget<'_>],
    needed: usize,
    placed: &[usize],
    instance_id: &str,
) -> Vec<usize> {
    let mut used_providers = placed
        .iter()
        .map(|&i| targets[i].account.provider_id())
        .collect();
    spread_over_providers(
        targets,
        needed.saturating_sub(placed.len()),
        &mut used_providers,
        |target| target.account.provider_id(),
        |i, target| target.has_room() && !placed.contains(&i) && target.still_ours(instance_id),
    )
}

/// Picks up to `want` of `candidates`, in order, first taking only those on
/// Providers not in `used_providers` (which it extends), then any. `accept`
/// has the last word on each candidate and may be asked again about one it
/// turned down. Returns the picks' indices.
fn spread_over_providers<T>(
    candidates: &mut [T],
    want: usize,
    used_providers: &mut HashSet<&'static str>,
    provider: impl Fn(&T) -> &'static str,
    mut accept: impl FnMut(usize, &mut T) -> bool,
) -> Vec<usize> {
    let mut picked: Vec<usize> = Vec::new();
    for distinct_providers_only in [true, false] {
        for (i, candidate) in candidates.iter_mut().enumerate() {
            if picked.len() == want {
                return picked;
            }
            let provider = provider(candidate);
            if picked.contains(&i) || (distinct_providers_only && used_providers.contains(provider))
            {
                continue;
            }
            if accept(i, candidate) {
                used_providers.insert(provider);
                picked.push(i);
            }
        }
    }
    picked
}

/// What to do when a Chunk cannot get all the Replicas it needs.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Shortfall {
    /// Fail, uploading nothing if the targets are short from the start.
    Fail,
    /// Make as many Replicas as possible.
    Accept,
}

impl Drive {
    /// Creates a new, empty Virtual Drive whose Zenkumo Instance lives in
    /// `home`. It has no Storage Accounts until some are added.
    pub fn init(home: &Path, options: &InitOptions) -> Result<Drive> {
        let catalog_file = home.join(CATALOG_FILE);
        if catalog_file.exists() {
            return Err(Error::AlreadyInitialised(home.display().to_string()));
        }
        let (key, locked) = MasterKey::generate(&options.passphrase, options.kdf)?;
        fs::create_dir_all(home)?;
        let instance_id = random_id();
        let catalog = Catalog::create(
            &catalog_file,
            &locked,
            &instance_id,
            options.replication_factor,
        )?;
        Drive::over(catalog, key)
    }

    /// Opens an existing Virtual Drive; a wrong Passphrase is rejected.
    pub fn open(home: &Path, passphrase: &str) -> Result<Drive> {
        let catalog_file = home.join(CATALOG_FILE);
        if !catalog_file.exists() {
            return Err(Error::NotInitialised(home.display().to_string()));
        }
        let catalog = Catalog::open(&catalog_file)?;
        let key = MasterKey::unlock(passphrase, &catalog.locked_master_key()?)?;
        let mut drive = Drive::over(catalog, key)?;
        drive.resume_owed_snapshot()?;
        if drive.take_over_pending_storage_accounts()? {
            // Their old Instance's snapshots are gone; give them this one's.
            drive.snapshot_after_change();
        }
        Ok(drive)
    }

    /// The Virtual Drive kept by `catalog`, unlocked with `key`.
    fn over(catalog: Catalog, key: MasterKey) -> Result<Drive> {
        Ok(Drive {
            instance_id: catalog.instance_id()?,
            accounts: accounts::load(&catalog, &key)?,
            catalog,
            key,
            snapshot_problem: None,
            unsnapshotted: None,
            defer_snapshots: false,
            #[cfg(test)]
            test_now: None,
        })
    }

    /// How many Replicas every Chunk is meant to have.
    pub fn replication_factor(&self) -> Result<ReplicationFactor> {
        self.catalog.replication_factor()
    }

    /// Changes the Replication Factor for new Puts. Existing Chunks keep the
    /// Replicas they have until Repair runs.
    pub fn set_replication_factor(&mut self, factor: ReplicationFactor) -> Result<()> {
        self.catalog.set_replication_factor(factor)?;
        self.snapshot_after_change();
        Ok(())
    }

    /// Stores a whole file at `path`, replacing any file already there.
    pub fn put(&mut self, path: &str, mut content: impl Read) -> Result<()> {
        let path = normalise(path)?;
        self.catalog.check_can_hold_file(&path)?;
        let factor = self.catalog.replication_factor()?;
        let mut targets = self.placement_targets()?;

        let mut stored: Vec<NewChunk> = Vec::new();
        let mut size = 0u64;
        let mut buf = vec![0u8; CHUNK_SIZE];
        let result = (|| -> Result<()> {
            loop {
                let n = read_full(&mut content, &mut buf)?;
                if n == 0 {
                    break;
                }
                let id = random_id();
                let blob = self.key.seal_chunk(&id, &buf[..n]);
                let blob_size = blob.len() as u64;
                let storage_account_ids = self.place_replicas(
                    &mut targets,
                    factor,
                    &id,
                    &blob,
                    Vec::new(),
                    Shortfall::Fail,
                )?;
                stored.push(NewChunk {
                    id,
                    storage_account_ids,
                    stored_size: blob_size,
                });
                size += n as u64;
                if n < CHUNK_SIZE {
                    break;
                }
            }
            Ok(())
        })();
        drop(targets);
        let result = result.and_then(|()| self.catalog.put_file(&path, size, &stored));
        // On failure the uploaded Chunks are still garbage, so this also
        // cleans them up.
        self.collect_garbage();
        // Even a failed Put changes the Catalog, through the garbage it
        // leaves behind.
        self.snapshot_after_change();
        result
    }

    /// Streams the file at `path` into `out`, one Chunk at a time, checking
    /// each Chunk's integrity. Returns the number of bytes written.
    pub fn get(&self, path: &str, out: impl Write) -> Result<u64> {
        self.get_range(path, 0, u64::MAX, out)
    }

    /// Streams `len` bytes of the file at `path`, from `offset`, into `out`,
    /// fetching only the Chunks that cover them. A range running past the
    /// end of the file stops there. Returns the number of bytes written.
    pub fn get_range(&self, path: &str, offset: u64, len: u64, mut out: impl Write) -> Result<u64> {
        const C: u64 = CHUNK_SIZE as u64;
        let path = normalise(path)?;
        let Some(file) = self.catalog.file(&path)? else {
            return Err(if self.catalog.is_folder(&path)? {
                Error::IsAFolder(path)
            } else {
                Error::NotFound(path)
            });
        };
        let end = offset.saturating_add(len).min(file.size);
        let mut written = 0u64;
        if offset < end {
            // Every Chunk but the last holds exactly CHUNK_SIZE bytes.
            for index in offset / C..=(end - 1) / C {
                let integrity = || Error::Integrity {
                    path: path.clone(),
                    index,
                };
                let chunk = usize::try_from(index)
                    .ok()
                    .and_then(|i| file.chunks.get(i))
                    .ok_or_else(integrity)?;
                let plain = self
                    .read_chunk(&chunk.id, &chunk.holders)
                    .map_err(|failure| failure.for_chunk(path.clone(), index))?
                    .plain;
                let start = index * C;
                if plain.len() as u64 != C.min(file.size - start) {
                    return Err(integrity());
                }
                let from =
                    usize::try_from(offset.saturating_sub(start)).map_err(|_| integrity())?;
                let to = usize::try_from(end - start)
                    .map_err(|_| integrity())?
                    .min(plain.len());
                out.write_all(&plain[from..to])?;
                written += (to - from) as u64;
            }
        }
        out.flush()?;
        Ok(written)
    }

    /// Lists the files and folders directly inside `folder`.
    pub fn list(&self, folder: &str) -> Result<Vec<Entry>> {
        let folder = normalise(folder)?;
        if let Some(file) = self.catalog.file(&folder)? {
            let name = folder.rsplit('/').next().unwrap_or_default().to_owned();
            return Ok(vec![Entry::File {
                name,
                size: file.size,
            }]);
        }
        if !self.catalog.is_folder(&folder)? {
            return Err(Error::NotFound(folder));
        }
        let prefix = folder_prefix(&folder);
        let child = |path: &str| {
            let rest = &path[prefix.len()..];
            (!rest.contains('/')).then(|| rest.to_owned())
        };
        let mut entries = BTreeMap::new();
        for path in self.catalog.folders_under(&prefix)? {
            if let Some(name) = child(&path) {
                entries.insert(name.clone(), Entry::Folder { name });
            }
        }
        for (path, size) in self.catalog.files_under(&prefix)? {
            if let Some(name) = child(&path) {
                entries.insert(name.clone(), Entry::File { name, size });
            }
        }
        Ok(entries.into_values().collect())
    }

    /// What is at `path`, and when it last changed.
    pub fn stat(&self, path: &str) -> Result<Stat> {
        let path = normalise(path)?;
        if let Some((size, modified)) = self.catalog.file_stat(&path)? {
            return Ok(Stat::File { size, modified });
        }
        match self.catalog.folder_stat(&path)? {
            Some(modified) => Ok(Stat::Folder { modified }),
            None => Err(Error::NotFound(path)),
        }
    }

    /// Makes an empty folder inside an existing one.
    pub fn mkdir(&mut self, path: &str) -> Result<()> {
        self.catalog.make_folder(&normalise(path)?)?;
        self.snapshot_after_change();
        Ok(())
    }

    /// Moves a file or folder. The destination must not exist.
    pub fn mv(&mut self, from: &str, to: &str) -> Result<()> {
        self.catalog.rename(&normalise(from)?, &normalise(to)?)?;
        self.snapshot_after_change();
        Ok(())
    }

    /// Deletes a file, or a folder and everything in it.
    pub fn rm(&mut self, path: &str) -> Result<()> {
        let path = normalise(path)?;
        if path == "/" {
            return Err(Error::InvalidPath(path));
        }
        self.catalog.remove(&path)?;
        self.collect_garbage();
        self.snapshot_after_change();
        Ok(())
    }

    /// Uploads one Chunk's blob until, with the targets already `placed`,
    /// it is on `factor` distinct Storage Accounts. An account whose upload
    /// fails is skipped for the rest of the Put and another is tried;
    /// returns the accounts that newly hold a Replica.
    fn place_replicas(
        &self,
        targets: &mut [PlacementTarget<'_>],
        factor: ReplicationFactor,
        id: &str,
        blob: &[u8],
        mut placed: Vec<usize>,
        shortfall: Shortfall,
    ) -> Result<Vec<i64>> {
        let needed = factor.get() as usize;
        let placed_before = placed.len();
        while placed.len() < needed {
            let more = choose_replica_targets(targets, needed, &placed, &self.instance_id);
            let found = placed.len() + more.len();
            if found < needed && (more.is_empty() || shortfall == Shortfall::Fail) {
                if shortfall == Shortfall::Accept {
                    break;
                }
                let no_room = Error::NoRoom {
                    needed: factor.get(),
                    found: u32::try_from(found).unwrap_or(u32::MAX),
                };
                // Running out because a Provider failed is reported as that failure.
                return Err(targets
                    .iter_mut()
                    .find_map(|t| t.failure.take())
                    .map_or(no_room, Error::from));
            }
            for i in more {
                let target = &mut targets[i];
                match self.upload(id, blob, target.account)? {
                    Ok(locator) => {
                        self.catalog
                            .blob_uploaded(id, target.account.id, locator.as_ref())?;
                        target.uploaded(blob.len() as u64);
                        placed.push(i);
                    }
                    Err(e) => {
                        target.excluded = true;
                        target.failure = Some(e);
                    }
                }
            }
        }
        Ok(placed[placed_before..]
            .iter()
            .map(|&i| targets[i].account.id)
            .collect())
    }

    /// Every Storage Account with the Room it has left, reading each
    /// Provider's free space live; one that cannot report it takes nothing.
    /// Ownership is checked as each Chunk is placed.
    fn placement_targets(&self) -> Result<Vec<PlacementTarget<'_>>> {
        self.accounts
            .iter()
            .filter(|account| !account.is_lost())
            .map(|account| {
                let used = self.catalog.storage_account_usage(account.id)?.bytes;
                let LiveRoom { room, unreadable } = account.live_room(used);
                Ok(PlacementTarget {
                    account,
                    room,
                    excluded: unreadable.is_some(),
                    failure: unreadable,
                })
            })
            .collect()
    }

    /// Reads a Chunk from the first Replica that can be fetched and passes
    /// its integrity check. Taken Over accounts are still read from: their
    /// Replicas still count.
    fn read_chunk(&self, chunk_id: &str, holders: &[i64]) -> Result<FetchedChunk, ChunkFailure> {
        let mut failure = None;
        for account in holders.iter().filter_map(|id| self.storage_account(*id)) {
            match self.fetch_replica(account, chunk_id) {
                ReplicaRead::Intact(chunk) => return Ok(chunk),
                ReplicaRead::Corrupt => failure = Some(ChunkFailure::Corrupt),
                // A corrupt Replica says more about the Chunk than a missing one.
                ReplicaRead::Failed(e) if !matches!(failure, Some(ChunkFailure::Corrupt)) => {
                    failure = Some(ChunkFailure::Unavailable(e));
                }
                ReplicaRead::Failed(_) => {}
            }
        }
        Err(failure.unwrap_or(ChunkFailure::NoReplicas))
    }

    /// Fetches the Replica of `chunk_id` on `account` and checks it.
    fn fetch_replica(&self, account: &StorageAccount, chunk_id: &str) -> ReplicaRead {
        let replica = ReplicaRef {
            chunk_id,
            account_id: account.id,
        };
        // Failing rather than reading without it: on Discord, that searches
        // only the newest messages and could call the Replica missing.
        let locator = match self.catalog.replica_locator(replica) {
            Ok(locator) => locator,
            Err(e) => {
                return ReplicaRead::Failed(ProviderError::Unavailable(format!(
                    "the Catalog could not say where the Replica is: {e}"
                )));
            }
        };
        match account
            .provider()
            .and_then(|p| p.get_blob(chunk_id, locator.as_ref()))
        {
            Ok(blob) => match self.key.open_chunk(chunk_id, &blob) {
                Some(plain) => ReplicaRead::Intact(FetchedChunk { blob, plain }),
                None => ReplicaRead::Corrupt,
            },
            Err(e) => ReplicaRead::Failed(e),
        }
    }

    /// How many files have a Chunk with fewer Replicas than the Replication
    /// Factor.
    pub fn under_replicated_files(&self) -> Result<u64> {
        let factor = self.catalog.replication_factor()?;
        self.catalog.under_replicated_files(factor)
    }

    /// Checks that every Replica in the Catalog still exists and passes its
    /// integrity check. Missing and corrupt Replicas are dropped, which may
    /// leave their Chunks Under-replicated; Replicas on Unavailable Storage
    /// Accounts are skipped and still count.
    pub fn scrub(&mut self) -> Result<ScrubReport> {
        let mut report = ScrubReport::default();
        for chunk in self.catalog.chunk_replicas()? {
            for &account_id in &chunk.holders {
                let Some(account) = self.storage_account(account_id) else {
                    continue;
                };
                let replica = ReplicaRef {
                    chunk_id: &chunk.id,
                    account_id,
                };
                match self.fetch_replica(account, &chunk.id) {
                    ReplicaRead::Intact(_) => {}
                    ReplicaRead::Corrupt => {
                        report.corrupt += 1;
                        self.catalog.discard_replica(replica)?;
                    }
                    ReplicaRead::Failed(ProviderError::NotFound(_)) => {
                        report.missing += 1;
                        self.catalog.forget_replica(replica)?;
                    }
                    ReplicaRead::Failed(_) => {
                        report.skipped += 1;
                        continue;
                    }
                }
                report.checked += 1;
            }
        }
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

    /// When Scrub last ran, and what it found; `None` if it never has.
    pub fn last_scrub(&self) -> Result<Option<LastScrub>> {
        self.catalog
            .last_scrub()?
            .map(|json| {
                serde_json::from_slice(&json)
                    .map_err(|e| Error::CorruptCatalog(format!("the last Scrub: {e}")))
            })
            .transpose()
    }

    /// Makes new Replicas, following the usual placement rules and Room,
    /// until every Chunk meets the Replication Factor, and removes Replicas
    /// beyond it. Chunks that cannot be repaired now (no readable Replica,
    /// or nowhere to put one) are left and counted in the report.
    pub fn repair(&mut self) -> Result<RepairReport> {
        let factor = self.catalog.replication_factor()?;
        let replicas_per_chunk = factor.get() as usize;
        let mut report = RepairReport::default();
        let mut targets = self.placement_targets()?;
        let mut ownership = HashMap::new();
        for chunk in self.catalog.chunk_replicas()? {
            if chunk.holders.len() > replicas_per_chunk {
                for account_id in
                    self.extra_replicas(&chunk.holders, replicas_per_chunk, &mut ownership)
                {
                    self.catalog.discard_replica(ReplicaRef {
                        chunk_id: &chunk.id,
                        account_id,
                    })?;
                    report.replicas_removed += 1;
                }
                continue;
            }
            if chunk.holders.len() == replicas_per_chunk {
                continue;
            }
            let Ok(FetchedChunk { blob, .. }) = self.read_chunk(&chunk.id, &chunk.holders) else {
                continue;
            };
            let placed = held_by(&targets, &chunk.holders);
            // Whatever cannot be placed now, the next Repair tries again.
            let added = self.place_replicas(
                &mut targets,
                factor,
                &chunk.id,
                &blob,
                placed,
                Shortfall::Accept,
            )?;
            report.replicas_added += self.record_replicas(&chunk.id, &added, &blob)?;
        }
        drop(targets);
        // Uploads that were not recorded are garbage.
        self.collect_garbage();
        self.snapshot_after_change();
        report.under_replicated_files = self.under_replicated_files()?;
        Ok(report)
    }

    /// Moves every Replica on `account_id` elsewhere, so each of its Chunks
    /// meets the Replication Factor without it. Every move is planned
    /// against live Room first, and nothing moves unless all of them fit.
    /// Each Chunk is read from any good Replica, the draining account's
    /// first. Stops at the first failure; Replicas already added stay.
    /// Returns how many new Replicas were added.
    fn drain(&self, account_id: i64, name: &str) -> Result<u64> {
        let factor = self.catalog.replication_factor()?;
        let mut holders: HashMap<String, Vec<i64>> = self
            .catalog
            .chunk_replicas()?
            .into_iter()
            .map(|c| (c.id, c.holders))
            .collect();
        let drained: Vec<DrainedReplica> = self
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
            .collect();
        let chunks_without_room = self.plan_drain(account_id, factor, &drained)?;
        if chunks_without_room > 0 {
            return Err(Error::NoRoomToDrain {
                name: name.to_owned(),
                chunks: chunks_without_room,
            });
        }

        let mut targets = self.drain_targets(account_id)?;
        let mut replicas_added = 0;
        for DrainedReplica {
            replica,
            other_holders,
        } in drained
        {
            let moved =
                self.move_replica(&mut targets, factor, account_id, &replica, &other_holders);
            match moved {
                Ok(added) => replicas_added += added,
                Err(source) => {
                    return Err(Error::DrainInterrupted {
                        name: name.to_owned(),
                        replicas_added,
                        source: Box::new(source),
                    });
                }
            }
        }
        Ok(replicas_added)
    }

    /// Gives a drained Replica's Chunk the Replicas it lacks without
    /// `account_id`, then discards the drained one. Returns how many were
    /// added.
    fn move_replica(
        &self,
        targets: &mut [PlacementTarget<'_>],
        factor: ReplicationFactor,
        account_id: i64,
        replica: &HeldReplica,
        other_holders: &[i64],
    ) -> Result<u64> {
        let mut added = 0;
        if other_holders.len() < factor.get() as usize {
            let sources: Vec<i64> = std::iter::once(account_id)
                .chain(other_holders.iter().copied())
                .collect();
            let FetchedChunk { blob, .. } = self
                .read_chunk(&replica.chunk_id, &sources)
                .map_err(|failure| failure.for_chunk(replica.path.clone(), replica.index))?;
            let placed = held_by(targets, other_holders);
            let new_holders = self.place_replicas(
                targets,
                factor,
                &replica.chunk_id,
                &blob,
                placed,
                Shortfall::Fail,
            )?;
            added = self.record_replicas(&replica.chunk_id, &new_holders, &blob)?;
        }
        self.catalog.discard_replica(ReplicaRef {
            chunk_id: &replica.chunk_id,
            account_id,
        })?;
        Ok(added)
    }

    /// Records the Replicas of a Chunk just uploaded to `new_holders`.
    /// Returns how many there were.
    fn record_replicas(&self, chunk_id: &str, new_holders: &[i64], blob: &[u8]) -> Result<u64> {
        for &account_id in new_holders {
            let replica = ReplicaRef {
                chunk_id,
                account_id,
            };
            self.catalog.add_replica(replica, blob.len() as u64)?;
        }
        Ok(new_holders.len() as u64)
    }

    /// How many of a Drain's Chunks would find no Room, choosing each one's
    /// missing Replicas exactly as the Drain will but without uploading.
    /// An account that cannot report its free space is reported as that
    /// failure rather than as a lack of Room.
    fn plan_drain(
        &self,
        account_id: i64,
        factor: ReplicationFactor,
        drained: &[DrainedReplica],
    ) -> Result<u64> {
        let needed = factor.get() as usize;
        let mut targets = self.drain_targets(account_id)?;
        let mut chunks_without_room = 0;
        for DrainedReplica {
            replica,
            other_holders,
        } in drained
        {
            let placed = held_by(&targets, other_holders);
            let more = choose_replica_targets(&mut targets, needed, &placed, &self.instance_id);
            if placed.len() + more.len() < needed {
                chunks_without_room += 1;
                continue;
            }
            for i in more {
                targets[i].uploaded(replica.size);
            }
        }
        if chunks_without_room > 0
            && let Some(failure) = targets.iter_mut().find_map(|t| t.failure.take())
        {
            return Err(failure.into());
        }
        Ok(chunks_without_room)
    }

    /// Placement targets for Draining `account_id`, which takes nothing.
    fn drain_targets(&self, account_id: i64) -> Result<Vec<PlacementTarget<'_>>> {
        let mut targets = self.placement_targets()?;
        for target in &mut targets {
            if target.account.id == account_id {
                target.excluded = true;
                // Being unreachable is no reason the others lack Room.
                target.failure = None;
            }
        }
        Ok(targets)
    }

    /// Which of a Chunk's Replicas to remove so `keep` remain. Those on
    /// accounts this Instance owns and can reach are kept first, then
    /// spread over as many distinct Providers as possible. `ownership`
    /// caches each account's ownership check.
    fn extra_replicas(
        &self,
        holders: &[i64],
        keep: usize,
        ownership: &mut HashMap<i64, bool>,
    ) -> Vec<i64> {
        let mut is_reachable = |id: i64| {
            *ownership.entry(id).or_insert_with(|| {
                self.storage_account(id)
                    .is_some_and(|a| a.is_ours(&self.instance_id))
            })
        };
        let (reachable, unreachable): (Vec<i64>, Vec<i64>) =
            holders.iter().partition(|&&id| is_reachable(id));
        let mut used_providers = HashSet::new();
        let mut kept: Vec<i64> = Vec::new();
        for mut group in [reachable, unreachable] {
            let picked = spread_over_providers(
                &mut group,
                keep - kept.len(),
                &mut used_providers,
                |&id| {
                    self.storage_account(id)
                        .map_or("", StorageAccount::provider_id)
                },
                |_, _| true,
            );
            kept.extend(picked.into_iter().map(|i| group[i]));
        }
        holders
            .iter()
            .copied()
            .filter(|id| !kept.contains(id))
            .collect()
    }

    fn storage_account(&self, id: i64) -> Option<&StorageAccount> {
        self.accounts.iter().find(|a| a.id == id)
    }

    /// Uploads blob `id` to `account`, recorded as garbage first so a
    /// partly written blob is cleaned up. A copy an earlier upload left
    /// unclaimed, as one cut off by a crash is, is deleted first: uploading
    /// again would claim its record and leave that copy on a Provider that
    /// keeps both, such as Discord (#72). Fails only on a Catalog error.
    fn upload(
        &self,
        id: &str,
        blob: &[u8],
        account: &StorageAccount,
    ) -> Result<Result<Option<Locator>, ProviderError>> {
        let provider = match account.provider() {
            Ok(provider) => provider,
            Err(e) => return Ok(Err(e)),
        };
        if let Some(earlier) = self.catalog.expected_blob(id, account.id)? {
            if let Err(e) = provider.delete_blob(id, earlier.locator.as_ref()) {
                return Ok(Err(e));
            }
            self.catalog.forget_garbage(&earlier)?;
        }
        self.catalog.expect_blob(id, account.id)?;
        Ok(provider.put_blob(id, blob))
    }

    /// Deletes blobs no file refers to any more, only from Storage Accounts
    /// this Instance still owns. Failures are left for the next attempt.
    fn collect_garbage(&self) {
        let Ok(garbage) = self.catalog.garbage() else {
            return;
        };
        let mut owned_by_us = HashMap::new();
        for g in garbage {
            let Some(account) = self.storage_account(g.account_id) else {
                continue;
            };
            let owned = *owned_by_us
                .entry(account.id)
                .or_insert_with(|| account.is_ours(&self.instance_id));
            if owned
                && let Ok(provider) = account.provider()
                && provider.delete_blob(&g.blob_id, g.locator.as_ref()).is_ok()
            {
                let _ = self.catalog.forget_garbage(&g);
            }
        }
    }
}

/// What Scrub found.
#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct ScrubReport {
    /// Replicas looked at: intact, missing or corrupt. Skipped ones are
    /// not included.
    pub checked: u64,
    /// Replicas whose blob was gone; dropped.
    pub missing: u64,
    /// Replicas that failed their integrity check; dropped and deleted.
    pub corrupt: u64,
    /// Replicas on Unavailable Storage Accounts; kept.
    pub skipped: u64,
    /// Files Under-replicated afterwards.
    pub under_replicated_files: u64,
}

/// A Scrub that ran: when, and what it found.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct LastScrub {
    pub at: SystemTime,
    pub report: ScrubReport,
}

/// How to remove a Storage Account that still holds Replicas.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Removal {
    /// Drain it first: move its Replicas onto other Storage Accounts.
    /// Refused before anything moves if they lack the Room.
    Drain,
    /// Remove it at once, leaving its Chunks Under-replicated until Repair.
    Force,
}

/// What removing a Storage Account did.
#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct RemovalReport {
    /// New Replicas added on other accounts in place of the ones it held.
    pub replicas_added: u64,
    /// Files Under-replicated afterwards.
    pub under_replicated_files: u64,
    /// Blobs left behind on the account's storage, not deleted.
    pub blobs_left: u64,
    /// Whether our Owner Marker was left on its storage, which could not be
    /// reached to delete it.
    pub owner_marker_left: bool,
}

/// What Repair did.
#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct RepairReport {
    /// New Replicas made for Under-replicated Chunks.
    pub replicas_added: u64,
    /// Replicas beyond the Replication Factor, removed.
    pub replicas_removed: u64,
    /// Files still Under-replicated afterwards.
    pub under_replicated_files: u64,
}

/// What fetching one Replica found.
enum ReplicaRead {
    Intact(FetchedChunk),
    /// It was fetched but failed its integrity check.
    Corrupt,
    Failed(ProviderError),
}

/// A Chunk read back from one of its Replicas.
struct FetchedChunk {
    /// The encrypted blob as stored, ready to copy to another account.
    blob: Vec<u8>,
    plain: Vec<u8>,
}

impl ChunkFailure {
    /// The error for Chunk `index` of the file at `path`.
    fn for_chunk(self, path: String, index: u64) -> Error {
        match self {
            ChunkFailure::Corrupt => Error::Integrity { path, index },
            ChunkFailure::Unavailable(source) => Error::ChunkUnavailable {
                path,
                index,
                source,
            },
            ChunkFailure::NoReplicas => Error::ChunkHasNoReplicas { path, index },
        }
    }
}

/// A Replica on a Storage Account being Drained, and which other accounts
/// hold its Chunk.
struct DrainedReplica {
    replica: HeldReplica,
    other_holders: Vec<i64>,
}

/// The indexes of the `targets` that are among `accounts`.
fn held_by(targets: &[PlacementTarget<'_>], accounts: &[i64]) -> Vec<usize> {
    targets
        .iter()
        .enumerate()
        .filter(|(_, t)| accounts.contains(&t.account.id))
        .map(|(i, _)| i)
        .collect()
}

/// Why no Replica of a Chunk could be read.
enum ChunkFailure {
    /// The Catalog records no Replica of it at all.
    NoReplicas,
    /// At least one Replica was fetched, but none passed its integrity check.
    Corrupt,
    /// No Replica could be fetched; holds the last error.
    Unavailable(ProviderError),
}

/// Reads until `buf` is full or the input ends.
fn read_full(r: &mut impl Read, buf: &mut [u8]) -> io::Result<usize> {
    let mut filled = 0;
    while filled < buf.len() {
        match r.read(&mut buf[filled..]) {
            Ok(0) => break,
            Ok(n) => filled += n,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
            Err(e) => return Err(e),
        }
    }
    Ok(filled)
}
