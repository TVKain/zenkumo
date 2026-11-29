//! The app's icon, as its windows and the OS find it (#178).

use std::path::Path;

use zenkumo_desktop::assets::{APP_ID, window_icon};

#[test]
fn the_window_icon_is_the_apps_256_px_icon() {
    let icon = window_icon();
    assert_eq!((icon.width(), icon.height()), (256, 256));
    // Drawn, not blank: some pixels are opaque, the corners are not.
    assert!(icon.pixels().any(|p| p.0[3] == 255));
    assert_eq!(icon.get_pixel(0, 0).0[3], 0);
}

#[test]
fn the_app_id_names_the_desktop_entry_so_linux_shows_its_icon() {
    let entry = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("packaging")
        .join(format!("{APP_ID}.desktop"));
    let entry = std::fs::read_to_string(entry).expect("a desktop entry named after the app id");
    assert!(entry.lines().any(|l| l == format!("Icon={APP_ID}")));
}
