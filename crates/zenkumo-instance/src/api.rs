//! What the Instance and a Device say to each other over HTTP.

use serde::{Deserialize, Serialize};
use zenkumo_core::LastScrub;

pub const UNLOCK: &str = "/api/unlock";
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
