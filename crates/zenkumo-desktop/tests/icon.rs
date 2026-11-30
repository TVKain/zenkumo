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

/// Every icon the app draws is in its assets: one that isn't draws as
/// nothing, leaving a gap before its button's label (#202).
#[test]
fn every_icon_the_app_draws_is_in_its_assets() {
    use gpui_kit::AssetSource;
    use gpui_kit::assets::IconName;
    use zenkumo_desktop::assets::Assets;

    let mut source = String::new();
    let mut dirs = vec![Path::new(env!("CARGO_MANIFEST_DIR")).join("src")];
    while let Some(dir) = dirs.pop() {
        for entry in std::fs::read_dir(dir).expect("the source folder") {
            let path = entry.expect("a source entry").path();
            if path.is_dir() {
                dirs.push(path);
            } else if path.extension().is_some_and(|e| e == "rs") {
                source.push_str(&std::fs::read_to_string(path).expect("a source file"));
            }
        }
    }

    let used: Vec<IconName> = IconName::ALL
        .iter()
        .copied()
        .filter(|icon| {
            let named = format!("IconName::{icon:?}");
            source.match_indices(&named).any(|(at, _)| {
                !source[at + named.len()..].starts_with(|c: char| c.is_alphanumeric() || c == '_')
            })
        })
        .collect();
    assert!(
        used.contains(&IconName::Folder),
        "the scan finds the icons used"
    );

    let missing: Vec<String> = used
        .into_iter()
        .filter(|icon| Assets.load(&icon.path()).ok().flatten().is_none())
        .map(|icon| format!("{icon:?}"))
        .collect();
    assert!(missing.is_empty(), "not in the app's assets: {missing:?}");
}
