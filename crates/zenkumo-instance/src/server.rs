//! The Instance's side: it starts locked, and serves a Device only once
//! that Device's Device Token is recognised and the drive is unlocked.

use std::io;
use std::net::TcpListener;
use std::path::Path;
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
    DeviceToken, Drive, Error, LockedDrive, ServingLock, SetupCode, SnapshotSchedule,
};

use crate::admin::{self, Admin, Done, Failed};
use crate::api::{
    self, AddDevice, AddedDevice, Devices, Refusal, SetupRequest, Status, UnlockRequest, Upkeep,
};
use crate::locks::ExpiringLocks;
use crate::webdav::DriveFs;

/// Where the Virtual Drive is served over WebDAV.
const DAV: &str = "/dav";

/// The longest a wrong Passphrase makes the next unlock attempt wait.
const MAX_UNLOCK_DELAY: Duration = Duration::from_secs(60);

/// How an Instance is run.
pub struct Options {
    /// Unlock at startup with this, unattended, instead of waiting for a
    /// Device to.
    pub passphrase: Option<String>,
    /// How often Scrub runs while unlocked.
    pub scrub_every: Duration,
    /// How often the Instance retries Unavailable Storage Accounts, checks
    /// whether Scrub is due, and Repairs what is Under-replicated.
    pub check_every: Duration,
    /// Where a new Instance, one with no Devices yet, logs the one-time
    /// Setup Code its first Device signs in with (#177).
    pub setup_code: Box<dyn Fn(&str) + Send + Sync>,
}

impl Default for Options {
    fn default() -> Self {
        Options {
            passphrase: None,
            scrub_every: Duration::from_hours(7 * 24),
            check_every: Duration::from_mins(5),
            setup_code: Box::new(|code| {
                eprintln!(
                    "zenkumo: this Instance has no Devices yet. Sign in to it from the desktop app with this one-time Setup Code: {code}"
                );
            }),
        }
    }
}

/// Serves the Virtual Drive in `home` on `listener` until the process
/// stops. It starts locked, whatever state it was last left in, unless
/// `options` give the Passphrase to unlock with unattended.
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
    // Released when this returns or the process dies.
    let _serving = ServingLock::claim(home, &format!("http://{}", listener.local_addr()?))?;
    let locked = LockedDrive::open(home)?;
    // Only in memory: it is useless once the first Device has signed in,
    // and a restart logs a fresh one.
    let setup_code = locked.devices()?.is_empty().then(SetupCode::generate);
    if let Some(code) = &setup_code {
        (options.setup_code)(code.expose());
    }
    let phase = match &options.passphrase {
        Some(passphrase) => Phase::Unlocked(unlocked(locked.unlock(passphrase)?)),
        None => Phase::Locked(locked),
    };
    let instance = Arc::new(Instance {
        phase: Mutex::new(phase),
        guard: Mutex::new(UnlockGuard::default()),
        setup: Mutex::new(Setup {
            code: setup_code,
            guard: UnlockGuard::default(),
        }),
        jobs: tokio::sync::Mutex::new(()),
        waiting: AtomicUsize::new(0),
        upkeep: Mutex::new(None),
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
        .route(api::SETUP, post(sign_in_with_setup_code))
        .route(api::STATUS, get(status))
        .route(api::ADMIN, post(administer))
        .route(api::DEVICES, get(devices).post(add_device))
        .route(api::DEVICE, delete(revoke_device))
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
            io::Result::Ok(())
        })?;
    Ok(())
}

/// A drive the Instance serves: its changes are batched into Catalog
/// Snapshots instead of each storing one.
fn unlocked(mut drive: Drive) -> Box<Drive> {
    drive.defer_snapshots();
    Box::new(drive)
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
                next = with_unlocked(instance, move |drive| admin::step(drive, job)).await?;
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
    phase: Mutex<Phase>,
    guard: Mutex<UnlockGuard>,
    setup: Mutex<Setup>,
    /// Held while a command that runs in steps does, so such commands run
    /// one at a time, though other requests run between their steps.
    jobs: tokio::sync::Mutex<()>,
    /// Requests waiting for the drive, which a long command lets go first
    /// (#175).
    waiting: AtomicUsize,
    /// The command running in steps, and how far it has got.
    upkeep: Mutex<Option<Upkeep>>,
}

