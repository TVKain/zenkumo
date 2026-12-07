//! The Discord Provider, against a fake Discord API.

use common::Fixture;
use zenkumo_core::NewStorageAccount;
use zenkumo_core::testing::FakeDiscord;

mod common;

fn with_discord(replication_factor: u32) -> (Fixture, FakeDiscord) {
    let discord = FakeDiscord::start();
    let mut f = Fixture::new(replication_factor);
    f.add(NewStorageAccount::new("d", discord.login()));
    (f, discord)
}

fn get(f: &Fixture, path: &str) -> Vec<u8> {
    let mut out = Vec::new();
    f.drive.get(path, &mut out).unwrap();
    out
}

#[test]
fn a_file_put_on_discord_reads_back() {
    let (mut f, _discord) = with_discord(1);
    let content = common::content(2);

    f.drive.put("/big", &content[..]).unwrap();

    assert_eq!(get(&f, "/big"), content);
}

#[test]
fn a_file_reads_back_after_its_download_links_expire() {
    let (mut f, discord) = with_discord(1);
    f.drive.put("/file", &b"data"[..]).unwrap();

    discord.expire_links();

    assert_eq!(get(&f, "/file"), b"data");
}

#[test]
fn a_chunk_is_read_without_asking_for_its_message() {
    let (mut f, discord) = with_discord(1);
    f.drive.put("/file", &common::content(2)[..]).unwrap();
    let before = discord.message_reads();

    get(&f, "/file");
    get(&f, "/file");

    // The signed links seen when posting are kept until they expire.
    assert_eq!(discord.message_reads(), before);
}

#[test]
fn a_stale_link_is_renewed_once() {
    let (mut f, discord) = with_discord(1);
    f.drive.put("/file", &b"data"[..]).unwrap();
    discord.expire_links();
    let before = discord.message_reads();

    assert_eq!(get(&f, "/file"), b"data");
    assert_eq!(get(&f, "/file"), b"data");

    assert_eq!(discord.message_reads(), before + 1);
}

#[test]
fn a_link_about_to_expire_is_not_used() {
    let (mut f, discord) = with_discord(1);
    discord.sign_links_for(std::time::Duration::from_secs(30));
    f.drive.put("/file", &b"data"[..]).unwrap();
    let before = discord.message_reads();

    assert_eq!(get(&f, "/file"), b"data");

    assert_eq!(discord.message_reads(), before + 1);
}

/// Whether a message holds a Chunk, not the Owner Marker or a snapshot.
fn holds_a_chunk(m: &zenkumo_core::testing::FakeMessage) -> bool {
    !m.notice && !m.filename.starts_with("zenkumo-")
}

/// The messages holding Chunks.
fn chunk_messages(discord: &FakeDiscord) -> usize {
    discord
        .messages()
        .iter()
        .filter(|m| holds_a_chunk(m))
        .count()
}

#[test]
fn removing_a_file_deletes_its_messages() {
    let (mut f, discord) = with_discord(1);
    f.drive.put("/big", &common::content(2)[..]).unwrap();
    assert_eq!(chunk_messages(&discord), 2);

    f.drive.rm("/big").unwrap();

    assert_eq!(chunk_messages(&discord), 0);
}

#[test]
fn an_upload_discord_took_but_never_confirmed_is_still_deleted() {
    let (mut f, discord) = with_discord(1);
    discord.lose_next_upload_reply();

    let put = f.drive.put("/file", &b"data"[..]);

    assert!(put.is_err());
    assert_eq!(chunk_messages(&discord), 0);
}

#[test]
fn rate_limited_uploads_wait_and_succeed() {
    let (mut f, discord) = with_discord(1);
    discord.rate_limit_next(4);

    f.drive.put("/file", &b"data"[..]).unwrap();

    assert_eq!(discord.rate_limited(), 4);
    assert_eq!(discord.ignored_limits(), 0, "retried before retry_after");
    assert_eq!(get(&f, "/file"), b"data");
}

#[test]
fn an_upload_rate_limited_five_times_running_fails() {
    let (mut f, discord) = with_discord(1);
    discord.rate_limit_next(5);

    assert!(f.drive.put("/file", &b"data"[..]).is_err());
}

