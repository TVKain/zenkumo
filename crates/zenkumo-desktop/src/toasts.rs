//! Who Zenkumo's notifications say they are from (#208).
//!
//! Windows names and draws a notification from its `AppUserModelID`. Without
//! one of its own, notify-rust shows PowerShell's, so Zenkumo registers
//! [`TOAST_ID`] for the user, with its name and icon, and gives it to the
//! process and to each notification. macOS and Linux name the app on
//! their own.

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
        windows::set_for_this_process(TOAST_ID)?;
    }
    Ok(())
}

#[cfg(windows)]
pub use windows::{register_as, set_for_this_process, this_process_id, unregister};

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

    fn wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(Some(0)).collect()
    }

    /// Gives this process `id`, so Windows files what it shows under it.
    ///
    /// # Errors
    ///
    /// Windows' refusal, as its HRESULT.
    pub fn set_for_this_process(id: &str) -> Result<(), String> {
        let id = wide(id);
        // SAFETY: `id` is a NUL-terminated UTF-16 string that outlives the call.
        let hr = unsafe {
            windows_sys::Win32::UI::Shell::SetCurrentProcessExplicitAppUserModelID(id.as_ptr())
        };
        if hr < 0 {
            return Err(format!("Windows refused the AppUserModelID: {hr:#010x}"));
        }
        Ok(())
    }

    /// The `AppUserModelID` this process has been given, if any.
    #[must_use]
    pub fn this_process_id() -> Option<String> {
        let mut id: windows_sys::core::PWSTR = std::ptr::null_mut();
        // SAFETY: Windows writes a string it allocated into `id`, or fails.
        let hr = unsafe {
            windows_sys::Win32::UI::Shell::GetCurrentProcessExplicitAppUserModelID(&raw mut id)
        };
        if hr < 0 || id.is_null() {
            return None;
        }
        // SAFETY: on success `id` is a NUL-terminated UTF-16 string, which
        // is read up to its NUL and then freed as Windows asks.
        unsafe {
            let len = (0..).take_while(|&i| *id.add(i) != 0).count();
            let read = String::from_utf16_lossy(std::slice::from_raw_parts(id, len));
            windows_sys::Win32::System::Com::CoTaskMemFree(id.cast());
            Some(read)
        }
    }
}
