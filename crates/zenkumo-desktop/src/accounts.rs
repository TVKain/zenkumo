//! The Storage Accounts screen's work: list, add, edit and remove them on
//! the Instance.

use std::path::PathBuf;

use zenkumo_core::{BotToken, Login, parse_size};
use zenkumo_instance::admin::{Account, Admin, CapEdit, Done};
use zenkumo_instance::{Client, ClientError};

/// The Providers a Storage Account can be added on from the app.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Provider {
    #[default]
    LocalDir,
    Discord,
}

impl Provider {
    pub const ALL: [Provider; 2] = [Provider::LocalDir, Provider::Discord];

    #[must_use]
    pub fn title(self) -> &'static str {
        match self {
            Provider::LocalDir => "Folder",
            Provider::Discord => "Discord",
        }
    }

    /// The Provider an account the Instance lists is on, if the app can
    /// edit its login.
    #[must_use]
    pub fn of(account: &Account) -> Option<Provider> {
        match account.provider.as_str() {
            "local-dir" => Some(Provider::LocalDir),
            "discord" => Some(Provider::Discord),
            _ => None,
        }
    }
}

/// A field of the Add or Edit form.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Field {
    Name,
    Folder,
    BotToken,
    Channel,
    Cap,
    Reserve,
}

/// Why the form was not done: next to `field`, or for the whole form when
/// the Instance refused it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FormError {
    pub field: Option<Field>,
    pub message: String,
}

impl FormError {
    fn on(field: Field, message: impl Into<String>) -> FormError {
        FormError {
            field: Some(field),
            message: message.into(),
        }
    }
}

impl From<ClientError> for FormError {
    fn from(e: ClientError) -> FormError {
        FormError {
            field: None,
            message: e.to_string(),
        }
    }
}

/// What the Add or Edit form holds, as typed.
#[derive(Debug, Clone, Default)]
pub struct AccountForm {
    pub provider: Provider,
    pub name: String,
    /// A folder on the Instance's machine.
    pub folder: String,
    pub bot_token: String,
    pub channel: String,
    /// Empty for no Capacity Cap.
    pub cap: String,
    /// Empty for none.
    pub reserve: String,
}

impl AccountForm {
    /// The form to edit `account` with: its name, Capacity Cap and Reserve,
    /// and an empty login, which keeps the one it has.
    #[must_use]
    pub fn editing(account: &Account) -> AccountForm {
        AccountForm {
            provider: Provider::of(account).unwrap_or_default(),
            name: account.name.clone(),
            cap: account.capacity_cap.map_or_default(exact_size),
            reserve: match account.reserve {
                0 => String::new(),
                r => exact_size(r),
            },
            ..AccountForm::default()
        }
    }

    fn name(&self) -> Result<String, FormError> {
        let name = self.name.trim();
        if name.is_empty() {
            return Err(FormError::on(
                Field::Name,
                "Give the Storage Account a name",
            ));
        }
        Ok(name.to_owned())
    }

    fn cap(&self) -> Result<Option<u64>, FormError> {
        size_or_empty(&self.cap, Field::Cap)
    }

    fn reserve(&self) -> Result<u64, FormError> {
        Ok(size_or_empty(&self.reserve, Field::Reserve)?.unwrap_or(0))
    }

    /// The login the form gives; `None` if every login field is empty.
    fn login(&self) -> Result<Option<Login>, FormError> {
        match self.provider {
            Provider::LocalDir => {
                let folder = self.folder.trim();
                Ok((!folder.is_empty()).then(|| Login::LocalDir {
                    path: PathBuf::from(folder),
                }))
            }
            Provider::Discord => {
                let (token, channel) = (self.bot_token.trim(), self.channel.trim());
                match (token.is_empty(), channel.is_empty()) {
                    (true, true) => Ok(None),
                    (true, false) => Err(FormError::on(
                        Field::BotToken,
                        "Give the bot's token, from the Discord Developer Portal",
                    )),
                    (false, true) => Err(FormError::on(
                        Field::Channel,
                        "Give the ID of the channel the bot posts in",
                    )),
                    (false, false) if !channel.bytes().all(|b| b.is_ascii_digit()) => {
                        Err(FormError::on(
                            Field::Channel,
                            "A channel ID is a number; copy it with Developer Mode on",
                        ))
                    }
                    (false, false) => Ok(Some(Login::discord(
                        BotToken(token.to_owned()),
                        channel.to_owned(),
                    ))),
                }
            }
        }
    }
}

