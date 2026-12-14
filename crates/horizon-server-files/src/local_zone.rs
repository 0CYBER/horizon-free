//! The server machine's time zone. Vanilla's dates use the JVM's default zone: the ban lists' and
//! usercache.json's `SimpleDateFormat`s, the `Calendar` usercache counts its month on, and
//! `PlayerList.BAN_DATE_FORMAT` on the kick screen; none of them sets a zone. chrono's `Local` reads
//! the zone Java does: `TZ` when it is set, else the system's.
use chrono::{DateTime, Local, Offset, TimeZone};

/// The machine's offset east of UTC at `millis`, in seconds (`ZONE_OFFSET + DST_OFFSET`).
pub fn offset_at(millis: i64) -> i32 {
    offset_in(&Local, millis)
}

/// `zone`'s offset east of UTC at `millis`, in seconds.
pub fn offset_in<Tz: TimeZone>(zone: &Tz, millis: i64) -> i32 {
    DateTime::from_timestamp_millis(millis).map_or(0, |at| {
        zone.offset_from_utc_datetime(&at.naive_utc())
            .fix()
            .local_minus_utc()
    })
}

/// The zones whose root-locale name Java 25 prints as `UTC` (the links to `Etc/UTC`); every other zone
/// is `GMT` or `GMT+hh:mm` there.
const UTC_IDS: [&str; 8] = [
    "UTC",
    "Etc/UTC",
    "UCT",
    "Etc/UCT",
    "Universal",
    "Etc/Universal",
    "Zulu",
    "Etc/Zulu",
];

/// Whether the machine's zone is UTC itself rather than a zone that is at offset 0 (London in winter,
/// `GMT`, Reykjavik), which Java names `GMT`.
pub fn is_utc() -> bool {
    #[cfg(unix)]
    if let Some(tz) = std::env::var("TZ").ok().filter(|tz| !tz.is_empty()) {
        // POSIX `TZ=:Etc/UTC` names the same zone as `TZ=Etc/UTC`, and OpenJDK strips a leading
        // `posix/` on Linux (`TZ=posix/Etc/UTC`) before the zone-id lookup.
        let tz = tz.trim_start_matches(':');
        return UTC_IDS.contains(&tz.strip_prefix("posix/").unwrap_or(tz));
    }
    match iana_time_zone::get_timezone() {
        Ok(id) => UTC_IDS.contains(&id.as_str()),
        Err(_) => localtime_is_utc_copy(),
    }
}

/// Whether `/etc/localtime` is a copy of the `UTC` zonefile. OpenJDK content-scans the zoneinfo
/// directory for a regular-file `/etc/localtime`, checking the popular zones (`UTC`, then `GMT`)
/// first, so a copy of the UTC file resolves to the ID `UTC` there.
fn localtime_is_utc_copy() -> bool {
    #[cfg(unix)]
    {
        let localtime = std::fs::read("/etc/localtime");
        let utc = std::fs::read("/usr/share/zoneinfo/UTC");
        matches!((localtime, utc), (Ok(local), Ok(utc)) if !local.is_empty() && local == utc)
    }
    #[cfg(not(unix))]
    {
        false
    }
}
