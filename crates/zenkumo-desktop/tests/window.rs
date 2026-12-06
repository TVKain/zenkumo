//! The window, driven headless through its controls against a real
//! Instance.

mod common;

use std::sync::{Arc, Mutex};
use std::time::Duration;

use common::{Instance, PASSPHRASE, Relay, instance, instance_with_files, unlocked_then_restarted};
use gpui_kit::test::{TestAppContextExt, TestWindowExt};
use gpui_kit::{
    AnyWindowHandle, AppContext, Bounds, ExternalPaths, FileDropEvent, Modifiers, Point,
    ScrollDelta, TestAppContext, VisualTestContext, WindowBounds, WindowOptions, px, size,
};
use zenkumo_desktop::autostart::Autostart;
use zenkumo_desktop::mount::{ALLOW_BASIC_AUTH, Command, Os, Runner};
use zenkumo_desktop::remember::{Remembered, Settings};
use zenkumo_desktop::theme::ThemeChoice;
use zenkumo_desktop::ui::{LaunchAtLogin, PAGE_KEYS, ZenkumoApp};

/// Long enough for a real round trip to the Instance.
const PATIENCE: Duration = Duration::from_secs(30);

/// Remembers `instance` and its Sign-in secret, or nothing.
fn remembered(instance: &Instance, signed_in: bool) -> Remembered {
    let settings = Settings::at(instance.dir.path().join("desktop.json"));
    let r = Remembered::for_this_run(settings, None);
    if signed_in {
        r.signed_in(None, common::OWNER, &instance.address, &instance.token)
            .unwrap();
    }
    r
}

/// The address of the one Instance remembered in `instance`'s folder.
fn kept_address(instance: &Instance) -> Option<zenkumo_desktop::sign_in::InstanceAddress> {
    let settings = Settings::at(instance.dir.path().join("desktop.json"));
    let kept = settings.instances();
    assert!(kept.len() <= 1, "one Instance at most: {kept:?}");
    kept.into_iter().next().map(|k| k.address)
}

/// How often the app looks at the Instance in these tests.
const POLL: Duration = Duration::from_secs(2);

/// How long an App Password put on the clipboard for Finder stays there in
/// these tests.
const CLIPBOARD: Duration = Duration::from_secs(3);

/// Remembers the Instance at `url`, with `instance`'s Sign-in secret.
fn remembered_at(instance: &Instance, url: &str) -> Remembered {
    let mut address = instance.address.clone();
    url.clone_into(&mut address.url);
    let r = remembered(instance, false);
    r.signed_in(None, common::OWNER, &address, &instance.token)
        .unwrap();
    r
}

fn open(cx: &mut TestAppContext, remembered: Remembered) -> AnyWindowHandle {
    open_with(cx, remembered, |app| app)
}

/// Opens the window, looking at the Instance every `every`.
fn open_polling(
    cx: &mut TestAppContext,
    remembered: Remembered,
    every: Duration,
) -> AnyWindowHandle {
    open_custom(cx, remembered, every, |app| app)
}

/// Opens the window with `tweak` applied to the app.
fn open_with(
    cx: &mut TestAppContext,
    remembered: Remembered,
    tweak: impl FnOnce(ZenkumoApp) -> ZenkumoApp + 'static,
) -> AnyWindowHandle {
    open_custom(cx, remembered, POLL, tweak)
}

/// Opens the window, looking at the Instance every `every`, with `tweak`
/// applied to the app.
fn open_custom(
    cx: &mut TestAppContext,
    remembered: Remembered,
    every: Duration,
    tweak: impl FnOnce(ZenkumoApp) -> ZenkumoApp + 'static,
) -> AnyWindowHandle {
    cx.update(gpui_kit::init);
    cx.update(|cx| {
        let options = WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(Bounds {
                origin: Point::default(),
                size: size(px(960.), px(640.)),
            })),
            ..WindowOptions::default()
        };
        gpui_kit::open_window(options, cx, |window, cx| {
            cx.new(|cx| tweak(ZenkumoApp::new(remembered, window, cx).polling_every(every)))
        })
        .expect("open the window")
        .0
    })
}

async fn wait_for_id(cx: &mut TestAppContext, window: AnyWindowHandle, id: &'static str) {
    cx.wait_for(window, PATIENCE, |window, _| window.try_find(id).is_some())
        .await;
}

/// Waits for the Files page, which the app opens on, then goes to the
/// Overview and waits for it to load.
async fn on_overview(cx: &mut TestAppContext, window: AnyWindowHandle) {
    wait_for_id(cx, window, "files").await;
    press(cx, window, PAGE_KEYS[1]);
    wait_for_id(cx, window, "replication-factor").await;
}

fn type_into(cx: &mut TestAppContext, window: AnyWindowHandle, id: &'static str, text: &str) {
    cx.update_window(window, |_, window, cx| {
        window.click(id, cx);
        window.input(text, cx);
    })
    .unwrap();
}

/// Scrolls the page to its end.
fn scroll_down(cx: &mut TestAppContext, window: AnyWindowHandle) {
    scroll_by(cx, window, 5000.);
}

/// Scrolls the page down by `pixels`.
fn scroll_by(cx: &mut TestAppContext, window: AnyWindowHandle, pixels: f32) {
    cx.update_window(window, |_, window, cx| {
        window.scroll(
            "page",
            ScrollDelta::Pixels(Point::new(px(0.), px(-pixels))),
            cx,
        );
    })
    .unwrap();
}

fn click(cx: &mut TestAppContext, window: AnyWindowHandle, id: &'static str) {
    cx.update_window(window, |_, window, cx| window.click(id, cx))
        .unwrap();
}

fn double_click(cx: &mut TestAppContext, window: AnyWindowHandle, id: &'static str) {
    cx.update_window(window, |_, window, cx| window.double_click(id, cx))
        .unwrap();
}

fn exists(cx: &mut TestAppContext, window: AnyWindowHandle, id: &'static str) -> bool {
    cx.update_window(window, |_, window, cx| {
        window.render_frame(cx);
        window.try_find(id).is_some()
    })
    .unwrap()
}

fn press(cx: &mut TestAppContext, window: AnyWindowHandle, key: &str) {
    cx.update_window(window, |_, window, cx| window.press(key, cx))
        .unwrap();
}

fn label(cx: &mut TestAppContext, window: AnyWindowHandle, id: &'static str) -> String {
    cx.update_window(window, |_, window, _| {
        window.find(id).label().unwrap_or_default().to_owned()
    })
    .unwrap()
}

#[gpui_kit::test]
async fn unlocking_then_the_overview_shows_the_drive(cx: &mut TestAppContext) {
    let instance = instance(false);
    let window = open(cx, remembered(&instance, true));

    wait_for_id(cx, window, "passphrase").await;
    type_into(cx, window, "passphrase", PASSPHRASE);
    click(cx, window, "unlock");

    on_overview(cx, window).await;
    assert_eq!(
        label(cx, window, "replication-factor"),
        "Replication Factor: 1"
    );
    assert_eq!(
        label(cx, window, "under-replicated"),
        "Under-replicated files: 0"
    );
}

#[gpui_kit::test]
async fn a_wrong_passphrase_is_said_next_to_the_field(cx: &mut TestAppContext) {
    let instance = instance(false);
    let window = open(cx, remembered(&instance, true));

    wait_for_id(cx, window, "passphrase").await;
    type_into(cx, window, "passphrase", "wrong");
    click(cx, window, "unlock");

    wait_for_id(cx, window, "passphrase-error").await;
    assert_eq!(
        label(cx, window, "passphrase-error"),
        "That is not this drive's Passphrase"
    );
}

#[gpui_kit::test]
async fn signing_in_remembers_the_instance_and_the_sign_in(cx: &mut TestAppContext) {
    let instance = instance(true);
    instance.add_account("a", None);
    let window = open(cx, remembered(&instance, false));

    wait_for_id(cx, window, "address").await;
    type_into(cx, window, "address", &instance.address.url);
    type_into(cx, window, "user", common::OWNER);
    type_into(cx, window, "password", common::PASSWORD);
    click(cx, window, "sign-in");

    on_overview(cx, window).await;
    assert_eq!(kept_address(&instance), Some(instance.address.clone()));
    assert_eq!(
        label(cx, window, "health"),
        "Health: Healthy: nothing needs you"
    );
}

#[gpui_kit::test]
async fn the_owner_is_made_with_the_instances_setup_code(cx: &mut TestAppContext) {
    let (instance, code) = common::new_instance();
    let window = open(cx, remembered(&instance, false));

    wait_for_id(cx, window, "address").await;
    type_into(cx, window, "address", &instance.address.url);
    type_into(cx, window, "user", common::OWNER);
    type_into(cx, window, "password", common::PASSWORD);
    type_into(cx, window, "setup-code", &code.to_lowercase());
    // The Passphrase is asked for only once there is a Setup Code.
    scroll_down(cx, window);
    type_into(cx, window, "drive-passphrase", "a pass");
    assert_eq!(
        label(cx, window, "drive-passphrase-hint"),
        "6 of 12 characters"
    );
    type_into(cx, window, "drive-passphrase", "phrase for the drive");
    assert_eq!(
        label(cx, window, "drive-passphrase-hint"),
        "Will be accepted"
    );
    type_into(
        cx,
        window,
        "drive-passphrase-repeat",
        common::NEW_PASSPHRASE,
    );
    click(cx, window, "sign-in");

    // The first sign-in created the drive, unlocked: no Unlock screen.
    on_overview(cx, window).await;
}

#[gpui_kit::test]
async fn the_passphrase_is_asked_for_only_with_a_setup_code(cx: &mut TestAppContext) {
    let (instance, code) = common::new_instance();
    let window = open(cx, remembered(&instance, false));

    wait_for_id(cx, window, "address").await;
    assert!(!exists(cx, window, "drive-passphrase"));
    type_into(cx, window, "setup-code", &code);
    assert!(exists(cx, window, "drive-passphrase"));
    assert!(exists(cx, window, "unlock-itself"));
}

#[gpui_kit::test]
async fn a_new_owners_short_password_is_said_under_the_password_until_it_is_long_enough(
    cx: &mut TestAppContext,
) {
    let (instance, code) = common::new_instance();
    let window = open(cx, remembered(&instance, false));

    wait_for_id(cx, window, "address").await;
    type_into(cx, window, "address", &instance.address.url);
    type_into(cx, window, "user", common::OWNER);
    type_into(cx, window, "setup-code", &code);
    type_into(cx, window, "password", "short");
    assert_eq!(label(cx, window, "password-hint"), "5 of 12 characters");
    scroll_down(cx, window);
    type_into(cx, window, "drive-passphrase", common::NEW_PASSPHRASE);
    type_into(
        cx,
        window,
        "drive-passphrase-repeat",
        common::NEW_PASSPHRASE,
    );
    click(cx, window, "sign-in");

    assert_eq!(label(cx, window, "password-error"), "5 of 12 characters");
    assert!(!exists(cx, window, "setup-code-error"));

    // Checked as it is typed from now on: fixed, it clears.
    scroll_by(cx, window, -5000.);
    type_into(cx, window, "password", " but long enough now");
    assert!(!exists(cx, window, "password-error"));
    scroll_down(cx, window);
    click(cx, window, "sign-in");
    on_overview(cx, window).await;
}

