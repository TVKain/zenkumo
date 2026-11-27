//! What the Instance and a Device say to each other over HTTP.

use serde::{Deserialize, Serialize};

pub const UNLOCK: &str = "/api/unlock";
pub const STATUS: &str = "/api/status";

#[derive(Serialize, Deserialize)]
pub struct UnlockRequest {
    pub passphrase: String,
}

/// The drive's health, as `zenkumo status` shows it.
#[derive(Debug, Serialize, Deserialize)]
pub struct Status {
    pub replication_factor: u32,
    pub under_replicated_files: u64,
}

/// Why the Instance refused a request, in words for the user.
#[derive(Serialize, Deserialize)]
pub struct Refusal {
    pub error: String,
}
