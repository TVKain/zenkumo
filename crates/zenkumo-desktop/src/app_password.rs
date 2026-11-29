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
    named_for(&this_computers_name())
}

/// The App Password's name for `computer`, shortened to the 64 characters
/// the Instance takes: a long host name, like a CI runner's, is cut.
fn named_for(computer: &str) -> String {
    const SUFFIX: &str = " file manager";
    let room = 64 - SUFFIX.chars().count();
    let computer: String = computer.chars().take(room).collect();
    format!("{}{SUFFIX}", computer.trim_end())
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

#[cfg(test)]
mod tests {
    use super::named_for;

    #[test]
    fn the_name_says_which_computer_and_fits_the_instances_64_characters() {
        assert_eq!(named_for("Khanh-Laptop"), "Khanh-Laptop file manager");
        let long = named_for(&"ü".repeat(100));
        assert_eq!(long.chars().count(), 64);
        assert!(long.ends_with(" file manager"));
    }
}
