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
    /// The Device Token, or a new Instance's Setup Code: the one field
    /// takes either.
    DeviceToken,
    /// The name a Device signing in with a Setup Code gives itself.
    DeviceName,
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
            "Paste the Setup Code from a new Instance's log, or a Device Token made on another of your Devices",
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

/// Whether `given` is a Setup Code rather than a Device Token: sixteen
/// letters and digits, however they are grouped. A Device Token is 64.
#[must_use]
pub fn is_setup_code(given: &str) -> bool {
    let symbols: Vec<char> = given.chars().filter(|c| !matches!(c, '-' | ' ')).collect();
    symbols.len() == 16 && symbols.iter().all(char::is_ascii_alphanumeric)
}

/// Signs in to a new Instance, one with no Devices yet, with the Setup
/// Code it logged, as the Device `name`. Returns the Device Token it gave,
/// to keep.
pub fn sign_in_with_setup_code(
    address: &InstanceAddress,
    code: &str,
    name: &str,
) -> Result<(Client, Reached, DeviceToken), FieldError> {
    let url = address.url.trim();
    let name = name.trim();
    if url.is_empty() {
        return Err(FieldError::on(
            Field::Address,
            "Give the Instance's address, such as https://zenkumo.example.com",
        ));
    }
    if name.is_empty() {
        return Err(FieldError::on(
            Field::DeviceName,
            "Give this computer a name, such as laptop, to tell it apart from your other Devices",
        ));
    }
    let token = Client::sign_in_with_setup_code(url, address.allow_plain_http, code.trim(), name)
        .map_err(|e| match e {
            ClientError::WrongSetupCode(_) => FieldError::on(
                Field::DeviceToken,
                "That is not this Instance's Setup Code. It is in the Instance's log, or `docker compose logs zenkumo`",
            ),
            ClientError::Refused(why) => FieldError::on(Field::DeviceToken, why),
            e => on_address(url, &e),
        })?;
    let (client, reached) = sign_in(address, token.expose())?;
    Ok((client, reached, token))
}

/// The name this computer goes by, to offer as its Device's name.
#[must_use]
pub fn this_computers_name() -> String {
    let name = std::env::var("COMPUTERNAME")
        .ok()
        .or_else(|| {
            let out = std::process::Command::new("hostname").output().ok()?;
            String::from_utf8(out.stdout).ok()
        })
        .unwrap_or_default();
    let name = name.trim();
    let name = name.strip_suffix(".local").unwrap_or(name);
    if name.is_empty() {
        "desktop".to_owned()
    } else {
        name.to_owned()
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
