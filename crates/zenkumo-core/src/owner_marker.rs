//! The Owner Marker: a small blob on every Storage Account naming the
//! Zenkumo Instance that owns it. It is plaintext on purpose: another
//! Instance, with a different Master Key, must be able to read it to refuse
//! adding the account. It holds only random identifiers.

use crate::provider::{Provider, ProviderError};

const BLOB: &str = "zenkumo-owner";
const HEADER: &str = "zenkumo-owner/v1";

/// Who a Storage Account's Owner Marker says owns it.
#[derive(Debug, PartialEq, Eq)]
pub enum Owner {
    /// No marker: no Zenkumo Instance owns the account.
    Nobody,
    Instance {
        instance_id: String,
        account_uid: String,
    },
    /// A marker this version of Zenkumo cannot read.
    Unrecognised,
}

impl Owner {
    pub fn is(&self, instance_id: &str, account_uid: &str) -> bool {
        matches!(self, Owner::Instance { instance_id: i, account_uid: a }
            if i == instance_id && a == account_uid)
    }
}

pub fn read(provider: &dyn Provider) -> Result<Owner, ProviderError> {
    let bytes = match provider.get_blob(BLOB, None) {
        Ok(bytes) => bytes,
        Err(ProviderError::NotFound(_)) => return Ok(Owner::Nobody),
        Err(e) => return Err(e),
    };
    Ok(parse(&bytes))
}

/// Reads an Owner Marker's bytes; anything but a marker this version
/// wrote is [`Owner::Unrecognised`].
pub fn parse(bytes: &[u8]) -> Owner {
    let text = String::from_utf8_lossy(bytes);
    let mut lines = text.lines();
    let field = |line: Option<&str>, key: &str| {
        line.and_then(|l| l.strip_prefix(key))
            .and_then(|v| v.strip_prefix('='))
            .map(str::to_owned)
    };
    if lines.next() != Some(HEADER) {
        return Owner::Unrecognised;
    }
    match (
        field(lines.next(), "instance"),
        field(lines.next(), "account"),
    ) {
        (Some(instance_id), Some(account_uid)) => Owner::Instance {
            instance_id,
            account_uid,
        },
        _ => Owner::Unrecognised,
    }
}

pub fn write(
    provider: &dyn Provider,
    instance_id: &str,
    account_uid: &str,
) -> Result<(), ProviderError> {
    let marker = format!("{HEADER}\ninstance={instance_id}\naccount={account_uid}\n");
    provider.put_blob(BLOB, marker.as_bytes()).map(drop)
}

pub fn remove(provider: &dyn Provider) -> Result<(), ProviderError> {
    provider.delete_blob(BLOB, None)
}
