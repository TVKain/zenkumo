//! The window, driven headless through its controls against a real
//! Instance.

mod common;

use std::time::Duration;

use common::{Instance, PASSPHRASE, Relay, instance, unlocked_then_restarted};
use gpui_kit::test::{TestAppContextExt, TestWindowExt};
use gpui_kit::{
    AnyWindowHandle, AppContext, Bounds, Point, TestAppContext, WindowBounds, WindowOptions, px,
    size,
};
use zenkumo_desktop::remember::{ForThisRun, Remembered, Settings, TokenStore};
use zenkumo_desktop::ui::ZenkumoApp;

/// Long enough for a real round trip to the Instance.
const PATIENCE: Duration = Duration::from_secs(30);

/// Remembers `instance` and its Device Token, or nothing.
fn remembered(instance: &Instance, signed_in: bool) -> Remembered {
    let settings = Settings::at(instance.dir.path().join("desktop.json"));
    let tokens = ForThisRun::default();
    if signed_in {
        settings.remember(&instance.address).unwrap();
        tokens.set(&instance.token).unwrap();
    }
    Remembered {
        settings,
        tokens: Box::new(tokens),
        no_keychain: None,
    }
}

/// How often the app looks at the Instance in these tests.
const POLL: Duration = Duration::from_secs(2);

/// Remembers the Instance at `url`, with `instance`'s Device Token.
fn remembered_at(instance: &Instance, url: &str) -> Remembered {
    let mut address = instance.address.clone();
    url.clone_into(&mut address.url);
    let r = remembered(instance, false);
    r.settings.remember(&address).unwrap();
    r.tokens.set(&instance.token).unwrap();
    r
}

fn open(cx: &mut TestAppContext, remembered: Remembered) -> AnyWindowHandle {
    open_polling(cx, remembered, POLL)
}

/// Opens the window, looking at the Instance every `every`.
fn open_polling(
    cx: &mut TestAppContext,
    remembered: Remembered,
    every: Duration,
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
            cx.new(|cx| ZenkumoApp::new(remembered, window, cx).polling_every(every))
        })
        .expect("open the window")
        .0
    })
}

async fn wait_for_id(cx: &mut TestAppContext, window: AnyWindowHandle, id: &'static str) {
    cx.wait_for(window, PATIENCE, |window, _| window.try_find(id).is_some())
        .await;
}

fn type_into(cx: &mut TestAppContext, window: AnyWindowHandle, id: &'static str, text: &str) {
    cx.update_window(window, |_, window, cx| {
        window.click(id, cx);
        window.input(text, cx);
    })
    .unwrap();
}

fn click(cx: &mut TestAppContext, window: AnyWindowHandle, id: &'static str) {
    cx.update_window(window, |_, window, cx| window.click(id, cx))
        .unwrap();
}

fn exists(cx: &mut TestAppContext, window: AnyWindowHandle, id: &'static str) -> bool {
    cx.update_window(window, |_, window, cx| {
        window.render_frame(cx);
        window.try_find(id).is_some()
    })
    .unwrap()
}

fn label(cx: &mut TestAppContext, window: AnyWindowHandle, id: &'static str) -> String {
    cx.update_window(window, |_, window, _| {
        window.find(id).label().unwrap_or_default().to_owned()
    })
    .unwrap()
}

#[gpui_kit::test]
async fn unlocking_a_locked_instance_shows_the_overview(cx: &mut TestAppContext) {
    let instance = instance(false);
    let window = open(cx, remembered(&instance, true));

    wait_for_id(cx, window, "passphrase").await;
    type_into(cx, window, "passphrase", PASSPHRASE);
    click(cx, window, "unlock");

    wait_for_id(cx, window, "replication-factor").await;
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
async fn signing_in_remembers_the_instance_and_the_device_token(cx: &mut TestAppContext) {
    let instance = instance(true);
    let window = open(cx, remembered(&instance, false));

    wait_for_id(cx, window, "address").await;
    type_into(cx, window, "address", &instance.address.url);
    type_into(cx, window, "device-token", &instance.token);
    click(cx, window, "sign-in");

    wait_for_id(cx, window, "replication-factor").await;
    let settings = Settings::at(instance.dir.path().join("desktop.json"));
    assert_eq!(settings.instance(), Some(instance.address.clone()));
    assert_eq!(
        label(cx, window, "health"),
        "Health: Healthy: nothing needs you"
    );
}

#[gpui_kit::test]
async fn an_unknown_device_token_is_said_next_to_the_token(cx: &mut TestAppContext) {
    let instance = instance(true);
    let window = open(cx, remembered(&instance, false));

    wait_for_id(cx, window, "address").await;
    type_into(cx, window, "address", &instance.address.url);
    type_into(cx, window, "device-token", "not-a-token");
    click(cx, window, "sign-in");

    wait_for_id(cx, window, "device-token-error").await;
    assert!(label(cx, window, "device-token-error").contains("does not know this Device Token"));
}

#[gpui_kit::test]
async fn signing_out_forgets_the_instance(cx: &mut TestAppContext) {
    let instance = instance(true);
    let window = open(cx, remembered(&instance, true));

    wait_for_id(cx, window, "replication-factor").await;
    click(cx, window, "sign-out");

    wait_for_id(cx, window, "address").await;
    let settings = Settings::at(instance.dir.path().join("desktop.json"));
    assert_eq!(settings.instance(), None);
}

#[gpui_kit::test]
async fn an_unreachable_instance_is_said_and_retried(cx: &mut TestAppContext) {
    let instance = instance(true);
    let relay = Relay::to(&instance.address.url);
    // Polls far apart, so only Retry can clear the banner in time.
    let every = POLL * 4;
    let window = open_polling(cx, remembered_at(&instance, &relay.url), every);
    wait_for_id(cx, window, "replication-factor").await;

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
    wait_for_id(cx, window, "replication-factor").await;

    relay.switch(&after_restart);
    wait_for_id(cx, window, "passphrase").await;
}

#[gpui_kit::test]
async fn what_needs_attention_is_said_on_the_overview(cx: &mut TestAppContext) {
    let instance = instance(true);
    instance.add_account("tiny", Some(1000));
    let window = open(cx, remembered(&instance, true));

    wait_for_id(cx, window, "attention-0").await;
    assert_eq!(
        label(cx, window, "attention-0"),
        "1 Storage Account is Full: new Replicas go to the others"
    );
}
