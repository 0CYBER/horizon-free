//! World registries read once, before the owning server publishes its tables.
//! Keep the source of each winning entry alongside its data: a replacement of
//! a core entry needs its payload even for clients that know the core pack.
use super::{Entries, file_order, json_to_nbt, valid_resource_id};
use horizon_client_core::identifier::parse_identifier;
use horizon_world::{environment_timeline::Timeline, loot::PackOverlay};
use serde_json::Value;
use std::{
    collections::{HashMap, HashSet},
    path::Path,
};

pub const KINDS: &[&str] = &[
    "world_clock",
    "timeline",
    "decorated_pot_pattern",
    "block_transformer",
    "dispense_behavior",
    "sulfur_cube_archetype",
    "trial_spawner",
    "test_environment",
    "test_instance",
    "worldgen/block_state_provider",
];

pub struct Definitions {
    files: HashMap<&'static str, Vec<(String, Value, bool)>>,
    pub timelines: HashMap<String, Timeline>,
    pub timeline_tags: HashMap<String, Vec<String>>,
}

/// `ResourceManagerRegistryLoadTask.load`: only decode the top file of each id.
pub(crate) fn read(
    root: &Path,
    overlay: &PackOverlay,
    kind: &str,
) -> Result<Vec<(String, Value, bool)>, String> {
    let packed: HashSet<_> = overlay.kind(kind).map(|(id, _)| id).collect();
    let mut entries = Vec::new();
    let mut refusals = Vec::new();
    for ns in horizon_world::json_folder::namespaces(&root.join("data")) {
        let dir = root.join("data").join(&ns).join(kind);
        let folder = match horizon_world::json_folder::read(&dir) {
            Ok(folder) => folder,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
            Err(e) => return Err(format!("{}: {e}", dir.display())),
        };
        for file in &folder.files {
            let id = format!("{ns}:{}", file.name);
            if packed.contains(id.as_str()) || overlay.hides_id(kind, &id) {
                continue;
            }
            let raw = file.bytes().map_err(|why| format!("{kind} {id}: {why}"))?;
            let mut json = serde_json::from_slice::<Value>(raw)
                .map_err(|why| format!("{kind} {id}: {why}"))?;
            if !overlay.conditions.allows_id(&json, kind, &id) {
                continue;
            }
            super::validate_pack_entry(kind, &mut json)
                .map_err(|why| format!("{kind} {id}: {why}"))?;
            entries.push(((ns.clone(), file.name.to_string()), json, ns != "minecraft"));
        }
    }
    if kind == "dimension_type" {
        super::mod_dimension_types(
            horizon_world::worldgen::overrides::mod_dimensions(),
            &mut entries,
        );
    }
    super::pack_entries(kind, overlay, &mut entries, &mut refusals);
    if kind == "world_clock" {
        // A mod's level with a held time runs on a clock of its own; no client has it.
        super::mod_world_clocks(
            horizon_world::worldgen::overrides::mod_dimensions(),
            &mut entries,
        );
    }
    for ((ns, path), json, _) in &mut entries {
        let id = format!("{ns}:{path}");
        if !valid_resource_id(&id) {
            refusals.push(format!("{kind} {id}: invalid identifier"));
        }
        if let Some(obj) = json.as_object_mut() {
            obj.remove("neoforge:conditions");
        }
    }
    if !refusals.is_empty() {
        return Err(refusals.join("\n"));
    }
    file_order(&mut entries);
    Ok(entries
        .into_iter()
        .map(|((ns, path), v, packed)| (format!("{ns}:{path}"), v, packed))
        .collect())
}

/// A definition its registry refuses.
#[derive(Debug)]
pub struct Refused {
    pub kind: &'static str,
    pub id: String,
    pub why: String,
}

impl Refused {
    pub fn new(kind: &'static str, id: &str, why: impl Into<String>) -> Self {
        Self {
            kind,
            id: id.to_owned(),
            why: why.into(),
        }
    }
}

