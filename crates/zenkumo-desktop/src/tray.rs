//! The tray icon and its menu (#139): a `StatusNotifierItem` on Linux, the
//! notification area on Windows, the menu bar on macOS.

use std::sync::mpsc;

use crate::assets::tray_icon;

/// What the user chose from the tray.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrayAction {
    /// Show the window, opening one if it is closed.
    Open,
    OpenDrive,
    Quit,
}

const OPEN: &str = "Open Zenkumo";
const OPEN_DRIVE: &str = "Open the drive";
const QUIT: &str = "Quit Zenkumo";

/// The tray icon, while the app has one.
pub struct Tray {
    shown: imp::Shown,
    chosen: mpsc::Receiver<TrayAction>,
}

impl Tray {
    /// Puts the icon in the tray. `None` where there is no tray to put it
    /// in, as on GNOME without the `AppIndicator` extension.
    #[must_use]
    pub fn start() -> Option<Tray> {
        let (choose, chosen) = mpsc::channel();
        let shown = imp::Shown::start(choose)?;
        Some(Tray { shown, chosen })
    }

    /// Shows `status_line` atop the menu, and the dot when something
    /// `needs_attention`.
    pub fn show(&mut self, status_line: &str, needs_attention: bool) {
        self.shown.show(status_line, needs_attention);
    }

    /// What the user has chosen since last asked.
    #[must_use]
    pub fn chosen(&self) -> Vec<TrayAction> {
        // On Linux the menu sends straight to the channel.
        #[cfg(any(target_os = "windows", target_os = "macos"))]
        self.shown.poll();
        self.chosen.try_iter().collect()
    }
}

#[cfg(all(unix, not(target_os = "macos")))]
mod imp {
    use std::sync::mpsc::Sender;

    use ksni::blocking::{Handle, TrayMethods};
    use ksni::menu::StandardItem;
    use ksni::{Icon, MenuItem, ToolTip};

    use super::{OPEN, OPEN_DRIVE, QUIT, TrayAction, tray_icon};
    use crate::assets::APP_ID;

    struct Item {
        status_line: String,
        needs_attention: bool,
        choose: Sender<TrayAction>,
    }

    impl Item {
        fn action(label: &str, action: TrayAction) -> MenuItem<Item> {
            StandardItem {
                label: label.into(),
                activate: Box::new(move |item: &mut Item| {
                    let _ = item.choose.send(action);
                }),
                ..StandardItem::default()
            }
            .into()
        }
    }

    impl ksni::Tray for Item {
        fn id(&self) -> String {
            APP_ID.into()
        }

        fn title(&self) -> String {
            "Zenkumo".into()
        }

        fn icon_pixmap(&self) -> Vec<Icon> {
            let icon = tray_icon(self.needs_attention);
            let (width, height) = icon.dimensions();
            // RGBA to ARGB, as the StatusNotifierItem spec has it.
            let data = icon
                .pixels()
                .flat_map(|p| {
                    let [r, g, b, a] = p.0;
                    [a, r, g, b]
                })
                .collect();
            vec![Icon {
                width: i32::try_from(width).unwrap_or(0),
                height: i32::try_from(height).unwrap_or(0),
                data,
            }]
        }

        fn tool_tip(&self) -> ToolTip {
            ToolTip {
                title: "Zenkumo".into(),
                description: self.status_line.clone(),
                ..ToolTip::default()
            }
        }

        fn activate(&mut self, _x: i32, _y: i32) {
            let _ = self.choose.send(TrayAction::Open);
        }

        fn menu(&self) -> Vec<MenuItem<Self>> {
            vec![
                StandardItem {
                    label: self.status_line.clone(),
                    enabled: false,
                    ..StandardItem::default()
                }
                .into(),
                MenuItem::Separator,
                Item::action(OPEN, TrayAction::Open),
                Item::action(OPEN_DRIVE, TrayAction::OpenDrive),
                MenuItem::Separator,
                Item::action(QUIT, TrayAction::Quit),
            ]
        }
    }

    pub(super) struct Shown(Handle<Item>);

    impl Shown {
        pub(super) fn start(choose: Sender<TrayAction>) -> Option<Shown> {
            let item = Item {
                status_line: "Zenkumo".into(),
                needs_attention: false,
                choose,
            };
            item.spawn().ok().map(Shown)
        }

        pub(super) fn show(&mut self, status_line: &str, needs_attention: bool) {
            self.0.update(|item| {
                if item.status_line != status_line || item.needs_attention != needs_attention {
                    status_line.clone_into(&mut item.status_line);
                    item.needs_attention = needs_attention;
                }
            });
        }
    }
}

#[cfg(any(target_os = "windows", target_os = "macos"))]
mod imp {
    use std::sync::mpsc::Sender;

    use tray_icon::menu::{Menu, MenuEvent, MenuItem, PredefinedMenuItem};
    use tray_icon::{Icon, TrayIcon, TrayIconBuilder, TrayIconEvent};

    use super::{OPEN, OPEN_DRIVE, QUIT, TrayAction, tray_icon};

    pub(super) struct Shown {
        icon: TrayIcon,
        status: MenuItem,
        open: MenuItem,
        open_drive: MenuItem,
        quit: MenuItem,
        choose: Sender<TrayAction>,
        /// The status line and dot it shows now.
        now: (String, bool),
    }

    fn icon(needs_attention: bool) -> Option<Icon> {
        let image = tray_icon(needs_attention);
        let (width, height) = image.dimensions();
        Icon::from_rgba(image.into_raw(), width, height).ok()
    }

    impl Shown {
        pub(super) fn start(choose: Sender<TrayAction>) -> Option<Shown> {
            let status = MenuItem::new("Zenkumo", false, None);
            let open = MenuItem::new(OPEN, true, None);
            let open_drive = MenuItem::new(OPEN_DRIVE, true, None);
            let quit = MenuItem::new(QUIT, true, None);
            let menu = Menu::new();
            menu.append_items(&[
                &status,
                &PredefinedMenuItem::separator(),
                &open,
                &open_drive,
                &PredefinedMenuItem::separator(),
                &quit,
            ])
            .ok()?;
            let icon = TrayIconBuilder::new()
                .with_menu(Box::new(menu))
                .with_tooltip("Zenkumo")
                .with_icon(icon(false)?)
                .build()
                .ok()?;
            Some(Shown {
                icon,
                status,
                open,
                open_drive,
                quit,
                choose,
                now: ("Zenkumo".into(), false),
            })
        }

        pub(super) fn show(&mut self, status_line: &str, needs_attention: bool) {
            if self.now.0 != status_line {
                self.status.set_text(status_line);
                let _ = self
                    .icon
                    .set_tooltip(Some(format!("Zenkumo: {status_line}")));
            }
            if self.now.1 != needs_attention {
                let _ = self.icon.set_icon(icon(needs_attention));
            }
            self.now = (status_line.to_owned(), needs_attention);
        }

        /// Turns the menu's and icon's events into actions.
        pub(super) fn poll(&self) {
            while let Ok(event) = MenuEvent::receiver().try_recv() {
                let action = if event.id == *self.open.id() {
                    TrayAction::Open
                } else if event.id == *self.open_drive.id() {
                    TrayAction::OpenDrive
                } else if event.id == *self.quit.id() {
                    TrayAction::Quit
                } else {
                    continue;
                };
                let _ = self.choose.send(action);
            }
            while let Ok(event) = TrayIconEvent::receiver().try_recv() {
                if let TrayIconEvent::DoubleClick { .. } = event {
                    let _ = self.choose.send(TrayAction::Open);
                }
            }
        }
    }
}
