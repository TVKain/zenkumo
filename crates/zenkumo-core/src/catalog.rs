//! The local Catalog (ADR 0003): every file's path, its Chunks, where each
//! Replica lives, and the Storage Accounts.

use std::collections::HashSet;
use std::path::Path;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use rusqlite::{Connection, OptionalExtension, Transaction, params};

use crate::crypto::{KdfParams, LockedMasterKey};
use crate::drive::ReplicationFactor;
use crate::path::{ancestors, folder_prefix};
use crate::provider::Locator;
use crate::{Error, Result};

/// Bumped whenever `SCHEMA` changes incompatibly, with a migration from the
/// version before it added to `MIGRATIONS`.
const SCHEMA_VERSION: i64 = 10;

/// The oldest schema version this build upgrades. Older Catalogs are
/// refused. Users replaced Devices in 9 (#209), with no migration: 1.3's
/// Instances are deprecated, and none had real users yet.
const OLDEST_SCHEMA_VERSION: i64 = 9;

/// `MIGRATIONS[i]` upgrades a Catalog from `OLDEST_SCHEMA_VERSION + i` to the
/// version after it. `tests/formats.rs` restores a Drive written by each
/// released format, so a format change without its migration fails there.
// Both versions are small and the range check below keeps found ≥ OLDEST.
#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
const MIGRATIONS: [&str; (SCHEMA_VERSION - OLDEST_SCHEMA_VERSION) as usize] = [
    // 10: Garbage keeps its size, counted against its account's Room until
    // deleted (#267). Garbage recorded before then counts nothing.
    "ALTER TABLE garbage ADD COLUMN size INTEGER NOT NULL DEFAULT 0;
CREATE TRIGGER garbage_added AFTER INSERT ON garbage BEGIN
    UPDATE storage_accounts SET used_bytes = used_bytes + NEW.size WHERE id = NEW.account_id;
END;
CREATE TRIGGER garbage_removed AFTER DELETE ON garbage BEGIN
    UPDATE storage_accounts SET used_bytes = used_bytes - OLD.size WHERE id = OLD.account_id;
END;
CREATE TRIGGER garbage_resized AFTER UPDATE OF size ON garbage BEGIN
    UPDATE storage_accounts SET used_bytes = used_bytes - OLD.size + NEW.size
    WHERE id = NEW.account_id;
END;",
];

const SCHEMA: &str = "
CREATE TABLE meta (
    key   TEXT PRIMARY KEY,
    value BLOB NOT NULL
);
CREATE TABLE storage_accounts (
    id           INTEGER PRIMARY KEY,
    -- Stable random identity, recorded in the account's Owner Marker.
    uid          TEXT NOT NULL UNIQUE,
    name         TEXT NOT NULL UNIQUE,
    provider     TEXT NOT NULL,
    -- The Provider login, encrypted under the Master Key (ADR 0003).
    login        BLOB NOT NULL,
    capacity_cap INTEGER,
    reserve      INTEGER NOT NULL,
    -- Declared permanently gone by the user; it holds no Replicas.
    lost         INTEGER NOT NULL DEFAULT 0,
    -- The Replicas it holds, and the bytes they occupy: kept by the
    -- triggers below, so finding room needs no scan of every Replica.
    replicas     INTEGER NOT NULL DEFAULT 0,
    used_bytes   INTEGER NOT NULL DEFAULT 0
);
CREATE TABLE files (
    id       INTEGER PRIMARY KEY,
    path     TEXT NOT NULL UNIQUE,
    size     INTEGER NOT NULL,
    -- When the file was last Put, in milliseconds since the Unix epoch.
    modified INTEGER NOT NULL
);
-- Every folder but the root, empty or not: each ancestor of a file or
-- folder has a row.
CREATE TABLE folders (
    path     TEXT PRIMARY KEY,
    -- When the folder was made, in milliseconds since the Unix epoch.
    modified INTEGER NOT NULL
);
CREATE TABLE chunks (
    id      TEXT PRIMARY KEY,
    file_id INTEGER NOT NULL REFERENCES files(id) ON DELETE CASCADE,
    idx     INTEGER NOT NULL,
    UNIQUE (file_id, idx)
);
CREATE TABLE replicas (
    chunk_id   TEXT NOT NULL REFERENCES chunks(id) ON DELETE CASCADE,
    account_id INTEGER NOT NULL REFERENCES storage_accounts(id),
    -- Bytes the Replica's blob occupies on the Storage Account.
    size       INTEGER NOT NULL,
    -- Where the Provider put the blob, in its own terms (a Discord message
    -- ID); NULL if it finds blobs by their ID alone.
    locator    TEXT,
    PRIMARY KEY (chunk_id, account_id)
);
-- They also fire for the Replicas a deleted Chunk takes with it.
CREATE TRIGGER replica_added AFTER INSERT ON replicas BEGIN
    UPDATE storage_accounts SET replicas = replicas + 1, used_bytes = used_bytes + NEW.size
    WHERE id = NEW.account_id;
END;
CREATE TRIGGER replica_removed AFTER DELETE ON replicas BEGIN
    UPDATE storage_accounts SET replicas = replicas - 1, used_bytes = used_bytes - OLD.size
    WHERE id = OLD.account_id;
END;
CREATE TRIGGER replica_changed AFTER UPDATE OF account_id, size ON replicas BEGIN
    UPDATE storage_accounts SET replicas = replicas - 1, used_bytes = used_bytes - OLD.size
    WHERE id = OLD.account_id;
    UPDATE storage_accounts SET replicas = replicas + 1, used_bytes = used_bytes + NEW.size
    WHERE id = NEW.account_id;
END;
-- Blobs no Chunk refers to, waiting to be deleted from their Storage Account.
-- A blob is recorded here before it is uploaded and claimed by the transaction
-- that records its Chunk; replaced or deleted files' blobs are recorded in the
-- transaction that orphans them. So a crash at any point never leaks a blob.
CREATE TABLE garbage (
    blob_id    TEXT NOT NULL,
    account_id INTEGER NOT NULL REFERENCES storage_accounts(id),
    -- As for replicas; NULL too until the upload says where it went.
    locator    TEXT,
    -- Bytes it takes, counted in its account's used_bytes until deleted; 0
    -- until the upload says how many.
    size       INTEGER NOT NULL DEFAULT 0,
    PRIMARY KEY (blob_id, account_id)
);
CREATE TRIGGER garbage_added AFTER INSERT ON garbage BEGIN
    UPDATE storage_accounts SET used_bytes = used_bytes + NEW.size WHERE id = NEW.account_id;
END;
CREATE TRIGGER garbage_removed AFTER DELETE ON garbage BEGIN
    UPDATE storage_accounts SET used_bytes = used_bytes - OLD.size WHERE id = OLD.account_id;
END;
CREATE TRIGGER garbage_resized AFTER UPDATE OF size ON garbage BEGIN
    UPDATE storage_accounts SET used_bytes = used_bytes - OLD.size + NEW.size
    WHERE id = NEW.account_id;
