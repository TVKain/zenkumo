//! The Instance's side: it starts locked, and serves a Device only once
//! that Device's Device Token is recognised and the drive is unlocked.

use std::net::TcpListener;
use std::path::Path;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use axum::extract::State;
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use zenkumo_core::{DeviceToken, Drive, Error, LockedDrive};

use crate::api::{self, Refusal, Status, UnlockRequest};

/// The longest a wrong Passphrase makes the next unlock attempt wait.
const MAX_UNLOCK_DELAY: Duration = Duration::from_secs(60);

/// Serves the Virtual Drive in `home` on `listener` until the process
/// stops. It starts locked, whatever state it was last left in.
pub fn serve(home: &Path, listener: TcpListener) -> zenkumo_core::Result<()> {
    let instance = Arc::new(Instance {
        phase: Mutex::new(Phase::Locked(LockedDrive::open(home)?)),
        guard: Mutex::new(UnlockGuard::default()),
    });
    let app = Router::new()
        .route(api::UNLOCK, post(unlock))
        .route(api::STATUS, get(status))
        .with_state(instance);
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

struct Instance {
    phase: Mutex<Phase>,
    guard: Mutex<UnlockGuard>,
}

enum Phase {
    Locked(LockedDrive),
    Unlocked(Drive),
}

impl Instance {
    fn phase(&self) -> MutexGuard<'_, Phase> {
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
            _ => StatusCode::INTERNAL_SERVER_ERROR,
        };
        Refused(status, e.to_string())
    }
}

impl IntoResponse for Refused {
    fn into_response(self) -> Response {
        (self.0, Json(Refusal { error: self.1 })).into_response()
    }
}

/// Runs `work` on a blocking thread, as the Device presenting `headers`,
/// with the drive in whatever phase it is in.
async fn as_device<T: Send + 'static>(
    instance: Arc<Instance>,
    headers: &HeaderMap,
    work: impl FnOnce(&Instance, &mut Phase) -> Result<T, Refused> + Send + 'static,
) -> Result<T, Refused> {
    let token = headers
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Bearer "))
        .map(DeviceToken::new);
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
    State(instance): State<Arc<Instance>>,
    headers: HeaderMap,
    Json(request): Json<UnlockRequest>,
) -> Result<StatusCode, Refused> {
    as_device(instance, &headers, move |instance, phase| {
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
    })
    .await
}

async fn status(
    State(instance): State<Arc<Instance>>,
    headers: HeaderMap,
) -> Result<Json<Status>, Refused> {
    as_device(instance, &headers, |_, phase| {
        let Phase::Unlocked(drive) = phase else {
            return Err(Refused::locked());
        };
        Ok(Json(Status {
            replication_factor: drive.replication_factor()?.get(),
            under_replicated_files: drive.under_replicated_files()?,
        }))
    })
    .await
}
