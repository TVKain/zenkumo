//! Zenkumo's notifications say they are from Zenkumo, not PowerShell
//! (#208).

use zenkumo_desktop::toasts::TOAST_ID;

#[test]
fn zenkumo_has_an_app_user_model_id_of_its_own() {
    assert_eq!(TOAST_ID, "Zenkumo.Desktop");
    assert!(!TOAST_ID.contains(' ') && TOAST_ID.len() <= 128);
}

/// Registers under a test ID, so the app's own registration is untouched.
#[cfg(windows)]
#[test]
fn on_windows_the_id_is_registered_with_a_name_and_icon_and_given_to_the_process() {
    use std::process::Command;
    use zenkumo_desktop::toasts::{register_as, set_for_this_process, this_process_id, unregister};

    const ID: &str = "Zenkumo.Desktop.Test";
    let dir = tempfile::tempdir().unwrap();

    let icon = register_as(ID, dir.path()).unwrap();

    assert!(std::fs::read(&icon).unwrap().starts_with(b"\x89PNG"));
    let key = format!(r"HKCU\Software\Classes\AppUserModelId\{ID}");
    let out = Command::new("reg").args(["query", &key]).output().unwrap();
    let listed = String::from_utf8_lossy(&out.stdout);
    assert!(
        listed.contains("DisplayName") && listed.contains("Zenkumo"),
        "{listed}"
    );
    assert!(listed.contains(&icon.display().to_string()), "{listed}");

    set_for_this_process(ID).unwrap();
    assert_eq!(this_process_id().as_deref(), Some(ID));

    // notify-rust keeps the ID to itself, but shows it.
    let notice = zenkumo_desktop::toasts::notice("Title", "Body");
    assert!(
        format!("{notice:?}").contains(&format!("{TOAST_ID:?}")),
        "{notice:?}"
    );

    unregister(ID).unwrap();
    assert!(
        !Command::new("reg")
            .args(["query", &key])
            .output()
            .unwrap()
            .status
            .success()
    );
}