impl std::fmt::Display for Refused {
    fn fmt(&self, out: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(out, "{} {}: {}", self.kind, self.id, self.why)
    }
}

impl std::error::Error for Refused {}

impl Definitions {
    /// [`Self::load`] without the content mods' timelines that don't fit the others; `content`
    /// holds the mods' files.
    pub fn load_for_world(
        root: &Path,
        overlay: &PackOverlay,
        content: &horizon_assets::resource_source::ResourceSource,
    ) -> Result<Self, String> {
        let mut result = Self::read_all(root, overlay)?;
        while let Err(refused) = result.bind_clocks(false) {
            if !result.leave_out(&refused, root, overlay, content) {
                return Err(refused.to_string());
            }
        }
        result.bind_tags(root, overlay);
        Ok(result)
    }

    /// Takes the `refused` definition out when it is a content mod's: `content` holds the mods'
    /// files, and `overlay` was read. A file a mod replaced comes back. False when the file is the
    /// game's own or a world pack's, which refuse the load.
    pub fn leave_out(
        &mut self,
        refused: &Refused,
        root: &Path,
        overlay: &PackOverlay,
        content: &horizon_assets::resource_source::ResourceSource,
    ) -> bool {
        let Refused { kind, id, why } = refused;
        let Some((namespace, name)) = id.split_once(':') else {
            return false;
        };
        let path = format!("data/{namespace}/{kind}/{name}.json");
        let read = overlay.kind(kind).find(|(key, _)| key == id);
        let from_mod = (read.zip(content.read(&path).ok()))
            .is_some_and(|((_, versions), file)| PackOverlay::top(versions) == &*file);
        let Some(files) = self.files.get_mut(kind).filter(|_| from_mod) else {
            return false;
        };
        let Some(index) = files.iter().position(|(key, ..)| key == id) else {
            return false;
        };
        let own = std::fs::read(root.join(&path)).ok();
        match own.and_then(|bytes| serde_json::from_slice(&bytes).ok()) {
            Some(own) if files[index].1 != own => files[index].1 = own,
            _ => {
                files.remove(index);
            }
        }
        let owner = content.owner_of(&path).unwrap_or("(unknown)");
        horizon_mod_package::skipped_data::report(owner, &path, why);
        true
    }

    pub fn load(root: &Path, overlay: &PackOverlay) -> Result<Self, String> {
        let mut result = Self::read_all(root, overlay)?;
        (result.bind_clocks(false)).map_err(|refused| refused.to_string())?;
        result.bind_tags(root, overlay);
        Ok(result)
    }

    fn read_all(root: &Path, overlay: &PackOverlay) -> Result<Self, String> {
        let mut files = HashMap::new();
        let mut refusals = Vec::new();
        for &kind in KINDS {
            match read(root, overlay, kind) {
                Ok(entries) => {
                    files.insert(kind, entries);
                }
                Err(why) => refusals.push(why),
            }
        }
        if !refusals.is_empty() {
            return Err(format!(
                "invalid data pack registry definitions:\n{}",
                refusals.join("\n")
            ));
        }
        Ok(Self {
            files,
            timelines: HashMap::new(),
            timeline_tags: HashMap::new(),
        })
    }

    fn bind_clocks(&mut self, network: bool) -> Result<(), Refused> {
        let mut markers = HashSet::new();
        for (id, file, _) in &self.files["timeline"] {
            let refused = |why: String| Refused::new("timeline", id, why);
            let mut timeline = Timeline::parse(file).map_err(refused)?;
            timeline.clock =
                parse_identifier(&timeline.clock).ok_or_else(|| refused("invalid clock".into()))?;
            if !self.contains("world_clock", &timeline.clock) {
                let why = format!("unknown world_clock {}", timeline.clock);
                return Err(refused(why));
            }
            // Timeline.validateRegistry: duplicate markers conflict only on the same clock.
            for key in file["time_markers"]
                .as_object()
                .into_iter()
                .flat_map(|m| m.keys())
            {
                let name = parse_identifier(key)
                    .ok_or_else(|| refused(format!("invalid time marker {key}")))?;
                if !markers.insert((timeline.clock.clone(), name)) {
                    let why = format!("duplicate time marker {key} on {}", timeline.clock);
                    return Err(refused(why));
                }
            }
            if network {
                timeline.tracks.retain(|t| t.attribute.synced());
            }
            self.timelines.insert(id.clone(), timeline);
        }
        Ok(())
    }

