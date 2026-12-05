//! Users, their Sign-ins and their App Passwords (ADR 0013): who may reach
//! the Instance, from which machines, and which file managers reach the
//! files.

use std::fmt;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use blake2::{Blake2s256, Digest};
use unicode_normalization::UnicodeNormalization;

use super::{CATALOG_FILE, Drive};
use crate::catalog::{AppPasswordRecord, Catalog, PasswordRecord, SignInRecord, UserRecord};
use crate::crypto::{KdfParams, hash_password, random_bytes};
use crate::error::{Error, Result};

/// The most characters a User's or a machine's name may have.
const MAX_NAME_CHARS: usize = 64;

/// Leaves a Sign-in's "last used" alone for this long after it was set, so
/// a busy machine doesn't write to the Catalog on every request.
const TOUCH_EVERY_SECS: i64 = 60;

/// What a User may do on their Instance.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Role {
    /// The first User, above every Admin.
    Owner,
    Admin,
}

/// Something a User asks of the Instance that their Role must allow.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Act {
    /// Unlocking the drive, which also needs the Passphrase.
    Unlock,
    /// Running an admin command: Storage Accounts, upkeep, restores.
    Administer,
    SeeUsers,
    AddUser,
    RemoveUser,
    /// Setting another User's Password without the old one.
    ResetPassword,
    /// Signing out a User's Sign-ins, or revoking their App Passwords.
    SignOut,
    /// Seeing a User's Sign-ins and App Passwords.
    SeeSignIns,
    /// Making another User the Owner.
    HandOver,
}

/// The User an [`Act`] is done to.
struct Target<'a> {
    role: Role,
    /// Whether it is the asking User themselves.
    themselves: bool,
    name: &'a str,
}

/// Whether a User of Role `by` may do `act`, to `target` if it is done to a
/// User. Every Role is checked here and nowhere else, so a new Role adds
/// its rules here.
fn allowed(by: Role, act: Act, target: Option<&Target<'_>>) -> Result<()> {
    let refuse = |why: String| Err(Error::NotAllowed(why));
    if let Some(target) = target {
        if target.themselves && matches!(act, Act::SeeSignIns | Act::SignOut) {
            return Ok(());
        }
        if target.role == Role::Owner {
            match act {
                Act::RemoveUser => {
                    return refuse(format!(
                        "{} is the Owner, who can't be removed; the Owner hands ownership to another User first",
                        target.name
                    ));
                }
                Act::ResetPassword | Act::SignOut if by != Role::Owner => {
                    return refuse(format!(
                        "{} is the Owner: an Admin can't reset the Owner's Password or sign the Owner out",
                        target.name
                    ));
                }
                _ => {}
            }
        }
        if act == Act::HandOver && target.themselves {
            return refuse("you are the Owner already".into());
        }
    }
    if by == Role::Admin && act == Act::HandOver {
        return refuse("only the Owner hands ownership over".into());
    }
    Ok(())
}

impl SignedIn {
    /// Whether this User's Role allows `act`, which isn't done to a User.
    ///
    /// # Errors
    ///
    /// [`Error::NotAllowed`] when it doesn't.
    pub fn may(&self, act: Act) -> Result<()> {
        allowed(self.role, act, None)
    }
}

/// A User of the Instance, as Admins see them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct User {
    pub name: String,
    pub role: Role,
}

impl Role {
    fn stored(self) -> &'static str {
        match self {
            Role::Owner => "owner",
            Role::Admin => "admin",
        }
    }

    fn from_stored(stored: &str) -> Result<Role> {
        match stored {
            "owner" => Ok(Role::Owner),
            "admin" => Ok(Role::Admin),
            other => Err(Error::CorruptCatalog(format!("unknown Role {other}"))),
        }
    }
}

/// The secret one Sign-in presents to the Instance. Only its hash is
/// stored, so it is seen once, when the User signs in.
#[derive(Clone, PartialEq, Eq)]
pub struct SignInSecret(String);

