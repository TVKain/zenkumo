//! The Zenkumo Instance as a long-running service that signed-in machines
//! reach over the network (ADR 0007, 0013), and the client they use.
//!
//! The async runtime lives only here (ADR 0008): the core Drive stays
//! synchronous, behind a lock, and each request uses it in turn on a
//! blocking thread.

pub mod admin;
mod api;
mod client;
mod locks;
mod secrets_file;
mod server;
mod webdav;

pub use api::{
    About, AppPassword, InstanceState, RefusalKind, SignIn, SignIns, Status, Upkeep, UpkeepJob,
};
pub use client::{Client, ClientError, NewAppPassword, SetupDetails, SignInDetails, files};
pub use secrets_file::SecretsFile;
pub use server::{Options, serve};