    fn bind_tags(&mut self, root: &Path, overlay: &PackOverlay) {
        let namespaces = horizon_world::json_folder::namespaces(&root.join("data"));
        let definitions =
            crate::items::load_tag_definitions(root, &namespaces, "timeline", overlay);
        let timelines = &self.files["timeline"];
        let names: HashMap<&str, usize> = timelines
            .iter()
            .enumerate()
            .map(|(i, (name, ..))| (name.as_str(), i))
            .collect();
        for (name, ids) in definitions.build_resources(|id| names.get(id).copied()) {
            self.timeline_tags.insert(
                name,
                ids.into_iter().map(|i| timelines[i].0.clone()).collect(),
            );
        }
    }

    /// Entries have already passed through `fill_known_entries`. Tags refer
    /// to the network order, not to the order in a client's own resources.
    pub fn received(dynamic: &horizon_protocol::registry::Dynamic) -> crate::Result<Self> {
        let mut files = HashMap::new();
        for &kind in KINDS {
            let entries = dynamic
                .registries
                .get(&format!("minecraft:{kind}"))
                .into_iter()
                .flatten()
                .filter_map(|(id, tag)| {
                    Some((
                        id.clone(),
                        crate::scoreboard::tag_to_json(tag.as_ref()?),
                        true,
                    ))
                })
                .collect::<Vec<_>>();
            files.insert(kind, entries);
        }
        let mut result = Self {
            files,
            timelines: HashMap::new(),
            timeline_tags: HashMap::new(),
        };
        result.bind_clocks(true)?;
        for (name, ids) in dynamic.tags.get("minecraft:timeline").into_iter().flatten() {
            let mut members = Vec::with_capacity(ids.len());
            for &i in ids {
                let id = dynamic
                    .name("minecraft:timeline", i)
                    .ok_or_else(|| format!("timeline tag #{name}: unknown index {i}"))?;
                if !result.timelines.contains_key(id) {
                    return Err(format!("timeline tag #{name}: missing definition {id}").into());
                }
                members.push(id.to_owned());
            }
            result.timeline_tags.insert(name.clone(), members);
        }
        if dynamic.registries.contains_key("minecraft:timeline") {
            for index in 0..dynamic.len("minecraft:dimension_type") {
                if let Some((name, json)) = dynamic.dimension_json(index as i32) {
                    result
                        .bind_dimension(&json)
                        .map_err(|why| format!("dimension_type {name}: {why}"))?;
                }
            }
        }
        Ok(result)
    }

    /// `DimensionType.timelines`: an ordered holder set or a named set.
    pub fn bind_dimension(&self, dimension: &Value) -> Result<Vec<String>, String> {
        if let Some(clock) = dimension.get("default_clock") {
            let name = parse_identifier(clock.as_str().ok_or("invalid default_clock")?)
                .ok_or("invalid default_clock")?;
            if !self.contains("world_clock", &name) {
                return Err(format!("unknown world_clock {name}"));
            }
        }
        let Some(set) = dimension.get("timelines") else {
            return Ok(Vec::new());
        };
        if let Some(tag) = set.as_str().and_then(|v| v.strip_prefix('#')) {
            let tag = parse_identifier(tag).ok_or("invalid timeline tag")?;
            return Ok(self.timeline_tags.get(&tag).cloned().unwrap_or_default());
        }
        let mut out = Vec::new();
        for raw in set
            .as_array()
            .map_or_else(|| std::slice::from_ref(set), Vec::as_slice)
        {
            let id = raw
                .as_str()
                .and_then(parse_identifier)
                .ok_or("invalid timeline id")?;
            if !self.timelines.contains_key(&id) || out.contains(&id) {
                return Err(format!("unknown or duplicate timeline {id}"));
            }
            out.push(id);
        }
        Ok(out)
    }