#[test]
fn requests_wait_for_an_empty_rate_limit_bucket_to_refill() {
    let (mut f, discord) = with_discord(1);
    discord.use_buckets(2);

    f.drive.put("/big", &common::content(3)[..]).unwrap();

    assert_eq!(get(&f, "/big"), common::content(3));
    assert_eq!(discord.ignored_limits(), 0);
}

#[test]
fn a_read_does_not_wait_for_the_upload_rate_limit() {
    use std::time::{Duration, Instant};
    let (mut f, discord) = with_discord(1);
    f.drive.put("/small", &b"small"[..]).unwrap();
    // One request per route, then a long wait: the next upload spends
    // posting's bucket (#280).
    discord.use_buckets_refilling(1, Duration::from_secs(3));
    f.drive.put("/other", &b"other"[..]).unwrap();

    let started = Instant::now();
    assert_eq!(get(&f, "/small"), b"small");

    let took = started.elapsed();
    assert!(took < Duration::from_secs(2), "the read waited {took:?}");
    assert_eq!(discord.ignored_limits(), 0);
}

fn restore(f: &Fixture, login: zenkumo_core::Login) -> zenkumo_core::Result<zenkumo_core::Drive> {
    zenkumo_core::Drive::restore(
        &f.dir("restored"),
        &zenkumo_core::RestoreOptions {
            passphrase: "correct horse".into(),
            login,
        },
    )
    .map(|(drive, _)| drive)
}

#[test]
fn the_drive_restores_from_a_discord_account() {
    let (mut f, discord) = with_discord(1);
    f.drive.put("/file", &b"data"[..]).unwrap();
    f.drive.put("/second", &b"more"[..]).unwrap();

    let drive = restore(&f, discord.login()).unwrap();

    let mut out = Vec::new();
    drive.get("/second", &mut out).unwrap();
    assert_eq!(out, b"more");
}

#[test]
fn the_drive_restores_when_the_pins_take_many_pages() {
    let (mut f, discord) = with_discord(1);
    f.drive.put("/file", &b"data"[..]).unwrap();
    f.drive.put("/second", &b"more"[..]).unwrap();
    discord.set_pins_page(1);

    let drive = restore(&f, discord.login()).unwrap();

    let mut out = Vec::new();
    drive.get("/second", &mut out).unwrap();
    assert_eq!(out, b"more");
}

fn pinned_names(discord: &FakeDiscord) -> Vec<String> {
    let mut names: Vec<_> = discord
        .messages()
        .into_iter()
        .filter(|m| m.pinned)
        .map(|m| m.filename)
        .collect();
    names.sort();
    names
}

#[test]
fn a_channel_keeps_two_pins_however_many_snapshots() {
    let (mut f, discord) = with_discord(1);
    // More than the snapshots kept.
    for n in 0..5 {
        f.drive.put(&format!("/{n}"), &b"data"[..]).unwrap();
    }

    assert_eq!(
        pinned_names(&discord),
        ["zenkumo-owner", "zenkumo-snapshots"]
    );
    let parts = discord
        .messages()
        .into_iter()
        .filter(|m| m.filename.starts_with("zenkumo-snapshot-"))
        .count();
    assert_eq!(parts, 3, "one part for each snapshot kept");
}

#[test]
fn pins_an_older_zenkumo_left_go_on_the_next_snapshot() {
    let (mut f, discord) = with_discord(1);
    discord.post_pinned("zenkumo-snapshot-0");
    discord.post_pinned("zenkumo-snapshot-0-0");
    discord.chat(1);

    f.drive.put("/file", &b"data"[..]).unwrap();

    assert_eq!(
        pinned_names(&discord),
        ["zenkumo-owner", "zenkumo-snapshots"]
    );
    assert!(
        discord.messages().iter().any(|m| m.filename == "cat.png"),
        "someone else's message stays"
    );
}

#[test]
fn a_snapshot_never_rewrites_the_owner_marker() {
    let (mut f, discord) = with_discord(1);
    let marker = || {
        discord
            .messages()
            .into_iter()
            .find(|m| m.filename == "zenkumo-owner")
            .unwrap()
            .id
    };
    let before = marker();

    f.drive.put("/file", &b"data"[..]).unwrap();
    f.drive.snapshot().unwrap();

    assert_eq!(marker(), before);
}

