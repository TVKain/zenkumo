//! Chunk encryption and Master Key handling (ADR 0001, ADR 0003).
//!
//! A random 256-bit Master Key encrypts every Chunk with XChaCha20-Poly1305.
//! The Master Key itself is stored locked by a key derived from the
//! Passphrase with Argon2id.

use argon2::{Algorithm, Argon2, Params, Version};
use chacha20poly1305::aead::{Aead, KeyInit, Payload};
use chacha20poly1305::{XChaCha20Poly1305, XNonce};

use crate::{Error, Result};

const KEY_LEN: usize = 32;
const NONCE_LEN: usize = 24;
const SALT_LEN: usize = 16;
const BLOB_VERSION: u8 = 1;
const CHUNK_AAD: &[u8] = b"zenkumo/chunk/v1/";
const MASTER_KEY_AAD: &[u8] = b"zenkumo/master-key/v1";
const LOGIN_AAD: &[u8] = b"zenkumo/login/v1/";
const SNAPSHOT_AAD: &[u8] = b"zenkumo/snapshot/v1/";

/// Binds a Catalog Snapshot part to its snapshot, position and part count,
/// so parts cannot be reordered, dropped or mixed between snapshots.
/// Where a piece of a Catalog Snapshot belongs: part `index` of the
/// `parts` making up snapshot number `seq`.
#[derive(Debug, Clone, Copy)]
pub struct SnapshotPart {
    pub seq: u64,
    pub index: u32,
    pub parts: u32,
}

impl SnapshotPart {
    fn aad(self) -> Vec<u8> {
        let Self { seq, index, parts } = self;
        [SNAPSHOT_AAD, format!("{seq}/{index}/{parts}").as_bytes()].concat()
    }
}
/// Poly1305 authentication tag.
const TAG_LEN: usize = 16;

/// Bytes an encrypted Chunk blob adds to its content: a version byte, the
/// nonce and the authentication tag.
pub const BLOB_OVERHEAD: usize = 1 + NONCE_LEN + TAG_LEN;

/// The most memory, in KiB, key derivation may be asked to use: well above
/// any [`KdfCost`].
const MAX_M_COST: u32 = 1024 * 1024;

/// The most passes over that memory it may be asked to make: likewise.
const MAX_T_COST: u32 = 64;

/// The most lanes it may be asked to use: likewise.
const MAX_P_COST: u32 = 16;

/// How expensive deriving a key from the Passphrase is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KdfCost {
    /// Argon2id's recommended defaults. Use this for real drives.
    Interactive,
    /// Deliberately weak; only for tests.
    Testing,
}

impl KdfCost {
    fn params(self) -> KdfParams {
        let (memory_kib, iterations, parallelism) = match self {
            KdfCost::Interactive => (
                Params::DEFAULT_M_COST,
                Params::DEFAULT_T_COST,
                Params::DEFAULT_P_COST,
            ),
            KdfCost::Testing => (Params::MIN_M_COST, Params::MIN_T_COST, Params::MIN_P_COST),
        };
        KdfParams {
            memory_kib,
            iterations,
            parallelism,
        }
    }
}

/// How hard Argon2id works to derive a key from the Passphrase.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct KdfParams {
    pub memory_kib: u32,
    pub iterations: u32,
    pub parallelism: u32,
}

pub fn random_bytes<const N: usize>() -> [u8; N] {
    let mut buf = [0u8; N];
    getrandom::fill(&mut buf).expect("the OS random number generator failed");
    buf
}

/// A random identifier (Chunk ID, Storage Account uid, Instance ID): 128
/// bits, hex-encoded.
pub fn random_id() -> String {
    hex::encode(random_bytes::<16>())
}

#[derive(Clone)]
pub struct MasterKey {
    /// Kept so the key can be locked again under a new Passphrase.
    bytes: [u8; KEY_LEN],
    cipher: XChaCha20Poly1305,
}

/// The Master Key as stored in the Catalog: locked by the Passphrase.
#[derive(Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct LockedMasterKey {
    pub salt: Vec<u8>,
    pub kdf: KdfParams,
    /// Nonce followed by the encrypted Master Key.
    pub sealed: Vec<u8>,
}

