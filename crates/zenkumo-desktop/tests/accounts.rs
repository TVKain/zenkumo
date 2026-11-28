//! The Storage Accounts screen's work, done against a real Instance.

mod common;

use common::{Instance, instance};
use zenkumo_core::StorageAccountState;
use zenkumo_desktop::accounts::{
    AccountForm, Field, Provider, add, edit, force_remove, list, mark_lost, remove,
};
use zenkumo_instance::admin::Account;

fn local(instance: &Instance, name: &str) -> AccountForm {
    let folder = instance.dir.path().join(name);
    std::fs::create_dir_all(&folder).unwrap();
    AccountForm {
        provider: Provider::LocalDir,
        name: name.into(),
        folder: folder.display().to_string(),
        ..AccountForm::default()
    }
}

fn account(instance: &Instance, name: &str) -> Account {
    list(&instance.client())
        .unwrap()
        .into_iter()
        .find(|a| a.name == name)
        .unwrap_or_else(|| panic!("no Storage Account {name}"))
}

#[test]
fn an_added_storage_account_is_listed_with_its_cap_and_reserve() {
    let instance = instance(true);
    let form = AccountForm {
        cap: "15.5 MB".into(),
        reserve: "2kB".into(),
        ..local(&instance, "a")
    };

    add(&instance.client(), &form).unwrap();

    let a = account(&instance, "a");
    assert_eq!(a.provider, "local-dir");
    assert_eq!(a.state, StorageAccountState::Available);
    assert_eq!(a.capacity_cap, Some(15_500_000));
    assert_eq!(a.reserve, 2000);
}

#[test]
fn what_is_missing_or_wrong_is_said_next_to_its_field() {
    let instance = instance(true);
    let client = instance.client();
    let cases = [
        (
            AccountForm {
                name: " ".into(),
                ..local(&instance, "a")
            },
            Field::Name,
        ),
        (
            AccountForm {
                folder: String::new(),
                ..local(&instance, "a")
            },
            Field::Folder,
        ),
        (
            AccountForm {
                cap: "lots".into(),
                ..local(&instance, "a")
            },
            Field::Cap,
        ),
        (
            AccountForm {
                reserve: "5 parsecs".into(),
                ..local(&instance, "a")
            },
            Field::Reserve,
        ),
        (
            AccountForm {
                provider: Provider::Discord,
                name: "d".into(),
                channel: "123".into(),
                ..AccountForm::default()
            },
            Field::BotToken,
        ),
        (
            AccountForm {
                provider: Provider::Discord,
                name: "d".into(),
                bot_token: "t".into(),
                ..AccountForm::default()
            },
            Field::Channel,
        ),
    ];
    for (form, field) in cases {
        let error = add(&client, &form).unwrap_err();
        assert_eq!(error.field, Some(field), "{form:?}: {error:?}");
    }
    assert!(list(&client).unwrap().is_empty(), "nothing was added");
}

#[test]
fn what_the_instance_refuses_is_said_for_the_whole_form() {
    let instance = instance(true);
    let client = instance.client();
    add(&client, &local(&instance, "a")).unwrap();

    let error = add(&client, &local(&instance, "a")).unwrap_err();

    assert_eq!(error.field, None);
    assert!(error.message.contains("already exists"), "{error:?}");
}

#[test]
fn an_edit_renames_and_recaps_and_a_blank_login_keeps_the_old_one() {
    let instance = instance(true);
    let client = instance.client();
    add(&client, &local(&instance, "a")).unwrap();
    let mut form = AccountForm::editing(&account(&instance, "a"));
    assert_eq!(form.folder, "", "a login is never shown back");
    form.name = "b".into();
    form.cap = "2 GB".into();

    edit(&client, "a", &form).unwrap();

    let b = account(&instance, "b");
    assert_eq!(b.capacity_cap, Some(2_000_000_000));
    assert_eq!(b.state, StorageAccountState::Available);
    assert_eq!(list(&client).unwrap().len(), 1);
}

#[test]
fn an_unchanged_edit_keeps_an_exact_cap() {
    let instance = instance(true);
    let client = instance.client();
    add(
        &client,
        &AccountForm {
            cap: "1234567".into(),
            ..local(&instance, "a")
        },
    )
    .unwrap();

    let form = AccountForm::editing(&account(&instance, "a"));
    edit(&client, "a", &form).unwrap();

    assert_eq!(account(&instance, "a").capacity_cap, Some(1_234_567));
}

#[test]
fn clearing_the_cap_in_an_edit_removes_it() {
    let instance = instance(true);
    let client = instance.client();
    add(
        &client,
        &AccountForm {
            cap: "1 GB".into(),
            ..local(&instance, "a")
        },
    )
    .unwrap();
    let mut form = AccountForm::editing(&account(&instance, "a"));
    assert_eq!(form.cap, "1 GB");
    form.cap = String::new();

    edit(&client, "a", &form).unwrap();

    assert_eq!(account(&instance, "a").capacity_cap, None);
}

#[test]
fn removing_drains_the_storage_account_first() {
    let instance = instance(true);
    let client = instance.client();
    add(&client, &local(&instance, "a")).unwrap();
    add(&client, &local(&instance, "b")).unwrap();

    remove(&client, "a").unwrap();

    let names: Vec<_> = list(&client).unwrap().into_iter().map(|a| a.name).collect();
    assert_eq!(names, ["b"]);
}

#[test]
fn marking_lost_needs_the_name_typed() {
    let instance = instance(true);
    let client = instance.client();
    add(&client, &local(&instance, "a")).unwrap();

    let error = mark_lost(&client, "a", "b").unwrap_err();
    assert!(error.contains("type a"), "{error}");
    assert_eq!(
        account(&instance, "a").state,
        StorageAccountState::Available
    );

    mark_lost(&client, "a", " a ").unwrap();
    assert_eq!(account(&instance, "a").state, StorageAccountState::Lost);
}

#[test]
fn a_forced_remove_needs_the_name_typed() {
    let instance = instance(true);
    let client = instance.client();
    add(&client, &local(&instance, "a")).unwrap();

    assert!(force_remove(&client, "a", "").is_err());
    assert_eq!(list(&client).unwrap().len(), 1);

    force_remove(&client, "a", "a").unwrap();
    assert!(list(&client).unwrap().is_empty());
}
