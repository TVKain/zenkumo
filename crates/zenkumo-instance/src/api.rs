//! What the Instance and a Device say to each other over HTTP.

use serde::{Deserialize, Serialize};
use zenkumo_core::{LastScrub, Progress};

pub const UNLOCK: &str = "/api/unlock";
/// Where a new Instance's first Device signs in with its Setup Code.
pub const SETUP: &str = "/api/setup";
pub const STATUS: &str = "/api/status";
/// Runs one [`crate::admin::Admin`] command.
pub const ADMIN: &str = "/api/admin";
pub const DEVICES: &str = "/api/devices";
/// One Device, by name, under `DEVICES`.
pub const DEVICE: &str = "/api/devices/{name}";

#[derive(Serialize, Deserialize)]
pub struct UnlockRequest {
    pub passphrase: String,
}

/// The drive's health, as `zenkumo status` shows it.
#[derive(Debug, Serialize, Deserialize)]
pub struct Status {
    pub replication_factor: u32,
    pub under_replicated_files: u64,
    pub last_scrub: Option<LastScrub>,
    /// The Scrub, Repair or Drain running now, if any. Absent from an
    /// Instance before 1.3.
    #[serde(default)]
    pub upkeep: Option<Upkeep>,
}

/// A Scrub, Repair or Drain under way, and how far it has got.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Upkeep {
    pub job: UpkeepJob,
    pub progress: Progress,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum UpkeepJob {
    Scrub,
    Repair,
    /// Moving a Storage Account's Replicas off it before it is removed.
    Drain {
        account: String,
    },
}

/// Why the Instance refused a request, in words for the user.
#[derive(Serialize, Deserialize)]
pub struct Refusal {
    pub error: String,
}

#[derive(Serialize, Deserialize)]
pub struct AddDevice {
    pub name: String,
}

/// A new Instance's first Device, signing in with the Setup Code the
/// Instance logged.
#[derive(Serialize, Deserialize)]
pub struct SetupRequest {
    pub code: String,
    /// What to call this Device.
    pub name: String,
}

/// A newly added Device's Device Token, shown this once.
#[derive(Serialize, Deserialize)]
pub struct AddedDevice {
    pub token: String,
}

/// The Devices allowed to reach the Instance, by name.
#[derive(Serialize, Deserialize)]
pub struct Devices {
    pub names: Vec<String>,
    /// The Device that asked.
    #[serde(default)]
    pub this_device: Option<String>,
}
