//! Opens the Zenkumo window.

use gpui_kit::component::Theme;
use gpui_kit::{AppContext, Bounds, WindowBounds, WindowOptions, px, size};
use zenkumo_desktop::assets::Assets;
use zenkumo_desktop::remember::Remembered;
use zenkumo_desktop::ui::ZenkumoApp;

fn main() {
    gpui_kit::application().with_assets(Assets).run(|cx| {
        gpui_kit::init(cx);
        let bounds = Bounds::centered(None, size(px(960.), px(640.)), cx);
        let options = WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(bounds)),
            ..WindowOptions::default()
        };
        gpui_kit::open_window(options, cx, |window, cx| {
            Theme::sync_system_appearance(Some(window), cx);
            window
                .observe_window_appearance(|window, cx| {
                    Theme::sync_system_appearance(Some(window), cx);
                })
                .detach();
            let remembered = Remembered::on_this_computer();
            cx.new(|cx| ZenkumoApp::new(remembered, window, cx))
        })
        .expect("open the Zenkumo window");
        cx.on_window_closed(|cx, _| cx.quit()).detach();
    });
}
