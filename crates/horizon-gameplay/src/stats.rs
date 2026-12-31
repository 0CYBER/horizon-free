//! Player statistics (`ServerStatsCounter`): the custom counters, blocks
//! mined, items used/crafted/broken/picked up/dropped and mobs killed or
//! killed by, saved to `players/stats/<uuid>.json`.
use horizon_core::random::RandomSource;
use std::{
    borrow::Cow,
    collections::{BTreeMap, BTreeSet},
    path::{Path, PathBuf},
    sync::atomic::AtomicBool,
};

const TICK_KEYS: [&str; 5] = [
    "minecraft:play_time",
    "minecraft:total_world_time",
    "minecraft:time_since_death",
    "minecraft:sneak_time",
    "minecraft:time_since_rest",
];

#[inline]
fn tick_index(ty: &str, key: &str) -> Option<usize> {
    if ty != "minecraft:custom" {
        return None;
    }
    match key {
        "minecraft:play_time" => Some(0),
        "minecraft:total_world_time" => Some(1),
        "minecraft:time_since_death" => Some(2),
        "minecraft:sneak_time" => Some(3),
        "minecraft:time_since_rest" => Some(4),
        _ => None,
    }
}

/// `stats[type][key]`, with `type` and `key` namespaced ids.
#[derive(Default)]
pub struct Stats {
    values: BTreeMap<String, BTreeMap<String, i32>>,
    tick_counters: [i32; 5],
    tick_present: u8,
    tick_dirty: u8,
    pub loaded: bool,
    pub(crate) read_failed: bool,
    /// Ticks until the phantom spawner runs again.
    phantom_tick: i32,
    /// Statistic changes (type, key, amount; `None` = reset) for the
    /// scoreboard criteria to follow.
    pub events: Vec<(String, String, Option<i32>)>,
    /// Changed since the client was last sent them (`StatsCounter`'s dirty
    /// set), by type.
    dirty: BTreeMap<String, BTreeSet<String>>,
}

/// `minecraft:` and `name`, given to `f` from the stack when short: some
/// counters go up every tick for every player, and they are found without
/// a string made for each.
pub fn namespaced<T>(name: &str, f: impl FnOnce(&str) -> T) -> T {
    const NAMESPACE: &str = "minecraft:";
    let mut buf = [0u8; 96];
    let len = NAMESPACE.len() + name.len();
    if len > buf.len() {
        return f(&format!("{NAMESPACE}{name}"));
    }
    buf[..NAMESPACE.len()].copy_from_slice(NAMESPACE.as_bytes());
    buf[NAMESPACE.len()..len].copy_from_slice(name.as_bytes());
    // Two strings one after the other are one.
    f(std::str::from_utf8(&buf[..len]).unwrap_or_default())
}

/// The map under `key`, made when missing, found without an owned key
/// when there.
fn entry<'a, V: Default>(map: &'a mut BTreeMap<String, V>, key: &str) -> &'a mut V {
    if map.contains_key(key) {
        return map.get_mut(key).expect("checked");
    }
    map.entry(key.to_owned()).or_default()
}