impl SignInSecret {
    /// A Sign-in's secret as the machine presents it.
    #[must_use]
    pub fn new(secret: impl Into<String>) -> Self {
        SignInSecret(secret.into())
    }

    fn generate() -> Self {
        SignInSecret(hex::encode(random_bytes::<32>()))
    }

    /// The secret itself, to keep on the machine or send to the Instance.
    #[must_use]
    pub fn expose(&self) -> &str {
        &self.0
    }

    fn hash(&self) -> [u8; 32] {
        Blake2s256::digest(self.0.as_bytes()).into()
    }
}

impl fmt::Debug for SignInSecret {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("SignInSecret(..)")
    }
}

/// Who presented a Sign-in's secret.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SignedIn {
    /// The User's name, as they chose it.
    pub user: String,
    pub role: Role,
    /// Which of their Sign-ins it was.
    pub sign_in: String,
}

/// One machine a User is signed in on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SignIn {
    pub id: String,
    /// What the machine was called when it signed in.
    pub machine: String,
    /// Seconds since the Unix epoch.
    pub created_at: i64,
    pub last_used: i64,
}

impl From<SignInRecord> for SignIn {
    fn from(r: SignInRecord) -> SignIn {
        SignIn {
            id: r.id,
            machine: r.machine,
            created_at: r.created_at,
            last_used: r.last_used,
        }
    }
}

/// The secret a file manager presents, with its User's name, over WebDAV.
/// Only its hash is stored, so it is seen once, when it is made.
#[derive(Clone, PartialEq, Eq)]
pub struct AppPasswordSecret(String);

impl AppPasswordSecret {
    /// An App Password as a file manager presents it.
    #[must_use]
    pub fn new(secret: impl Into<String>) -> Self {
        AppPasswordSecret(secret.into())
    }

    fn generate() -> Self {
        AppPasswordSecret(hex::encode(random_bytes::<32>()))
    }

    /// The secret itself, to give the file manager.
    #[must_use]
    pub fn expose(&self) -> &str {
        &self.0
    }

    /// A fast hash: the secret is random, so it needs no Argon2, and a
    /// WebDAV session checks it on each of its many requests.
    fn hash(&self) -> [u8; 32] {
        Blake2s256::digest(self.0.as_bytes()).into()
    }
}

impl fmt::Debug for AppPasswordSecret {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("AppPasswordSecret(..)")
    }
}

/// An App Password just made: its secret is shown this once.
#[derive(Debug)]
pub struct NewAppPassword {
    pub id: String,
    pub secret: AppPasswordSecret,
}

/// One of a User's App Passwords.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AppPassword {
    pub id: String,
    /// What the User called it, such as "Finder on the laptop".
    pub name: String,
    /// Seconds since the Unix epoch.
    pub created_at: i64,
    pub last_used: i64,
}

impl From<AppPasswordRecord> for AppPassword {
    fn from(r: AppPasswordRecord) -> AppPassword {
        AppPassword {
            id: r.id,
            name: r.name,
            created_at: r.created_at,
            last_used: r.last_used,
        }
    }
}

/// Whose App Password a file manager presented.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AppPasswordUser {
    /// The User's name, as they chose it.
    pub user: String,
    /// Which of their App Passwords it was.
    pub app_password: String,
}

fn now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| i64::try_from(d.as_secs()).unwrap_or(i64::MAX))
}

/// A name as kept: NFC (ADR 0010), trimmed, and checked.
fn checked_name(given: &str, what: &str) -> Result<String> {
    let name: String = given.trim().nfc().collect();
    if name.is_empty() {
        return Err(Error::InvalidName(format!("{what} needs a name")));
    }
    if name.chars().count() > MAX_NAME_CHARS {
        return Err(Error::InvalidName(format!(
            "{what}'s name can have at most {MAX_NAME_CHARS} characters"
        )));
    }
    if name.chars().any(char::is_control) {
        return Err(Error::InvalidName(format!(
            "{what}'s name can't have control characters"
        )));
    }
    Ok(name)
}

/// A User's name as compared, so names differing only in case clash.
fn key(given: &str) -> String {
    given.trim().nfc().collect::<String>().to_lowercase()
}

