//! What the app remembers between launches: the Instances it is signed
//! in to, each as one User, in a settings file; and each one's Sign-in
//! secret and file manager's App Password, in the OS keychain (ADR 0012,
//! #201), or with no keychain in a file only the user can read (#259, ADR
//! 0017).

use std::cell::RefCell;
use std::collections::HashMap;
use std::fs;
use std::io;
use std::path::PathBuf;
use std::rc::Rc;

use serde::{Deserialize, Serialize};

use zenkumo_instance::SecretsFile;

use crate::sign_in::InstanceAddress;
use crate::theme::ThemeChoice;

/// The keychain entries the secrets are kept under, one pair for each
/// remembered Instance. 1.3 kept a single "Sign-in" and "App Password",
/// which are not read (no migration: 1.3 is deprecated).
const SERVICE: &str = "Zenkumo";

fn sign_in_account(id: u64) -> String {
    format!("Sign-in {id}")
}

fn app_password_account(id: u64) -> String {
    format!("App Password {id}")
}

/// Where one of this computer's secrets is kept.
pub trait TokenStore {
    /// The secret, if one is kept.
    fn get(&self) -> Option<String>;
    /// Keeps `token`; an error says why it could not be.
    fn set(&self, token: &str) -> Result<(), String>;
    fn forget(&self);
}

/// Where this computer's secrets are kept, each under its own name.
pub trait Secrets {
    /// The secret kept as `account`.
    fn entry(&self, account: &str) -> Box<dyn TokenStore>;
}

/// The OS keychain: Keychain on macOS, Credential Manager on Windows, the
/// Secret Service elsewhere.
pub struct Keychain(());

impl Keychain {
    /// The keychain, or why there is none to use, such as a Linux desktop
    /// with no Secret Service running.
    fn open() -> Result<Keychain, String> {
        set_default_store()?;
        // Fails here, not on first use, when the store won't make entries.
        keyring_core::Entry::new(SERVICE, "probe").map_err(|e| e.to_string())?;
        Ok(Keychain(()))
    }
}

impl Secrets for Keychain {
    fn entry(&self, account: &str) -> Box<dyn TokenStore> {
        match keyring_core::Entry::new(SERVICE, account) {
            Ok(entry) => Box::new(KeychainEntry(entry)),
            Err(_) => Box::new(Nowhere),
        }
    }
}

struct KeychainEntry(keyring_core::Entry);

impl TokenStore for KeychainEntry {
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

/// An entry the keychain would not make: nothing is kept in it.
struct Nowhere;

impl TokenStore for Nowhere {
    fn get(&self) -> Option<String> {
        None
    }

    fn set(&self, _: &str) -> Result<(), String> {
        Err("the keychain would not make an entry for it".into())
    }

    fn forget(&self) {}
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

/// No keychain: the secrets last only while the app runs, and the app
/// signs in again at the next launch.
#[derive(Default, Clone)]
pub struct ForThisRun(Rc<RefCell<HashMap<String, String>>>);

impl Secrets for ForThisRun {
    fn entry(&self, account: &str) -> Box<dyn TokenStore> {
        Box::new(ForThisRunEntry {
            kept: self.0.clone(),
            account: account.to_owned(),
        })
    }
}

struct ForThisRunEntry {
    kept: Rc<RefCell<HashMap<String, String>>>,
    account: String,
}

impl TokenStore for ForThisRunEntry {
    fn get(&self) -> Option<String> {
        self.kept.borrow().get(&self.account).cloned()
    }

    fn set(&self, token: &str) -> Result<(), String> {
        self.kept
            .borrow_mut()
            .insert(self.account.clone(), token.to_owned());
        Ok(())
    }

    fn forget(&self) {
        self.kept.borrow_mut().remove(&self.account);
    }
}

/// No keychain: a file in the config folder only the user can read.
pub struct InFile(SecretsFile);

impl InFile {
    #[must_use]
    pub fn at(path: PathBuf) -> InFile {
        InFile(SecretsFile::at(path))
    }
}

impl Secrets for InFile {
    fn entry(&self, account: &str) -> Box<dyn TokenStore> {
        Box::new(InFileEntry {
            file: self.0.clone(),
            account: account.to_owned(),
        })
    }
}

struct InFileEntry {
    file: SecretsFile,
    account: String,
}

impl TokenStore for InFileEntry {
    fn get(&self) -> Option<String> {
        // A file others can read is not used: the app signs in again.
        self.file.get(&self.account).ok().flatten()
    }

