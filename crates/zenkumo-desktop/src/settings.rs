//! The Settings screen's work: the Replication Factor and the Passphrase.

use zenkumo_core::ReplicationFactor;
use zenkumo_instance::admin::{Admin, Done};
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

/// Has the Instance keep the Passphrase and unlock itself at every start,
/// or, with `None`, forget it (ADR 0014). Returns whether it now does.
///
/// # Errors
///
/// A wrong Passphrase, or what the Instance said.
pub fn unlock_itself(client: &Client, passphrase: Option<&str>) -> Result<bool, String> {
    if passphrase.is_some_and(str::is_empty) {
        return Err("Give the drive's Passphrase".to_owned());
    }
    let admin = Admin::UnlockItself {
        passphrase: passphrase.map(str::to_owned),
    };
    match client.admin(&admin) {
        Ok(Done::UnlocksItself { unlocks_itself }) => Ok(unlocks_itself),
        Ok(_) => Ok(passphrase.is_some()),
        Err(ClientError::WrongPassphrase(_)) => Err("That isn't the drive's Passphrase".to_owned()),
        Err(e) => Err(e.to_string()),
    }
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

/// The Change Passphrase form's fields, in order.
pub const PASSPHRASE_FIELDS: [PassphraseField; 3] = [
    PassphraseField::Current,
    PassphraseField::New,
    PassphraseField::Repeat,
];

/// What is wrong with `field` as typed, before asking the Instance (#247).
#[must_use]
pub fn check_passphrase(field: PassphraseField, form: &PassphraseForm) -> Option<String> {
    match field {
        PassphraseField::Current => form
            .current
            .is_empty()
            .then(|| "Give the Passphrase you have now".to_owned()),
        PassphraseField::New => crate::form::new_secret(&form.new, "Choose a new Passphrase"),
        PassphraseField::Repeat => {
            (form.repeat != form.new).then(|| "The two new Passphrases differ".to_owned())
        }
    }
}

/// Changes the drive's Passphrase, if the form gives the current one and
/// the new one twice alike.
///
/// # Errors
///
/// What is wrong, next to its field, or what the Instance said.
pub fn change_passphrase(client: &Client, form: &PassphraseForm) -> Result<(), PassphraseError> {
    if let Some((field, message)) =
        crate::form::first_wrong(&PASSPHRASE_FIELDS, |f| check_passphrase(f, form))
    {
        return Err(PassphraseError {
            field: Some(field),
            message,
        });
    }
    let admin = Admin::ChangePassphrase {
        current: form.current.clone(),
        passphrase: form.new.clone(),
    };
    match client.admin(&admin) {
        Ok(_) => Ok(()),
        Err(ClientError::WrongPassphrase(_)) => Err(PassphraseError {
            field: Some(PassphraseField::Current),
            message: "That isn't the drive's Passphrase".to_owned(),
        }),
        Err(e) => Err(PassphraseError {
            field: None,
            message: e.to_string(),
        }),
    }
}
