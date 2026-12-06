//! Scrub and Repair, run from the app. The Instance answers only once they
//! are done; they go on there if the app is closed meanwhile.

use zenkumo_instance::admin::{Admin, Done};
use zenkumo_instance::{Client, ClientError, UpkeepJob};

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

/// How far a running job has got, in words, such as "1,240 of 8,000
/// Chunks checked · 15%", and as a percentage for a progress bar. Scrub
/// and Repair count Chunks; a Drain counts Replicas.
#[must_use]
pub fn how_far(upkeep: &zenkumo_instance::Upkeep) -> (String, f32) {
    let zenkumo_instance::Upkeep { job, progress } = upkeep;
    let (done, of) = (progress.done, progress.of.max(progress.done));
    let (thing, did) = match job {
        UpkeepJob::Scrub | UpkeepJob::Repair => ("Chunk", "checked"),
        UpkeepJob::Drain { .. } => ("Replica", "moved"),
        UpkeepJob::Move { .. } => ("Chunk", "moved"),
        // A Purge does not know how much is left until it has listed it
        // all, so it says only what it has deleted.
        UpkeepJob::Purge { account } => {
            let plural = if done == 1 { "" } else { "s" };
            return (
                format!("Purging {account}: {} blob{plural} deleted", grouped(done)),
                0.,
            );
        }
    };
    #[allow(clippy::cast_precision_loss)]
    let percent = if of == 0 {
        100.
    } else {
        done as f32 / of as f32 * 100.
    };
    let plural = if of == 1 { "" } else { "s" };
    let said = format!(
        "{} of {} {thing}{plural} {did} · {}%",
        grouped(done),
        grouped(of),
        percent.floor()
    );
    (said, percent)
}

/// `8000` as `8,000`.
fn grouped(n: u64) -> String {
    let digits = n.to_string();
    let mut out = String::new();
    for (i, d) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(d);
    }
    out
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
