//! The Sign-ins page's work, and signing in, done against a real Instance.

mod common;

use common::{OWNER, PASSWORD, instance};
use zenkumo_desktop::sign_in::{Field, Given, Reached, resume, sign_in};
use zenkumo_desktop::sign_ins::{list, sign_out, sign_out_everywhere, sign_out_here};

fn given(user: &str, password: &str) -> Given {
    Given {
        user: user.into(),
        password: password.into(),
        setup_code: String::new(),
        ..Default::default()
    }
}

#[test]
fn the_list_says_which_sign_in_is_this_app() {
    let instance = instance(true);
    let listed = list(&instance.client()).unwrap();
    assert_eq!(listed.user, OWNER);
    assert_eq!(listed.sign_ins.len(), 1);
    assert_eq!(listed.sign_ins[0].machine, "laptop");
    assert_eq!(listed.this_sign_in, listed.sign_ins[0].id);
}

#[test]
fn signing_in_with_a_name_and_password_adds_a_sign_in_and_keeps_its_secret() {
    let instance = instance(true);

    let (_, reached, secret) = sign_in(&instance.address, &given(" khanh ", PASSWORD)).unwrap();

    assert_eq!(reached, Reached::Unlocked);
    assert_eq!(list(&instance.client()).unwrap().sign_ins.len(), 2);
    let (_, reached) = resume(&instance.address, secret.expose()).unwrap();
    assert_eq!(reached, Reached::Unlocked);
}

#[test]
fn a_wrong_password_or_no_name_is_said_next_to_its_field() {
    let instance = instance(true);
    let wrong = sign_in(&instance.address, &given(OWNER, "not the password")).unwrap_err();
    assert_eq!(wrong.field, Field::Password);
    let nameless = sign_in(&instance.address, &given("  ", PASSWORD)).unwrap_err();
    assert_eq!(nameless.field, Field::User);
}

#[test]
fn a_sign_in_signed_out_is_shut_out_and_the_rest_keep_working() {
    let instance = instance(true);
    let client = instance.client();
    let (_, _, phone) = sign_in(&instance.address, &given(OWNER, PASSWORD)).unwrap();
    let (phone_client, _) = resume(&instance.address, phone.expose()).unwrap();
    let phone_id = list(&phone_client).unwrap().this_sign_in;

    sign_out(&client, &phone_id).unwrap();

    assert_eq!(list(&client).unwrap().sign_ins.len(), 1);
    let refused = resume(&instance.address, phone.expose()).unwrap_err();
    assert_eq!(refused.field, Field::Password);
}

#[test]
fn signing_out_here_ends_only_this_apps_sign_in() {
    let instance = instance(true);
    let (_, _, phone) = sign_in(&instance.address, &given(OWNER, PASSWORD)).unwrap();

    sign_out_here(&instance.client()).unwrap();

    assert!(resume(&instance.address, &instance.token).is_err());
    assert!(resume(&instance.address, phone.expose()).is_ok());
}

#[test]
fn signing_out_everywhere_ends_every_sign_in() {
    let instance = instance(true);
    let (_, _, phone) = sign_in(&instance.address, &given(OWNER, PASSWORD)).unwrap();

    sign_out_everywhere(&instance.client()).unwrap();

    assert!(resume(&instance.address, &instance.token).is_err());
    assert!(resume(&instance.address, phone.expose()).is_err());
}