pub(crate) enum Phase {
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

/// The one-time Setup Code a new Instance's first Device signs in with,
/// until one has.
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
struct Refused(StatusCode, String);

impl Refused {
    fn locked() -> Refused {
        Refused(
            StatusCode::LOCKED,
            "the Instance is locked; run `zenkumo unlock`".into(),
        )
    }
}

impl From<Error> for Refused {
    fn from(e: Error) -> Refused {
        Refused(status_for(&e), e.to_string())
    }
}

impl From<Failed> for Refused {
    fn from(failed: Failed) -> Refused {
        Refused(status_for(&failed.error), failed.to_string())
    }
}

fn status_for(e: &Error) -> StatusCode {
    match e {
        Error::WrongPassphrase => StatusCode::FORBIDDEN,
        Error::EmptyPassphrase | Error::InvalidPath(_) => StatusCode::BAD_REQUEST,
        Error::UnknownDevice(_) | Error::UnknownStorageAccount(_) | Error::NotFound(_) => {
            StatusCode::NOT_FOUND
        }
        Error::DeviceExists(_)
        | Error::StorageAccountExists(_)
        | Error::StorageAccountAlreadyAdded { .. }
        | Error::OwnedByAnotherInstance(_)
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
        let mut response = (self.0, Json(Refusal { error: self.1 })).into_response();
        if unauthorized {
            // WebDAV clients ask for a password only when told to; the
            // Device Token is the password.
            response.headers_mut().insert(
                header::WWW_AUTHENTICATE,
                HeaderValue::from_static("Basic realm=\"Zenkumo\""),
            );
        }
        response
    }
}

/// The Device Token a request presents: as a bearer token, or as the
/// password of Basic auth, which is what WebDAV clients send.
fn presented_token(headers: &HeaderMap) -> Option<DeviceToken> {
    let value = headers.get(header::AUTHORIZATION)?.to_str().ok()?;
    if let Some(token) = value.strip_prefix("Bearer ") {
        return Some(DeviceToken::new(token));
    }
    let encoded = value.strip_prefix("Basic ")?;
    let decoded = base64::engine::general_purpose::STANDARD
        .decode(encoded)
        .ok()?;
    let (_user, password) = String::from_utf8(decoded)
        .ok()?
        .split_once(':')
        .map(|(u, p)| (u.to_owned(), p.to_owned()))?;
    Some(DeviceToken::new(password))
}

/// Runs `work` on a blocking thread, as the Device presenting `headers`,
/// with the drive in whatever phase it is in.
async fn as_device<T: Send + 'static>(
    instance: Arc<Instance>,
    headers: &HeaderMap,
    work: impl FnOnce(&Instance, &mut Phase) -> Result<T, Refused> + Send + 'static,
) -> Result<T, Refused> {
    let token = presented_token(headers);
    tokio::task::spawn_blocking(move || {
        let mut phase = instance.phase();
        let device = match (&token, &*phase) {
            (None, _) => None,
            (Some(t), Phase::Locked(locked)) => locked.device(t)?,
            (Some(t), Phase::Unlocked(drive)) => drive.device(t)?,
        };
        if device.is_none() {
            return Err(Refused(
                StatusCode::UNAUTHORIZED,
                "not a Device Token of this Instance".into(),
            ));
        }
        work(&instance, &mut phase)
    })
    .await
    .unwrap_or_else(|e| {
        Err(Refused(
            StatusCode::INTERNAL_SERVER_ERROR,
            format!("the Instance failed: {e}"),
        ))
    })
}

async fn unlock(
    State(app): State<Arc<App>>,
    headers: HeaderMap,
    Json(request): Json<UnlockRequest>,
) -> Result<StatusCode, Refused> {
    as_device(
        Arc::clone(&app.instance),
        &headers,
        move |instance, phase| {
            let Phase::Locked(locked) = phase else {
                return Ok(StatusCode::NO_CONTENT);
            };
            let mut guard = instance
                .guard
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if let Some(wait) = guard.wait() {
                return Err(Refused(
                    StatusCode::TOO_MANY_REQUESTS,
                    format!(
                        "too many unlock attempts; try again in {}s",
                        wait.as_secs() + 1
                    ),
                ));
            }
            match locked.unlock(&request.passphrase) {
                Ok(drive) => {
                    guard.succeeded();
                    *phase = Phase::Unlocked(unlocked(drive));
                    Ok(StatusCode::NO_CONTENT)
                }
                Err(e) => {
                    if matches!(e, Error::WrongPassphrase) {
                        guard.failed();
                    }
                    Err(e.into())
                }
            }
        },
    )
    .await
}

