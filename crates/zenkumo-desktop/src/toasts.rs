//! Who Zenkumo's notifications say they are from (#208).
//!
//! Windows names and draws a notification from its `AppUserModelID`. Without
//! one of its own, notify-rust shows PowerShell's, so Zenkumo registers
//! [`TOAST_ID`] for the user, with its name and icon, and shows each
//! notification under it. macOS and Linux name the app on their own.

/// Zenkumo's `AppUserModelID` on Windows.
pub const TOAST_ID: &str = "Zenkumo.Desktop";

/// A notification from Zenkumo, ready to show.
#[must_use]
pub fn notice(title: &str, body: &str) -> notify_rust::Notification {
    let mut notice = notify_rust::Notification::new();
    notice.appname("Zenkumo").summary(title).body(body);
    #[cfg(windows)]
    notice.app_id(TOAST_ID);
    notice
}

/// Makes this run's notifications say they are from Zenkumo. Windows only;
/// elsewhere there is nothing to do.
///
/// # Errors
///
/// Why Windows wouldn't take the registration.
pub fn register() -> Result<(), String> {
    #[cfg(windows)]
    {
        let dir = dirs::data_local_dir()
            .ok_or("This user has no local app data folder")?
            .join("zenkumo");
        windows::register_as(TOAST_ID, &dir)?;
    }
    Ok(())
}

#[cfg(windows)]
pub use windows::{register_as, unregister};

/// The per-user registration under `HKCU\Software\Classes\AppUserModelId`,
/// through `reg`, as autostart's Run value is: no admin rights needed.
#[cfg(windows)]
mod windows {
    use std::os::windows::process::CommandExt;
    use std::path::{Path, PathBuf};
    use std::process::Command;

    /// No console window flashes up for `reg`.
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;

    fn key(id: &str) -> String {
        format!(r"HKCU\Software\Classes\AppUserModelId\{id}")
    }

    fn reg(args: &[&str]) -> Result<(), String> {
        let out = Command::new("reg")
            .args(args)
            .creation_flags(CREATE_NO_WINDOW)
            .output()
            .map_err(|e| format!("Couldn't run reg: {e}"))?;
        if out.status.success() {
            Ok(())
        } else {
            Err(String::from_utf8_lossy(&out.stderr).trim().to_owned())
        }
    }

    /// Registers `id` as Zenkumo, with the app's icon written into `dir`
    /// for Windows to draw; returns where the icon is.
    ///
    /// # Errors
    ///
    /// Why the icon or the registration couldn't be written.
    pub fn register_as(id: &str, dir: &Path) -> Result<PathBuf, String> {
        let icon = dir.join("zenkumo-desktop.png");
        std::fs::create_dir_all(dir)
            .and_then(|()| {
                std::fs::write(
                    &icon,
                    include_bytes!("../packaging/icons/zenkumo-desktop.png"),
                )
            })
            .map_err(|e| format!("Couldn't write the notification icon: {e}"))?;
        let key = key(id);
        let icon_uri = icon.display().to_string();
        for (name, value) in [("DisplayName", "Zenkumo"), ("IconUri", icon_uri.as_str())] {
            reg(&["add", &key, "/v", name, "/t", "REG_SZ", "/d", value, "/f"])?;
        }
        Ok(icon)
    }

    /// Forgets `id`'s registration.
    ///
    /// # Errors
    ///
    /// Why `reg` couldn't delete it.
    pub fn unregister(id: &str) -> Result<(), String> {
        reg(&["delete", &key(id), "/f"])
    }
}
