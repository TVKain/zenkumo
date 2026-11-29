//! The App Password this computer's file manager mounts the Virtual Drive
//! with (#210): WebDAV takes the User's name with an App Password, never
//! the Sign-in secret.

use zenkumo_instance::{Client, ClientError};

use crate::remember::KeptAppPassword;
use crate::sign_in::this_computers_name;

/// Who the file manager signs in as, and with which App Password.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileManagerLogin {
    /// The signed-in User's name.
    pub user: String,
    pub app_password: KeptAppPassword,
    /// Whether the App Password was made just now, and so is to be kept.
    pub made: bool,
}

/// What this computer's App Password is called on the Instance.
#[must_use]
pub fn name() -> String {
    format!("{} file manager", this_computers_name())
}

/// The kept App Password if the Instance still has it; otherwise a new
/// one, made for the signed-in User.
///
/// # Errors
///
/// When the Instance cannot be reached, or refuses.
pub fn for_the_file_manager(
    client: &Client,
    kept: Option<KeptAppPassword>,
) -> Result<FileManagerLogin, ClientError> {
    let user = client.sign_ins()?.user;
    if let Some(kept) = kept
        && client.app_passwords()?.iter().any(|a| a.id == kept.id)
    {
        return Ok(FileManagerLogin {
            user,
            app_password: kept,
            made: false,
        });
    }
    let made = client.make_app_password(&name())?;
    Ok(FileManagerLogin {
        user,
        app_password: KeptAppPassword {
            id: made.id,
            secret: made.secret.expose().to_owned(),
        },
        made: true,
    })
}

/// Revokes the kept App Password, when signing out.
///
/// # Errors
///
/// When the Instance cannot be reached, or refuses.
pub fn revoke(client: &Client, kept: &KeptAppPassword) -> Result<(), ClientError> {
    client.revoke_app_password(&kept.id)
}
