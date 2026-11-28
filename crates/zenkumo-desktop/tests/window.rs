//! The window, driven headless through its controls against a real
//! Instance.

mod common;

use std::time::Duration;

use common::{Instance, PASSPHRASE, instance};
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

fn open(cx: &mut TestAppContext, remembered: Remembered) -> AnyWindowHandle {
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
            cx.new(|cx| ZenkumoApp::new(remembered, window, cx))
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
    assert!(label(cx, window, "health").starts_with("Health: Healthy"));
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