    pub fn dimensions(
        root: &Path,
        overlay: &PackOverlay,
    ) -> Result<Vec<(String, Value, bool)>, String> {
        read(root, overlay, "dimension_type")
    }

    pub fn entries(&self, kind: &str) -> impl Iterator<Item = (&str, &Value)> {
        self.files[kind]
            .iter()
            .map(|(name, value, _)| (name.as_str(), value))
    }

    pub fn contains(&self, kind: &str, name: &str) -> bool {
        self.entries(kind).any(|(id, _)| id == name)
    }

    /// `Timeline.NETWORK_CODEC`: omit gameplay-only tracks, not the clock or its time markers.
    fn network_entries(&self, kind: &str) -> Entries {
        let mut out = Entries {
            names: Vec::new(),
            data: Vec::new(),
            from_pack: Vec::new(),
        };
        for (name, v, packed) in &self.files[kind] {
            out.names.push(name.clone());
            out.from_pack.push(*packed);
            let mut data = json_to_nbt(v);
            if kind == "timeline"
                && let horizon_core::nbt::Tag::Compound(map) = &mut data
                && let Some(horizon_core::nbt::Tag::Compound(tracks)) =
                    map.get_mut(&horizon_core::nbt::JavaString::from("tracks"))
            {
                tracks.retain(|key, _| {
                    horizon_world::environment_attributes::attribute(&key.to_string_lossy())
                        .is_some_and(|a| a.synced())
                });
            }
            out.data.push(data);
        }
        out
    }

