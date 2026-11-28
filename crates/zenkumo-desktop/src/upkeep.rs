//! Scrub and Repair, run from the app. The Instance answers only once they
//! are done; they go on there if the app is closed meanwhile.

use zenkumo_instance::admin::{Admin, Done};
use zenkumo_instance::{Client, ClientError};

/// Work the Instance does to keep every file's Replicas whole.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Upkeep {
    Scrub,
    Repair,
}

impl Upkeep {
    /// What it is doing, as in "Scrubbing for 0:05".
    #[must_use]
    pub fn doing(self) -> &'static str {
        match self {
            Upkeep::Scrub => "Scrubbing",
            Upkeep::Repair => "Repairing",
        }
    }
}

/// Runs `upkeep` on the Instance, and says what it found or did.
///
/// # Errors
///
/// When the Instance cannot be reached, or refuses.
pub fn run(client: &Client, upkeep: Upkeep) -> Result<String, ClientError> {
    let admin = match upkeep {
        Upkeep::Scrub => Admin::Scrub,
        Upkeep::Repair => Admin::Repair,
    };
    Ok(match client.admin(&admin)? {
        Done::Scrubbed { report: r } => format!(
            "Scrub done: {} Replica(s) checked, {} missing, {} corrupt, {} skipped on Unavailable Storage Accounts. {} file(s) Under-replicated.",
            r.checked, r.missing, r.corrupt, r.skipped, r.under_replicated_files
        ),
        Done::Repaired { report: r } => format!(
            "Repair done: {} Replica(s) made, {} beyond the Replication Factor removed. {} file(s) still Under-replicated.",
            r.replicas_added, r.replicas_removed, r.under_replicated_files
        ),
        _ => format!(
            "{} done.",
            match upkeep {
                Upkeep::Scrub => "Scrub",
                Upkeep::Repair => "Repair",
            }
        ),
    })
}