impl MasterKey {
    /// Generates a fresh Master Key and locks it with the Passphrase.
    pub fn generate(passphrase: &str, cost: KdfCost) -> Result<(MasterKey, LockedMasterKey)> {
        let key = MasterKey::from_bytes(&random_bytes::<KEY_LEN>());
        let locked = key.lock(passphrase, cost.params())?;
        Ok((key, locked))
    }

    /// Locks this Master Key under `passphrase` with a fresh salt. An empty
    /// Passphrase is refused.
    pub fn lock(&self, passphrase: &str, kdf: KdfParams) -> Result<LockedMasterKey> {
        if passphrase.is_empty() {
            return Err(Error::EmptyPassphrase);
        }
        let salt = random_bytes::<SALT_LEN>().to_vec();
        let kek = derive(passphrase, &salt, kdf)?;
        Ok(LockedMasterKey {
            sealed: seal(&kek, &self.bytes, MASTER_KEY_AAD),
            salt,
            kdf,
        })
    }

    /// Unlocks a stored Master Key; a wrong Passphrase fails cleanly.
    pub fn unlock(passphrase: &str, locked: &LockedMasterKey) -> Result<MasterKey> {
        // The costs come from disk; refuse any no Zenkumo drive was made
        // with rather than spend whatever memory or time a corrupt value asks.
        if locked.kdf.memory_kib > MAX_M_COST
            || locked.kdf.iterations > MAX_T_COST
            || locked.kdf.parallelism > MAX_P_COST
        {
            return Err(Error::CorruptCatalog(
                "key-derivation cost is out of range".into(),
            ));
        }
        let kek = derive(passphrase, &locked.salt, locked.kdf)?;
        let key = open(&kek, &locked.sealed, MASTER_KEY_AAD).ok_or(Error::WrongPassphrase)?;
        if key.len() != KEY_LEN {
            return Err(Error::CorruptCatalog(
                "Master Key has the wrong length".into(),
            ));
        }
        Ok(MasterKey::from_bytes(&key))
    }

    fn from_bytes(key: &[u8]) -> MasterKey {
        let bytes: [u8; KEY_LEN] = key.try_into().expect("key is 32 bytes");
        let cipher = XChaCha20Poly1305::new(&bytes.into());
        MasterKey { bytes, cipher }
    }

    /// Encrypts a Storage Account's login, bound to the account's uid.
    pub fn seal_login(&self, account_uid: &str, login: &[u8]) -> Vec<u8> {
        let aad = [LOGIN_AAD, account_uid.as_bytes()].concat();
        seal_with(&self.cipher, login, &aad)
    }

    pub fn open_login(&self, account_uid: &str, sealed: &[u8]) -> Result<Vec<u8>> {
        let aad = [LOGIN_AAD, account_uid.as_bytes()].concat();
        open_with(&self.cipher, sealed, &aad).ok_or_else(|| {
            Error::CorruptCatalog("a Storage Account login failed to decrypt".into())
        })
    }

    /// Encrypts one Chunk into an opaque blob, bound to its Chunk ID.
    pub fn seal_chunk(&self, chunk_id: &str, plaintext: &[u8]) -> Vec<u8> {
        let aad = [CHUNK_AAD, chunk_id.as_bytes()].concat();
        let mut blob = vec![BLOB_VERSION];
        blob.extend(seal_with(&self.cipher, plaintext, &aad));
        blob
    }

    /// Encrypts a piece of a Catalog Snapshot, bound to its place in it.
    pub fn seal_snapshot_part(&self, part: SnapshotPart, data: &[u8]) -> Vec<u8> {
        seal_with(&self.cipher, data, &part.aad())
    }

    /// `None` if the part was altered, corrupted or belongs elsewhere.
    pub fn open_snapshot_part(&self, part: SnapshotPart, sealed: &[u8]) -> Option<Vec<u8>> {
        open_with(&self.cipher, sealed, &part.aad())
    }