#[gpui_kit::test]
async fn a_field_says_its_problem_once_it_is_left_and_clears_when_fixed(cx: &mut TestAppContext) {
    let instance = instance(true);
    let window = open(cx, remembered(&instance, false));

    wait_for_id(cx, window, "address").await;
    // GPUI says a field was left only in an active window.
    cx.update_window(window, |_, window, _| window.activate_window())
        .unwrap();
    cx.run_until_parked();
    click(cx, window, "user");
    cx.run_until_parked();
    assert!(
        !exists(cx, window, "user-error"),
        "not while first typed in"
    );

    click(cx, window, "password");
    cx.run_until_parked();
    assert!(exists(cx, window, "user-error"), "said once left");
    assert!(label(cx, window, "user-error").contains("Give your name"));
    assert!(!exists(cx, window, "password-error"), "not left yet");

    type_into(cx, window, "user", common::OWNER);
    assert!(!exists(cx, window, "user-error"));
}

#[gpui_kit::test]
async fn a_wrong_password_is_said_next_to_the_password_and_the_name_stays(cx: &mut TestAppContext) {
    let instance = instance(true);
    let window = open(cx, remembered(&instance, false));

    wait_for_id(cx, window, "address").await;
    type_into(cx, window, "address", &instance.address.url);
    type_into(cx, window, "user", common::OWNER);
    type_into(cx, window, "password", "not the password");
    click(cx, window, "sign-in");

    wait_for_id(cx, window, "password-error").await;
    assert!(label(cx, window, "password-error").contains("don't match"));

    // Only the Password is typed again, once a wrong one stops holding
    // sign-in back.
    std::thread::sleep(Duration::from_millis(1500));
    type_into(cx, window, "password", common::PASSWORD);
    click(cx, window, "sign-in");
    on_overview(cx, window).await;
}

#[gpui_kit::test]
async fn signing_out_forgets_the_instance(cx: &mut TestAppContext) {
    let instance = instance(true);
    let window = open(cx, remembered(&instance, true));

    on_overview(cx, window).await;
    click(cx, window, "sign-out");

    wait_for_id(cx, window, "address").await;
    assert_eq!(kept_address(&instance), None);
}

#[gpui_kit::test]
async fn an_unreachable_instance_is_said_and_retried(cx: &mut TestAppContext) {
    let instance = instance(true);
    let relay = Relay::to(&instance.address.url);
    // Polls far apart, so only Retry can clear the banner in time.
    let every = POLL * 4;
    let window = open_polling(cx, remembered_at(&instance, &relay.url), every);
    on_overview(cx, window).await;

    relay.cut();
    cx.wait_for(window, every * 3, |window, _| {
        window.try_find("unreachable").is_some()
    })
    .await;
    assert!(
        label(cx, window, "unreachable")
            .starts_with(&format!("Can't reach the Instance at {}", relay.url))
    );
    // What was last known stays, said to be old.
    assert_eq!(
        label(cx, window, "replication-factor"),
        "Replication Factor: 1"
    );
    assert!(label(cx, window, "as-of").starts_with("As of "));

    relay.switch(&instance.address.url);
    let before = relay.counts();
    // The banner fits the window, so Retry can be reached however long
    // the system's error is (Windows' are long, #158).
    cx.update_window(window, |_, window, _| {
        let width = window.viewport_size().width;
        for id in ["unreachable", "retry"] {
            let right = window.find(id).bounds().right();
            assert!(
                right <= width,
                "{id} ends at {right:?}, past the window's {width:?}"
            );
        }
    })
    .unwrap();
    click(cx, window, "retry");
    // Sooner than the next poll could have done it. A Windows runner takes
    // about 1.4 s.
    let clicked = std::time::Instant::now();
    while exists(cx, window, "unreachable") && clicked.elapsed() < every / 2 {
        std::thread::sleep(Duration::from_millis(50));
        cx.run_until_parked();
    }
    assert!(
        !exists(cx, window, "unreachable"),
        "after {:?}, Retry left: {:?}. Through, cut: {before:?} before Retry, {:?} after",
        clicked.elapsed(),
        label(cx, window, "unreachable"),
        relay.counts(),
    );
    assert!(!exists(cx, window, "as-of"));
}

#[gpui_kit::test]
async fn an_instance_that_restarted_locked_asks_to_unlock_again(cx: &mut TestAppContext) {
    let (instance, after_restart) = unlocked_then_restarted();
    let relay = Relay::to(&instance.address.url);
    let window = open(cx, remembered_at(&instance, &relay.url));
    on_overview(cx, window).await;

    relay.switch(&after_restart);
    wait_for_id(cx, window, "passphrase").await;
}

#[gpui_kit::test]
async fn what_needs_attention_is_said_on_the_overview(cx: &mut TestAppContext) {
    let instance = instance(true);
    instance.add_account("tiny", Some(1000));
    let window = open(cx, remembered(&instance, true));
    on_overview(cx, window).await;

    wait_for_id(cx, window, "attention-1").await;
    assert_eq!(
        label(cx, window, "attention-0"),
        "Uploads will fail: each file needs 1 Storage Account with room; 0 have room"
    );
    assert_eq!(
        label(cx, window, "attention-1"),
        "1 Storage Account is Full: new Replicas go to the others"
    );
}

/// Opens the Storage Accounts page of a signed-in, unlocked window.
async fn storage_accounts(cx: &mut TestAppContext, instance: &Instance) -> AnyWindowHandle {
    let window = open(cx, remembered(instance, true));
    on_overview(cx, window).await;
    // The sidebar numbers its items: menu 0, item 1.
    cx.update_window(window, |_, window, cx| {
        window.within("sidebar").click("0-2", cx);
    })
    .unwrap();
    wait_for_id(cx, window, "add-account").await;
    window
}

async fn wait_for_label(
    cx: &mut TestAppContext,
    window: AnyWindowHandle,
    id: &'static str,
    wanted: impl Fn(&str) -> bool,
) {
    cx.wait_for(window, PATIENCE, |window, _| {
        window
            .try_find(id)
            .and_then(|e| e.label().map(&wanted))
            .unwrap_or(false)
    })
    .await;
}

async fn wait_for_gone(cx: &mut TestAppContext, window: AnyWindowHandle, id: &'static str) {
    cx.wait_for(window, PATIENCE, |window, _| window.try_find(id).is_none())
        .await;
}

/// Picks the `nth` item, counting separators, of the open menu.
fn pick(cx: &mut TestAppContext, window: AnyWindowHandle, nth: usize) {
    cx.update_window(window, |_, window, cx| {
        window.render_frame(cx);
        window.within("popup-menu").click(nth, cx);
    })
    .unwrap();
}

#[gpui_kit::test]
async fn a_storage_account_added_in_the_dialog_is_listed(cx: &mut TestAppContext) {
    let instance = instance(true);
    let window = storage_accounts(cx, &instance).await;

    click(cx, window, "add-account");
    wait_for_id(cx, window, "account-name").await;
    assert!(
        label(cx, window, "account-kept-here").contains("Instance's own disk"),
        "the app says where, and asks for no folder"
    );
    assert!(!exists(cx, window, "account-folder"));
    assert!(
        !exists(cx, window, "account-reserve"),
        "no Reserve to choose"
    );
    type_into(cx, window, "account-name", "a");
    type_into(cx, window, "account-cap", "1 GB");
    click(cx, window, "save-account");

    wait_for_id(cx, window, "account-a").await;
    let listed = label(cx, window, "account-a");
    assert!(
        listed.starts_with("a, Folder, Available, 0 B used of 1.0 GB, Room "),
        "{listed}"
    );
    assert!(
        !listed.ends_with("Reserve none"),
        "some of the disk is kept free: {listed}"
    );
    assert!(!exists(cx, window, "account-name"), "the dialog closed");
}

#[gpui_kit::test]
async fn editing_a_folder_account_shows_its_folder_to_copy_and_its_reserve(
    cx: &mut TestAppContext,
) {
    let instance = instance(true);
    instance.add_account("a", None);
    let window = storage_accounts(cx, &instance).await;
    wait_for_id(cx, window, "account-a").await;

    click(cx, window, "edit-a");
    wait_for_id(cx, window, "account-folder").await;
    let folder = instance.dir.path().join("a").display().to_string();
    assert_eq!(label(cx, window, "account-folder"), folder);
    let reserve = label(cx, window, "account-reserve");
    assert!(
        reserve.starts_with("Keeps ") && reserve.ends_with(" of the disk free"),
        "{reserve}"
    );

    click(cx, window, "copy-account-folder");
    assert_eq!(clipboard(cx).as_deref(), Some(folder.as_str()));
}

#[gpui_kit::test]
async fn removing_a_storage_account_drains_it_then_it_goes(cx: &mut TestAppContext) {
    let instance = instance(true);
    instance.add_account("a", None);
    instance.add_account("b", None);
    let window = storage_accounts(cx, &instance).await;
    wait_for_id(cx, window, "account-a").await;

    click(cx, window, "more-a");
    pick(cx, window, 0);
    wait_for_id(cx, window, "confirm-remove").await;
    click(cx, window, "confirm-remove");

    wait_for_gone(cx, window, "account-a").await;
    assert!(exists(cx, window, "account-b"));
}

#[gpui_kit::test]
async fn marking_lost_waits_for_the_name_to_be_typed(cx: &mut TestAppContext) {
    let instance = instance(true);
    instance.add_account("a", None);
    let window = storage_accounts(cx, &instance).await;
    wait_for_id(cx, window, "account-a").await;

    click(cx, window, "more-a");
    pick(cx, window, 2);
    wait_for_id(cx, window, "typed-name").await;
    click(cx, window, "confirm-by-name");
    assert!(exists(cx, window, "typed-name"), "nothing happens yet");
    type_into(cx, window, "typed-name", "a");
    click(cx, window, "confirm-by-name");

    wait_for_label(cx, window, "account-a", |l| l.contains(", Lost,")).await;
}

#[gpui_kit::test]
async fn an_edit_renames_the_storage_account(cx: &mut TestAppContext) {
    let instance = instance(true);
    instance.add_account("a", None);
    let window = storage_accounts(cx, &instance).await;
    wait_for_id(cx, window, "account-a").await;

    click(cx, window, "edit-a");
    wait_for_id(cx, window, "account-name").await;
    cx.update_window(window, |_, window, cx| {
        window.click("account-name", cx);
        window.press("ctrl-a", cx);
        window.press("cmd-a", cx);
        window.input("b", cx);
    })
    .unwrap();
    click(cx, window, "save-account");

    wait_for_id(cx, window, "account-b").await;
    assert!(!exists(cx, window, "account-a"));
}

/// The Sign-ins page, with `instance`'s laptop Sign-in listed; its id.
async fn sign_ins(cx: &mut TestAppContext, instance: &Instance) -> (AnyWindowHandle, String) {
    let laptop = zenkumo_desktop::sign_ins::list(&instance.client())
        .unwrap()
        .this_sign_in;
    let window = open(cx, remembered(instance, true));
    on_overview(cx, window).await;
    cx.update_window(window, |_, window, cx| {
        window.within("sidebar").click("0-3", cx);
    })
    .unwrap();
    wait_for_id(cx, window, leak(format!("sign-in-{laptop}"))).await;
    (window, laptop)
}

/// An id for the window's lookups, which take `&'static str`.
fn leak(id: String) -> &'static str {
    Box::leak(id.into_boxed_str())
}

