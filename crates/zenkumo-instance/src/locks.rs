//! WebDAV locks, held in memory and enforced (ADR 0009). A computer that
//! locks a file, as Finder and Office do while one is open, keeps the other
//! computers from changing it until it unlocks.
//!
//! Every lock expires, at most an hour after it is taken or refreshed, so a
//! client that dies holding one shuts nobody out for long. Locks are gone
//! when the Instance restarts, like the Master Key.

use std::time::{Duration, SystemTime};

use dav_server::davpath::DavPath;
use dav_server::ls::{DavLock, DavLockSystem, LsFuture};
use dav_server::memls::MemLs;
use futures_util::FutureExt;
use xmltree::Element;

/// The longest a lock lasts without a refresh, whatever its client asks.
pub(crate) const LONGEST_LOCK: Duration = Duration::from_hours(1);

/// dav-server's in-memory locks, which never expire by themselves, made to
/// expire: one past its timeout is dropped when it is next in the way.
#[derive(Debug, Clone)]
pub(crate) struct ExpiringLocks(Box<MemLs>);

impl ExpiringLocks {
    pub(crate) fn new() -> ExpiringLocks {
        ExpiringLocks(MemLs::new())
    }

    /// Drops `lock` if it has expired, returning whether it had.
    async fn expired(&self, lock: &DavLock) -> bool {
        let expired = lock.timeout_at.is_some_and(|at| at <= SystemTime::now());
        if expired {
            let _ = self.0.unlock(&lock.path, &lock.token).await;
        }
        expired
    }
}

fn capped(timeout: Option<Duration>) -> Duration {
    timeout.map_or(LONGEST_LOCK, |t| t.min(LONGEST_LOCK))
}

impl DavLockSystem for ExpiringLocks {
    fn lock(
        &'_ self,
        path: &DavPath,
        principal: Option<&str>,
        owner: Option<&Element>,
        timeout: Option<Duration>,
        shared: bool,
        deep: bool,
    ) -> LsFuture<'_, Result<DavLock, DavLock>> {
        let (path, principal, owner) = (path.clone(), principal.map(str::to_owned), owner.cloned());
        async move {
            loop {
                let taken = self
                    .0
                    .lock(
                        &path,
                        principal.as_deref(),
                        owner.as_ref(),
                        Some(capped(timeout)),
                        shared,
                        deep,
                    )
                    .await;
                match taken {
                    Err(held) if self.expired(&held).await => {}
                    taken => return taken,
                }
            }
        }
        .boxed()
    }

    fn unlock(&'_ self, path: &DavPath, token: &str) -> LsFuture<'_, Result<(), ()>> {
        self.0.unlock(path, token)
    }

    fn refresh(
        &'_ self,
        path: &DavPath,
        token: &str,
        timeout: Option<Duration>,
    ) -> LsFuture<'_, Result<DavLock, ()>> {
        let (path, token) = (path.clone(), token.to_owned());
        async move {
            // An expired lock is gone: it is not brought back.
            for lock in self.0.discover(&path).await {
                if lock.token == token && self.expired(&lock).await {
                    return Err(());
                }
            }
            self.0.refresh(&path, &token, Some(capped(timeout))).await
        }
        .boxed()
    }

    fn check(
        &'_ self,
        path: &DavPath,
        principal: Option<&str>,
        ignore_principal: bool,
        deep: bool,
        submitted_tokens: &[String],
    ) -> LsFuture<'_, Result<(), DavLock>> {
        let (path, principal) = (path.clone(), principal.map(str::to_owned));
        let submitted_tokens = submitted_tokens.to_vec();
        async move {
            loop {
                let checked = self
                    .0
                    .check(
                        &path,
                        principal.as_deref(),
                        ignore_principal,
                        deep,
                        &submitted_tokens,
                    )
                    .await;
                match checked {
                    Err(held) if self.expired(&held).await => {}
                    checked => return checked,
                }
            }
        }
        .boxed()
    }

    fn discover(&'_ self, path: &DavPath) -> LsFuture<'_, Vec<DavLock>> {
        let path = path.clone();
        async move {
            let mut live = Vec::new();
            for lock in self.0.discover(&path).await {
                if !self.expired(&lock).await {
                    live.push(lock);
                }
            }
            live
        }
        .boxed()
    }

    fn delete(&'_ self, path: &DavPath) -> LsFuture<'_, Result<(), ()>> {
        self.0.delete(path)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn path(p: &str) -> DavPath {
        DavPath::new(p).unwrap()
    }

    async fn take(
        locks: &ExpiringLocks,
        p: &str,
        timeout: Option<Duration>,
    ) -> Result<DavLock, DavLock> {
        locks
            .lock(&path(p), Some("laptop"), None, timeout, false, false)
            .await
    }

    #[tokio::test]
    async fn a_lock_shuts_out_others_until_unlocked() {
        let locks = ExpiringLocks::new();
        let lock = take(&locks, "/notes.txt", None).await.unwrap();
        assert!(take(&locks, "/notes.txt", None).await.is_err());
        assert!(
            locks
                .check(&path("/notes.txt"), None, true, false, &[])
                .await
                .is_err()
        );
        let token = [lock.token.clone()];
        assert!(
            locks
                .check(&path("/notes.txt"), None, true, false, &token)
                .await
                .is_ok()
        );

        locks
            .unlock(&path("/notes.txt"), &lock.token)
            .await
            .unwrap();
        assert!(
            locks
                .check(&path("/notes.txt"), None, true, false, &[])
                .await
                .is_ok()
        );
    }

    #[tokio::test]
    async fn no_lock_lasts_longer_than_an_hour() {
        let locks = ExpiringLocks::new();
        let forever = take(&locks, "/a", None).await.unwrap();
        assert_eq!(forever.timeout, Some(LONGEST_LOCK));
        let long = take(&locks, "/b", Some(LONGEST_LOCK * 24)).await.unwrap();
        assert_eq!(long.timeout, Some(LONGEST_LOCK));
        let short = take(&locks, "/c", Some(Duration::from_secs(30)))
            .await
            .unwrap();
        assert_eq!(short.timeout, Some(Duration::from_secs(30)));

        let refreshed = locks
            .refresh(&path("/c"), &short.token, None)
            .await
            .unwrap();
        assert_eq!(refreshed.timeout, Some(LONGEST_LOCK));
    }

    #[tokio::test]
    async fn an_expired_lock_is_in_nobodys_way() {
        let locks = ExpiringLocks::new();
        let old = take(&locks, "/notes.txt", Some(Duration::from_millis(1)))
            .await
            .unwrap();
        tokio::time::sleep(Duration::from_millis(20)).await;

        assert!(
            locks
                .check(&path("/notes.txt"), None, true, false, &[])
                .await
                .is_ok()
        );
        assert!(locks.discover(&path("/notes.txt")).await.is_empty());
        assert!(
            locks
                .refresh(&path("/notes.txt"), &old.token, None)
                .await
                .is_err()
        );
        take(&locks, "/notes.txt", None).await.unwrap();
    }
}
