//! Work that reaches the Storage Accounts, prepared on the Drive and run
//! without it (ADR 0016). Whoever holds the Drive takes it only to prepare
//! the work and to record what it did: uploading, downloading and deleting
//! blobs happen in between, while others use the Drive.
//!
//! The work carries what it needs from the Drive: the Storage Accounts as
//! they were, and the Master Key. Blobs it is writing are pinned meanwhile,
//! so garbage deletion run alongside leaves them alone.
//!
//! Uploads under way count against each account's Room, as if recorded,
//! so Puts run side by side keep within a Capacity Cap.

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Condvar, Mutex, PoisonError};

use super::accounts::{LiveRoom, StorageAccount};
use super::pinned::Pins;
use super::{
    ChunkFailure, Drive, FetchedChunk, PlacementTarget, ReplicaRead, ReplicationFactor, Shortfall,
    held_by, place_replicas,
};
use crate::Result;
use crate::catalog::{Garbage, ReplicaRef};
use crate::crypto::MasterKey;
use crate::provider::{Locator, Provider, ProviderError};

/// Keeps a blob from garbage until dropped.
pub(super) struct Hold {
    pins: Pins,
    id: String,
}

impl Hold {
    pub(super) fn new(pins: &Pins, id: &str) -> Hold {
        pins.pin(id);
        Hold {
            pins: pins.clone(),
            id: id.to_owned(),
        }
    }
}

impl Drop for Hold {
    fn drop(&mut self) {
        self.pins.unpin(&self.id);
    }
}

/// The uploads under way to each Storage Account, by its ID.
#[derive(Clone, Default)]
pub(super) struct InFlight(Arc<(Mutex<HashMap<i64, Flow>>, Condvar)>);

#[derive(Clone, Copy, Default)]
struct Flow {
    /// Bytes of every upload begun since the Drive was opened.
    begun: u64,
    /// Bytes of those not yet recorded in the Catalog.
    unrecorded: u64,
    /// Uploads reaching the account right now.
    uploading: usize,
}

impl InFlight {
    fn flow(&self, account_id: i64) -> Flow {
        self.lock().get(&account_id).copied().unwrap_or_default()
    }

