//! The Zenkumo Instance as a long-running service that Devices reach over
//! the network (ADR 0007), and the client a Device uses to reach it.
//!
//! The async runtime lives only here (ADR 0008): the core Drive stays
//! synchronous, behind a lock, and each request uses it in turn on a
//! blocking thread.

pub mod admin;
mod api;
mod client;
mod locks;
mod server;
mod webdav;

pub use api::{Devices, Status, Upkeep, UpkeepJob};
pub use client::{Client, ClientError, files};
pub use server::{Options, serve};