END;
-- Storage Accounts whose Owner Marker still names the Instance this one was
-- restored from (ADR 0003); each is taken over the next time it is reachable.
CREATE TABLE pending_takeovers (
    account_id    INTEGER PRIMARY KEY REFERENCES storage_accounts(id) ON DELETE CASCADE,
    from_instance TEXT NOT NULL
);
-- The people who sign in to this Instance (ADR 0013). `key` is the name as
-- compared: NFC and lower case, so names differing only in case clash.
CREATE TABLE users (
    name          TEXT NOT NULL,
    key           TEXT PRIMARY KEY,
    role          TEXT NOT NULL CHECK (role IN ('owner', 'admin')),
    -- Argon2id of the Password, under `password_salt` and these costs.
    password_hash BLOB NOT NULL,
    password_salt BLOB NOT NULL,
    kdf_m_cost    INTEGER NOT NULL,
    kdf_t_cost    INTEGER NOT NULL,
    kdf_p_cost    INTEGER NOT NULL
);
-- One machine a User is signed in on. Only a hash of its secret is kept, so
-- the Catalog and its snapshots never reveal one.
CREATE TABLE sign_ins (
    id          TEXT PRIMARY KEY,
    user_key    TEXT NOT NULL REFERENCES users(key) ON DELETE CASCADE,
    machine     TEXT NOT NULL,
    secret_hash BLOB NOT NULL UNIQUE,
    created_at  INTEGER NOT NULL,
    last_used   INTEGER NOT NULL
);
-- A secret a User made for a file manager, which reaches the files over
-- WebDAV and nothing else (#210). Only its hash is kept, as a Sign-in's.
CREATE TABLE app_passwords (
    id          TEXT PRIMARY KEY,
    user_key    TEXT NOT NULL REFERENCES users(key) ON DELETE CASCADE,
    name        TEXT NOT NULL,
    secret_hash BLOB NOT NULL UNIQUE,
    created_at  INTEGER NOT NULL,
    last_used   INTEGER NOT NULL
);
";

/// A Storage Account still to be taken over after a restore, from the
/// Instance the Catalog was restored from.
pub struct PendingTakeover {
    pub account_id: i64,
    pub from_instance: String,
}

pub struct Catalog {
    conn: Connection,
}

/// A User as the Catalog keeps them.
pub struct UserRecord {
    /// As they chose it, in NFC.
    pub name: String,
    /// `name` as compared: NFC and lower case.
    pub key: String,
    /// `owner` or `admin`.
    pub role: String,
    pub password: PasswordRecord,
}

/// What checks a Password without keeping it.
pub struct PasswordRecord {
    pub hash: Vec<u8>,
    pub salt: Vec<u8>,
    pub kdf: KdfParams,
}

/// One machine a User is signed in on.
pub struct SignInRecord {
    pub id: String,
    pub machine: String,
    /// Seconds since the Unix epoch.
    pub created_at: i64,
    pub last_used: i64,
}

pub struct AppPasswordRecord {
    pub id: String,
    pub name: String,
    /// Seconds since the Unix epoch.
    pub created_at: i64,
    pub last_used: i64,
}

pub struct StorageAccountRecord {
    pub id: i64,
    pub uid: String,
    pub name: String,
    pub provider: String,
    pub sealed_login: Vec<u8>,
    pub capacity_cap: Option<u64>,
    pub reserve: u64,
    /// Set only by `mark_lost`; adding or updating an account ignores it.
    pub lost: bool,
}

/// How much of a Storage Account the Virtual Drive uses.
pub struct StorageAccountUsage {
    pub bytes: u64,
    pub replicas: u64,
}

pub struct FileRecord {
    pub size: u64,
    /// Chunks in order, including any with no Replicas left.
    pub chunks: Vec<ChunkReplicas>,
}

/// A Chunk just stored, ready to be recorded in the Catalog.
pub struct NewChunk {
    pub id: String,
    /// The Storage Accounts now holding a Replica.
    pub storage_account_ids: Vec<i64>,
    /// Bytes the blob occupies on each Storage Account.
    pub stored_size: u64,
}

/// A Chunk and the Storage Accounts holding its Replicas.
pub struct ChunkReplicas {
    pub id: String,
    pub holders: Vec<i64>,
}

/// A Replica on one Storage Account, with where its Chunk sits in its file.
pub struct HeldReplica {
    pub chunk_id: String,
    /// Bytes its blob occupies.
    pub size: u64,
    /// The file the Chunk belongs to.
    pub path: String,
    /// The Chunk's position in that file.
    pub index: u64,
}

/// One Replica: a Chunk's blob on one Storage Account.
#[derive(Clone, Copy)]
pub struct ReplicaRef<'a> {
    pub chunk_id: &'a str,
    pub account_id: i64,
}

pub struct Garbage {
    pub blob_id: String,
    pub account_id: i64,
    pub locator: Option<Locator>,
}

impl Catalog {
    pub fn create(
        file: &Path,
        locked: &LockedMasterKey,
        instance_id: &str,
        replication_factor: ReplicationFactor,
    ) -> Result<Catalog> {
        let conn = Connection::open(file)?;
        conn.pragma_update(None, "foreign_keys", true)?;
        conn.execute_batch(SCHEMA)?;
        let catalog = Catalog { conn };
        let put = |k: &str, v: &dyn rusqlite::ToSql| {
            catalog.conn.execute(
                "INSERT INTO meta (key, value) VALUES (?1, ?2)",
                params![k, v],
            )
        };
        put("schema_version", &SCHEMA_VERSION)?;
        put("instance_id", &instance_id)?;
        put("replication_factor", &replication_factor.get())?;
        put("snapshot_seq", &0)?;
        let mut catalog = catalog;
        catalog.set_locked_master_key(locked)?;
        Ok(catalog)
    }

    /// Whether this Zenkumo reads the Catalog in `file`, without changing
    /// it: an upgrade checks this before replacing the binary (ADR 0015).
    pub fn check_format(file: &Path) -> Result<()> {
        let conn = Connection::open_with_flags(file, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)?;
        let found: i64 = conn
            .query_row(
                "SELECT value FROM meta WHERE key = 'schema_version'",
                [],
                |r| r.get(0),
            )
            .optional()?
            .ok_or_else(|| Error::CorruptCatalog("missing schema_version".into()))?;
        if (OLDEST_SCHEMA_VERSION..=SCHEMA_VERSION).contains(&found) {
            Ok(())
        } else {
            Err(Error::UnsupportedCatalog {
                found,
                expected: SCHEMA_VERSION,
            })
        }
    }

    pub fn open(file: &Path) -> Result<Catalog> {
        let conn = Connection::open_with_flags(file, rusqlite::OpenFlags::SQLITE_OPEN_READ_WRITE)?;
        conn.pragma_update(None, "foreign_keys", true)?;
        let found: i64 = conn
            .query_row(
                "SELECT value FROM meta WHERE key = 'schema_version'",
                [],
                |r| r.get(0),
            )
            .optional()?
            .ok_or_else(|| Error::CorruptCatalog("missing schema_version".into()))?;
        if !(OLDEST_SCHEMA_VERSION..=SCHEMA_VERSION).contains(&found) {
            return Err(Error::UnsupportedCatalog {
                found,
                expected: SCHEMA_VERSION,
            });
        }
        let mut conn = conn;
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let upgrades = &MIGRATIONS[(found - OLDEST_SCHEMA_VERSION) as usize..];
        if !upgrades.is_empty() {
            let tx = conn.transaction()?;
            for migration in upgrades {
                tx.execute_batch(migration)?;
            }
            tx.execute(
                "UPDATE meta SET value = ?1 WHERE key = 'schema_version'",
                [SCHEMA_VERSION],
            )?;
            tx.commit()?;
        }
        Ok(Catalog { conn })
    }

