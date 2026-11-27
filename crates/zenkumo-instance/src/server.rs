//! The Instance's side: it starts locked, and serves a Device only once
//! that Device's Device Token is recognised and the drive is unlocked.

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
use zenkumo_core::{DeviceToken, Drive, Error, LockedDrive, ServingLock};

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
        Some(passphrase) => Phase::Unlocked(locked.unlock(passphrase)?),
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
        .route(api::DEVICES, get(devices).post(add_device))
        .route(api::DEVICE, delete(revoke_device))
        .route(DAV, any(webdav))
        .route(&format!("{DAV}/"), any(webdav))
        .route(&format!("{DAV}/{{*path}}"), any(webdav))
        .with_state(Arc::new(App { instance, dav }));
    listener.set_nonblocking(true)?;
    tokio::runtime::Builder::new_current_thread()
        .enable_io()
        .build()?
        .block_on(async {
            let listener = tokio::net::TcpListener::from_std(listener)?;
            axum::serve(listener, app).await
        })?;
    Ok(())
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
        let status = match e {
            Error::WrongPassphrase => StatusCode::FORBIDDEN,
            Error::DeviceExists(_) => StatusCode::CONFLICT,
            Error::UnknownDevice(_) => StatusCode::NOT_FOUND,
            _ => StatusCode::INTERNAL_SERVER_ERROR,
        };
        Refused(status, e.to_string())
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
                    *phase = Phase::Unlocked(drive);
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
