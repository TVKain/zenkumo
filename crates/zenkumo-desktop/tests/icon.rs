//! The app's icon, as its windows and the OS find it (#178).

use std::path::Path;

use zenkumo_desktop::assets::{APP_ID, tray_icon, window_icon};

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

#[test]
fn the_tray_icon_gets_a_dot_when_something_needs_attention() {
    let calm = tray_icon(false);
    let dot = tray_icon(true);
    assert_eq!((calm.width(), calm.height()), (64, 64));
    assert_eq!((dot.width(), dot.height()), (64, 64));

    // The dot sits in the bottom-right corner, where the cloud is not.
    let corner = |icon: &image::RgbaImage| *icon.get_pixel(54, 54);
    assert_ne!(corner(&calm), corner(&dot));
    let [r, g, b, a] = corner(&dot).0;
    assert_eq!(a, 255);
    assert!(r > 200 && g < 100 && b < 100, "a red dot, got {r},{g},{b}");
    // The rest is the same icon.
    assert_eq!(calm.get_pixel(20, 32), dot.get_pixel(20, 32));
}
