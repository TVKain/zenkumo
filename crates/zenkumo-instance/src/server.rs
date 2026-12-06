//! The Instance's side: it starts locked, and serves a machine only once
//! it presents a Sign-in secret of this Instance and the drive is unlocked
//! (ADR 0013). A new one starts with no drive at all, until its Owner's
//! first sign-in creates it (ADR 0014).

use std::io;
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use axum::extract::{Path as UrlPath, Request, State};
use axum::http::{HeaderMap, HeaderValue, Method, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{any, delete, get, post};
use axum::{Json, Router};
use base64::Engine;
use dav_server::{DavConfig, DavHandler};
use zenkumo_core::{
    Act, AppPasswordSecret, Drive, Error, InitOptions, KdfCost, LockedDrive, ReplicationFactor,
    ServingLock, SetupCode, SignInSecret, SignedIn, SnapshotSchedule,
};

use crate::admin::{self, Admin, Done, Failed};
use crate::api::{
    self, About, AppPassword, AppPasswords, ChangePassword, HandOver, InstanceState,
    MadeAppPassword, NewAppPasswordRequest, NewSignIn, NewUser, Refusal, RefusalKind,
    ResetPassword, SetupRequest, SignIn, SignInRequest, SignIns, Status, UnlockRequest, Upkeep,
    User, Users,
};
use crate::locks::ExpiringLocks;
use crate::webdav::DriveFs;

/// Where the Virtual Drive is served over WebDAV.
const DAV: &str = "/dav";

/// The longest a wrong Passphrase makes the next unlock attempt wait.
const MAX_UNLOCK_DELAY: Duration = Duration::from_secs(60);

/// How an Instance is run.
pub struct Options {
    /// How hard the Passphrase of a drive the Instance creates is to
    /// guess at: [`KdfCost::Interactive`] but in tests.
    pub kdf: KdfCost,
    /// How often Scrub runs while unlocked.
    pub scrub_every: Duration,
    /// How often the Instance retries Unavailable Storage Accounts, checks
    /// whether Scrub is due, and Repairs what is Under-replicated.
    pub check_every: Duration,
    /// Where a new Instance, one with no Users yet, logs the one-time
    /// Setup Code its Owner is made with (#177, ADR 0013).
    pub setup_code: Box<dyn Fn(&str) + Send + Sync>,
}

impl Default for Options {
    fn default() -> Self {
        Options {
            kdf: KdfCost::Interactive,
            scrub_every: Duration::from_hours(7 * 24),
            check_every: Duration::from_mins(5),
            setup_code: Box::new(|code| {
                eprintln!(
                    "zenkumo: this Instance has no Owner yet. Make yours from the desktop app, or with `zenkumo setup`, with this one-time Setup Code: {code}"
                );
            }),
        }
    }
}

/// Serves the Virtual Drive in `home` on `listener` until the process
/// stops. It starts locked, whatever state it was last left in, unless its
/// Owner chose to have it unlock itself; with no drive in `home` yet, it
/// waits for its Owner's first sign-in to create one (ADR 0014).
///
/// It calls `ready` once it has claimed `home`, with its address recorded,
/// and opened the drive: from then on, a local command finds the home
/// served. An error from `ready` stops it there.
pub fn serve(
    home: &Path,
    listener: TcpListener,
    options: &Options,
    ready: impl FnOnce() -> io::Result<()>,
) -> zenkumo_core::Result<()> {
    std::fs::create_dir_all(home)?;
    // Released when this returns or the process dies.
    let _serving = ServingLock::claim(home, &format!("http://{}", listener.local_addr()?))?;
    let phase = starting_phase(home)?;
    // Only in memory: it is useless once the Owner is made, and a restart
    // logs a fresh one.
    let has_users = match &phase {
        Phase::Empty => false,
        Phase::Locked(drive) => drive.has_users()?,
        Phase::Unlocked(drive) => drive.has_users()?,
    };
    let setup_code = (!has_users).then(SetupCode::generate);
    if let Some(code) = &setup_code {
        (options.setup_code)(code.expose());
    }
    let instance = Arc::new(Instance {
        home: home.to_owned(),
        kdf: options.kdf,
        phase: Mutex::new(phase),
        guard: Mutex::new(UnlockGuard::default()),
        sign_in_guard: Mutex::new(UnlockGuard::default()),
        setup: Mutex::new(Setup {
            code: setup_code,
            guard: UnlockGuard::default(),
        }),
        jobs: tokio::sync::Mutex::new(()),
        waiting: AtomicUsize::new(0),
        upkeep: Mutex::new(None),
        chunks_in_flight: Arc::new(tokio::sync::Semaphore::new(MIB_IN_FLIGHT as usize)),
    });
    ready()?;
    // Locks are enforced, and expire (ADR 0009).
    let fs = DriveFs::new(Arc::clone(&instance));
    let dav = DavHandler::builder()
        .filesystem(Box::new(fs.clone()))
        .locksystem(Box::new(ExpiringLocks::new()))
        .strip_prefix(DAV)
        .build_handler();
    let app = Router::new()
        .route(api::UNLOCK, post(unlock))
        .route(api::SETUP, post(make_owner))
        .route(api::SIGN_IN, post(sign_in))
        .route(api::STATUS, get(status))
        .route(api::ABOUT, get(about))
        .route(api::ADMIN, post(administer))
        .route(api::SIGN_INS, get(sign_ins).delete(sign_out_everywhere))
        .route(api::SIGN_IN_BY_ID, delete(sign_out))
        .route(api::PASSWORD, post(change_password))
        .route(
            api::APP_PASSWORDS,
            get(app_passwords).post(make_app_password),
        )
        .route(api::APP_PASSWORD_BY_ID, delete(revoke_app_password))
        .route(api::USERS, get(users).post(add_user))
        .route(api::USER, delete(remove_user))
        .route(api::USER_PASSWORD, post(reset_password_of))
        .route(
            api::USER_SIGN_INS,
            get(sign_ins_of).delete(sign_out_everywhere_of),
        )
        .route(api::USER_SIGN_IN_BY_ID, delete(sign_out_of))
        .route(api::USER_APP_PASSWORDS, get(app_passwords_of))
        .route(api::USER_APP_PASSWORD_BY_ID, delete(revoke_app_password_of))
        .route(api::OWNER, post(hand_over))
        .route(DAV, any(webdav))
        .route(&format!("{DAV}/"), any(webdav))
        .route(&format!("{DAV}/{{*path}}"), any(webdav))
        .with_state(Arc::new(App {
            instance: Arc::clone(&instance),
            dav,
            fs,
        }));
    listener.set_nonblocking(true)?;
    tokio::runtime::Builder::new_current_thread()
        .enable_io()
        .enable_time()
        .build()?
        .block_on(async {
            let listener = tokio::net::TcpListener::from_std(listener)?;
            tokio::spawn(snapshot_when_due(Arc::clone(&instance)));
            tokio::spawn(delete_garbage(Arc::clone(&instance)));
            tokio::spawn(look_after(
                Arc::clone(&instance),
                options.scrub_every,
                options.check_every,
            ));
            axum::serve(listener, app)
                .with_graceful_shutdown(stop_requested())
                .await?;
            // Changes not yet in a Catalog Snapshot go into one now.
            let instance = Arc::clone(&instance);
            tokio::task::spawn_blocking(move || on_unlocked(&instance, Drive::snapshot_pending))
                .await
                .map_err(io::Error::other)?;
            log_rate_limits();
            io::Result::Ok(())
        })?;
    Ok(())
}

/// Logs how Discord's rate limits held the Instance up, if they did; the
/// Discord bench reads it (#297).
fn log_rate_limits() {
    let limits = zenkumo_core::provider::discord_rate_limits();
    if limits.rate_limited > 0 || !limits.waited.is_zero() {
        eprintln!(
            "zenkumo: Discord rate limited {} request(s); waited {:.1}s in all; \
             scope user {}, shared {}, global {}, unstated {}; longest asked {:.1}s",
            limits.rate_limited,
            limits.waited.as_secs_f64(),
            limits.scope_user,
            limits.scope_shared,
            limits.scope_global,
            limits.scope_unstated,
            limits.longest_asked.as_secs_f64()
        );
    }
}

/// What the drive in `home` is at start: none yet, locked, or unlocked
/// with the Passphrase its Owner had the Instance keep.
fn starting_phase(home: &Path) -> zenkumo_core::Result<Phase> {
    let locked = match LockedDrive::open(home) {
        Ok(locked) => locked,
        Err(Error::NotInitialised(_)) => return Ok(Phase::Empty),
        Err(e) => return Err(e),
    };
    let Some(passphrase) = locked.kept_passphrase()? else {
        return Ok(Phase::Locked(locked));
    };
    match locked.unlock(&passphrase) {
        Ok(drive) => {
            eprintln!("zenkumo: unlocked with the Passphrase kept for it, as its Owner chose");
            Ok(Phase::Unlocked(unlocked(drive)))
        }
        // As when a restored Catalog Snapshot has an older Passphrase: a
        // User can still unlock it.
        Err(Error::WrongPassphrase) => {
            eprintln!(
                "zenkumo: warning: the Passphrase kept to unlock with is wrong; staying locked until a User unlocks it"
            );
            Ok(Phase::Locked(locked))
        }
        Err(e) => Err(e),
    }
}

/// A drive the Instance serves: its changes are batched into Catalog
/// Snapshots instead of each storing one, and leave their Garbage to
/// [`delete_garbage`] instead of deleting it before they answer (#267).
fn unlocked(mut drive: Drive) -> Box<Drive> {
    drive.defer_snapshots();
    drive.defer_garbage();
    Box::new(drive)
}

/// Deletes Garbage, a batch at a time, without holding the drive while the
/// blobs are deleted (ADR 0016); on its own, so it never waits behind Scrub
/// or Repair. After a batch that deleted nothing, as when the Providers
/// refuse, it waits a while before trying again.
async fn delete_garbage(instance: Arc<Instance>) {
    const RETRY: Duration = Duration::from_secs(60);
    let mut ticks = tokio::time::interval(Duration::from_secs(1));
    ticks.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    loop {
        ticks.tick().await;
        loop {
            let instance = Arc::clone(&instance);
            let batch = tokio::task::spawn_blocking(move || {
                let deletion = with_drive_now(&instance, |drive| drive.garbage_deletion())??;
                let deleted = deletion.run();
                let any = !deleted.is_empty();
                with_drive_now(&instance, |drive| drive.record_deleted(deleted));
                Some(any)
            })
            .await
            .ok()
            .flatten();
            match batch {
                Some(true) => {}
                Some(false) => {
                    tokio::time::sleep(RETRY).await;
                    break;
                }
                None => break,
            }
        }
    }
}

/// Runs `work` on the drive, if unlocked, from a blocking thread.
fn with_drive_now<T>(instance: &Instance, work: impl FnOnce(&mut Drive) -> T) -> Option<T> {
    match &mut *instance.phase() {
        Phase::Unlocked(drive) => Some(work(drive)),
        _ => None,
    }
}

/// Stores a Catalog Snapshot whenever the batched changes call for one.
async fn snapshot_when_due(instance: Arc<Instance>) {
    let schedule = SnapshotSchedule::default();
    let mut ticks = tokio::time::interval(Duration::from_secs(1));
    loop {
        ticks.tick().await;
        let instance = Arc::clone(&instance);
        let _ = tokio::task::spawn_blocking(move || {
            on_unlocked(&instance, |drive| {
                drive.snapshot_if_due(&schedule, Instant::now())
            });
        })
        .await;
    }
}

/// Looks after the drive while it is unlocked: every `check_every`, uses
/// Storage Accounts that are reachable again, runs Scrub once it has not
/// for `scrub_every`, and Repairs whatever is Under-replicated. Problems
/// are reported, and tried again next round.
async fn look_after(instance: Arc<Instance>, scrub_every: Duration, check_every: Duration) {
    let mut ticks = tokio::time::interval(check_every);
    ticks.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    loop {
        ticks.tick().await;
        let _turn = instance.jobs.lock().await;
        let Some(scrub_due) = with_unlocked(&instance, move |drive| {
            let back = drive.reconnect_unavailable();
            if back > 0 {
                eprintln!("zenkumo: {back} Unavailable Storage Account(s) can be reached again");
            }
            scrub_due(drive, scrub_every)
        })
        .await
        else {
            continue;
        };
        if scrub_due {
            match in_steps(&instance, Admin::Scrub).await {
                Some(Ok(Done::Scrubbed { report: r })) => eprintln!(
                    "zenkumo: Scrub checked {} Replica(s): {} missing, {} corrupt, {} skipped",
                    r.checked, r.missing, r.corrupt, r.skipped
                ),
                Some(Err(e)) => eprintln!("zenkumo: warning: Scrub failed: {e}"),
                _ => {}
            }
        }
        match with_unlocked(&instance, |drive| drive.under_replicated_files()).await {
            Some(Ok(0)) | None => {}
            Some(Ok(_)) => match in_steps(&instance, Admin::Repair).await {
                Some(Ok(Done::Repaired { report: r }))
                    if r.replicas_added + r.replicas_removed > 0 =>
                {
                    eprintln!(
                        "zenkumo: Repair added {} Replica(s), removed {}",
                        r.replicas_added, r.replicas_removed
                    );
                }
                Some(Err(e)) => eprintln!("zenkumo: warning: Repair failed: {e}"),
                _ => {}
            },
            Some(Err(e)) => eprintln!("zenkumo: warning: {e}"),
        }
        if let Some(Ok(true)) = with_unlocked(&instance, |drive| drive.purge_pending()).await {
            match in_steps(&instance, Admin::Purge).await {
                Some(Ok(Done::Purged { report: Some(r) })) => eprintln!(
                    "zenkumo: Purge of {} deleted {} blob(s) another drive left",
                    r.account, r.deleted
                ),
                Some(Err(e)) => eprintln!("zenkumo: warning: Purge failed: {e}"),
                _ => {}
            }
        }
        if let Some(true) = with_unlocked(&instance, |drive| drive.move_pending()).await {
            match in_steps(&instance, Admin::Move).await {
                Some(Ok(Done::Moved { report: Some(r) })) if r.channels > 0 => eprintln!(
                    "zenkumo: moved {} Chunk(s) of {} and deleted {} channel(s)",
                    r.moved, r.account, r.channels
                ),
                Some(Err(e)) => eprintln!("zenkumo: warning: Move failed: {e}"),
                _ => {}
            }
        }
    }
}

/// Whether Scrub has not run for `scrub_every`.
fn scrub_due(drive: &Drive, scrub_every: Duration) -> bool {
    match drive.last_scrub() {
        Ok(None) => true,
        // A last Scrub in the future means the clock moved back: scrub.
        Ok(Some(last)) => last.at.elapsed().map_or(true, |since| since >= scrub_every),
        Err(e) => {
            eprintln!("zenkumo: warning: {e}");
            false
        }
    }
}

/// Runs `admin` on the drive, taking it once per step so other requests
/// run between steps; `None` if the drive is locked.
async fn in_steps(instance: &Arc<Instance>, admin: Admin) -> Option<Result<Done, Failed>> {
    let _upkeep = UpkeepShown(instance);
    let mut next = with_unlocked(instance, move |drive| admin::start(drive, admin)).await?;
    loop {
        match next {
            Ok(admin::Step::More(job)) => {
                instance.set_upkeep(Some(job.upkeep()));
                instance.give_way().await;
                if job.waits() {
                    tokio::time::sleep(Duration::from_millis(100)).await;
                }
                next = match with_unlocked(instance, move |drive| admin::prepare(drive, job))
                    .await?
                {
                    Ok(admin::Next::Step(step)) => Ok(step),
                    Ok(admin::Next::Reach(job, turn)) => {
                        // The Storage Accounts are reached without the drive.
                        let done = tokio::task::spawn_blocking(move || turn.run()).await.ok()?;
                        with_unlocked(instance, move |drive| admin::record(drive, job, done))
                            .await?
                    }
                    Err(e) => Err(e),
                };
            }
            Ok(admin::Step::Done(done)) => {
                with_unlocked(instance, |drive| report_snapshot_problem(drive)).await;
                return Some(Ok(done));
            }
            Err(e) => return Some(Err(e)),
        }
    }
}

/// Shows no command running once the one shown ends, however it ends: done,
/// failed, locked, or its request dropped.
struct UpkeepShown<'a>(&'a Instance);

