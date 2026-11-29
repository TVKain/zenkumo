//! Launch at login (#139): the entry each OS starts the app from at login,
//! with `--hidden` so it starts in the tray. The entry itself is what says
//! whether it is on; the app keeps no setting of its own.

use std::path::{Path, PathBuf};

use crate::assets::APP_ID;

/// What the app passes itself when the OS starts it at login.
pub const HIDDEN: &str = "--hidden";

/// Where this OS keeps what it starts at login.
#[derive(Debug, Clone)]
pub enum Autostart {
    /// A file the OS reads at login, as `write` makes it: an XDG autostart
    /// desktop entry (Linux) or a `LaunchAgent` plist (macOS).
    File {
        path: PathBuf,
        write: fn(&Path) -> String,
    },
    /// A value of this name under the user's `Run` key (Windows).
    #[cfg(windows)]
    RunValue(String),
}

impl Autostart {
    /// This computer's, if it has one.
    #[must_use]
    pub fn on_this_computer() -> Option<Autostart> {
        #[cfg(windows)]
        {
            Some(Autostart::run_value_named("Zenkumo"))
        }
        #[cfg(target_os = "macos")]
        {
            dirs::home_dir()
                .map(|home| Autostart::launch_agent_in(&home.join("Library/LaunchAgents")))
        }
        #[cfg(all(unix, not(target_os = "macos")))]
        {
            dirs::config_dir().map(|config| Autostart::desktop_entry_in(&config.join("autostart")))
        }
    }

    #[must_use]
    pub fn desktop_entry_in(dir: &Path) -> Autostart {
        Autostart::File {
            path: dir.join(format!("{APP_ID}.desktop")),
            write: desktop_entry,
        }
    }

    #[must_use]
    pub fn launch_agent_in(dir: &Path) -> Autostart {
        Autostart::File {
            path: dir.join(format!("{APP_ID}.plist")),
            write: launch_agent,
        }
    }

    #[cfg(windows)]
    #[must_use]
    pub fn run_value_named(name: &str) -> Autostart {
        Autostart::RunValue(name.to_owned())
    }

    /// Whether the app starts at login.
    #[must_use]
    pub fn is_on(&self) -> bool {
        match self {
            Autostart::File { path, .. } => path.is_file(),
            #[cfg(windows)]
            Autostart::RunValue(name) => windows::get(name).is_some(),
        }
    }

    /// Starts `app` at login, or stops doing so.
    ///
    /// # Errors
    ///
    /// Why the entry could not be written or removed.
    pub fn set(&self, on: bool, app: &Path) -> Result<(), String> {
        match self {
            Autostart::File { path, write } => {
                if !on {
                    return match std::fs::remove_file(path) {
                        Err(e) if e.kind() != std::io::ErrorKind::NotFound => {
                            Err(format!("Couldn't remove {}: {e}", path.display()))
                        }
                        _ => Ok(()),
                    };
                }
                path.parent()
                    .map_or(Ok(()), std::fs::create_dir_all)
                    .and_then(|()| std::fs::write(path, write(app)))
                    .map_err(|e| format!("Couldn't write {}: {e}", path.display()))
            }
            #[cfg(windows)]
            Autostart::RunValue(name) => {
                if on {
                    windows::set(name, &format!("\"{}\" {HIDDEN}", app.display()))
                } else {
                    windows::delete(name)
                }
            }
        }
    }
}

/// An XDG desktop entry that starts `app` hidden.
fn desktop_entry(app: &Path) -> String {
    // A quoted argument escapes `"`, `` ` ``, `$` and `\`; `%` is a field
    // code anywhere in Exec.
    let mut quoted = String::new();
    for c in app.display().to_string().chars() {
        match c {
            '"' | '`' | '$' | '\\' => {
                quoted.push('\\');
                quoted.push(c);
            }
            '%' => quoted.push_str("%%"),
            c => quoted.push(c),
        }
    }
    format!(
        "[Desktop Entry]\n\
         Type=Application\n\
         Name=Zenkumo\n\
         Comment=Look after your Zenkumo Instance and its Virtual Drive\n\
         Exec=\"{quoted}\" {HIDDEN}\n\
         Icon={APP_ID}\n\
         Terminal=false\n\
         X-GNOME-Autostart-enabled=true\n"
    )
}

/// A `LaunchAgent` that starts `app` hidden at login.
fn launch_agent(app: &Path) -> String {
    let xml = |s: &str| {
        s.replace('&', "&amp;")
            .replace('<', "&lt;")
            .replace('>', "&gt;")
    };
    format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n\
         <!DOCTYPE plist PUBLIC \"-//Apple//DTD PLIST 1.0//EN\" \"http://www.apple.com/DTDs/PropertyList-1.0.dtd\">\n\
         <plist version=\"1.0\">\n\
         <dict>\n\
         \t<key>Label</key>\n\
         \t<string>{APP_ID}</string>\n\
         \t<key>ProgramArguments</key>\n\
         \t<array>\n\
         \t\t<string>{}</string>\n\
         \t\t<string>{HIDDEN}</string>\n\
         \t</array>\n\
         \t<key>RunAtLoad</key>\n\
         \t<true/>\n\
         </dict>\n\
         </plist>\n",
        xml(&app.display().to_string())
    )
}

/// `HKCU\Software\Microsoft\Windows\CurrentVersion\Run`, through `reg`,
/// which every Windows has.
#[cfg(windows)]
mod windows {
    use std::os::windows::process::CommandExt;
    use std::process::Command;

    const RUN: &str = r"HKCU\Software\Microsoft\Windows\CurrentVersion\Run";
    /// No console window flashes up for `reg`.
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;

    fn reg(args: &[&str]) -> std::io::Result<std::process::Output> {
        Command::new("reg")
            .args(args)
            .creation_flags(CREATE_NO_WINDOW)
            .output()
    }

    pub(super) fn get(name: &str) -> Option<String> {
        let out = reg(&["query", RUN, "/v", name]).ok()?;
        out.status
            .success()
            .then(|| String::from_utf8_lossy(&out.stdout).into_owned())
    }

    pub(super) fn set(name: &str, command: &str) -> Result<(), String> {
        let out = reg(&["add", RUN, "/v", name, "/t", "REG_SZ", "/d", command, "/f"])
            .map_err(|e| format!("Couldn't run reg: {e}"))?;
        if out.status.success() {
            Ok(())
        } else {
            Err(String::from_utf8_lossy(&out.stderr).trim().to_owned())
        }
    }

    pub(super) fn delete(name: &str) -> Result<(), String> {
        if get(name).is_none() {
            return Ok(());
        }
        let out = reg(&["delete", RUN, "/v", name, "/f"])
            .map_err(|e| format!("Couldn't run reg: {e}"))?;
        if out.status.success() {
            Ok(())
        } else {
            Err(String::from_utf8_lossy(&out.stderr).trim().to_owned())
        }
    }
}