fn new_password(password: &str, kdf: KdfParams) -> Result<PasswordRecord> {
    if let Some(weakness) = crate::secret::weakness(password) {
        return Err(Error::WeakPassword(weakness));
    }
    let salt = random_bytes::<16>().to_vec();
    Ok(PasswordRecord {
        hash: hash_password(password, &salt, kdf)?.to_vec(),
        salt,
        kdf,
    })
}

/// Whether `password` is the one `record` was made from. Compares every
/// byte, so how long it takes says nothing about how much was right.
fn password_matches(password: &str, record: &PasswordRecord) -> Result<bool> {
    let hash = hash_password(password, &record.salt, record.kdf)?;
    Ok(hash.len() == record.hash.len()
        && hash
            .iter()
            .zip(&record.hash)
            .fold(0u8, |diff, (a, b)| diff | (a ^ b))
            == 0)
}

/// The Users of one Catalog. `kdf` is how hard new Passwords are hashed:
/// as hard as the drive's Passphrase.
struct Users<'a> {
    catalog: &'a Catalog,
    kdf: KdfParams,
}

impl Users<'_> {
    fn new(catalog: &Catalog) -> Result<Users<'_>> {
        Ok(Users {
            kdf: catalog.locked_master_key()?.kdf,
            catalog,
        })
    }

    fn make_owner(&self, user: &str, password: &str, machine: &str) -> Result<SignInSecret> {
        let name = checked_name(user, "a User")?;
        // Checked before anything is stored, so a bad machine name can't
        // leave an Owner who never signed in.
        checked_name(machine, "this machine")?;
        let password = new_password(password, self.kdf)?;
        if self.catalog.has_users()? {
            return Err(Error::AlreadySetUp);
        }
        let record = UserRecord {
            key: key(&name),
            name,
            role: Role::Owner.stored().to_owned(),
            password,
        };
        self.catalog.add_user(&record)?;
        self.add_sign_in(&record.key, machine)
    }

    fn add_sign_in(&self, user_key: &str, machine: &str) -> Result<SignInSecret> {
        let machine = checked_name(machine, "this machine")?;
        let secret = SignInSecret::generate();
        let at = now();
        self.catalog.add_sign_in(
            &SignInRecord {
                id: hex::encode(random_bytes::<6>()),
                machine,
                created_at: at,
                last_used: at,
            },
            user_key,
            &secret.hash(),
        )?;
        Ok(secret)
    }

    /// The User named `user`, if `password` is theirs. An unknown name
    /// takes as long as a wrong Password, and is refused the same way.
    fn check(&self, user: &str, password: &str) -> Result<UserRecord> {
        match self.catalog.user(&key(user))? {
            Some(found) if password_matches(password, &found.password)? => Ok(found),
            Some(_) => Err(Error::WrongPassword),
            None => {
                let _ = hash_password(password, &[0; 16], self.kdf)?;
                Err(Error::WrongPassword)
            }
        }
    }

    fn sign_in(&self, user: &str, password: &str, machine: &str) -> Result<SignInSecret> {
        let found = self.check(user, password)?;
        self.add_sign_in(&found.key, machine)
    }

    fn signed_in(&self, secret: &SignInSecret) -> Result<Option<SignedIn>> {
        let Some((user_key, sign_in)) = self.catalog.sign_in_by_secret_hash(&secret.hash())? else {
            return Ok(None);
        };
        let user = self
            .catalog
            .user(&user_key)?
            .ok_or_else(|| Error::CorruptCatalog(format!("a Sign-in of no User {user_key}")))?;
        let at = now();
        if at - sign_in.last_used >= TOUCH_EVERY_SECS {
            self.catalog.touch_sign_in(&sign_in.id, at)?;
        }
        Ok(Some(SignedIn {
            user: user.name,
            role: Role::from_stored(&user.role)?,
            sign_in: sign_in.id,
        }))
    }

    fn known(&self, user: &str) -> Result<UserRecord> {
        self.catalog
            .user(&key(user))?
            .ok_or_else(|| Error::UnknownUser(user.trim().to_owned()))
    }

    /// Whether `by` may do `act`, to `user` if it is done to a User, with
    /// both their Roles as they are now: not as when `by` signed in.
    fn check_act(&self, by: &SignedIn, act: Act, user: Option<&str>) -> Result<Option<UserRecord>> {
        let asking = self.known(&by.user)?;
        let role = Role::from_stored(&asking.role)?;
        let Some(user) = user else {
            allowed(role, act, None)?;
            return Ok(None);
        };
        let target = self.known(user)?;
        allowed(
            role,
            act,
            Some(&Target {
                role: Role::from_stored(&target.role)?,
                themselves: target.key == asking.key,
                name: &target.name,
            }),
        )?;
        Ok(Some(target))
    }

    /// `check_act` for an act done to `user`, giving their record.
    fn check_on(&self, by: &SignedIn, act: Act, user: &str) -> Result<UserRecord> {
        Ok(self
            .check_act(by, act, Some(user))?
            .expect("a target was given"))
    }

    fn users(&self, by: &SignedIn) -> Result<Vec<User>> {
        self.check_act(by, Act::SeeUsers, None)?;
        self.catalog
            .users()?
            .into_iter()
            .map(|(name, role)| {
                Ok(User {
                    name,
                    role: Role::from_stored(&role)?,
                })
            })
            .collect()
    }

    fn add_user(&self, by: &SignedIn, user: &str, password: &str) -> Result<()> {
        self.check_act(by, Act::AddUser, None)?;
        let name = checked_name(user, "a User")?;
        let password = new_password(password, self.kdf)?;
        self.catalog.add_user(&UserRecord {
            key: key(&name),
            name,
            role: Role::Admin.stored().to_owned(),
            password,
        })
    }

    fn remove_user(&self, by: &SignedIn, user: &str) -> Result<()> {
        let user = self.check_on(by, Act::RemoveUser, user)?;
        self.catalog.remove_user(&user.key)
    }

    fn reset_password_of(&self, by: &SignedIn, user: &str, new: &str) -> Result<()> {
        let user = self.check_on(by, Act::ResetPassword, user)?;
        self.reset_password(&user.name, new)
    }

    fn hand_over(&self, by: &SignedIn, to: &str) -> Result<()> {
        let to = self.check_on(by, Act::HandOver, to)?;
        self.catalog.hand_over(&key(&by.user), &to.key)
    }

    fn sign_ins(&self, by: &SignedIn, user: &str) -> Result<Vec<SignIn>> {
        let user = self.check_on(by, Act::SeeSignIns, user)?;
        Ok(self
            .catalog
            .sign_ins(&user.key)?
            .into_iter()
            .map(SignIn::from)
            .collect())
    }

    fn sign_out(&self, by: &SignedIn, user: &str, sign_in: &str) -> Result<()> {
        let user = self.check_on(by, Act::SignOut, user)?;
        if self
            .catalog
            .remove_sign_ins(&user.key, Some(sign_in), None)?
            == 0
        {
            return Err(Error::UnknownSignIn(sign_in.to_owned()));
        }
        Ok(())
    }

    fn sign_out_everywhere(&self, by: &SignedIn, user: &str) -> Result<()> {
        let user = self.check_on(by, Act::SignOut, user)?;
        self.catalog.remove_sign_ins(&user.key, None, None)?;
        Ok(())
    }

    fn change_password(&self, secret: &SignInSecret, current: &str, new: &str) -> Result<()> {
        let who = self.signed_in(secret)?.ok_or(Error::WrongPassword)?;
        let user = self.check(&who.user, current)?;
        let password = new_password(new, self.kdf)?;
        self.catalog.set_password(&user.key, &password)?;
        self.catalog
            .remove_sign_ins(&user.key, None, Some(&who.sign_in))?;
        Ok(())
    }

    fn make_app_password(&self, user: &str, name: &str) -> Result<NewAppPassword> {
        let name = checked_name(name, "an App Password")?;
        let user = self.known(user)?;
        let secret = AppPasswordSecret::generate();
        let at = now();
        let id = hex::encode(random_bytes::<6>());
        self.catalog.add_app_password(
            &AppPasswordRecord {
                id: id.clone(),
                name,
                created_at: at,
                last_used: at,
            },
            &user.key,
            &secret.hash(),
        )?;
        Ok(NewAppPassword { id, secret })
    }

    fn app_passwords(&self, by: &SignedIn, user: &str) -> Result<Vec<AppPassword>> {
        let user = self.check_on(by, Act::SeeSignIns, user)?;
        Ok(self
            .catalog
            .app_passwords(&user.key)?
            .into_iter()
            .map(AppPassword::from)
            .collect())
    }

    fn revoke_app_password(&self, by: &SignedIn, user: &str, id: &str) -> Result<()> {
        let user = self.check_on(by, Act::SignOut, user)?;
        if !self.catalog.remove_app_password(&user.key, id)? {
            return Err(Error::UnknownAppPassword(id.to_owned()));
        }
        Ok(())
    }

    fn app_password_user(
        &self,
        user: &str,
        secret: &AppPasswordSecret,
    ) -> Result<Option<AppPasswordUser>> {
        let Some((user_key, app_password)) =
            self.catalog.app_password_by_secret_hash(&secret.hash())?
        else {
            return Ok(None);
        };
        if user_key != key(user) {
            return Ok(None);
        }
        let found = self.known(user)?;
        let at = now();
        if at - app_password.last_used >= TOUCH_EVERY_SECS {
            self.catalog.touch_app_password(&app_password.id, at)?;
        }
        Ok(Some(AppPasswordUser {
            user: found.name,
            app_password: app_password.id,
        }))
    }

    fn reset_password(&self, user: &str, new: &str) -> Result<()> {
        let user = self.known(user)?;
        let password = new_password(new, self.kdf)?;
        self.catalog.set_password(&user.key, &password)?;
        self.catalog.remove_sign_ins(&user.key, None, None)?;
        Ok(())
    }
}

