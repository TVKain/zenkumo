//! Opening the Virtual Drive in the OS's file manager, with the OS's own
//! WebDAV client: `net use` on Windows, `gio mount` on Linux, Finder's
//! Connect to Server on macOS. The Instance serves WebDAV at `/dav/` to a
//! User's name with one of their App Passwords, as Basic auth.

use std::io::Write;
use std::process::Stdio;
use std::sync::Arc;

/// What the mount signs in to the Instance's WebDAV with.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DavLogin<'a> {
    /// The User's name on the Instance.
    pub user: &'a str,
    /// The App Password this computer's file manager uses.
    pub app_password: &'a str,
}

/// The OSes the app runs on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Os {
    Windows,
    Linux,
    MacOs,
}

impl Os {
    /// The OS this app was built for.
    #[must_use]
    pub fn this() -> Os {
        if cfg!(windows) {
            Os::Windows
        } else if cfg!(target_os = "macos") {
            Os::MacOs
        } else {
            Os::Linux
        }
    }

    /// Whether the user types the App Password into the OS's own prompt,
    /// so the app puts it on the clipboard first.
    #[must_use]
    pub fn asks_for_the_app_password(self) -> bool {
        self == Os::MacOs
    }
}

/// A program to run, its arguments, and what to write to its input.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Command {
    pub program: String,
    pub args: Vec<String>,
    pub stdin: Option<String>,
}

impl Command {
    fn new(program: &str, args: &[&str]) -> Command {
        Command {
            program: program.to_owned(),
            args: args.iter().map(|&a| a.to_owned()).collect(),
            stdin: None,
        }
    }

    /// Runs it and waits; what it printed, or what went wrong.
    ///
    /// # Errors
    ///
    /// When it cannot be started, or fails.
    pub fn run(&self) -> Result<String, String> {
        let mut child = std::process::Command::new(&self.program)
            .args(&self.args)
            .stdin(if self.stdin.is_some() {
                Stdio::piped()
            } else {
                Stdio::null()
            })
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|e| format!("Couldn't run {}: {e}", self.program))?;
        if let (Some(input), Some(mut stdin)) = (&self.stdin, child.stdin.take()) {
            stdin
                .write_all(input.as_bytes())
                .map_err(|e| format!("Couldn't talk to {}: {e}", self.program))?;
        }
        let out = child
            .wait_with_output()
            .map_err(|e| format!("{} failed: {e}", self.program))?;
        let stdout = String::from_utf8_lossy(&out.stdout).into_owned();
        if out.status.success() {
            Ok(stdout)
        } else {
            let stderr = String::from_utf8_lossy(&out.stderr);
            let said = [stderr.trim(), stdout.trim()]
                .into_iter()
                .find(|s| !s.is_empty())
                .unwrap_or("no reason given");
            Err(format!("{} failed: {said}", self.program))
        }
    }
}

/// What runs a [`Command`]: [`Command::run`], or a stand-in in tests.
pub type Runner = Arc<dyn Fn(&Command) -> Result<String, String> + Send + Sync>;

/// Runs commands for real.
#[must_use]
pub fn for_real() -> Runner {
    Arc::new(Command::run)
}

/// The Virtual Drive, mounted: where, and how to open and unmount it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Mounted {
    /// Where it is, as the user sees it: `Z:`, `/Volumes/dav`, a `dav://`
    /// location.
    pub at: String,
    pub open: Command,
    pub unmount: Command,
}

/// `https://host:port/path/dav/` for the Instance at `url`.
fn dav_url(url: &str) -> String {
    format!("{}/dav/", url.trim_end_matches('/'))
}

/// `user` as it goes before the `@` of a URL: anything but letters, digits
/// and `-._~` is spelled out as `%XX` bytes.
fn in_url(user: &str) -> String {
    user.bytes()
        .map(|b| {
            if b.is_ascii_alphanumeric() || b"-._~".contains(&b) {
                char::from(b).to_string()
            } else {
                format!("%{b:02X}")
            }
        })
        .collect()
}

/// `url` with `user` in it, as a URL with `scheme`.
fn with_user(url: &str, user: &str, https: &str, http: &str) -> String {
    let dav = dav_url(url);
    let (scheme, rest) = match dav.split_once("://") {
        Some(("http", rest)) => (http, rest.to_owned()),
        Some((_, rest)) => (https, rest.to_owned()),
        None => (https, dav),
    };
    format!("{scheme}://{}@{rest}", in_url(user))
}

