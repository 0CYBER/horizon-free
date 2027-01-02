//! Immutable feature resource snapshots. Requested roots resolve named feature
//! and placed-feature holders and tags into bounded executable inline trees.
//! This is not a complete datapack registry loader or live-reload implementation.
use super::{
    DecodeError, Object,
    block_feature::FeatureBlockBindings,
    density::identifier,
    feature_graph::{FeatureDefinition, PlacedFeatureDefinition},
    required,
    tags::TagDefinitions,
};
use serde_json::value::RawValue;
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Mutex;

pub struct FeatureCatalog {
    features: BTreeMap<String, Box<RawValue>>,
    placed: BTreeMap<String, Box<RawValue>>,
    tags: BTreeMap<String, Vec<String>>,
    empty_tags: BTreeSet<String>,
    /// Expanded JSON per named reference, with the expansion work it stands
    /// for (node visits and height below the reference). Expansion depends
    /// only on this immutable catalog, never on block bindings, so a hit
    /// replays the same text and charges the same budget a fresh expansion
    /// would. Errors are not cached.
    expanded: Mutex<ExpandedCache>,
}
/// Bounds on the expansion cache: total retained expanded text, entry count,
/// and the largest single expansion worth retaining. Vanilla's named working
/// set is a few MiB; past the caps the cache clears wholesale (misses simply
/// re-expand, so semantics are unaffected) instead of retaining a data
/// pack's expanded trees for the catalog's lifetime.
const MAX_EXPANDED_BYTES: usize = 32 * 1024 * 1024;
const MAX_EXPANDED_ENTRIES: usize = 16384;
const MAX_EXPANDED_ENTRY_BYTES: usize = 1024 * 1024;
struct ExpandedCache {
    entries: BTreeMap<(bool, String), (String, usize, usize)>,
    bytes: usize,
}
impl ExpandedCache {
    fn insert(&mut self, key: (bool, String), entry: (String, usize, usize)) {
        if entry.0.len() > MAX_EXPANDED_ENTRY_BYTES {
            return;
        }
        if let Some(old) = self.entries.remove(&key) {
            self.bytes -= old.0.len();
        }
        if self.bytes + entry.0.len() > MAX_EXPANDED_BYTES
            || self.entries.len() >= MAX_EXPANDED_ENTRIES
        {
            self.entries.clear();
            self.bytes = 0;
        }
        self.bytes += entry.0.len();
        self.entries.insert(key, entry);
    }
}
struct Expansion {
    remaining: usize,
    active: Vec<(bool, String)>,
    deepest: usize,
}
impl Expansion {
    fn visit(&mut self, depth: usize) -> Result<(), DecodeError> {
        if depth > 128 || self.remaining == 0 {
            return Err(DecodeError::Field("feature resource expansion limit"));
        }
        self.remaining -= 1;
        if depth > self.deepest {
            self.deepest = depth;
        }
        Ok(())
    }
    fn charge(&mut self, depth: usize, visits: usize, height: usize) -> Result<(), DecodeError> {
        if depth + height > 128 || self.remaining < visits {
            return Err(DecodeError::Field("feature resource expansion limit"));
        }
        self.remaining -= visits;
        self.deepest = self.deepest.max(depth + height);
        Ok(())
    }
}
fn resources(
    source: &BTreeMap<String, String>,
) -> Result<BTreeMap<String, Box<RawValue>>, DecodeError> {
    if source.len() > 8192 {
        return Err(DecodeError::Field("feature resource count"));
    }
    let mut result = BTreeMap::new();
    for (name, json) in source {
        if result
            .insert(identifier(name)?, serde_json::from_str(json)?)
            .is_some()
        {
            return Err(DecodeError::Field("duplicate feature resource"));
        }
    }
    Ok(result)
}
fn raw(json: String) -> Result<Box<RawValue>, DecodeError> {
    Ok(RawValue::from_string(json)?)
}
fn entries(value: &RawValue) -> Result<Vec<Box<RawValue>>, DecodeError> {
    let values: Vec<Box<RawValue>> = serde_json::from_str(value.get())?;
    if values.len() > 8192 {
        return Err(DecodeError::Field("feature resource list"));
    }
    Ok(values)
}
impl FeatureCatalog {
    /// Stores source JSON without validating unused feature algorithms. Resolving
    /// a root validates its entire reachable tree, including unselected children.
    pub fn from_resources(
        features: &BTreeMap<String, String>,
        placed: &BTreeMap<String, String>,
        tags: &TagDefinitions,
    ) -> Result<Self, DecodeError> {
        let features = resources(features)?;
        let placed = resources(placed)?;
        let built = tags
            .build(|name, _| placed.contains_key(name).then(|| name.to_owned()))
            .map_err(|e| DecodeError::Registry(e.to_string()))?;
        Ok(Self {
            features,
            placed,
            empty_tags: built
                .tags
                .iter()
                .filter_map(|(name, values)| values.is_empty().then_some(name.clone()))
                .collect(),
            tags: built.tags,
            expanded: Mutex::new(ExpandedCache {
                entries: BTreeMap::new(),
                bytes: 0,
            }),
        })
    }
    pub(super) fn feature_names(&self) -> impl Iterator<Item = &str> {
        self.features.keys().map(String::as_str)
    }
    pub(super) fn placed_names(&self) -> impl Iterator<Item = &str> {
        self.placed.keys().map(String::as_str)
    }
    pub(super) fn placed_in_tag(&self, name: &str, tag: &str) -> bool {
        self.tags
            .get(tag)
            .is_some_and(|members| members.iter().any(|member| member == name))
    }
    pub(super) fn placed_tag_members(&self, tag: &str) -> Option<&[String]> {
        self.tags.get(tag).map(Vec::as_slice)
    }
    pub fn feature(&self, json: &str) -> Result<FeatureDefinition, DecodeError> {
        self.feature_with_optional_blocks(json, None)
    }
    pub fn feature_with_blocks(
        &self,
        json: &str,
        blocks: &FeatureBlockBindings,
    ) -> Result<FeatureDefinition, DecodeError> {
        self.feature_with_optional_blocks(json, Some(blocks))
    }
    fn feature_with_optional_blocks(
        &self,
        json: &str,
        blocks: Option<&FeatureBlockBindings>,
    ) -> Result<FeatureDefinition, DecodeError> {
        let value: Box<RawValue> = serde_json::from_str(json)?;
        let expanded = self.expand_feature(
            &value,
            0,
            &mut Expansion {
                remaining: 65536,
                active: vec![],
                deepest: 0,
            },
        )?;
        FeatureDefinition::from_catalog_json(&expanded, &self.empty_tags, blocks)
    }
    pub fn placed_feature(&self, json: &str) -> Result<PlacedFeatureDefinition, DecodeError> {
        self.placed_with_optional_blocks(json, None)
    }
    pub fn placed_feature_with_blocks(
        &self,
        json: &str,
        blocks: &FeatureBlockBindings,
    ) -> Result<PlacedFeatureDefinition, DecodeError> {
        self.placed_with_optional_blocks(json, Some(blocks))
    }
    fn placed_with_optional_blocks(
        &self,
        json: &str,
        blocks: Option<&FeatureBlockBindings>,
    ) -> Result<PlacedFeatureDefinition, DecodeError> {
        let value: Box<RawValue> = serde_json::from_str(json)?;
        let expanded = self.expand_placed(
            &value,
            0,
            &mut Expansion {
                remaining: 65536,
                active: vec![],
                deepest: 0,
            },
        )?;
        PlacedFeatureDefinition::from_catalog_json(&expanded, &self.empty_tags, blocks)
    }
    /// A placed feature holder: an id, or an inline definition's JSON.
    pub(super) fn placed_holder(
        &self,
        holder: &str,
        blocks: &FeatureBlockBindings,
    ) -> Result<PlacedFeatureDefinition, DecodeError> {
        if holder.starts_with('{') {
            self.placed_feature_with_blocks(holder, blocks)
        } else {
            self.placed_feature_with_blocks(&serde_json::Value::from(holder).to_string(), blocks)
        }
    }
    fn named(
        &self,
        name: &str,
        placed: bool,
        depth: usize,
        work: &mut Expansion,
    ) -> Result<String, DecodeError> {
        let name = identifier(name)?;
        let key = (placed, name.clone());
        if work.active.contains(&key) {
            return Err(DecodeError::Registry(format!(
                "cyclic feature reference {name}"
            )));
        }
        let cached = {
            let cache = self
                .expanded
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            cache.entries.get(&key).cloned()
        };
        if let Some((json, visits, height)) = cached {
            work.charge(depth + 1, visits, height)?;
            return Ok(json);
        }
        let value = if placed { &self.placed } else { &self.features }
            .get(&name)
            .ok_or_else(|| DecodeError::Registry(format!("unknown feature reference {name}")))?;
        work.active.push(key.clone());
        let before = work.remaining;
        let outer_deepest = work.deepest;
        work.deepest = depth + 1;
        let result = if placed {
            self.expand_placed(value, depth + 1, work)
        } else {
            self.expand_feature(value, depth + 1, work)
        };
        let height = work.deepest.saturating_sub(depth + 1);
        work.deepest = outer_deepest.max(work.deepest);
        work.active.pop();
        if let Ok(json) = &result {
            let entry = (json.clone(), before - work.remaining, height);
            self.expanded
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .insert(key, entry);
        }
        result
    }
    fn expand_placed(
        &self,
        value: &RawValue,
        depth: usize,
        work: &mut Expansion,
    ) -> Result<String, DecodeError> {
        work.visit(depth)?;
        if let Ok(name) = serde_json::from_str::<String>(value.get()) {
            return self.named(&name, true, depth, work);
        }
        let mut object: Object = serde_json::from_str(value.get())?;
        let feature = self.expand_feature(required(&object, "feature")?, depth + 1, work)?;
        object.insert("feature".into(), raw(feature)?);
        Ok(serde_json::to_string(&object)?)
    }
    fn expand_set(
        &self,
        value: &RawValue,
        depth: usize,
        work: &mut Expansion,
    ) -> Result<String, DecodeError> {
        let values = if let Ok(name) = serde_json::from_str::<String>(value.get()) {
            if let Some(tag) = name.strip_prefix('#') {
                let tag = identifier(tag)?;
                let names = self.tags.get(&tag).ok_or_else(|| {
                    DecodeError::Registry(format!("unknown placed-feature tag {tag}"))
                })?;
                // Native nonEmptyHolderSet validates direct lists, but permits
                // a named tag whose bound contents are empty.
                if names.is_empty() {
                    return Ok(serde_json::to_string(&format!("#{tag}"))?);
                }
                if names.len() > super::state_provider::MAX_TAG_BLOCKS {
                    return Err(DecodeError::Field("placed-feature tag size"));
                }
                names
                    .iter()
                    .map(|name| raw(serde_json::to_string(name)?))
                    .collect::<Result<Vec<_>, DecodeError>>()?
            } else {
                vec![value.to_owned()]
            }
        } else if value.get().trim_start().starts_with('[') {
            entries(value)?
        } else {
            vec![value.to_owned()]
        };
        let expanded = values
            .iter()
            .map(|v| raw(self.expand_placed(v, depth + 1, work)?))
            .collect::<Result<Vec<_>, _>>()?;
        Ok(serde_json::to_string(&expanded)?)
    }
    fn expand_feature(
        &self,
        value: &RawValue,
        depth: usize,
        work: &mut Expansion,
    ) -> Result<String, DecodeError> {
        work.visit(depth)?;
        if let Ok(name) = serde_json::from_str::<String>(value.get()) {
            return self.named(&name, false, depth, work);
        }
        let mut object: Object = serde_json::from_str(value.get())?;
        let kind = identifier(&serde_json::from_str::<String>(
            required(&object, "type")?.get(),
        )?)?;
        let mut changed = false;
        match kind.as_str() {
            "minecraft:single_block_pillar" => {
                if let Some(value) = super::optional(&object, "cap_feature") {
                    let expanded = self.expand_placed(value, depth + 1, work)?;
                    object.insert("cap_feature".into(), raw(expanded)?);
                    changed = true;
                }
            }
            "minecraft:vegetation_patch" | "minecraft:waterlogged_vegetation_patch" => {
                let expanded =
                    self.expand_placed(required(&object, "vegetation_feature")?, depth + 1, work)?;
                object.insert("vegetation_feature".into(), raw(expanded)?);
                changed = true;
            }
            "minecraft:coral_tree" | "minecraft:coral_claw" | "minecraft:root_system" => {
                let expanded =
                    self.expand_placed(required(&object, "feature")?, depth + 1, work)?;
                object.insert("feature".into(), raw(expanded)?);
                changed = true;
            }
            "minecraft:tree" => {
                // PaleMossDecorator places the registry's pale_moss_patch by key.
                let pale_moss = super::optional(&object, "decorators")
                    .map(|raw| serde_json::from_str::<Vec<Object>>(raw.get()))
                    .transpose()?
                    .unwrap_or_default()
                    .iter()
                    .any(|d| {
                        d.get("type").is_some_and(|t| {
                            serde_json::from_str::<String>(t.get())
                                .ok()
                                .and_then(|t| identifier(&t).ok())
                                .as_deref()
                                == Some("minecraft:pale_moss")
                        })
                    });
                const PATCH: &str = "minecraft:pale_moss_patch";
                if pale_moss && self.features.contains_key(PATCH) {
                    let expanded = self.named(PATCH, false, depth, work)?;
                    object.insert(super::tree::GROUND_FEATURE_KEY.into(), raw(expanded)?);
                    changed = true;
                }
            }
            "minecraft:sequence" | "minecraft:overlay" | "minecraft:simple_random_selector" => {
                let expanded = self.expand_set(required(&object, "features")?, depth + 1, work)?;
                object.insert("features".into(), raw(expanded)?);
                changed = true;
            }
            "minecraft:random_boolean_selector" => {
                for name in ["feature_true", "feature_false"] {
                    let expanded = self.expand_placed(required(&object, name)?, depth + 1, work)?;
                    object.insert(name.into(), raw(expanded)?);
                    changed = true;
                }
            }
            "minecraft:random_selector" | "minecraft:weighted_random_selector" => {
                let key = if kind == "minecraft:random_selector" {
                    "feature"
                } else {
                    "data"
                };
                let values = entries(required(&object, "features")?)?;
                let mut expanded = Vec::with_capacity(values.len());
                for value in values {
                    let mut entry: Object = serde_json::from_str(value.get())?;
                    let child = self.expand_placed(required(&entry, key)?, depth + 1, work)?;
                    entry.insert(key.into(), raw(child)?);
                    expanded.push(entry);
                }
                object.insert("features".into(), raw(serde_json::to_string(&expanded)?)?);
                changed = true;
                if kind == "minecraft:random_selector" {
                    let child =
                        self.expand_placed(required(&object, "default")?, depth + 1, work)?;
                    object.insert("default".into(), raw(child)?);
                }
            }
            _ => {}
        }
        // Nothing nested was expanded into this object, so its source text
        // decodes identically; skip the parse-and-reserialize round trip.
        if changed {
            Ok(serde_json::to_string(&object)?)
        } else {
            Ok(value.get().to_owned())
        }
    }
}