#[test]
fn a_discord_channel_owned_by_another_instance_is_refused() {
    let (_f, discord) = with_discord(1);
    let mut other = Fixture::new(1);

    let added = other.drive.add_storage_account(
        NewStorageAccount::new("d", discord.login()),
        zenkumo_core::Takeover::Refuse,
    );

    assert!(matches!(
        added,
        Err(zenkumo_core::Error::OwnedByAnotherInstance { .. })
    ));
}

fn add(f: &mut Fixture, login: zenkumo_core::Login) -> zenkumo_core::Result<()> {
    f.drive.add_storage_account(
        NewStorageAccount::new("d", login),
        zenkumo_core::Takeover::Refuse,
    )
}

#[test]
fn a_wrong_bot_token_is_refused_when_adding() {
    let discord = FakeDiscord::start();
    let mut f = Fixture::new(1);

    let added = add(
        &mut f,
        discord.login_to(zenkumo_core::testing::CHANNEL, "wrong"),
    );

    let message = added.unwrap_err().to_string();
    assert!(message.contains("bot token"), "{message}");
}

#[test]
fn a_channel_the_bot_cannot_reach_is_refused_when_adding() {
    let discord = FakeDiscord::start();
    let mut f = Fixture::new(1);

    let added = add(
        &mut f,
        discord.login_to("999", zenkumo_core::testing::TOKEN),
    );

    assert!(added.is_err());
    assert!(f.drive.storage_accounts().unwrap_or_default().is_empty());
}

#[test]
fn a_discord_account_is_unlimited() {
    let (f, _discord) = with_discord(1);

    let accounts = f.drive.storage_accounts().unwrap();

    assert_eq!(accounts[0].provider, "discord");
    assert_eq!(accounts[0].room, None);
}

/// Against real Discord: runs only when `ZENKUMO_DISCORD_TOKEN` and
/// `ZENKUMO_DISCORD_CHANNEL` name a bot and a channel it may use. It leaves
/// the channel as it found it.
/// The real Discord login, if `ZENKUMO_DISCORD_TOKEN` and
/// `ZENKUMO_DISCORD_CHANNEL` are set.
fn live_login() -> Option<zenkumo_core::Login> {
    let (Ok(token), Ok(channel)) = (
        std::env::var("ZENKUMO_DISCORD_TOKEN"),
        std::env::var("ZENKUMO_DISCORD_CHANNEL"),
    ) else {
        eprintln!("skipped: set ZENKUMO_DISCORD_TOKEN and ZENKUMO_DISCORD_CHANNEL to run");
        return None;
    };
    Some(zenkumo_core::Login::discord(
        zenkumo_core::BotToken(token),
        channel,
    ))
}

#[test]
fn live_discord_round_trip() {
    let Some(login) = live_login() else { return };
    let mut f = Fixture::new(1);
    f.add(NewStorageAccount::new("live", login));
    let content = common::content(2);

    f.drive.put("/big", &content[..]).unwrap();
    assert_eq!(get(&f, "/big"), content);
    f.drive.rm("/big").unwrap();
    f.drive
        .remove_storage_account("live", zenkumo_core::Removal::Force)
        .unwrap();
}

/// Run with `ZENKUMO_DISCORD_LIVE_DAY=start`, then with `check` a day
/// later, once the download links have expired: the Drive is restored from
/// the channel alone, its file read back, and the account removed.
#[test]
fn live_discord_files_read_back_a_day_later() {
    let Ok(phase) = std::env::var("ZENKUMO_DISCORD_LIVE_DAY") else {
        eprintln!("skipped: set ZENKUMO_DISCORD_LIVE_DAY to start or check");
        return;
    };
    let Some(login) = live_login() else { return };
    let content = common::content(2);
    let f = Fixture::new(1);
    match phase.as_str() {
        "start" => {
            let mut f = f;
            f.add(NewStorageAccount::new("live", login));
            f.drive.put("/big", &content[..]).unwrap();
        }
        "check" => {
            let mut drive = restore(&f, login).unwrap();
            let mut out = Vec::new();
            drive.get("/big", &mut out).unwrap();
            assert_eq!(out, content);
            drive.rm("/big").unwrap();
            drive
                .remove_storage_account("live", zenkumo_core::Removal::Force)
                .unwrap();
        }
        other => panic!("ZENKUMO_DISCORD_LIVE_DAY is start or check, not {other}"),
    }
}

