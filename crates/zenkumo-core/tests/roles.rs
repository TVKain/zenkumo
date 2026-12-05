//! The Owner and Admin Roles (#211, ADR 0013): Admins look after Users,
//! and nothing an Admin does reaches the Owner.

use common::Fixture;
use zenkumo_core::{Act, Error, LockedDrive, Role, SignedIn, Weakness};

mod common;

const PASSWORD: &str = "correct horse battery";

/// A locked Instance with its Owner, Khanh, and an Admin, Ana, each signed
/// in once.
fn instance() -> (Fixture, LockedDrive, SignedIn, SignedIn) {
    let f = Fixture::new(1);
    let mut locked = LockedDrive::open(&f.dir("home")).unwrap();
    let owner = locked.make_owner("Khanh", PASSWORD, "laptop").unwrap();
    let owner = locked.signed_in(&owner).unwrap().unwrap();
    locked.add_user(&owner, "Ana", PASSWORD).unwrap();
    let admin = locked.sign_in("Ana", PASSWORD, "phone").unwrap();
    let admin = locked.signed_in(&admin).unwrap().unwrap();
    (f, locked, owner, admin)
}

fn not_allowed<T: std::fmt::Debug>(result: Result<T, Error>) -> String {
    match result {
        Err(Error::NotAllowed(why)) => why,
        other => panic!("expected NotAllowed, got {other:?}"),
    }
}

#[test]
fn every_user_added_is_an_admin_and_the_list_shows_each_role() {
    let (_f, mut locked, _owner, admin) = instance();

    locked.add_user(&admin, "Bảo", PASSWORD).unwrap();

    assert_eq!(admin.role, Role::Admin);
    let users: Vec<(String, Role)> = locked
        .users(&admin)
        .unwrap()
        .into_iter()
        .map(|u| (u.name, u.role))
        .collect();
    assert_eq!(
        users,
        [
            ("Ana".to_owned(), Role::Admin),
            ("Bảo".to_owned(), Role::Admin),
            ("Khanh".to_owned(), Role::Owner),
        ]
    );
    locked.sign_in("bảo", PASSWORD, "desktop").unwrap();
    assert!(matches!(
        locked.add_user(&admin, "ANA", PASSWORD),
        Err(Error::UserExists(_))
    ));
    assert!(matches!(
        locked.add_user(&admin, "Chi", "short"),
        Err(Error::WeakPassword(Weakness::TooShort { .. }))
    ));
}

#[test]
fn removing_a_user_ends_their_sign_ins_and_app_passwords() {
    let (_f, mut locked, owner, _admin) = instance();
    locked.add_user(&owner, "Bảo", PASSWORD).unwrap();
    let bao = locked.sign_in("Bảo", PASSWORD, "desktop").unwrap();
    let finder = locked.make_app_password("Bảo", "Finder").unwrap();

    locked.remove_user(&owner, "bảo").unwrap();

    assert!(locked.signed_in(&bao).unwrap().is_none());
    assert!(
        locked
            .app_password_user("Bảo", &finder.secret)
            .unwrap()
            .is_none()
    );
    assert!(matches!(
        locked.sign_in("Bảo", PASSWORD, "desktop"),
        Err(Error::WrongPassword)
    ));
    assert!(matches!(
        locked.remove_user(&owner, "Bảo"),
        Err(Error::UnknownUser(_))
    ));
}

#[test]
fn an_admin_resets_another_users_password_and_signs_them_out() {
    let (_f, mut locked, owner, _admin) = instance();
    let ana_elsewhere = locked.sign_in("Ana", PASSWORD, "tablet").unwrap();
    let new = "a reset password, long enough";

    locked.reset_password_of(&owner, "Ana", new).unwrap();

    assert!(locked.signed_in(&ana_elsewhere).unwrap().is_none());
    assert!(
        locked.sign_ins(&owner, "Ana").unwrap().is_empty(),
        "both of Ana's Sign-ins ended"
    );
    locked.sign_in("Ana", new, "tablet").unwrap();
}

#[test]
fn an_admin_sees_and_ends_anyones_sign_ins_and_app_passwords() {
    let (_f, mut locked, owner, admin) = instance();
    locked.add_user(&owner, "Bảo", PASSWORD).unwrap();
    let bao = locked.sign_in("Bảo", PASSWORD, "desktop").unwrap();
    let finder = locked.make_app_password("Bảo", "Finder").unwrap();

    let sign_ins = locked.sign_ins(&admin, "Bảo").unwrap();
    assert_eq!(sign_ins.len(), 1);
    locked.sign_out(&admin, "Bảo", &sign_ins[0].id).unwrap();
    assert_eq!(locked.app_passwords(&admin, "Bảo").unwrap().len(), 1);
    locked
        .revoke_app_password(&admin, "Bảo", &finder.id)
        .unwrap();

    assert!(locked.signed_in(&bao).unwrap().is_none());
    assert_eq!(locked.app_passwords(&admin, "Bảo").unwrap(), []);
}

#[test]
fn nothing_an_admin_does_reaches_the_owner() {
    let (_f, mut locked, owner, admin) = instance();
    let finder = locked.make_app_password("Khanh", "Finder").unwrap();
    let laptop = locked.sign_ins(&owner, "Khanh").unwrap()[0].id.clone();

    let refusals = [
        not_allowed(locked.remove_user(&admin, "Khanh")),
        not_allowed(locked.reset_password_of(&admin, "khanh", "taken over, long enough")),
        not_allowed(locked.sign_out(&admin, "Khanh", &laptop)),
        not_allowed(locked.sign_out_everywhere(&admin, "Khanh")),
        not_allowed(locked.revoke_app_password(&admin, "Khanh", &finder.id)),
        not_allowed(locked.hand_over(&admin, "Ana")),
    ];

    for why in &refusals {
        assert!(why.contains("Owner"), "{why}");
    }
    assert_eq!(locked.sign_ins(&owner, "Khanh").unwrap()[0].id, laptop);
    assert_eq!(locked.app_passwords(&admin, "Khanh").unwrap().len(), 1);
    locked.sign_in("Khanh", PASSWORD, "laptop").unwrap();
}

#[test]
fn the_owner_hands_ownership_over_and_becomes_an_admin() {
    let (_f, mut locked, owner, _admin) = instance();
    not_allowed(locked.remove_user(&owner, "Khanh"));

    locked.hand_over(&owner, "ana").unwrap();

    let roles: Vec<(String, Role)> = locked
        .users(&owner)
        .unwrap()
        .into_iter()
        .map(|u| (u.name, u.role))
        .collect();
    assert_eq!(
        roles,
        [
            ("Ana".to_owned(), Role::Owner),
            ("Khanh".to_owned(), Role::Admin)
        ]
    );
    // Khanh's Sign-in now has the Admin Role, even as held from before.
    not_allowed(locked.remove_user(&owner, "Ana"));
    not_allowed(locked.hand_over(&owner, "Khanh"));
    let khanh = locked.sign_in("Khanh", PASSWORD, "laptop").unwrap();
    assert_eq!(locked.signed_in(&khanh).unwrap().unwrap().role, Role::Admin);
}

#[test]
fn unlocking_and_running_admin_commands_need_the_admin_role() {
    let (_f, _locked, owner, admin) = instance();

    for who in [&owner, &admin] {
        who.may(Act::Unlock).unwrap();
        who.may(Act::Administer).unwrap();
    }
}