fn clipboard(cx: &mut TestAppContext) -> Option<String> {
    cx.update(|cx| cx.read_from_clipboard().and_then(|c| c.text()))
}

/// Signs `instance`'s Owner in again on "phone"; that Sign-in's id.
fn phone(instance: &Instance) -> String {
    let given = zenkumo_desktop::sign_in::Given {
        user: common::OWNER.into(),
        password: common::PASSWORD.into(),
        setup_code: String::new(),
        ..Default::default()
    };
    let (client, _, _) = zenkumo_desktop::sign_in::sign_in(&instance.address, &given).unwrap();
    zenkumo_desktop::sign_ins::list(&client)
        .unwrap()
        .this_sign_in
}

#[gpui_kit::test]
async fn the_sign_ins_page_says_which_one_is_this_computer(cx: &mut TestAppContext) {
    let instance = instance(true);
    let (window, laptop) = sign_ins(cx, &instance).await;
    let row = label(cx, window, leak(format!("sign-in-{laptop}")));
    assert!(
        row.starts_with("laptop, this computer, last used "),
        "{row}"
    );
}

#[gpui_kit::test]
async fn signing_out_another_computer_removes_it(cx: &mut TestAppContext) {
    let instance = instance(true);
    let phone = phone(&instance);
    let (window, laptop) = sign_ins(cx, &instance).await;
    let row = leak(format!("sign-in-{phone}"));
    wait_for_id(cx, window, row).await;

    click(cx, window, leak(format!("sign-out-{phone}")));
    wait_for_id(cx, window, "confirm-sign-out").await;
    click(cx, window, "confirm-sign-out");

    wait_for_gone(cx, window, row).await;
    assert!(exists(cx, window, leak(format!("sign-in-{laptop}"))));
}

#[gpui_kit::test]
async fn signing_out_this_computer_signs_the_app_out(cx: &mut TestAppContext) {
    let instance = instance(true);
    let (window, laptop) = sign_ins(cx, &instance).await;

    click(cx, window, leak(format!("sign-out-{laptop}")));
    wait_for_label(cx, window, "sign-out-warning", |l| l.contains("sign")).await;
    click(cx, window, "confirm-sign-out");

    wait_for_id(cx, window, "address").await;
    assert_eq!(kept_address(&instance), None);
}

#[gpui_kit::test]
async fn signing_out_everywhere_signs_the_app_out(cx: &mut TestAppContext) {
    let instance = instance(true);
    phone(&instance);
    let (window, _) = sign_ins(cx, &instance).await;

    click(cx, window, "sign-out-everywhere");
    wait_for_id(cx, window, "confirm-sign-out").await;
    click(cx, window, "confirm-sign-out");

    wait_for_id(cx, window, "address").await;
    assert!(zenkumo_desktop::sign_ins::list(&instance.client()).is_err());
}

async fn settings(cx: &mut TestAppContext, instance: &Instance) -> AnyWindowHandle {
    let window = open(cx, remembered(instance, true));
    on_overview(cx, window).await;
    cx.update_window(window, |_, window, cx| {
        window.within("sidebar").click("0-5", cx);
    })
    .unwrap();
    wait_for_label(cx, window, "rf-value", |l| l == "Replication Factor: 1").await;
    window
}

#[gpui_kit::test]
async fn raising_the_replication_factor_says_repair_fills_it_in(cx: &mut TestAppContext) {
    let instance = instance(true);
    let window = settings(cx, &instance).await;

    click(cx, window, "rf-raise");
    wait_for_label(cx, window, "rf-value", |l| l == "Replication Factor: 2").await;
    click(cx, window, "rf-apply");

    wait_for_label(cx, window, "rf-done", |l| l.contains("Repair")).await;
    assert_eq!(instance.client().status().unwrap().replication_factor, 2);
}

#[gpui_kit::test]
async fn lowering_the_replication_factor_asks_first(cx: &mut TestAppContext) {
    let instance = instance(true);
    zenkumo_desktop::settings::set_replication_factor(&instance.client(), 2).unwrap();
    let window = open(cx, remembered(&instance, true));
    on_overview(cx, window).await;
    cx.update_window(window, |_, window, cx| {
        window.within("sidebar").click("0-5", cx);
    })
    .unwrap();
    wait_for_label(cx, window, "rf-value", |l| l == "Replication Factor: 2").await;

    click(cx, window, "rf-lower");
    click(cx, window, "rf-apply");
    wait_for_label(cx, window, "lower-warning", |l| l.contains("Replicas")).await;
    assert_eq!(instance.client().status().unwrap().replication_factor, 2);

    click(cx, window, "confirm-lower");
    wait_for_id(cx, window, "rf-done").await;
    assert_eq!(instance.client().status().unwrap().replication_factor, 1);
}

#[gpui_kit::test]
async fn the_passphrase_is_changed_with_the_current_one(cx: &mut TestAppContext) {
    let instance = instance(true);
    let window = settings(cx, &instance).await;

    scroll_down(cx, window);
    // Back up past Unlock automatically, below it.
    scroll_by(cx, window, -250.);
    type_into(cx, window, "current-passphrase", "guess");
    type_into(cx, window, "new-passphrase", "new pw");
    assert_eq!(
        label(cx, window, "new-passphrase-hint"),
        "6 of 12 characters"
    );
    type_into(cx, window, "new-passphrase", " for the drive");
    assert_eq!(label(cx, window, "new-passphrase-hint"), "Will be accepted");
    type_into(cx, window, "repeat-passphrase", "new pw for the drive");
    click(cx, window, "change-passphrase");
    wait_for_id(cx, window, "current-passphrase-error").await;

    type_into(cx, window, "current-passphrase", PASSPHRASE);
    click(cx, window, "change-passphrase");
    wait_for_id(cx, window, "passphrase-changed").await;
    let still_old = zenkumo_desktop::settings::change_passphrase(
        &instance.client(),
        &zenkumo_desktop::settings::PassphraseForm {
            current: "new pw for the drive".into(),
            new: "and another one after".into(),
            repeat: "and another one after".into(),
        },
    );
    assert!(still_old.is_ok());
}

#[gpui_kit::test]
async fn unlocking_automatically_is_switched_off_and_on_with_the_passphrase(
    cx: &mut TestAppContext,
) {
    // Served unlocked: it keeps the Passphrase (ADR 0014).
    let instance = instance(true);
    let window = settings(cx, &instance).await;
    let unlocks_itself = || instance.client().status().unwrap().unlocks_itself;
    assert!(unlocks_itself());

    scroll_down(cx, window);
    wait_for_id(cx, window, "unlock-itself-warning").await;
    click(cx, window, "unlock-itself");
    wait_for_gone(cx, window, "unlock-itself-warning").await;
    assert!(!unlocks_itself());

    click(cx, window, "unlock-itself");
    wait_for_id(cx, window, "unlock-itself-passphrase").await;
    type_into(cx, window, "unlock-itself-passphrase", "not the passphrase");
    click(cx, window, "turn-on-unlock-itself");
    wait_for_label(cx, window, "unlock-itself-passphrase-error", |l| {
        l.contains("isn't the drive's Passphrase")
    })
    .await;
    assert!(!unlocks_itself());

    // Guessing is slowed.
    std::thread::sleep(std::time::Duration::from_millis(1100));
    type_into(cx, window, "unlock-itself-passphrase", PASSPHRASE);
    click(cx, window, "turn-on-unlock-itself");
    wait_for_gone(cx, window, "unlock-itself-passphrase").await;
    assert!(unlocks_itself());
}

#[gpui_kit::test]
async fn signing_out_from_settings_forgets_the_instance(cx: &mut TestAppContext) {
    let instance = instance(true);
    let window = settings(cx, &instance).await;

    scroll_down(cx, window);
    click(cx, window, "settings-sign-out");

    wait_for_id(cx, window, "address").await;
    assert_eq!(kept_address(&instance), None);
}

#[gpui_kit::test]
async fn starting_at_login_is_switched_on_and_off_in_settings(cx: &mut TestAppContext) {
    let instance = instance(true);
    let autostart = Autostart::desktop_entry_in(&instance.dir.path().join("autostart"));
    let app = instance.dir.path().join("zenkumo-desktop");
    cx.update(|cx| {
        cx.set_global(LaunchAtLogin {
            autostart: autostart.clone(),
            app,
        });
    });
    let window = settings(cx, &instance).await;

    scroll_down(cx, window);
    click(cx, window, "launch-at-login");
    cx.wait_for(window, PATIENCE, |_, _| autostart.is_on())
        .await;

    click(cx, window, "launch-at-login");
    cx.wait_for(window, PATIENCE, |_, _| !autostart.is_on())
        .await;
}

/// Picks `choice` in Settings' Theme, whose radios are numbered in order.
fn choose_theme(cx: &mut TestAppContext, window: AnyWindowHandle, choice: ThemeChoice) {
    let index = ThemeChoice::ALL.iter().position(|c| *c == choice).unwrap();
    cx.update_window(window, |_, window, cx| {
        window
            .within("theme")
            .click(gpui_kit::ElementId::Integer(index as u64), cx);
    })
    .unwrap();
}

fn is_dark(cx: &mut TestAppContext) -> bool {
    cx.update(|cx| gpui_kit::component::Theme::global(cx).is_dark())
}

#[gpui_kit::test]
async fn the_theme_is_chosen_in_settings_at_once_and_remembered(cx: &mut TestAppContext) {
    let instance = instance(true);
    let window = settings(cx, &instance).await;
    let kept = Settings::at(instance.dir.path().join("desktop.json"));
    assert_eq!(kept.theme(), ThemeChoice::System);
    assert!(!is_dark(cx), "the test window's system appearance is light");
    scroll_down(cx, window);

    choose_theme(cx, window, ThemeChoice::Dark);
    cx.run_until_parked();
    assert!(is_dark(cx));
    assert_eq!(kept.theme(), ThemeChoice::Dark);

    choose_theme(cx, window, ThemeChoice::Light);
    cx.run_until_parked();
    assert!(!is_dark(cx));
    assert_eq!(kept.theme(), ThemeChoice::Light);
}

#[gpui_kit::test]
async fn the_remembered_theme_is_used_from_the_start(cx: &mut TestAppContext) {
    let instance = instance(true);
    let r = remembered(&instance, true);
    r.settings.choose_theme(ThemeChoice::Dark).unwrap();

    let window = open(cx, r);
    on_overview(cx, window).await;

    assert!(is_dark(cx));
}

#[gpui_kit::test]
async fn with_system_chosen_the_app_follows_the_systems_appearance(cx: &mut TestAppContext) {
    let instance = instance(true);
    let r = remembered(&instance, true);
    r.settings.choose_theme(ThemeChoice::Dark).unwrap();
    let window = open(cx, r);
    on_overview(cx, window).await;
    // The test window always says it is light; a change of appearance
    // reaches the app as this callback.
    let system_changes = |cx: &mut TestAppContext| {
        cx.simulate_window_decorations_change(window, gpui_kit::Decorations::Server);
        cx.run_until_parked();
    };

    system_changes(cx);
    assert!(is_dark(cx), "Dark chosen stays dark whatever the system is");

    cx.update(|cx| {
        gpui_kit::component::Theme::change(gpui_kit::component::ThemeMode::Dark, None, cx);
    });
    cx.update_window(window, |_, window, cx| {
        zenkumo_desktop::theme::choose(ThemeChoice::System, window, cx);
    })
    .unwrap();
    assert!(
        !is_dark(cx),
        "System chosen takes the system's light at once"
    );

    cx.update(|cx| {
        gpui_kit::component::Theme::change(gpui_kit::component::ThemeMode::Dark, None, cx);
    });
    system_changes(cx);
    assert!(!is_dark(cx), "and follows the system when it changes");
}

