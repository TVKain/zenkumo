//! Sizes as people type them.

/// Parses sizes like `512`, `15GB` (powers of 1000) or `512MiB` (powers of
/// 1024). Fractions are allowed: `1.5TB`.
///
/// # Errors
///
/// What is wrong with `text`, in words.
pub fn parse_size(text: &str) -> Result<u64, String> {
    let text = text.trim();
    let split = text
        .find(|c: char| !(c.is_ascii_digit() || c == '.'))
        .unwrap_or(text.len());
    let (number, unit) = text.split_at(split);
    let multiplier: u64 = match unit.trim().to_ascii_lowercase().as_str() {
        "" | "b" => 1,
        "kb" => 1000,
        "mb" => 1000u64.pow(2),
        "gb" => 1000u64.pow(3),
        "tb" => 1000u64.pow(4),
        "kib" => 1 << 10,
        "mib" => 1 << 20,
        "gib" => 1 << 30,
        "tib" => 1 << 40,
        _ => {
            return Err(format!(
                "unknown size unit {unit:?}; use B, KB, MB, GB, TB or KiB, MiB, GiB, TiB"
            ));
        }
    };
    let invalid = || format!("{text:?} is not a size, like 15GB or 512MiB");
    let (whole, fraction) = number.split_once('.').unwrap_or((number, ""));
    if whole.is_empty() && fraction.is_empty()
        || !whole
            .bytes()
            .chain(fraction.bytes())
            .all(|b| b.is_ascii_digit())
        || fraction.len() > 12
    {
        return Err(invalid());
    }
    let whole: u128 = if whole.is_empty() {
        0
    } else {
        whole.parse().map_err(|_| invalid())?
    };
    let fraction_value: u128 = if fraction.is_empty() {
        0
    } else {
        fraction.parse().map_err(|_| invalid())?
    };
    let fraction_scale = 10u128.pow(u32::try_from(fraction.len()).map_err(|_| invalid())?);
    // Rounded down to whole bytes.
    let bytes =
        whole * u128::from(multiplier) + fraction_value * u128::from(multiplier) / fraction_scale;
    u64::try_from(bytes).map_err(|_| invalid())
}