#[test]
fn a_bot_that_may_not_pin_is_refused_when_adding() {
    let discord = FakeDiscord::start();
    discord.deny_pins();
    let mut f = Fixture::new(1);

    let added = add(&mut f, discord.login());

    let message = added.unwrap_err().to_string();
    assert!(message.contains("pin messages"), "{message}");
    assert!(discord.messages().is_empty(), "{:?}", discord.messages());
}

#[test]
fn a_snapshot_that_cannot_be_pinned_leaves_no_message() {
    let (mut f, discord) = with_discord(1);
    let before = discord.messages();
    discord.deny_pins();

    f.drive.snapshot().unwrap_err();

    assert_eq!(discord.messages(), before);
}

#[test]
fn a_file_reads_back_after_others_post_in_the_channel() {
    let (mut f, discord) = with_discord(1);
    f.drive.put("/file", &b"data"[..]).unwrap();

    discord.chat(150);

    assert_eq!(get(&f, "/file"), b"data");
}

#[test]
fn scrub_finds_a_chunk_whose_message_was_deleted() {
    let (mut f, discord) = with_discord(1);
    f.drive.put("/file", &b"data"[..]).unwrap();
    let chunk = discord.messages().into_iter().find(holds_a_chunk).unwrap();

    discord.delete(&chunk.id);

    let report = f.drive.scrub().unwrap();
    assert_eq!((report.missing, report.skipped), (1, 0));
}

#[test]
fn a_takeover_whose_old_marker_would_not_delete_still_stops_the_old_owner() {
    let (f, discord) = with_discord(1);
    let mut other = Fixture::new(1);
    let marker = discord
        .messages()
        .into_iter()
        .find(|m| m.filename == common::OWNER_MARKER)
        .unwrap();
    discord.refuse_to_delete(&marker.id);
    other
        .drive
        .add_storage_account(
            NewStorageAccount::new("d", discord.login()),
            zenkumo_core::Takeover::Allow,
        )
        .unwrap();

    let accounts = f.drive.storage_accounts().unwrap();

    assert_eq!(
        accounts[0].state,
        zenkumo_core::StorageAccountState::TakenOver
    );
}

#[test]
fn removing_a_file_deletes_its_messages_after_others_post_in_the_channel() {
    let (mut f, discord) = with_discord(1);
    f.drive.put("/file", &b"data"[..]).unwrap();
    discord.chat(150);

    f.drive.rm("/file").unwrap();

    assert_eq!(chunk_messages(&discord), 150, "only the chat is left");
}

#[test]
fn draining_a_discord_account_deletes_its_messages() {
    let (mut f, discord) = with_discord(1);
    f.add_local("a");
    f.drive.put("/file", &b"data"[..]).unwrap();
    assert_eq!(chunk_messages(&discord), 1);
    discord.chat(150);

    f.drive
        .remove_storage_account("d", zenkumo_core::Removal::Drain)
        .unwrap();

    assert_eq!(chunk_messages(&discord), 150, "only the chat is left");
    assert_eq!(get(&f, "/file"), b"data");
}

#[test]
fn force_removing_a_discord_account_deletes_its_messages() {
    let (mut f, discord) = with_discord(2);
    f.add_local("a");
    f.drive.put("/file", &b"data"[..]).unwrap();
    assert_eq!(chunk_messages(&discord), 1);
    discord.chat(150);

    f.drive
        .remove_storage_account("d", zenkumo_core::Removal::Force)
        .unwrap();

    assert_eq!(chunk_messages(&discord), 150, "only the chat is left");
}

#[test]
fn pinning_leaves_no_notice_in_the_channel() {
    let (mut f, discord) = with_discord(1);
    f.drive.put("/a", &b"a"[..]).unwrap();
    f.drive.put("/b", &b"b"[..]).unwrap();

    let notices = discord.messages().iter().filter(|m| m.notice).count();
    assert_eq!(notices, 0, "Discord's pin notices are deleted");
}

