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

/// What is wrong with `field` as typed, before asking the Instance (#247):
/// `name` is the new User's.
#[must_use]
pub fn check(field: Field, name: &str, form: &PasswordForm) -> Option<String> {
    match field {
        Field::Name => name
            .trim()
            .is_empty()
            .then(|| "Give the User a name".to_owned()),
        Field::Current => form
            .current
            .is_empty()
            .then(|| "Give the Password you have now".to_owned()),
        Field::New => (form.new.chars().count() < SHORTEST)
            .then(|| format!("A Password needs at least {SHORTEST} characters")),
        Field::Repeat => (form.repeat != form.new).then(|| "The two Passwords differ".to_owned()),
    }
}

/// The first of `fields` that is wrong as typed.
fn first_wrong(fields: &[Field], name: &str, form: &PasswordForm) -> Result<(), FormError> {
    match crate::form::first_wrong(fields, |f| check(f, name, form)) {
        Some((field, why)) => Err(on(field, why)),
        None => Ok(()),
    }
}

/// The fields of the Add User form, in order.
pub const ADD: [Field; 3] = [Field::Name, Field::New, Field::Repeat];
/// The fields of the Reset Password form, in order.
pub const RESET: [Field; 2] = [Field::New, Field::Repeat];
/// The fields of the Change Password form, in order.
pub const CHANGE: [Field; 3] = [Field::Current, Field::New, Field::Repeat];

/// Adds the User `name`, an Admin, with the form's new Password.
///
/// # Errors
///
/// What is wrong, next to its field, or what the Instance said.
pub fn add_user(client: &Client, name: &str, form: &PasswordForm) -> Result<(), FormError> {
    first_wrong(&ADD, name, form)?;
    match client.add_user(name.trim(), &form.new) {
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
    first_wrong(&RESET, name, form)?;
    client
        .reset_password_of(name, &form.new)
        .map_err(|e| whole(&e))
}

/// Changes the signed-in User's Password, signing out their other
/// computers.
///
/// # Errors
///
/// What is wrong, next to its field, or what the Instance said.
pub fn change_password(client: &Client, form: &PasswordForm) -> Result<(), FormError> {
    first_wrong(&CHANGE, "", form)?;
    match client.change_password(&form.current, &form.new) {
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
