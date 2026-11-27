//! The Instance's side: it starts locked, and serves a Device only once
//! that Device's Device Token is recognised and the drive is unlocked.

use std::io;
use std::net::TcpListener;
use std::path::Path;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use axum::extract::{Path as UrlPath, Request, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{any, delete, get, post};
use axum::{Json, Router};
use base64::Engine;
use dav_server::DavHandler;
use dav_server::fakels::FakeLs;
use zenkumo_core::{DeviceToken, Drive, Error, LockedDrive, ServingLock, SnapshotSchedule};

use crate::admin::{self, Admin, Done, Failed};
use crate::api::{self, AddDevice, AddedDevice, Devices, Refusal, Status, UnlockRequest};
use crate::webdav::DriveFs;

/// Where the Virtual Drive is served over WebDAV.
const DAV: &str = "/dav";

/// The longest a wrong Passphrase makes the next unlock attempt wait.
const MAX_UNLOCK_DELAY: Duration = Duration::from_secs(60);

/// Serves the Virtual Drive in `home` on `listener` until the process
/// stops. It starts locked, whatever state it was last left in, unless it
/// is given the `passphrase` to unlock with unattended.
pub fn serve(
    home: &Path,
    listener: TcpListener,
    passphrase: Option<&str>,
) -> zenkumo_core::Result<()> {
    // Released when this returns or the process dies.
    let _serving = ServingLock::claim(home, &format!("http://{}", listener.local_addr()?))?;
    let locked = LockedDrive::open(home)?;
    let phase = match passphrase {
        Some(passphrase) => Phase::Unlocked(unlocked(locked.unlock(passphrase)?)),
        None => Phase::Locked(locked),
    };
    let instance = Arc::new(Instance {
        phase: Mutex::new(phase),
        guard: Mutex::new(UnlockGuard::default()),
    });
    // Locks are granted to keep clients happy, but not enforced: the last
    // completed Put wins (ADR 0007).
    let dav = DavHandler::builder()
        .filesystem(Box::new(DriveFs::new(Arc::clone(&instance))))
        .locksystem(FakeLs::new())
        .strip_prefix(DAV)
        .build_handler();
    let app = Router::new()
        .route(api::UNLOCK, post(unlock))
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
        }));
    listener.set_nonblocking(true)?;
    tokio::runtime::Builder::new_current_thread()
        .enable_io()
        .enable_time()
        .build()?
        .block_on(async {
            let listener = tokio::net::TcpListener::from_std(listener)?;
            tokio::spawn(snapshot_when_due(Arc::clone(&instance)));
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
fn unlocked(mut drive: Drive) -> Drive {
    drive.defer_snapshots();
    drive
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

/// Runs `work` on the drive if it is unlocked, reporting a Catalog Snapshot
/// that could not be stored everywhere.
fn on_unlocked(instance: &Instance, work: impl FnOnce(&mut Drive) -> bool) {
    if let Phase::Unlocked(drive) = &mut *instance.phase()
        && work(drive)
        && let Some(problem) = drive.snapshot_problem()
    {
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
}

pub(crate) struct Instance {
    phase: Mutex<Phase>,
    guard: Mutex<UnlockGuard>,
}

pub(crate) enum Phase {
    Locked(LockedDrive),
    Unlocked(Drive),
}

impl Instance {
    pub(crate) fn phase(&self) -> MutexGuard<'_, Phase> {
        // A request that panicked leaves the drive as it was; keep serving.
        self.phase
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }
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

async fn status(State(app): State<Arc<App>>, headers: HeaderMap) -> Result<Json<Status>, Refused> {
    on_drive(&app, &headers, |drive| {
        Ok(Json(Status {
            replication_factor: drive.replication_factor()?.get(),
            under_replicated_files: drive.under_replicated_files()?,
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
    app.dav
        .handle(request)
        .await
        .map(axum::body::Body::new)
        .into_response()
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
    on_drive(&app, &headers, move |drive| {
        Ok(Json(admin::run(drive, request)?))
    })
    .await
}

async fn devices(
    State(app): State<Arc<App>>,
    headers: HeaderMap,
) -> Result<Json<Devices>, Refused> {
    on_drive(&app, &headers, |drive| {
        Ok(Json(Devices {
            names: drive.devices()?,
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