#[test]
fn a_chunks_replicas_upload_at_once() {
    let (one, two) = (FakeDiscord::start(), FakeDiscord::start());
    let mut f = Fixture::new(2);
    f.add(NewStorageAccount::new("one", one.login()));
    f.add(NewStorageAccount::new("two", two.login()));

    // Each Replica is held on its way: both are only if they go at once.
    let held = [one.hold_upload("", 1), two.hold_upload("", 1)];
    std::thread::scope(|scope| {
        let put = scope.spawn(|| f.drive.put("/file", &b"data"[..]));
        let (reached, waited) = std::sync::mpsc::channel();
        scope.spawn(move || {
            for h in &held {
                h.wait_until_reached();
            }
            let _ = reached.send(held);
        });
        // Each wait gives up after a while, releasing both.
        let held = waited.recv().expect("one Replica waited for the other");
        drop(held);
        put.join().unwrap().unwrap();
    });

    assert_eq!(get(&f, "/file"), b"data");
}

/// A Fixture whose account `d` is a category of `channels` channels the
/// bot made in the fake's server.
fn with_discord_server(channels: u32) -> (Fixture, FakeDiscord) {
    let discord = FakeDiscord::start();
    let mut f = Fixture::new(1);
    f.add(NewStorageAccount::new(
        "d",
        discord.login_to_server(channels),
    ));
    (f, discord)
}

#[test]
fn adding_a_discord_server_makes_a_private_category_of_channels() {
    let (_f, discord) = with_discord_server(4);

    let channels = discord.channels_in("d");

    let names: Vec<_> = channels.iter().map(|c| c.name.as_str()).collect();
    assert_eq!(names, ["zenkumo-1", "zenkumo-2", "zenkumo-3", "zenkumo-4"]);
    for channel in &channels {
        let overwrites = discord.overwrites(&channel.id);
        let everyone = overwrites
            .as_array()
            .unwrap()
            .iter()
            .find(|o| o["id"] == zenkumo_core::testing::GUILD)
            .unwrap();
        assert_eq!(everyone["deny"], "1024", "{overwrites}");
    }
}

#[test]
fn chunks_spread_over_the_categorys_channels() {
    let (mut f, discord) = with_discord_server(4);
    let content = common::content(8);

    f.drive.put("/big", &content[..]).unwrap();

    let mut used: Vec<_> = discord
        .messages()
        .into_iter()
        .filter(holds_a_chunk)
        .map(|m| m.channel)
        .collect();
    used.sort();
    used.dedup();
    assert_eq!(used.len(), 4, "{used:?}");
    assert_eq!(get(&f, "/big"), content);
}

#[test]
fn removing_a_file_deletes_its_messages_in_every_channel() {
    let (mut f, discord) = with_discord_server(4);
    f.drive.put("/big", &common::content(8)[..]).unwrap();

    f.drive.rm("/big").unwrap();

    assert_eq!(chunk_messages(&discord), 0);
}

#[test]
fn a_bot_that_may_not_make_channels_is_refused_when_adding() {
    let discord = FakeDiscord::start();
    discord.deny_manage_channels();
    let mut f = Fixture::new(1);

    let added = add(&mut f, discord.login_to_server(4));

    let message = added.unwrap_err().to_string();
    assert!(message.contains("Manage Channels"), "{message}");
}

#[test]
fn a_category_of_the_same_name_is_taken_over_not_made_again() {
    let (_f, discord) = with_discord_server(4);
    let before = discord.channels_in("d");
    let mut other = Fixture::new(1);

    other
        .drive
        .add_storage_account(
            NewStorageAccount::new("d", discord.login_to_server(4)),
            zenkumo_core::Takeover::Allow,
        )
        .unwrap();

    assert_eq!(discord.channels_in("d"), before);
}

#[test]
fn the_drive_restores_from_a_categorys_home_channel() {
    let (mut f, discord) = with_discord_server(4);
    let content = common::content(8);
    f.drive.put("/big", &content[..]).unwrap();
    f.drive.snapshot().unwrap();
    let home = discord.channels_in("d")[0].id.clone();

    let drive = restore(&f, discord.login_to(&home, zenkumo_core::testing::TOKEN)).unwrap();

    let mut out = Vec::new();
    drive.get("/big", &mut out).unwrap();
    assert_eq!(out, content);
}

