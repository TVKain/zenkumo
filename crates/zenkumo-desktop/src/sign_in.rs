//! Signing in to an Instance: the address, name and Password the user
//! gives, checked against the Instance itself (ADR 0013).

use serde::{Deserialize, Serialize};
use zenkumo_core::SignInSecret;
use zenkumo_instance::{Client, ClientError, SignInDetails};

/// Which Instance this app works with, as remembered between launches. The
/// Sign-in's secret is kept apart, in the OS keychain.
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
    /// The User's name.
    User,
    Password,
    /// A new Instance's Setup Code, given only to make its Owner.
    SetupCode,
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

/// What the user typed on the sign-in form.
#[derive(Debug, Clone, Default)]
pub struct Given {
    pub user: String,
    pub password: String,
    /// Empty but on a new Instance, whose Owner it makes.
    pub setup_code: String,
}

/// Reaches the Instance at `address` with a Sign-in kept from before, so
/// a wrong address or a Sign-in since signed out is caught here.
pub fn resume(address: &InstanceAddress, secret: &str) -> Result<(Client, Reached), FieldError> {
    let url = address_of(address)?;
    let client = Client::new(
        url,
        SignInSecret::new(secret.trim()),
        address.allow_plain_http,
    )
    .map_err(|e| on_address(url, &e))?;
    match client.status() {
        Ok(_) => Ok((client, Reached::Unlocked)),
        Err(ClientError::Locked(_)) => Ok((client, Reached::Locked)),
        Err(ClientError::NotSignedIn(_)) => Err(FieldError::on(
            Field::Password,
            "This computer was signed out of this Instance; sign in again with your name and Password",
        )),
        Err(e) => Err(on_address(url, &e)),
    }
}

/// Signs in to the Instance at `address` as this computer, making the
/// Owner first when a Setup Code is given. Returns the new Sign-in's
/// secret, to keep.
pub fn sign_in(
    address: &InstanceAddress,
    given: &Given,
) -> Result<(Client, Reached, SignInSecret), FieldError> {
    let url = address_of(address)?;
    let user = given.user.trim();
    if user.is_empty() {
        return Err(FieldError::on(
            Field::User,
            "Give your name on this Instance",
        ));
    }
    if given.password.is_empty() {
        return Err(FieldError::on(Field::Password, "Give your Password"));
    }
    let machine = this_computers_name();
    let details = SignInDetails {
        user,
        password: &given.password,
        machine: &machine,
    };
    let code = given.setup_code.trim();
    let secret = if code.is_empty() {
        Client::sign_in(url, address.allow_plain_http, &details)
    } else {
        Client::make_owner(url, address.allow_plain_http, code, &details)
    }
    .map_err(|e| match e {
        ClientError::WrongPassword(_) => {
            FieldError::on(Field::Password, "That name and Password don't match")
        }
        ClientError::WrongSetupCode(_) => FieldError::on(
            Field::SetupCode,
            "That is not this Instance's Setup Code. It is in the Instance's log, or `docker compose logs zenkumo`",
        ),
        ClientError::Refused(why) if !code.is_empty() => FieldError::on(Field::SetupCode, why),
        ClientError::Refused(why) => FieldError::on(Field::Password, why),
        e => on_address(url, &e),
    })?;
    let (client, reached) = resume(address, secret.expose())?;
    Ok((client, reached, secret))
}

fn address_of(address: &InstanceAddress) -> Result<&str, FieldError> {
    let url = address.url.trim();
    if url.is_empty() {
        return Err(FieldError::on(
            Field::Address,
            "Give the Instance's address, such as https://zenkumo.example.com",
        ));
    }
    Ok(url)
}

/// The name this computer goes by, which its Sign-ins are listed under.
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
            "{url} is plain HTTP to another machine, so your Password and Passphrase would cross the network unprotected; use https://, or on a private network such as Tailscale tick \u{201c}Allow plain HTTP\u{201d}"
        ),
        e => e.to_string(),
    };
    FieldError::on(Field::Address, message)
}
