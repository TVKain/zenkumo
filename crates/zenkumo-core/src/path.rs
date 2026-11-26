//! Virtual Drive paths. Folders are only path prefixes, so a path is just a
//! normalised string like `/photos/2024/cat.jpg`; `/` is the root folder.

use crate::{Error, Result};

/// Normalises a user-supplied path: must be absolute; repeated and trailing
/// slashes are dropped; `.` and `..` segments are rejected.
pub fn normalise(raw: &str) -> Result<String> {
    if !raw.starts_with('/') {
        return Err(Error::InvalidPath(raw.to_owned()));
    }
    let mut out = String::new();
    for segment in raw.split('/').filter(|s| !s.is_empty()) {
        if segment == "." || segment == ".." {
            return Err(Error::InvalidPath(raw.to_owned()));
        }
        out.push('/');
        out.push_str(segment);
    }
    if out.is_empty() {
        out.push('/');
    }
    Ok(out)
}

/// The prefix every path inside `folder` starts with.
pub fn folder_prefix(folder: &str) -> String {
    if folder == "/" {
        "/".to_owned()
    } else {
        format!("{folder}/")
    }
}

/// Every proper ancestor folder of `path`, excluding the root.
pub fn ancestors(path: &str) -> impl Iterator<Item = &str> {
    path.match_indices('/')
        .map(|(i, _)| &path[..i])
        .filter(|p| !p.is_empty())
}