/// The same User methods on a locked and an unlocked drive: signing in
/// comes before unlocking. `$changed` records a change for the next
/// Catalog Snapshot.
macro_rules! user_methods {
    ($changed:ident) => {
        /// Whether anyone can sign in yet. A new Instance has no Users
        /// until its Owner is made with the Setup Code.
        pub fn has_users(&self) -> Result<bool> {
            self.catalog.has_users()
        }

        /// Makes a new Instance's Owner, signed in on `machine`. Refused
        /// once the Instance has any User.
        pub fn make_owner(
            &mut self,
            user: &str,
            password: &str,
            machine: &str,
        ) -> Result<SignInSecret> {
            let secret = Users::new(&self.catalog)?.make_owner(user, password, machine)?;
            self.$changed();
            Ok(secret)
        }

        /// Signs `user` in on `machine`, giving it a Sign-in of its own.
        /// The name is matched ignoring case.
        pub fn sign_in(
            &mut self,
            user: &str,
            password: &str,
            machine: &str,
        ) -> Result<SignInSecret> {
            let secret = Users::new(&self.catalog)?.sign_in(user, password, machine)?;
            self.$changed();
            Ok(secret)
        }

        /// Who this Sign-in secret belongs to, if anyone.
        pub fn signed_in(&self, secret: &SignInSecret) -> Result<Option<SignedIn>> {
            Users::new(&self.catalog)?.signed_in(secret)
        }

        /// The machines `user` is signed in on, the most recently used
        /// first, as `by` asks: themselves, or as an Admin.
        pub fn sign_ins(&self, by: &SignedIn, user: &str) -> Result<Vec<SignIn>> {
            Users::new(&self.catalog)?.sign_ins(by, user)
        }

        /// Signs out one of `user`'s Sign-ins, as `by` asks; the others
        /// stay.
        pub fn sign_out(&mut self, by: &SignedIn, user: &str, sign_in: &str) -> Result<()> {
            Users::new(&self.catalog)?.sign_out(by, user, sign_in)?;
            self.$changed();
            Ok(())
        }

        /// Signs `user` out on every machine, as `by` asks.
        pub fn sign_out_everywhere(&mut self, by: &SignedIn, user: &str) -> Result<()> {
            Users::new(&self.catalog)?.sign_out_everywhere(by, user)?;
            self.$changed();
            Ok(())
        }

        /// Every User and their Role, by name, as `by` asks.
        pub fn users(&self, by: &SignedIn) -> Result<Vec<User>> {
            Users::new(&self.catalog)?.users(by)
        }

        /// Adds a User, an Admin, with a first Password, as `by` asks.
        pub fn add_user(&mut self, by: &SignedIn, user: &str, password: &str) -> Result<()> {
            Users::new(&self.catalog)?.add_user(by, user, password)?;
            self.$changed();
            Ok(())
        }

        /// Removes `user`, with their Sign-ins and App Passwords, as `by`
        /// asks. The Owner is never removed.
        pub fn remove_user(&mut self, by: &SignedIn, user: &str) -> Result<()> {
            Users::new(&self.catalog)?.remove_user(by, user)?;
            self.$changed();
            Ok(())
        }

        /// Sets `user`'s Password without the old one, as `by` asks, and
        /// signs them out everywhere.
        pub fn reset_password_of(&mut self, by: &SignedIn, user: &str, new: &str) -> Result<()> {
            Users::new(&self.catalog)?.reset_password_of(by, user, new)?;
            self.$changed();
            Ok(())
        }

        /// Makes `to` the Owner, as the Owner `by` asks, who becomes an
        /// Admin.
        pub fn hand_over(&mut self, by: &SignedIn, to: &str) -> Result<()> {
            Users::new(&self.catalog)?.hand_over(by, to)?;
            self.$changed();
            Ok(())
        }

        /// Changes the Password of whoever holds `secret`, given their
        /// `current` one, and signs out their other Sign-ins: a changed
        /// Password usually means the old one leaked.
        pub fn change_password(
            &mut self,
            secret: &SignInSecret,
            current: &str,
            new: &str,
        ) -> Result<()> {
            Users::new(&self.catalog)?.change_password(secret, current, new)?;
            self.$changed();
            Ok(())
        }

        /// Makes `user` an App Password called `name`, for a file manager.
        /// Its secret is in what is returned, and nowhere else.
        pub fn make_app_password(&mut self, user: &str, name: &str) -> Result<NewAppPassword> {
            let made = Users::new(&self.catalog)?.make_app_password(user, name)?;
            self.$changed();
            Ok(made)
        }

        /// `user`'s App Passwords, the most recently used first, as `by`
        /// asks.
        pub fn app_passwords(&self, by: &SignedIn, user: &str) -> Result<Vec<AppPassword>> {
            Users::new(&self.catalog)?.app_passwords(by, user)
        }

        /// Revokes one of `user`'s App Passwords, as `by` asks; the others
        /// stay.
        pub fn revoke_app_password(&mut self, by: &SignedIn, user: &str, id: &str) -> Result<()> {
            Users::new(&self.catalog)?.revoke_app_password(by, user, id)?;
            self.$changed();
            Ok(())
        }

        /// Whether `secret` is one of the App Passwords of the User named
        /// `user` (ignoring case), and which. Neither their Password nor a
        /// Sign-in secret is one.
        pub fn app_password_user(
            &self,
            user: &str,
            secret: &AppPasswordSecret,
        ) -> Result<Option<AppPasswordUser>> {
            Users::new(&self.catalog)?.app_password_user(user, secret)
        }

        /// Sets `user`'s Password without the old one, and signs them out
        /// everywhere. Only for the box itself, the root of trust.
        pub fn reset_password(&mut self, user: &str, new: &str) -> Result<()> {
            Users::new(&self.catalog)?.reset_password(user, new)?;
            self.$changed();
            Ok(())
        }
    };
}