impl Stats {
    /// `PhantomSpawner.tick`'s countdown: one tick down, true when the spawner runs.
    pub fn phantom_due(&mut self) -> bool {
        self.phantom_tick -= 1;
        self.phantom_tick <= 0
    }
    /// Sets the ticks until the phantom spawner runs.
    pub fn set_phantom_tick(&mut self, ticks: i32) {
        self.phantom_tick = ticks;
    }
    /// Ticks until the phantom spawner runs again, added to the countdown.
    pub fn phantom_delay(&mut self, ticks: i32) {
        self.phantom_tick += ticks;
    }
    pub fn add(&mut self, ty: &str, key: &str, n: i32) {
        self.add_recorded(ty, key, n, true);
    }
    /// [`Self::add`] with the scoreboard-criteria event queued only when `record` says so: the
    /// caller knows whether any objective could read it (none ever does when the board has none,
    /// as in [`Self::add_tick_mask`]'s `record_events`), and an unqueued event allocates two
    /// strings nobody reads.
    pub fn add_recorded(&mut self, ty: &str, key: &str, n: i32, record: bool) {
        namespaced(ty, |ty| {
            if let Some(idx) = tick_index(ty, key) {
                self.tick_present |= 1 << idx;
                self.tick_counters[idx] = self.tick_counters[idx].saturating_add(n);
                self.tick_dirty |= 1 << idx;
                if record {
                    self.events.push((ty.to_owned(), key.to_owned(), Some(n)));
                }
                return;
            }
            let v = entry(entry(&mut self.values, ty), key);
            *v = v.saturating_add(n);
            if record {
                self.events.push((ty.to_owned(), key.to_owned(), Some(n)));
            }
            self.mark_dirty(ty, key);
        });
    }
    /// Increment the inline custom tick counters in `mask` (`0..=4`) by 1 without touching
    /// maps or allocating event strings when `record_events` is false.
    pub fn add_tick_mask(&mut self, mask: u8, record_events: bool) {
        for (idx, key) in TICK_KEYS.iter().enumerate() {
            if mask & (1 << idx) != 0 {
                self.tick_present |= 1 << idx;
                self.tick_counters[idx] = self.tick_counters[idx].saturating_add(1);
                self.tick_dirty |= 1 << idx;
                if record_events {
                    self.events
                        .push(("minecraft:custom".to_owned(), (*key).to_owned(), Some(1)));
                }
            }
        }
    }
    fn mark_dirty(&mut self, ty: &str, key: &str) {
        if let Some(idx) = tick_index(ty, key) {
            self.tick_dirty |= 1 << idx;
            return;
        }
        let keys = entry(&mut self.dirty, ty);
        if !keys.contains(key) {
            keys.insert(key.to_owned());
        }
    }
    pub fn get(&self, ty: &str, key: &str) -> i32 {
        namespaced(ty, |ty| self.raw_get(ty, key).unwrap_or(0))
    }
    fn raw_get(&self, full_ty: &str, key: &str) -> Option<i32> {
        if let Some(idx) = tick_index(full_ty, key) {
            return (self.tick_present & (1 << idx) != 0).then_some(self.tick_counters[idx]);
        }
        self.values.get(full_ty).and_then(|m| m.get(key)).copied()
    }
    pub fn is_empty(&self) -> bool {
        self.tick_present == 0 && self.values.values().all(BTreeMap::is_empty)
    }
    /// Read one stat category (such as `"minecraft:mined"` or `"minecraft:custom"`),
    /// borrowing directly when no inline tick counter needs merging.
    pub fn type_map(&self, full_ty: &str) -> Cow<'_, BTreeMap<String, i32>> {
        static EMPTY: BTreeMap<String, i32> = BTreeMap::new();
        if full_ty == "minecraft:custom" && self.tick_present != 0 {
            let mut merged = self.values.get(full_ty).cloned().unwrap_or_default();
            for (idx, key) in TICK_KEYS.iter().enumerate() {
                if self.tick_present & (1 << idx) != 0 {
                    merged.insert((*key).to_owned(), self.tick_counters[idx]);
                }
            }
            return Cow::Owned(merged);
        }
        Cow::Borrowed(self.values.get(full_ty).unwrap_or(&EMPTY))
    }
    /// All stored statistics including the inline per-tick custom counters.
    pub fn merged_values(&self) -> BTreeMap<String, BTreeMap<String, i32>> {
        let mut values = self.values.clone();
        if self.tick_present != 0 {
            let custom = values.entry("minecraft:custom".to_owned()).or_default();
            for (idx, key) in TICK_KEYS.iter().enumerate() {
                if self.tick_present & (1 << idx) != 0 {
                    custom.insert((*key).to_owned(), self.tick_counters[idx]);
                }
            }
        }
        values
    }
    /// Store a counter received from a server packet or snapshot without emitting events/dirty flags.
    pub fn set_received(&mut self, ty: String, key: String, value: i32) {
        if let Some(idx) = tick_index(&ty, &key) {
            self.tick_present |= 1 << idx;
            self.tick_counters[idx] = value;
        } else {
            self.values.entry(ty).or_default().insert(key, value);
        }
    }
    /// Replace stored counters from a parsed `Stats` file while preserving load state.
    pub fn load_from(&mut self, other: Self) {
        self.read_failed |= other.read_failed;
        self.values = other.values;
        self.tick_counters = other.tick_counters;
        self.tick_present = other.tick_present;
        self.tick_dirty = 0;
        self.dirty.clear();
    }
    pub fn reset(&mut self, ty: &str, key: &str) {
        namespaced(ty, |ty| {
            if let Some(idx) = tick_index(ty, key) {
                if self.tick_present != 0 || self.values.contains_key(ty) {
                    self.tick_present |= 1 << idx;
                    self.tick_counters[idx] = 0;
                }
                self.tick_dirty |= 1 << idx;
                self.events.push((ty.to_owned(), key.to_owned(), None));
                return;
            }
            if ty == "minecraft:custom" && self.tick_present != 0 {
                self.values
                    .entry(ty.to_owned())
                    .or_default()
                    .insert(key.to_owned(), 0);
            } else if let Some(m) = self.values.get_mut(ty) {
                m.insert(key.to_owned(), 0);
            }
            self.mark_dirty(ty, key);
            self.events.push((ty.to_owned(), key.to_owned(), None));
        });
    }
    /// `ServerPlayer.die`'s `resetStat` of `TIME_SINCE_DEATH` and `TIME_SINCE_REST`.
    pub fn reset_death_timers(&mut self) {
        self.reset("custom", "minecraft:time_since_death");
        self.reset("custom", "minecraft:time_since_rest");
    }
    pub fn custom(&mut self, key: &str, n: i32) {
        namespaced(key, |key| self.add("custom", key, n));
    }
    /// `StatsCounter.setValue` for every statistic: `next` in place of the counters, those
    /// it lacks back to 0. Each changed one is reset then raised to its value for the
    /// scoreboard criteria to follow, and is dirty for the client's next request.
    pub fn replace(&mut self, next: Self) {
        let mut keys: BTreeSet<(String, String)> = self
            .values
            .iter()
            .chain(&next.values)
            .flat_map(|(ty, m)| m.keys().map(move |key| (ty.clone(), key.clone())))
            .collect();
        for (idx, key) in TICK_KEYS.iter().enumerate() {
            let bit = 1 << idx;
            if (self.tick_present | next.tick_present) & bit != 0 {
                keys.insert(("minecraft:custom".to_owned(), (*key).to_owned()));
            }
        }
        for (ty, key) in keys {
            let new = next.raw_get(&ty, &key).unwrap_or(0);
            if self.raw_get(&ty, &key).unwrap_or(0) == new {
                continue;
            }
            self.events.push((ty.clone(), key.clone(), None));
            if new != 0 {
                self.events.push((ty.clone(), key.clone(), Some(new)));
            }
            self.mark_dirty(&ty, &key);
        }
        self.values = next.values;
        self.tick_counters = next.tick_counters;
        self.tick_present = next.tick_present;
    }
    /// `ServerStatsCounter.markAllDirty`: everything goes out on the next request.
    pub fn mark_all_dirty(&mut self) {
        self.dirty = self
            .values
            .iter()
            .map(|(ty, m)| (ty.clone(), m.keys().cloned().collect()))
            .collect();
        self.tick_dirty = self.tick_present;
    }
    /// `ServerStatsCounter.sendStats`' entries: the dirty statistics and
    /// their values, the set cleared.
    pub fn take_dirty(&mut self) -> Vec<(String, String, i32)> {
        let mut dirty = std::mem::take(&mut self.dirty);
        let tick_dirty = std::mem::take(&mut self.tick_dirty);
        if tick_dirty != 0 {
            let custom = entry(&mut dirty, "minecraft:custom");
            for (idx, key) in TICK_KEYS.iter().enumerate() {
                if tick_dirty & (1 << idx) != 0 && !custom.contains(*key) {
                    custom.insert((*key).to_owned());
                }
            }
        }
        dirty
            .into_iter()
            .flat_map(|(ty, keys)| keys.into_iter().map(move |key| (ty.clone(), key)))
            .map(|(ty, key)| {
                let v = self.raw_get(&ty, &key);
                (ty, key, v.unwrap_or(0))
            })
            .collect()
    }
    /// `ServerStatsCounter.parseLocal`: the counters of a stats file, upgraded as it is read
    /// ([`read_stats_json`]).
    pub fn read(path: &Path) -> Self {
        match load_player_json(path, horizon_world::datafix::files::upgrade_stats_json) {
            Ok(Some(json)) => Self::from_json(&json),
            result => Self {
                loaded: true,
                read_failed: result.is_err(),
                ..Self::default()
            },
        }
    }
    /// The counters of a stats file's JSON, or of a hand-over's record (`player-import`).
    pub fn from_json(json: &serde_json::Value) -> Self {
        let mut stats = Self {
            loaded: true,
            ..Self::default()
        };
        if let Some(all) = json.get("stats").and_then(|s| s.as_object()) {
            for (ty, entries) in all {
                let Some(entries) = entries.as_object() else {
                    continue;
                };
                for (key, v) in entries {
                    if let Some(n) = v.as_i64() {
                        stats.set_received(ty.clone(), key.clone(), n as i32);
                    }
                }
            }
        }
        stats
    }
    /// `ServerStatsCounter.toJson`: what `write` puts in the file, and what a
    /// hand-over's record carries (`player-export`).
    pub fn to_json(&self) -> serde_json::Value {
        const CUSTOM_TY: &str = "minecraft:custom";
        let mut stats = serde_json::Map::new();
        let insert_custom = |stats: &mut serde_json::Map<String, serde_json::Value>,
                             existing: Option<&BTreeMap<String, i32>>| {
            let mut entries = serde_json::Map::new();
            if let Some(m) = existing {
                for (k, v) in m {
                    entries.insert(k.clone(), (*v).into());
                }
            }
            for (idx, key) in TICK_KEYS.iter().enumerate() {
                if self.tick_present & (1 << idx) != 0 {
                    entries.insert((*key).to_owned(), self.tick_counters[idx].into());
                }
            }
            if !entries.is_empty() {
                stats.insert(CUSTOM_TY.to_owned(), serde_json::Value::Object(entries));
            }
        };
        let mut custom_written = false;
        for (ty, m) in &self.values {
            if self.tick_present != 0 && !custom_written && ty.as_str() >= CUSTOM_TY {
                custom_written = true;
                if ty == CUSTOM_TY {
                    insert_custom(&mut stats, Some(m));
                    continue;
                }
                insert_custom(&mut stats, None);
            }
            if !m.is_empty() {
                let entries: serde_json::Map<String, serde_json::Value> =
                    m.iter().map(|(k, v)| (k.clone(), (*v).into())).collect();
                stats.insert(ty.clone(), serde_json::Value::Object(entries));
            }
        }
        if self.tick_present != 0 && !custom_written {
            insert_custom(&mut stats, None);
        }
        serde_json::json!({
            "stats": stats,
            "DataVersion": horizon_world::WORLD_DATA_VERSION,
        })
    }
    /// `ServerStatsCounter.save`: written whole (`save::write_durable`), so a crash or a full disk
    /// leaves the old file; a failure is logged.
    pub fn write(&self, path: &Path) {
        self.write_fenced(path, None, true);
    }
    /// [`Self::write`], unless the game that writes is `abandoned` by the time the file would be replaced.
    /// Only routine autosaves may leave statistics in the OS write cache.
    pub fn write_fenced(&self, path: &Path, abandoned: Option<&AtomicBool>, full: bool) {
        if !self.read_failed
            && let Err(e) = write_player_json_io(path, &self.to_json(), abandoned, full)
        {
            log::warn!("{} is not saved: {e}", path.display());
        }
    }
    /// [`Self::write`], reporting why it failed. The old file is left as it was then.
    pub fn try_write(&self, path: &Path) -> std::io::Result<()> {
        if self.read_failed {
            return Err(std::io::Error::other(
                "statistics could not be loaded this session",
            ));
        }
        write_player_json_io(path, &self.to_json(), None, true)
    }
    /// The counters of a snapshot a mod hands over (`player_set_statistics`), read strictly: a JSON
    /// object with a `stats` object of type objects of whole numbers that fit an `i32`. Anything else is
    /// None, so a half-valid snapshot never replaces live counters; `{"stats":{}}` is the explicit reset.
    pub fn from_snapshot(json: &serde_json::Value) -> Option<Self> {
        let all = json.get("stats")?.as_object()?;
        let mut stats = Self {
            loaded: true,
            ..Self::default()
        };
        for (ty, entries) in all {
            for (key, v) in entries.as_object()? {
                stats.set_received(ty.clone(), key.clone(), i32::try_from(v.as_i64()?).ok()?);
            }
        }
        Some(stats)
    }
}
/// A player's advancements or statistics file written whole (`save::write_durable`): a crash
/// during the write leaves the old file, and a failure names the file.
pub fn write_player_json(path: &Path, json: &serde_json::Value) -> Result<(), String> {
    write_player_json_io(path, json, None, true)
        .map_err(|e| format!("{} is not saved: {e}", path.display()))
}
fn write_player_json_io(
    path: &Path,
    json: &serde_json::Value,
    abandoned: Option<&AtomicBool>,
    durable: bool,
) -> std::io::Result<()> {
    let bytes = serde_json::to_vec_pretty(json).map_err(std::io::Error::other)?;
    let write = if durable {
        horizon_client::save::write_durable_fenced
    } else {
        horizon_client::save::write_buffered_fenced
    };
    write(path, &bytes, abandoned).map(|_| ())
}
/// Read-only lookups (including offline queries) never move a player's files.
pub fn read_stats_json(path: &Path) -> Option<serde_json::Value> {
    parse_player_json(
        &std::fs::read(path).ok()?,
        horizon_world::datafix::files::upgrade_stats_json,
    )
}