    fn set(&self, token: &str) -> Result<(), String> {
        self.file.set(&self.account, token)
    }

    fn forget(&self) {
        let _ = self.file.forget(&self.account);
    }
}

/// An Instance the app is signed in to, as one User.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct KeptInstance {
    /// Names its keychain entries; never given to another.
    pub id: u64,
    /// The User it is signed in as.
    pub user: String,
    #[serde(flatten)]
    pub address: InstanceAddress,
}

impl KeptInstance {
    /// How the app names it: *user @ host*.
    #[must_use]
    pub fn label(&self) -> String {
        format!("{} @ {}", self.user, host_name(&self.address.url))
    }
}

/// The host of `url`, short: its first label, or the whole of an IP
/// address, and its port when it gives one, so two Instances on one
/// machine are told apart.
#[must_use]
pub fn host_name(url: &str) -> String {
    let rest = url.split_once("://").map_or(url, |(_, rest)| rest);
    let authority = rest.split(['/', '?', '#']).next().unwrap_or(rest);
    let authority = authority
        .rsplit_once('@')
        .map_or(authority, |(_, host)| host);
    if let Some(v6) = authority.strip_prefix('[') {
        let (host, after) = v6.split_once(']').unwrap_or((v6, ""));
        return match after.strip_prefix(':') {
            Some(port) => format!("[{host}]:{port}"),
            None => host.to_owned(),
        };
    }
    let (host, port) = match authority.split_once(':') {
        Some((host, port)) => (host, Some(port)),
        None => (authority, None),
    };
    let short = if host.parse::<std::net::Ipv4Addr>().is_ok() {
        host
    } else {
        host.split('.').next().unwrap_or(host)
    };
    match port {
        Some(port) => format!("{short}:{port}"),
        None => short.to_owned(),
    }
}

/// What `desktop.json` holds. A file from 1.3 has a single Instance, at
/// its top, which is not read: the app starts with none. It has no theme
/// either, and reads as System.
#[derive(Default, Serialize, Deserialize)]
struct Kept {
    #[serde(default)]
    instances: Vec<KeptInstance>,
    /// The id the next Instance added is given.
    #[serde(default)]
    next_id: u64,
    /// The Instance last on screen.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    shown: Option<u64>,
    #[serde(default)]
    theme: ThemeChoice,
}

/// The settings file, holding the Instances this app is signed in to and
/// the theme chosen.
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

    /// The remembered Instances, in the order they were added; none if the
    /// file cannot be read.
    #[must_use]
    pub fn instances(&self) -> Vec<KeptInstance> {
        self.read().instances
    }

    /// The remembered Instance `id`.
    #[must_use]
    pub fn instance(&self, id: u64) -> Option<KeptInstance> {
        self.read().instances.into_iter().find(|i| i.id == id)
    }

    /// Remembers signing in to `address` as `user`: in place of Instance
    /// `id` when given and still kept, else as a new one. Returns its id.
    pub fn remember(
        &self,
        id: Option<u64>,
        user: &str,
        address: &InstanceAddress,
    ) -> io::Result<u64> {
        let mut kept = self.read();
        let id = if let Some(i) = id.and_then(|id| kept.instances.iter_mut().find(|i| i.id == id)) {
            user.clone_into(&mut i.user);
            i.address = address.clone();
            i.id
        } else {
            let id = kept
                .next_id
                .max(kept.instances.iter().map(|i| i.id + 1).max().unwrap_or(0));
            kept.instances.push(KeptInstance {
                id,
                user: user.to_owned(),
                address: address.clone(),
            });
            kept.next_id = id + 1;
            id
        };
        self.write(&kept)?;
        Ok(id)
    }