/// A one-time code that makes a new Instance's Owner (#177, ADR 0013). It
/// lives only in the Instance's memory and its log: whoever can read the
/// log already controls the machine.
///
/// Sixteen characters from Crockford's base32, 80 bits, shown in four
/// groups of four. Typed back, case, spaces and dashes don't matter, and
/// O, I and L read as 0, 1 and 1.
pub struct SetupCode(String);

/// Crockford's base32: no I, L, O or U.
const SETUP_CODE_ALPHABET: &[u8; 32] = b"0123456789ABCDEFGHJKMNPQRSTVWXYZ";

impl SetupCode {
    #[must_use]
    pub fn generate() -> Self {
        let bits = random_bytes::<10>()
            .iter()
            .fold(0u128, |acc, &b| acc << 8 | u128::from(b));
        let mut shown = String::with_capacity(19);
        for i in 0..16 {
            if i > 0 && i % 4 == 0 {
                shown.push('-');
            }
            let symbol = (bits >> (5 * (15 - i))) & 0x1f;
            shown.push(char::from(SETUP_CODE_ALPHABET[symbol as usize]));
        }
        SetupCode(shown)
    }

    /// The code itself, to print in the Instance's log.
    #[must_use]
    pub fn expose(&self) -> &str {
        &self.0
    }