#[test]
fn a_restored_drive_still_spreads_over_the_category() {
    let (mut f, discord) = with_discord_server(4);
    f.drive.put("/file", &b"data"[..]).unwrap();
    f.drive.snapshot().unwrap();
    let home = discord.channels_in("d")[0].id.clone();
    let mut drive = restore(&f, discord.login_to(&home, zenkumo_core::testing::TOKEN)).unwrap();
    let before = discord.messages().len();

    drive.put("/big", &common::content(8)[..]).unwrap();

    let mut used: Vec<_> = discord.messages()[before..]
        .iter()
        .filter(|m| holds_a_chunk(m))
        .map(|m| m.channel.clone())
        .collect();
    used.sort();
    used.dedup();
    assert_eq!(used.len(), 4, "{used:?}");
}

#[test]
fn force_removing_a_category_account_deletes_its_messages_but_not_its_channels() {
    let discord = FakeDiscord::start();
    let mut f = Fixture::new(2);
    f.add(NewStorageAccount::new("d", discord.login_to_server(4)));
    f.add_local("a");
    f.drive.put("/big", &common::content(8)[..]).unwrap();
    assert_eq!(chunk_messages(&discord), 8);

    f.drive
        .remove_storage_account("d", zenkumo_core::Removal::Force)
        .unwrap();

    assert_eq!(chunk_messages(&discord), 0);
    assert_eq!(discord.channels_in("d").len(), 4);
}

/// The channels in `d` holding a Chunk.
fn channels_used(discord: &FakeDiscord) -> Vec<String> {
    let mut used: Vec<_> = discord
        .messages()
        .into_iter()
        .filter(holds_a_chunk)
        .map(|m| m.channel)
        .collect();
    used.sort();
    used.dedup();
    used
}

/// Moves every Chunk off the channels being retired, as upkeep does.
fn move_all(f: &mut Fixture) -> Option<zenkumo_core::MoveReport> {
    let mut moving = f.drive.begin_move().unwrap()?;
    while f.drive.move_step(&mut moving).unwrap() {}
    Some(f.drive.finish_move(moving))
}

#[test]
fn raising_the_channels_makes_more_and_chunks_spread_over_them() {
    let (mut f, discord) = with_discord_server(1);

    f.drive.set_channels("d", 3).unwrap();
    f.drive.put("/big", &common::content(8)[..]).unwrap();

    let names: Vec<_> = discord
        .channels_in("d")
        .into_iter()
        .map(|c| c.name)
        .collect();
    assert_eq!(names, ["zenkumo-1", "zenkumo-2", "zenkumo-3"]);
    assert_eq!(channels_used(&discord).len(), 3);
    assert!(!f.drive.move_pending());
}

#[test]
fn lowering_the_channels_moves_every_chunk_home_then_deletes_the_rest() {
    let (mut f, discord) = with_discord_server(3);
    let (big, small) = (common::content(8), b"small".to_vec());
    f.drive.put("/big", &big[..]).unwrap();
    f.drive.put("/small", &small[..]).unwrap();
    f.drive.snapshot().unwrap();
    assert_eq!(channels_used(&discord).len(), 3);
    let home = discord.channels_in("d")[0].id.clone();

    f.drive.set_channels("d", 1).unwrap();
    // Channels being retired take no new Chunks.
    let before = discord.messages().len();
    f.drive.put("/later", &common::content(4)[..]).unwrap();
    assert!(
        discord.messages()[before..]
            .iter()
            .filter(|m| holds_a_chunk(m))
            .all(|m| m.channel == home)
    );
    assert!(f.drive.move_pending());
    let report = move_all(&mut f).unwrap();

    assert_eq!(report.channels, 2);
    assert_eq!(report.moved, 6, "{report:?}");
    let left = discord.channels_in("d");
    assert_eq!(left.len(), 1);
    assert_eq!(left[0].id, home);
    assert_eq!(channels_used(&discord), [home]);
    assert_eq!(get(&f, "/big"), big);
    assert_eq!(get(&f, "/small"), small);
    assert_eq!(get(&f, "/later"), common::content(4));
    assert!(!f.drive.move_pending());
    assert!(move_all(&mut f).is_none());
}

