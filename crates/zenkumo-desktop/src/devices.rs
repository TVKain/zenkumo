//! The Devices screen's work: list, add and revoke the Devices allowed to
//! reach the Instance.

use zenkumo_core::DeviceToken;
use zenkumo_instance::{Client, ClientError, Devices};

/// The Devices allowed to reach the Instance, and which one this app is.
///
/// # Errors
///
/// When the Instance cannot be reached, or refuses.
pub fn list(client: &Client) -> Result<Devices, ClientError> {
    client.device_list()
}

/// Allows a new Device called `name`, returning its Device Token, which is
/// shown this once.
///
/// # Errors
///
/// When the name is empty or taken, or what the Instance said.
pub fn add(client: &Client, name: &str) -> Result<DeviceToken, String> {
    let name = name.trim();
    if name.is_empty() {
        return Err("Give the Device a name, such as the computer's".into());
    }
    client.add_device(name).map_err(|e| e.to_string())
}

/// Shuts out the Device called `name` at once; every other Device keeps
/// its access.
///
/// # Errors
///
/// What the Instance said.
pub fn revoke(client: &Client, name: &str) -> Result<(), ClientError> {
    client.revoke_device(name)
}
