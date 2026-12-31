//! usercache.json (CachedUserNameToIdResolver): the players the server has
//! seen join or has looked up by name, so commands find a player by name
//! without asking the profile service again. Each entry expires a month after
//! it was added; the file keeps the 1000 most recently used.
use crate::{
    json::{self, Json},
    local_zone::offset_in,
    profiles::valid_player_name,
    user_lists::{NameAndId, format_date, parse_date, read_saved, read_utf8},
};
use horizon_java_properties::now_millis;
use std::{collections::HashMap, path::PathBuf};

const MRU_LIMIT: usize = 1000;

#[derive(Clone, Debug)]
struct Info {
    user: NameAndId,
    expires: i64,
    last_access: u64,
}

fn entries_to_json<'a>(entries: impl IntoIterator<Item = &'a Info>) -> String {
    let items = entries
        .into_iter()
        .take(MRU_LIMIT)
        .map(|info| {
            let mut o = Json::Object(Vec::new());
            info.user.append_to(&mut o);
            o.add("expiresOn", Json::String(format_date(info.expires)));
            o
        })
        .collect();
    Json::Array(items).gson()
}

/// `Calendar.getInstance()` plus `add(Calendar.MONTH, 1)`: the same day and time a month later on the
/// server machine's calendar, the day clamped to the end of a shorter month.
pub fn one_month_later(millis: i64) -> i64 {
    one_month_later_in(&chrono::Local, millis)
}
/// That month on `zone`'s calendar. `GregorianCalendar` keeps the wall-clock time and resolves it in the
/// zone again: a time the clocks skip takes the offset in force before the skip (02:30 on the day summer
/// time starts is 03:30 summer time), and a time they repeat is its later, second occurrence.
pub fn one_month_later_in<Tz: chrono::TimeZone>(zone: &Tz, millis: i64) -> i64 {
    use chrono::{MappedLocalTime, Offset};
    let Some(next) = chrono::DateTime::from_timestamp_millis(millis).and_then(|at| {
        at.with_timezone(zone)
            .naive_local()
            .checked_add_months(chrono::Months::new(1))
    }) else {
        return millis;
    };
    let at = |offset: i32| next.and_utc().timestamp_millis() - i64::from(offset) * 1000;
    match zone.offset_from_local_datetime(&next) {
        MappedLocalTime::Single(offset) => at(offset.fix().local_minus_utc()),
        MappedLocalTime::Ambiguous(a, b) => {
            at(a.fix().local_minus_utc()).max(at(b.fix().local_minus_utc()))
        }
        // In the skipped hour: the offset a day earlier, before the change (a zone changes its offset
        // months apart, not twice in a day).
        MappedLocalTime::None => at(offset_in(zone, at(0) - 86_400_000)),
    }
}

pub struct UserCache {
    file: PathBuf,
    /// Every entry ever added; the maps point into it, as vanilla's two maps
    /// share their GameProfileInfo objects.
    infos: Vec<Info>,
    by_name: HashMap<String, usize>,
    by_uuid: HashMap<u128, usize>,
    operations: u64,
    /// Off on an online-mode server: a name the profile service doesn't know
    /// is then no player at all, rather than an offline one.
    pub resolve_offline_users: bool,
}

impl UserCache {
    /// The cache in `file`, loaded; also returns the warnings vanilla logs.
    pub fn load(file: impl Into<PathBuf>) -> (Self, Vec<String>) {
        let mut cache = Self {
            file: file.into(),
            infos: Vec::new(),
            by_name: HashMap::new(),
            by_uuid: HashMap::new(),
            operations: 0,
            resolve_offline_users: true,
        };
        let mut warnings = Vec::new();
        let entries = match read_saved(&cache.file, |bytes| cache.whole(bytes)) {
            Ok((text, copy)) => {
                if let Some(copy) = copy {
                    warnings.push(format!(
                        "{} was cut off by an interrupted save; loading its complete copy {}",
                        cache.file.display(),
                        copy.display()
                    ));
                }
                cache.parse(&text, &mut warnings)
            }
            Err(_) => Vec::new(),
        };
        for info in entries.into_iter().rev() {
            cache.safe_add(info);
        }
        (cache, warnings)
    }

    /// `bytes` are a cache every entry of which [`Self::parse`] reads, none skipped: only such a
    /// copy is taken for a cut-off save.
    fn whole(&self, bytes: &[u8]) -> bool {
        let text = read_utf8(bytes);
        let mut skipped = Vec::new();
        matches!(json::parse(&text, true), Ok(Json::Array(items))
            if self.parse(&text, &mut skipped).len() == items.len() && skipped.is_empty())
    }

