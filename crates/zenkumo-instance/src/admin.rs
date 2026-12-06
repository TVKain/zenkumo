//! Administering the Virtual Drive: the commands that change its settings,
//! Storage Accounts and Passphrase, or check and fix its Replicas.
//!
//! A signed-in computer sends an [`Admin`] request to the Instance, which runs it with
//! [`run`]; the CLI runs the very same [`run`] on a drive at hand. So a
//! command gives the same result either way (#52). What the user has to
//! enter, such as a Storage Account's login, is asked for on that computer and
//! travels only to the Instance.

use crate::api::RefusalKind;
use serde::{Deserialize, Serialize};
use zenkumo_core::{
    Drive, Error, Login, MoveInProgress, MoveReport, NewStorageAccount, Prepared, PurgeInProgress,
    PurgeReport, Removal, RemovalInProgress, RemovalReport, RepairInProgress, RepairReport,
    ReplicationFactor, ScrubInProgress, ScrubReport, StorageAccountEdit, StorageAccountState,
    Takeover, UpkeepTurn, UpkeepTurnDone,
};

/// An administration command.
#[derive(Clone, Serialize, Deserialize)]
#[serde(tag = "command", rename_all = "kebab-case")]
pub enum Admin {
    Snapshot,
    ReplicationFactor,
    SetReplicationFactor {
        factor: ReplicationFactor,
    },
    ChangePassphrase {
        /// The Passphrase now, which the change must give.
        current: String,
        passphrase: String,
    },
    /// Keeps the Passphrase, which must be the drive's, so the Instance
    /// unlocks itself at every start; `None` stops that (ADR 0014).
    UnlockItself {
        passphrase: Option<String>,
    },
    AddAccount {
        name: String,
        /// `None`: a folder the Instance picks, in its own home (#185).
        #[serde(default)]
        login: Option<Login>,
        cap: Option<u64>,
        /// 0: the automatic Reserve.
        reserve: u64,
        take_over: bool,
        /// With `take_over`: deletes what another drive left on it, as
        /// upkeep afterwards (#265).
        #[serde(default)]
        purge: bool,
    },
    Accounts,
    EditAccount {
        name: String,
        new_name: Option<String>,
        login: Option<Login>,
        cap: CapEdit,
        reserve: Option<u64>,
    },
    RemoveAccount {
        name: String,
        force: bool,
    },
    MarkLost {
        name: String,
    },
    Scrub,
    Repair,
    /// Carries on the Purges asked for when accounts were taken over.
    Purge,
    /// Has a Discord Storage Account use `channels` channels. Fewer leaves
    /// the rest to be retired by a [`Admin::Move`], which upkeep also
    /// carries on (#286).
    SetChannels {
        name: String,
        channels: u32,
    },
    /// Moves the Chunks off channels being retired, a Chunk at a time,
    /// then deletes them.
    Move,
}

/// What an edit does to a Storage Account's Capacity Cap.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum CapEdit {
    Keep,
    Remove,
    Set(u64),
}

/// What an administration command did.
#[derive(Debug, Serialize, Deserialize)]
#[serde(tag = "done", rename_all = "kebab-case")]
pub enum Done {
    /// It changed what it was asked to, and has nothing to report.
    Changed,
    Snapshot,
    PassphraseChanged,
    /// Whether the Instance now unlocks itself at every start.
    UnlocksItself {
        unlocks_itself: bool,
    },
    ReplicationFactor {
        factor: ReplicationFactor,
    },
    Accounts {
        accounts: Vec<Account>,
    },
    Removed {
        name: String,
        report: RemovalReport,
    },
    MarkedLost {
        name: String,
        under_replicated_files: u64,
    },
    Scrubbed {
        report: ScrubReport,
    },
    Repaired {
        report: RepairReport,
    },
    /// `None`: no Purge was waiting.
    Purged {
        report: Option<PurgeReport>,
    },
    /// `None`: no channels were being retired.
    Moved {
        report: Option<MoveReport>,
    },
}

/// A Storage Account as `zenkumo account ls` shows it.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Account {
    pub name: String,
    pub provider: String,
    pub state: StorageAccountState,
    pub used_bytes: u64,
    pub replicas: u64,
    /// `None` means it has none.
    pub capacity_cap: Option<u64>,
    /// The Reserve in force, set by hand or automatic.
    pub reserve: u64,
    /// `None` means unlimited.
    pub room: Option<u64>,
    /// Where a folder account keeps its Replicas, on the Instance's machine.
    #[serde(default)]
    pub folder: Option<std::path::PathBuf>,
    /// A Discord account's channels in use.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub channels: Option<u32>,
}

/// Why an administration command failed. Whoever asked says what the user
/// can do about it, from [`refusal_kind`] (#258).
#[derive(Debug, thiserror::Error)]
#[error("{error}")]
pub struct Failed {
    pub error: Error,
}

impl From<Error> for Failed {
    fn from(error: Error) -> Failed {
        Failed { error }
    }
}

impl Failed {
    /// What the failure is, when asking again differently gets past it.
    #[must_use]
    pub fn kind(&self) -> Option<RefusalKind> {
        refusal_kind(&self.error)
    }
}