impl Drop for UpkeepShown<'_> {
    fn drop(&mut self) {
        self.0.set_upkeep(None);
    }
}

/// Runs `work` on a blocking thread on the drive, if it is unlocked.
async fn with_unlocked<T: Send + 'static>(
    instance: &Arc<Instance>,
    work: impl FnOnce(&mut Drive) -> T + Send + 'static,
) -> Option<T> {
    let instance = Arc::clone(instance);
    tokio::task::spawn_blocking(move || {
        let mut out = None;
        on_unlocked(&instance, |drive| {
            out = Some(work(drive));
            false
        });
        out
    })
    .await
    .ok()
    .flatten()
}

/// Runs `work` on the drive if it is unlocked, reporting a Catalog Snapshot
/// that could not be stored everywhere.
fn on_unlocked(instance: &Instance, work: impl FnOnce(&mut Drive) -> bool) {
    if let Phase::Unlocked(drive) = &mut *instance.phase()
        && work(drive)
    {
        report_snapshot_problem(drive);
    }
}

fn report_snapshot_problem(drive: &Drive) {
    if let Some(problem) = drive.snapshot_problem() {
        eprintln!("zenkumo: warning: {problem}");
    }
}

/// Resolves when the process is asked to stop: Ctrl-C, or SIGTERM as
/// systemd and Docker send.
async fn stop_requested() {
    #[cfg(unix)]
    {
        use tokio::signal::unix::{SignalKind, signal};
        let mut term = signal(SignalKind::terminate()).ok();
        tokio::select! {
            _ = tokio::signal::ctrl_c() => {}
            () = async {
                match term.as_mut() {
                    Some(term) => { term.recv().await; }
                    None => std::future::pending().await,
                }
            } => {}
        }
    }
    #[cfg(not(unix))]
    let _ = tokio::signal::ctrl_c().await;
}