    /// Waits until fewer than `at_once` uploads reach `account_id`, as its
    /// Provider allows, by every Put, Repair and Drain on the Instance
    /// (#262): Discord limits posts per channel. Then counts an upload of `size` bytes: reaching the
    /// account until the returned [`Slot`] is dropped, and against its Room
    /// until the [`Flight`] is, once it is recorded or has failed.
    fn begin(&self, account_id: i64, size: u64, at_once: usize) -> (Slot, Flight) {
        let (_, freed) = &*self.0;
        let mut flows = self.lock();
        while flows
            .get(&account_id)
            .is_some_and(|f| f.uploading >= at_once)
        {
            flows = freed.wait(flows).unwrap_or_else(PoisonError::into_inner);
        }
        let flow = flows.entry(account_id).or_default();
        flow.begun += size;
        flow.unrecorded += size;
        flow.uploading += 1;
        let slot = Slot {
            flows: self.clone(),
            account_id,
        };
        let flight = Flight {
            flows: self.clone(),
            account_id,
            size,
        };
        (slot, flight)
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, HashMap<i64, Flow>> {
        self.0.0.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// One upload reaching a Storage Account, counted by [`InFlight`].
struct Slot {
    flows: InFlight,
    account_id: i64,
}

impl Drop for Slot {
    fn drop(&mut self) {
        if let Some(flow) = self.flows.lock().get_mut(&self.account_id) {
            flow.uploading -= 1;
        }
        self.flows.0.1.notify_all();
    }
}

/// One upload counted against a Storage Account's Room by [`InFlight`].
struct Flight {
    flows: InFlight,
    account_id: i64,
    size: u64,
}

impl Drop for Flight {
    fn drop(&mut self) {
        if let Some(flow) = self.flows.lock().get_mut(&self.account_id) {
            flow.unrecorded -= self.size;
        }
    }
}

/// A Storage Account a Replica may go to, as the Catalog saw it.
struct Candidate {
    account: Arc<StorageAccount>,
    /// Bytes on it, counting uploads not yet recorded.
    used: u64,
    /// Bytes of uploads begun before then, so those begun since count too.
    begun: u64,
    /// Already holds a Replica of the Chunk.
    holds: bool,
    /// Recorded as expecting the blob, so a partly written one is garbage.
    expected: bool,
    /// A copy an earlier upload left unclaimed, deleted before uploading
    /// again (#72).
    earlier: Option<Garbage>,
}

/// One Chunk's blob to place on Storage Accounts until it has enough
/// Replicas, from [`Drive::placing`].
pub(super) struct Placing {
    id: String,
    candidates: Vec<Candidate>,
    /// Accounts to place nothing on, with the Provider error that excluded
    /// each, if it is still to be reported.
    excluded: HashMap<i64, Option<ProviderError>>,
    factor: ReplicationFactor,
    shortfall: Shortfall,
    instance_id: String,
    in_flight: InFlight,
    hold: Hold,
}

/// What [`Placing::run`] did, for [`Drive::record_placed`].
pub(super) struct Placed {
    id: String,
    /// The blob's size in bytes.
    size: u64,
    new_holders: Result<Vec<i64>>,
    /// Where each new Replica went.
    locators: Vec<(i64, Option<Locator>)>,
    /// Candidates nothing was uploaded to, with no earlier copy.
    untouched: Vec<i64>,
    /// Accounts whose earlier copy was deleted but whose upload failed.
    cleared: Vec<i64>,
    excluded: Vec<(i64, Option<ProviderError>)>,
    flights: Vec<Flight>,
    _hold: Hold,
}

/// A recorded [`Placed`]: the blob is no longer kept from garbage.
pub(super) struct Recorded {
    pub(super) id: String,
    /// The accounts that newly hold a Replica, or why the Chunk could not
    /// get enough.
    pub(super) new_holders: Result<Vec<i64>>,
    /// Accounts the run placed nothing more on, each with the Provider
    /// error that excluded it.
    pub(super) excluded: Vec<(i64, Option<ProviderError>)>,
    /// Its uploads, counted against Room until the Replicas are claimed.
    _flights: Vec<Flight>,
}

impl Drive {
    /// Prepares placing blob `id` on Storage Accounts until, with the
    /// `held` ones, it is on `factor` of them. Each account it may go to is
    /// recorded as expecting it first, so a partly written blob is garbage.
    pub(super) fn placing(
        &self,
        id: String,
        held: &[i64],
        excluded: HashMap<i64, Option<ProviderError>>,
        factor: ReplicationFactor,
        shortfall: Shortfall,
    ) -> Result<Placing> {
        let pin = Hold::new(&self.pins, &id);
        let mut candidates = Vec::new();
        for account in &self.accounts {
            if account.is_lost() || self.draining.holds(account.id) {
                continue;
            }
            let holds = held.contains(&account.id);
            let expected = !holds && !excluded.contains_key(&account.id);
            let earlier = if expected {
                let earlier = self.catalog.expected_blob(&id, account.id)?;
                self.catalog.expect_blob(&id, account.id)?;
                earlier.filter(|g| self.alone_at(g, account))
            } else {
                None
            };
            let flow = self.in_flight.flow(account.id);
            candidates.push(Candidate {
                account: Arc::clone(account),
                used: self.catalog.storage_account_usage(account.id)?.bytes + flow.unrecorded,
                begun: flow.begun,
                holds,
                expected,
                earlier,
            });
        }
        Ok(Placing {
            id,
            candidates,
            excluded,
            factor,
            shortfall,
            instance_id: self.instance_id.clone(),
            in_flight: self.in_flight.clone(),
            hold: pin,
        })
    }

    /// Records where [`Placing::run`] uploaded, and forgets the uploads it
    /// never made. Leaves the new Replicas to the caller to claim, while it
    /// holds the Drive: what it does not claim is garbage.
    pub(super) fn record_placed(&self, placed: Placed) -> Result<Recorded> {
        let id = &placed.id;
        for (account_id, locator) in &placed.locators {
            self.catalog
                .blob_uploaded(id, *account_id, locator.as_ref(), placed.size)?;
        }
        for &account_id in &placed.cleared {
            self.catalog.blob_uploaded(id, account_id, None, 0)?;
        }
        for &account_id in &placed.untouched {
            self.catalog.forget_garbage(&Garbage {
                blob_id: id.clone(),
                account_id,
                locator: None,
            })?;
        }
        Ok(Recorded {
            id: placed.id,
            new_holders: placed.new_holders,
            excluded: placed.excluded,
            _flights: placed.flights,
        })
    }
}

impl Placing {
    /// The blob's ID.
    pub(super) fn id(&self) -> &str {
        &self.id
    }

    /// Uploads `blob` until it has enough Replicas. An account whose
    /// upload fails is excluded and another is tried. Reads each account's
    /// Room and checks its Owner Marker live.
    pub(super) fn run(mut self, blob: &[u8]) -> Placed {
        let mut targets: Vec<PlacementTarget<'_>> = self
            .candidates
            .iter()
            .map(|c| {
                let begun_since = self.in_flight.flow(c.account.id).begun - c.begun;
                let LiveRoom { room, unreadable } = c.account.live_room(c.used + begun_since);
                PlacementTarget {
                    account: &c.account,
                    room,
                    excluded: unreadable.is_some(),
                    failure: unreadable,
                }
            })
            .collect();
        for target in &mut targets {
            if let Some(failure) = self.excluded.get_mut(&target.account.id) {
                target.excluded = true;
                target.failure = failure.take();
            }
        }
        let held: Vec<i64> = self
            .candidates
            .iter()
            .filter(|c| c.holds)
            .map(|c| c.account.id)
            .collect();
        let placed = held_by(&targets, &held);
        let earlier: HashMap<i64, &Garbage> = self
            .candidates
            .iter()
            .filter_map(|c| c.earlier.as_ref().map(|g| (c.account.id, g)))
            .collect();
        let attempted = Mutex::new(HashSet::new());
        let stored = Mutex::new(Stored::default());
        let (id, in_flight) = (&self.id, &self.in_flight);
        let new_holders = place_replicas(
            &mut targets,
            self.factor,
            &self.instance_id,
            blob.len() as u64,
            placed,
            self.shortfall,
            |account| {
                lock(&attempted).insert(account.id);
                let provider = account.provider()?;
                if let Some(earlier) = earlier.get(&account.id) {
                    provider.delete_blob(id, earlier.locator.as_ref())?;
                    lock(&stored).cleared.push(account.id);
                }
                let (slot, flight) =
                    in_flight.begin(account.id, blob.len() as u64, provider.uploads_at_once());
                let locator = provider.put_blob(id, blob)?;
                drop(slot);
                let mut stored = lock(&stored);
                stored.flights.push(flight);
                stored.cleared.retain(|&a| a != account.id);
                stored.locators.push((account.id, locator));
                Ok(())
            },
        );
        let attempted = attempted
            .into_inner()
            .unwrap_or_else(PoisonError::into_inner);
        let Stored {
            locators,
            cleared,
            flights,
        } = stored.into_inner().unwrap_or_else(PoisonError::into_inner);
        let excluded = targets
            .iter_mut()
            .filter(|t| t.excluded)
            .map(|t| (t.account.id, t.failure.take()))
            .collect();
        let untouched = self
            .candidates
            .iter()
            .filter(|c| c.expected && c.earlier.is_none() && !attempted.contains(&c.account.id))
            .map(|c| c.account.id)
            .collect();
        drop(targets);
        Placed {
            id: self.id,
            size: blob.len() as u64,
            new_holders,
            locators,
            untouched,
            cleared,
            excluded,
            flights,
            _hold: self.hold,
        }
    }
}

impl Placing {
    /// Gives up placing without uploading anything, as when the blob could
    /// not be read: the accounts expecting it expect it no more.
    pub(super) fn abandon(self) -> Placed {
        let untouched = self
            .candidates
            .iter()
            .filter(|c| c.expected && c.earlier.is_none())
            .map(|c| c.account.id)
            .collect();
        Placed {
            id: self.id,
            size: 0,
            new_holders: Ok(Vec::new()),
            locators: Vec::new(),
            untouched,
            cleared: Vec::new(),
            excluded: Vec::new(),
            flights: Vec::new(),
            _hold: self.hold,
        }
    }
}

/// What a [`Placing::run`] uploaded so far.
#[derive(Default)]
struct Stored {
    locators: Vec<(i64, Option<Locator>)>,
    cleared: Vec<i64>,
    flights: Vec<Flight>,
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Where a Replica's blob is, or why the Catalog could not say.
type ReplicaLocator = Result<Option<Locator>, String>;

/// Where to read a Chunk from: its holders, each with where its Replica is.
pub(super) struct Sources {
    chunk_id: String,
    replicas: Vec<(Arc<StorageAccount>, ReplicaLocator)>,
    key: MasterKey,
}

impl Drive {
    /// Where to read Chunk `chunk_id` from, trying `holders` in order.
    pub(super) fn sources(&self, chunk_id: &str, holders: &[i64]) -> Sources {
        let replicas = holders
            .iter()
            .filter_map(|&id| self.storage_account(id))
            .map(|account| {
                let locator = self
                    .catalog
                    .replica_locator(ReplicaRef {
                        chunk_id,
                        account_id: account.id,
                    })
                    .map_err(|e| e.to_string());
                (Arc::clone(account), locator)
            })
            .collect();
        Sources {
            chunk_id: chunk_id.to_owned(),
            replicas,
            key: self.key.clone(),
        }
    }
}

impl Sources {
    /// Reads the Chunk from the first Replica that can be fetched and
    /// passes its integrity check. Taken Over accounts are still read
    /// from: their Replicas still count.
    pub(super) fn read(&self) -> Result<FetchedChunk, ChunkFailure> {
        let mut failure = None;
        for (account, locator) in &self.replicas {
            match fetch(account, &self.chunk_id, locator, &self.key) {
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
}

impl Sources {
    /// Fetches and checks every Replica, each by its account's ID.
    pub(super) fn check_each(&self) -> Vec<(i64, ReplicaRead)> {
        self.replicas
            .iter()
            .map(|(account, locator)| {
                (
                    account.id,
                    fetch(account, &self.chunk_id, locator, &self.key),
                )
            })
            .collect()
    }
}

/// Fetches the Replica of `chunk_id` on `account`, at `locator`, and
/// checks it.
fn fetch(
    account: &StorageAccount,
    chunk_id: &str,
    locator: &ReplicaLocator,
    key: &MasterKey,
) -> ReplicaRead {
    // Failing rather than reading without it: on Discord, that searches
    // only the newest messages and could call the Replica missing.
    let locator = match locator {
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
        Ok(blob) => match key.open_chunk(chunk_id, &blob) {
            Some(plain) => ReplicaRead::Intact(FetchedChunk { blob, plain }),
            None => ReplicaRead::Corrupt,
        },
        Err(e) => ReplicaRead::Failed(e),
    }
}

/// Garbage to delete from its Storage Accounts, from
/// [`Drive::garbage_deletion`]. Run it without the Drive, then give what
/// it did to [`Drive::record_deleted`].
pub struct GarbageDeletion {
    blobs: Vec<(Garbage, Arc<StorageAccount>)>,
    instance_id: String,
    holds: Vec<Hold>,
}

/// What a [`GarbageDeletion`] deleted.
pub struct DeletedGarbage {
    deleted: Vec<Garbage>,
    _holds: Vec<Hold>,
}

impl DeletedGarbage {
    /// Whether it deleted no blob at all.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.deleted.is_empty()
    }
}

/// The most blobs one [`GarbageDeletion`] deletes, so that a long backlog
/// is worked through, and recorded, a batch at a time.
pub const GARBAGE_BATCH: usize = 64;

impl std::fmt::Debug for GarbageDeletion {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("GarbageDeletion")
            .field("blobs", &self.blobs.len())
            .finish_non_exhaustive()
    }
}

impl Drive {
    /// From now on, changes leave their Garbage to be deleted by
    /// [`Drive::garbage_deletion`] alone, outside the drive: for a
    /// long-running Instance, which runs a worker for it.
    pub fn defer_garbage(&mut self) {
        self.defer_garbage = true;
    }

    /// How many blobs of Garbage are still to be deleted.
    ///
    /// # Errors
    ///
    /// When the Catalog cannot be read.
    pub fn garbage_left(&self) -> Result<u64> {
        self.catalog.garbage_left()
    }

    /// The garbage to delete now, if any, at most `GARBAGE_BATCH` blobs:
    /// blobs no file refers to any more, except those still being read or
    /// written, or being deleted by another deletion.
    pub fn garbage_deletion(&self) -> Option<GarbageDeletion> {
        self.garbage_deletion_on(None)
    }

    /// As [`Drive::garbage_deletion`], of one Storage Account's alone when
    /// `account_id` is given.
    pub(super) fn garbage_deletion_on(&self, account_id: Option<i64>) -> Option<GarbageDeletion> {
        let garbage = self.catalog.garbage().ok()?;
        let mut holds: HashMap<String, Hold> = HashMap::new();
        let mut blobs = Vec::new();
        for g in garbage {
            if blobs.len() == GARBAGE_BATCH {
                break;
            }
            if account_id.is_some_and(|id| id != g.account_id) {
                continue;
            }
            if !holds.contains_key(&g.blob_id) && self.pins.holds(&g.blob_id) {
                continue;
            }
            let Some(account) = self.storage_account(g.account_id) else {
                continue;
            };
            if !self.deletes_alone(&g, account) {
                continue;
            }
            let account = Arc::clone(account);
            holds
                .entry(g.blob_id.clone())
                .or_insert_with(|| Hold::new(&self.pins, &g.blob_id));
            blobs.push((g, account));
        }
        (!blobs.is_empty()).then(|| GarbageDeletion {
            blobs,
            instance_id: self.instance_id.clone(),
            holds: holds.into_values().collect(),
        })
    }

    /// Whether deleting garbage `g` deletes nothing else: always, but on
    /// a Provider whose blobs share Locators. There, garbage on a Locator a
    /// Replica still has is forgotten instead, to go with the last blob
    /// there; and none is deleted while an upload to the account is still
    /// to be recorded, or another blob there is still being read or
    /// written, as that may share it.
    fn deletes_alone(&self, g: &Garbage, account: &StorageAccount) -> bool {
        let Some(at) = &g.locator else {
            return true;
        };
        if !account.provider().is_ok_and(Provider::shares_locators) {
            return true;
        }
        if self.in_flight.flow(account.id).unrecorded > 0 {
            return false;
        }
        match self.catalog.replica_at(account.id, at) {
            Ok(false) => {}
            Ok(true) => {
                let _ = self.catalog.forget_garbage(g);
                return false;
            }
            Err(_) => return false,
        }
        self.only_garbage_at(g, at)
    }

    /// Whether deleting garbage `g` before uploading its blob again
    /// deletes nothing else wanted: no Replica is at its Locator, nor
    /// another blob still being read or written. If not, it is left where
    /// it is, to go with the others there.
    fn alone_at(&self, g: &Garbage, account: &StorageAccount) -> bool {
        let Some(at) = &g.locator else {
            return true;
        };
        if !account.provider().is_ok_and(Provider::shares_locators) {
            return true;
        }
        self.catalog.replica_at(account.id, at).is_ok_and(|r| !r) && self.only_garbage_at(g, at)
    }

    /// Whether every other blob at `at`, where garbage `g` is, is garbage
    /// no longer being read or written.
    fn only_garbage_at(&self, g: &Garbage, at: &Locator) -> bool {
        self.catalog
            .garbage_at(g.account_id, at)
            .is_ok_and(|blobs| blobs.iter().all(|b| *b == g.blob_id || !self.pins.holds(b)))
    }

    /// Forgets the garbage a [`GarbageDeletion`] deleted.
    pub fn record_deleted(&self, deleted: DeletedGarbage) {
        // Forgotten before the holds go, so no other deletion takes them.
        for g in deleted.deleted {
            let _ = self.catalog.forget_garbage(&g);
        }
    }
}

impl GarbageDeletion {
    /// Deletes the blobs, only from Storage Accounts this Instance still
    /// owns. Failures are left for the next deletion.
    #[must_use]
    pub fn run(self) -> DeletedGarbage {
        let mut owned_by_us = HashMap::new();
        let mut deleted = Vec::new();
        for (g, account) in self.blobs {
            let owned = *owned_by_us
                .entry(account.id)
                .or_insert_with(|| account.is_ours(&self.instance_id));
            if owned
                && let Ok(provider) = account.provider()
                && provider.delete_blob(&g.blob_id, g.locator.as_ref()).is_ok()
            {
                deleted.push(g);
            }
        }
        DeletedGarbage {
            deleted,
            _holds: self.holds,
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::mpsc;
    use std::time::Duration;

    use super::InFlight;

    const UPLOADS_PER_ACCOUNT: usize = 2;

    #[test]
    fn an_account_takes_only_so_many_uploads_at_once() {
        let in_flight = InFlight::default();
        let mut slots: Vec<_> = (0..UPLOADS_PER_ACCOUNT)
            .map(|_| in_flight.begin(1, 10, UPLOADS_PER_ACCOUNT).0)
            .collect();
        // Another account is not held up.
        drop(in_flight.begin(2, 10, UPLOADS_PER_ACCOUNT));

        let (began, waited) = mpsc::channel();
        let more = in_flight.clone();
        let next = std::thread::spawn(move || {
            let upload = more.begin(1, 10, UPLOADS_PER_ACCOUNT);
            let _ = began.send(());
            upload
        });
        assert!(waited.recv_timeout(Duration::from_millis(200)).is_err());
        slots.pop();
        waited.recv_timeout(Duration::from_secs(10)).unwrap();
        drop(next.join().unwrap());
        assert_eq!(in_flight.flow(1).uploading, UPLOADS_PER_ACCOUNT - 1);
    }
}