/// What `error` is, when asking again differently gets past it.
#[must_use]
pub fn refusal_kind(error: &Error) -> Option<RefusalKind> {
    match *error {
        Error::OwnedByAnotherInstance {
            holds_another_drive,
            ..
        } => Some(RefusalKind::OwnedByAnotherInstance {
            holds_another_drive,
        }),
        Error::NoRoomToDrain { .. } | Error::StorageAccountHasGarbage { .. } => {
            Some(RefusalKind::NeedsForce)
        }
        _ => None,
    }
}

/// Runs `admin` on `drive`, whole.
pub fn run(drive: &mut Drive, admin: Admin) -> Result<Done, Failed> {
    let mut next = start(drive, admin)?;
    loop {
        match next {
            Step::Done(done) => return Ok(done),
            Step::More(job) => {
                next = match prepare(drive, job)? {
                    Next::Step(step) => step,
                    Next::Reach(job, turn) => record(drive, job, turn.run())?,
                }
            }
        }
    }
}

/// Where a command is after a turn on the drive.
#[derive(Debug)]
pub enum Step {
    Done(Done),
    /// It goes on: hand it to [`prepare`] for its next turn.
    More(Job),
}

/// A command made a Chunk at a time, so whoever holds the drive can let
/// other work run between its turns (#143).
#[derive(Debug)]
pub enum Job {
    Scrub(ScrubInProgress),
    Repair(RepairInProgress),
    Remove {
        name: String,
        removal: RemovalInProgress,
    },
    Purge(PurgeInProgress),
    Move(MoveInProgress),
}

impl Job {
    /// Whether its next turn only waits for work under way elsewhere, so is
    /// worth taking a little later.
    #[must_use]
    pub fn waits(&self) -> bool {
        match self {
            Job::Remove { removal, .. } => removal.waits_for_uploads(),
            Job::Move(moving) => moving.waits_for_uploads(),
            _ => false,
        }
    }

    /// What it is, and how far it has got.
    #[must_use]
    pub fn upkeep(&self) -> crate::Upkeep {
        let (job, progress) = match self {
            Job::Scrub(scrub) => (crate::UpkeepJob::Scrub, scrub.progress()),
            Job::Repair(repair) => (crate::UpkeepJob::Repair, repair.progress()),
            Job::Remove { name, removal } => (
                crate::UpkeepJob::Drain {
                    account: name.clone(),
                },
                removal.progress(),
            ),
            Job::Purge(purge) => (
                crate::UpkeepJob::Purge {
                    account: purge.account().to_owned(),
                },
                purge.progress(),
            ),
            Job::Move(moving) => (
                crate::UpkeepJob::Move {
                    account: moving.account().to_owned(),
                    channels: moving.channels(),
                },
                moving.progress(),
            ),
        };
        crate::Upkeep { job, progress }
    }
}

impl Admin {
    /// Whether it may take hours, a Chunk at a time: such commands run one
    /// at a time.
    #[must_use]
    pub fn runs_in_steps(&self) -> bool {
        matches!(
            self,
            Admin::Scrub
                | Admin::Repair
                | Admin::Purge
                | Admin::Move
                | Admin::RemoveAccount { force: false, .. }
        )
    }
}

/// `job`'s next step, prepared on the Drive: done there, or a turn to run
/// without it (ADR 0016) and then [`record`].
pub enum Next {
    Step(Step),
    Reach(Job, UpkeepTurn),
}

/// Prepares `job`'s next step on `drive`, finishing the job once nothing
/// is left.
pub fn prepare(drive: &mut Drive, mut job: Job) -> Result<Next, Failed> {
    let prepared = match &mut job {
        Job::Scrub(scrub) => drive.prepare_scrub_step(scrub)?,
        Job::Repair(repair) => drive.prepare_repair_step(repair)?,
        Job::Remove { removal, .. } => drive.prepare_drain_step(removal)?,
        Job::Purge(purge) => drive.prepare_purge_step(purge)?,
        Job::Move(moving) => drive.prepare_move_step(moving)?,
    };
    Ok(match prepared {
        Prepared::Done(more) => Next::Step(next_or_finish(drive, job, more)?),
        Prepared::Reach(turn) => Next::Reach(job, turn),
    })
}

/// Records what `job`'s turn did on `drive`, finishing the job once
/// nothing is left.
pub fn record(drive: &mut Drive, mut job: Job, done: UpkeepTurnDone) -> Result<Step, Failed> {
    let more = match &mut job {
        Job::Scrub(scrub) => drive.record_scrub_step(scrub, done)?,
        Job::Repair(repair) => drive.record_repair_step(repair, done)?,
        Job::Remove { removal, .. } => drive.record_drain_step(removal, done)?,
        Job::Purge(purge) => drive.record_purge_step(purge, done)?,
        Job::Move(moving) => drive.record_move_step(moving, done)?,
    };
    next_or_finish(drive, job, more)
}