pub fn read_advancements_json(path: &Path) -> Option<serde_json::Value> {
    parse_player_json(
        &std::fs::read(path).ok()?,
        horizon_world::datafix::files::upgrade_advancements_json,
    )
}

fn parse_player_json(
    bytes: &[u8],
    upgrade: fn(&str) -> Option<String>,
) -> Option<serde_json::Value> {
    let text = std::str::from_utf8(bytes).ok()?;
    let json: serde_json::Value = serde_json::from_str(text).ok()?;
    if !json.is_object() {
        return None;
    }
    Some(
        upgrade(text)
            .and_then(|fixed| serde_json::from_str(&fixed).ok())
            .unwrap_or(json),
    )
}

/// Load for play. Only a missing or safely preserved file can start fresh.
pub fn load_advancements_json(path: &Path) -> std::io::Result<Option<serde_json::Value>> {
    load_player_json(
        path,
        horizon_world::datafix::files::upgrade_advancements_json,
    )
}

fn load_player_json(
    path: &Path,
    upgrade: fn(&str) -> Option<String>,
) -> std::io::Result<Option<serde_json::Value>> {
    let load = || {
        match std::fs::symlink_metadata(path) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(e),
            Ok(m) if !m.is_file() => return Err(std::io::Error::other("not a regular file")),
            Ok(_) => {}
        }
        if let Some(json) = parse_player_json(&std::fs::read(path)?, upgrade) {
            return Ok(Some(json));
        }
        let backup = horizon_client::save::set_aside_player_json(path)?;
        log::warn!(
            "Moved damaged player data {} to {}",
            path.display(),
            backup.display()
        );
        Ok(None)
    };
    load().inspect_err(|e| {
        log::warn!(
            "Cannot load or preserve {}: {e}. This file will not be saved this session.",
            path.display()
        )
    })
}
/// `players/<dir>/<uuid>.json` of a world (advancements, stats).
pub fn player_json(world: &Path, dir: &str, uuid: [i32; 4]) -> PathBuf {
    let hex: String = uuid.iter().map(|v| format!("{:08x}", *v as u32)).collect();
    let text = format!(
        "{}-{}-{}-{}-{}",
        &hex[0..8],
        &hex[8..12],
        &hex[12..16],
        &hex[16..20],
        &hex[20..32]
    );
    world.join("players").join(dir).join(format!("{text}.json"))
}
/// `FileUtil.isValidPathSegment`: not `.` or `..`, and only the characters
/// `[-._a-z0-9]`. A player name with a capital letter in it is refused like any
/// other segment vanilla would not write to disk.
fn valid_path_segment(segment: &str) -> bool {
    segment != "."
        && segment != ".."
        && segment.bytes().all(|b| {
            b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'-' | b'.' | b'_')
        })
}

