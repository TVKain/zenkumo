//! The icons the app draws: gpui-kit's own, plus the few it lacks; and the
//! app's own icon.

use std::borrow::Cow;
use std::sync::Arc;

use gpui_kit::{AssetSource, Result, SharedString};

gpui_kit::assets::icon_assets!(
    ExtraIcons,
    [
        Download,
        FolderInput,
        FolderPlus,
        FolderUp,
        Laptop,
        LogOut,
        Trash,
        Upload,
        Users
    ]
);

/// gpui-kit's component icons and this app's extras.
pub struct Assets;

impl AssetSource for Assets {
    fn load(&self, path: &str) -> Result<Option<Cow<'static, [u8]>>> {
        if let Some(bytes) = ExtraIcons.load(path)? {
            return Ok(Some(bytes));
        }
        gpui_kit::assets::Assets.load(path)
    }

    fn list(&self, path: &str) -> Result<Vec<SharedString>> {
        let mut paths = gpui_kit::assets::Assets.list(path)?;
        paths.extend(ExtraIcons.list(path)?);
        paths.sort();
        paths.dedup();
        Ok(paths)
    }
}

/// What the app's windows say they belong to: Wayland finds the desktop
/// entry, and so the icon, by it.
pub const APP_ID: &str = "zenkumo-desktop";

/// The app's icon at 256 px, for X11 windows; Windows takes it from the
/// .exe, macOS from the bundle.
///
/// # Panics
///
/// Never: the icon is built in, and a test decodes it.
#[must_use]
pub fn window_icon() -> Arc<image::RgbaImage> {
    let png = include_bytes!("../packaging/icons/zenkumo-desktop.png");
    let icon = image::load_from_memory_with_format(png, image::ImageFormat::Png)
        .expect("the icon, made by packaging/icons/make-icons.sh, is a PNG");
    Arc::new(icon.into_rgba8())
}

/// How big the tray icon is drawn; the tray scales it to fit.
const TRAY_SIZE: u32 = 64;

/// The app's icon for the tray, with a red dot in its corner when
/// something `needs_attention`.
#[must_use]
pub fn tray_icon(needs_attention: bool) -> image::RgbaImage {
    let mut icon = image::imageops::resize(
        window_icon().as_ref(),
        TRAY_SIZE,
        TRAY_SIZE,
        image::imageops::FilterType::Triangle,
    );
    if needs_attention {
        let (centre, radius) = (52.0_f32, 11.0_f32);
        for (x, y, pixel) in icon.enumerate_pixels_mut() {
            #[allow(clippy::cast_precision_loss)]
            let (dx, dy) = (x as f32 + 0.5 - centre, y as f32 + 0.5 - centre);
            let from_centre = dx.hypot(dy);
            if from_centre <= radius {
                *pixel = image::Rgba([220, 38, 38, 255]);
            } else if from_centre <= radius + 2.0 {
                // A white ring, so the dot shows on any tray.
                *pixel = image::Rgba([255, 255, 255, 255]);
            }
        }
    }
    icon
}
