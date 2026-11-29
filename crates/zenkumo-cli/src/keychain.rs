//! This machine's Sign-in to each Instance, kept in the OS keychain by
//! `zenkumo login` (#212): Keychain on macOS, Credential Manager on
//! Windows, the Secret Service elsewhere. Scripts give `ZENKUMO_TOKEN`
//! instead.

const SERVICE: &str = "Zenkumo";

/// The keychain entry for the Instance at `url`, or why there is none,
/// such as a Linux box with no Secret Service running.
fn entry(url: &str) -> Result<keyring_core::Entry, String> {
    set_default_store()?;
    let account = format!("CLI Sign-in for {}", url.trim_end_matches('/'));
    keyring_core::Entry::new(SERVICE, &account).map_err(|e| e.to_string())
}

/// The Sign-in secret kept for the Instance at `url`, if any.
pub fn kept(url: &str) -> Option<String> {
    entry(url).ok()?.get_password().ok()
}

/// Keeps `secret` for the Instance at `url`; an error says why it could
/// not be.
pub fn keep(url: &str, secret: &str) -> Result<(), String> {
    entry(url)?.set_password(secret).map_err(|e| e.to_string())
}

/// Forgets the Sign-in kept for the Instance at `url`.
pub fn forget(url: &str) {
    if let Ok(entry) = entry(url) {
        // Nothing kept is as good as forgotten.
        let _ = entry.delete_credential();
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
