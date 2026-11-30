//! The Users page's work, your Password and your App Passwords (#213,
//! ADR 0013): every User is the Owner or an Admin, and nothing an Admin
//! does reaches the Owner.

use zenkumo_core::{Role, User};
use zenkumo_instance::{AppPassword, Client, ClientError};

/// How short a Password the Instance refuses.
const SHORTEST: usize = 12;

/// Every User, and the name of the one signed in here.
#[derive(Debug, Clone)]
pub struct Users {
    pub me: String,
    pub users: Vec<User>,
}

impl Users {
    /// The signed-in User, as listed.
    #[must_use]
    pub fn mine(&self) -> Option<&User> {
        self.users.iter().find(|u| same_name(&u.name, &self.me))
    }
}

/// Every User with their Role, by name.
///
/// # Errors
///
/// When the Instance cannot be reached, or refuses.
pub fn list(client: &Client) -> Result<Users, ClientError> {
    let me = client.sign_ins()?.user;
    Ok(Users {
        me,
        users: client.users()?,
    })
}

/// What the User `me` can do to `row` on the Users page.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
#[allow(clippy::struct_excessive_bools)]
pub struct RowActions {
    pub reset: bool,
    pub remove: bool,
    pub hand_over: bool,
}

/// What `me` can do to `row`: nothing to themselves, whose Password is
/// changed in Settings; an Admin nothing to the Owner; and only the Owner
/// hands ownership over.
#[must_use]
pub fn actions(me: &User, row: &User) -> RowActions {
    if same_name(&me.name, &row.name) || (me.role == Role::Admin && row.role == Role::Owner) {
        return RowActions::default();
    }
    RowActions {
        reset: true,
        remove: true,
        hand_over: me.role == Role::Owner,
    }
}

fn same_name(a: &str, b: &str) -> bool {
    a.to_lowercase() == b.to_lowercase()
}

/// A field of a form that sets a Password.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Field {
    Name,
    Current,
    New,
    Repeat,
}

/// Why a form was refused: next to `field`, or for the whole form.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FormError {
    pub field: Option<Field>,
    pub message: String,
}

/// A form's Passwords, as typed: the current one only where it is asked.
#[derive(Debug, Clone, Default)]
pub struct PasswordForm {
    pub current: String,
    pub new: String,
    pub repeat: String,
}

fn on(field: Field, message: impl Into<String>) -> FormError {
    FormError {
        field: Some(field),
        message: message.into(),
    }
}

fn whole(e: &ClientError) -> FormError {
    FormError {
        field: None,
        message: e.to_string(),
    }
}

/// The new Password, if it is long enough and given twice alike.
fn new_password(form: &PasswordForm) -> Result<&str, FormError> {
    if form.new.chars().count() < SHORTEST {
        return Err(on(
            Field::New,
            format!("A Password needs at least {SHORTEST} characters"),
        ));
    }
    if form.repeat != form.new {
        return Err(on(Field::Repeat, "The two Passwords differ"));
    }
    Ok(&form.new)
}

/// Adds the User `name`, an Admin, with the form's new Password.
///
/// # Errors
///
/// What is wrong, next to its field, or what the Instance said.
pub fn add_user(client: &Client, name: &str, form: &PasswordForm) -> Result<(), FormError> {
    let name = name.trim();
    if name.is_empty() {
        return Err(on(Field::Name, "Give the User a name"));
    }
    let password = new_password(form)?;
    match client.add_user(name, password) {
        Ok(()) => Ok(()),
        // The Password was checked above, so the Instance refused the name.
        Err(ClientError::Refused(why) | ClientError::AlreadyThere(why)) => {
            Err(on(Field::Name, why))
        }
        Err(e) => Err(whole(&e)),
    }
}

/// Sets `name`'s Password to the form's new one, signing them out
/// everywhere.
///
/// # Errors
///
/// What is wrong, next to its field, or what the Instance said.
pub fn reset_password(client: &Client, name: &str, form: &PasswordForm) -> Result<(), FormError> {
    let password = new_password(form)?;
    client
        .reset_password_of(name, password)
        .map_err(|e| whole(&e))
}

/// Changes the signed-in User's Password, signing out their other
/// computers.
///
/// # Errors
///
/// What is wrong, next to its field, or what the Instance said.
pub fn change_password(client: &Client, form: &PasswordForm) -> Result<(), FormError> {
    if form.current.is_empty() {
        return Err(on(Field::Current, "Give the Password you have now"));
    }
    let password = new_password(form)?;
    match client.change_password(&form.current, password) {
        Ok(()) => Ok(()),
        Err(ClientError::WrongPassword(_)) => Err(on(Field::Current, "That isn't your Password")),
        Err(e) => Err(whole(&e)),
    }
}

/// Removes the User `name`, signing them out everywhere.
///
/// # Errors
///
/// What the Instance said.
pub fn remove(client: &Client, name: &str) -> Result<(), String> {
    client.remove_user(name).map_err(|e| e.to_string())
}

/// Makes `name` the Owner; the signed-in Owner becomes an Admin.
///
/// # Errors
///
/// What the Instance said.
pub fn hand_over(client: &Client, name: &str) -> Result<(), String> {
    client.hand_over(name).map_err(|e| e.to_string())
}

/// The signed-in User's App Passwords.
///
/// # Errors
///
/// When the Instance cannot be reached, or refuses.
pub fn app_passwords(client: &Client) -> Result<Vec<AppPassword>, ClientError> {
    client.app_passwords()
}

/// Revokes the signed-in User's App Password `id`: a file manager using it
/// is shut out at once.
///
/// # Errors
///
/// What the Instance said.
pub fn revoke_app_password(client: &Client, id: &str) -> Result<(), String> {
    client.revoke_app_password(id).map_err(|e| e.to_string())
}
