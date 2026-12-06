//! Secrets kept in a file, on a machine with no keychain (#259, ADR 0017):
//! a file in the user's config folder, readable and writable by the user
//! alone. The CLI and the desktop app each keep their own.

use std::collections::BTreeMap;
use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};

/// The secrets file, at a path the caller chooses.
#[derive(Debug, Clone)]
pub struct SecretsFile {
    path: PathBuf,
}

impl SecretsFile {
    #[must_use]
    pub fn at(path: PathBuf) -> SecretsFile {
        SecretsFile { path }
    }

    #[must_use]
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// The secret kept as `account`, if any.
    ///
    /// # Errors
    ///
    /// When the file can be read by others, or not read at all.
    pub fn get(&self, account: &str) -> Result<Option<String>, String> {
        Ok(self.read()?.remove(account))
    }

    /// Keeps `secret` as `account`, making the file, readable by the user
    /// alone, if there is none.
    ///
    /// # Errors
    ///
    /// When the file can be read by others, or not written.
    pub fn set(&self, account: &str, secret: &str) -> Result<(), String> {
        let mut kept = self.read()?;
        kept.insert(account.to_owned(), secret.to_owned());
        self.write(&kept)
    }

    /// Forgets `account`; when nothing is left, the file goes.
    ///
    /// # Errors
    ///
    /// When the file can be read by others, or not written.
    pub fn forget(&self, account: &str) -> Result<(), String> {
        let mut kept = self.read()?;
        if kept.remove(account).is_none() {
            return Ok(());
        }
        if kept.is_empty() {
            return match fs::remove_file(&self.path) {
                Err(e) if e.kind() != io::ErrorKind::NotFound => Err(self.problem(&e)),
                _ => Ok(()),
            };
        }
        self.write(&kept)
    }

    fn read(&self) -> Result<BTreeMap<String, String>, String> {
        let text = match fs::read_to_string(&self.path) {
            Ok(text) => text,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(BTreeMap::new()),
            Err(e) => return Err(self.problem(&e)),
        };
        self.refuse_if_shared()?;
        serde_json::from_str(&text)
            .map_err(|e| format!("{} is not readable: {e}", self.path.display()))
    }

    fn write(&self, kept: &BTreeMap<String, String>) -> Result<(), String> {
        let text = serde_json::to_string_pretty(kept).map_err(|e| e.to_string())?;
        let dir = self.path.parent().unwrap_or(Path::new("."));
        fs::create_dir_all(dir).map_err(|e| self.problem(&e))?;
        // Written whole beside it, then put in its place.
        let tmp = self.path.with_extension("json.new");
        let mut file = private_file(&tmp).map_err(|e| self.problem(&e))?;
        file.write_all(text.as_bytes())
            .and_then(|()| file.sync_all())
            .and_then(|()| fs::rename(&tmp, &self.path))
            .map_err(|e| self.problem(&e))
    }

    /// A file anyone else can read or change is not trusted.
    #[cfg(unix)]
    fn refuse_if_shared(&self) -> Result<(), String> {
        use std::os::unix::fs::PermissionsExt;
        let mode = fs::metadata(&self.path)
            .map_err(|e| self.problem(&e))?
            .permissions()
            .mode();
        if mode & 0o077 != 0 {
            let path = self.path.display();
            return Err(format!(
                "{path} can be read or changed by other users, so its Sign-ins are not used; make it yours alone with `chmod 600 {path}`, then sign in again"
            ));
        }
        Ok(())
    }

    /// Windows keeps the config folder to its user.
    #[cfg(not(unix))]
    #[allow(clippy::unnecessary_wraps, clippy::unused_self)]
    fn refuse_if_shared(&self) -> Result<(), String> {
        Ok(())
    }

    fn problem(&self, e: &io::Error) -> String {
        format!("{}: {e}", self.path.display())
    }
}

#[cfg(unix)]
fn private_file(path: &Path) -> io::Result<fs::File> {
    use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
    let file = fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(0o600)
        .open(path)?;
    // A file left over with wider permissions is narrowed.
    file.set_permissions(fs::Permissions::from_mode(0o600))?;
    Ok(file)
}

#[cfg(not(unix))]
fn private_file(path: &Path) -> io::Result<fs::File> {
    fs::File::create(path)
}

#[cfg(test)]
mod tests {
    use super::SecretsFile;

    #[test]
    fn secrets_are_kept_and_forgotten_and_the_file_goes_when_empty() {
        let dir = tempfile::tempdir().unwrap();
        let file = SecretsFile::at(dir.path().join("zenkumo").join("s.json"));
        assert_eq!(file.get("a").unwrap(), None);
        file.set("a", "secret a").unwrap();
        file.set("b", "secret b").unwrap();
        assert_eq!(file.get("a").unwrap().as_deref(), Some("secret a"));
        file.forget("a").unwrap();
        assert_eq!(file.get("a").unwrap(), None);
        assert!(file.path().exists());
        file.forget("b").unwrap();
        assert!(!file.path().exists());
        file.forget("b").unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn the_file_is_the_users_alone_and_a_shared_one_is_refused() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let file = SecretsFile::at(dir.path().join("s.json"));
        file.set("a", "secret").unwrap();
        let mode = |f: &SecretsFile| std::fs::metadata(f.path()).unwrap().permissions().mode();
        assert_eq!(mode(&file) & 0o777, 0o600);

        std::fs::set_permissions(file.path(), std::fs::Permissions::from_mode(0o644)).unwrap();
        let refused = file.get("a").unwrap_err();
        assert!(refused.contains("chmod 600"), "{refused}");
        assert!(file.set("b", "x").is_err(), "nor is it written to");
    }
}