#[gpui_kit::test]
async fn without_a_tray_settings_has_no_start_at_login(cx: &mut TestAppContext) {
    let instance = instance(true);
    let window = settings(cx, &instance).await;
    scroll_down(cx, window);
    cx.update_window(window, |_, window, _| {
        assert!(window.try_find("settings-sign-out").is_some());
        assert!(window.try_find("launch-at-login").is_none());
    })
    .unwrap();
}

#[gpui_kit::test]
async fn a_scrub_run_from_the_overview_says_what_it_checked(cx: &mut TestAppContext) {
    let instance = instance(true);
    instance.add_account("a", None);
    let window = open(cx, remembered(&instance, true));
    on_overview(cx, window).await;
    wait_for_id(cx, window, "run-scrub").await;

    click(cx, window, "run-scrub");

    wait_for_label(cx, window, "upkeep-done", |l| l.contains("checked")).await;
    wait_for_label(cx, window, "last-scrub", |l| l.contains("just now")).await;
}

#[gpui_kit::test]
async fn a_repair_run_from_the_overview_says_what_it_did(cx: &mut TestAppContext) {
    let instance = instance(true);
    instance.add_account("a", None);
    let window = open(cx, remembered(&instance, true));
    on_overview(cx, window).await;

    click(cx, window, "run-repair");

    wait_for_label(cx, window, "upkeep-done", |l| l.contains("Repair done")).await;
}

/// Stands in for the OS's commands: answers each with `answer`, and keeps
/// what it was asked to run.
fn recording(
    answer: impl Fn(&Command) -> Result<String, String> + Send + Sync + 'static,
) -> (Runner, Arc<Mutex<Vec<Command>>>) {
    let ran = Arc::new(Mutex::new(Vec::new()));
    let kept = ran.clone();
    let runner: Runner = Arc::new(move |c: &Command| {
        kept.lock().unwrap().push(c.clone());
        answer(c)
    });
    (runner, ran)
}

fn programs(ran: &Mutex<Vec<Command>>) -> Vec<String> {
    ran.lock()
        .unwrap()
        .iter()
        .map(|c| format!("{} {}", c.program, c.args.join(" ")))
        .collect()
}

#[gpui_kit::test]
async fn the_virtual_drive_is_mounted_opened_and_unmounted_from_the_toolbar(
    cx: &mut TestAppContext,
) {
    let instance = instance(true);
    let (runner, ran) = recording(|_| Ok(String::new()));
    let window = open_with(cx, remembered(&instance, true), move |app| {
        app.mounting_with(Os::Linux, runner, CLIPBOARD)
    });
    on_overview(cx, window).await;

    click(cx, window, "open-drive");

    wait_for_label(cx, window, "drive-mounted", |l| {
        l.starts_with("Mounted at dav://Khanh@") && l.ends_with("/dav/")
    })
    .await;
    let given = {
        let ran = ran.lock().unwrap();
        assert_eq!(ran[0].args[0], "mount");
        assert_eq!(ran[1].args[0], "open");
        ran[0].stdin.clone().unwrap()
    };
    assert_ne!(
        given.trim(),
        instance.token,
        "WebDAV takes no Sign-in secret"
    );
    let made = instance.client().app_passwords().unwrap();
    assert_eq!(made.len(), 1);
    assert!(made[0].name.ends_with("file manager"), "{:?}", made[0].name);

    click(cx, window, "unmount");

    wait_for_id(cx, window, "open-drive").await;
    assert!(
        programs(&ran)[2].starts_with("gio mount -u dav://Khanh@"),
        "{:?}",
        programs(&ran)
    );

    // Mounting again signs in with the same App Password.
    click(cx, window, "open-drive");
    wait_for_id(cx, window, "drive-mounted").await;
    assert_eq!(ran.lock().unwrap()[3].stdin.as_ref(), Some(&given));
    assert_eq!(instance.client().app_passwords().unwrap().len(), 1);
}

#[gpui_kit::test]
async fn an_app_password_revoked_elsewhere_is_made_again_at_the_next_mount(
    cx: &mut TestAppContext,
) {
    let instance = instance(true);
    let (runner, ran) = recording(|_| Ok(String::new()));
    let window = open_with(cx, remembered(&instance, true), move |app| {
        app.mounting_with(Os::Linux, runner, CLIPBOARD)
    });
    on_overview(cx, window).await;
    click(cx, window, "open-drive");
    wait_for_id(cx, window, "drive-mounted").await;
    click(cx, window, "unmount");
    wait_for_id(cx, window, "open-drive").await;
    let client = instance.client();
    let revoked = client.app_passwords().unwrap().remove(0);
    client.revoke_app_password(&revoked.id).unwrap();

    click(cx, window, "open-drive");

    wait_for_id(cx, window, "drive-mounted").await;
    let ran = ran.lock().unwrap();
    assert_ne!(ran[3].stdin, ran[0].stdin);
    let now = client.app_passwords().unwrap();
    assert_eq!(now.len(), 1);
    assert_ne!(now[0].id, revoked.id);
}

#[gpui_kit::test]
async fn a_mount_that_fails_says_why_and_offers_it_again(cx: &mut TestAppContext) {
    let instance = instance(true);
    let (runner, _) = recording(|_| Err("gio failed: No such mount".to_owned()));
    let window = open_with(cx, remembered(&instance, true), move |app| {
        app.mounting_with(Os::Linux, runner, CLIPBOARD)
    });
    on_overview(cx, window).await;

    click(cx, window, "open-drive");

    wait_for_label(cx, window, "drive-problem", |l| l.contains("No such mount")).await;
    wait_for_id(cx, window, "open-drive").await;
}

#[gpui_kit::test]
async fn windows_refusing_a_plain_http_drive_says_how_to_allow_it(cx: &mut TestAppContext) {
    let instance = instance(true);
    let (runner, _) = recording(|c| {
        if c.program == "net" {
            Err("net failed: System error 67 has occurred.".to_owned())
        } else {
            Ok(String::new())
        }
    });
    let window = open_with(cx, remembered(&instance, true), move |app| {
        app.mounting_with(Os::Windows, runner, CLIPBOARD)
    });
    on_overview(cx, window).await;

    click(cx, window, "open-drive");

    wait_for_id(cx, window, "drive-problem").await;
    assert_eq!(
        label(cx, window, "drive-problem"),
        "Windows won't open a plain-HTTP drive. It sends the App Password only over HTTPS. \
         Put HTTPS in front of the Instance, or, on a network you trust, run this in \
         PowerShell as administrator, then try again:"
    );
    assert_eq!(label(cx, window, "basic-auth-fix"), ALLOW_BASIC_AUTH);
    click(cx, window, "copy-basic-auth-fix");
    assert_eq!(clipboard(cx).as_deref(), Some(ALLOW_BASIC_AUTH));
}

#[gpui_kit::test]
async fn on_macos_the_app_password_is_on_the_clipboard_for_finder_then_cleared(
    cx: &mut TestAppContext,
) {
    let instance = instance(true);
    let (runner, ran) = recording(|c| {
        Ok(if c.program == "osascript" {
            "file dav:\n".to_owned()
        } else {
            String::new()
        })
    });
    let window = open_with(cx, remembered(&instance, true), move |app| {
        app.mounting_with(Os::MacOs, runner, CLIPBOARD)
    });
    on_overview(cx, window).await;

    click(cx, window, "open-drive");

    wait_for_label(cx, window, "drive-mounted", |l| {
        l == "Mounted at /Volumes/dav"
    })
    .await;
    let copied = clipboard(cx).unwrap();
    assert_eq!(copied.len(), 64, "an App Password");
    assert_ne!(copied, instance.token);
    assert!(
        programs(&ran)[0].contains("://Khanh@"),
        "{:?}",
        programs(&ran)
    );
    assert!(!programs(&ran)[0].contains(&copied));
    cx.wait_for(window, PATIENCE, |_, cx| {
        cx.read_from_clipboard().and_then(|c| c.text()) != Some(copied.clone())
    })
    .await;
}

#[gpui_kit::test]
async fn signing_out_unmounts_the_virtual_drive_and_revokes_its_app_password(
    cx: &mut TestAppContext,
) {
    let instance = instance(true);
    let (runner, ran) = recording(|_| Ok(String::new()));
    let window = open_with(cx, remembered(&instance, true), move |app| {
        app.mounting_with(Os::Linux, runner, CLIPBOARD)
    });
    on_overview(cx, window).await;
    click(cx, window, "open-drive");
    wait_for_id(cx, window, "drive-mounted").await;

    click(cx, window, "sign-out");

    cx.wait_for(window, PATIENCE, |_, _| {
        programs(&ran).iter().any(|p| p.starts_with("gio mount -u"))
    })
    .await;
    let elsewhere = instance.elsewhere();
    cx.wait_for(window, PATIENCE, |_, _| {
        elsewhere.app_passwords().unwrap().is_empty()
    })
    .await;
}

#[gpui_kit::test]
async fn every_page_is_reached_from_the_keyboard(cx: &mut TestAppContext) {
    let instance = instance(true);
    let window = open(cx, remembered(&instance, true));
    wait_for_id(cx, window, "files").await;

    let [files, overview, accounts, sign_ins, users, settings] = PAGE_KEYS;
    press(cx, window, overview);
    wait_for_id(cx, window, "replication-factor").await;
    press(cx, window, accounts);
    wait_for_id(cx, window, "add-account").await;
    press(cx, window, sign_ins);
    wait_for_id(cx, window, "sign-out-everywhere").await;
    press(cx, window, users);
    wait_for_id(cx, window, "add-user").await;
    press(cx, window, settings);
    wait_for_id(cx, window, "rf-lower").await;
    press(cx, window, files);
    wait_for_id(cx, window, "files").await;
}

/// A drive with a few folders and files in it.
fn with_files(unlocked: bool) -> Instance {
    instance_with_files(
        unlocked,
        &["/Photos", "/Photos/Summer", "/Empty"],
        &[
            ("/notes.txt", b"hello"),
            ("/big.bin", &[7; 2500]),
            ("/Photos/beach.jpg", b"sand"),
        ],
    )
}

/// Where `id` starts down the window.
fn top(cx: &mut TestAppContext, window: AnyWindowHandle, id: &'static str) -> f32 {
    cx.update_window(window, |_, window, _| {
        f32::from(window.find(id).bounds().top())
    })
    .unwrap()
}

#[gpui_kit::test]
async fn unlocking_opens_the_files_page_on_the_top_of_the_drive(cx: &mut TestAppContext) {
    let instance = with_files(false);
    let window = open(cx, remembered(&instance, true));

    wait_for_id(cx, window, "passphrase").await;
    type_into(cx, window, "passphrase", PASSPHRASE);
    click(cx, window, "unlock");

    wait_for_id(cx, window, "entry-notes.txt").await;
    assert_eq!(label(cx, window, "page-title"), "Files");
    assert_eq!(label(cx, window, "crumb-0"), "Virtual Drive");
    assert_eq!(
        label(cx, window, "entry-notes.txt"),
        "notes.txt, 5 B, modified just now"
    );
    assert_eq!(
        label(cx, window, "entry-big.bin"),
        "big.bin, 2.5 kB, modified just now"
    );
    assert_eq!(
        label(cx, window, "entry-Photos"),
        "Photos, folder, modified just now"
    );
    // Folders first, then files, by name.
    assert!(top(cx, window, "entry-Empty") < top(cx, window, "entry-Photos"));
    assert!(top(cx, window, "entry-Photos") < top(cx, window, "entry-big.bin"));
    assert!(top(cx, window, "entry-big.bin") < top(cx, window, "entry-notes.txt"));
}