fn size_or_empty(text: &str, field: Field) -> Result<Option<u64>, FormError> {
    if text.trim().is_empty() {
        return Ok(None);
    }
    parse_size(text)
        .map(Some)
        .map_err(|e| FormError::on(field, e))
}

/// `bytes` in the largest decimal unit that holds it exactly, so that
/// reading it back gives the same number: `2 GB`, `1500 kB`, `1234567`.
#[must_use]
pub fn exact_size(bytes: u64) -> String {
    for (unit, scale) in [
        ("TB", 1000u64.pow(4)),
        ("GB", 1000u64.pow(3)),
        ("MB", 1000u64.pow(2)),
        ("kB", 1000),
    ] {
        if bytes >= scale && bytes.is_multiple_of(scale) {
            return format!("{} {unit}", bytes / scale);
        }
    }
    bytes.to_string()
}

/// The drive's Storage Accounts.
///
/// # Errors
///
/// When the Instance cannot be reached, or refuses.
pub fn list(client: &Client) -> Result<Vec<Account>, ClientError> {
    match client.admin(&Admin::Accounts)? {
        Done::Accounts { accounts } => Ok(accounts),
        _ => Ok(Vec::new()),
    }
}

/// Adds the Storage Account the form describes.
///
/// # Errors
///
/// What is missing or wrong, next to its field, or what the Instance
/// refused.
pub fn add(client: &Client, form: &AccountForm) -> Result<(), FormError> {
    let name = form.name()?;
    let Some(login) = form.login()? else {
        return Err(match form.provider {
            Provider::LocalDir => FormError::on(
                Field::Folder,
                "Give the folder, on the Instance's machine, to keep Replicas in",
            ),
            Provider::Discord => FormError::on(
                Field::BotToken,
                "Give the bot's token, from the Discord Developer Portal",
            ),
        });
    };
    let admin = Admin::AddAccount {
        name,
        cap: form.cap()?,
        reserve: form.reserve()?,
        login,
        take_over: false,
    };
    client.admin(&admin)?;
    Ok(())
}

/// Changes Storage Account `current` to what the form says. An empty login
/// keeps the one it has; an empty Capacity Cap removes it.
///
/// # Errors
///
/// What is wrong, next to its field, or what the Instance refused.
pub fn edit(client: &Client, current: &str, form: &AccountForm) -> Result<(), FormError> {
    let name = form.name()?;
    let admin = Admin::EditAccount {
        new_name: (name != current).then_some(name),
        login: form.login()?,
        cap: form.cap()?.map_or(CapEdit::Remove, CapEdit::Set),
        reserve: Some(form.reserve()?),
        name: current.to_owned(),
    };
    client.admin(&admin)?;
    Ok(())
}

/// Drains Storage Account `name`, then removes it.
///
/// # Errors
///
/// What the Instance said: there may be no Room to Drain to.
pub fn remove(client: &Client, name: &str) -> Result<(), ClientError> {
    client.admin(&Admin::RemoveAccount {
        name: name.to_owned(),
        force: false,
    })?;
    Ok(())
}

/// Removes Storage Account `name` without Draining it, if `typed` is its
/// name.
///
/// # Errors
///
/// When `typed` is not the name, or what the Instance said.
pub fn force_remove(client: &Client, name: &str, typed: &str) -> Result<(), String> {
    confirmed(name, typed)?;
    client
        .admin(&Admin::RemoveAccount {
            name: name.to_owned(),
            force: true,
        })
        .map_err(|e| e.to_string())?;
    Ok(())
}

/// Declares Storage Account `name` Lost, if `typed` is its name; the
/// number of files left Under-replicated.
///
/// # Errors
///
/// When `typed` is not the name, or what the Instance said.
pub fn mark_lost(client: &Client, name: &str, typed: &str) -> Result<u64, String> {
    confirmed(name, typed)?;
    match client
        .admin(&Admin::MarkLost {
            name: name.to_owned(),
        })
        .map_err(|e| e.to_string())?
    {
        Done::MarkedLost {
            under_replicated_files,
            ..
        } => Ok(under_replicated_files),
        _ => Ok(0),
    }
}

/// Whether `typed` is `name`, which confirms a step that can lose
/// Replicas.
#[must_use]
pub fn names_match(name: &str, typed: &str) -> bool {
    typed.trim() == name
}

fn confirmed(name: &str, typed: &str) -> Result<(), String> {
    if names_match(name, typed) {
        Ok(())
    } else {
        Err(format!("To confirm, type {name}"))
    }
}
