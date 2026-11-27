//! Virtual Drive paths: a path is a normalised string like
//! `/photos/2024/cat.jpg`; `/` is the root folder.

use unicode_normalization::UnicodeNormalization;

use crate::{Error, Result};

/// Normalises a user-supplied path: must be absolute; repeated and trailing
/// slashes are dropped; `.` and `..` segments are rejected. It is put in
/// Unicode NFC, so names that differ only in normalisation, as macOS and
/// Windows may spell one name, name one file (ADR 0010).
pub fn normalise(raw: &str) -> Result<String> {
    if !raw.starts_with('/') {
        return Err(Error::InvalidPath(raw.to_owned()));
    }
    let nfc: String = raw.nfc().collect();
    let mut out = String::new();
    for segment in nfc.split('/').filter(|s| !s.is_empty()) {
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_path_is_kept_in_nfc() {
        // "café" with e and a combining accent, and with é as one code point.
        assert_eq!(normalise("/cafe\u{301}/x").unwrap(), "/caf\u{e9}/x");
        assert_eq!(normalise("/caf\u{e9}").unwrap(), "/caf\u{e9}");
        // Characters with no other spelling are left alone.
        assert_eq!(
            normalise("/100% #?+ \u{1f389}").unwrap(),
            "/100% #?+ \u{1f389}"
        );
    }
}