struct App {
    instance: Arc<Instance>,
    dav: DavHandler,
    /// The filesystem `dav` serves, for requests that need it set up otherwise.
    fs: DriveFs,
}

pub(crate) struct Instance {
    /// Where the drive is, or will be once the Owner is made.
    home: PathBuf,
    /// How a drive the Instance creates locks its Master Key.
    kdf: KdfCost,
    phase: Mutex<Phase>,
    guard: Mutex<UnlockGuard>,
    /// Slows Password guessing as `guard` slows Passphrase guessing.
    sign_in_guard: Mutex<UnlockGuard>,
    setup: Mutex<Setup>,
    /// Held while a command that runs in steps does, so such commands run
    /// one at a time, though other requests run between their steps.
    jobs: tokio::sync::Mutex<()>,
    /// Requests waiting for the drive, which a long command lets go first
    /// (#175).
    waiting: AtomicUsize,
    /// The command running in steps, and how far it has got.
    upkeep: Mutex<Option<Upkeep>>,
    /// Chunks of Puts on their way to the Providers, at most
    /// [`MIB_IN_FLIGHT`] of them across the Instance, a permit a MiB.
    pub(crate) chunks_in_flight: Arc<tokio::sync::Semaphore>,
}

/// MiB of Chunks of Puts on their way at once across the Instance (#262):
/// six full Chunks, or many small ones, which a Discord account posts
/// several to a message (#287): enough for its two posts at once of three
/// full Chunks each (#295). Each Chunk counts as a MiB at least. An
/// upload at the limit reads no more from its client until one is placed.
/// On Discord, 32 put a large file at 10.4 MiB/s and 64 at 19.4 MiB/s, but
/// 64 broke the image's memory bound.
pub(crate) const MIB_IN_FLIGHT: u32 = 48;