    /// Whether anyone can sign in yet.
    pub fn has_users(&self) -> Result<bool> {
        Ok(self
            .conn
            .query_row("SELECT 1 FROM users LIMIT 1", [], |_| Ok(()))
            .optional()?
            .is_some())
    }

    /// Records a new User, refusing a `key` already taken.
    pub fn add_user(&self, user: &UserRecord) -> Result<()> {
        let added = self.conn.execute(
            "INSERT INTO users (name, key, role, password_hash, password_salt, kdf_m_cost, kdf_t_cost, kdf_p_cost)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8) ON CONFLICT (key) DO NOTHING",
            params![
                user.name,
                user.key,
                user.role,
                user.password.hash,
                user.password.salt,
                user.password.kdf.memory_kib,
                user.password.kdf.iterations,
                user.password.kdf.parallelism,
            ],
        )?;
        if added == 0 {
            return Err(Error::UserExists(user.name.clone()));
        }
        Ok(())
    }

    /// The User whose compared name is `key`.
    pub fn user(&self, key: &str) -> Result<Option<UserRecord>> {
        Ok(self
            .conn
            .query_row(
                "SELECT name, key, role, password_hash, password_salt, kdf_m_cost, kdf_t_cost, kdf_p_cost
                 FROM users WHERE key = ?1",
                [key],
                |r| {
                    Ok(UserRecord {
                        name: r.get(0)?,
                        key: r.get(1)?,
                        role: r.get(2)?,
                        password: PasswordRecord {
                            hash: r.get(3)?,
                            salt: r.get(4)?,
                            kdf: KdfParams {
                                memory_kib: r.get(5)?,
                                iterations: r.get(6)?,
                                parallelism: r.get(7)?,
                            },
                        },
                    })
                },
            )
            .optional()?)
    }

    /// Every User's name and Role, by compared name.
    pub fn users(&self) -> Result<Vec<(String, String)>> {
        let mut statement = self
            .conn
            .prepare("SELECT name, role FROM users ORDER BY key")?;
        let users = statement
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
            .collect::<std::result::Result<_, _>>()?;
        Ok(users)
    }

    /// Removes a User, and with them their Sign-ins and App Passwords.
    pub fn remove_user(&self, key: &str) -> Result<()> {
        self.conn
            .execute("DELETE FROM users WHERE key = ?1", [key])?;
        Ok(())
    }

    /// Makes `to` the Owner and `from` an Admin, both at once.
    pub fn hand_over(&self, from: &str, to: &str) -> Result<()> {
        self.conn.execute(
            "UPDATE users SET role = CASE key WHEN ?2 THEN 'owner' ELSE 'admin' END
             WHERE key IN (?1, ?2)",
            params![from, to],
        )?;
        Ok(())
    }

    /// Replaces a User's Password.
    pub fn set_password(&self, key: &str, password: &PasswordRecord) -> Result<()> {
        self.conn.execute(
            "UPDATE users SET password_hash = ?2, password_salt = ?3, kdf_m_cost = ?4, kdf_t_cost = ?5, kdf_p_cost = ?6
             WHERE key = ?1",
            params![
                key,
                password.hash,
                password.salt,
                password.kdf.memory_kib,
                password.kdf.iterations,
                password.kdf.parallelism,
            ],
        )?;
        Ok(())
    }

