//! The tray icon and its menu (#139): a `StatusNotifierItem` on Linux, the
//! notification area on Windows, the menu bar on macOS.

use std::sync::mpsc;

use crate::assets::tray_icon;

/// What the user chose from the tray.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrayAction {
    /// Show the window, opening one if it is closed.
    Open,
    /// Show the window on remembered Instance `id` (#201).
    OpenInstance(u64),
    /// Open Instance `id`'s mounted Virtual Drive; with none given, the
    /// one mounted, or the window to mount it.
    OpenDrive(Option<u64>),
    Quit,
}

const OPEN: &str = "Open Zenkumo";
const OPEN_DRIVE: &str = "Open the drive";
const QUIT: &str = "Quit Zenkumo";

/// What the tray shows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TrayMenu {
    /// The menu's first line, and the tooltip.
    pub status_line: String,
    /// Whether the icon gets its dot.
    pub needs_attention: bool,
    /// With several, each remembered Instance's id and its line: *user @
    /// host: how it is*.
    pub instances: Vec<(u64, String)>,
    /// Each mounted Virtual Drive's Instance id and name.
    pub drives: Vec<(u64, String)>,
}

impl Default for TrayMenu {
    fn default() -> Self {
        TrayMenu {
            status_line: "Zenkumo".into(),
            needs_attention: false,
            instances: Vec::new(),
            drives: Vec::new(),
        }
    }
}

/// One of the menu's lines.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Line {
    /// Said, not chosen.
    Said(String),
    Choice(String, TrayAction),
    Separator,
}

impl TrayMenu {
    /// The menu, top to bottom: how things are, Open Zenkumo, each
    /// Instance when there are several, the drive or each mounted one, and
    /// Quit.
    #[must_use]
    pub fn lines(&self) -> Vec<Line> {
        let mut lines = vec![
            Line::Said(self.status_line.clone()),
            Line::Separator,
            Line::Choice(OPEN.into(), TrayAction::Open),
        ];
        if self.instances.len() > 1 {
            lines.extend(
                self.instances
                    .iter()
                    .map(|(id, said)| Line::Choice(said.clone(), TrayAction::OpenInstance(*id))),
            );
        }
        if self.drives.len() > 1 {
            lines.extend(self.drives.iter().map(|(id, name)| {
                Line::Choice(
                    format!("{OPEN_DRIVE} of {name}"),
                    TrayAction::OpenDrive(Some(*id)),
                )
            }));
        } else {
            let id = self.drives.first().map(|(id, _)| *id);
            lines.push(Line::Choice(OPEN_DRIVE.into(), TrayAction::OpenDrive(id)));
        }
        lines.push(Line::Separator);
        lines.push(Line::Choice(QUIT.into(), TrayAction::Quit));
        lines
    }
}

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

    /// Shows `menu`, when it has changed.
    pub fn show(&mut self, menu: &TrayMenu) {
        self.shown.show(menu);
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

    use super::{Line, TrayAction, TrayMenu, tray_icon};
    use crate::assets::APP_ID;

    struct Item {
        menu: TrayMenu,
        choose: Sender<TrayAction>,
    }

    impl ksni::Tray for Item {
        fn id(&self) -> String {
            APP_ID.into()
        }

        fn title(&self) -> String {
            "Zenkumo".into()
        }

        fn icon_pixmap(&self) -> Vec<Icon> {
            let icon = tray_icon(self.menu.needs_attention);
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
                description: self.menu.status_line.clone(),
                ..ToolTip::default()
            }
        }

        fn activate(&mut self, _x: i32, _y: i32) {
            let _ = self.choose.send(TrayAction::Open);
        }

        fn menu(&self) -> Vec<MenuItem<Self>> {
            self.menu
                .lines()
                .into_iter()
                .map(|line| match line {
                    Line::Said(label) => StandardItem {
                        label,
                        enabled: false,
                        ..StandardItem::default()
                    }
                    .into(),
                    Line::Choice(label, action) => StandardItem {
                        label,
                        activate: Box::new(move |item: &mut Item| {
                            let _ = item.choose.send(action);
                        }),
                        ..StandardItem::default()
                    }
                    .into(),
                    Line::Separator => MenuItem::Separator,
                })
                .collect()
        }
    }

    pub(super) struct Shown(Handle<Item>);

    impl Shown {
        pub(super) fn start(choose: Sender<TrayAction>) -> Option<Shown> {
            let item = Item {
                menu: TrayMenu::default(),
                choose,
            };
            item.spawn().ok().map(Shown)
        }

        pub(super) fn show(&mut self, menu: &TrayMenu) {
            self.0.update(|item| {
                if item.menu != *menu {
                    item.menu = menu.clone();
                }
            });
        }
    }
}

