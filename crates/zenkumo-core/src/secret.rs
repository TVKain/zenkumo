//! The one rule for a new Password or Passphrase (#240, ADR 0013, ADR
//! 0014): at least [`MIN_SECRET_CHARS`] characters, and neither a common
//! password nor one that only repeats itself. Nothing about kinds of
//! characters. The Instance enforces it and the desktop app checks it as
//! it is typed, with this same code, so the two never disagree.

use std::collections::HashSet;
use std::fmt;
use std::sync::LazyLock;

/// The fewest characters a new Password or Passphrase may have.
pub const MIN_SECRET_CHARS: usize = 12;

/// Common passwords of [`MIN_SECRET_CHARS`] or more, lowercased: shorter
/// ones are refused anyway. See `data/README.md` for where they're from.
static COMMON: LazyLock<HashSet<&'static str>> = LazyLock::new(|| {
    include_str!("../data/common-passwords.txt")
        .lines()
        .collect()
});

/// Why a new Password or Passphrase won't be accepted.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Weakness {
    /// Fewer than [`MIN_SECRET_CHARS`] characters: `chars` of them.
    TooShort { chars: usize },
    /// One of the passwords people use most.
    Common,
    /// The same few characters over again, such as `aaaaaaaaaaaa`.
    Repeated,
}

/// Why `secret` won't be accepted as a new Password or Passphrase, or
/// `None` when it will.
#[must_use]
pub fn weakness(secret: &str) -> Option<Weakness> {
    let chars: Vec<char> = secret.chars().flat_map(char::to_lowercase).collect();
    let count = secret.chars().count();
    if count < MIN_SECRET_CHARS {
        return Some(Weakness::TooShort { chars: count });
    }
    if repeats(&chars) {
        return Some(Weakness::Repeated);
    }
    let lower: String = chars.iter().collect();
    COMMON.contains(lower.as_str()).then_some(Weakness::Common)
}

/// Whether `chars` is a run of at most half its length, over and over:
/// `passwordpassword`, `abcabcabcab`.
fn repeats(chars: &[char]) -> bool {
    (1..=chars.len() / 2).any(|run| chars.iter().skip(run).zip(chars).all(|(a, b)| a == b))
}

impl Weakness {
    /// A short hint as it is typed: "7 of 12 characters".
    #[must_use]
    pub fn hint(self) -> String {
        match self {
            Weakness::TooShort { chars } => format!("{chars} of {MIN_SECRET_CHARS} characters"),
            Weakness::Common => "Too common: pick something else".to_owned(),
            Weakness::Repeated => "Repeats itself: pick something else".to_owned(),
        }
    }

    /// Why `what`, a "Password" or a "Passphrase", is refused.
    #[must_use]
    pub fn refusal(self, what: &str) -> String {
        match self {
            Weakness::TooShort { .. } => {
                format!("a {what} needs at least {MIN_SECRET_CHARS} characters")
            }
            Weakness::Common => format!("this {what} is too common: pick something else"),
            Weakness::Repeated => format!("this {what} repeats itself: pick something else"),
        }
    }
}

impl fmt::Display for Weakness {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.hint())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn twelve_characters_of_anything_will_do() {
        assert_eq!(weakness("correct horse battery"), None);
        assert_eq!(weakness("zq8!mv2#kp0w"), None);
        assert_eq!(weakness("ÆØÅæøåÆØÅæøx"), None, "characters, not bytes");
    }

    #[test]
    fn a_short_one_says_how_many_it_has() {
        assert_eq!(weakness("short"), Some(Weakness::TooShort { chars: 5 }));
        assert_eq!(Weakness::TooShort { chars: 7 }.hint(), "7 of 12 characters");
        assert_eq!(weakness("ÆØÅ"), Some(Weakness::TooShort { chars: 3 }));
    }

    #[test]
    fn a_common_one_is_refused_in_any_case() {
        assert_eq!(weakness("qwertyuiopasdfgh"), Some(Weakness::Common));
        assert_eq!(weakness("1qaz2wsx3edc"), Some(Weakness::Common));
        assert_eq!(weakness("1QAZ2WSX3EDC"), Some(Weakness::Common));
    }

    #[test]
    fn one_that_repeats_itself_is_refused() {
        assert_eq!(weakness("aaaaaaaaaaaa"), Some(Weakness::Repeated));
        assert_eq!(weakness("passwordpassword"), Some(Weakness::Repeated));
        assert_eq!(
            weakness("abcabcabcab"),
            Some(Weakness::TooShort { chars: 11 })
        );
        assert_eq!(weakness("abcabcabcabca"), Some(Weakness::Repeated));
        assert_eq!(weakness("abcabcabcabd"), None);
    }

    #[test]
    fn the_list_is_lowercase_and_long_enough() {
        for p in COMMON.iter() {
            assert_eq!(p.to_lowercase(), *p);
            assert!(p.chars().count() >= MIN_SECRET_CHARS, "{p}");
        }
    }
}
