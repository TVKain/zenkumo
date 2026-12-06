//! The Storage Accounts screen's work: list, add, edit and remove them on
//! the Instance.

use zenkumo_core::{BotToken, DISCORD_CHANNELS, DISCORD_MAX_CHANNELS, Login, parse_size};
use zenkumo_instance::admin::{Account, Admin, CapEdit, Done};
use zenkumo_instance::{Client, ClientError, RefusalKind};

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
    BotToken,
    Server,
    Channel,
    /// How many channels a Discord account spreads its Chunks over.
    Channels,
    Cap,
}

/// Why the form was not done: next to `field`, or for the whole form when
/// the Instance refused it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FormError {
    pub field: Option<Field>,
    pub message: String,
    /// Another Zenkumo Instance owns the account: the form offers to take
    /// it over (#258).
    pub owned_elsewhere: Option<OwnedElsewhere>,
}

/// A Storage Account another Zenkumo Instance owns.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OwnedElsewhere {
    /// It holds another drive's Catalog Snapshot: that drive's files stay
    /// behind, and the account can no longer restore it.
    pub holds_another_drive: bool,
}

/// Whether a Storage Account another Zenkumo Instance owns is taken over,
/// and what becomes of what that Instance left on it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TakeOver {
    /// Not taken over: the Instance refuses, and says another owns it.
    No,
    /// Taken over; what the other Instance left stays where it is.
    KeepItsFiles,
    /// Taken over, then Purged: what the other Instance left is deleted, in
    /// the background, as upkeep (#265).
    Purge,
}

impl OwnedElsewhere {
    /// What a Purge deletes, to confirm it.
    #[must_use]
    pub fn purge_consequences(self) -> String {
        let mut said = "A Purge also deletes everything that Instance stored on this account, in the background. Files Zenkumo did not write are left alone.".to_owned();
        if self.holds_another_drive {
            said.push_str(" That drive can then never be restored from this account.");
        }
        said
    }

    /// What taking it over means, to confirm it.
    #[must_use]
    pub fn consequences(self) -> String {
        let mut said = "That Instance can never write to this account again, and no longer looks after the files it keeps there.".to_owned();
        if self.holds_another_drive {
            said.push_str(" This account holds another drive's files. Taking it over won't bring them here, and the account can then no longer restore that drive.");
        }
        said
    }
}

impl FormError {
    fn on(field: Field, message: impl Into<String>) -> FormError {
        FormError {
            field: Some(field),
            message: message.into(),
            owned_elsewhere: None,
        }
    }
}

impl From<ClientError> for FormError {
    fn from(e: ClientError) -> FormError {
        match e {
            ClientError::RefusedFor {
                kind:
                    RefusalKind::OwnedByAnotherInstance {
                        holds_another_drive,
                    },
                ..
            } => FormError {
                field: None,
                message: "Another Zenkumo Instance uses this account. Take it over to use it here instead.".to_owned(),
                owned_elsewhere: Some(OwnedElsewhere {
                    holds_another_drive,
                }),
            },
            e => FormError {
                field: None,
                message: e.to_string(),
                owned_elsewhere: None,
            },
        }
    }
}

/// What the Add or Edit form holds, as typed.
#[derive(Debug, Clone, Default)]
pub struct AccountForm {
    pub provider: Provider,
    pub name: String,
    pub bot_token: String,
    /// The server the bot makes the account's channels in.
    pub server: String,
    /// One channel made by hand, instead of a server.
    pub channel: String,
    /// How many channels the bot makes, or the account has: empty for the
    /// usual number when adding, or to keep them when editing.
    pub channels: String,
    /// Empty for no Capacity Cap.
    pub cap: String,
}

impl AccountForm {
    /// The form to edit `account` with: its name and Capacity Cap, and an
    /// empty login, which keeps the one it has.
    #[must_use]
    pub fn editing(account: &Account) -> AccountForm {
        AccountForm {
            provider: Provider::of(account).unwrap_or_default(),
            name: account.name.clone(),
            cap: account.capacity_cap.map_or_default(exact_size),
            channels: account.channels.map_or_default(|n| n.to_string()),
            ..AccountForm::default()
        }
    }

    /// The Add or Edit form's fields, in order.
    pub const FIELDS: [Field; 6] = [
        Field::Name,
        Field::BotToken,
        Field::Server,
        Field::Channel,
        Field::Channels,
        Field::Cap,
    ];

