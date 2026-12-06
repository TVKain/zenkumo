//! The Storage Accounts screen's work, done against a real Instance.

mod common;

use common::{Instance, instance};
use zenkumo_core::StorageAccountState;
use zenkumo_core::testing::FakeDiscord;
use zenkumo_desktop::accounts::{
    AccountForm, Field, FormError, OwnedElsewhere, Provider, TakeOver, add, edit, force_remove,
    list, mark_lost, remove,
};
use zenkumo_instance::Client;
use zenkumo_instance::admin::{Account, Admin, Done};

fn local(name: &str) -> AccountForm {
    AccountForm {
        provider: Provider::LocalDir,
        name: name.into(),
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
fn a_folder_account_is_kept_on_the_instances_disk_with_some_of_it_left_free() {
    let instance = instance(true);
    let form = AccountForm {
        cap: "15.5 MB".into(),
        ..local("a")
    };

    add(&instance.client(), &form, TakeOver::No).unwrap();

    let a = account(&instance, "a");
    assert_eq!(a.provider, "local-dir");
    assert_eq!(a.state, StorageAccountState::Available);
    assert_eq!(a.capacity_cap, Some(15_500_000));
    let folder = a.folder.expect("the Instance says where");
    assert!(folder.starts_with(instance.dir.path()), "{folder:?}");
    assert!(a.reserve >= 2 << 30, "at least 2 GiB: {}", a.reserve);
}

#[test]
fn an_edit_keeps_the_reserve() {
    let instance = instance(true);
    let client = instance.client();
    add(&client, &local("a"), TakeOver::No).unwrap();
    let before = account(&instance, "a").reserve;

    let mut form = AccountForm::editing(&account(&instance, "a"));
    form.cap = "1 GB".into();
    edit(&client, "a", &form).unwrap();

    assert_eq!(account(&instance, "a").reserve, before);
}

#[test]
fn what_is_missing_or_wrong_is_said_next_to_its_field() {
    let instance = instance(true);
    let client = instance.client();
    let cases = [
        (
            AccountForm {
                name: " ".into(),
                ..local("a")
            },
            Field::Name,
        ),
        (
            AccountForm {
                cap: "lots".into(),
                ..local("a")
            },
            Field::Cap,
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
            Field::Server,
        ),
        (
            AccountForm {
                provider: Provider::Discord,
                name: "d".into(),
                bot_token: "t".into(),
                server: "my server".into(),
                ..AccountForm::default()
            },
            Field::Server,
        ),
        (
            AccountForm {
                provider: Provider::Discord,
                name: "d".into(),
                bot_token: "t".into(),
                server: "1".into(),
                channel: "2".into(),
                ..AccountForm::default()
            },
            Field::Channel,
        ),
    ];
    for (form, field) in cases {
        let error = add(&client, &form, TakeOver::No).unwrap_err();
        assert_eq!(error.field, Some(field), "{form:?}: {error:?}");
    }
    assert!(list(&client).unwrap().is_empty(), "nothing was added");
}

#[test]
fn what_the_instance_refuses_is_said_for_the_whole_form() {
    let instance = instance(true);
    let client = instance.client();
    add(&client, &local("a"), TakeOver::No).unwrap();

    let error = add(&client, &local("a"), TakeOver::No).unwrap_err();

    assert_eq!(error.field, None);
    assert!(error.message.contains("already exists"), "{error:?}");
}

#[test]
fn an_edit_renames_and_recaps_and_a_blank_login_keeps_the_old_one() {
    let instance = instance(true);
    let client = instance.client();
    add(&client, &local("a"), TakeOver::No).unwrap();
    let mut form = AccountForm::editing(&account(&instance, "a"));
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
            ..local("a")
        },
        TakeOver::No,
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
            ..local("a")
        },
        TakeOver::No,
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
    add(&client, &local("a"), TakeOver::No).unwrap();
    add(&client, &local("b"), TakeOver::No).unwrap();

    remove(&client, "a").unwrap();

    let names: Vec<_> = list(&client).unwrap().into_iter().map(|a| a.name).collect();
    assert_eq!(names, ["b"]);
}