    /// Whether `given` is this code, however it was typed. Compares hashes,
    /// so how long it takes says nothing about how much of it was right.
    #[must_use]
    pub fn matches(&self, given: &str) -> bool {
        let canonical = |code: &str| -> [u8; 32] {
            let typed: String = code
                .chars()
                .filter(|c| !matches!(c, '-' | ' '))
                .map(|c| match c.to_ascii_uppercase() {
                    'O' => '0',
                    'I' | 'L' => '1',
                    c => c,
                })
                .collect();
            Blake2s256::digest(typed.as_bytes()).into()
        };
        canonical(&self.0) == canonical(given)
    }
}

impl fmt::Debug for SetupCode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("SetupCode(..)")
    }
}

/// A Virtual Drive opened without its Passphrase: Users can sign in to it,
/// and nothing else until it is unlocked.
pub struct LockedDrive {
    home: PathBuf,
    catalog: Catalog,
}

impl LockedDrive {
    pub fn open(home: &Path) -> Result<LockedDrive> {
        let catalog_file = home.join(CATALOG_FILE);
        if !catalog_file.exists() {
            return Err(Error::NotInitialised(home.display().to_string()));
        }
        Ok(LockedDrive {
            home: home.to_owned(),
            catalog: Catalog::open(&catalog_file)?,
        })
    }

