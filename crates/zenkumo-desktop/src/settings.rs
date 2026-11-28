//! The Settings screen's work: the Replication Factor and the Passphrase.

use zenkumo_core::ReplicationFactor;
use zenkumo_instance::admin::Admin;
use zenkumo_instance::{Client, ClientError};

/// Sets how many Storage Accounts each Chunk is kept on.
///
/// # Errors
///
/// When `factor` is 0, the Instance cannot be reached, or it refuses.
pub fn set_replication_factor(client: &Client, factor: u32) -> Result<(), String> {
    let factor =
        ReplicationFactor::new(factor).ok_or("The Replication Factor must be at least 1")?;
    client
        .admin(&Admin::SetReplicationFactor { factor })
        .map_err(|e| e.to_string())?;
    Ok(())
}

/// A field of the Change Passphrase form.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PassphraseField {
    Current,
    New,
    Repeat,
}

/// Why the Passphrase was not changed: next to `field`, or for the whole
/// form.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PassphraseError {
    pub field: Option<PassphraseField>,
    pub message: String,
}

/// What the Change Passphrase form holds, as typed.
#[derive(Debug, Clone, Default)]
pub struct PassphraseForm {
    pub current: String,
    pub new: String,
    pub repeat: String,
}

/// Changes the drive's Passphrase, if the form gives the current one and
/// the new one twice alike.
///
/// # Errors
///
/// What is wrong, next to its field, or what the Instance said.
pub fn change_passphrase(client: &Client, form: &PassphraseForm) -> Result<(), PassphraseError> {
    let on = |field, message: &str| PassphraseError {
        field: Some(field),
        message: message.to_owned(),
    };
    if form.current.is_empty() {
        return Err(on(
            PassphraseField::Current,
            "Give the Passphrase you have now",
        ));
    }
    if form.new.is_empty() {
        return Err(on(PassphraseField::New, "Choose a new Passphrase"));
    }
    if form.repeat != form.new {
        return Err(on(
            PassphraseField::Repeat,
            "The two new Passphrases differ",
        ));
    }
    let admin = Admin::ChangePassphrase {
        current: form.current.clone(),
        passphrase: form.new.clone(),
    };
    match client.admin(&admin) {
        Ok(_) => Ok(()),
        Err(ClientError::WrongPassphrase(_)) => Err(on(
            PassphraseField::Current,
            "That isn't the drive's Passphrase",
        )),
        Err(e) => Err(PassphraseError {
            field: None,
            message: e.to_string(),
        }),
    }
}