    fn parse(&self, text: &str, warnings: &mut Vec<String>) -> Vec<Info> {
        let items = match json::parse(text, true) {
            Ok(Json::Array(items)) => items,
            // An empty file is Gson's null.
            Ok(Json::Null) => return Vec::new(),
            _ if text.trim().is_empty() => return Vec::new(),
            _ => {
                warnings.push(format!(
                    "Failed to load profile cache {}",
                    self.file.display()
                ));
                return Vec::new();
            }
        };
        let mut out = Vec::new();
        for item in &items {
            if !matches!(item, Json::Object(_)) {
                continue;
            }
            let Some(user) = NameAndId::from_json(item) else {
                continue;
            };
            let Some(date) = item.get("expiresOn").and_then(Json::as_string) else {
                continue;
            };
            match parse_date(&date) {
                Some(expires) => out.push(Info {
                    user,
                    expires,
                    last_access: 0,
                }),
                None => warnings.push(format!("Failed to parse date {date}")),
            }
        }
        out
    }

    fn safe_add(&mut self, mut info: Info) -> usize {
        self.operations += 1;
        info.last_access = self.operations;
        // The same player under the same name: their slot is reused, as vanilla's maps drop the
        // old object, so a rejoin is not a new entry for good. A renamed player gets a new entry
        // and the old name keeps finding the old one until it expires, as in vanilla's safeAdd.
        let name = info.user.name.to_lowercase();
        let index = match self.by_uuid.get(&info.user.id) {
            Some(&i) if self.infos[i].user.name.to_lowercase() == name => {
                self.infos[i] = info;
                i
            }
            _ => {
                self.infos.push(info);
                self.infos.len() - 1
            }
        };
        self.by_name
            .insert(self.infos[index].user.name.to_lowercase(), index);
        self.by_uuid.insert(self.infos[index].user.id, index);
        index
    }

    /// `add`: a player who joined, remembered for a month; saves the file.
    pub fn add(&mut self, user: NameAndId) {
        self.add_internal(user, now_millis());
    }

    fn add_internal(&mut self, user: NameAndId, now: i64) -> NameAndId {
        let index = self.safe_add(Info {
            user,
            expires: one_month_later(now),
            last_access: 0,
        });
        self.save();
        self.infos[index].user.clone()
    }

    /// `get(UUID)`: the player with this id, if cached (expired or not, as vanilla's).
    pub fn get_by_id(&mut self, id: u128) -> Option<NameAndId> {
        let index = *self.by_uuid.get(&id)?;
        self.operations += 1;
        self.infos[index].last_access = self.operations;
        Some(self.infos[index].user.clone())
    }

    /// The player with this name (any case) while their entry hasn't expired: `get(String)` without
    /// the lookup, the offline player and any change to the cache.
    pub fn find_by_name(&self, name: &str) -> Option<NameAndId> {
        let info = &self.infos[*self.by_name.get(&name.to_lowercase())?];
        (now_millis() < info.expires).then(|| info.user.clone())
    }

    /// `get(String)`: the player with this name (any case). An expired entry is
    /// dropped; a name not cached is asked of `lookup` (the profile service,
    /// given the lower-case name) and, failing that, made an offline player
    /// when offline users resolve. What is found is cached.
    pub fn get_by_name(
        &mut self,
        name: &str,
        lookup: impl FnOnce(&str) -> Option<NameAndId>,
    ) -> Option<NameAndId> {
        self.get_by_name_at(name, now_millis(), lookup)
    }

    fn get_by_name_at(
        &mut self,
        name: &str,
        now: i64,
        lookup: impl FnOnce(&str) -> Option<NameAndId>,
    ) -> Option<NameAndId> {
        let name = name.to_lowercase();
        let mut found = self.by_name.get(&name).copied();
        let mut needs_save = false;
        if let Some(index) = found
            && now >= self.infos[index].expires
        {
            let user = self.infos[index].user.clone();
            self.by_uuid.remove(&user.id);
            self.by_name.remove(&user.name.to_lowercase());
            needs_save = true;
            found = None;
        }
        let result = if let Some(index) = found {
            self.operations += 1;
            self.infos[index].last_access = self.operations;
            Some(self.infos[index].user.clone())
        } else {
            let profile = if valid_player_name(&name) {
                lookup(&name)
            } else {
                None
            };
            let profile = profile.or_else(|| {
                self.resolve_offline_users
                    .then(|| NameAndId::offline(&name))
            });
            match profile {
                Some(profile) => {
                    needs_save = false;
                    Some(self.add_internal(profile, now))
                }
                None => None,
            }
        };
        if needs_save {
            self.save();
        }
        result
    }