    /// Forgets Instance `id`; the others and the theme stay.
    pub fn forget(&self, id: u64) {
        let mut kept = self.read();
        kept.instances.retain(|i| i.id != id);
        if kept.shown == Some(id) {
            kept.shown = None;
        }
        // Nothing kept is as good as forgotten.
        let _ = self.write(&kept);
    }

    /// The Instance last on screen, if it is still remembered.
    #[must_use]
    pub fn shown(&self) -> Option<u64> {
        let kept = self.read();
        kept.shown
            .filter(|id| kept.instances.iter().any(|i| i.id == *id))
    }

    pub fn show(&self, id: u64) -> io::Result<()> {
        let mut kept = self.read();
        kept.shown = Some(id);
        self.write(&kept)
    }

    /// The theme chosen; System if none has been, or the file cannot be
    /// read.
    #[must_use]
    pub fn theme(&self) -> ThemeChoice {
        self.read().theme
    }

    pub fn choose_theme(&self, theme: ThemeChoice) -> io::Result<()> {
        let mut kept = self.read();
        kept.theme = theme;
        self.write(&kept)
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

/// What the app remembers: the settings file, and where each Instance's
/// secrets are kept.
pub struct Remembered {
    pub settings: Settings,
    pub secrets: Box<dyn Secrets>,
    /// Why there is no keychain, when there is none.
    pub no_keychain: Option<String>,
    /// The file the secrets are kept in instead, if any.
    pub secrets_file: Option<PathBuf>,
}

impl Remembered {
    /// The settings file in the config folder, and the OS keychain if
    /// there is one, else a secrets file beside the settings.
    #[must_use]
    pub fn on_this_computer() -> Remembered {
        let folder = dirs::config_dir().map(|d| d.join("zenkumo"));
        let settings = Settings::in_config_folder()
            .unwrap_or_else(|| Settings::at(PathBuf::from("zenkumo-desktop.json")));
        match (Keychain::open(), folder) {
            (Ok(keychain), _) => Remembered {
                settings,
                secrets: Box::new(keychain),
                no_keychain: None,
                secrets_file: None,
            },
            (Err(why), Some(folder)) => {
                Remembered::in_file(settings, folder.join("desktop-sign-ins.json"), why)
            }
            (Err(why), None) => Remembered::for_this_run(settings, Some(why)),
        }
    }

    /// `settings`, with secrets kept in the file at `path`, as when there
    /// is no keychain, for `why`.
    #[must_use]
    pub fn in_file(settings: Settings, path: PathBuf, why: String) -> Remembered {
        Remembered {
            settings,
            secrets: Box::new(InFile::at(path.clone())),
            no_keychain: Some(why),
            secrets_file: Some(path),
        }
    }

    /// `settings`, with secrets kept only while the app runs.
    #[must_use]
    pub fn for_this_run(settings: Settings, no_keychain: Option<String>) -> Remembered {
        Remembered {
            settings,
            secrets: Box::new(ForThisRun::default()),
            no_keychain,
            secrets_file: None,
        }
    }

    /// Instance `id`'s Sign-in secret.
    #[must_use]
    pub fn sign_in(&self, id: u64) -> Box<dyn TokenStore> {
        self.secrets.entry(&sign_in_account(id))
    }

    /// The App Password Instance `id`'s drive is mounted with, as
    /// [`KeptAppPassword`] has it.
    #[must_use]
    pub fn app_password(&self, id: u64) -> Box<dyn TokenStore> {
        self.secrets.entry(&app_password_account(id))
    }

    /// Remembers signing in to `address` as `user` with `secret`, in place
    /// of Instance `id` when given. Returns its id.
    pub fn signed_in(
        &self,
        id: Option<u64>,
        user: &str,
        address: &InstanceAddress,
        secret: &str,
    ) -> io::Result<u64> {
        let id = self.settings.remember(id, user, address)?;
        // Without it, the app asks again at the next launch.
        let _ = self.sign_in(id).set(secret);
        Ok(id)
    }

    /// Forgets Instance `id`, its Sign-in secret and its App Password:
    /// signing out of it.
    pub fn forget(&self, id: u64) {
        self.settings.forget(id);
        self.sign_in(id).forget();
        self.app_password(id).forget();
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