/// Adds the first Device of a new Instance, locked or not, for whoever
/// presents the Setup Code it logged. No Device Token: this is how the
/// first Device gets one.
async fn sign_in_with_setup_code(
    State(app): State<Arc<App>>,
    Json(request): Json<SetupRequest>,
) -> Result<(StatusCode, Json<AddedDevice>), Refused> {
    let instance = Arc::clone(&app.instance);
    tokio::task::spawn_blocking(move || {
        let mut phase = instance.phase();
        let mut setup = instance
            .setup
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let Setup { code, guard } = &mut *setup;
        let Some(expected) = code else {
            return Err(Refused(
                StatusCode::GONE,
                "this Instance has Devices already; add this one from one of them, which gives it a Device Token".into(),
            ));
        };
        if let Some(wait) = guard.wait() {
            return Err(Refused(
                StatusCode::TOO_MANY_REQUESTS,
                format!(
                    "too many wrong Setup Codes; try again in {}s",
                    wait.as_secs() + 1
                ),
            ));
        }
        if !expected.matches(&request.code) {
            guard.failed();
            return Err(Refused(
                StatusCode::FORBIDDEN,
                "that is not this Instance's Setup Code; it is in the Instance's log".into(),
            ));
        }
        let token = match &mut *phase {
            Phase::Locked(locked) => locked.add_device(&request.name)?,
            Phase::Unlocked(drive) => drive.add_device(&request.name)?,
        };
        *code = None;
        Ok((
            StatusCode::CREATED,
            Json(AddedDevice {
                token: token.expose().to_owned(),
            }),
        ))
    })
    .await
    .unwrap_or_else(|e| {
        Err(Refused(
            StatusCode::INTERNAL_SERVER_ERROR,
            format!("the Instance failed: {e}"),
        ))
    })
}

async fn status(State(app): State<Arc<App>>, headers: HeaderMap) -> Result<Json<Status>, Refused> {
    let upkeep = app.instance.upkeep();
    on_drive(&app, &headers, move |drive| {
        Ok(Json(Status {
            replication_factor: drive.replication_factor()?.get(),
            under_replicated_files: drive.under_replicated_files()?,
            last_scrub: drive.last_scrub()?,
            upkeep,
        }))
    })
    .await
}

/// Serves the Virtual Drive over WebDAV to a Device, once it is unlocked.
async fn webdav(State(app): State<Arc<App>>, request: Request) -> Response {
    let unlocked = as_device(
        Arc::clone(&app.instance),
        request.headers(),
        |_, phase| match phase {
            Phase::Unlocked(_) => Ok(()),
            Phase::Locked(_) => Err(Refused::locked()),
        },
    )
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

/// Runs `work` on the unlocked drive, as the Device presenting `headers`.
async fn on_drive<T: Send + 'static>(
    app: &App,
    headers: &HeaderMap,
    work: impl FnOnce(&mut Drive) -> Result<T, Refused> + Send + 'static,
) -> Result<T, Refused> {
    as_device(Arc::clone(&app.instance), headers, |_, phase| {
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
    let mut next = on_drive(&app, &headers, move |drive| {
        Ok(admin::start(drive, request)?)
    })
    .await?;
    loop {
        match next {
            admin::Step::Done(done) => return Ok(Json(done)),
            admin::Step::More(job) => {
                app.instance.set_upkeep(Some(job.upkeep()));
                app.instance.give_way().await;
                next = on_drive(&app, &headers, move |drive| Ok(admin::step(drive, job)?)).await?;
            }
        }
    }
}

async fn devices(
    State(app): State<Arc<App>>,
    headers: HeaderMap,
) -> Result<Json<Devices>, Refused> {
    let token = presented_token(&headers);
    on_drive(&app, &headers, move |drive| {
        let this_device = match &token {
            Some(token) => drive.device(token)?,
            None => None,
        };
        Ok(Json(Devices {
            names: drive.devices()?,
            this_device,
        }))
    })
    .await
}

async fn add_device(
    State(app): State<Arc<App>>,
    headers: HeaderMap,
    Json(request): Json<AddDevice>,
) -> Result<(StatusCode, Json<AddedDevice>), Refused> {
    on_drive(&app, &headers, move |drive| {
        let token = drive.add_device(&request.name)?;
        Ok((
            StatusCode::CREATED,
            Json(AddedDevice {
                token: token.expose().to_owned(),
            }),
        ))
    })
    .await
}

async fn revoke_device(
    State(app): State<Arc<App>>,
    UrlPath(name): UrlPath<String>,
    headers: HeaderMap,
) -> Result<StatusCode, Refused> {
    on_drive(&app, &headers, move |drive| {
        drive.revoke_device(&name)?;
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
