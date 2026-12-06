//! What the Instance and a signed-in machine say to each other over HTTP.

use serde::{Deserialize, Serialize};
use zenkumo_core::{LastScrub, Progress, Role};

pub const UNLOCK: &str = "/api/unlock";
/// Where a new Instance's Owner is made, with its Setup Code.
pub const SETUP: &str = "/api/setup";
/// Where a User signs in with their name and Password.
pub const SIGN_IN: &str = "/api/sign-in";
pub const STATUS: &str = "/api/status";
/// Runs one [`crate::admin::Admin`] command.
pub const ADMIN: &str = "/api/admin";
/// The signed-in User's Sign-ins. `DELETE` signs them out everywhere.
pub const SIGN_INS: &str = "/api/sign-ins";
/// One of the signed-in User's Sign-ins, by id, under `SIGN_INS`.
pub const SIGN_IN_BY_ID: &str = "/api/sign-ins/{id}";
/// Changes the signed-in User's Password.
pub const PASSWORD: &str = "/api/password";
/// The signed-in User's App Passwords. `POST` makes one.
pub const APP_PASSWORDS: &str = "/api/app-passwords";
/// One of the signed-in User's App Passwords, by id, under `APP_PASSWORDS`.
pub const APP_PASSWORD_BY_ID: &str = "/api/app-passwords/{id}";
/// Every User and their Role, for Admins (#211). `POST` adds one.
pub const USERS: &str = "/api/users";
/// One User, by name. `DELETE` removes them.
pub const USER: &str = "/api/users/{user}";
/// Sets a User's Password without the old one.
pub const USER_PASSWORD: &str = "/api/users/{user}/password";
/// A User's Sign-ins. `DELETE` signs them out everywhere.
pub const USER_SIGN_INS: &str = "/api/users/{user}/sign-ins";
pub const USER_SIGN_IN_BY_ID: &str = "/api/users/{user}/sign-ins/{id}";
/// A User's App Passwords.
pub const USER_APP_PASSWORDS: &str = "/api/users/{user}/app-passwords";
pub const USER_APP_PASSWORD_BY_ID: &str = "/api/users/{user}/app-passwords/{id}";
/// Where the Owner hands ownership to another User.
pub const OWNER: &str = "/api/owner";
/// What any caller may learn: the version, and whether the Instance has its
/// Owner and is unlocked. `zenkumo install` and `status` read it (ADR 0015).
pub const ABOUT: &str = "/api/about";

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
    /// Whether the Instance unlocks itself at every start (ADR 0014).
    #[serde(default)]
    pub unlocks_itself: bool,
    /// Blobs of Garbage still to be deleted. Absent from an Instance
    /// before 1.6.
    #[serde(default)]
    pub garbage_left: u64,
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
    /// Deleting what another drive left on a Storage Account taken over.
    Purge {
        account: String,
    },
    /// Moving a Discord account's Chunks off the channels it stops using,
    /// before they are deleted (#286).
    Move {
        account: String,
        channels: u32,
    },
}

/// Why the Instance refused a request, in words for the user.
#[derive(Serialize, Deserialize)]
pub struct Refusal {
    pub error: String,
    /// What the refusal is, when whoever asked may offer a way past it in
    /// their own words: the CLI a flag, the app a button (#258).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<RefusalKind>,
}

/// A refusal that asking again differently can get past.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum RefusalKind {
    /// The Storage Account belongs to another Zenkumo Instance: adding it
    /// again with `take_over` takes it over.
    OwnedByAnotherInstance {
        /// It holds another drive's Catalog Snapshot: that drive's files
        /// stay behind, and the account can no longer restore it.
        holds_another_drive: bool,
    },
    /// Removing the Storage Account could not Drain it: removing it with
    /// `force` removes it anyway.
    NeedsForce,
}

/// The Instance's version, and how far it is set up.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct About {
    pub version: String,
    pub state: InstanceState,
}

/// How far an Instance is set up.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum InstanceState {
    /// Waiting for its Owner, made with the Setup Code it logged.
    NoOwner,
    Locked,
    Unlocked,
}

/// A new Instance's Owner, made with the Setup Code the Instance logged.
#[derive(Serialize, Deserialize)]
pub struct SetupRequest {
    pub code: String,
    /// The Passphrase: the drive's new one, or, for a drive made with
    /// `zenkumo init`, the one it has (ADR 0014).
    pub passphrase: String,
    /// Keep the Passphrase so the Instance unlocks itself at every start.
    #[serde(default)]
    pub unlock_itself: bool,
    #[serde(flatten)]
    pub sign_in: SignInRequest,
}

/// A User signing in on one machine.
#[derive(Serialize, Deserialize)]
pub struct SignInRequest {
    pub user: String,
    pub password: String,
    /// What to call the machine signing in.
    pub machine: String,
}

/// A new Sign-in's secret, shown this once.
#[derive(Serialize, Deserialize)]
pub struct NewSignIn {
    pub secret: String,
}

/// An App Password to make, for a file manager.
#[derive(Debug, Serialize, Deserialize)]
pub struct NewAppPasswordRequest {
    /// What the User calls it, such as "Finder on the laptop".
    pub name: String,
}

/// An App Password just made. Its secret is not shown again.
#[derive(Debug, Serialize, Deserialize)]
pub struct MadeAppPassword {
    pub id: String,
    pub secret: String,
}

/// The signed-in User's App Passwords, the most recently used first.
#[derive(Debug, Serialize, Deserialize)]
pub struct AppPasswords {
    pub app_passwords: Vec<AppPassword>,
}

/// One App Password, without its secret.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AppPassword {
    pub id: String,
    pub name: String,
    /// Seconds since the Unix epoch.
    pub created_at: i64,
    pub last_used: i64,
}

/// The signed-in User's Sign-ins, the most recently used first.
#[derive(Debug, Serialize, Deserialize)]
pub struct SignIns {
    /// Who asked.
    pub user: String,
    /// The Sign-in that asked.
    pub this_sign_in: String,
    pub sign_ins: Vec<SignIn>,
}

/// One machine a User is signed in on.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SignIn {
    pub id: String,
    pub machine: String,
    /// Seconds since the Unix epoch.
    pub created_at: i64,
    pub last_used: i64,
}

/// Every User of the Instance, by name.
#[derive(Debug, Serialize, Deserialize)]
pub struct Users {
    pub users: Vec<User>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct User {
    pub name: String,
    pub role: Role,
}

/// A User to add, with their first Password.
#[derive(Serialize, Deserialize)]
pub struct NewUser {
    pub name: String,
    pub password: String,
}

/// A User's new Password, set without the old one.
#[derive(Serialize, Deserialize)]
pub struct ResetPassword {
    pub password: String,
}

/// The User to make the Owner.
#[derive(Serialize, Deserialize)]
pub struct HandOver {
    pub user: String,
}

#[derive(Serialize, Deserialize)]
pub struct ChangePassword {
    pub current: String,
    pub new: String,
}
