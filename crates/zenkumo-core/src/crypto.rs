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
fn snapshot_aad(seq: u64, index: u32, parts: u32) -> Vec<u8> {
    [SNAPSHOT_AAD, format!("{seq}/{index}/{parts}").as_bytes()].concat()
}
/// Poly1305 authentication tag.
const TAG_LEN: usize = 16;

/// Bytes an encrypted Chunk blob adds to its content: a version byte, the
/// nonce and the authentication tag.
pub const BLOB_OVERHEAD: usize = 1 + NONCE_LEN + TAG_LEN;

/// How expensive deriving a key from the Passphrase is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KdfCost {
    /// Argon2id's recommended defaults. Use this for real drives.
    Interactive,
    /// Deliberately weak; only for tests.
    Testing,
}

impl KdfCost {
    fn params(self) -> (u32, u32, u32) {
        match self {
            KdfCost::Interactive => (
                Params::DEFAULT_M_COST,
                Params::DEFAULT_T_COST,
                Params::DEFAULT_P_COST,
            ),
            KdfCost::Testing => (Params::MIN_M_COST, Params::MIN_T_COST, Params::MIN_P_COST),
        }
    }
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

pub struct MasterKey {
    cipher: XChaCha20Poly1305,
}

/// The Master Key as stored in the Catalog: locked by the Passphrase.
#[derive(Clone, serde::Serialize, serde::Deserialize)]
pub struct LockedMasterKey {
    pub salt: Vec<u8>,
    pub m_cost: u32,
    pub t_cost: u32,
    pub p_cost: u32,
    /// Nonce followed by the encrypted Master Key.
    pub sealed: Vec<u8>,
}

impl MasterKey {
    /// Generates a fresh Master Key and locks it with the Passphrase.
    pub fn generate(passphrase: &str, cost: KdfCost) -> Result<(MasterKey, LockedMasterKey)> {
        let key = random_bytes::<KEY_LEN>();
        let (m_cost, t_cost, p_cost) = cost.params();
        let salt = random_bytes::<SALT_LEN>().to_vec();
        let kek = derive(passphrase, &salt, m_cost, t_cost, p_cost)?;
        let sealed = seal(&kek, &key, MASTER_KEY_AAD);
        let locked = LockedMasterKey {
            salt,
            m_cost,
            t_cost,
            p_cost,
            sealed,
        };
        Ok((MasterKey::from_bytes(&key), locked))
    }

    /// Unlocks a stored Master Key; a wrong Passphrase fails cleanly.
    pub fn unlock(passphrase: &str, locked: &LockedMasterKey) -> Result<MasterKey> {
        let kek = derive(
            passphrase,
            &locked.salt,
            locked.m_cost,
            locked.t_cost,
            locked.p_cost,
        )?;
        let key = open(&kek, &locked.sealed, MASTER_KEY_AAD).ok_or(Error::WrongPassphrase)?;
        if key.len() != KEY_LEN {
            return Err(Error::CorruptCatalog(
                "Master Key has the wrong length".into(),
            ));
        }
        Ok(MasterKey::from_bytes(&key))
    }

    fn from_bytes(key: &[u8]) -> MasterKey {
        let cipher = XChaCha20Poly1305::new_from_slice(key).expect("key is 32 bytes");
        MasterKey { cipher }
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

    /// Encrypts part `index` of a Catalog Snapshot's `parts`, bound to
    /// its place in that snapshot.
    pub fn seal_snapshot_part(&self, seq: u64, index: u32, parts: u32, data: &[u8]) -> Vec<u8> {
        seal_with(&self.cipher, data, &snapshot_aad(seq, index, parts))
    }

    /// `None` if the part was altered, corrupted or belongs elsewhere.
    pub fn open_snapshot_part(
        &self,
        seq: u64,
        index: u32,
        parts: u32,
        sealed: &[u8],
    ) -> Option<Vec<u8>> {
        open_with(&self.cipher, sealed, &snapshot_aad(seq, index, parts))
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

fn derive(passphrase: &str, salt: &[u8], m: u32, t: u32, p: u32) -> Result<[u8; KEY_LEN]> {
    let params = Params::new(m, t, p, Some(KEY_LEN))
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
