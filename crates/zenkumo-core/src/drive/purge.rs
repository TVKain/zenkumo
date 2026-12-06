//! Purging a Storage Account taken over (#265): deleting what another
//! Virtual Drive left on it, its Chunks and Catalog Snapshots, once this
//! drive uses it.
//!
//! A Purge is asked for when the account is added, and runs afterwards as
//! upkeep, a page of the account's blobs at a time. Each page is listed and
//! its Chunks deleted without the Drive (ADR 0016); the Drive is taken in
//! between to pick which of them go. A blob this Catalog knows of stays:
//! every blob of this drive's is recorded before it is uploaded, so a Chunk
//! placed meanwhile is never deleted. Nor is a Catalog Snapshot of this
//! drive's, or anything on the account Zenkumo did not write.
//!
//! Where it has got is kept in the Catalog, so a Purge carries on after a
//! restart. A page's deletions are only counted done once the next page is
//! listed: until then, it starts again from that page.

use std::collections::HashSet;
use std::fmt;
use std::sync::Arc;

use serde::{Deserialize, Serialize};

use super::Drive;
use super::accounts::StorageAccount;
use super::in_steps::{Prepared, Progress, UpkeepTurn, UpkeepTurnDone};
use crate::provider::{BlobPage, ListedBlob, ProviderError};
use crate::{Error, Result, snapshot};

/// A Purge asked for and not finished, as the Catalog keeps it.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
struct Pending {
    account: i64,
    /// Where the page being purged starts: `None` for the first.
    #[serde(default)]
    from: Option<String>,
    /// Blobs deleted so far.
    #[serde(default)]
    deleted: u64,
}

/// A Purge under way, from [`Drive::begin_purge`].
pub struct PurgeInProgress {
    pending: Pending,
    name: String,
    /// The Chunks picked to go from the page listed last, deleted in the
    /// next turn.
    doomed: Vec<ListedBlob>,
    /// The page listed last ended the account's blobs.
    listed_all: bool,
}

impl fmt::Debug for PurgeInProgress {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PurgeInProgress")
            .field("account", &self.name)
            .field("deleted", &self.pending.deleted)
            .finish_non_exhaustive()
    }
}

impl PurgeInProgress {
    /// The Storage Account it purges.
    #[must_use]
    pub fn account(&self) -> &str {
        &self.name
    }

    fn more(&self) -> bool {
        !(self.listed_all && self.doomed.is_empty())
    }

    /// Blobs deleted so far; how many there are is not known.
    #[must_use]
    pub fn progress(&self) -> Progress {
        Progress {
            done: self.pending.deleted,
            of: 0,
        }
    }
}

/// A Purge's turn at the Storage Account: run without the Drive.
pub(super) struct PurgeTurn {
    account: Arc<StorageAccount>,
    doomed: Vec<ListedBlob>,
    from: Option<String>,
}

impl fmt::Debug for PurgeTurn {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PurgeTurn")
            .field("doomed", &self.doomed.len())
            .finish_non_exhaustive()
    }
}

/// What a [`PurgeTurn`] did.
pub(super) struct PurgeTurnDone {
    deleted: u64,
    listed: Result<BlobPage, ProviderError>,
    /// Where the page listed starts.
    from: Option<String>,
}

impl fmt::Debug for PurgeTurnDone {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PurgeTurnDone")
            .field("deleted", &self.deleted)
            .finish_non_exhaustive()
    }
}

impl PurgeTurn {
    /// Deletes the Chunks picked last turn, then lists the next page.
    pub(super) fn run(self) -> PurgeTurnDone {
        let PurgeTurn {
            account,
            doomed,
            from,
        } = self;
        let mut deleted = 0;
        let listed = account.provider().and_then(|provider| {
            for blob in &doomed {
                match provider.delete_blob(&blob.id, blob.at.as_ref()) {
                    // Gone already, as after a restart mid-page.
                    Ok(()) | Err(ProviderError::NotFound(_)) => deleted += 1,
                    Err(e) => return Err(e),
                }
            }
            provider.list_blobs(from.as_deref())
        });
        PurgeTurnDone {
            deleted,
            listed,
            from,
        }
    }
}

/// What a finished Purge did.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PurgeReport {
    /// The Storage Account purged.
    pub account: String,
    /// Blobs of another drive's deleted from it.
    pub deleted: u64,
}

impl Drive {
    /// Starts purging Storage Account `account_id` once it is added.
    pub(super) fn ask_purge(&mut self, account_id: i64) -> Result<()> {
        let mut pending = self.pending_purges()?;
        pending.retain(|p| p.account != account_id);
        pending.push(Pending {
            account: account_id,
            from: None,
            deleted: 0,
        });
        self.set_pending_purges(&pending)
    }

    /// Whether a Purge is waiting to run or carry on.
    pub fn purge_pending(&self) -> Result<bool> {
        Ok(self
            .pending_purges()?
            .iter()
            .any(|p| self.accounts.iter().any(|a| a.id == p.account)))
    }

    /// The next Purge to run, from where it got to; `None` if there is
    /// none.
    pub fn begin_purge(&mut self) -> Result<Option<PurgeInProgress>> {
        let mut pending = self.pending_purges()?;
        // An account removed since needs no Purge.
        let before = pending.len();
        pending.retain(|p| self.accounts.iter().any(|a| a.id == p.account));
        if pending.len() != before {
            self.set_pending_purges(&pending)?;
        }
        let Some(first) = pending.into_iter().next() else {
            return Ok(None);
        };
        let name = self
            .accounts
            .iter()
            .find(|a| a.id == first.account)
            .map_or_else(String::new, |a| a.name().to_owned());
        Ok(Some(PurgeInProgress {
            pending: first,
            name,
            doomed: Vec::new(),
            listed_all: false,
        }))
    }