#[test]
fn a_move_cut_short_carries_on_where_it_was() {
    let (mut f, discord) = with_discord_server(3);
    let big = common::content(8);
    f.drive.put("/big", &big[..]).unwrap();
    let home = discord.channels_in("d")[0].id.clone();
    let off_home = discord
        .messages()
        .iter()
        .filter(|m| holds_a_chunk(m) && m.channel != home)
        .count() as u64;
    f.drive.set_channels("d", 1).unwrap();
    let mut moving = f.drive.begin_move().unwrap().unwrap();
    f.drive.move_step(&mut moving).unwrap();
    f.drive.move_step(&mut moving).unwrap();
    drop(moving);

    let report = move_all(&mut f).unwrap();

    assert_eq!(report.moved, off_home - 2, "{report:?}");
    assert_eq!(discord.channels_in("d").len(), 1);
    assert_eq!(get(&f, "/big"), big);
}

#[test]
fn raising_the_channels_again_takes_back_those_being_retired() {
    let (mut f, discord) = with_discord_server(3);
    let before = discord.channels_in("d");
    f.drive.set_channels("d", 1).unwrap();

    f.drive.set_channels("d", 3).unwrap();

    assert!(!f.drive.move_pending());
    assert_eq!(discord.channels_in("d"), before);
}

#[test]
fn a_discord_account_has_1_to_500_channels() {
    let (mut f, _discord) = with_discord_server(1);

    for wrong in [0, 501] {
        let message = f.drive.set_channels("d", wrong).unwrap_err().to_string();
        assert!(message.contains("1 to 500"), "{message}");
    }
}

/// Puts each of `files` at once, as an Instance does: once all are
/// prepared, the uploads start together, outside the Drive.
fn put_at_once(f: &mut Fixture, files: &[(String, Vec<u8>)]) {
    let drive = std::sync::Mutex::new(&mut f.drive);
    let prepared = std::sync::Barrier::new(files.len());
    std::thread::scope(|scope| {
        for (path, data) in files {
            let (drive, prepared) = (&drive, &prepared);
            scope.spawn(move || {
                let (mut put, upload) = {
                    let mut d = drive.lock().unwrap();
                    let mut put = d.begin_put(path).unwrap();
                    let upload = d.prepare_chunk(&mut put, data.len()).unwrap();
                    (put, upload)
                };
                prepared.wait();
                let done = upload.run(data);
                let mut d = drive.lock().unwrap();
                d.record_chunk(&mut put, done).unwrap();
                d.finish_put(put).unwrap();
            });
        }
    });
}

fn small_files(n: usize) -> Vec<(String, Vec<u8>)> {
    (0..n)
        .map(|i| (format!("/file-{i}"), format!("content {i}").into_bytes()))
        .collect()
}

#[test]
fn small_files_put_at_once_share_messages() {
    let (mut f, discord) = with_discord(1);
    discord.set_latency(std::time::Duration::from_millis(100));
    let files = small_files(30);

    put_at_once(&mut f, &files);

    let messages = chunk_messages(&discord);
    assert!(messages < 30, "{messages} messages for 30 files");
    assert!(
        discord
            .messages()
            .iter()
            .any(|m| holds_a_chunk(m) && m.filenames.len() > 1),
        "some message holds more than one Chunk"
    );
    discord.set_latency(std::time::Duration::ZERO);
    for (path, data) in &files {
        assert_eq!(&get(&f, path), data, "{path}");
    }
}

#[test]
fn a_shared_message_is_deleted_only_with_its_last_chunk() {
    let (mut f, discord) = with_discord(1);
    discord.set_latency(std::time::Duration::from_millis(100));
    let files = small_files(30);
    put_at_once(&mut f, &files);
    discord.set_latency(std::time::Duration::ZERO);
    let (kept, gone) = files.split_last().unwrap();

    for (path, _) in gone {
        f.drive.rm(path).unwrap();
    }

    assert_eq!(chunk_messages(&discord), 1, "the kept file's message stays");
    assert_eq!(&get(&f, &kept.0), &kept.1);
    assert_eq!(f.drive.garbage_left().unwrap(), 0);

    f.drive.rm(&kept.0).unwrap();

    assert_eq!(chunk_messages(&discord), 0);
    assert_eq!(f.drive.garbage_left().unwrap(), 0);
}