pub(crate) enum Phase {
    /// No drive yet: the Owner's first sign-in creates it (ADR 0014).
    Empty,
    Locked(LockedDrive),
    Unlocked(Box<Drive>),
}

impl Instance {
    pub(crate) fn phase(&self) -> MutexGuard<'_, Phase> {
        self.waiting.fetch_add(1, Ordering::SeqCst);
        // A request that panicked leaves the drive as it was; keep serving.
        let phase = self
            .phase
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        self.waiting.fetch_sub(1, Ordering::SeqCst);
        phase
    }

    /// Waits, before a long command's next step, until no request is
    /// waiting for the drive. The lock is not fair: without this, a step
    /// could take the drive straight back ahead of a request that waited
    /// through the whole step before it (#175).
    /// Records the running command's progress, or that none is running.
    fn set_upkeep(&self, upkeep: Option<Upkeep>) {
        *self.upkeep.lock().unwrap_or_else(PoisonError::into_inner) = upkeep;
    }

    fn upkeep(&self) -> Option<Upkeep> {
        self.upkeep
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    async fn give_way(&self) {
        while self.waiting.load(Ordering::SeqCst) > 0 {
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
    }
}

/// The one-time Setup Code a new Instance's Owner is made with, until it is.
struct Setup {
    code: Option<SetupCode>,
    /// Slows guessing the code as a wrong Passphrase is slowed.
    guard: UnlockGuard,
}

/// Slows Passphrase guessing: each wrong Passphrase doubles how long the
/// next attempt must wait, up to `MAX_UNLOCK_DELAY`.
#[derive(Default)]
struct UnlockGuard {
    failures: u32,
    next_attempt: Option<Instant>,
}

impl UnlockGuard {
    /// How much longer the next attempt must wait, if at all.
    fn wait(&self) -> Option<Duration> {
        let left = self.next_attempt?.checked_duration_since(Instant::now())?;
        (!left.is_zero()).then_some(left)
    }

    fn failed(&mut self) {
        self.failures = self.failures.saturating_add(1);
        let delay = Duration::from_secs(1 << self.failures.min(7).saturating_sub(1));
        self.next_attempt = Some(Instant::now() + delay.min(MAX_UNLOCK_DELAY));
    }

    fn succeeded(&mut self) {
        *self = UnlockGuard::default();
    }
}

/// A request the Instance refused, with words for the user.
struct Refused(StatusCode, String, Option<RefusalKind>);

impl Refused {
    fn locked() -> Refused {
        Refused(
            StatusCode::LOCKED,
            "the Instance is locked; run `zenkumo unlock`".into(),
            None,
        )
    }
}

impl From<Error> for Refused {
    fn from(e: Error) -> Refused {
        Refused(status_for(&e), e.to_string(), admin::refusal_kind(&e))
    }
}

impl From<Failed> for Refused {
    fn from(failed: Failed) -> Refused {
        Refused(
            status_for(&failed.error),
            failed.to_string(),
            admin::refusal_kind(&failed.error),
        )
    }
}

fn status_for(e: &Error) -> StatusCode {
    match e {
        Error::WrongPassphrase | Error::WrongPassword | Error::NotAllowed(_) => {
            StatusCode::FORBIDDEN
        }
        Error::EmptyPassphrase
        | Error::InvalidPath(_)
        | Error::WeakPassword(_)
        | Error::WeakPassphrase(_)
        | Error::InvalidName(_) => StatusCode::BAD_REQUEST,
        Error::UnknownUser(_)
        | Error::UnknownSignIn(_)
        | Error::UnknownAppPassword(_)
        | Error::UnknownStorageAccount(_)
        | Error::NotFound(_) => StatusCode::NOT_FOUND,
        Error::UserExists(_)
        | Error::AlreadySetUp
        | Error::NotSetUp
        | Error::StorageAccountExists(_)
        | Error::StorageAccountAlreadyAdded { .. }
        | Error::OwnedByAnotherInstance { .. }
        | Error::NotThisStorageAccount(_)
        | Error::NoRoomToDrain { .. }
        | Error::RemovalWouldLoseFiles { .. }
        | Error::StorageAccountHasGarbage { .. } => StatusCode::CONFLICT,
        _ => StatusCode::INTERNAL_SERVER_ERROR,
    }
}

impl IntoResponse for Refused {
    fn into_response(self) -> Response {
        let unauthorized = self.0 == StatusCode::UNAUTHORIZED;
        let mut response = (
            self.0,
            Json(Refusal {
                error: self.1,
                kind: self.2,
            }),
        )
            .into_response();
        if unauthorized {
            // WebDAV clients ask for a password only when told to; an App
            // Password is the password.
            response.headers_mut().insert(
                header::WWW_AUTHENTICATE,
                HeaderValue::from_static("Basic realm=\"Zenkumo\""),
            );
        }
        response
    }
}

/// The Sign-in secret a request to the API presents, as a bearer token.
fn presented_secret(headers: &HeaderMap) -> Option<SignInSecret> {
    let value = headers.get(header::AUTHORIZATION)?.to_str().ok()?;
    Some(SignInSecret::new(value.strip_prefix("Bearer ")?))
}

/// The User's name and App Password a WebDAV client presents, as Basic
/// auth.
fn presented_app_password(headers: &HeaderMap) -> Option<(String, AppPasswordSecret)> {
    let value = headers.get(header::AUTHORIZATION)?.to_str().ok()?;
    let encoded = value.strip_prefix("Basic ")?;
    let decoded = base64::engine::general_purpose::STANDARD
        .decode(encoded)
        .ok()?;
    let decoded = String::from_utf8(decoded).ok()?;
    let (user, password) = decoded.split_once(':')?;
    Some((user.to_owned(), AppPasswordSecret::new(password)))
}

/// `$body` with `$drive` bound to the drive, locked or not: Users sign in,
/// and look after their Sign-ins, before it is unlocked. With no drive yet,
/// there is no one to be: [`Error::NotSetUp`].
macro_rules! either {
    ($phase:expr, $drive:ident => $body:expr) => {
        match $phase {
            Phase::Empty => return Err(Error::NotSetUp.into()),
            Phase::Locked($drive) => $body,
            Phase::Unlocked($drive) => $body,
        }
    };
}

/// Runs `work` on a blocking thread, with the drive in whatever phase it is
/// in, unless the request presents no Sign-in secret of this Instance.
async fn as_user<T: Send + 'static>(
    instance: Arc<Instance>,
    headers: &HeaderMap,
    work: impl FnOnce(&Instance, &mut Phase, SignedIn) -> Result<T, Refused> + Send + 'static,
) -> Result<T, Refused> {
    let secret = presented_secret(headers);
    blocking(move || {
        let mut phase = instance.phase();
        let signed_in = match &secret {
            None => None,
            Some(secret) => either!(&*phase, drive => drive.signed_in(secret)?),
        };
        let Some(signed_in) = signed_in else {
            return Err(Refused(
                StatusCode::UNAUTHORIZED,
                "this machine isn't signed in to this Instance; sign in with your name and Password".into(), None,
            ));
        };
        work(&instance, &mut phase, signed_in)
    })
    .await
}