#[test]
fn marking_lost_needs_the_name_typed() {
    let instance = instance(true);
    let client = instance.client();
    add(&client, &local("a"), TakeOver::No).unwrap();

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
    add(&client, &local("a"), TakeOver::No).unwrap();

    assert!(force_remove(&client, "a", "").is_err());
    assert_eq!(list(&client).unwrap().len(), 1);

    force_remove(&client, "a", "a").unwrap();
    assert!(list(&client).unwrap().is_empty());
}

/// Adds the fake Discord's channel as `name`, taking it over if
/// `take_over`: what the form sends, though the form's own Discord login
/// cannot point at a fake.
fn add_fake_discord(
    client: &Client,
    fake: &FakeDiscord,
    take_over: TakeOver,
) -> Result<(), FormError> {
    client.admin(&Admin::AddAccount {
        name: "shared".into(),
        login: Some(fake.login()),
        cap: None,
        reserve: 0,
        take_over: take_over != TakeOver::No,
        purge: take_over == TakeOver::Purge,
    })?;
    Ok(())
}

#[test]
fn an_account_another_instance_owns_is_offered_to_take_over_then_taken_over() {
    let fake = FakeDiscord::start();
    let other = instance(true);
    add_fake_discord(&other.client(), &fake, TakeOver::No).unwrap();
    other.client().admin(&Admin::Snapshot).unwrap();
    let instance = instance(true);
    let client = instance.client();

    let refused = add_fake_discord(&client, &fake, TakeOver::No).unwrap_err();

    assert_eq!(
        refused.owned_elsewhere,
        Some(OwnedElsewhere {
            holds_another_drive: true
        })
    );
    assert!(
        !refused.message.contains("--take-over"),
        "the CLI's hint is the CLI's: {}",
        refused.message
    );
    assert!(
        refused
            .owned_elsewhere
            .unwrap()
            .consequences()
            .contains("can then no longer restore that drive")
    );
    assert!(list(&client).unwrap().is_empty(), "nothing changed");

    add_fake_discord(&client, &fake, TakeOver::KeepItsFiles).unwrap();

    assert_eq!(account(&instance, "shared").provider, "discord");
    assert_eq!(
        account(&other, "shared").state,
        StorageAccountState::TakenOver
    );
}

#[test]
fn taking_over_and_purging_deletes_what_the_other_instance_left() {
    let fake = FakeDiscord::start();
    let other = instance(true);
    add_fake_discord(&other.client(), &fake, TakeOver::No).unwrap();
    other.client().write("/a", &b"left behind"[..], 11).unwrap();
    other.client().admin(&Admin::Snapshot).unwrap();
    let left = fake.messages().len();
    assert!(left >= 2, "a Chunk and a Catalog Snapshot: {left}");
    let instance = instance(true);
    let client = instance.client();

    let refused = add_fake_discord(&client, &fake, TakeOver::No).unwrap_err();
    assert!(
        refused
            .owned_elsewhere
            .unwrap()
            .purge_consequences()
            .contains("never be restored")
    );
    add_fake_discord(&client, &fake, TakeOver::Purge).unwrap();
    // Upkeep may already be at it; asking runs whatever is left.
    let mut ours = Vec::new();
    for _ in 0..100 {
        if let Ok(Done::Purged { report: None }) = client.admin(&Admin::Purge) {
            ours = fake.messages();
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    }

    assert!(
        !ours.is_empty() && ours.iter().all(|m| m.filename == "zenkumo-owner"),
        "only the Instance's own claim is left of {left}: {ours:?}"
    );
    assert_eq!(account(&instance, "shared").provider, "discord");
}
