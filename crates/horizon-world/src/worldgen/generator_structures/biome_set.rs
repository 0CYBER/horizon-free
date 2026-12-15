use super::{BiomeId, GeneratorData};
use serde_json::Value;
use std::collections::BTreeSet;

/// A structure's biome holder set in any form `crate::holder_set` reads. An
/// absent field, an unknown biome or tag names nothing, and a list may also
/// hold tags, as this reader always allowed.
pub(super) fn biome_set(
    lookup: &impl crate::holder_set::HolderLookup<Id = BiomeId>,
    value: &Value,
) -> Result<BTreeSet<BiomeId>, crate::worldgen::DecodeError> {
    let resolve = |set: &Value| {
        crate::holder_set::resolve(set, lookup)
            .map(|ids| ids.into_iter().collect::<BTreeSet<_>>())
            .map_err(crate::worldgen::DecodeError::Registry)
    };
    match value {
        Value::Array(list) => list.iter().filter(|value| value.is_string()).try_fold(
            BTreeSet::new(),
            |mut out, set| {
                out.extend(resolve(set)?);
                Ok::<_, crate::worldgen::DecodeError>(out)
            },
        ),
        set @ (Value::String(_) | Value::Object(_)) => resolve(set),
        _ => Ok(BTreeSet::new()),
    }
}

pub(super) struct StructureBiomes<'a>(pub(super) &'a GeneratorData);

impl crate::holder_set::HolderLookup for StructureBiomes<'_> {
    type Id = BiomeId;
    fn what(&self) -> &str {
        "biome"
    }
    fn registry_key(&self) -> String {
        "minecraft:worldgen/biome".to_owned()
    }
    fn entry(&self, id: &str) -> Result<Vec<BiomeId>, String> {
        Ok(self.0.biome_id(id).into_iter().collect())
    }
    fn tag(&self, tag: &str) -> Result<Vec<BiomeId>, String> {
        let members = self.0.biome_tags.get(tag).into_iter().flatten();
        Ok(members.filter_map(|biome| self.0.biome_id(biome)).collect())
    }
    fn all(&self) -> Result<Vec<BiomeId>, String> {
        Ok((0..self.0.biome_names().len() as u32)
            .map(BiomeId)
            .collect())
    }
    fn all_keys(&self) -> Result<Vec<String>, String> {
        Ok(self.0.biome_names().iter().map(|s| s.to_string()).collect())
    }
    fn tag_keys(&self, tag: &str) -> Result<Vec<String>, String> {
        let key = horizon_core::identifier::parse_or_keep(tag);
        self.0
            .biome_tags
            .get(&key)
            .cloned()
            .ok_or_else(|| format!("Missing tag: '{key}' in 'minecraft:worldgen/biome'"))
    }
    fn entry_key(&self, id: &str) -> Result<String, String> {
        let key = horizon_core::identifier::parse_or_keep(id);
        if self.0.biome_id(&key).is_some() {
            Ok(key)
        } else {
            Err(format!("unknown biome {key}"))
        }
    }
}
