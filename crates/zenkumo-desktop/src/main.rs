//! Opens the Zenkumo window.

// A window, not a console, on Windows; debug builds keep the console for
// their logs.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use gpui_kit::component::Theme;
use gpui_kit::{AppContext, Bounds, TitlebarOptions, WindowBounds, WindowOptions, px, size};
use zenkumo_desktop::assets::{APP_ID, Assets, window_icon};
use zenkumo_desktop::remember::Remembered;
use zenkumo_desktop::ui::ZenkumoApp;

fn main() {
    if std::env::args().nth(1).as_deref() == Some("--version") {
        println!("zenkumo-desktop {}", env!("CARGO_PKG_VERSION"));
        return;
    }
    gpui_kit::application().with_assets(Assets).run(|cx| {
        gpui_kit::init(cx);
        let bounds = Bounds::centered(None, size(px(960.), px(640.)), cx);
        let options = WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(bounds)),
            titlebar: Some(TitlebarOptions {
                title: Some("Zenkumo".into()),
                ..TitlebarOptions::default()
            }),
            app_id: Some(APP_ID.into()),
            icon: Some(window_icon()),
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