#[test]
fn small_files_put_at_once_share_messages_over_a_category() {
    // Posting is limited across channels, so eight uploads over four
    // channels still wait and share (#296).
    let (mut f, discord) = with_discord_server(4);
    discord.set_latency(std::time::Duration::from_millis(100));
    let files = small_files(8);

    put_at_once(&mut f, &files);

    let messages = chunk_messages(&discord);
    assert!(messages < 8, "{messages} messages for 8 files");
    discord.set_latency(std::time::Duration::ZERO);
    for (path, data) in &files {
        assert_eq!(&get(&f, path), data, "{path}");
    }
}

#[test]
fn full_chunks_waiting_share_messages_of_at_most_three() {
    // Full Chunks waiting go up together, but no more than three fit a
    // message of 25 MiB (#295). How they split depends on how many wait
    // when each post begins.
    let (mut f, discord) = with_discord_server(4);
    let full = common::content(2)[..zenkumo_core::CHUNK_SIZE].to_vec();
    let files: Vec<(String, Vec<u8>)> = (0..5)
        .map(|i| (format!("/full-{i}"), full.clone()))
        .collect();

    upload_at_once(
        &mut f,
        &files,
        || discord.set_latency(std::time::Duration::from_millis(1500)),
        || discord.set_latency(std::time::Duration::ZERO),
    );

    let sizes: Vec<usize> = discord
        .messages()
        .iter()
        .filter(|m| holds_a_chunk(m))
        .map(|m| m.filenames.len())
        .collect();
    assert!(sizes.len() < 5, "5 Chunks in {sizes:?}");
    assert!(sizes.iter().all(|&n| n <= 3), "5 Chunks in {sizes:?}");
    assert_eq!(get(&f, "/full-4"), full);
}

#[test]
fn uploads_at_once_share_owner_marker_checks() {
    // Discord answers a channel's pins about once a second, so a check
    // each would hold uploads to one a second (#295, #296).
    let (mut f, discord) = with_discord_server(4);
    let before = std::cell::Cell::new(0);
    let listings = std::cell::Cell::new(0);
    upload_at_once(
        &mut f,
        &small_files(8),
        || {
            discord.set_latency(std::time::Duration::from_millis(100));
            before.set(discord.pin_listings());
        },
        || {
            listings.set(discord.pin_listings() - before.get());
            discord.set_latency(std::time::Duration::ZERO);
        },
    );
    let listings = listings.get();
    assert!(listings < 8, "{listings} pin listings for 8 Chunks");
}

/// Puts `files` of a Chunk each, uploading their Chunks at once: `begin`
/// runs once all are prepared, and `uploaded` once all are uploaded, before
/// the puts finish.
fn upload_at_once(
    f: &mut Fixture,
    files: &[(String, Vec<u8>)],
    begin: impl FnOnce(),
    uploaded: impl FnOnce(),
) {
    let uploads: Vec<_> = files
        .iter()
        .map(|(path, data)| {
            let mut put = f.drive.begin_put(path).unwrap();
            let upload = f.drive.prepare_chunk(&mut put, data.len()).unwrap();
            (put, upload, data)
        })
        .collect();
    begin();
    let done: Vec<_> = std::thread::scope(|scope| {
        let running: Vec<_> = uploads
            .into_iter()
            .map(|(put, upload, data)| (put, scope.spawn(move || upload.run(data))))
            .collect();
        running
            .into_iter()
            .map(|(put, run)| (put, run.join().unwrap()))
            .collect()
    });
    uploaded();
    for (mut put, uploaded) in done {
        f.drive.record_chunk(&mut put, uploaded).unwrap();
        f.drive.finish_put(put).unwrap();
    }
}

#[test]
fn owner_marker_checks_download_the_marker_once() {
    // The pins are listed each check, but an unchanged marker's bytes are
    // kept: a download each check slowed every upload (#296).
    let (mut f, discord) = with_discord_server(1);
    let mut downloads = Vec::new();
    for (path, data) in small_files(3) {
        let mut put = f.drive.begin_put(&path).unwrap();
        let upload = f.drive.prepare_chunk(&mut put, data.len()).unwrap();
        let before = discord.downloads();
        let uploaded = upload.run(&data);
        downloads.push(discord.downloads() - before);
        f.drive.record_chunk(&mut put, uploaded).unwrap();
        f.drive.finish_put(put).unwrap();
    }
    assert_eq!(
        downloads[1..],
        [0, 0],
        "downloads per upload: {downloads:?}"
    );
}
