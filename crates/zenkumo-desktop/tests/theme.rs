//! The theme chosen in Settings, remembered in `desktop.json` (#207).

use zenkumo_desktop::remember::Settings;
use zenkumo_desktop::sign_in::InstanceAddress;
use zenkumo_desktop::theme::ThemeChoice;

fn home() -> InstanceAddress {
    InstanceAddress {
        url: "https://zenkumo.home:7878".into(),
        allow_plain_http: false,
    }
}

#[test]
fn the_theme_chosen_is_remembered_and_read_back() {
    let dir = tempfile::tempdir().unwrap();
    let settings = Settings::at(dir.path().join("desktop.json"));
    assert_eq!(settings.theme(), ThemeChoice::System, "nothing kept yet");

    let id = settings.remember(None, "Khanh", &home()).unwrap();
    settings.choose_theme(ThemeChoice::Dark).unwrap();

    let read_again = Settings::at(dir.path().join("desktop.json"));
    assert_eq!(read_again.theme(), ThemeChoice::Dark);
    assert_eq!(read_again.instance(id).map(|k| k.address), Some(home()));
}

#[test]
fn a_desktop_json_from_1_3_reads_as_system_with_no_instance() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("desktop.json");
    std::fs::write(
        &file,
        r#"{ "url": "https://zenkumo.home:7878", "allow_plain_http": false }"#,
    )
    .unwrap();

    let settings = Settings::at(file);

    assert_eq!(settings.theme(), ThemeChoice::System);
    // 1.3 is not carried over: its Sign-in was kept under another name.
    assert_eq!(settings.instances(), &[]);
}

#[test]
fn signing_in_again_or_out_keeps_the_theme() {
    let dir = tempfile::tempdir().unwrap();
    let settings = Settings::at(dir.path().join("desktop.json"));
    settings.choose_theme(ThemeChoice::Light).unwrap();

    let id = settings.remember(None, "Khanh", &home()).unwrap();
    assert_eq!(settings.theme(), ThemeChoice::Light);

    settings.forget(id);
    assert_eq!(settings.instance(id), None);
    assert_eq!(settings.theme(), ThemeChoice::Light);
}
