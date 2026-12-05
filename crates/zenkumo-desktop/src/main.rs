//! Opens the Zenkumo window, and keeps Zenkumo in the tray while it is
//! closed (#139).

// A window, not a console, on Windows; debug builds keep the console for
// their logs.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::rc::Rc;
use std::time::{Duration, Instant};

use gpui_kit::{
    AnyWindowHandle, App, AppContext, Bounds, Global, QuitMode, TitlebarOptions, WeakEntity,
    WindowBounds, WindowOptions, px, size,
};
use zenkumo_core::SignInSecret;
use zenkumo_desktop::assets::{APP_ID, Assets, window_icon};
use zenkumo_desktop::autostart::{Autostart, HIDDEN};
use zenkumo_desktop::background::{Notice, Watch, look, of_instance, summary};
use zenkumo_desktop::remember::Remembered;
use zenkumo_desktop::tray::{Tray, TrayAction, TrayMenu};
use zenkumo_desktop::ui::{LaunchAtLogin, ZenkumoApp, kept_drive, kept_drives};
use zenkumo_instance::Client;

/// The window open now, to show an Instance in from the tray.
struct OpenWindow(AnyWindowHandle, WeakEntity<ZenkumoApp>);

impl Global for OpenWindow {}

/// How often the app looks at each Instance for the tray.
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
        // Before any notification, so Windows names them Zenkumo; without
        // it they still show, as PowerShell's.
        let _ = zenkumo_desktop::toasts::register();
        // One for the window and the tray both, so each sees the other's
        // sign-ins and sign-outs.
        let remembered = Rc::new(Remembered::on_this_computer());
        let tray = Tray::start().map(|t| Rc::new(RefCell::new(t)));
        if let Some(tray) = &tray {
            if let (Some(autostart), Some(app)) = (Autostart::on_this_computer(), this_app()) {
                cx.set_global(LaunchAtLogin { autostart, app });
            }
            watch_the_instances(tray.clone(), remembered.clone(), cx);
            take_tray_choices(tray.clone(), remembered.clone(), cx);
        }
        // Without a tray there is nothing to start hidden into.
        if !hidden || tray.is_none() {
            open_main_window(&remembered, cx);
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
fn open_main_window(remembered: &Rc<Remembered>, cx: &mut App) {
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
    let (handle, app) = gpui_kit::open_window(options, cx, |window, cx| {
        cx.new(|cx| ZenkumoApp::new(remembered.clone(), window, cx))
    })
    .expect("open the Zenkumo window");
    cx.set_global(OpenWindow(handle, app.downgrade()));
}

/// Opens the window on remembered Instance `id`.
fn open_instance(id: u64, remembered: &Rc<Remembered>, cx: &mut App) {
    let open = cx
        .try_global::<OpenWindow>()
        .filter(|_| !cx.windows().is_empty())
        .map(|w| (w.0, w.1.clone()));
    if let Some((handle, app)) = open {
        handle
            .update(cx, |_, window, cx| {
                window.activate_window();
                app.update(cx, |app, cx| app.show_instance(id, window, cx))
                    .ok();
            })
            .ok();
    } else {
        // The window opens on the Instance last shown.
        let _ = remembered.settings.show(id);
        open_main_window(remembered, cx);
    }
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

/// Looks at each remembered Instance every `LOOK_EVERY`, says in the tray
/// how they are, and tells the user when that changes (#139, #201).
fn watch_the_instances(tray: Rc<RefCell<Tray>>, remembered: Rc<Remembered>, cx: &mut App) {
    cx.spawn(async move |cx| {
        let mut watches: BTreeMap<u64, Watch> = BTreeMap::new();
        loop {
            // Read each time: the window may have signed in or out since.
            let kept = remembered.settings.instances();
            watches.retain(|id, _| kept.iter().any(|k| k.id == *id));
            let several = kept.len() > 1;
            for k in &kept {
                let token = remembered.sign_in(k.id).get();
                let address = k.address.clone();
                let seen = match token {
                    Some(token) => {
                        cx.background_spawn(async move {
                            Client::new(
                                &address.url,
                                SignInSecret::new(token),
                                address.allow_plain_http,
                            )
                            .ok()
                            .and_then(|client| look(&client))
                        })
                        .await
                    }
                    None => None,
                };
                let watch = watches.entry(k.id).or_default();
                if let Some(seen) = seen {
                    for notice in watch.saw(seen, Instant::now()) {
                        tell(&if several {
                            of_instance(notice, &k.label())
                        } else {
                            notice
                        });
                    }
                } else {
                    *watch = Watch::default();
                }
            }
            let labelled: Vec<(String, &Watch)> = kept
                .iter()
                .filter_map(|k| watches.get(&k.id).map(|w| (k.label(), w)))
                .collect();
            let (status_line, needs_attention) = summary(&labelled);
            let drives = cx.update(|cx| kept_drives(cx));
            let menu = TrayMenu {
                status_line,
                needs_attention,
                instances: labelled
                    .iter()
                    .zip(&kept)
                    .map(|((label, w), k)| (k.id, format!("{label}: {}", w.status_line())))
                    .collect(),
                drives: drives
                    .into_iter()
                    .map(|(id, _)| {
                        let name = kept.iter().find(|k| k.id == id).map_or_else(
                            || "an Instance".to_owned(),
                            zenkumo_desktop::remember::KeptInstance::label,
                        );
                        (id, name)
                    })
                    .collect(),
            };
            tray.borrow_mut().show(&menu);
            cx.background_executor().timer(LOOK_EVERY).await;
        }
    })
    .detach();
}

/// Does what the user chooses from the tray.
fn take_tray_choices(tray: Rc<RefCell<Tray>>, remembered: Rc<Remembered>, cx: &mut App) {
    cx.spawn(async move |cx| {
        loop {
            let chosen = tray.borrow().chosen();
            for action in chosen {
                cx.update(|cx| match action {
                    TrayAction::Open => open_main_window(&remembered, cx),
                    TrayAction::OpenInstance(id) => open_instance(id, &remembered, cx),
                    TrayAction::OpenDrive(id) => {
                        let mounted = match id {
                            Some(id) => kept_drive(id, cx),
                            None => kept_drives(cx).into_iter().next().map(|(_, m)| m),
                        };
                        match mounted {
                            Some(mounted) => {
                                std::thread::spawn(move || {
                                    let _ = mounted.open.run();
                                });
                            }
                            // The window's Open in Files mounts it.
                            None => open_main_window(&remembered, cx),
                        }
                    }
                    TrayAction::Quit => cx.quit(),
                });
            }
            cx.background_executor().timer(CHOICES_EVERY).await;
        }
    })
    .detach();
}
