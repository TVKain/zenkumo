//! Administering the Virtual Drive: the commands that change its settings,
//! Storage Accounts and Passphrase, or check and fix its Replicas.
//!
//! A signed-in computer sends an [`Admin`] request to the Instance, which runs it with
//! [`run`]; the CLI runs the very same [`run`] on a drive at hand. So a
//! command gives the same result either way (#52). What the user has to
//! enter, such as a Storage Account's login, is asked for on that computer and
//! travels only to the Instance.

use serde::{Deserialize, Serialize};
use zenkumo_core::{
    Drive, Error, Login, NewStorageAccount, Removal, RemovalInProgress, RemovalReport,
    RepairInProgress, RepairReport, ReplicationFactor, ScrubInProgress, ScrubReport,
    StorageAccountEdit, StorageAccountState, Takeover,
};

/// An administration command.
#[derive(Serialize, Deserialize)]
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
}

/// Why an administration command failed, with what the user can do about
/// it.
#[derive(Debug, thiserror::Error)]
#[error("{error}{hint}")]
pub struct Failed {
    pub error: Error,
    hint: &'static str,
}

impl From<Error> for Failed {
    fn from(error: Error) -> Failed {
        let hint = match error {
            Error::OwnedByAnotherInstance(_) => {
                "; pass --take-over if it should use this one instead"
            }
            Error::NoRoomToDrain { .. } | Error::StorageAccountHasGarbage { .. } => {
                ", or pass --force to remove it anyway"
            }
            _ => "",
        };
        Failed { error, hint }
    }
}

/// Runs `admin` on `drive`, whole.
pub fn run(drive: &mut Drive, admin: Admin) -> Result<Done, Failed> {
    let mut next = start(drive, admin)?;
    loop {
        match next {
            Step::Done(done) => return Ok(done),
            Step::More(job) => next = step(drive, job)?,
        }
    }
}

/// Where a command is after a turn on the drive.
#[derive(Debug)]
pub enum Step {
    Done(Done),
    /// It goes on: hand it to [`step`] for its next turn.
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
}

impl Job {
    /// Whether its next turn only waits for work under way elsewhere, so is
    /// worth taking a little later.
    #[must_use]
    pub fn waits(&self) -> bool {
        matches!(self, Job::Remove { removal, .. } if removal.waits_for_uploads())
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
            Admin::Scrub | Admin::Repair | Admin::RemoveAccount { force: false, .. }
        )
    }
}

/// Takes `job`'s next turn on `drive`, finishing it once nothing is left.
pub fn step(drive: &mut Drive, job: Job) -> Result<Step, Failed> {
    Ok(match job {
        Job::Scrub(mut scrub) => {
            if drive.scrub_step(&mut scrub)? {
                Step::More(Job::Scrub(scrub))
            } else {
                Step::Done(Done::Scrubbed {
                    report: drive.finish_scrub(scrub)?,
                })
            }
        }
        Job::Repair(mut repair) => {
            if drive.repair_step(&mut repair)? {
                Step::More(Job::Repair(repair))
            } else {
                Step::Done(Done::Repaired {
                    report: drive.finish_repair(repair)?,
                })
            }
        }
        Job::Remove { name, mut removal } => {
            if drive.drain_step(&mut removal)? {
                Step::More(Job::Remove { name, removal })
            } else {
                Step::Done(Done::Removed {
                    report: drive.finish_removal(removal)?,
                    name,
                })
            }
        }
    })
}

fn add_account(
    drive: &mut Drive,
    name: String,
    login: Option<Login>,
    cap: Option<u64>,
    reserve: u64,
    take_over: bool,
) -> Result<Done, Failed> {
    let mut account = match login {
        Some(login) => NewStorageAccount::new(name, login),
        None => NewStorageAccount::own_folder(name),
    }
    .reserve(reserve);
    if let Some(cap) = cap {
        account = account.capacity_cap(cap);
    }
    let rule = if take_over {
        Takeover::Allow
    } else {
        Takeover::Refuse
    };
    drive.add_storage_account(account, rule)?;
    Ok(Done::Changed)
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
        } => add_account(drive, name, login, cap, reserve, take_over)?,
        Admin::Accounts => Done::Accounts {
            accounts: drive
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
                })
                .collect(),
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
    }))
}