    /// Takes `purge`'s next step. Returns whether any is left.
    pub fn purge_step(&mut self, purge: &mut PurgeInProgress) -> Result<bool> {
        match self.prepare_purge_step(purge)? {
            Prepared::Done(more) => Ok(more),
            Prepared::Reach(turn) => self.record_purge_step(purge, turn.run()),
        }
    }

    /// Prepares a [`Drive::purge_step`]: run the turn without the Drive,
    /// then give it to [`Drive::record_purge_step`].
    pub fn prepare_purge_step(&mut self, purge: &mut PurgeInProgress) -> Result<Prepared> {
        if !purge.more() {
            return Ok(Prepared::Done(false));
        }
        let Some(account) = self.accounts.iter().find(|a| a.id == purge.pending.account) else {
            return Ok(Prepared::Done(false));
        };
        Ok(Prepared::Reach(UpkeepTurn::purge(PurgeTurn {
            account: Arc::clone(account),
            doomed: std::mem::take(&mut purge.doomed),
            from: purge.pending.from.clone(),
        })))
    }

    /// Records what `purge`'s turn did, and picks what goes of the blobs it
    /// listed. Returns whether any step is left.
    pub fn record_purge_step(
        &mut self,
        purge: &mut PurgeInProgress,
        done: UpkeepTurnDone,
    ) -> Result<bool> {
        let done = done
            .purged()
            .ok_or_else(|| Error::CorruptCatalog("a Purge was given another's turn".into()))?;
        self.record_purge(purge, done)?;
        Ok(purge.more())
    }

    /// Ends `purge`, saying what it did.
    #[must_use]
    pub fn finish_purge(&self, purge: PurgeInProgress) -> PurgeReport {
        PurgeReport {
            account: purge.name,
            deleted: purge.pending.deleted,
        }
    }

    fn record_purge(&mut self, purge: &mut PurgeInProgress, done: PurgeTurnDone) -> Result<()> {
        purge.pending.deleted += done.deleted;
        let page = done.listed?;
        let Some(account) = self
            .accounts
            .iter()
            .find(|a| a.id == purge.pending.account)
            .cloned()
        else {
            return Ok(());
        };
        // An account another Instance has taken over since is theirs to
        // look after: its Purge ends.
        if !account.is_ours(&self.instance_id) {
            let mut pending = self.pending_purges()?;
            pending.retain(|p| p.account != purge.pending.account);
            self.set_pending_purges(&pending)?;
            purge.doomed.clear();
            purge.listed_all = true;
            return Ok(());
        }
        let provider = account.provider()?;
        let known = self
            .catalog
            .known_blobs(page.blobs.iter().map(|b| b.id.as_str()))?;
        // Blobs may share a Locator, as Chunks on one Discord message do:
        // one the Catalog knows keeps the rest there.
        let kept: HashSet<String> = page
            .blobs
            .iter()
            .filter(|b| known.contains(&b.id))
            .filter_map(|b| b.at.as_ref().map(|at| at.0.clone()))
            .collect();
        let (chunks, others): (Vec<ListedBlob>, Vec<ListedBlob>) = page
            .blobs
            .into_iter()
            .filter(|b| !known.contains(&b.id))
            .filter(|b| b.at.as_ref().is_none_or(|at| !kept.contains(&at.0)))
            .partition(|b| !b.id.starts_with("zenkumo-"));
        if !others.is_empty() {
            // A Catalog Snapshot's parts may be overwritten in place, so
            // they go while the Drive is held, when no snapshot is stored.
            let ours: HashSet<(String, Option<String>)> =
                snapshot::parts(provider)?.into_iter().collect();
            for blob in others {
                let at = blob.at.as_ref().map(|at| at.0.clone());
                if !ours.contains(&(blob.id.clone(), at)) {
                    provider.delete_blob(&blob.id, blob.at.as_ref())?;
                    purge.pending.deleted += 1;
                }
            }
        }
        purge.doomed = chunks;
        purge.listed_all = page.next.is_none();
        // The page's Chunks are not gone yet: a restart lists it again.
        purge.pending.from = done.from;
        let mut pending = self.pending_purges()?;
        match pending
            .iter_mut()
            .find(|p| p.account == purge.pending.account)
        {
            Some(p) => *p = purge.pending.clone(),
            None => pending.push(purge.pending.clone()),
        }
        if purge.listed_all && purge.doomed.is_empty() {
            pending.retain(|p| p.account != purge.pending.account);
        }
        self.set_pending_purges(&pending)?;
        // The next turn deletes this page's Chunks and lists the next.
        if let Some(next) = page.next {
            purge.pending.from = Some(next);
        }
        Ok(())
    }

    fn pending_purges(&self) -> Result<Vec<Pending>> {
        match self.catalog.purges()? {
            None => Ok(Vec::new()),
            Some(bytes) => serde_json::from_slice(&bytes)
                .map_err(|e| Error::CorruptCatalog(format!("unreadable Purges: {e}"))),
        }
    }

    fn set_pending_purges(&self, pending: &[Pending]) -> Result<()> {
        self.catalog
            .set_purges(&serde_json::to_vec(pending).expect("Purges serialise"))
    }
}