/// Runs `work` on a blocking thread, where the drive may be used.
async fn blocking<T: Send + 'static>(
    work: impl FnOnce() -> Result<T, Refused> + Send + 'static,
) -> Result<T, Refused> {
    tokio::task::spawn_blocking(work).await.unwrap_or_else(|e| {
        Err(Refused(
            StatusCode::INTERNAL_SERVER_ERROR,
            format!("the Instance failed: {e}"),
            None,
        ))
    })
}

/// Runs `attempt` unless `guard` says to wait, slowing the next attempt
/// when it fails with `wrong`.
fn guarded<T>(
    guard: &Mutex<UnlockGuard>,
    what: &str,
    wrong: fn(&Error) -> bool,
    attempt: impl FnOnce() -> Result<T, Error>,
) -> Result<T, Refused> {
    let mut guard = guard.lock().unwrap_or_else(PoisonError::into_inner);
    if let Some(wait) = guard.wait() {
        return Err(Refused(
            StatusCode::TOO_MANY_REQUESTS,
            format!("too many {what}; try again in {}s", wait.as_secs() + 1),
            None,
        ));
    }
    match attempt() {
        Ok(done) => {
            guard.succeeded();
            Ok(done)
        }
        Err(e) => {
            if wrong(&e) {
                guard.failed();
            }
            Err(e.into())
        }
    }
}

async fn unlock(
    State(app): State<Arc<App>>,
    headers: HeaderMap,
    Json(request): Json<UnlockRequest>,
) -> Result<StatusCode, Refused> {
    as_user(
        Arc::clone(&app.instance),
        &headers,
        move |instance, phase, me| {
            me.may(Act::Unlock)?;
            let Phase::Locked(locked) = phase else {
                return Ok(StatusCode::NO_CONTENT);
            };
            let drive = guarded(
                &instance.guard,
                "unlock attempts",
                |e| matches!(e, Error::WrongPassphrase),
                || locked.unlock(&request.passphrase),
            )?;
            *phase = Phase::Unlocked(unlocked(drive));
            Ok(StatusCode::NO_CONTENT)
        },
    )
    .await
}