#[gpui_kit::test]
async fn a_folder_opens_on_a_double_click_and_the_breadcrumb_goes_back(cx: &mut TestAppContext) {
    let instance = with_files(true);
    let window = open(cx, remembered(&instance, true));
    wait_for_id(cx, window, "entry-Photos").await;

    double_click(cx, window, "entry-Photos");
    wait_for_id(cx, window, "entry-beach.jpg").await;
    assert!(exists(cx, window, "entry-Summer"));
    assert!(!exists(cx, window, "entry-notes.txt"));
    assert_eq!(label(cx, window, "crumb-1"), "Photos");

    click(cx, window, "crumb-0");
    wait_for_id(cx, window, "entry-notes.txt").await;
    assert!(!exists(cx, window, "crumb-1"));
}

#[gpui_kit::test]
async fn enter_opens_the_selected_folder_and_backspace_goes_up(cx: &mut TestAppContext) {
    let instance = with_files(true);
    let window = open(cx, remembered(&instance, true));
    wait_for_id(cx, window, "entry-Photos").await;

    click(cx, window, "entry-Photos");
    press(cx, window, "enter");
    wait_for_id(cx, window, "entry-Summer").await;
    click(cx, window, "entry-Summer");
    press(cx, window, "enter");
    wait_for_id(cx, window, "empty-folder").await;
    assert_eq!(label(cx, window, "crumb-2"), "Summer");

    press(cx, window, "backspace");
    wait_for_id(cx, window, "entry-beach.jpg").await;
    press(cx, window, "backspace");
    wait_for_id(cx, window, "entry-notes.txt").await;
}

#[gpui_kit::test]
async fn the_arrow_keys_move_the_selection(cx: &mut TestAppContext) {
    let instance = with_files(true);
    let window = open(cx, remembered(&instance, true));
    wait_for_id(cx, window, "entry-Photos").await;

    // Empty, then Photos.
    click(cx, window, "entry-Empty");
    press(cx, window, "down");
    press(cx, window, "enter");
    wait_for_id(cx, window, "entry-beach.jpg").await;
}

#[gpui_kit::test]
async fn a_header_sorts_the_folder_by_its_column(cx: &mut TestAppContext) {
    let instance = with_files(true);
    let window = open(cx, remembered(&instance, true));
    wait_for_id(cx, window, "entry-notes.txt").await;

    click(cx, window, "sort-size");
    assert!(top(cx, window, "entry-notes.txt") < top(cx, window, "entry-big.bin"));
    assert_eq!(label(cx, window, "sort-size"), "Size, smallest first");
    click(cx, window, "sort-size");
    assert!(top(cx, window, "entry-big.bin") < top(cx, window, "entry-notes.txt"));
    assert_eq!(label(cx, window, "sort-size"), "Size, largest first");
    // Folders stay first.
    assert!(top(cx, window, "entry-Photos") < top(cx, window, "entry-big.bin"));
}

#[gpui_kit::test]
async fn each_header_starts_where_its_column_starts(cx: &mut TestAppContext) {
    let instance = with_files(true);
    let window = open(cx, remembered(&instance, true));
    wait_for_id(cx, window, "entry-notes.txt").await;
    // The sorted column shows an arrow, which must not push its title along.
    click(cx, window, "sort-size");

    cx.update_window(window, |_, window, _| {
        for (header, cell) in [
            ("sort-name", "name"),
            ("sort-size", "size"),
            ("sort-modified", "modified"),
        ] {
            let header = window.find(header).bounds();
            let cell = window.within("entry-notes.txt").find(cell).bounds();
            assert_eq!(header.left(), cell.left(), "{cell:?}");
            assert!(
                header.size.width < cell.size.width,
                "the header is as wide as its title, not its column"
            );
        }
    })
    .unwrap();
}

#[gpui_kit::test]
async fn the_files_page_says_when_the_instance_cannot_be_reached(cx: &mut TestAppContext) {
    let instance = with_files(true);
    let relay = Relay::to(&instance.address.url);
    let window = open(cx, remembered_at(&instance, &relay.url));
    wait_for_id(cx, window, "entry-notes.txt").await;

    relay.cut();
    wait_for_id(cx, window, "unreachable").await;
    // What was listed stays, greyed.
    assert!(exists(cx, window, "entry-notes.txt"));
    // Opening a folder while cut off says so rather than going blank.
    double_click(cx, window, "entry-Photos");
    assert!(exists(cx, window, "unreachable"));

    relay.switch(&instance.address.url);
    click(cx, window, "retry");
    wait_for_id(cx, window, "entry-beach.jpg").await;
    wait_for_gone(cx, window, "unreachable").await;
}

fn click_with(cx: &mut TestAppContext, window: AnyWindowHandle, id: &'static str, m: Modifiers) {
    cx.update_window(window, |_, window, cx| {
        window.render_frame(cx);
        window.click_with_modifiers(id, m, cx);
    })
    .unwrap();
}

fn is_selected(cx: &mut TestAppContext, window: AnyWindowHandle, id: &'static str) -> bool {
    cx.update_window(window, |_, window, cx| {
        window.render_frame(cx);
        window.find(id).selected() == Some(true)
    })
    .unwrap()
}

/// What is in `dir`, folders ending in `/`.
fn tree(dir: &std::path::Path) -> Vec<String> {
    fn walk(root: &std::path::Path, dir: &std::path::Path, out: &mut Vec<String>) {
        for e in std::fs::read_dir(dir).unwrap() {
            let path = e.unwrap().path();
            // Always with `/`, so the same tree reads the same on Windows.
            let rel = path
                .strip_prefix(root)
                .unwrap()
                .components()
                .map(|c| c.as_os_str().to_string_lossy())
                .collect::<Vec<_>>()
                .join("/");
            if path.is_dir() {
                out.push(format!("{rel}/"));
                walk(root, &path, out);
            } else {
                out.push(rel);
            }
        }
    }
    let mut out = Vec::new();
    walk(dir, dir, &mut out);
    out.sort();
    out
}

#[gpui_kit::test]
async fn one_file_downloads_to_where_the_save_dialog_says(cx: &mut TestAppContext) {
    let instance = with_files(true);
    let window = open(cx, remembered(&instance, true));
    wait_for_id(cx, window, "entry-notes.txt").await;
    let to = tempfile::tempdir().unwrap();
    let saved = to.path().join("saved.txt");

    click(cx, window, "entry-notes.txt");
    assert_eq!(label(cx, window, "download"), "Download notes.txt");
    click(cx, window, "download");
    let answer = saved.clone();
    cx.simulate_new_path_selection(move |_| Some(answer));

    wait_for_label(cx, window, "transfers-summary", |l| {
        l == "Transfers: 1 of 1 done"
    })
    .await;
    assert_eq!(std::fs::read(&saved).unwrap(), b"hello");
    assert_eq!(label(cx, window, "transfer-0"), "notes.txt, 5 B, done");
    assert_eq!(tree(to.path()), ["saved.txt"]);
}

#[gpui_kit::test]
async fn several_rows_download_into_the_folder_picked(cx: &mut TestAppContext) {
    let instance = with_files(true);
    let window = open(cx, remembered(&instance, true));
    wait_for_id(cx, window, "entry-notes.txt").await;
    let to = tempfile::tempdir().unwrap();
    std::fs::write(to.path().join("notes.txt"), "mine").unwrap();

    click(cx, window, "entry-Photos");
    let ctrl = cx.update(|cx| Modifiers::secondary_key(cx));
    click_with(cx, window, "entry-notes.txt", ctrl);
    assert!(is_selected(cx, window, "entry-Photos"));
    assert!(is_selected(cx, window, "entry-notes.txt"));
    assert!(!is_selected(cx, window, "entry-big.bin"));
    assert_eq!(label(cx, window, "download"), "Download 2 items");
    click(cx, window, "download");
    let dir = to.path().to_owned();
    cx.simulate_path_prompt_response(move |options| {
        assert!(options.directories && !options.files);
        Some(vec![dir])
    });

    wait_for_label(cx, window, "transfers-summary", |l| {
        l == "Transfers: 2 of 2 done"
    })
    .await;
    assert_eq!(
        tree(to.path()),
        [
            "Photos/",
            "Photos/Summer/",
            "Photos/beach.jpg",
            "notes (1).txt",
            "notes.txt"
        ]
    );
    // What was there already is kept; the download takes a new name.
    assert_eq!(std::fs::read(to.path().join("notes.txt")).unwrap(), b"mine");
    assert_eq!(
        std::fs::read(to.path().join("notes (1).txt")).unwrap(),
        b"hello"
    );
}

#[gpui_kit::test]
async fn shift_selects_the_rows_between(cx: &mut TestAppContext) {
    let instance = with_files(true);
    let window = open(cx, remembered(&instance, true));
    wait_for_id(cx, window, "entry-notes.txt").await;

    // Empty, Photos, big.bin, notes.txt.
    click(cx, window, "entry-Empty");
    click_with(cx, window, "entry-big.bin", Modifiers::shift());
    assert!(is_selected(cx, window, "entry-Photos"));
    assert!(!is_selected(cx, window, "entry-notes.txt"));
    assert_eq!(label(cx, window, "download"), "Download 3 items");
    press(cx, window, "shift-down");
    assert!(is_selected(cx, window, "entry-notes.txt"));
    assert!(is_selected(cx, window, "entry-Empty"));
    // A plain arrow goes back to one row.
    press(cx, window, "up");
    assert!(!is_selected(cx, window, "entry-notes.txt"));
    assert!(!is_selected(cx, window, "entry-Empty"));
    assert!(is_selected(cx, window, "entry-big.bin"));
}

#[gpui_kit::test]
async fn a_cancelled_download_leaves_nothing_behind(cx: &mut TestAppContext) {
    let instance = with_files(true);
    let relay = Relay::to(&instance.address.url);
    let window = open(cx, remembered_at(&instance, &relay.url));
    wait_for_id(cx, window, "entry-notes.txt").await;
    let to = tempfile::tempdir().unwrap();

    relay.pause();
    click(cx, window, "entry-notes.txt");
    click(cx, window, "download");
    let answer = to.path().join("notes.txt");
    cx.simulate_new_path_selection(move |_| Some(answer));
    wait_for_label(cx, window, "transfers-summary", |l| {
        l == "Transfers: 0 of 1 done"
    })
    .await;
    // Nothing moves while the relay holds it, so there's no time left to say.
    wait_for_label(cx, window, "transfer-0", |l| {
        l.ends_with("Working out time left\u{2026}")
    })
    .await;
    click(cx, window, "cancel-transfer-0");
    relay.resume();

    wait_for_label(cx, window, "transfer-0", |l| l == "notes.txt, cancelled").await;
    assert_eq!(tree(to.path()), Vec::<String>::new());
    click(cx, window, "clear-transfers");
    wait_for_gone(cx, window, "transfers-summary").await;
}

