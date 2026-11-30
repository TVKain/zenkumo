//! The Users page's and the Password's work, done against a real Instance
//! (#213, ADR 0013).

mod common;

use common::{OWNER, PASSWORD, instance};
use zenkumo_core::{Role, User};
use zenkumo_desktop::users::{
    self, Field, PasswordForm, RowActions, actions, add_user, change_password, hand_over, remove,
    reset_password,
};
use zenkumo_instance::{Client, SignInDetails};

const NEW: &str = "a new password, long enough";

fn form(current: &str, new: &str, repeat: &str) -> PasswordForm {
    PasswordForm {
        current: current.into(),
        new: new.into(),
        repeat: repeat.into(),
    }
}

fn twice(password: &str) -> PasswordForm {
    form("", password, password)
}

fn signed_in_as(
    url: &str,
    user: &str,
    password: &str,
) -> Result<Client, zenkumo_instance::ClientError> {
    let secret = Client::sign_in(
        url,
        false,
        &SignInDetails {
            user,
            password,
            machine: "tablet",
        },
    )?;
    Client::new(url, secret, false)
}

fn user(name: &str, role: Role) -> User {
    User {
        name: name.into(),
        role,
    }
}

#[test]
fn the_list_has_every_user_with_their_role_and_says_who_is_signed_in() {
    let instance = instance(true);
    let client = instance.client();
    add_user(&client, "Ana", &twice(PASSWORD)).unwrap();

    let listed = users::list(&client).unwrap();

    assert_eq!(listed.me, OWNER);
    assert_eq!(
        listed.users,
        [user("Ana", Role::Admin), user(OWNER, Role::Owner)]
    );
}

#[test]
fn an_admin_can_do_nothing_to_the_owner_and_only_the_owner_hands_over() {
    let owner = user(OWNER, Role::Owner);
    let ana = user("Ana", Role::Admin);
    let bao = user("Bảo", Role::Admin);
    let none = RowActions::default();

    assert_eq!(actions(&ana, &owner), none);
    assert_eq!(
        actions(&ana, &bao),
        RowActions {
            reset: true,
            remove: true,
            hand_over: false
        }
    );
    assert_eq!(
        actions(&owner, &ana),
        RowActions {
            reset: true,
            remove: true,
            hand_over: true
        }
    );
    // Your own row: your Password is changed in Settings.
    assert_eq!(actions(&owner, &owner), none);
    assert_eq!(actions(&ana, &user("ANA", Role::Admin)), none);
}

#[test]
fn a_new_users_password_is_given_twice_and_long_enough() {
    let instance = instance(true);
    let client = instance.client();

    let error_on =
        |form: &PasswordForm, name: &str| add_user(&client, name, form).unwrap_err().field;
    assert_eq!(error_on(&twice(PASSWORD), " "), Some(Field::Name));
    assert_eq!(error_on(&twice("short"), "Ana"), Some(Field::New));
    assert_eq!(
        error_on(&form("", PASSWORD, NEW), "Ana"),
        Some(Field::Repeat)
    );
    add_user(&client, "Ana", &twice(PASSWORD)).unwrap();
    assert_eq!(error_on(&twice(PASSWORD), "ana"), Some(Field::Name));

    signed_in_as(&instance.address.url, "Ana", PASSWORD).unwrap();
}

#[test]
fn a_reset_password_signs_the_user_out_and_a_removed_user_is_gone() {
    let instance = instance(true);
    let client = instance.client();
    add_user(&client, "Ana", &twice(PASSWORD)).unwrap();
    let ana = signed_in_as(&instance.address.url, "Ana", PASSWORD).unwrap();

    reset_password(&client, "Ana", &twice(NEW)).unwrap();
    assert!(ana.sign_ins().is_err());
    signed_in_as(&instance.address.url, "Ana", NEW).unwrap();

    remove(&client, "Ana").unwrap();
    assert!(signed_in_as(&instance.address.url, "Ana", NEW).is_err());
    assert_eq!(
        users::list(&client).unwrap().users,
        [user(OWNER, Role::Owner)]
    );
}

#[test]
fn an_admin_is_told_why_the_owner_cant_be_removed_and_the_owner_hands_over() {
    let instance = instance(true);
    let client = instance.client();
    add_user(&client, "Ana", &twice(PASSWORD)).unwrap();
    let ana = signed_in_as(&instance.address.url, "Ana", PASSWORD).unwrap();

    let why = remove(&ana, OWNER).unwrap_err();
    assert!(why.contains("Owner"), "{why}");

    hand_over(&client, "Ana").unwrap();
    assert_eq!(
        users::list(&ana).unwrap().users,
        [user("Ana", Role::Owner), user(OWNER, Role::Admin)]
    );
}

#[test]
fn changing_your_password_needs_the_current_one_and_signs_out_your_other_computers() {
    let instance = instance(true);
    let client = instance.client();
    let phone = instance.elsewhere();

    let wrong = change_password(&client, &form("not it at all", NEW, NEW)).unwrap_err();
    assert_eq!(wrong.field, Some(Field::Current));
    assert_eq!(
        change_password(&client, &form(PASSWORD, NEW, "something else"))
            .unwrap_err()
            .field,
        Some(Field::Repeat)
    );
    // Wrong Passwords are slowed: wait that out.
    std::thread::sleep(std::time::Duration::from_millis(1100));
    change_password(&client, &form(PASSWORD, NEW, NEW)).unwrap();

    assert!(phone.sign_ins().is_err());
    assert!(client.sign_ins().is_ok());
    signed_in_as(&instance.address.url, OWNER, NEW).unwrap();
}

#[test]
fn app_passwords_are_listed_and_revoked() {
    let instance = instance(true);
    let client = instance.client();
    let made = client.make_app_password("Finder").unwrap();

    let listed = users::app_passwords(&client).unwrap();
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0].name, "Finder");
    users::revoke_app_password(&client, &made.id).unwrap();

    assert_eq!(users::app_passwords(&client).unwrap(), []);
}