/// Makes a new Instance's Owner for whoever presents the Setup Code it
/// logged, and signs them in. No Sign-in secret: this is how the first one
/// is made. The Passphrase given creates the drive, or, for one made with
/// `zenkumo init`, unlocks it; either way it is left unlocked, and unlocks
/// itself from then on if the Owner asks (ADR 0014).
async fn make_owner(
    State(app): State<Arc<App>>,
    Json(request): Json<SetupRequest>,
) -> Result<(StatusCode, Json<NewSignIn>), Refused> {
    let instance = Arc::clone(&app.instance);
    blocking(move || {
        let mut phase = instance.phase();
        let mut setup = instance
            .setup
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let Setup { code, guard } = &mut *setup;
        let Some(expected) = code else {
            return Err(Refused(
                StatusCode::GONE,
                "this Instance has its Owner already; sign in with your name and Password".into(),
                None,
            ));
        };
        if let Some(wait) = guard.wait() {
            return Err(Refused(
                StatusCode::TOO_MANY_REQUESTS,
                format!(
                    "too many wrong Setup Codes; try again in {}s",
                    wait.as_secs() + 1
                ),
                None,
            ));
        }
        if !expected.matches(&request.code) {
            guard.failed();
            return Err(Refused(
                StatusCode::FORBIDDEN,
                "that is not this Instance's Setup Code; it is in the Instance's log".into(),
                None,
            ));
        }
        let SignInRequest {
            user,
            password,
            machine,
        } = &request.sign_in;
        let passphrase = &request.passphrase;
        let mut created = None;
        match &mut *phase {
            Phase::Empty => {
                let options = InitOptions {
                    passphrase: passphrase.clone(),
                    kdf: instance.kdf,
                    replication_factor: ReplicationFactor::DEFAULT,
                };
                let (drive, secret) =
                    Drive::create_with_owner(&instance.home, &options, user, password, machine)?;
                created = Some(secret);
                *phase = Phase::Unlocked(unlocked(drive));
            }
            // Made with `zenkumo init`: unlocked by whoever knows its
            // Passphrase, whatever comes of making the Owner.
            Phase::Locked(locked) => {
                let drive = guarded(&instance.guard, "unlock attempts", wrong_passphrase, || {
                    locked.unlock(passphrase)
                })?;
                *phase = Phase::Unlocked(unlocked(drive));
            }
            Phase::Unlocked(drive) => {
                guarded(&instance.guard, "unlock attempts", wrong_passphrase, || {
                    drive.check_passphrase(passphrase)
                })?;
            }
        }
        let Phase::Unlocked(drive) = &mut *phase else {
            unreachable!("unlocked above")
        };
        let secret = match created {
            Some(secret) => secret,
            None => drive.make_owner(user, password, machine)?,
        };
        *code = None;
        if request.unlock_itself
            && let Err(e) = drive.unlock_itself(Some(passphrase))
        {
            // The Owner is made all the same; Settings can try again.
            eprintln!("zenkumo: warning: could not keep the Passphrase to unlock with: {e}");
        }
        Ok((
            StatusCode::CREATED,
            Json(NewSignIn {
                secret: secret.expose().to_owned(),
            }),
        ))
    })
    .await
}

fn wrong_passphrase(e: &Error) -> bool {
    matches!(e, Error::WrongPassphrase)
}

/// Signs a User in on a machine, locked or not, with their name and
/// Password. Wrong Passwords are slowed as wrong Passphrases are.
async fn sign_in(
    State(app): State<Arc<App>>,
    Json(request): Json<SignInRequest>,
) -> Result<(StatusCode, Json<NewSignIn>), Refused> {
    let instance = Arc::clone(&app.instance);
    blocking(move || {
        let mut phase = instance.phase();
        let secret = guarded(
            &instance.sign_in_guard,
            "wrong Passwords",
            |e| matches!(e, Error::WrongPassword),
            || {
                either!(&mut *phase, drive => drive.sign_in(
                    &request.user,
                    &request.password,
                    &request.machine,
                ))
            },
        )?;
        Ok((
            StatusCode::CREATED,
            Json(NewSignIn {
                secret: secret.expose().to_owned(),
            }),
        ))
    })
    .await
}

/// Asks for no Sign-in: it tells only what the Setup Code's log line and a
/// locked drive's 423 already would.
async fn about(State(app): State<Arc<App>>) -> Result<Json<About>, Refused> {
    let instance = Arc::clone(&app.instance);
    let state = blocking(move || {
        let no_owner = instance
            .setup
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .code
            .is_some();
        if no_owner {
            return Ok(InstanceState::NoOwner);
        }
        Ok(match &*instance.phase() {
            Phase::Unlocked(_) => InstanceState::Unlocked,
            Phase::Empty | Phase::Locked(_) => InstanceState::Locked,
        })
    })
    .await?;
    Ok(Json(About {
        version: env!("CARGO_PKG_VERSION").to_owned(),
        state,
    }))
}

async fn status(State(app): State<Arc<App>>, headers: HeaderMap) -> Result<Json<Status>, Refused> {
    let upkeep = app.instance.upkeep();
    on_drive(&app, &headers, None, move |drive| {
        Ok(Json(Status {
            replication_factor: drive.replication_factor()?.get(),
            under_replicated_files: drive.under_replicated_files()?,
            last_scrub: drive.last_scrub()?,
            upkeep,
            garbage_left: drive.garbage_left()?,
            unlocks_itself: drive.unlocks_itself(),
        }))
    })
    .await
}

/// Serves the files, once unlocked, to a file manager presenting a User's
/// name and one of their App Passwords (#210), or to the desktop app's
/// Files page presenting its Sign-in. A Password never reaches them.
async fn webdav(State(app): State<Arc<App>>, request: Request) -> Response {
    // A file manager gives a name and an App Password; the desktop app's
    // Files page gives its Sign-in secret, as it does to the API.
    let app_password = presented_app_password(request.headers());
    let sign_in = presented_secret(request.headers());
    let instance = Arc::clone(&app.instance);
    let unlocked = blocking(move || {
        let phase = instance.phase();
        let known = match (&app_password, &sign_in) {
            (Some((user, secret)), _) => {
                either!(&*phase, drive => drive.app_password_user(user, secret)?).is_some()
            }
            (None, Some(secret)) => either!(&*phase, drive => drive.signed_in(secret)?).is_some(),
            (None, None) => false,
        };
        if !known {
            return Err(Refused(
                StatusCode::UNAUTHORIZED,
                "use your name and one of your App Passwords; make one from the desktop app".into(),
                None,
            ));
        }
        match &*phase {
            Phase::Unlocked(_) => Ok(()),
            Phase::Empty | Phase::Locked(_) => Err(Refused::locked()),
        }
    })
    .await;
    if let Err(refused) = unlocked {
        return refused.into_response();
    }
    let whole_get =
        request.method() == Method::GET && !request.headers().contains_key(header::RANGE);
    let response = if whole_get {
        let config = DavConfig::new().filesystem(Box::new(app.fs.for_a_whole_get()));
        app.dav.handle_with(config, request).await
    } else {
        app.dav.handle(request).await
    };
    response.map(axum::body::Body::new).into_response()
}