    /// Records a Sign-in by the hash of its secret.
    pub fn add_sign_in(
        &self,
        sign_in: &SignInRecord,
        user_key: &str,
        secret_hash: &[u8],
    ) -> Result<()> {
        self.conn.execute(
            "INSERT INTO sign_ins (id, user_key, machine, secret_hash, created_at, last_used)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            params![
                sign_in.id,
                user_key,
                sign_in.machine,
                secret_hash,
                sign_in.created_at,
                sign_in.last_used
            ],
        )?;
        Ok(())
    }

    /// The User and Sign-in whose secret has this hash.
    pub fn sign_in_by_secret_hash(
        &self,
        secret_hash: &[u8],
    ) -> Result<Option<(String, SignInRecord)>> {
        Ok(self
            .conn
            .query_row(
                "SELECT user_key, id, machine, created_at, last_used FROM sign_ins WHERE secret_hash = ?1",
                [secret_hash],
                |r| {
                    Ok((
                        r.get(0)?,
                        SignInRecord {
                            id: r.get(1)?,
                            machine: r.get(2)?,
                            created_at: r.get(3)?,
                            last_used: r.get(4)?,
                        },
                    ))
                },
            )
            .optional()?)
    }

    /// Notes that a Sign-in was just used.
    pub fn touch_sign_in(&self, id: &str, now: i64) -> Result<()> {
        self.conn.execute(
            "UPDATE sign_ins SET last_used = ?2 WHERE id = ?1",
            params![id, now],
        )?;
        Ok(())
    }

    /// A User's Sign-ins, the most recently used first.
    pub fn sign_ins(&self, user_key: &str) -> Result<Vec<SignInRecord>> {
        let mut stmt = self.conn.prepare(
            "SELECT id, machine, created_at, last_used FROM sign_ins
             WHERE user_key = ?1 ORDER BY last_used DESC, id",
        )?;
        let rows = stmt.query_map([user_key], |r| {
            Ok(SignInRecord {
                id: r.get(0)?,
                machine: r.get(1)?,
                created_at: r.get(2)?,
                last_used: r.get(3)?,
            })
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// Forgets a User's Sign-ins, all of them but `keep`; returns how many.
    pub fn remove_sign_ins(
        &self,
        user_key: &str,
        only: Option<&str>,
        keep: Option<&str>,
    ) -> Result<usize> {
        Ok(self.conn.execute(
            "DELETE FROM sign_ins WHERE user_key = ?1
               AND (?2 IS NULL OR id = ?2)
               AND (?3 IS NULL OR id != ?3)",
            params![user_key, only, keep],
        )?)
    }

    /// Records an App Password by the hash of its secret.
    pub fn add_app_password(
        &self,
        app_password: &AppPasswordRecord,
        user_key: &str,
        secret_hash: &[u8],
    ) -> Result<()> {
        self.conn.execute(
            "INSERT INTO app_passwords (id, user_key, name, secret_hash, created_at, last_used)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            params![
                app_password.id,
                user_key,
                app_password.name,
                secret_hash,
                app_password.created_at,
                app_password.last_used
            ],
        )?;
        Ok(())
    }

    /// The User and App Password whose secret has this hash.
    pub fn app_password_by_secret_hash(
        &self,
        secret_hash: &[u8],
    ) -> Result<Option<(String, AppPasswordRecord)>> {
        Ok(self
            .conn
            .query_row(
                "SELECT user_key, id, name, created_at, last_used FROM app_passwords
                 WHERE secret_hash = ?1",
                [secret_hash],
                |r| Ok((r.get(0)?, app_password_from(r, 1)?)),
            )
            .optional()?)
    }

    /// Notes that an App Password was just used.
    pub fn touch_app_password(&self, id: &str, now: i64) -> Result<()> {
        self.conn.execute(
            "UPDATE app_passwords SET last_used = ?2 WHERE id = ?1",
            params![id, now],
        )?;
        Ok(())
    }

    /// A User's App Passwords, the most recently used first.
    pub fn app_passwords(&self, user_key: &str) -> Result<Vec<AppPasswordRecord>> {
        let mut stmt = self.conn.prepare(
            "SELECT id, name, created_at, last_used FROM app_passwords
             WHERE user_key = ?1 ORDER BY last_used DESC, id",
        )?;
        let rows = stmt.query_map([user_key], |r| app_password_from(r, 0))?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// Forgets one of a User's App Passwords; whether it was there.
    pub fn remove_app_password(&self, user_key: &str, id: &str) -> Result<bool> {
        Ok(self.conn.execute(
            "DELETE FROM app_passwords WHERE user_key = ?1 AND id = ?2",
            params![user_key, id],
        )? > 0)
    }

    /// Stores the locked Master Key, replacing any stored before.
    pub fn set_locked_master_key(&mut self, locked: &LockedMasterKey) -> Result<()> {
        let tx = self.conn.transaction()?;
        let set = |k: &str, v: &dyn rusqlite::ToSql| {
            tx.execute(
                "INSERT INTO meta (key, value) VALUES (?1, ?2)
                 ON CONFLICT (key) DO UPDATE SET value = excluded.value",
                params![k, v],
            )
        };
        set("kdf_salt", &locked.salt)?;
        set("kdf_m_cost", &locked.kdf.memory_kib)?;
        set("kdf_t_cost", &locked.kdf.iterations)?;
        set("kdf_p_cost", &locked.kdf.parallelism)?;
        set("master_key", &locked.sealed)?;
        tx.commit()?;
        Ok(())
    }

    pub fn locked_master_key(&self) -> Result<LockedMasterKey> {
        let get = |k: &str| -> Result<rusqlite::types::Value> {
            self.conn
                .query_row("SELECT value FROM meta WHERE key = ?1", [k], |r| r.get(0))
                .optional()?
                .ok_or_else(|| Error::CorruptCatalog(format!("missing {k}")))
        };
        let blob = |v| match v {
            rusqlite::types::Value::Blob(b) => Ok(b),
            _ => Err(Error::CorruptCatalog("expected a blob".into())),
        };
        let int = |v| match v {
            rusqlite::types::Value::Integer(i) => {
                u32::try_from(i).map_err(|_| Error::CorruptCatalog("out of range".into()))
            }
            _ => Err(Error::CorruptCatalog("expected an integer".into())),
        };
        Ok(LockedMasterKey {
            salt: blob(get("kdf_salt")?)?,
            kdf: KdfParams {
                memory_kib: int(get("kdf_m_cost")?)?,
                iterations: int(get("kdf_t_cost")?)?,
                parallelism: int(get("kdf_p_cost")?)?,
            },
            sealed: blob(get("master_key")?)?,
        })
    }

    pub fn instance_id(&self) -> Result<String> {
        self.meta("instance_id")
    }

    pub fn replication_factor(&self) -> Result<ReplicationFactor> {
        ReplicationFactor::new(self.meta("replication_factor")?)
            .ok_or_else(|| Error::CorruptCatalog("replication_factor is 0".into()))
    }

    /// One value from the `meta` table, which every Catalog must have.
    fn meta<T: rusqlite::types::FromSql>(&self, key: &str) -> Result<T> {
        self.conn
            .query_row("SELECT value FROM meta WHERE key = ?1", [key], |r| r.get(0))
            .optional()?
            .ok_or_else(|| Error::CorruptCatalog(format!("missing {key}")))
    }

    /// Numbers the next Catalog Snapshot, recording it so the snapshot
    /// itself carries its number.
    pub fn next_snapshot_seq(&self) -> Result<u64> {
        Ok(self.conn.query_row(
            "UPDATE meta SET value = value + 1 WHERE key = 'snapshot_seq' RETURNING value",
            [],
            |r| r.get(0),
        )?)
    }

    /// How many Catalog Snapshots have been sealed.
    #[cfg(test)]
    pub fn snapshots_sealed(&self) -> u64 {
        self.conn
            .query_row(
                "SELECT value FROM meta WHERE key = 'snapshot_seq'",
                [],
                |r| r.get(0),
            )
            .unwrap()
    }

    /// The Purges not yet finished, as [`Catalog::set_purges`] stored them
    /// (#265).
    pub fn purges(&self) -> Result<Option<Vec<u8>>> {
        Ok(self
            .conn
            .query_row("SELECT value FROM meta WHERE key = 'purges'", [], |r| {
                r.get(0)
            })
            .optional()?)
    }

    pub fn set_purges(&self, purges: &[u8]) -> Result<()> {
        self.conn.execute(
            "INSERT INTO meta (key, value) VALUES ('purges', ?1)
             ON CONFLICT (key) DO UPDATE SET value = excluded.value",
            params![purges],
        )?;
        Ok(())
    }

    /// Which of `blobs` this Catalog knows of: a Chunk's, or one waiting to
    /// be deleted or to be claimed by its Chunk once uploaded.
    pub fn known_blobs<'a>(
        &self,
        blobs: impl IntoIterator<Item = &'a str>,
    ) -> Result<HashSet<String>> {
        let mut known = HashSet::new();
        let mut stmt = self.conn.prepare_cached(
            "SELECT EXISTS (SELECT 1 FROM chunks WHERE id = ?1)
                 OR EXISTS (SELECT 1 FROM garbage WHERE blob_id = ?1)",
        )?;
        for blob in blobs {
            if stmt.query_row([blob], |r| r.get::<_, bool>(0))? {
                known.insert(blob.to_owned());
            }
        }
        Ok(known)
    }

    /// The last Scrub, as [`Catalog::set_last_scrub`] stored it.
    pub fn last_scrub(&self) -> Result<Option<Vec<u8>>> {
        Ok(self
            .conn
            .query_row("SELECT value FROM meta WHERE key = 'last_scrub'", [], |r| {
                r.get(0)
            })
            .optional()?)
    }

    pub fn set_last_scrub(&self, scrub: &[u8]) -> Result<()> {
        self.conn.execute(
            "INSERT INTO meta (key, value) VALUES ('last_scrub', ?1)
             ON CONFLICT (key) DO UPDATE SET value = excluded.value",
            params![scrub],
        )?;
        Ok(())
    }

    /// Whether changes have been made that no Catalog Snapshot holds yet,
    /// as recorded by [`Catalog::set_snapshot_owed`].
    pub fn snapshot_owed(&self) -> Result<bool> {
        Ok(self
            .conn
            .query_row("SELECT 1 FROM meta WHERE key = 'snapshot_owed'", [], |_| {
                Ok(())
            })
            .optional()?
            .is_some())
    }

    /// Records whether changes are waiting for a Catalog Snapshot, so a
    /// crash before it is stored does not forget them.
    pub fn set_snapshot_owed(&self, owed: bool) -> Result<()> {
        if owed {
            self.conn.execute(
                "INSERT OR IGNORE INTO meta (key, value) VALUES ('snapshot_owed', 1)",
                [],
            )?;
        } else {
            self.conn
                .execute("DELETE FROM meta WHERE key = 'snapshot_owed'", [])?;
        }
        Ok(())
    }

    /// The whole Catalog as one SQLite database file.
    pub fn serialize(&mut self) -> Result<Vec<u8>> {
        Ok(self.conn.serialize(rusqlite::MAIN_DB)?.to_vec())
    }

    /// Makes `instance_id` this Catalog's Instance after a restore, noting
    /// that every Storage Account still has to be taken over from the
    /// Instance it was restored from.
    pub fn take_over(&mut self, instance_id: &str) -> Result<()> {
        let tx = self.conn.transaction()?;
        tx.execute(
            "INSERT OR REPLACE INTO pending_takeovers (account_id, from_instance)
             SELECT a.id, m.value FROM storage_accounts a, meta m
             WHERE m.key = 'instance_id' AND a.lost = 0",
            [],
        )?;
        tx.execute(
            "UPDATE meta SET value = ?1 WHERE key = 'instance_id'",
            [instance_id],
        )?;
        tx.commit()?;
        Ok(())
    }

    /// Storage Accounts still to be taken over, with the Instance each is
    /// to be taken from.
    pub fn pending_takeovers(&self) -> Result<Vec<PendingTakeover>> {
        let mut stmt = self
            .conn
            .prepare("SELECT account_id, from_instance FROM pending_takeovers")?;
        let rows = stmt.query_map([], |r| {
            Ok(PendingTakeover {
                account_id: r.get(0)?,
                from_instance: r.get(1)?,
            })
        })?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    pub fn taken_over(&self, account_id: i64) -> Result<()> {
        self.conn.execute(
            "DELETE FROM pending_takeovers WHERE account_id = ?1",
            [account_id],
        )?;
        Ok(())
    }

    pub fn set_replication_factor(&self, factor: ReplicationFactor) -> Result<()> {
        self.conn.execute(
            "UPDATE meta SET value = ?1 WHERE key = 'replication_factor'",
            params![factor.get()],
        )?;
        Ok(())
    }

    pub fn add_storage_account(&self, account: &StorageAccountRecord) -> Result<i64> {
        self.conn.execute(
            "INSERT INTO storage_accounts (uid, name, provider, login, capacity_cap, reserve)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            params![
                account.uid,
                account.name,
                account.provider,
                account.sealed_login,
                account.capacity_cap,
                account.reserve
            ],
        )?;
        Ok(self.conn.last_insert_rowid())
    }

    /// Overwrites every setting of the Storage Account with `account.id`.
    pub fn update_storage_account(&self, account: &StorageAccountRecord) -> Result<()> {
        self.conn.execute(
            "UPDATE storage_accounts
             SET name = ?2, login = ?3, capacity_cap = ?4, reserve = ?5 WHERE id = ?1",
            params![
                account.id,
                account.name,
                account.sealed_login,
                account.capacity_cap,
                account.reserve
            ],
        )?;
        Ok(())
    }

    /// Removes a Storage Account that holds no Replicas, along with any
    /// garbage still recorded against it.
    pub fn remove_storage_account(&mut self, id: i64) -> Result<()> {
        let tx = self.conn.transaction()?;
        tx.execute("DELETE FROM garbage WHERE account_id = ?1", [id])?;
        tx.execute("DELETE FROM storage_accounts WHERE id = ?1", [id])?;
        tx.commit()?;
        Ok(())
    }

    /// Marks a Storage Account Lost: its Replicas stop counting and are
    /// forgotten, along with any garbage on it, since its blobs are gone.
    pub fn mark_lost(&mut self, id: i64) -> Result<()> {
        let tx = self.conn.transaction()?;
        tx.execute("UPDATE storage_accounts SET lost = 1 WHERE id = ?1", [id])?;
        tx.execute("DELETE FROM pending_takeovers WHERE account_id = ?1", [id])?;
        tx.execute("DELETE FROM replicas WHERE account_id = ?1", [id])?;
        tx.execute("DELETE FROM garbage WHERE account_id = ?1", [id])?;
        tx.commit()?;
        Ok(())
    }

    pub fn storage_accounts(&self) -> Result<Vec<StorageAccountRecord>> {
        let mut stmt = self.conn.prepare(
            "SELECT id, uid, name, provider, login, capacity_cap, reserve, lost
             FROM storage_accounts ORDER BY id",
        )?;
        let rows = stmt.query_map([], |r| {
            Ok(StorageAccountRecord {
                id: r.get(0)?,
                uid: r.get(1)?,
                name: r.get(2)?,
                provider: r.get(3)?,
                sealed_login: r.get(4)?,
                capacity_cap: r.get(5)?,
                reserve: r.get(6)?,
                lost: r.get(7)?,
            })
        })?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    pub fn storage_account_usage(&self, id: i64) -> Result<StorageAccountUsage> {
        Ok(self.conn.query_row(
            "SELECT used_bytes, replicas FROM storage_accounts WHERE id = ?1",
            [id],
            |r| {
                Ok(StorageAccountUsage {
                    bytes: r.get(0)?,
                    replicas: r.get(1)?,
                })
            },
        )?)
    }

    pub fn file(&self, path: &str) -> Result<Option<FileRecord>> {
        file_in(&self.conn, path)
    }

    pub fn is_folder(&self, path: &str) -> Result<bool> {
        is_folder_in(&self.conn, path)
    }

    /// A file's size and when it was last Put.
    pub fn file_stat(&self, path: &str) -> Result<Option<(u64, SystemTime)>> {
        Ok(self
            .conn
            .query_row(
                "SELECT size, modified FROM files WHERE path = ?1",
                [path],
                |r| Ok((r.get::<_, u64>(0)?, r.get::<_, i64>(1)?)),
            )
            .optional()?
            .map(|(size, ms)| (size, from_millis(ms))))
    }

    /// When a folder was made; the root is as old as time.
    pub fn folder_stat(&self, path: &str) -> Result<Option<SystemTime>> {
        if path == "/" {
            return Ok(Some(UNIX_EPOCH));
        }
        Ok(self
            .conn
            .query_row(
                "SELECT modified FROM folders WHERE path = ?1",
                [path],
                |r| r.get::<_, i64>(0),
            )
            .optional()?
            .map(from_millis))
    }

    /// Makes an empty folder inside an existing one.
    pub fn make_folder(&mut self, path: &str) -> Result<()> {
        let tx = self.conn.transaction()?;
        if path == "/" || file_exists(&tx, path)? || is_folder_in(&tx, path)? {
            return Err(Error::AlreadyExists(path.to_owned()));
        }
        for a in ancestors(path) {
            if file_exists(&tx, a)? {
                return Err(Error::NotAFolder(a.to_owned()));
            }
        }
        if let Some(parent) = ancestors(path).last()
            && !is_folder_in(&tx, parent)?
        {
            return Err(Error::NotFound(parent.to_owned()));
        }
        tx.execute(
            "INSERT INTO folders (path, modified) VALUES (?1, ?2)",
            params![path, now_millis()],
        )?;
        tx.commit()?;
        Ok(())
    }

    /// Records an unfinished Put as an empty file at `put_path`, a path no
    /// file can have, and returns its ID.
    pub fn begin_put(&self, put_path: &str) -> Result<i64> {
        self.conn.execute(
            "INSERT INTO files (path, size, modified) VALUES (?1, 0, ?2)",
            params![put_path, now_millis()],
        )?;
        Ok(self.conn.last_insert_rowid())
    }

    /// Adds `chunk` to the unfinished Put `file_id` as Chunk `idx`, claiming
    /// its blobs, and makes the file `len` bytes longer.
    pub fn add_put_chunk(
        &mut self,
        file_id: i64,
        idx: usize,
        chunk: &NewChunk,
        len: u64,
    ) -> Result<()> {
        let tx = self.conn.transaction()?;
        tx.execute(
            "INSERT INTO chunks (id, file_id, idx) VALUES (?1, ?2, ?3)",
            params![chunk.id, file_id, idx],
        )?;
        for &account_id in &chunk.storage_account_ids {
            let replica = ReplicaRef {
                chunk_id: &chunk.id,
                account_id,
            };
            claim_blob(&tx, replica, chunk.stored_size)?;
        }
        tx.execute(
            "UPDATE files SET size = size + ?2 WHERE id = ?1",
            params![file_id, len],
        )?;
        tx.commit()?;
        Ok(())
    }

    /// Gives the unfinished Put `file_id` its `path`, replacing any file
    /// there; the replaced file's blobs become garbage.
    pub fn finish_put(&mut self, file_id: i64, path: &str) -> Result<()> {
        let tx = self.conn.transaction()?;
        check_can_hold_file(&tx, path)?;
        remove_file_in(&tx, path)?;
        make_ancestors(&tx, path)?;
        tx.execute(
            "UPDATE files SET path = ?2, modified = ?3 WHERE id = ?1",
            params![file_id, path, now_millis()],
        )?;
        tx.commit()?;
        Ok(())
    }

    /// Removes the unfinished Put `file_id`, moving its blobs to garbage.
    pub fn remove_put(&mut self, file_id: i64) -> Result<()> {
        let tx = self.conn.transaction()?;
        remove_file_id(&tx, file_id)?;
        tx.commit()?;
        Ok(())
    }

    /// Removes every unfinished Put, as after a crash or a restore.
    pub fn remove_unfinished_puts(&mut self) -> Result<()> {
        let tx = self.conn.transaction()?;
        let ids: Vec<i64> = {
            let mut stmt = tx.prepare("SELECT id FROM files WHERE substr(path, 1, 1) != '/'")?;
            stmt.query_map([], |r| r.get(0))?
                .collect::<Result<_, _>>()?
        };
        for id in ids {
            remove_file_id(&tx, id)?;
        }
        tx.commit()?;
        Ok(())
    }

    /// Fails like `finish_put` would, without changing anything.
    pub fn check_can_hold_file(&self, path: &str) -> Result<()> {
        check_can_hold_file(&self.conn, path)
    }

    /// Removes a file, or a folder and everything in it.
    pub fn remove(&mut self, path: &str) -> Result<()> {
        let tx = self.conn.transaction()?;
        if !remove_file_in(&tx, path)? {
            if !is_folder_in(&tx, path)? {
                return Err(Error::NotFound(path.to_owned()));
            }
            let prefix = folder_prefix(path);
            let ids: Vec<String> = {
                let mut stmt =
                    tx.prepare("SELECT path FROM files WHERE substr(path, 1, length(?1)) = ?1")?;
                stmt.query_map([&prefix], |r| r.get(0))?
                    .collect::<Result<_, _>>()?
            };
            for p in ids {
                remove_file_in(&tx, &p)?;
            }
            tx.execute(
                "DELETE FROM folders WHERE path = ?1 OR substr(path, 1, length(?2)) = ?2",
                params![path, prefix],
            )?;
        }
        tx.commit()?;
        Ok(())
    }

    /// Moves a file, or a folder and everything in it.
    pub fn rename(&mut self, from: &str, to: &str) -> Result<()> {
        let tx = self.conn.transaction()?;
        if from == "/" {
            return Err(Error::InvalidPath(from.to_owned()));
        }
        if file_in(&tx, to)?.is_some() || is_folder_in(&tx, to)? {
            return Err(Error::AlreadyExists(to.to_owned()));
        }
        for a in ancestors(to) {
            if file_exists(&tx, a)? {
                return Err(Error::NotAFolder(a.to_owned()));
            }
        }
        if file_exists(&tx, from)? {
            tx.execute(
                "UPDATE files SET path = ?2 WHERE path = ?1",
                params![from, to],
            )?;
            make_ancestors(&tx, to)?;
        } else if is_folder_in(&tx, from)? {
            if to.starts_with(&folder_prefix(from)) {
                return Err(Error::MoveIntoSelf {
                    from: from.to_owned(),
                    to: to.to_owned(),
                });
            }
            for table in ["files", "folders"] {
                tx.execute(
                    &format!(
                        "UPDATE {table} SET path = ?2 || substr(path, length(?1) + 1)
                         WHERE substr(path, 1, length(?1)) = ?1"
                    ),
                    params![folder_prefix(from), folder_prefix(to)],
                )?;
            }
            tx.execute(
                "UPDATE folders SET path = ?2 WHERE path = ?1",
                params![from, to],
            )?;
            make_ancestors(&tx, to)?;
        } else {
            return Err(Error::NotFound(from.to_owned()));
        }
        tx.commit()?;
        Ok(())
    }

    /// Every file whose path starts with `prefix`, with its size.
    pub fn files_under(&self, prefix: &str) -> Result<Vec<(String, u64)>> {
        let mut stmt = self.conn.prepare(
            "SELECT path, size FROM files WHERE substr(path, 1, length(?1)) = ?1 ORDER BY path",
        )?;
        let rows = stmt.query_map([prefix], |r| Ok((r.get(0)?, r.get::<_, u64>(1)?)))?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    /// Every folder whose path starts with `prefix`.
    pub fn folders_under(&self, prefix: &str) -> Result<Vec<String>> {
        let mut stmt = self.conn.prepare(
            "SELECT path FROM folders WHERE substr(path, 1, length(?1)) = ?1 ORDER BY path",
        )?;
        let rows = stmt.query_map([prefix], |r| r.get(0))?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    /// Every Chunk with the Storage Accounts holding its Replicas, including
    /// Chunks that have none left.
    pub fn chunk_replicas(&self) -> Result<Vec<ChunkReplicas>> {
        chunks_with_holders(&self.conn, None)
    }

    /// Every Replica on `account_id`, in file and Chunk order.
    pub fn replicas_on(&self, account_id: i64) -> Result<Vec<HeldReplica>> {
        let mut stmt = self.conn.prepare(
            "SELECT r.chunk_id, r.size, f.path, c.idx FROM replicas r
             JOIN chunks c ON c.id = r.chunk_id JOIN files f ON f.id = c.file_id
             WHERE r.account_id = ?1 ORDER BY c.file_id, c.idx",
        )?;
        let rows = stmt.query_map([account_id], |r| {
            Ok(HeldReplica {
                chunk_id: r.get(0)?,
                size: r.get(1)?,
                path: r.get(2)?,
                index: r.get(3)?,
            })
        })?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    /// Each Replica on `account_id`, by its Chunk, with where its blob is.
    pub fn replica_locators_on(&self, account_id: i64) -> Result<Vec<(String, Option<Locator>)>> {
        let mut stmt = self
            .conn
            .prepare("SELECT chunk_id, locator FROM replicas WHERE account_id = ?1")?;
        let rows = stmt.query_map([account_id], |r| {
            Ok((r.get(0)?, r.get::<_, Option<String>>(1)?.map(Locator)))
        })?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    /// Whether a Replica on `account_id` has its blob at `locator`.
    pub fn replica_at(&self, account_id: i64, locator: &Locator) -> Result<bool> {
        Ok(self
            .conn
            .query_row(
                "SELECT 1 FROM replicas WHERE account_id = ?1 AND locator = ?2 LIMIT 1",
                params![account_id, locator.0],
                |_| Ok(()),
            )
            .optional()?
            .is_some())
    }

    /// The blobs of garbage on `account_id` at `locator`.
    pub fn garbage_at(&self, account_id: i64, locator: &Locator) -> Result<Vec<String>> {
        let mut stmt = self
            .conn
            .prepare("SELECT blob_id FROM garbage WHERE account_id = ?1 AND locator = ?2")?;
        let rows = stmt.query_map(params![account_id, locator.0], |r| r.get(0))?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    /// Records that the Replica's blob is now at `locator`, as when it moved
    /// within its Storage Account. A Replica forgotten meanwhile left its
    /// blob as garbage: that is then pointed at the new blob, so the new
    /// one is deleted. Returns whether the Replica is still there.
    pub fn set_replica_locator(&self, replica: ReplicaRef<'_>, locator: &Locator) -> Result<bool> {
        let args = params![replica.chunk_id, replica.account_id, locator.0];
        let moved = self.conn.execute(
            "UPDATE replicas SET locator = ?3 WHERE chunk_id = ?1 AND account_id = ?2",
            args,
        )?;
        if moved == 0 {
            self.conn.execute(
                "UPDATE garbage SET locator = ?3 WHERE blob_id = ?1 AND account_id = ?2",
                args,
            )?;
        }
        Ok(moved > 0)
    }

    /// Records a new Replica of an existing Chunk, claiming its blob from
    /// garbage.
    pub fn add_replica(&self, replica: ReplicaRef<'_>, size: u64) -> Result<()> {
        let tx = self.conn.unchecked_transaction()?;
        claim_blob(&tx, replica, size)?;
        tx.commit()?;
        Ok(())
    }

    /// Where the Replica's blob is, if its Provider said; or, once the
    /// Replica is forgotten and its blob is garbage not yet deleted (as a
    /// pinned file still reads it), where that blob is.
    pub fn replica_locator(&self, replica: ReplicaRef<'_>) -> Result<Option<Locator>> {
        Ok(self
            .conn
            .query_row(
                "SELECT locator FROM replicas WHERE chunk_id = ?1 AND account_id = ?2
                 UNION ALL
                 SELECT locator FROM garbage WHERE blob_id = ?1 AND account_id = ?2
                 LIMIT 1",
                params![replica.chunk_id, replica.account_id],
                |r| r.get::<_, Option<String>>(0),
            )
            .optional()?
            .flatten()
            .map(Locator))
    }

    /// The Storage Accounts holding a Replica of the Chunk now.
    pub fn holders_of(&self, chunk_id: &str) -> Result<Vec<i64>> {
        let mut stmt = self
            .conn
            .prepare("SELECT account_id FROM replicas WHERE chunk_id = ?1")?;
        let rows = stmt.query_map([chunk_id], |r| r.get(0))?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    /// Forgets a Replica whose blob is gone from its Storage Account.
    pub fn forget_replica(&self, replica: ReplicaRef<'_>) -> Result<()> {
        delete_replica(&self.conn, replica)
    }

    /// Forgets a Replica whose blob is damaged or no longer wanted, keeping
    /// the blob as garbage so it is deleted.
    pub fn discard_replica(&self, replica: ReplicaRef<'_>) -> Result<()> {
        let tx = self.conn.unchecked_transaction()?;
        tx.execute(
            "INSERT OR IGNORE INTO garbage (blob_id, account_id, locator, size)
             SELECT chunk_id, account_id, locator, size FROM replicas
             WHERE chunk_id = ?1 AND account_id = ?2",
            params![replica.chunk_id, replica.account_id],
        )?;
        delete_replica(&tx, replica)?;
        tx.commit()?;
        Ok(())
    }

    /// How many files have a Chunk whose only Replicas are on `account_id`.
    pub fn files_only_on(&self, account_id: i64) -> Result<u64> {
        Ok(self.conn.query_row(
            "SELECT count(DISTINCT c.file_id) FROM chunks c
             JOIN replicas r ON r.chunk_id = c.id AND r.account_id = ?1
             WHERE NOT EXISTS (SELECT 1 FROM replicas o
                               WHERE o.chunk_id = c.id AND o.account_id <> ?1)",
            [account_id],
            |r| r.get(0),
        )?)
    }

    /// Forgets every Replica on `account_id`, keeping their blobs as garbage.
    pub fn discard_replicas_on(&mut self, account_id: i64) -> Result<()> {
        let tx = self.conn.transaction()?;
        tx.execute(
            "INSERT OR IGNORE INTO garbage (blob_id, account_id, locator, size)
             SELECT chunk_id, account_id, locator, size FROM replicas WHERE account_id = ?1",
            [account_id],
        )?;
        tx.execute("DELETE FROM replicas WHERE account_id = ?1", [account_id])?;
        tx.commit()?;
        Ok(())
    }

    /// How many files have a Chunk with fewer Replicas than `factor`.
    pub fn under_replicated_files(&self, factor: ReplicationFactor) -> Result<u64> {
        Ok(self.conn.query_row(
            "SELECT count(DISTINCT c.file_id) FROM chunks c
             WHERE (SELECT count(*) FROM replicas r WHERE r.chunk_id = c.id) < ?1",
            [factor.get()],
            |r| r.get(0),
        )?)
    }

    /// Records a blob about to be uploaded as garbage, so it is cleaned up
    /// unless `add_put_chunk` later claims it.
    pub fn expect_blob(&self, blob_id: &str, storage_account_id: i64) -> Result<()> {
        self.conn.execute(
            "INSERT OR IGNORE INTO garbage (blob_id, account_id) VALUES (?1, ?2)",
            params![blob_id, storage_account_id],
        )?;
        Ok(())
    }

    /// The garbage record of blob `blob_id` on the Storage Account, if an
    /// upload of it was expected and nothing has claimed or deleted it.
    pub fn expected_blob(&self, blob_id: &str, account_id: i64) -> Result<Option<Garbage>> {
        Ok(self
            .conn
            .query_row(
                "SELECT locator FROM garbage WHERE blob_id = ?1 AND account_id = ?2",
                params![blob_id, account_id],
                |r| r.get::<_, Option<String>>(0),
            )
            .optional()?
            .map(|locator| Garbage {
                blob_id: blob_id.to_owned(),
                account_id,
                locator: locator.map(Locator),
            }))
    }

    /// Notes where an expected blob was uploaded to and how many bytes it
    /// takes, so it can be deleted even if nothing claims it, and counts
    /// until then.
    pub fn blob_uploaded(
        &self,
        blob_id: &str,
        account_id: i64,
        locator: Option<&Locator>,
        size: u64,
    ) -> Result<()> {
        self.conn.execute(
            "UPDATE garbage SET locator = ?3, size = ?4 WHERE blob_id = ?1 AND account_id = ?2",
            params![blob_id, account_id, locator.map(|l| &l.0), size],
        )?;
        Ok(())
    }

    /// How many blobs are waiting to be deleted, on every Storage Account.
    pub fn garbage_left(&self) -> Result<u64> {
        Ok(self
            .conn
            .query_row("SELECT count(*) FROM garbage", [], |r| r.get(0))?)
    }

    /// How many blobs on the Storage Account are still waiting to be deleted.
    pub fn garbage_count(&self, account_id: i64) -> Result<u64> {
        Ok(self.conn.query_row(
            "SELECT count(*) FROM garbage WHERE account_id = ?1",
            [account_id],
            |r| r.get(0),
        )?)
    }

    pub fn garbage(&self) -> Result<Vec<Garbage>> {
        let mut stmt = self
            .conn
            .prepare("SELECT blob_id, account_id, locator FROM garbage")?;
        let rows = stmt.query_map([], |r| {
            Ok(Garbage {
                blob_id: r.get(0)?,
                account_id: r.get(1)?,
                locator: r.get::<_, Option<String>>(2)?.map(Locator),
            })
        })?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    pub fn forget_garbage(&self, g: &Garbage) -> Result<()> {
        self.conn.execute(
            "DELETE FROM garbage WHERE blob_id = ?1 AND account_id = ?2",
            params![g.blob_id, g.account_id],
        )?;
        Ok(())
    }
}

fn file_exists(conn: &Connection, path: &str) -> Result<bool> {
    Ok(conn
        .query_row("SELECT 1 FROM files WHERE path = ?1", [path], |_| Ok(()))
        .optional()?
        .is_some())
}

fn is_folder_in(conn: &Connection, path: &str) -> Result<bool> {
    if path == "/" {
        return Ok(true);
    }
    Ok(conn
        .query_row("SELECT 1 FROM folders WHERE path = ?1", [path], |_| Ok(()))
        .optional()?
        .is_some())
}

/// Makes every missing ancestor folder of `path`.
fn make_ancestors(tx: &Transaction, path: &str) -> Result<()> {
    let now = now_millis();
    for a in ancestors(path) {
        tx.execute(
            "INSERT OR IGNORE INTO folders (path, modified) VALUES (?1, ?2)",
            params![a, now],
        )?;
    }
    Ok(())
}

fn now_millis() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| i64::try_from(d.as_millis()).unwrap_or(i64::MAX))
}

fn from_millis(ms: i64) -> SystemTime {
    UNIX_EPOCH + Duration::from_millis(u64::try_from(ms).unwrap_or(0))
}

fn check_can_hold_file(conn: &Connection, path: &str) -> Result<()> {
    if is_folder_in(conn, path)? {
        return Err(Error::IsAFolder(path.to_owned()));
    }
    for a in ancestors(path) {
        if file_exists(conn, a)? {
            return Err(Error::NotAFolder(a.to_owned()));
        }
    }
    Ok(())
}

fn file_in(conn: &Connection, path: &str) -> Result<Option<FileRecord>> {
    let Some((file_id, size)) = conn
        .query_row("SELECT id, size FROM files WHERE path = ?1", [path], |r| {
            Ok((r.get::<_, i64>(0)?, r.get::<_, u64>(1)?))
        })
        .optional()?
    else {
        return Ok(None);
    };
    let chunks = chunks_with_holders(conn, Some(file_id))?;
    Ok(Some(FileRecord { size, chunks }))
}

/// Every Chunk in order (only `file_id`'s, if given), each with the
/// Storage Accounts holding its Replicas. A Chunk whose Replicas were all
/// Lost or dropped still appears, with none.
fn chunks_with_holders(conn: &Connection, file_id: Option<i64>) -> Result<Vec<ChunkReplicas>> {
    let mut stmt = conn.prepare(
        "SELECT c.id, r.account_id FROM chunks c LEFT JOIN replicas r ON r.chunk_id = c.id
         WHERE ?1 IS NULL OR c.file_id = ?1
         ORDER BY c.file_id, c.idx, r.account_id",
    )?;
    let mut chunks: Vec<ChunkReplicas> = Vec::new();
    for row in stmt.query_map([file_id], |r| {
        Ok((r.get::<_, String>(0)?, r.get::<_, Option<i64>>(1)?))
    })? {
        let (id, account) = row?;
        if chunks.last().is_none_or(|c| c.id != id) {
            chunks.push(ChunkReplicas {
                id,
                holders: Vec::new(),
            });
        }
        let chunk = chunks.last_mut().expect("just pushed");
        chunk.holders.extend(account);
    }
    Ok(chunks)
}

/// Records a Replica whose blob was expected, taking over where it was
/// uploaded to.
fn claim_blob(conn: &Connection, replica: ReplicaRef<'_>, size: u64) -> Result<()> {
    let ReplicaRef {
        chunk_id,
        account_id,
    } = replica;
    conn.execute(
        "INSERT INTO replicas (chunk_id, account_id, size, locator)
         VALUES (?1, ?2, ?3,
                 (SELECT locator FROM garbage WHERE blob_id = ?1 AND account_id = ?2))",
        params![chunk_id, account_id, size],
    )?;
    conn.execute(
        "DELETE FROM garbage WHERE blob_id = ?1 AND account_id = ?2",
        params![chunk_id, account_id],
    )?;
    Ok(())
}

fn delete_replica(conn: &Connection, replica: ReplicaRef<'_>) -> Result<()> {
    conn.execute(
        "DELETE FROM replicas WHERE chunk_id = ?1 AND account_id = ?2",
        params![replica.chunk_id, replica.account_id],
    )?;
    Ok(())
}

/// Removes one file, moving its blobs to garbage. Returns whether it existed.
fn remove_file_in(tx: &Transaction, path: &str) -> Result<bool> {
    let Some(file_id) = tx
        .query_row("SELECT id FROM files WHERE path = ?1", [path], |r| {
            r.get::<_, i64>(0)
        })
        .optional()?
    else {
        return Ok(false);
    };
    remove_file_id(tx, file_id)?;
    Ok(true)
}

/// Removes the file `file_id`, moving its blobs to garbage.
fn remove_file_id(tx: &Transaction, file_id: i64) -> Result<()> {
    tx.execute(
        "INSERT OR IGNORE INTO garbage (blob_id, account_id, locator, size)
         SELECT r.chunk_id, r.account_id, r.locator, r.size FROM chunks c JOIN replicas r ON r.chunk_id = c.id
         WHERE c.file_id = ?1",
        [file_id],
    )?;
    tx.execute("DELETE FROM files WHERE id = ?1", [file_id])?;
    Ok(())
}

/// An App Password from the columns `id, name, created_at, last_used`,
/// starting at `first`.
fn app_password_from(r: &rusqlite::Row<'_>, first: usize) -> rusqlite::Result<AppPasswordRecord> {
    Ok(AppPasswordRecord {
        id: r.get(first)?,
        name: r.get(first + 1)?,
        created_at: r.get(first + 2)?,
        last_used: r.get(first + 3)?,
    })
}