    user_methods!(owe_snapshot);

    /// A change made while locked: the Catalog Snapshot that records it is
    /// owed until the drive is next unlocked. Failing to note it loses no
    /// change, only its early snapshot.
    fn owe_snapshot(&mut self) {
        let _ = self.catalog.set_snapshot_owed(true);
    }

    /// Unlocks the drive; a wrong Passphrase is rejected.
    pub fn unlock(&self, passphrase: &str) -> Result<Drive> {
        Drive::open(&self.home, passphrase)
    }

    pub(super) fn home(&self) -> &Path {
        &self.home
    }
}

impl Drive {
    user_methods!(snapshot_after_change);

    /// Creates the drive in `home` with its Owner, signed in on `machine`:
    /// a new Instance's first sign-in (ADR 0014). Everything is checked
    /// before anything is written, so a refusal leaves no drive behind.
    pub fn create_with_owner(
        home: &Path,
        options: &super::InitOptions,
        user: &str,
        password: &str,
        machine: &str,
    ) -> Result<(Drive, SignInSecret)> {
        if let Some(weakness) = crate::secret::weakness(&options.passphrase) {
            return Err(Error::WeakPassphrase(weakness));
        }
        checked_name(user, "a User")?;
        checked_name(machine, "this machine")?;
        if let Some(weakness) = crate::secret::weakness(password) {
            return Err(Error::WeakPassword(weakness));
        }
        let mut drive = Drive::init(home, options)?;
        let secret = drive.make_owner(user, password, machine)?;
        Ok((drive, secret))
    }
}