#[gpui_kit::test]
async fn closing_with_a_download_running_warns_then_cancels(cx: &mut TestAppContext) {
    let instance = with_files(true);
    let relay = Relay::to(&instance.address.url);
    let window = open(cx, remembered_at(&instance, &relay.url));
    wait_for_id(cx, window, "entry-big.bin").await;
    let to = tempfile::tempdir().unwrap();

    relay.pause();
    click(cx, window, "entry-big.bin");
    click(cx, window, "download");
    let answer = to.path().join("big.bin");
    cx.simulate_new_path_selection(move |_| Some(answer));
    wait_for_id(cx, window, "transfer-0").await;

    let mut closing = VisualTestContext::from_window(window, cx);
    assert!(!closing.simulate_close(), "closed with a download running");
    wait_for_id(cx, window, "keep-open").await;
    click(cx, window, "keep-open");
    wait_for_gone(cx, window, "keep-open").await;

    let mut closing = VisualTestContext::from_window(window, cx);
    assert!(!closing.simulate_close());
    wait_for_id(cx, window, "cancel-and-close").await;
    click(cx, window, "cancel-and-close");
    relay.resume();

    let mut waited = Duration::ZERO;
    while cx.update_window(window, |_, _, _| ()).is_ok() {
        assert!(waited < PATIENCE, "the window stayed open");
        cx.executor().timer(Duration::from_millis(10)).await;
        waited += Duration::from_millis(10);
    }
    assert_eq!(tree(to.path()), Vec::<String>::new());
}

/// Drops `paths` from the desktop onto the middle of `id`.
fn drop_onto(
    cx: &mut TestAppContext,
    window: AnyWindowHandle,
    id: &'static str,
    paths: Vec<std::path::PathBuf>,
) {
    let position = cx
        .update_window(window, |_, window, cx| {
            window.render_frame(cx);
            window.find(id).bounds().center()
        })
        .unwrap();
    let mut visual = VisualTestContext::from_window(window, cx);
    visual.simulate_event(FileDropEvent::Entered {
        position,
        paths: ExternalPaths(paths.into()),
    });
    visual.simulate_event(FileDropEvent::Pending { position });
    visual.simulate_event(FileDropEvent::Submit { position });
}

fn on_drive(instance: &Instance, path: &str) -> Vec<u8> {
    let mut got = Vec::new();
    std::io::Read::read_to_end(&mut instance.client().read(path).unwrap(), &mut got).unwrap();
    got
}

#[gpui_kit::test]
async fn files_picked_to_upload_go_into_the_folder_shown(cx: &mut TestAppContext) {
    let instance = with_files(true);
    let window = open(cx, remembered(&instance, true));
    wait_for_id(cx, window, "entry-Photos").await;
    let here = tempfile::tempdir().unwrap();
    std::fs::write(here.path().join("a.txt"), "first").unwrap();
    std::fs::write(here.path().join("bé.jpg"), "second").unwrap();

    double_click(cx, window, "entry-Photos");
    wait_for_id(cx, window, "entry-beach.jpg").await;
    click(cx, window, "upload-files");
    let picked = vec![here.path().join("a.txt"), here.path().join("bé.jpg")];
    cx.simulate_path_prompt_response(move |options| {
        assert!(options.files && !options.directories && options.multiple);
        Some(picked)
    });

    wait_for_label(cx, window, "transfers-summary", |l| {
        l == "Transfers: 2 of 2 done"
    })
    .await;
    // The folder shown lists them once they are up.
    wait_for_id(cx, window, "entry-bé.jpg").await;
    assert!(exists(cx, window, "entry-a.txt"));
    assert_eq!(on_drive(&instance, "/Photos/a.txt"), b"first");
    assert_eq!(on_drive(&instance, "/Photos/bé.jpg"), b"second");
}

#[gpui_kit::test]
async fn the_files_page_says_uploads_will_fail_and_offers_a_storage_account(
    cx: &mut TestAppContext,
) {
    let instance = instance(true);
    let window = open(cx, remembered(&instance, true));

    wait_for_id(cx, window, "no-room").await;
    assert_eq!(
        label(cx, window, "no-room"),
        "Uploads will fail: each file needs 1 Storage Account with room; 0 have room"
    );
    click(cx, window, "no-room-add");
    wait_for_id(cx, window, "account-name").await;
}

#[gpui_kit::test]
async fn a_failed_upload_says_why_in_full_under_its_row(cx: &mut TestAppContext) {
    let instance = instance(true);
    let window = open(cx, remembered(&instance, true));
    wait_for_id(cx, window, "upload-files").await;
    let here = tempfile::tempdir().unwrap();
    std::fs::write(here.path().join("activity-share.png"), "png").unwrap();

    click(cx, window, "upload-files");
    let picked = vec![here.path().join("activity-share.png")];
    cx.simulate_path_prompt_response(move |_| Some(picked));

    wait_for_id(cx, window, "transfer-0-why").await;
    assert_eq!(
        label(cx, window, "transfer-0-why"),
        "Not enough Storage Accounts have room: add one, or lower the Replication Factor"
    );
    let width = cx
        .update_window(window, |_, window, _| {
            f32::from(window.find("transfer-0-why").bounds().size.width)
        })
        .unwrap();
    assert!(
        width > 400.,
        "the reason has the row's width, not a cut-off column: {width}"
    );
}

#[gpui_kit::test]
async fn a_folder_picked_to_upload_goes_up_whole(cx: &mut TestAppContext) {
    let instance = with_files(true);
    let window = open(cx, remembered(&instance, true));
    wait_for_id(cx, window, "entry-Photos").await;
    let here = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(here.path().join("Trip/Day 1")).unwrap();
    std::fs::write(here.path().join("Trip/Day 1/sea.jpg"), "waves").unwrap();

    click(cx, window, "upload-folder");
    let picked = vec![here.path().join("Trip")];
    cx.simulate_path_prompt_response(move |options| {
        assert!(options.directories && !options.files);
        Some(picked)
    });

    wait_for_id(cx, window, "entry-Trip").await;
    assert_eq!(on_drive(&instance, "/Trip/Day 1/sea.jpg"), b"waves");
}

#[gpui_kit::test]
async fn files_dropped_on_the_page_or_on_a_folder_row_go_there(cx: &mut TestAppContext) {
    let instance = with_files(true);
    let window = open(cx, remembered(&instance, true));
    wait_for_id(cx, window, "entry-Photos").await;
    let here = tempfile::tempdir().unwrap();
    std::fs::write(here.path().join("dropped.txt"), "on the page").unwrap();
    std::fs::create_dir_all(here.path().join("Trip")).unwrap();
    std::fs::write(here.path().join("Trip/sea.jpg"), "waves").unwrap();

    drop_onto(
        cx,
        window,
        "files-list",
        vec![here.path().join("dropped.txt")],
    );
    wait_for_id(cx, window, "entry-dropped.txt").await;
    drop_onto(cx, window, "entry-Empty", vec![here.path().join("Trip")]);
    wait_for_label(cx, window, "transfers-summary", |l| {
        l == "Transfers: 2 of 2 done"
    })
    .await;

    assert_eq!(on_drive(&instance, "/dropped.txt"), b"on the page");
    assert_eq!(on_drive(&instance, "/Empty/Trip/sea.jpg"), b"waves");
}

#[gpui_kit::test]
async fn a_name_already_there_asks_to_replace_keep_both_or_skip(cx: &mut TestAppContext) {
    let instance = with_files(true);
    let window = open(cx, remembered(&instance, true));
    wait_for_id(cx, window, "entry-notes.txt").await;
    let here = tempfile::tempdir().unwrap();
    for (name, content) in [
        ("notes.txt", "new notes"),
        ("big.bin", "new big"),
        ("c.txt", "c"),
    ] {
        std::fs::write(here.path().join(name), content).unwrap();
    }
    let all = |here: &std::path::Path| {
        ["notes.txt", "big.bin", "c.txt"]
            .map(|n| here.join(n))
            .to_vec()
    };

    // One at a time: keep both, then skip.
    drop_onto(cx, window, "files-list", all(here.path()));
    wait_for_id(cx, window, "name-conflict").await;
    assert_eq!(
        label(cx, window, "name-conflict"),
        "“notes.txt” is already in this folder."
    );
    assert_eq!(
        label(cx, window, "conflict-apply-all"),
        "Do this for the other 1 conflict"
    );
    click(cx, window, "keep-both");
    wait_for_label(cx, window, "name-conflict", |l| {
        l == "“big.bin” is already in this folder."
    })
    .await;
    assert!(!exists(cx, window, "conflict-apply-all"));
    click(cx, window, "skip");
    wait_for_label(cx, window, "transfers-summary", |l| {
        l == "Transfers: 2 of 2 done"
    })
    .await;
    assert_eq!(on_drive(&instance, "/notes.txt"), b"hello");
    assert_eq!(on_drive(&instance, "/notes (1).txt"), b"new notes");
    assert_eq!(on_drive(&instance, "/big.bin"), [7; 2500]);
    assert_eq!(on_drive(&instance, "/c.txt"), b"c");

    // Replace, for all of them at once.
    drop_onto(cx, window, "files-list", all(here.path()));
    wait_for_id(cx, window, "name-conflict").await;
    assert_eq!(
        label(cx, window, "conflict-apply-all"),
        "Do this for the other 2 conflicts"
    );
    click(cx, window, "conflict-apply-all");
    click(cx, window, "replace");
    wait_for_label(cx, window, "transfers-summary", |l| {
        l == "Transfers: 5 of 5 done"
    })
    .await;
    assert!(!exists(cx, window, "name-conflict"));
    assert_eq!(on_drive(&instance, "/notes.txt"), b"new notes");
    assert_eq!(on_drive(&instance, "/big.bin"), b"new big");
    assert_eq!(on_drive(&instance, "/notes (1).txt"), b"new notes");
}

#[gpui_kit::test]
async fn a_cancelled_upload_leaves_nothing_on_the_drive(cx: &mut TestAppContext) {
    let instance = with_files(true);
    let relay = Relay::to(&instance.address.url);
    let window = open(cx, remembered_at(&instance, &relay.url));
    wait_for_id(cx, window, "entry-notes.txt").await;
    let here = tempfile::tempdir().unwrap();
    // Well over what the Instance takes in at once, a few Chunks, so it
    // cannot have all of it before the cancel.
    std::fs::write(here.path().join("huge.bin"), vec![1u8; 128 * 1024 * 1024]).unwrap();

    drop_onto(cx, window, "files-list", vec![here.path().join("huge.bin")]);
    wait_for_id(cx, window, "cancel-transfer-0").await;
    relay.pause();
    click(cx, window, "cancel-transfer-0");
    relay.resume();

    wait_for_label(cx, window, "transfer-0", |l| l == "huge.bin, cancelled").await;
    let names: Vec<String> = instance
        .client()
        .list("/")
        .unwrap()
        .into_iter()
        .map(|e| e.name)
        .collect();
    assert!(!names.contains(&"huge.bin".to_owned()), "{names:?}");
}

/// Types into whatever has the keyboard, as it is.
fn type_text(cx: &mut TestAppContext, window: AnyWindowHandle, text: &str) {
    cx.update_window(window, |_, window, cx| window.input(text, cx))
        .unwrap();
}

fn right_click(cx: &mut TestAppContext, window: AnyWindowHandle, id: &'static str) {
    cx.update_window(window, |_, window, cx| {
        window.render_frame(cx);
        window.right_click(id, cx);
    })
    .unwrap();
}

