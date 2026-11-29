//! Launch at login: the entry each OS starts the app from, hidden (#139).

use std::path::Path;

use zenkumo_desktop::assets::APP_ID;
use zenkumo_desktop::autostart::Autostart;

const APP: &str = "/opt/Zenkumo/zenkumo-desktop";

#[test]
fn on_linux_it_is_an_autostart_desktop_entry() {
    let dir = tempfile::tempdir().unwrap();
    let autostart = Autostart::desktop_entry_in(&dir.path().join("autostart"));
    assert!(!autostart.is_on());

    autostart.set(true, Path::new(APP)).unwrap();

    assert!(autostart.is_on());
    let entry = std::fs::read_to_string(
        dir.path()
            .join("autostart")
            .join(format!("{APP_ID}.desktop")),
    )
    .unwrap();
    assert!(
        entry
            .lines()
            .any(|l| l == format!("Exec=\"{APP}\" --hidden")),
        "{entry}"
    );
    autostart.set(false, Path::new(APP)).unwrap();
    assert!(!autostart.is_on());
    autostart.set(false, Path::new(APP)).unwrap();
}

#[test]
fn on_macos_it_is_a_launch_agent() {
    let dir = tempfile::tempdir().unwrap();
    let autostart = Autostart::launch_agent_in(&dir.path().join("LaunchAgents"));

    autostart.set(true, Path::new(APP)).unwrap();

    assert!(autostart.is_on());
    let plist = std::fs::read_to_string(
        dir.path()
            .join("LaunchAgents")
            .join(format!("{APP_ID}.plist")),
    )
    .unwrap();
    assert!(
        plist.contains(&format!("<string>{APP}</string>")),
        "{plist}"
    );
    assert!(plist.contains("<string>--hidden</string>"), "{plist}");
    assert!(plist.contains("<key>RunAtLoad</key>"), "{plist}");
    autostart.set(false, Path::new(APP)).unwrap();
    assert!(!autostart.is_on());
}

#[cfg(windows)]
#[test]
fn on_windows_it_is_a_run_value() {
    let autostart = Autostart::run_value_named("ZenkumoDesktopTest");
    autostart
        .set(true, Path::new(r"C:\Zenkumo\zenkumo-desktop.exe"))
        .unwrap();
    assert!(autostart.is_on());
    autostart
        .set(false, Path::new(r"C:\Zenkumo\zenkumo-desktop.exe"))
        .unwrap();
    assert!(!autostart.is_on());
}
