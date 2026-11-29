//! Opens the Zenkumo window, and keeps Zenkumo in the tray while it is
//! closed (#139).

// A window, not a console, on Windows; debug builds keep the console for
// their logs.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use std::cell::RefCell;
use std::path::PathBuf;
use std::rc::Rc;
use std::time::{Duration, Instant};

use gpui_kit::component::Theme;
use gpui_kit::{
    App, AppContext, Bounds, QuitMode, TitlebarOptions, WindowBounds, WindowOptions, px, size,
};
use zenkumo_core::SignInSecret;
use zenkumo_desktop::assets::{APP_ID, Assets, window_icon};
use zenkumo_desktop::autostart::{Autostart, HIDDEN};
use zenkumo_desktop::background::{Notice, Watch, look};
use zenkumo_desktop::remember::Remembered;
use zenkumo_desktop::tray::{Tray, TrayAction};
use zenkumo_desktop::ui::{LaunchAtLogin, ZenkumoApp, kept_drive};
use zenkumo_instance::Client;

/// How often the app looks at the Instance for the tray.
const LOOK_EVERY: Duration = Duration::from_secs(15);
/// How often the tray's menu is checked for a choice.
const CHOICES_EVERY: Duration = Duration::from_millis(200);

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.first().map(String::as_str) == Some("--version") {
        println!("zenkumo-desktop {}", env!("CARGO_PKG_VERSION"));
        return;
    }
    let hidden = args.iter().any(|a| a == HIDDEN);
    gpui_kit::application().with_assets(Assets).run(move |cx| {
        gpui_kit::init(cx);
        // Before anything is shown, so the taskbar and the notifications
        // name Zenkumo; without it they still show, as PowerShell's.
        let _ = zenkumo_desktop::toasts::register();
        let tray = Tray::start().map(|t| Rc::new(RefCell::new(t)));
        if let Some(tray) = &tray {
            if let (Some(autostart), Some(app)) = (Autostart::on_this_computer(), this_app()) {
                cx.set_global(LaunchAtLogin { autostart, app });
            }
            watch_the_instance(tray.clone(), cx);
            take_tray_choices(tray.clone(), cx);
        }
        // Without a tray there is nothing to start hidden into.
        if !hidden || tray.is_none() {
            open_main_window(cx);
        }
        if tray.is_some() {
            // Closing the window leaves Zenkumo in the tray; Quit is in its
            // menu.
            cx.set_quit_mode(QuitMode::Explicit);
            cx.on_window_closed(|cx, _| {
                if cx.windows().is_empty() {
                    say_it_is_still_running();
                }
            })
            .detach();
        } else {
            cx.set_quit_mode(QuitMode::LastWindowClosed);
        }
    });
}

/// What starts this app again: the `AppImage` itself, not the binary it
/// mounts somewhere new each run.
fn this_app() -> Option<PathBuf> {
    std::env::var_os("APPIMAGE")
        .map(PathBuf::from)
        .or_else(|| std::env::current_exe().ok())
}

/// Opens the window, or brings it forward if it is open.
fn open_main_window(cx: &mut App) {
    if let Some(window) = cx.windows().first() {
        window
            .update(cx, |_, window, _| window.activate_window())
            .ok();
        return;
    }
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
}

/// The first time the window closes to the tray, says where Zenkumo went.
fn say_it_is_still_running() {
    let Some(marker) = dirs::config_dir().map(|d| d.join("zenkumo").join("desktop-told-tray"))
    else {
        return;
    };
    if marker.exists() {
        return;
    }
    tell(&Notice {
        title: "Zenkumo is still running".into(),
        body:
            "It's in the tray, and tells you if anything needs you. Quit it from the tray's menu."
                .into(),
    });
    if let Some(dir) = marker.parent() {
        let _ = std::fs::create_dir_all(dir).and_then(|()| std::fs::write(&marker, ""));
    }
}

/// Shows a desktop notification, without waiting for it.
fn tell(notice: &Notice) {
    let (title, body) = (notice.title.clone(), notice.body.clone());
    std::thread::spawn(move || {
        let _ = zenkumo_desktop::toasts::notice(&title, &body).show();
    });
}

/// Looks at the Instance every `LOOK_EVERY`, says in the tray how it is,
/// and tells the user when that changes.
fn watch_the_instance(tray: Rc<RefCell<Tray>>, cx: &mut App) {
    let remembered = Remembered::on_this_computer();
    cx.spawn(async move |cx| {
        let mut watch = Watch::default();
        loop {
            // Read each time: the window may have signed in or out since.
            let signed_in = remembered.settings.instance().zip(remembered.tokens.get());
            let seen = match signed_in {
                Some((instance, token)) => {
                    cx.background_spawn(async move {
                        Client::new(
                            &instance.url,
                            SignInSecret::new(token),
                            instance.allow_plain_http,
                        )
                        .ok()
                        .and_then(|client| look(&client))
                    })
                    .await
                }
                None => None,
            };
            if let Some(seen) = seen {
                for notice in watch.saw(seen, Instant::now()) {
                    tell(&notice);
                }
            } else {
                watch = Watch::default();
            }
            tray.borrow_mut()
                .show(&watch.status_line(), watch.needs_attention());
            cx.background_executor().timer(LOOK_EVERY).await;
        }
    })
    .detach();
}

/// Does what the user chooses from the tray.
fn take_tray_choices(tray: Rc<RefCell<Tray>>, cx: &mut App) {
    cx.spawn(async move |cx| {
        loop {
            let chosen = tray.borrow().chosen();
            for action in chosen {
                cx.update(|cx| match action {
                    TrayAction::Open => open_main_window(cx),
                    TrayAction::OpenDrive => match kept_drive(cx) {
                        Some(mounted) => {
                            std::thread::spawn(move || {
                                let _ = mounted.open.run();
                            });
                        }
                        // The window's Open in Files mounts it.
                        None => open_main_window(cx),
                    },
                    TrayAction::Quit => cx.quit(),
                });
            }
            cx.background_executor().timer(CHOICES_EVERY).await;
        }
    })
    .detach();
}
