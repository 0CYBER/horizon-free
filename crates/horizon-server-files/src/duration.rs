//! How long a temporary ban lasts, and how the log says it.

const MINUTE: i64 = 60_000;

/// The longest ban a mod may ask for, in milliseconds (about 146 million years). It is added to the
/// clock (`now_millis() + ms`), so a value near `i64::MAX` would overflow that sum: a panic in a
/// debug build, an expiry in the past (a ban that is already over) in a release build.
pub const MAX_DURATION: i64 = i64::MAX / 2;

/// `millis` for logs, rounded up: minutes up to an hour, hours up to two days, then days.
pub fn duration_text(millis: i64) -> String {
    let (unit, name) = if millis <= 60 * MINUTE {
        (MINUTE, "minute")
    } else if millis <= 48 * 60 * MINUTE {
        (60 * MINUTE, "hour")
    } else {
        (24 * 60 * MINUTE, "day")
    };
    let count = millis.div_euclid(unit) + i64::from(millis.rem_euclid(unit) > 0);
    format!("{count} {name}{}", if count == 1 { "" } else { "s" })
}

pub fn now_millis() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as i64)
}