    /// Decrypts a blob; `None` if it was altered, corrupted or belongs to a
    /// different Chunk.
    pub fn open_chunk(&self, chunk_id: &str, blob: &[u8]) -> Option<Vec<u8>> {
        let (&version, rest) = blob.split_first()?;
        if version != BLOB_VERSION {
            return None;
        }
        let aad = [CHUNK_AAD, chunk_id.as_bytes()].concat();
        open_with(&self.cipher, rest, &aad)
    }
}

/// Argon2id of a Password, as a Passphrase is derived, to check it later
/// without keeping it.
pub(crate) fn hash_password(password: &str, salt: &[u8], kdf: KdfParams) -> Result<[u8; KEY_LEN]> {
    derive(password, salt, kdf)
}

fn derive(passphrase: &str, salt: &[u8], kdf: KdfParams) -> Result<[u8; KEY_LEN]> {
    let params = Params::new(
        kdf.memory_kib,
        kdf.iterations,
        kdf.parallelism,
        Some(KEY_LEN),
    )
    .map_err(|e| Error::CorruptCatalog(format!("bad key-derivation parameters: {e}")))?;
    let mut out = [0u8; KEY_LEN];
    Argon2::new(Algorithm::Argon2id, Version::V0x13, params)
        .hash_password_into(passphrase.as_bytes(), salt, &mut out)
        .map_err(|e| Error::CorruptCatalog(format!("key derivation failed: {e}")))?;
    Ok(out)
}

fn seal(key: &[u8], plaintext: &[u8], aad: &[u8]) -> Vec<u8> {
    let cipher = XChaCha20Poly1305::new_from_slice(key).expect("key is 32 bytes");
    seal_with(&cipher, plaintext, aad)
}

fn open(key: &[u8], sealed: &[u8], aad: &[u8]) -> Option<Vec<u8>> {
    let cipher = XChaCha20Poly1305::new_from_slice(key).expect("key is 32 bytes");
    open_with(&cipher, sealed, aad)
}

fn seal_with(cipher: &XChaCha20Poly1305, plaintext: &[u8], aad: &[u8]) -> Vec<u8> {
    let nonce = random_bytes::<NONCE_LEN>();
    let ciphertext = cipher
        .encrypt(
            &XNonce::from(nonce),
            Payload {
                msg: plaintext,
                aad,
            },
        )
        .expect("encryption cannot fail for in-memory buffers");
    [&nonce[..], &ciphertext].concat()
}

fn open_with(cipher: &XChaCha20Poly1305, sealed: &[u8], aad: &[u8]) -> Option<Vec<u8>> {
    if sealed.len() < NONCE_LEN {
        return None;
    }
    let (nonce, ciphertext) = sealed.split_at(NONCE_LEN);
    let nonce = XNonce::try_from(nonce).ok()?;
    cipher
        .decrypt(
            &nonce,
            Payload {
                msg: ciphertext,
                aad,
            },
        )
        .ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_locked_master_key_asking_for_absurd_memory_is_refused() {
        let (_, mut locked) = MasterKey::generate("pw", KdfCost::Testing).unwrap();
        locked.kdf.memory_kib = MAX_M_COST + 1;

        assert!(matches!(
            MasterKey::unlock("pw", &locked),
            Err(Error::CorruptCatalog(_))
        ));
    }

    // Each would take hours or days to compute, rather than fail (#100).
    #[test]
    fn a_locked_master_key_asking_for_absurd_work_is_refused_at_once() {
        let (_, locked) = MasterKey::generate("pw", KdfCost::Testing).unwrap();
        for kdf in [
            KdfParams {
                iterations: u32::MAX,
                ..locked.kdf
            },
            KdfParams {
                parallelism: Params::MAX_P_COST,
                memory_kib: MAX_M_COST,
                ..locked.kdf
            },
        ] {
            let started = std::time::Instant::now();
            let refused = MasterKey::unlock(
                "pw",
                &LockedMasterKey {
                    kdf,
                    ..locked.clone()
                },
            );
            assert!(matches!(refused, Err(Error::CorruptCatalog(_))), "{kdf:?}");
            assert!(started.elapsed() < std::time::Duration::from_secs(1));
        }
    }
}
