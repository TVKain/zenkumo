//! Light, Dark, or as the system is (#207).

use gpui_kit::component::{Theme, ThemeMode};
use gpui_kit::{App, Global, Window};
use serde::{Deserialize, Serialize};

/// The theme chosen in Settings.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ThemeChoice {
    /// Light or dark as the system is, and changes with it.
    #[default]
    System,
    Light,
    Dark,
}

impl ThemeChoice {
    /// Each choice, in the order Settings shows them.
    pub const ALL: [ThemeChoice; 3] = [ThemeChoice::System, ThemeChoice::Light, ThemeChoice::Dark];

    #[must_use]
    pub fn label(self) -> &'static str {
        match self {
            ThemeChoice::System => "System",
            ThemeChoice::Light => "Light",
            ThemeChoice::Dark => "Dark",
        }
    }
}

/// The choice in effect, which a change of the system's appearance
/// consults.
struct Chosen(ThemeChoice);

impl Global for Chosen {}

/// Puts `choice` into effect at once, on every window.
pub fn choose(choice: ThemeChoice, window: &mut Window, cx: &mut App) {
    cx.set_global(Chosen(choice));
    match choice {
        ThemeChoice::System => Theme::sync_system_appearance(Some(window), cx),
        ThemeChoice::Light => Theme::change(ThemeMode::Light, Some(window), cx),
        ThemeChoice::Dark => Theme::change(ThemeMode::Dark, Some(window), cx),
    }
    cx.refresh_windows();
}

/// Puts `choice` into effect, and keeps `window` following the system's
/// appearance while System is chosen.
pub fn start(choice: ThemeChoice, window: &mut Window, cx: &mut App) {
    choose(choice, window, cx);
    window
        .observe_window_appearance(|window, cx| {
            if cx
                .try_global::<Chosen>()
                .is_none_or(|c| c.0 == ThemeChoice::System)
            {
                Theme::sync_system_appearance(Some(window), cx);
            }
        })
        .detach();
}
