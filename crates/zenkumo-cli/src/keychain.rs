//! This machine's Sign-in to each Instance, kept in the OS keychain by
//! `zenkumo login` (#212): Keychain on macOS, Credential Manager on
//! Windows, the Secret Service elsewhere. With no keychain, such as on a
//! server, it is kept in a file only the user can read (#259, ADR 0017).
//! Scripts give `ZENKUMO_TOKEN` instead.

use std::path::PathBuf;

use zenkumo_instance::SecretsFile;

const SERVICE: &str = "Zenkumo";

/// Names a file to keep Sign-ins in instead of the keychain.
pub const FILE_ENV: &str = "ZENKUMO_SIGN_INS_FILE";

/// Where a Sign-in was kept.
pub enum Kept {
    InKeychain,
    InFile(PathBuf),
}

fn account(url: &str) -> String {
    format!("CLI Sign-in for {}", url.trim_end_matches('/'))
}

/// The keychain entry for the Instance at `url`, or why there is none,
/// such as a Linux box with no Secret Service running.
fn entry(url: &str) -> Result<keyring_core::Entry, String> {
    set_default_store()?;
    keyring_core::Entry::new(SERVICE, &account(url)).map_err(|e| e.to_string())
}

/// The file named by `ZENKUMO_SIGN_INS_FILE`, if it is set.
fn chosen_file() -> Option<SecretsFile> {
    std::env::var_os(FILE_ENV).map(|path| SecretsFile::at(PathBuf::from(path)))
}

/// The file kept when there is no keychain, in the config folder.
fn file() -> Option<SecretsFile> {
    chosen_file().or_else(|| {
        dirs::config_dir().map(|d| SecretsFile::at(d.join("zenkumo").join("cli-sign-ins.json")))
    })
}

/// The Sign-in secret kept for the Instance at `url`, if any. A file that
/// others can read is refused, with why.
pub fn kept(url: &str) -> Result<Option<String>, String> {
    if chosen_file().is_none()
        && let Some(secret) = entry(url).ok().and_then(|e| e.get_password().ok())
    {
        return Ok(Some(secret));
    }
    match file() {
        Some(file) => file.get(&account(url)),
        None => Ok(None),
    }
}

/// Keeps `secret` for the Instance at `url`: in the keychain, or the file
/// when there is none. An error says why it could be in neither.
pub fn keep(url: &str, secret: &str) -> Result<Kept, String> {
    let no_keychain = match chosen_file() {
        Some(_) => None,
        None => match entry(url).and_then(|e| e.set_password(secret).map_err(|e| e.to_string())) {
            Ok(()) => return Ok(Kept::InKeychain),
            Err(why) => Some(why),
        },
    };
    let because = no_keychain.map_or_else(String::new, |why| format!("no keychain ({why}), and "));
    let file = file().ok_or_else(|| format!("{because}no config folder to keep a file in"))?;
    file.set(&account(url), secret)
        .map_err(|why| format!("{because}{why}"))?;
    Ok(Kept::InFile(file.path().to_owned()))
}

/// Forgets the Sign-in kept for the Instance at `url`, wherever it is.
pub fn forget(url: &str) {
    // Nothing kept is as good as forgotten.
    if chosen_file().is_none()
        && let Ok(entry) = entry(url)
    {
        let _ = entry.delete_credential();
    }
    if let Some(file) = file() {
        let _ = file.forget(&account(url));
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