    pub(super) fn synchronized(&self, kind: &str) -> Option<Entries> {
        self.files
            .contains_key(kind)
            .then(|| self.network_entries(kind))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn a_timeline_tag_needs_a_bound_entry_not_just_a_network_name() {
        let mut dynamic = horizon_protocol::registry::Dynamic::default();
        dynamic.registries.insert(
            "minecraft:timeline".into(),
            vec![("demo:lost".into(), None)],
        );
        dynamic
            .tags
            .entry("minecraft:timeline".into())
            .or_default()
            .insert("demo:day".into(), vec![0]);
        let why = Definitions::received(&dynamic).err().unwrap().to_string();
        assert!(
            why.contains("#demo:day") && why.contains("demo:lost"),
            "{why}"
        );
    }

    #[test]
    fn markers_must_be_unique_per_clock_not_per_pack() {
        let root = tempfile::tempdir().unwrap();
        let a = json!({"clock":"example:a", "time_markers":{"dawn":3}});
        let b = json!({"clock":"example:b", "time_markers":{"minecraft:dawn":2}});
        let mut files = vec![
            ("world_clock/example:a".to_owned(), vec![b"{}".to_vec()]),
            ("world_clock/example:b".to_owned(), vec![b"{}".to_vec()]),
            (
                "timeline/example:first".to_owned(),
                vec![a.to_string().into_bytes()],
            ),
            (
                "timeline/example:second".to_owned(),
                vec![a.to_string().into_bytes(), b.to_string().into_bytes()],
            ),
        ];
        let bound = Definitions::load(root.path(), &PackOverlay::new(&files)).unwrap();
        assert_eq!(bound.timelines["example:second"].clock, "example:b");
        files[3].1.pop();
        let err = Definitions::load(root.path(), &PackOverlay::new(&files))
            .err()
            .unwrap();
        assert!(
            err.contains("duplicate time marker") && err.contains("example:a"),
            "{err}"
        );
    }

    #[test]
    fn malformed_world_files_refuse_the_winner_by_name() {
        let root = tempfile::tempdir().unwrap();
        for (kind, invalid) in [
            (
                "decorated_pot_pattern",
                json!({"asset_id":"Not A Resource"}),
            ),
            ("block_transformer", json!([])),
            (
                "block_transformer",
                json!([{"block_state_provider":{"id":"stone"},"item_damage_per_use":-1}]),
            ),
            (
                "dispense_behavior",
                json!([{"type":"drop_item"},{"type":"example:drop_item"}]),
            ),
            ("dispense_behavior", json!([{"type":"transform_block"}])),
            (
                "dispense_behavior",
                json!([{"type":"shoot_projectile", "offset":[0,0,0], "scale":1,
                        "uncertainty":6, "power":129}]),
            ),
            ("world_clock", json!(123)),
            ("timeline", json!({"clock":"example:missing"})),
            (
                "timeline",
                json!({"clock":"example:a","time_markers":{"test":-1}}),
            ),
            ("timeline", json!({"clock":"example:a","tracks":[]})),
            (
                "timeline",
                json!({"clock":"example:a","period_ticks":2,"time_markers":{"test":2}}),
            ),
        ] {
            let files = vec![
                ("world_clock/example:a".to_owned(), vec![b"{}".to_vec()]),
                (
                    format!("{kind}/example:broken"),
                    vec![invalid.to_string().into_bytes()],
                ),
            ];
            let err = Definitions::load(root.path(), &PackOverlay::new(&files))
                .err()
                .unwrap();
            assert!(
                err.contains(kind) && err.contains("example:broken"),
                "{err}"
            );
        }
    }

    /// A mod's timeline that names nothing goes, and vanilla's comes back when it replaced one. A
    /// world pack's refuses the load, also over the mod's.
    #[test]
    fn a_mods_timeline_that_does_not_fit_is_left_out() {
        use horizon_assets::resource_source::{Resource, ResourceSource};
        let root = tempfile::tempdir().unwrap();
        let own = root.path().join("data/minecraft/timeline");
        std::fs::create_dir_all(&own).unwrap();
        std::fs::write(
            own.join("day.json"),
            r#"{"clock":"demo:a","period_ticks":5}"#,
        )
        .unwrap();
        let lost = r#"{"clock":"demo:missing"}"#;
        let on_a = r#"{"clock":"demo:a"}"#;
        let in_mod = [
            ("minecraft", "timeline", "day", lost),
            ("demo", "timeline", "good", on_a),
            ("demo", "timeline", "lost", lost),
            ("demo", "world_clock", "a", "{}"),
        ];
        let content = ResourceSource::indexed(
            (in_mod.iter())
                .map(|(ns, kind, name, text)| {
                    let file = Resource::bytes((*text).into()).owned_by("clock_demo".into());
                    (format!("data/{ns}/{kind}/{name}.json"), file)
                })
                .collect(),
        );
        let mut files: Vec<_> = (in_mod.iter())
            .map(|(ns, kind, name, text)| {
                (
                    format!("{kind}/{ns}:{name}"),
                    vec![text.as_bytes().to_vec()],
                )
            })
            .collect();
        let load = |files: &[(String, Vec<Vec<u8>>)]| {
            Definitions::load_for_world(root.path(), &PackOverlay::new(files), &content)
        };
        let bound = load(&files).unwrap();
        let mut ids: Vec<_> = bound.timelines.keys().map(String::as_str).collect();
        ids.sort_unstable();
        assert_eq!(ids, ["demo:good", "minecraft:day"]);
        assert_eq!(bound.timelines["minecraft:day"].period, Some(5));
        let named = horizon_mod_package::skipped_data::of("clock_demo");
        assert_eq!(named.len(), 2, "{named:?}");
        assert!(named[0].1.contains("demo:missing"), "{named:?}");

        files[2].1.push(br#"{"clock":"demo:other"}"#.to_vec());
        let error = load(&files).err().unwrap();
        assert!(
            error.contains("timeline demo:lost: unknown world_clock demo:other"),
            "{error}"
        );
    }
}