    /// The file's text: the 1000 most recently used entries, most recent
    /// first, as Gson writes them (compact, HTML-safe).
    pub fn to_json(&self) -> String {
        if self.by_uuid.len() <= MRU_LIMIT {
            let mut entries: Vec<&Info> = self.by_uuid.values().map(|&i| &self.infos[i]).collect();
            entries.sort_by_key(|info| std::cmp::Reverse(info.last_access));
            return entries_to_json(entries);
        }
        let mut entries: Vec<(usize, &Info)> = self
            .by_uuid
            .values()
            .map(|&i| &self.infos[i])
            .enumerate()
            .collect();
        // The ordinal makes this total order match the old stable sort even when keys tie.
        let order = |(index, info): &(usize, &Info)| (std::cmp::Reverse(info.last_access), *index);
        entries.select_nth_unstable_by_key(MRU_LIMIT, order);
        entries.truncate(MRU_LIMIT);
        entries.sort_unstable_by_key(order);
        entries_to_json(entries.into_iter().map(|(_, info)| info))
    }

    /// `save`: errors are ignored, as vanilla does.
    pub fn save(&self) {
        let _ = crate::durable::write_in_place(&self.file, self.to_json().as_bytes(), |bytes| {
            self.whole(bytes)
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::user_lists::format_date_at;
    use horizon_java_properties::days_from_civil;

    const DAY: i64 = 86_400_000;

    fn cache(text: &str) -> (UserCache, Vec<String>) {
        let dir = std::env::temp_dir().join(format!(
            "horizon-usercache-{}-{}",
            std::process::id(),
            text.len()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("usercache.json");
        std::fs::write(&file, text).unwrap();
        UserCache::load(file)
    }

    fn empty_cache() -> UserCache {
        UserCache {
            file: std::path::PathBuf::new(),
            infos: Vec::new(),
            by_name: std::collections::HashMap::new(),
            by_uuid: std::collections::HashMap::new(),
            operations: 0,
            resolve_offline_users: true,
        }
    }

    fn expiry() -> i64 {
        parse_date("2099-01-01 00:00:00 +0000").unwrap()
    }

    fn add_entries(cache: &mut UserCache, count: usize) {
        for index in 0..count {
            cache.safe_add(Info {
                user: NameAndId {
                    id: index as u128,
                    name: format!("Player{index:05}"),
                },
                expires: expiry(),
                last_access: 0,
            });
        }
    }

    fn reference_to_json(cache: &UserCache) -> String {
        let mut entries: Vec<&Info> = cache.by_uuid.values().map(|&i| &cache.infos[i]).collect();
        entries.sort_by_key(|info| std::cmp::Reverse(info.last_access));
        let items = entries
            .into_iter()
            .take(MRU_LIMIT)
            .map(|info| {
                let mut o = Json::Object(Vec::new());
                info.user.append_to(&mut o);
                o.add("expiresOn", Json::String(format_date(info.expires)));
                o
            })
            .collect();
        Json::Array(items).gson()
    }

    fn fixture(count: usize) -> String {
        let expires = format_date(expiry());
        let mut text = String::from("[");
        for index in 0..count {
            if index != 0 {
                text.push(',');
            }
            text.push_str(&format!(
                r#"{{"uuid":"00000000-0000-0000-0000-{index:012x}","name":"Player{index:05}","expiresOn":"{expires}"}}"#
            ));
        }
        text.push(']');
        text
    }

    #[test]
    fn selection_preserves_reference_bytes_at_boundaries() {
        for count in [0, 1, 16, 999, 1000, 1001, 10000] {
            let mut cache = empty_cache();
            add_entries(&mut cache, count);
            assert_eq!(
                cache.to_json(),
                reference_to_json(&cache),
                "entries={count}"
            );
        }
    }

    #[test]
    fn selection_preserves_stable_tie_order() {
        for count in [16, 1005] {
            let mut cache = empty_cache();
            add_entries(&mut cache, count);
            for info in &mut cache.infos {
                info.last_access = 99;
            }
            assert_eq!(
                cache.to_json(),
                reference_to_json(&cache),
                "entries={count}"
            );
        }
    }

    #[test]
    fn selection_preserves_loaded_mru_bytes() {
        let dir = crate::durable::scratch_dir("usercache-selection-load");
        let file = dir.join("usercache.json");
        std::fs::write(&file, fixture(1001)).unwrap();
        let (cache, warnings) = UserCache::load(&file);
        assert!(warnings.is_empty());
        let actual = cache.to_json();
        assert_eq!(actual, fixture(1000));
        assert_eq!(actual, reference_to_json(&cache));
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn the_same_player_joining_again_takes_no_new_entry() {
        let (mut c, _) = cache("[]");
        let kim = |name: &str| NameAndId {
            id: 7,
            name: name.into(),
        };
        for _ in 0..100 {
            c.add_internal(kim("Kim"), 0);
        }
        assert_eq!(c.infos.len(), 1);
        // Renamed, as vanilla's safeAdd: the new name and the id find the new entry, and the old
        // name still finds the old one (until it expires).
        c.add_internal(kim("Kimberly"), 0);
        assert_eq!(c.infos.len(), 2);
        let name_at =
            |c: &UserCache, n: &str| c.by_name.get(n).map(|&i| c.infos[i].user.name.clone());
        assert_eq!(name_at(&c, "kim").as_deref(), Some("Kim"));
        assert_eq!(name_at(&c, "kimberly").as_deref(), Some("Kimberly"));
        assert_eq!(c.by_uuid.get(&7), Some(&1));
        // Rejoining under the new name takes no new entry either.
        for _ in 0..10 {
            c.add_internal(kim("Kimberly"), 0);
        }
        assert_eq!(c.infos.len(), 2);
    }

    #[test]
    fn months() {
        let month = |at: i64| format_date_at(one_month_later_in(&chrono::Utc, at), 0);
        let jan31 = days_from_civil(2026, 1, 31) * DAY + 3_723_000;
        assert_eq!(month(jan31), "2026-02-28 01:02:03 +0000");
        let dec15 = days_from_civil(2026, 12, 15) * DAY;
        assert_eq!(month(dec15), "2027-01-15 00:00:00 +0000");
        let jan31_leap = days_from_civil(2028, 1, 31) * DAY;
        assert_eq!(month(jan31_leap), "2028-02-29 00:00:00 +0000");
    }

    /// Central European time for 2026-27, as the zone data has it: summer time from 2026-03-29 01:00 UTC
    /// to 2026-10-25 01:00 UTC, and again from 2027-03-28 01:00 UTC.
    #[derive(Clone, Copy, Debug)]
    struct Berlin;
    impl Berlin {
        const SUMMER: i32 = 7200;
        const WINTER: i32 = 3600;
    }
    impl chrono::TimeZone for Berlin {
        type Offset = chrono::FixedOffset;
        fn from_offset(_: &chrono::FixedOffset) -> Self {
            Berlin
        }
        fn offset_from_utc_datetime(&self, utc: &chrono::NaiveDateTime) -> chrono::FixedOffset {
            let at = utc.and_utc().timestamp();
            let summer = (1_774_746_000..1_792_890_000).contains(&at) || at >= 1_806_195_600;
            chrono::FixedOffset::east_opt(if summer { Self::SUMMER } else { Self::WINTER }).unwrap()
        }
        fn offset_from_utc_date(&self, utc: &chrono::NaiveDate) -> chrono::FixedOffset {
            self.offset_from_utc_datetime(&utc.and_time(chrono::NaiveTime::MIN))
        }
        fn offset_from_local_datetime(
            &self,
            local: &chrono::NaiveDateTime,
        ) -> chrono::MappedLocalTime<chrono::FixedOffset> {
            let fits = |offset: i32| {
                let offset = chrono::FixedOffset::east_opt(offset).unwrap();
                (self.offset_from_utc_datetime(&(*local - offset)) == offset).then_some(offset)
            };
            match (fits(Self::SUMMER), fits(Self::WINTER)) {
                (Some(summer), Some(winter)) => chrono::MappedLocalTime::Ambiguous(summer, winter),
                (Some(only), None) | (None, Some(only)) => chrono::MappedLocalTime::Single(only),
                (None, None) => chrono::MappedLocalTime::None,
            }
        }
        fn offset_from_local_date(
            &self,
            local: &chrono::NaiveDate,
        ) -> chrono::MappedLocalTime<chrono::FixedOffset> {
            self.offset_from_local_datetime(&local.and_time(chrono::NaiveTime::MIN))
        }
    }

    /// `Calendar.add(MONTH, 1)` counts on the server's own calendar. Each expected value is what Java 25
    /// gave with `TZ=Europe/Berlin` (the zone above).
    #[test]
    fn a_month_is_counted_on_the_machines_calendar() {
        let month = |start: &str| {
            let next = one_month_later_in(&Berlin, parse_date(start).unwrap());
            format_date_at(next, offset_in(&Berlin, next))
        };
        // Just after midnight on January 31st, which is still the 30th in UTC: a month later is the
        // 28th of February in Berlin. A UTC calendar gives the 28th at 23:30 UTC, March 1st in Berlin.
        assert_eq!(
            month("2026-01-31 00:30:00 +0100"),
            "2026-02-28 00:30:00 +0100"
        );
        // The same wall-clock time across a change of offset.
        assert_eq!(
            month("2026-10-01 12:00:00 +0200"),
            "2026-11-01 12:00:00 +0100"
        );
        // Into the hour summer time skips: the offset before it.
        assert_eq!(
            month("2027-02-28 02:30:00 +0100"),
            "2027-03-28 03:30:00 +0200"
        );
        // Into the hour winter time repeats: its second occurrence.
        assert_eq!(
            month("2026-09-25 02:30:00 +0200"),
            "2026-10-25 02:30:00 +0100"
        );
    }

    /// A cache save cut off while the file was rewritten: the load takes the complete copy and says so.
    #[test]
    fn an_interrupted_save_is_loaded_from_its_complete_copy() {
        let dir = crate::durable::scratch_dir("usercache-cut");
        let file = dir.join("usercache.json");
        let saved = r#"[{"name":"Notch","uuid":"069a79f4-44e9-4726-a5be-fca90e38aaf5","expiresOn":"2099-01-01 00:00:00 +0000"}]"#;
        let copy = crate::durable::cut_off_write_in_place(&file, saved.as_bytes());
        let (c, warnings) = UserCache::load(&file);
        assert!(c.find_by_name("Notch").is_some());
        assert_eq!(warnings.len(), 1);
        assert!(
            warnings[0].contains(&copy.display().to_string()),
            "{warnings:?}"
        );
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn trailing_data_invalidates_a_profile_cache_and_its_recovery_copy() {
        let dir = crate::durable::scratch_dir("usercache-trailing");
        let file = dir.join("usercache.json");
        let two = r#"[{"name":"Alex","uuid":"069a79f4-44e9-4726-a5be-fca90e38aaf5","expiresOn":"2099-01-01 00:00:00 +0000"}] []"#;
        let copy = crate::durable::cut_off_write_in_place(&file, two.as_bytes());
        let (cache, warnings) = UserCache::load(&file);
        assert!(cache.find_by_name("Alex").is_none());
        assert_eq!(warnings.len(), 1);
        assert!(copy.exists());

        std::fs::write(&file, two).unwrap();
        let (cache, warnings) = UserCache::load(&file);
        assert!(cache.find_by_name("Alex").is_none());
        assert_eq!(warnings.len(), 1);
        assert!(copy.exists());
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn keeps_order_and_skips_bad_entries() {
        let (c, warnings) = cache(
            r#"[{"uuid":"069a79f4-44e9-4726-a5be-fca90e38aaf5","name":"Notch","expiresOn":"2099-01-01 00:00:00 +0000"},
                1, {"name":"NoId"}, {"uuid":"853c80ef-3c37-49fd-aa49-938b674adae6","name":"NoDate"},
                {"uuid":"853c80ef-3c37-49fd-aa49-938b674adae6","name":"BadDate","expiresOn":"soon"},
                {"uuid":"61699b2e-d327-4a01-9f1e-0ea8c3f06bc6","name":"Alex","expiresOn":"2099-01-01 00:00:00 +0000"}]"#,
        );
        assert_eq!(warnings, vec!["Failed to parse date soon".to_owned()]);
        // Written back in the machine's zone.
        let date = format_date(parse_date("2099-01-01 00:00:00 +0000").unwrap());
        assert_eq!(
            c.to_json(),
            format!(
                r#"[{{"uuid":"069a79f4-44e9-4726-a5be-fca90e38aaf5","name":"Notch","expiresOn":"{date}"}},{{"uuid":"61699b2e-d327-4a01-9f1e-0ea8c3f06bc6","name":"Alex","expiresOn":"{date}"}}]"#
            )
        );
    }

    /// `CachedUserNameToIdResolver.load` reads through the same UTF-8 reader as the lists: a byte that is
    /// not UTF-8 becomes U+FFFD and the rest of the cache stays.
    #[test]
    fn a_byte_that_is_not_utf8_is_replaced_not_a_missing_cache() {
        let dir =
            std::env::temp_dir().join(format!("horizon-usercache-latin1-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("usercache.json");
        let mut bytes = br#"[{"uuid":"069a79f4-44e9-4726-a5be-fca90e38aaf5","name":"Caf"#.to_vec();
        bytes.extend(b"\xE9\",\"expiresOn\":\"2099-01-01 00:00:00 +0000\"}]");
        std::fs::write(&file, &bytes).unwrap();
        let (c, warnings) = UserCache::load(&file);
        assert!(warnings.is_empty(), "{warnings:?}");
        assert_eq!(
            c.find_by_name("Caf\u{fffd}").map(|u| u.name),
            Some("Caf\u{fffd}".into())
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn find_by_name_only_reads() {
        let (c, _) = cache(
            r#"[{"uuid":"069a79f4-44e9-4726-a5be-fca90e38aaf5","name":"Notch","expiresOn":"2099-01-01 00:00:00 +0000"},
                {"uuid":"61699b2e-d327-4a01-9f1e-0ea8c3f06bc6","name":"Expired","expiresOn":"2000-01-01 00:00:00 +0000"}]"#,
        );
        let before = c.to_json();
        assert_eq!(
            c.find_by_name("nOtCh").map(|u| u.name),
            Some("Notch".into())
        );
        // An expired entry, an unknown name: nothing, and no offline player made up.
        assert_eq!(c.find_by_name("Expired"), None);
        assert_eq!(c.find_by_name("Nobody"), None);
        assert_eq!(c.to_json(), before);
    }

    #[test]
    fn names_resolve_through_the_cache() {
        let (mut c, _) = cache(
            r#"[{"uuid":"069a79f4-44e9-4726-a5be-fca90e38aaf5","name":"Notch","expiresOn":"2099-01-01 00:00:00 +0000"},
                {"uuid":"61699b2e-d327-4a01-9f1e-0ea8c3f06bc6","name":"Old","expiresOn":"2000-01-01 00:00:00 +0000"}]"#,
        );
        let now = days_from_civil(2026, 10, 17) * DAY;
        let never = |_: &str| -> Option<NameAndId> { panic!("looked up") };
        // A hit in any case, and it becomes the most recent.
        let notch = c.get_by_name_at("NOTCH", now, never).unwrap();
        assert_eq!(notch.name, "Notch");
        // By id: what the cache holds, expired or not (vanilla's `get(UUID)` doesn't check).
        assert_eq!(c.get_by_id(notch.id), Some(notch.clone()));
        assert_eq!(
            c.get_by_id(0x61699b2e_d327_4a01_9f1e_0ea8c3f06bc6)
                .unwrap()
                .name,
            "Old"
        );
        assert_eq!(c.get_by_id(1), None);
        // Expired: dropped and looked up again, by its lower-case name.
        let mut asked = Vec::new();
        let old = c
            .get_by_name_at("Old", now, |n| {
                asked.push(n.to_owned());
                None
            })
            .unwrap();
        assert_eq!(asked, ["old"]);
        assert_eq!(old, NameAndId::offline("old"));
        // Not a valid name: never looked up.
        let odd = c.get_by_name_at("a b", now, never).unwrap();
        assert_eq!(odd, NameAndId::offline("a b"));
        c.resolve_offline_users = false;
        assert_eq!(c.get_by_name_at("Nobody", now, |_| None), None);
        let found = NameAndId {
            id: 7,
            name: "Steve".into(),
        };
        let steve = c.get_by_name_at("steve", now, |_| Some(found.clone()));
        assert_eq!(steve, Some(found));
        let json = c.to_json();
        let names: Vec<&str> = json
            .split("\"name\":\"")
            .skip(1)
            .map(|s| s.split('"').next().unwrap())
            .collect();
        assert_eq!(names, ["Steve", "a b", "old", "Notch"]);
        let expires = format_date(one_month_later(now));
        assert!(json.contains(&format!(r#""name":"Steve","expiresOn":"{expires}"}}"#)));
    }
}
