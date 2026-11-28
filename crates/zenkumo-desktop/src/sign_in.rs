//! Signing in to an Instance as a Device: the address and Device Token the
//! user gives, checked against the Instance itself.

use serde::{Deserialize, Serialize};
use zenkumo_core::DeviceToken;
use zenkumo_instance::{Client, ClientError};

/// Which Instance this app works with, as remembered between launches. The
/// Device Token is kept apart, in the OS keychain.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InstanceAddress {
    pub url: String,
    /// Plain HTTP beyond this machine, for a private network such as
    /// Tailscale (ADR 0011).
    pub allow_plain_http: bool,
}

/// A field of the sign-in form.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Field {
    Address,
    DeviceToken,
}

/// Why signing in failed, said next to the field it is about.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FieldError {
    pub field: Field,
    pub message: String,
}

impl FieldError {
    fn on(field: Field, message: impl Into<String>) -> FieldError {
        FieldError {
            field,
            message: message.into(),
        }
    }
}

/// What the Instance was found to be on signing in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reached {
    /// It serves nothing until it is unlocked with the Passphrase.
    Locked,
    Unlocked,
}

/// Reaches the Instance at `address` with `token`, so a wrong address or
/// Device Token is caught here, on the form, and not later.
pub fn sign_in(address: &InstanceAddress, token: &str) -> Result<(Client, Reached), FieldError> {
    let url = address.url.trim();
    let token = token.trim();
    if url.is_empty() {
        return Err(FieldError::on(
            Field::Address,
            "Give the Instance's address, such as https://zenkumo.example.com",
        ));
    }
    if token.is_empty() {
        return Err(FieldError::on(
            Field::DeviceToken,
            "Paste the Device Token made for this Device with `zenkumo device add <name>` on the Instance",
        ));
    }
    let client = Client::new(url, DeviceToken::new(token), address.allow_plain_http)
        .map_err(|e| on_address(url, &e))?;
    match client.status() {
        Ok(_) => Ok((client, Reached::Unlocked)),
        Err(ClientError::Locked(_)) => Ok((client, Reached::Locked)),
        Err(ClientError::UnknownDeviceToken(_)) => Err(FieldError::on(
            Field::DeviceToken,
            "This Instance does not know this Device Token; it may have been revoked",
        )),
        Err(e) => Err(on_address(url, &e)),
    }
}

/// What is wrong with the address, in this form's words.
fn on_address(url: &str, error: &ClientError) -> FieldError {
    let message = match error {
        ClientError::PlainHttp { .. } => format!(
            "{url} is plain HTTP to another machine, so the Device Token and Passphrase would cross the network unprotected; use https://, or on a private network such as Tailscale tick \u{201c}Allow plain HTTP\u{201d}"
        ),
        e => e.to_string(),
    };
    FieldError::on(Field::Address, message)
}
