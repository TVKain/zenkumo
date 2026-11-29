//! A Drive written by each released format still reads (#160).
//!
//! `tests/formats/<version>/account` is a folder Storage Account written by
//! that release, holding `/notes.txt` ("written by <version>\n") and
//! `/photos/beach.jpg` ("a photo"). It was made with that release's CLI:
//!
//! ```text
//! export ZENKUMO_HOME=$PWD/home ZENKUMO_PASSPHRASE='correct horse'
//! zenkumo init --replication-factor 1
//! zenkumo account add only local-dir --path $PWD/account
//! printf 'written by <version>\n' > notes.txt && zenkumo put notes.txt /notes.txt
//! printf 'a photo' > p.jpg && zenkumo put p.jpg /photos/beach.jpg
//! ```
//!
//! When a format changes, the Drive in every folder here must still restore
//! and read: add a migration, or the change is refused. A release that
//! changes a format adds its own folder, made the same way.
//!
//! There are no folders for now: see `tests/formats/README.md`.

use std::fs;
use std::path::Path;

use zenkumo_core::{Drive, Login, RestoreOptions};

fn copy(from: &Path, to: &Path) {
    fs::create_dir_all(to).unwrap();
    for entry in fs::read_dir(from).unwrap() {
        let entry = entry.unwrap();
        let target = to.join(entry.file_name());
        if entry.file_type().unwrap().is_dir() {
            copy(&entry.path(), &target);
        } else {
            fs::copy(entry.path(), target).unwrap();
        }
    }
}

fn read(drive: &Drive, path: &str) -> Vec<u8> {
    let mut out = Vec::new();
    drive.get(path, &mut out).unwrap();
    out
}

#[test]
fn a_drive_written_by_each_released_format_restores_and_reads() {
    let formats = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/formats");
    let mut released: Vec<_> = fs::read_dir(&formats)
        .unwrap()
        .map(|e| e.unwrap().path())
        .filter(|p| p.is_dir())
        .collect();
    released.sort();

    for written_by in released {
        let dir = tempfile::tempdir().unwrap();
        // Restoring takes the account over, so work on a copy.
        let account = dir.path().join("account");
        copy(&written_by.join("account"), &account);

        let (drive, _) = Drive::restore(
            &dir.path().join("home"),
            &RestoreOptions {
                passphrase: "correct horse".into(),
                login: Login::LocalDir { path: account },
            },
        )
        .unwrap_or_else(|e| panic!("{}: {e}", written_by.display()));

        let version = written_by.file_name().unwrap().to_str().unwrap();
        assert_eq!(
            String::from_utf8(read(&drive, "/notes.txt")).unwrap(),
            format!("written by {version}\n")
        );
        assert_eq!(read(&drive, "/photos/beach.jpg"), b"a photo");
    }
}