#[cfg(any(target_os = "windows", target_os = "macos"))]
mod imp {
    use std::sync::mpsc::Sender;

    use tray_icon::menu::{Menu, MenuEvent, MenuId, MenuItem, PredefinedMenuItem};
    use tray_icon::{Icon, TrayIcon, TrayIconBuilder, TrayIconEvent};

    use super::{Line, TrayAction, TrayMenu, tray_icon};

    pub(super) struct Shown {
        icon: TrayIcon,
        /// Each choice in the menu shown now, and what it does.
        choices: Vec<(MenuId, TrayAction)>,
        choose: Sender<TrayAction>,
        /// What it shows now.
        now: TrayMenu,
    }

    fn icon(needs_attention: bool) -> Option<Icon> {
        let image = tray_icon(needs_attention);
        let (width, height) = image.dimensions();
        Icon::from_rgba(image.into_raw(), width, height).ok()
    }

    /// The menu for `shown`, and each choice's id.
    fn menu(shown: &TrayMenu) -> Option<(Menu, Vec<(MenuId, TrayAction)>)> {
        let menu = Menu::new();
        let mut choices = Vec::new();
        for line in shown.lines() {
            match line {
                Line::Said(label) => menu.append(&MenuItem::new(label, false, None)).ok()?,
                Line::Choice(label, action) => {
                    let item = MenuItem::new(label, true, None);
                    choices.push((item.id().clone(), action));
                    menu.append(&item).ok()?;
                }
                Line::Separator => menu.append(&PredefinedMenuItem::separator()).ok()?,
            }
        }
        Some((menu, choices))
    }

    impl Shown {
        pub(super) fn start(choose: Sender<TrayAction>) -> Option<Shown> {
            let now = TrayMenu::default();
            let (built, choices) = menu(&now)?;
            let icon = TrayIconBuilder::new()
                .with_menu(Box::new(built))
                .with_tooltip("Zenkumo")
                .with_icon(icon(false)?)
                .build()
                .ok()?;
            Some(Shown {
                icon,
                choices,
                choose,
                now,
            })
        }

        pub(super) fn show(&mut self, shown: &TrayMenu) {
            if self.now == *shown {
                return;
            }
            if let Some((built, choices)) = menu(shown) {
                self.icon.set_menu(Some(Box::new(built)));
                self.choices = choices;
            }
            if self.now.status_line != shown.status_line {
                let _ = self
                    .icon
                    .set_tooltip(Some(format!("Zenkumo: {}", shown.status_line)));
            }
            if self.now.needs_attention != shown.needs_attention {
                let _ = self.icon.set_icon(icon(shown.needs_attention));
            }
            self.now = shown.clone();
        }

        /// Turns the menu's and icon's events into actions.
        pub(super) fn poll(&self) {
            while let Ok(event) = MenuEvent::receiver().try_recv() {
                if let Some((_, action)) = self.choices.iter().find(|(id, _)| *id == event.id) {
                    let _ = self.choose.send(*action);
                }
            }
            while let Ok(event) = TrayIconEvent::receiver().try_recv() {
                if let TrayIconEvent::DoubleClick { .. } = event {
                    let _ = self.choose.send(TrayAction::Open);
                }
            }
        }
    }
}