/// The names in `folder` on the drive, sorted.
fn names_on(instance: &Instance, folder: &str) -> Vec<String> {
    let mut names: Vec<_> = instance
        .client()
        .list(folder)
        .unwrap()
        .into_iter()
        .map(|e| e.name)
        .collect();
    names.sort();
    names
}

#[gpui_kit::test]
async fn a_new_folder_is_made_in_the_folder_shown(cx: &mut TestAppContext) {
    let instance = with_files(true);
    let window = open(cx, remembered(&instance, true));
    wait_for_id(cx, window, "entry-Photos").await;
    double_click(cx, window, "entry-Photos");
    wait_for_id(cx, window, "entry-beach.jpg").await;

    // A name already there is said in the dialog, which stays open.
    click(cx, window, "new-folder");
    wait_for_id(cx, window, "new-folder-name").await;
    type_text(cx, window, "Summer");
    click(cx, window, "create-folder");
    wait_for_label(cx, window, "new-folder-error", |l| {
        l == "\u{201c}Summer\u{201d} is already in this folder"
    })
    .await;

    type_into(cx, window, "new-folder-name", " 2026");
    click(cx, window, "create-folder");
    wait_for_id(cx, window, "entry-Summer 2026").await;
    assert!(!exists(cx, window, "new-folder-name"));
    assert!(is_selected(cx, window, "entry-Summer 2026"));
    assert_eq!(
        names_on(&instance, "/Photos"),
        ["Summer", "Summer 2026", "beach.jpg"]
    );
}

#[gpui_kit::test]
async fn f2_renames_the_selected_row_in_place(cx: &mut TestAppContext) {
    let instance = with_files(true);
    let window = open(cx, remembered(&instance, true));
    wait_for_id(cx, window, "entry-notes.txt").await;

    click(cx, window, "entry-notes.txt");
    press(cx, window, "f2");
    wait_for_id(cx, window, "rename-input").await;
    // The name is chosen without its extension, so typing keeps it.
    type_text(cx, window, "todo");
    press(cx, window, "enter");

    wait_for_id(cx, window, "entry-todo.txt").await;
    assert!(!exists(cx, window, "entry-notes.txt"));
    assert!(!exists(cx, window, "rename-input"));
    assert!(is_selected(cx, window, "entry-todo.txt"));
    assert_eq!(on_drive(&instance, "/todo.txt"), b"hello");
}

#[gpui_kit::test]
async fn a_rename_from_the_row_menu_can_be_cancelled_and_refuses_a_name_already_there(
    cx: &mut TestAppContext,
) {
    let instance = with_files(true);
    let window = open(cx, remembered(&instance, true));
    wait_for_id(cx, window, "entry-Empty").await;

    right_click(cx, window, "entry-Empty");
    wait_for_id(cx, window, "popup-menu").await;
    pick(cx, window, 1);
    wait_for_id(cx, window, "rename-input").await;
    type_text(cx, window, "Changed");
    press(cx, window, "escape");
    wait_for_gone(cx, window, "rename-input").await;
    assert!(exists(cx, window, "entry-Empty"));

    // A folder's whole name is chosen.
    press(cx, window, "f2");
    wait_for_id(cx, window, "rename-input").await;
    type_text(cx, window, "Photos");
    press(cx, window, "enter");
    wait_for_label(cx, window, "files-problem", |l| {
        l.contains("\u{201c}Photos\u{201d} is already in this folder")
    })
    .await;
    assert!(exists(cx, window, "entry-Empty"));
    assert_eq!(
        names_on(&instance, "/"),
        ["Empty", "Photos", "big.bin", "notes.txt"]
    );
}

#[gpui_kit::test]
async fn deleting_asks_first_and_says_the_drive_has_no_trash(cx: &mut TestAppContext) {
    let instance = with_files(true);
    let window = open(cx, remembered(&instance, true));
    wait_for_id(cx, window, "entry-notes.txt").await;

    click(cx, window, "entry-notes.txt");
    let ctrl = cx.update(|cx| Modifiers::secondary_key(cx));
    click_with(cx, window, "entry-Photos", ctrl);
    click(cx, window, "delete");
    wait_for_id(cx, window, "delete-warning").await;
    assert_eq!(
        label(cx, window, "delete-warning"),
        "Delete 2 items, including 1 folder and everything in it? The drive has no trash, so this cannot be undone."
    );
    click(cx, window, "keep");
    wait_for_gone(cx, window, "delete-warning").await;
    assert_eq!(
        names_on(&instance, "/"),
        ["Empty", "Photos", "big.bin", "notes.txt"]
    );

    press(cx, window, "delete");
    wait_for_id(cx, window, "delete-warning").await;
    click(cx, window, "confirm-delete");
    wait_for_gone(cx, window, "entry-Photos").await;
    assert!(!exists(cx, window, "entry-notes.txt"));
    assert_eq!(names_on(&instance, "/"), ["Empty", "big.bin"]);
}

/// Drags `from` onto `to`, as a mouse would.
fn drag(cx: &mut TestAppContext, window: AnyWindowHandle, from: &'static str, to: &'static str) {
    cx.update_window(window, |_, window, cx| window.drag_to(from, to, cx))
        .unwrap();
}

fn put_on(instance: &Instance, path: &str, content: &'static [u8]) {
    instance
        .client()
        .write(path, content, content.len() as u64)
        .unwrap();
}

#[gpui_kit::test]
async fn the_selected_rows_dragged_onto_a_folder_go_into_it(cx: &mut TestAppContext) {
    let instance = with_files(true);
    let window = open(cx, remembered(&instance, true));
    wait_for_id(cx, window, "entry-notes.txt").await;

    click(cx, window, "entry-notes.txt");
    let ctrl = cx.update(|cx| Modifiers::secondary_key(cx));
    click_with(cx, window, "entry-big.bin", ctrl);
    drag(cx, window, "entry-notes.txt", "entry-Empty");

    wait_for_gone(cx, window, "entry-notes.txt").await;
    assert!(!exists(cx, window, "entry-big.bin"));
    assert_eq!(names_on(&instance, "/Empty"), ["big.bin", "notes.txt"]);
    assert_eq!(on_drive(&instance, "/Empty/notes.txt"), b"hello");
}

#[gpui_kit::test]
async fn a_row_dragged_onto_the_breadcrumb_goes_there_and_can_replace_a_name(
    cx: &mut TestAppContext,
) {
    let instance = with_files(true);
    put_on(&instance, "/beach.jpg", b"rock");
    let window = open(cx, remembered(&instance, true));
    wait_for_id(cx, window, "entry-Photos").await;
    double_click(cx, window, "entry-Photos");
    wait_for_id(cx, window, "entry-beach.jpg").await;

    // A row not selected goes on its own.
    click(cx, window, "entry-Summer");
    drag(cx, window, "entry-beach.jpg", "crumb-0");
    wait_for_label(cx, window, "name-conflict", |l| {
        l == "\u{201c}beach.jpg\u{201d} is already in this folder."
    })
    .await;
    click(cx, window, "replace");

    wait_for_gone(cx, window, "entry-beach.jpg").await;
    assert!(exists(cx, window, "entry-Summer"));
    assert_eq!(on_drive(&instance, "/beach.jpg"), b"sand");
    assert_eq!(names_on(&instance, "/Photos"), ["Summer"]);
}

#[gpui_kit::test]
async fn a_move_onto_a_name_already_there_can_keep_both(cx: &mut TestAppContext) {
    let instance = with_files(true);
    put_on(&instance, "/Empty/notes.txt", b"other");
    let window = open(cx, remembered(&instance, true));
    wait_for_id(cx, window, "entry-notes.txt").await;

    drag(cx, window, "entry-notes.txt", "entry-Empty");
    wait_for_id(cx, window, "name-conflict").await;
    click(cx, window, "keep-both");

    wait_for_gone(cx, window, "entry-notes.txt").await;
    assert_eq!(
        names_on(&instance, "/Empty"),
        ["notes (1).txt", "notes.txt"]
    );
    assert_eq!(on_drive(&instance, "/Empty/notes.txt"), b"other");
    assert_eq!(on_drive(&instance, "/Empty/notes (1).txt"), b"hello");
}

fn disabled(cx: &mut TestAppContext, window: AnyWindowHandle, id: &'static str) -> bool {
    cx.update_window(window, |_, window, _| {
        window.find(id).disabled().unwrap_or(false)
    })
    .unwrap()
}

#[gpui_kit::test]
async fn move_to_picks_the_folder_and_refuses_a_folder_into_itself(cx: &mut TestAppContext) {
    let instance = with_files(true);
    let window = open(cx, remembered(&instance, true));
    wait_for_id(cx, window, "entry-Photos").await;

    click(cx, window, "entry-Photos");
    click(cx, window, "move-to");
    wait_for_id(cx, window, "pick-Photos").await;
    // Where it already is, it cannot go.
    assert!(disabled(cx, window, "move-here"));
    assert!(!exists(cx, window, "pick-notes.txt"));

    click(cx, window, "pick-Photos");
    wait_for_label(cx, window, "move-note", |l| {
        l == "A folder cannot go into itself"
    })
    .await;
    assert!(disabled(cx, window, "move-here"));

    click(cx, window, "pick-crumb-0");
    wait_for_id(cx, window, "pick-Empty").await;
    click(cx, window, "pick-Empty");
    cx.wait_for(window, PATIENCE, |window, _| {
        window
            .try_find("move-here")
            .is_some_and(|e| e.disabled() != Some(true))
    })
    .await;
    click(cx, window, "move-here");

    wait_for_gone(cx, window, "entry-Photos").await;
    assert_eq!(names_on(&instance, "/Empty"), ["Photos"]);
    assert_eq!(
        names_on(&instance, "/Empty/Photos"),
        ["Summer", "beach.jpg"]
    );
}

#[gpui_kit::test]
async fn a_running_scrub_shows_how_far_it_has_got_then_ends(cx: &mut TestAppContext) {
    let instance = common::slow_instance(Duration::from_millis(1500));
    let window = open(cx, remembered(&instance, true));

    // The Instance's own Scrub, due at start.
    on_overview(cx, window).await;
    wait_for_id(cx, window, "upkeep-progress").await;
    let busy = label(cx, window, "upkeep-busy");
    assert!(busy.contains("of 3 Chunks checked"), "{busy}");

    wait_for_id(cx, window, "run-scrub").await;
    assert!(!exists(cx, window, "upkeep-progress"));
}

/// Remembers `instance`, signed in with `secret`.
fn remembered_as(instance: &Instance, secret: &str) -> Remembered {
    let r = remembered(instance, false);
    r.signed_in(None, common::OWNER, &instance.address, secret)
        .unwrap();
    r
}

/// Adds the Admin Ana to `instance`; her Sign-in on "tablet", and its
/// secret.
fn ana(instance: &Instance) -> (zenkumo_instance::Client, String) {
    instance.client().add_user("Ana", common::PASSWORD).unwrap();
    let secret = zenkumo_instance::Client::sign_in(
        &instance.address.url,
        false,
        &zenkumo_instance::SignInDetails {
            user: "Ana",
            password: common::PASSWORD,
            machine: "tablet",
        },
    )
    .unwrap();
    let kept = secret.expose().to_owned();
    (
        zenkumo_instance::Client::new(&instance.address.url, secret, false).unwrap(),
        kept,
    )
}