/// `PlayerList.locateStatsFile`: the player's stats file, with the one an older
/// version named after the player (`stats/<name>.json`) moved to the uuid file the
/// first time it is asked for. A uuid file that is already there wins, and a move
/// that fails leaves the old one in place.
pub fn locate_player_json(world: &Path, dir: &str, uuid: [i32; 4], name: &str) -> PathBuf {
    let uuid_file = player_json(world, dir, uuid);
    if uuid_file.exists() {
        return uuid_file;
    }
    let file = format!("{name}.json");
    if !valid_path_segment(&file) {
        return uuid_file;
    }
    let named = uuid_file.with_file_name(&file);
    if !named.is_file() {
        return uuid_file;
    }
    match std::fs::rename(&named, &uuid_file) {
        Ok(()) => uuid_file,
        Err(e) => {
            log::warn!(
                "Horizon: failed to move the {} file {} to {}: {e}",
                dir,
                named.display(),
                uuid_file.display()
            );
            named
        }
    }
}

/// `1 + random.nextInt(difficulty.getId() + 1)` of `PhantomSpawner.tick`: Peaceful still draws.
pub fn phantom_group_size(random: &mut impl RandomSource, difficulty_id: i32) -> i32 {
    1 + random.next_int_bound(difficulty_id + 1).unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// #20903 `ServerStatsCounter.parse` and `PlayerAdvancements.load`: a player's statistics and
    /// advancements files saved by an older version, in a world whose level.dat is current, are
    /// upgraded as they are read: 1.16.5's `play_one_minute` is 1.17's `play_time` (V2710), and
    /// 1.21.4's `nether/use_lodestone` is 1.21.5's `adventure/use_lodestone` (V4311).
    #[test]
    fn older_statistics_and_advancements_files_are_upgraded_as_they_are_read() {
        let dir = std::env::temp_dir().join(format!(
            "horizon-old-player-json-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let stats = dir.join("stats.json");
        std::fs::write(
            &stats,
            r#"{"DataVersion":2586,"stats":{"minecraft:custom":{"minecraft:play_one_minute":40}}}"#,
        )
        .unwrap();
        let read = Stats::read(&stats);
        assert_eq!(read.get("custom", "minecraft:play_time"), 40);
        let advancements = dir.join("advancements.json");
        std::fs::write(
            &advancements,
            r#"{"minecraft:nether/use_lodestone":{"criteria":{"use_lodestone":"2024-01-01 00:00:00 +0000"},"done":true},"DataVersion":4300}"#,
        )
        .unwrap();
        let json = read_advancements_json(&advancements).unwrap();
        assert!(
            json.get("minecraft:adventure/use_lodestone").is_some(),
            "{json}"
        );
        assert!(
            json.get("minecraft:nether/use_lodestone").is_none(),
            "{json}"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// `PlayerList.locateStatsFile`: a stats file an older version named after the player is moved
    /// to the uuid file the first time it is asked for; a uuid file that is already there wins, and
    /// a name vanilla would not write as a path segment is not looked for at all.
    #[test]
    fn an_old_stats_file_named_after_the_player_moves_to_its_uuid() {
        let world = std::env::temp_dir().join(format!(
            "horizon-stats-file-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        let stats = world.join("players").join("stats");
        std::fs::create_dir_all(&stats).unwrap();
        let uuid = [1, 2, 3, 4];
        let located = player_json(&world, "stats", uuid);
        // Nothing to move: the uuid name is the answer, and looking writes nothing.
        assert_eq!(locate_player_json(&world, "stats", uuid, "notch"), located);
        assert!(!located.exists(), "looking for the file writes none");
        // The old name-based file is moved onto the uuid name, and not left behind.
        let old = stats.join("notch.json");
        std::fs::write(&old, "{}").unwrap();
        assert_eq!(locate_player_json(&world, "stats", uuid, "notch"), located);
        assert!(located.is_file(), "the old file landed on the uuid name");
        assert!(!old.exists(), "and is not left behind");
        // A uuid file that exists is the answer, whether or not an old one does.
        std::fs::write(&old, "{}").unwrap();
        assert_eq!(locate_player_json(&world, "stats", uuid, "notch"), located);
        assert!(old.is_file(), "the old file is left alone");
        // FileUtil.isValidPathSegment on the file name: capitals and separators are not a segment,
        // while a lowercase name with dashes, dots or digits is.
        for name in ["Notch", "no/tch", "no tch"] {
            assert!(
                !valid_path_segment(&format!("{name}.json")),
                "{name:?} is not a path segment"
            );
        }
        for name in ["notch", "a-b_c.1", "jeb_"] {
            assert!(
                valid_path_segment(&format!("{name}.json")),
                "{name:?} is a path segment"
            );
        }
        let _ = std::fs::remove_dir_all(&world);
    }

    #[test]
    fn autosaved_statistics_replace_the_file_whole_and_respect_abandonment() {
        let world =
            std::env::temp_dir().join(format!("horizon-stats-autosave-{}", std::process::id()));
        let path = player_json(&world, "stats", [1, 2, 3, 4]);
        let mut stats = Stats::default();
        stats.custom("jump", 4);
        stats.write_fenced(&path, None, false);
        let old = std::fs::read(&path).unwrap();
        stats.custom("jump", 3);
        stats.write_fenced(&path, Some(&AtomicBool::new(true)), false);
        assert_eq!(std::fs::read(&path).unwrap(), old);

        let previous = world.join("previous");
        std::fs::hard_link(&path, &previous).unwrap();
        stats.write_fenced(&path, None, false);
        assert_eq!(std::fs::read(previous).unwrap(), old);
        assert_eq!(Stats::read(&path).get("custom", "minecraft:jump"), 7);
        let saved = std::fs::read(&path).unwrap();
        stats.try_write(&path).unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), saved);
        std::fs::remove_dir_all(world).unwrap();
    }

    #[test]
    fn statistics_stay_unsaved_after_a_transient_read_failure() {
        let world = std::env::temp_dir().join(format!("horizon-stats-io-{}", std::process::id()));
        let path = player_json(&world, "stats", [1, 2, 3, 4]);
        std::fs::create_dir_all(&path).unwrap();
        assert!(load_advancements_json(&path).is_err());
        let guest = Stats::read(&path);
        std::fs::remove_dir(&path).unwrap();
        let original = br#"{"stats":{"minecraft:custom":{"minecraft:jump":42}}}"#;
        std::fs::write(&path, original).unwrap();
        guest.write_fenced(&path, None, true);
        guest.write_fenced(&path, None, false);
        let mut local = Stats::default();
        local.load_from(guest);
        local.write(&path);
        assert!(local.try_write(&path).is_err());
        assert_eq!(std::fs::read(&path).unwrap(), original);
        Stats::read(&path).try_write(&path).unwrap();
        std::fs::remove_dir_all(world).unwrap();
    }

    #[test]
    fn damaged_records_are_set_aside_once_and_new_progress_saves() {
        let world =
            std::env::temp_dir().join(format!("horizon-json-recovery-{}", std::process::id()));
        for (dir, damaged) in [("stats", &br#"{"stats":"#[..]), ("advancements", &b""[..])] {
            let path = player_json(&world, dir, [1, 2, 3, 4]);
            let folder = path.parent().unwrap();
            std::fs::create_dir_all(folder).unwrap();
            std::fs::write(&path, damaged).unwrap();
            if dir == "stats" {
                let mut stats = Stats::read(&path);
                assert!(!path.exists());
                stats.set_received("minecraft:custom".into(), "minecraft:jump".into(), 7);
                stats.try_write(&path).unwrap();
                assert_eq!(
                    read_stats_json(&path).unwrap()["stats"]["minecraft:custom"]["minecraft:jump"],
                    7
                );
            } else {
                assert!(load_advancements_json(&path).unwrap().is_none());
                assert!(!path.exists());
                let json = serde_json::json!({"minecraft:story/root":{"done":true},"DataVersion":horizon_world::WORLD_DATA_VERSION});
                write_player_json(&path, &json).unwrap();
                assert_eq!(load_advancements_json(&path).unwrap(), Some(json));
            }
            let copies: Vec<_> = std::fs::read_dir(folder)
                .unwrap()
                .map(|e| e.unwrap().path())
                .filter(|p| {
                    p.file_name()
                        .unwrap()
                        .to_string_lossy()
                        .contains("_corrupted_")
                })
                .collect();
            assert_eq!(copies.len(), 1);
            assert_eq!(std::fs::read(&copies[0]).unwrap(), damaged);
        }
        std::fs::remove_dir_all(world).unwrap();
    }

    /// An advancements file is replaced whole: when the new one cannot be written, the old one is
    /// still there as it was, and the failure names the file.
    #[test]
    fn a_failed_player_file_write_keeps_the_old_file_and_is_reported() {
        let world = std::env::temp_dir().join(format!(
            "horizon-player-json-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        let _ = std::fs::remove_dir_all(&world);
        let path = player_json(&world, "advancements", [1, 2, 3, 4]);
        let good = serde_json::json!({"minecraft:story/root": {"done": true}});
        write_player_json(&path, &good).unwrap();
        let before = std::fs::read_to_string(&path).unwrap();
        // A folder where the new file goes: it cannot be created.
        let file = path.file_name().unwrap().to_str().unwrap();
        std::fs::create_dir(path.with_file_name(format!("{file}_new"))).unwrap();
        let error = write_player_json(&path, &serde_json::json!({})).unwrap_err();
        assert!(error.contains(file), "{error}");
        assert_eq!(std::fs::read_to_string(&path).unwrap(), before);
        let _ = std::fs::remove_dir_all(&world);
    }

    /// ServerPlayer.die zeroes the two timers (and only them) and sends the new zero.
    #[test]
    fn death_resets_the_timers_since_death_and_rest() {
        let mut s = Stats::default();
        s.custom("time_since_death", 700);
        s.custom("time_since_rest", 900);
        s.custom("deaths", 2);
        s.events.clear();
        s.reset_death_timers();
        assert_eq!(s.get("custom", "minecraft:time_since_death"), 0);
        assert_eq!(s.get("custom", "minecraft:time_since_rest"), 0);
        assert_eq!(s.get("custom", "minecraft:deaths"), 2);
        assert_eq!(s.events.len(), 2);
    }

    #[test]
    fn phantom_group_size_follows_difficulty() {
        // Expected from java.util.Random(12345): 1 + nextInt(id + 1), six draws each.
        let expected: [(i32, [i32; 6]); 4] = [
            (0, [1, 1, 1, 1, 1, 1]),
            (1, [1, 2, 2, 2, 2, 1]),
            (2, [2, 2, 1, 1, 2, 2]),
            (3, [2, 3, 4, 4, 4, 1]),
        ];
        for (id, sizes) in expected {
            let mut r = horizon_core::random::LegacyRandom::new(12345);
            let got: Vec<i32> = (0..6).map(|_| phantom_group_size(&mut r, id)).collect();
            assert_eq!(got, sizes, "difficulty {id}");
        }
    }

    #[test]
    fn counters_events_and_dirty_entries() {
        let mut s = Stats::default();
        s.custom("play_time", 1);
        s.custom("play_time", 1);
        s.add("mined", "minecraft:stone", 2);
        s.custom(&"x".repeat(100), 3);
        assert_eq!(s.get("custom", "minecraft:play_time"), 2);
        assert_eq!(s.get("mined", "minecraft:stone"), 2);
        assert_eq!(
            s.get("custom", &format!("minecraft:{}", "x".repeat(100))),
            3
        );
        assert_eq!(s.events.len(), 4);
        assert_eq!(
            s.events[1],
            (
                "minecraft:custom".into(),
                "minecraft:play_time".into(),
                Some(1)
            )
        );
        let long = format!("minecraft:{}", "x".repeat(100));
        let sent = |v: &[(&str, &str, i32)]| -> Vec<(String, String, i32)> {
            v.iter()
                .map(|&(t, k, n)| (t.to_owned(), k.to_owned(), n))
                .collect()
        };
        assert_eq!(
            s.take_dirty(),
            sent(&[
                ("minecraft:custom", "minecraft:play_time", 2),
                ("minecraft:custom", &long, 3),
                ("minecraft:mined", "minecraft:stone", 2),
            ])
        );
        assert!(s.take_dirty().is_empty());
        s.reset("mined", "minecraft:stone");
        assert_eq!(
            s.take_dirty(),
            sent(&[("minecraft:mined", "minecraft:stone", 0)])
        );
        s.mark_all_dirty();
        assert_eq!(s.take_dirty().len(), 3);
    }

    /// A snapshot is read whole or not at all; the file the mod's counters are saved to is replaced
    /// atomically and a failed save leaves the old one.
    #[test]
    fn a_snapshot_is_validated_whole_and_a_save_is_atomic() {
        let ok = serde_json::json!({"stats": {"minecraft:mined": {"minecraft:stone": 3}}});
        let read = Stats::from_snapshot(&ok).unwrap();
        assert_eq!(read.get("mined", "minecraft:stone"), 3);
        assert!(
            Stats::from_snapshot(&serde_json::json!({"stats": {}}))
                .unwrap()
                .is_empty()
        );
        for bad in [
            serde_json::json!({}),
            serde_json::json!({"DataVersion": 1}),
            serde_json::json!({"stats": []}),
            serde_json::json!({"stats": {"minecraft:mined": 5}}),
            serde_json::json!({"stats": {"minecraft:mined": {"minecraft:stone": "3"}}}),
            serde_json::json!({"stats": {"minecraft:mined": {"minecraft:stone": 2_147_483_648_i64}}}),
            serde_json::json!({"stats": {"minecraft:mined": {"minecraft:stone": 1.5}}}),
        ] {
            assert!(Stats::from_snapshot(&bad).is_none(), "{bad}");
        }
        let dir = std::env::temp_dir().join(format!("stats-atomic-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let path = dir.join("p.json");
        read.try_write(&path).unwrap();
        assert!(!dir.join("p.json_new").exists());
        let before = std::fs::read_to_string(&path).unwrap();
        // the temporary file cannot be made (its name is a directory): the old file stays whole
        std::fs::create_dir(dir.join("p.json_new")).unwrap();
        let error = Stats::default().try_write(&path).unwrap_err();
        // The operating system's own error, not one rebuilt from its text.
        assert_ne!(error.kind(), std::io::ErrorKind::Other, "{error}");
        assert!(error.raw_os_error().is_some(), "{error}");
        assert_eq!(std::fs::read_to_string(&path).unwrap(), before);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn tick_counters_preserve_order_snapshots_json_and_merged_values() {
        let mut s = Stats::default();
        s.add_tick_mask(0b11111, true);
        assert_eq!(
            s.events,
            vec![
                (
                    "minecraft:custom".into(),
                    "minecraft:play_time".into(),
                    Some(1)
                ),
                (
                    "minecraft:custom".into(),
                    "minecraft:total_world_time".into(),
                    Some(1)
                ),
                (
                    "minecraft:custom".into(),
                    "minecraft:time_since_death".into(),
                    Some(1)
                ),
                (
                    "minecraft:custom".into(),
                    "minecraft:sneak_time".into(),
                    Some(1)
                ),
                (
                    "minecraft:custom".into(),
                    "minecraft:time_since_rest".into(),
                    Some(1)
                ),
            ]
        );
        s.events.clear();
        assert_eq!(s.get("custom", "minecraft:play_time"), 1);
        assert_eq!(
            s.merged_values()["minecraft:custom"]["minecraft:play_time"],
            1
        );
        assert_eq!(
            s.to_json()["stats"]["minecraft:custom"]["minecraft:play_time"],
            1
        );

        // Unchanged play_time must emit zero events on replace; changed play_time updates inline store.
        let snap = Stats::from_snapshot(&serde_json::json!({
            "stats": {"minecraft:custom": {"minecraft:play_time": 1, "minecraft:sneak_time": 50}}
        }))
        .unwrap();
        assert_eq!(snap.get("custom", "minecraft:sneak_time"), 50);
        s.replace(snap);
        assert!(
            !s.events.iter().any(|(_, k, _)| k == "minecraft:play_time"),
            "unchanged play_time emitted events: {:?}",
            s.events
        );
        assert_eq!(s.get("custom", "minecraft:play_time"), 1);
        assert_eq!(s.get("custom", "minecraft:sneak_time"), 50);
        assert_eq!(s.get("custom", "minecraft:total_world_time"), 0);
        assert_eq!(
            s.to_json()["stats"]["minecraft:custom"]["minecraft:sneak_time"],
            50
        );

        // Explicit reset clears inline counters too.
        let reset = Stats::from_snapshot(&serde_json::json!({"stats": {}})).unwrap();
        s.replace(reset);
        assert!(s.is_empty());
        assert_eq!(s.get("custom", "minecraft:play_time"), 0);
        assert_eq!(s.to_json()["stats"], serde_json::json!({}));
    }

    #[test]
    fn reset_custom_non_tick_key_creates_category_when_inline_counters_present() {
        // With no inline counters and no custom map, reset leaves minecraft:custom absent.
        let mut empty = Stats::default();
        empty.reset("custom", "minecraft:jump");
        assert!(empty.to_json()["stats"].get("minecraft:custom").is_none());

        // With an inline tick counter present, resetting a non-tick custom key stores 0
        // in minecraft:custom just like pre-PR map storage did.
        let mut s = Stats::default();
        s.add_tick_mask(0b00001, true); // play_time
        s.reset("custom", "minecraft:jump");
        assert_eq!(
            s.to_json()["stats"]["minecraft:custom"]["minecraft:jump"],
            0
        );
        assert_eq!(
            s.to_json()["stats"]["minecraft:custom"]["minecraft:play_time"],
            1
        );
    }
}