    /// What is wrong with `field` as typed, before asking the Instance
    /// (#247).
    #[must_use]
    pub fn check(&self, field: Field) -> Option<String> {
        let wrong = match field {
            Field::Name => self.name().err(),
            Field::Cap => self.cap().err(),
            Field::Channels => self.channels().err(),
            Field::BotToken | Field::Server | Field::Channel => self.login().err(),
        };
        wrong.filter(|e| e.field == Some(field)).map(|e| e.message)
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

    /// The channels asked for; `None` if left empty, or not Discord.
    fn channels(&self) -> Result<Option<u32>, FormError> {
        let text = self.channels.trim();
        if self.provider != Provider::Discord || text.is_empty() {
            return Ok(None);
        }
        match text.parse::<u32>() {
            Ok(n) if (1..=DISCORD_MAX_CHANNELS).contains(&n) => Ok(Some(n)),
            _ => Err(FormError::on(
                Field::Channels,
                format!(
                    "1 to {DISCORD_MAX_CHANNELS}: a Discord server holds at most {DISCORD_MAX_CHANNELS} channels"
                ),
            )),
        }
    }

    /// The login the form gives; `None` if every login field is empty,
    /// and always for a folder, which the Instance chooses.
    fn login(&self) -> Result<Option<Login>, FormError> {
        match self.provider {
            Provider::LocalDir => Ok(None),
            Provider::Discord => self.discord_login(),
        }
    }

    fn discord_login(&self) -> Result<Option<Login>, FormError> {
        let token = self.bot_token.trim();
        let (server, channel) = (self.server.trim(), self.channel.trim());
        let is_id = |id: &str| id.bytes().all(|b| b.is_ascii_digit());
        if token.is_empty() {
            if server.is_empty() && channel.is_empty() {
                return Ok(None);
            }
            return Err(FormError::on(
                Field::BotToken,
                "Give the bot's token, from the Discord Developer Portal",
            ));
        }
        let token = BotToken(token.to_owned());
        match (server.is_empty(), channel.is_empty()) {
            (true, true) => Err(FormError::on(
                Field::Server,
                "Give the ID of the server the bot makes its channels in",
            )),
            (false, false) => Err(FormError::on(
                Field::Channel,
                "Give a server or a channel, not both",
            )),
            (false, true) if !is_id(server) => Err(FormError::on(
                Field::Server,
                "A server ID is a number; copy it with Developer Mode on",
            )),
            (true, false) if !is_id(channel) => Err(FormError::on(
                Field::Channel,
                "A channel ID is a number; copy it with Developer Mode on",
            )),
            (false, true) => Ok(Some(Login::discord_server(
                token,
                server.to_owned(),
                self.channels()?.unwrap_or(DISCORD_CHANNELS),
            ))),
            (true, false) => Ok(Some(Login::discord(token, channel.to_owned()))),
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

/// Adds the Storage Account the form describes. A folder account is kept
/// where the Instance chooses, on its own disk. One another Zenkumo
/// Instance owns is taken over only as `take_over` says.
///
/// # Errors
///
/// What is missing or wrong, next to its field, or what the Instance
/// refused.
pub fn add(client: &Client, form: &AccountForm, take_over: TakeOver) -> Result<(), FormError> {
    let name = form.name()?;
    let login = form.login()?;
    if login.is_none() && form.provider == Provider::Discord {
        return Err(FormError::on(
            Field::BotToken,
            "Give the bot's token, from the Discord Developer Portal",
        ));
    }
    let admin = Admin::AddAccount {
        name,
        cap: form.cap()?,
        // The Instance's own: on a disk, some of it kept free.
        reserve: 0,
        login,
        take_over: take_over != TakeOver::No,
        purge: take_over == TakeOver::Purge,
    };
    client.admin(&admin)?;
    Ok(())
}

/// Changes Storage Account `current` to what the form says. An empty login
/// keeps the one it has; an empty Capacity Cap removes it. The Reserve is
/// kept. Returns whether its channels were set: with fewer, Chunks are to
/// be moved off the rest, with [`move_chunks`].
///
/// # Errors
///
/// What is wrong, next to its field, or what the Instance refused.
pub fn edit(client: &Client, current: &str, form: &AccountForm) -> Result<bool, FormError> {
    let name = form.name()?;
    let channels = form.channels()?;
    let admin = Admin::EditAccount {
        new_name: (name != current).then(|| name.clone()),
        login: form.login()?,
        cap: form.cap()?.map_or(CapEdit::Remove, CapEdit::Set),
        reserve: None,
        name: current.to_owned(),
    };
    client.admin(&admin)?;
    let Some(channels) = channels else {
        return Ok(false);
    };
    client
        .admin(&Admin::SetChannels { name, channels })
        .map_err(|e| FormError {
            field: Some(Field::Channels),
            ..FormError::from(e)
        })?;
    Ok(true)
}

/// Moves the Chunks off the channels Discord accounts stop using, then
/// deletes those channels. The Instance answers once it is done; it goes
/// on there if the app is closed meanwhile.
///
/// # Errors
///
/// When the Instance cannot be reached, or the Move failed.
pub fn move_chunks(client: &Client) -> Result<(), ClientError> {
    client.admin(&Admin::Move).map(|_| ())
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