/// Runs `work` on the unlocked drive, for the signed-in User presenting
/// `headers`, if their Role allows `act`.
async fn on_drive<T: Send + 'static>(
    app: &App,
    headers: &HeaderMap,
    act: Option<Act>,
    work: impl FnOnce(&mut Drive) -> Result<T, Refused> + Send + 'static,
) -> Result<T, Refused> {
    as_user(Arc::clone(&app.instance), headers, move |_, phase, me| {
        if let Some(act) = act {
            me.may(act)?;
        }
        let Phase::Unlocked(drive) = phase else {
            return Err(Refused::locked());
        };
        work(drive)
    })
    .await
}

async fn administer(
    State(app): State<Arc<App>>,
    headers: HeaderMap,
    Json(request): Json<Admin>,
) -> Result<Json<Done>, Refused> {
    // Other requests run between a long command's steps; another long
    // command waits until it ends (#143).
    let _turn = if request.runs_in_steps() {
        Some(app.instance.jobs.lock().await)
    } else {
        None
    };
    let _upkeep = UpkeepShown(&app.instance);
    let mut next = on_drive(&app, &headers, Some(Act::Administer), move |drive| {
        Ok(admin::start(drive, request)?)
    })
    .await?;
    loop {
        match next {
            admin::Step::Done(done) => return Ok(Json(done)),
            admin::Step::More(job) => {
                app.instance.set_upkeep(Some(job.upkeep()));
                app.instance.give_way().await;
                if job.waits() {
                    tokio::time::sleep(Duration::from_millis(100)).await;
                }
                let prepared = on_drive(&app, &headers, Some(Act::Administer), move |drive| {
                    Ok(admin::prepare(drive, job)?)
                })
                .await?;
                next = match prepared {
                    admin::Next::Step(step) => step,
                    admin::Next::Reach(job, turn) => {
                        // The Storage Accounts are reached without the drive.
                        let done = tokio::task::spawn_blocking(move || turn.run())
                            .await
                            .map_err(|e| {
                                Refused(
                                    StatusCode::INTERNAL_SERVER_ERROR,
                                    format!("the Instance failed: {e}"),
                                    None,
                                )
                            })?;
                        on_drive(&app, &headers, Some(Act::Administer), move |drive| {
                            Ok(admin::record(drive, job, done)?)
                        })
                        .await?
                    }
                };
            }
        }
    }
}

/// Makes the asking User an App Password.
async fn make_app_password(
    State(app): State<Arc<App>>,
    headers: HeaderMap,
    Json(request): Json<NewAppPasswordRequest>,
) -> Result<Json<MadeAppPassword>, Refused> {
    as_user(Arc::clone(&app.instance), &headers, move |_, phase, me| {
        let made = either!(phase, drive => drive.make_app_password(&me.user, &request.name)?);
        Ok(Json(MadeAppPassword {
            id: made.id,
            secret: made.secret.expose().to_owned(),
        }))
    })
    .await
}

/// Admins look after Users, and every User looks after their own Sign-ins
/// and App Passwords (#211). Each route without `{user}` is the same as
/// the one with it, for the asking User. Which may do what is decided in
/// one place, `zenkumo_core::Act`.
async fn app_passwords(
    State(app): State<Arc<App>>,
    headers: HeaderMap,
) -> Result<Json<AppPasswords>, Refused> {
    listed_app_passwords(app, headers, None).await
}

async fn app_passwords_of(
    State(app): State<Arc<App>>,
    UrlPath(user): UrlPath<String>,
    headers: HeaderMap,
) -> Result<Json<AppPasswords>, Refused> {
    listed_app_passwords(app, headers, Some(user)).await
}

async fn listed_app_passwords(
    app: Arc<App>,
    headers: HeaderMap,
    user: Option<String>,
) -> Result<Json<AppPasswords>, Refused> {
    as_user(Arc::clone(&app.instance), &headers, move |_, phase, me| {
        let user = user.unwrap_or_else(|| me.user.clone());
        let listed = either!(&*phase, drive => drive.app_passwords(&me, &user)?);
        Ok(Json(AppPasswords {
            app_passwords: listed
                .into_iter()
                .map(|a| AppPassword {
                    id: a.id,
                    name: a.name,
                    created_at: a.created_at,
                    last_used: a.last_used,
                })
                .collect(),
        }))
    })
    .await
}

async fn revoke_app_password(
    State(app): State<Arc<App>>,
    UrlPath(id): UrlPath<String>,
    headers: HeaderMap,
) -> Result<StatusCode, Refused> {
    revoked_app_password(app, headers, None, id).await
}

async fn revoke_app_password_of(
    State(app): State<Arc<App>>,
    UrlPath((user, id)): UrlPath<(String, String)>,
    headers: HeaderMap,
) -> Result<StatusCode, Refused> {
    revoked_app_password(app, headers, Some(user), id).await
}

async fn revoked_app_password(
    app: Arc<App>,
    headers: HeaderMap,
    user: Option<String>,
    id: String,
) -> Result<StatusCode, Refused> {
    as_user(Arc::clone(&app.instance), &headers, move |_, phase, me| {
        let user = user.unwrap_or_else(|| me.user.clone());
        either!(phase, drive => drive.revoke_app_password(&me, &user, &id)?);
        Ok(StatusCode::NO_CONTENT)
    })
    .await
}

async fn sign_ins(
    State(app): State<Arc<App>>,
    headers: HeaderMap,
) -> Result<Json<SignIns>, Refused> {
    listed_sign_ins(app, headers, None).await
}

async fn sign_ins_of(
    State(app): State<Arc<App>>,
    UrlPath(user): UrlPath<String>,
    headers: HeaderMap,
) -> Result<Json<SignIns>, Refused> {
    listed_sign_ins(app, headers, Some(user)).await
}

