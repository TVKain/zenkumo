//! What the app remembers between launches: which Instance, in a settings
//! file, and this computer's Sign-in secret and its file manager's App
//! Password, in the OS keychain only (ADR 0012).

use std::fs;
use std::io;
use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use crate::sign_in::InstanceAddress;
use crate::theme::ThemeChoice;

/// The keychain entries the secrets are kept under.
const SERVICE: &str = "Zenkumo";
const SIGN_IN: &str = "Sign-in";
const APP_PASSWORD: &str = "App Password";

/// Where one of this computer's secrets is kept.
pub trait TokenStore {
    /// The secret, if one is kept.
    fn get(&self) -> Option<String>;
    /// Keeps `token`; an error says why it could not be.
    fn set(&self, token: &str) -> Result<(), String>;
    fn forget(&self);
}

/// The OS keychain: Keychain on macOS, Credential Manager on Windows, the
/// Secret Service elsewhere.
pub struct Keychain(keyring_core::Entry);

impl Keychain {
    /// The keychain's entry `account`, or why there is no keychain to use,
    /// such as a Linux desktop with no Secret Service running.
    fn open(account: &str) -> Result<Keychain, String> {
        set_default_store()?;
        keyring_core::Entry::new(SERVICE, account)
            .map(Keychain)
            .map_err(|e| e.to_string())
    }
}

impl TokenStore for Keychain {
    fn get(&self) -> Option<String> {
        self.0.get_password().ok()
    }

    fn set(&self, token: &str) -> Result<(), String> {
        self.0.set_password(token).map_err(|e| e.to_string())
    }

    fn forget(&self) {
        // Nothing kept is as good as forgotten.
        let _ = self.0.delete_credential();
    }
}

#[cfg(target_os = "macos")]
fn set_default_store() -> Result<(), String> {
    let store = apple_native_keyring_store::keychain::Store::new().map_err(|e| e.to_string())?;
    keyring_core::set_default_store(store);
    Ok(())
}

#[cfg(target_os = "windows")]
fn set_default_store() -> Result<(), String> {
    let store = windows_native_keyring_store::Store::new().map_err(|e| e.to_string())?;
    keyring_core::set_default_store(store);
    Ok(())
}

#[cfg(all(unix, not(target_os = "macos")))]
fn set_default_store() -> Result<(), String> {
    let store = zbus_secret_service_keyring_store::Store::new().map_err(|e| e.to_string())?;
    keyring_core::set_default_store(store);
    Ok(())
}

/// No keychain: the secret lasts only while the app runs, and the app
/// signs in again at the next launch.
#[derive(Default)]
pub struct ForThisRun(std::cell::RefCell<Option<String>>);

impl TokenStore for ForThisRun {
    fn get(&self) -> Option<String> {
        self.0.borrow().clone()
    }

    fn set(&self, token: &str) -> Result<(), String> {
        *self.0.borrow_mut() = Some(token.to_owned());
        Ok(())
    }

    fn forget(&self) {
        *self.0.borrow_mut() = None;
    }
}

/// What `desktop.json` holds. A file from 1.3 has no theme, and reads as
/// System.
#[derive(Default, Serialize, Deserialize)]
struct Kept {
    #[serde(flatten, default, skip_serializing_if = "Option::is_none")]
    instance: Option<InstanceAddress>,
    #[serde(default)]
    theme: ThemeChoice,
}

/// The settings file, holding which Instance this app works with and the
/// theme chosen.
pub struct Settings {
    file: PathBuf,
}

impl Settings {
    /// The settings file in the platform's config folder.
    #[must_use]
    pub fn in_config_folder() -> Option<Settings> {
        dirs::config_dir().map(|d| Settings::at(d.join("zenkumo").join("desktop.json")))
    }

    #[must_use]
    pub fn at(file: PathBuf) -> Settings {
        Settings { file }
    }

    /// The remembered Instance; none if there is none, or the file cannot
    /// be read.
    #[must_use]
    pub fn instance(&self) -> Option<InstanceAddress> {
        self.read().instance
    }

    /// The theme chosen; System if none has been, or the file cannot be
    /// read.
    #[must_use]
    pub fn theme(&self) -> ThemeChoice {
        self.read().theme
    }

    pub fn remember(&self, instance: &InstanceAddress) -> io::Result<()> {
        let mut kept = self.read();
        kept.instance = Some(instance.clone());
        self.write(&kept)
    }

    pub fn choose_theme(&self, theme: ThemeChoice) -> io::Result<()> {
        let mut kept = self.read();
        kept.theme = theme;
        self.write(&kept)
    }

    /// Forgets the Instance; the theme chosen stays.
    pub fn forget(&self) {
        let kept = Kept {
            instance: None,
            ..self.read()
        };
        // Nothing kept is as good as forgotten.
        if kept.theme == ThemeChoice::default() || self.write(&kept).is_err() {
            let _ = fs::remove_file(&self.file);
        }
    }

    fn read(&self) -> Kept {
        fs::read_to_string(&self.file)
            .ok()
            .and_then(|text| serde_json::from_str(&text).ok())
            .unwrap_or_default()
    }

    fn write(&self, kept: &Kept) -> io::Result<()> {
        if let Some(dir) = self.file.parent() {
            fs::create_dir_all(dir)?;
        }
        let text = serde_json::to_string_pretty(kept).map_err(io::Error::other)?;
        fs::write(&self.file, text)
    }
}

/// The remembered sign-in: the Instance, and the Sign-in secret if this
/// computer can keep one.
pub struct Remembered {
    pub settings: Settings,
    pub tokens: Box<dyn TokenStore>,
    /// The App Password the file manager mounts the Virtual Drive with,
    /// as [`KeptAppPassword`] has it.
    pub app_password: Box<dyn TokenStore>,
    /// Why the Sign-in secret cannot be kept, when there is no keychain.
    pub no_keychain: Option<String>,
}

impl Remembered {
    /// The settings file in the config folder, and the OS keychain if
    /// there is one.
    #[must_use]
    pub fn on_this_computer() -> Remembered {
        let settings = Settings::in_config_folder()
            .unwrap_or_else(|| Settings::at(PathBuf::from("zenkumo-desktop.json")));
        match Keychain::open(SIGN_IN).and_then(|k| Ok((k, Keychain::open(APP_PASSWORD)?))) {
            Ok((sign_in, app_password)) => Remembered {
                settings,
                tokens: Box::new(sign_in),
                app_password: Box::new(app_password),
                no_keychain: None,
            },
            Err(why) => Remembered {
                settings,
                tokens: Box::new(ForThisRun::default()),
                app_password: Box::new(ForThisRun::default()),
                no_keychain: Some(why),
            },
        }
    }

    /// Forgets the Instance, the Sign-in secret and the App Password:
    /// signing out.
    pub fn forget(&self) {
        self.settings.forget();
        self.tokens.forget();
        self.app_password.forget();
    }
}

/// The file manager's App Password as it is kept: its id, to tell whether
/// the Instance still has it, and its secret.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KeptAppPassword {
    pub id: String,
    pub secret: String,
}

impl KeptAppPassword {
    /// What was kept, if it was kept this way.
    #[must_use]
    pub fn read(kept: &str) -> Option<KeptAppPassword> {
        let (id, secret) = kept.split_once(':')?;
        (!id.is_empty() && !secret.is_empty()).then(|| KeptAppPassword {
            id: id.to_owned(),
            secret: secret.to_owned(),
        })
    }

    /// As it is kept.
    #[must_use]
    pub fn written(&self) -> String {
        format!("{}:{}", self.id, self.secret)
    }
}
