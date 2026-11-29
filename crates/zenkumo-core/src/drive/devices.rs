//! Devices: the machines allowed to reach the Instance (ADR 0007).

use std::fmt;
use std::path::{Path, PathBuf};

use blake2::{Blake2s256, Digest};

use super::{CATALOG_FILE, Drive};
use crate::catalog::Catalog;
use crate::crypto::random_bytes;
use crate::error::{Error, Result};

/// The secret one Device uses to reach the Instance. Only its hash is
/// stored, so it is shown once, when the Device is added.
#[derive(Clone, PartialEq, Eq)]
pub struct DeviceToken(String);

impl DeviceToken {
    /// A Device Token as the Device presents it.
    #[must_use]
    pub fn new(token: impl Into<String>) -> Self {
        DeviceToken(token.into())
    }

    fn generate() -> Self {
        DeviceToken(hex::encode(random_bytes::<32>()))
    }

    /// The secret itself, to show the user or send to the Instance.
    #[must_use]
    pub fn expose(&self) -> &str {
        &self.0
    }

    fn hash(&self) -> [u8; 32] {
        Blake2s256::digest(self.0.as_bytes()).into()
    }
}

impl fmt::Debug for DeviceToken {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("DeviceToken(..)")
    }
}

/// A one-time code that signs in a new Instance's first Device (#177). It
/// lives only in the Instance's memory and its log: whoever can read the
/// log already controls the machine.
///
/// Sixteen characters from Crockford's base32, 80 bits, shown in four
/// groups of four. Typed back, case, spaces and dashes don't matter, and
/// O, I and L read as 0, 1 and 1.
pub struct SetupCode(String);

/// Crockford's base32: no I, L, O or U.
const SETUP_CODE_ALPHABET: &[u8; 32] = b"0123456789ABCDEFGHJKMNPQRSTVWXYZ";

impl SetupCode {
    #[must_use]
    pub fn generate() -> Self {
        let bits = random_bytes::<10>()
            .iter()
            .fold(0u128, |acc, &b| acc << 8 | u128::from(b));
        let mut shown = String::with_capacity(19);
        for i in 0..16 {
            if i > 0 && i % 4 == 0 {
                shown.push('-');
            }
            let symbol = (bits >> (5 * (15 - i))) & 0x1f;
            shown.push(char::from(SETUP_CODE_ALPHABET[symbol as usize]));
        }
        SetupCode(shown)
    }

    /// The code itself, to print in the Instance's log.
    #[must_use]
    pub fn expose(&self) -> &str {
        &self.0
    }

    /// Whether `given` is this code, however it was typed. Compares hashes,
    /// so how long it takes says nothing about how much of it was right.
    #[must_use]
    pub fn matches(&self, given: &str) -> bool {
        let canonical = |code: &str| -> [u8; 32] {
            let typed: String = code
                .chars()
                .filter(|c| !matches!(c, '-' | ' '))
                .map(|c| match c.to_ascii_uppercase() {
                    'O' => '0',
                    'I' | 'L' => '1',
                    c => c,
                })
                .collect();
            Blake2s256::digest(typed.as_bytes()).into()
        };
        canonical(&self.0) == canonical(given)
    }
}

impl fmt::Debug for SetupCode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("SetupCode(..)")
    }
}

/// A Virtual Drive opened without its Passphrase: it can tell which Device
/// a Device Token belongs to, and nothing else until it is unlocked.
pub struct LockedDrive {
    home: PathBuf,
    catalog: Catalog,
}

impl LockedDrive {
    pub fn open(home: &Path) -> Result<LockedDrive> {
        let catalog_file = home.join(CATALOG_FILE);
        if !catalog_file.exists() {
            return Err(Error::NotInitialised(home.display().to_string()));
        }
        Ok(LockedDrive {
            home: home.to_owned(),
            catalog: Catalog::open(&catalog_file)?,
        })
    }

    /// The name of the Device this Device Token belongs to, if any.
    pub fn device(&self, token: &DeviceToken) -> Result<Option<String>> {
        self.catalog.device_by_token_hash(&token.hash())
    }

    /// The names of the Devices allowed to reach the Instance.
    pub fn devices(&self) -> Result<Vec<String>> {
        self.catalog.devices()
    }

    /// Allows a new Device to reach the Instance before it is unlocked, as
    /// its first Device is (#177). The Catalog Snapshot that records it is
    /// owed until the drive is next unlocked.
    pub fn add_device(&mut self, name: &str) -> Result<DeviceToken> {
        let token = DeviceToken::generate();
        self.catalog.add_device(name, &token.hash())?;
        self.catalog.set_snapshot_owed(true)?;
        Ok(token)
    }

    /// Unlocks the drive; a wrong Passphrase is rejected.
    pub fn unlock(&self, passphrase: &str) -> Result<Drive> {
        Drive::open(&self.home, passphrase)
    }
}

impl Drive {
    /// Allows a new Device to reach the Instance, returning its Device
    /// Token. This is the only time the token can be seen.
    pub fn add_device(&mut self, name: &str) -> Result<DeviceToken> {
        let token = DeviceToken::generate();
        self.catalog.add_device(name, &token.hash())?;
        self.snapshot_after_change();
        Ok(token)
    }

    /// The name of the Device this Device Token belongs to, if any.
    pub fn device(&self, token: &DeviceToken) -> Result<Option<String>> {
        self.catalog.device_by_token_hash(&token.hash())
    }

    /// The names of the Devices allowed to reach the Instance. Their Device
    /// Tokens are never shown again.
    pub fn devices(&self) -> Result<Vec<String>> {
        self.catalog.devices()
    }

    /// Shuts out a Device at once; every other Device keeps its access.
    pub fn revoke_device(&mut self, name: &str) -> Result<()> {
        self.catalog.remove_device(name)?;
        self.snapshot_after_change();
        Ok(())
    }
}
