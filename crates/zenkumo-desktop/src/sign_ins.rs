//! The Sign-ins page's work: the machines the signed-in User is signed in
//! on, and signing one or all of them out (ADR 0013).

use std::time::{Duration, SystemTime};

use zenkumo_instance::{Client, ClientError, SignIns};

/// The signed-in User's Sign-ins, and which one is this app's.
///
/// # Errors
///
/// When the Instance cannot be reached, or refuses.
pub fn list(client: &Client) -> Result<SignIns, ClientError> {
    client.sign_ins()
}

/// Signs out the Sign-in `id` at once; the User's others stay signed in.
///
/// # Errors
///
/// What the Instance said.
pub fn sign_out(client: &Client, id: &str) -> Result<(), ClientError> {
    client.sign_out(id)
}

/// Ends this app's own Sign-in.
///
/// # Errors
///
/// When the Instance cannot be reached, or this Sign-in has ended already.
pub fn sign_out_here(client: &Client) -> Result<(), ClientError> {
    let listed = client.sign_ins()?;
    client.sign_out(&listed.this_sign_in)
}

/// Signs the User out on every machine, this one too.
///
/// # Errors
///
/// What the Instance said.
pub fn sign_out_everywhere(client: &Client) -> Result<(), ClientError> {
    client.sign_out_everywhere()
}

/// When a Sign-in was last used, from the seconds since the Unix epoch the
/// Instance gives.
#[must_use]
pub fn when(secs: i64) -> SystemTime {
    SystemTime::UNIX_EPOCH + Duration::from_secs(u64::try_from(secs).unwrap_or(0))
}