/// The Users page, opened from `remembered`, once it lists the Owner.
async fn users(cx: &mut TestAppContext, remembered: Remembered) -> AnyWindowHandle {
    let window = open(cx, remembered);
    on_overview(cx, window).await;
    cx.update_window(window, |_, window, cx| {
        window.within("sidebar").click("0-4", cx);
    })
    .unwrap();
    wait_for_id(cx, window, "user-Khanh").await;
    window
}

#[gpui_kit::test]
async fn the_users_page_lists_each_user_with_their_role_and_adds_an_admin(cx: &mut TestAppContext) {
    let instance = instance(true);
    let window = users(cx, remembered(&instance, true)).await;
    assert_eq!(label(cx, window, "user-Khanh"), "Khanh, the Owner, you");
    assert!(!exists(cx, window, "remove-user-Khanh"));

    click(cx, window, "add-user");
    wait_for_id(cx, window, "new-user-name").await;
    type_into(cx, window, "new-user-name", "Ana");
    type_into(cx, window, "new-user-password", "short");
    type_into(cx, window, "new-user-repeat", "short");
    click(cx, window, "confirm-add-user");
    wait_for_id(cx, window, "new-user-password-error").await;
    type_into(cx, window, "new-user-password", " but longer now");
    type_into(cx, window, "new-user-repeat", " but longer now");
    click(cx, window, "confirm-add-user");

    wait_for_label(cx, window, "user-Ana", |l| l == "Ana, an Admin").await;
    assert!(!exists(cx, window, "new-user-name"));
}

#[gpui_kit::test]
async fn an_admin_sees_nothing_to_change_on_the_owners_row(cx: &mut TestAppContext) {
    let instance = instance(true);
    let (_, ana) = ana(&instance);
    instance.client().add_user("Bao", common::PASSWORD).unwrap();
    let window = users(cx, remembered_as(&instance, &ana)).await;
    wait_for_id(cx, window, "user-Bao").await;

    assert!(!exists(cx, window, "remove-user-Khanh"));
    assert!(!exists(cx, window, "reset-user-Khanh"));
    assert!(exists(cx, window, "remove-user-Bao"));
    assert!(!exists(cx, window, "hand-over-Bao"));
}

#[gpui_kit::test]
async fn a_users_password_is_reset_and_a_user_removed_after_asking(cx: &mut TestAppContext) {
    let instance = instance(true);
    let (ana, _) = ana(&instance);
    let window = users(cx, remembered(&instance, true)).await;
    wait_for_id(cx, window, "user-Ana").await;

    click(cx, window, "reset-user-Ana");
    wait_for_id(cx, window, "reset-password-new").await;
    type_into(cx, window, "reset-password-new", "reset by the Owner");
    type_into(cx, window, "reset-password-repeat", "reset by the Owner");
    click(cx, window, "confirm-reset-password");
    wait_for_label(cx, window, "users-done", |l| l.contains("Ana")).await;
    assert!(ana.sign_ins().is_err(), "Ana was signed out everywhere");

    click(cx, window, "remove-user-Ana");
    wait_for_label(cx, window, "remove-user-warning", |l| l.contains("Ana")).await;
    click(cx, window, "confirm-remove-user");
    wait_for_gone(cx, window, "user-Ana").await;
}

#[gpui_kit::test]
async fn the_owner_hands_ownership_over_after_asking(cx: &mut TestAppContext) {
    let instance = instance(true);
    ana(&instance);
    let window = users(cx, remembered(&instance, true)).await;
    wait_for_id(cx, window, "user-Ana").await;

    click(cx, window, "hand-over-Ana");
    wait_for_label(cx, window, "hand-over-warning", |l| l.contains("Admin")).await;
    click(cx, window, "confirm-hand-over");

    wait_for_label(cx, window, "user-Ana", |l| l == "Ana, the Owner").await;
    wait_for_label(cx, window, "user-Khanh", |l| l == "Khanh, an Admin, you").await;
    assert!(!exists(cx, window, "hand-over-Ana"));
}

#[gpui_kit::test]
async fn your_password_is_changed_in_settings_and_your_other_computers_sign_out(
    cx: &mut TestAppContext,
) {
    let instance = instance(true);
    let phone = instance.elsewhere();
    let window = settings(cx, &instance).await;

    type_into(cx, window, "current-password", common::PASSWORD);
    type_into(cx, window, "new-password", "a new password, long enough");
    type_into(cx, window, "repeat-password", "a new password, long enough");
    scroll_by(cx, window, 200.);
    click(cx, window, "change-password");

    wait_for_id(cx, window, "password-changed").await;
    assert!(phone.sign_ins().is_err());
    assert!(instance.client().sign_ins().is_ok());
}

#[gpui_kit::test]
async fn an_app_password_is_revoked_from_the_sign_ins_page(cx: &mut TestAppContext) {
    let instance = instance(true);
    let made = instance.client().make_app_password("Finder").unwrap();
    let (window, _) = sign_ins(cx, &instance).await;
    let row = leak(format!("app-password-{}", made.id));
    wait_for_label(cx, window, row, |l| l.starts_with("Finder, made ")).await;

    click(cx, window, leak(format!("revoke-app-password-{}", made.id)));
    wait_for_label(cx, window, "revoke-warning", |l| l.contains("Finder")).await;
    click(cx, window, "confirm-revoke");

    wait_for_gone(cx, window, row).await;
    assert_eq!(instance.client().app_passwords().unwrap(), []);
}

/// Remembers `home` and then `work`, both signed in as the Owner; the ids
/// they were given.
fn two_instances(home: &Instance, work: &Instance) -> (Remembered, u64, u64) {
    let r = remembered(home, false);
    let a = r
        .signed_in(None, common::OWNER, &home.address, &home.token)
        .unwrap();
    let b = r
        .signed_in(None, common::OWNER, &work.address, &work.token)
        .unwrap();
    (r, a, b)
}

#[gpui_kit::test]
async fn several_instances_are_listed_and_switched_between(cx: &mut TestAppContext) {
    let (home, work) = (instance(true), instance(true));
    let (r, _, work_id) = two_instances(&home, &work);
    let window = open(cx, r);

    wait_for_id(cx, window, "files").await;
    assert_eq!(label(cx, window, "instance-address"), home.address.url);
    let port = |i: &Instance| i.address.url.rsplit(':').next().unwrap().to_owned();
    assert!(label(cx, window, "instance-0").ends_with(&port(&home)));
    assert!(label(cx, window, "instance-1").ends_with(&port(&work)));

    click(cx, window, "instance-1");
    let url = work.address.url.clone();
    wait_for_label(cx, window, "instance-address", move |l| l == url).await;
    wait_for_id(cx, window, "files").await;
    let settings = Settings::at(home.dir.path().join("desktop.json"));
    assert_eq!(settings.shown(), Some(work_id));
}

#[gpui_kit::test]
async fn the_window_opens_on_the_instance_shown_last(cx: &mut TestAppContext) {
    let (home, work) = (instance(true), instance(true));
    let (r, _, work_id) = two_instances(&home, &work);
    r.settings.show(work_id).unwrap();

    let window = open(cx, r);

    let url = work.address.url.clone();
    wait_for_label(cx, window, "instance-address", move |l| l == url).await;
}

#[gpui_kit::test]
async fn adding_an_instance_keeps_the_one_signed_in_to(cx: &mut TestAppContext) {
    let (home, work) = (instance(true), instance(true));
    let window = open(cx, remembered(&home, true));
    wait_for_id(cx, window, "files").await;

    click(cx, window, "add-instance");
    wait_for_id(cx, window, "address").await;
    type_into(cx, window, "address", &work.address.url);
    type_into(cx, window, "user", common::OWNER);
    type_into(cx, window, "password", common::PASSWORD);
    click(cx, window, "sign-in");

    let url = work.address.url.clone();
    wait_for_label(cx, window, "instance-address", move |l| l == url).await;
    let settings = Settings::at(home.dir.path().join("desktop.json"));
    let urls: Vec<String> = settings
        .instances()
        .into_iter()
        .map(|k| k.address.url)
        .collect();
    assert_eq!(urls, [home.address.url.clone(), work.address.url.clone()]);

    click(cx, window, "instance-0");
    let url = home.address.url.clone();
    wait_for_label(cx, window, "instance-address", move |l| l == url).await;
}

#[gpui_kit::test]
async fn adding_an_instance_can_go_back_to_the_others(cx: &mut TestAppContext) {
    let home = instance(true);
    let window = open(cx, remembered(&home, true));
    wait_for_id(cx, window, "files").await;

    click(cx, window, "add-instance");
    wait_for_id(cx, window, "back-from-adding").await;
    assert!(label(cx, window, "back-from-adding").starts_with("\u{2190} Back to "));
    click(cx, window, "back-from-adding");

    wait_for_id(cx, window, "files").await;
    assert!(exists(cx, window, "instance-0"));
    assert!(!exists(cx, window, "instance-1"), "the new one was dropped");
}

#[gpui_kit::test]
async fn escape_goes_back_from_adding_an_instance(cx: &mut TestAppContext) {
    let home = instance(true);
    let window = open(cx, remembered(&home, true));
    wait_for_id(cx, window, "files").await;

    click(cx, window, "add-instance");
    wait_for_id(cx, window, "address").await;
    type_into(cx, window, "address", "https://example.org");
    press(cx, window, "escape");

    wait_for_id(cx, window, "files").await;
    assert!(!exists(cx, window, "instance-1"), "the new one was dropped");
}

#[gpui_kit::test]
async fn the_first_sign_in_has_nothing_to_go_back_to(cx: &mut TestAppContext) {
    let home = instance(true);
    let window = open(cx, remembered(&home, false));
    wait_for_id(cx, window, "address").await;
    assert!(!exists(cx, window, "back-from-adding"));
}

#[gpui_kit::test]
async fn signing_out_of_one_instance_keeps_the_other(cx: &mut TestAppContext) {
    let (home, work) = (instance(true), instance(true));
    let (r, _, work_id) = two_instances(&home, &work);
    let window = open(cx, r);
    wait_for_id(cx, window, "files").await;

    click(cx, window, "sign-out");

    let url = work.address.url.clone();
    wait_for_label(cx, window, "instance-address", move |l| l == url).await;
    let settings = Settings::at(home.dir.path().join("desktop.json"));
    let kept: Vec<u64> = settings.instances().into_iter().map(|k| k.id).collect();
    assert_eq!(kept, [work_id]);
    assert!(!exists(cx, window, "instance-1"));
}

#[gpui_kit::test]
async fn signing_in_again_as_the_same_user_lists_the_instance_once(cx: &mut TestAppContext) {
    let home = instance(true);
    let window = open(cx, remembered(&home, true));
    wait_for_id(cx, window, "files").await;

    click(cx, window, "add-instance");
    wait_for_id(cx, window, "address").await;
    type_into(cx, window, "address", &home.address.url);
    type_into(cx, window, "user", &common::OWNER.to_lowercase());
    type_into(cx, window, "password", common::PASSWORD);
    click(cx, window, "sign-in");

    wait_for_id(cx, window, "files").await;
    cx.run_until_parked();
    assert!(exists(cx, window, "instance-0"));
    assert!(!exists(cx, window, "instance-1"), "the older one ended");
    let settings = Settings::at(home.dir.path().join("desktop.json"));
    assert_eq!(settings.instances().len(), 1);
}