fn next_or_finish(drive: &mut Drive, job: Job, more: bool) -> Result<Step, Failed> {
    if more {
        return Ok(Step::More(job));
    }
    Ok(Step::Done(match job {
        Job::Scrub(scrub) => Done::Scrubbed {
            report: drive.finish_scrub(scrub)?,
        },
        Job::Repair(repair) => Done::Repaired {
            report: drive.finish_repair(repair)?,
        },
        Job::Remove { name, removal } => Done::Removed {
            report: drive.finish_removal(removal)?,
            name,
        },
        Job::Purge(purge) => Done::Purged {
            report: Some(drive.finish_purge(purge)),
        },
        Job::Move(moving) => Done::Moved {
            report: Some(drive.finish_move(moving)),
        },
    }))
}

fn add_account(
    drive: &mut Drive,
    name: String,
    login: Option<Login>,
    cap: Option<u64>,
    reserve: u64,
    take_over: bool,
    purge: bool,
) -> Result<Done, Failed> {
    let mut account = match login {
        Some(login) => NewStorageAccount::new(name, login),
        None => NewStorageAccount::own_folder(name),
    }
    .reserve(reserve);
    if let Some(cap) = cap {
        account = account.capacity_cap(cap);
    }
    let rule = match (take_over, purge) {
        (true, true) => Takeover::Purge,
        (true, false) => Takeover::Allow,
        (false, _) => Takeover::Refuse,
    };
    drive.add_storage_account(account, rule)?;
    Ok(Done::Changed)
}

/// The Storage Accounts as `zenkumo account ls` shows them.
fn accounts(drive: &Drive) -> Result<Vec<Account>, Failed> {
    Ok(drive
        .storage_accounts()?
        .into_iter()
        .map(|a| Account {
            name: a.name,
            provider: a.provider.to_owned(),
            state: a.state,
            used_bytes: a.used_bytes,
            replicas: a.replicas,
            capacity_cap: a.capacity_cap,
            reserve: a.reserve,
            room: a.room,
            folder: a.folder,
            channels: a.channels,
        })
        .collect())
}

/// Begins `admin` on `drive`: a quick command is done in this one turn.
pub fn start(drive: &mut Drive, admin: Admin) -> Result<Step, Failed> {
    Ok(Step::Done(match admin {
        Admin::Snapshot => {
            drive.snapshot()?;
            Done::Snapshot
        }
        Admin::ReplicationFactor => Done::ReplicationFactor {
            factor: drive.replication_factor()?,
        },
        Admin::SetReplicationFactor { factor } => {
            drive.set_replication_factor(factor)?;
            Done::Changed
        }
        Admin::ChangePassphrase {
            current,
            passphrase,
        } => drive
            .change_passphrase(&current, &passphrase)
            .map(|()| Done::PassphraseChanged)?,
        Admin::UnlockItself { passphrase } => {
            drive.unlock_itself(passphrase.as_deref())?;
            Done::UnlocksItself {
                unlocks_itself: drive.unlocks_itself(),
            }
        }
        Admin::AddAccount {
            name,
            login,
            cap,
            reserve,
            take_over,
            purge,
        } => add_account(drive, name, login, cap, reserve, take_over, purge)?,
        Admin::Accounts => Done::Accounts {
            accounts: accounts(drive)?,
        },
        Admin::EditAccount {
            name,
            new_name,
            login,
            cap,
            reserve,
        } => {
            let mut edit = StorageAccountEdit::default();
            if let Some(new_name) = new_name {
                edit = edit.rename(new_name);
            }
            if let Some(login) = login {
                edit = edit.login(login);
            }
            match cap {
                CapEdit::Keep => {}
                CapEdit::Remove => edit = edit.capacity_cap(None),
                CapEdit::Set(bytes) => edit = edit.capacity_cap(Some(bytes)),
            }
            if let Some(reserve) = reserve {
                edit = edit.reserve(reserve);
            }
            drive.edit_storage_account(&name, edit)?;
            Done::Changed
        }
        Admin::RemoveAccount { name, force } => {
            let removal = if force {
                Removal::Force
            } else {
                Removal::Drain
            };
            let removal = drive.begin_removal(&name, removal)?;
            return Ok(Step::More(Job::Remove { name, removal }));
        }
        Admin::MarkLost { name } => {
            drive.mark_storage_account_lost(&name)?;
            Done::MarkedLost {
                under_replicated_files: drive.under_replicated_files()?,
                name,
            }
        }
        Admin::Scrub => return Ok(Step::More(Job::Scrub(drive.begin_scrub()?))),
        Admin::Repair => return Ok(Step::More(Job::Repair(drive.begin_repair()?))),
        Admin::Purge => match drive.begin_purge()? {
            Some(purge) => return Ok(Step::More(Job::Purge(purge))),
            None => Done::Purged { report: None },
        },
        Admin::SetChannels { name, channels } => {
            drive.set_channels(&name, channels)?;
            Done::Changed
        }
        Admin::Move => return begin_move(drive),
    }))
}

/// The Move of Chunks off channels being retired, if any is due.
fn begin_move(drive: &mut Drive) -> Result<Step, Failed> {
    Ok(match drive.begin_move()? {
        Some(moving) => Step::More(Job::Move(moving)),
        None => Step::Done(Done::Moved { report: None }),
    })
}