async fn listed_sign_ins(
    app: Arc<App>,
    headers: HeaderMap,
    user: Option<String>,
) -> Result<Json<SignIns>, Refused> {
    as_user(Arc::clone(&app.instance), &headers, move |_, phase, me| {
        let user = user.unwrap_or_else(|| me.user.clone());
        let sign_ins = either!(&*phase, drive => drive.sign_ins(&me, &user)?);
        Ok(Json(SignIns {
            sign_ins: sign_ins
                .into_iter()
                .map(|s| SignIn {
                    id: s.id,
                    machine: s.machine,
                    created_at: s.created_at,
                    last_used: s.last_used,
                })
                .collect(),
            user: me.user,
            this_sign_in: me.sign_in,
        }))
    })
    .await
}

async fn sign_out(
    State(app): State<Arc<App>>,
    UrlPath(id): UrlPath<String>,
    headers: HeaderMap,
) -> Result<StatusCode, Refused> {
    signed_out(app, headers, None, Some(id)).await
}

async fn sign_out_of(
    State(app): State<Arc<App>>,
    UrlPath((user, id)): UrlPath<(String, String)>,
    headers: HeaderMap,
) -> Result<StatusCode, Refused> {
    signed_out(app, headers, Some(user), Some(id)).await
}

async fn sign_out_everywhere(
    State(app): State<Arc<App>>,
    headers: HeaderMap,
) -> Result<StatusCode, Refused> {
    signed_out(app, headers, None, None).await
}

async fn sign_out_everywhere_of(
    State(app): State<Arc<App>>,
    UrlPath(user): UrlPath<String>,
    headers: HeaderMap,
) -> Result<StatusCode, Refused> {
    signed_out(app, headers, Some(user), None).await
}

/// Signs out one of `user`'s Sign-ins, or all of them.
async fn signed_out(
    app: Arc<App>,
    headers: HeaderMap,
    user: Option<String>,
    sign_in: Option<String>,
) -> Result<StatusCode, Refused> {
    as_user(Arc::clone(&app.instance), &headers, move |_, phase, me| {
        let user = user.unwrap_or_else(|| me.user.clone());
        match &sign_in {
            Some(id) => either!(phase, drive => drive.sign_out(&me, &user, id)?),
            None => either!(phase, drive => drive.sign_out_everywhere(&me, &user)?),
        }
        Ok(StatusCode::NO_CONTENT)
    })
    .await
}

async fn users(State(app): State<Arc<App>>, headers: HeaderMap) -> Result<Json<Users>, Refused> {
    as_user(Arc::clone(&app.instance), &headers, |_, phase, me| {
        let users = either!(&*phase, drive => drive.users(&me)?);
        Ok(Json(Users {
            users: users
                .into_iter()
                .map(|u| User {
                    name: u.name,
                    role: u.role,
                })
                .collect(),
        }))
    })
    .await
}

async fn add_user(
    State(app): State<Arc<App>>,
    headers: HeaderMap,
    Json(request): Json<NewUser>,
) -> Result<StatusCode, Refused> {
    as_user(Arc::clone(&app.instance), &headers, move |_, phase, me| {
        either!(phase, drive => drive.add_user(&me, &request.name, &request.password)?);
        Ok(StatusCode::CREATED)
    })
    .await
}

async fn remove_user(
    State(app): State<Arc<App>>,
    UrlPath(user): UrlPath<String>,
    headers: HeaderMap,
) -> Result<StatusCode, Refused> {
    as_user(Arc::clone(&app.instance), &headers, move |_, phase, me| {
        either!(phase, drive => drive.remove_user(&me, &user)?);
        Ok(StatusCode::NO_CONTENT)
    })
    .await
}

async fn reset_password_of(
    State(app): State<Arc<App>>,
    UrlPath(user): UrlPath<String>,
    headers: HeaderMap,
    Json(request): Json<ResetPassword>,
) -> Result<StatusCode, Refused> {
    as_user(Arc::clone(&app.instance), &headers, move |_, phase, me| {
        either!(phase, drive => drive.reset_password_of(&me, &user, &request.password)?);
        Ok(StatusCode::NO_CONTENT)
    })
    .await
}

async fn hand_over(
    State(app): State<Arc<App>>,
    headers: HeaderMap,
    Json(request): Json<HandOver>,
) -> Result<StatusCode, Refused> {
    as_user(Arc::clone(&app.instance), &headers, move |_, phase, me| {
        either!(phase, drive => drive.hand_over(&me, &request.user)?);
        Ok(StatusCode::NO_CONTENT)
    })
    .await
}

/// Changes the asking User's Password, given their current one, and signs
/// out their other Sign-ins.
async fn change_password(
    State(app): State<Arc<App>>,
    headers: HeaderMap,
    Json(request): Json<ChangePassword>,
) -> Result<StatusCode, Refused> {
    let secret = presented_secret(&headers);
    as_user(Arc::clone(&app.instance), &headers, move |instance, phase, _| {
        let Some(secret) = secret else {
            unreachable!("as_user has checked it")
        };
        guarded(
            &instance.sign_in_guard,
            "wrong Passwords",
            |e| matches!(e, Error::WrongPassword),
            || either!(phase, drive => drive.change_password(&secret, &request.current, &request.new)),
        )?;
        Ok(StatusCode::NO_CONTENT)
    })
    .await
}

#[cfg(test)]
mod tests {
    use zenkumo_core::{InitOptions, KdfCost, LocalWriteLock, ReplicationFactor};

    use super::*;

    #[test]
    fn the_home_is_claimed_and_its_address_recorded_before_it_is_ready() {
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path().join("home");
        Drive::init(
            &home,
            &InitOptions {
                passphrase: "pw".into(),
                kdf: KdfCost::Testing,
                replication_factor: ReplicationFactor::new(1).unwrap(),
            },
        )
        .unwrap();
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());

        let mut checked = false;
        let stopped = serve(&home, listener, &Options::default(), || {
            match LocalWriteLock::claim(&home, || panic!("waited")) {
                Err(Error::Served(served)) => assert_eq!(served, url),
                other => panic!("a local writer was not refused: {other:?}"),
            }
            checked = true;
            Err(io::Error::other("checked; stop here"))
        });
        assert!(checked, "never ready");
        assert!(stopped.is_err());
    }
}