fn gio_location(url: &str, user: &str) -> String {
    with_user(url, user, "davs", "dav")
}

/// What mounts the Virtual Drive of the Instance at `url`.
#[must_use]
pub fn mount_command(os: Os, url: &str, login: &DavLogin) -> Command {
    match os {
        Os::Windows => Command::new(
            "net",
            &[
                "use",
                "*",
                &dav_url(url),
                login.app_password,
                &format!("/user:{}", login.user),
                "/persistent:no",
            ],
        ),
        // gio asks for the password itself; it is answered on its input,
        // where other users' processes cannot see it.
        Os::Linux => Command {
            stdin: Some(format!("{}\n", login.app_password)),
            ..Command::new("gio", &["mount", &gio_location(url, login.user)])
        },
        // Finder asks for it; the app has put it on the clipboard.
        Os::MacOs => Command::new(
            "osascript",
            &[
                "-e",
                &format!(
                    "mount volume \"{}\"",
                    with_user(url, login.user, "https", "http")
                ),
            ],
        ),
    }
}

/// Where the mount went, from what `mount_command` printed.
#[must_use]
pub fn mounted(os: Os, url: &str, user: &str, printed: &str) -> Mounted {
    match os {
        Os::Windows => {
            // "Drive Z: is now connected to …"
            let at = printed
                .split_whitespace()
                .find(|w| w.len() == 2 && w.ends_with(':'))
                .unwrap_or("Z:")
                .to_owned();
            Mounted {
                open: Command::new("explorer", &[&format!("{at}\\")]),
                unmount: Command::new("net", &["use", &at, "/delete", "/y"]),
                at,
            }
        }
        Os::Linux => {
            let at = gio_location(url, user);
            Mounted {
                open: Command::new("gio", &["open", &at]),
                unmount: Command::new("gio", &["mount", "-u", &at]),
                at,
            }
        }
        Os::MacOs => {
            // "file dav:", the volume as AppleScript names it.
            let name = printed
                .trim()
                .strip_prefix("file ")
                .and_then(|v| v.split(':').next())
                .filter(|v| !v.is_empty())
                .unwrap_or("dav");
            let at = format!("/Volumes/{name}");
            Mounted {
                open: Command::new("open", &[&at]),
                unmount: Command::new("diskutil", &["unmount", &at]),
                at,
            }
        }
    }
}

/// Why the Virtual Drive could not be mounted.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MountError {
    /// What the OS's WebDAV client said.
    Failed(String),
    /// Windows' WebDAV client sends a password only over HTTPS unless told
    /// otherwise ([`ALLOW_BASIC_AUTH`]), so it never gives a plain-HTTP
    /// Instance the App Password, and `net use` says error 67.
    PlainHttpOnWindows,
}

impl std::fmt::Display for MountError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Failed(said) => f.write_str(said),
            Self::PlainHttpOnWindows => {
                f.write_str("Windows sends the App Password only over HTTPS")
            }
        }
    }
}

/// What lets Windows' WebDAV client send a password over plain HTTP, in
/// PowerShell as administrator.
pub const ALLOW_BASIC_AUTH: &str = "Set-ItemProperty HKLM:\\SYSTEM\\CurrentControlSet\\Services\\WebClient\\Parameters BasicAuthLevel 2; Restart-Service WebClient";

/// Whether `net` said what it says when the `WebClient` service won't send
/// the password: "System error 67", in any language, or 1244 or 53.
fn refused_plain_http(said: &str) -> bool {
    said.split(|c: char| !c.is_ascii_digit())
        .any(|n| matches!(n, "67" | "53" | "1244"))
}

/// Mounts the Virtual Drive of the Instance at `url` and opens it.
///
/// # Errors
///
/// What the OS said when mounting failed. A drive that mounted but would
/// not open is still mounted, and returned.
pub fn mount(os: Os, url: &str, login: &DavLogin, run: &Runner) -> Result<Mounted, MountError> {
    let printed = match run(&mount_command(os, url, login)) {
        Ok(printed) => printed,
        // gio says so when it already is; that is as good.
        Err(e) if os == Os::Linux && e.contains("already mounted") => String::new(),
        Err(e) if os == Os::Windows && url.starts_with("http://") && refused_plain_http(&e) => {
            return Err(MountError::PlainHttpOnWindows);
        }
        Err(e) => return Err(MountError::Failed(e)),
    };
    let m = mounted(os, url, login.user, &printed);
    // Opening is a convenience; the drive is mounted either way.
    let _ = run(&m.open);
    Ok(m)
}
