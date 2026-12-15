//! Immutable biome identities and resolved holder sets for world predicates.
use super::{DecodeError, biome::BiomeId, density::identifier};
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};
pub struct BiomePredicateBindings {
    names: BTreeMap<String, BiomeId>,
    name_order: Vec<String>,
    tags: BTreeMap<String, Arc<BTreeSet<BiomeId>>>,
    tag_order: BTreeMap<String, Vec<String>>,
}
impl BiomePredicateBindings {
    /// IDs must belong to the same registry snapshot as the world's biome query.
    pub fn new(
        names: &BTreeMap<String, BiomeId>,
        tags: &BTreeMap<String, Vec<String>>,
    ) -> Result<Self, DecodeError> {
        let mut canonical = BTreeMap::new();
        let mut ids = BTreeSet::new();
        let mut by_id = BTreeMap::new();
        for (name, id) in names {
            let key = identifier(name)?;
            if canonical.insert(key.clone(), *id).is_some() || !ids.insert(*id) {
                return Err(DecodeError::Field("duplicate predicate biome identity"));
            }
            by_id.insert(*id, key);
        }
        let name_order: Vec<String> = by_id.into_values().collect();
        let mut bound_tags = BTreeMap::new();
        let mut tag_order = BTreeMap::new();
        for (name, entries) in tags {
            let mut ordered = Vec::with_capacity(entries.len());
            let mut values = BTreeSet::new();
            for entry in entries {
                let key = identifier(entry)?;
                let id = canonical
                    .get(&key)
                    .copied()
                    .ok_or_else(|| DecodeError::Registry(format!("unknown biome {entry}")))?;
                ordered.push(key);
                values.insert(id);
            }
            let tag_key = super::tags::identifier(name)?;
            if bound_tags
                .insert(tag_key.clone(), Arc::new(values))
                .is_some()
            {
                return Err(DecodeError::Field("duplicate predicate biome tag"));
            }
            tag_order.insert(tag_key, ordered);
        }
        Ok(Self {
            names: canonical,
            name_order,
            tags: bound_tags,
            tag_order,
        })
    }
    /// A biome holder set in any form `crate::holder_set` reads; a plain
    /// `#tag` shares the bound tag's set.
    pub fn resolve(&self, json: &str) -> Result<Arc<BTreeSet<BiomeId>>, DecodeError> {
        let set: serde_json::Value = serde_json::from_str(json)?;
        if let Some(tag) = set.as_str().and_then(|name| name.strip_prefix('#')) {
            return self.bound_tag(tag);
        }
        crate::holder_set::resolve(&set, self)
            .map(|ids| Arc::new(ids.into_iter().collect()))
            .map_err(DecodeError::Registry)
    }
    fn bound_tag(&self, tag: &str) -> Result<Arc<BTreeSet<BiomeId>>, DecodeError> {
        self.tags
            .get(&super::tags::identifier(tag)?)
            .cloned()
            .ok_or_else(|| DecodeError::Registry(format!("unknown biome tag {tag}")))
    }
    fn biome(&self, name: &str) -> Result<BiomeId, DecodeError> {
        self.names
            .get(&identifier(name)?)
            .copied()
            .ok_or_else(|| DecodeError::Registry(format!("unknown biome {name}")))
    }
}

impl crate::holder_set::HolderLookup for BiomePredicateBindings {
    type Id = BiomeId;
    fn what(&self) -> &str {
        "biome"
    }
    fn registry_key(&self) -> String {
        "minecraft:worldgen/biome".to_owned()
    }
    fn entry(&self, id: &str) -> Result<Vec<BiomeId>, String> {
        self.biome(id).map(|b| vec![b]).map_err(|e| e.to_string())
    }
    fn tag(&self, tag: &str) -> Result<Vec<BiomeId>, String> {
        self.bound_tag(tag)
            .map(|set| set.iter().copied().collect())
            .map_err(|e| e.to_string())
    }
    fn all(&self) -> Result<Vec<BiomeId>, String> {
        Ok(self
            .name_order
            .iter()
            .filter_map(|name| self.names.get(name).copied())
            .collect())
    }
    fn all_keys(&self) -> Result<Vec<String>, String> {
        Ok(self.name_order.clone())
    }
    fn tag_keys(&self, tag: &str) -> Result<Vec<String>, String> {
        let key = super::tags::identifier(tag).map_err(|e| e.to_string())?;
        self.tag_order
            .get(&key)
            .cloned()
            .ok_or_else(|| format!("Missing tag: '{key}' in 'minecraft:worldgen/biome'"))
    }
}

#[cfg(test)]
mod ceiling_tests {
    use super::*;
    #[test]
    fn biome_registry_ceiling() {
        let names = (0..8193)
            .map(|i| (format!("test:b{i}"), BiomeId(i)))
            .collect();
        let tags = (0..8193)
            .map(|i| (format!("test:t{i}"), vec!["test:b0".into()]))
            .collect();
        let bindings = BiomePredicateBindings::new(&names, &tags).unwrap();
        assert_eq!(bindings.resolve(r##""#test:t8192""##).unwrap().len(), 1);
        assert_eq!(bindings.resolve(r#""test:b8192""#).unwrap().len(), 1);
    }
    #[test]
    fn a_neoforge_not_set_filters_to_land_biomes() {
        let names = BTreeMap::from([
            ("minecraft:plains".into(), BiomeId(0)),
            ("minecraft:ocean".into(), BiomeId(1)),
            ("minecraft:desert".into(), BiomeId(2)),
        ]);
        let tags = BTreeMap::from([("minecraft:is_ocean".into(), vec!["minecraft:ocean".into()])]);
        let bindings = BiomePredicateBindings::new(&names, &tags).unwrap();
        let land = bindings
            .resolve(r##"{"type":"neoforge:not","value":"#minecraft:is_ocean"}"##)
            .unwrap();
        assert_eq!(*land, BTreeSet::from([BiomeId(0), BiomeId(2)]));
    }
    #[test]
    fn biome_tag_ceiling() {
        let names = BTreeMap::from([("test:b".into(), BiomeId(0))]);
        let tags = BTreeMap::from([("test:t".into(), vec!["test:b".into(); 8193])]);
        let bindings = BiomePredicateBindings::new(&names, &tags).unwrap();
        assert_eq!(bindings.resolve(r##""#test:t""##).unwrap().len(), 1);
    }
    #[test]
    fn biome_holder_ceiling() {
        let names = BTreeMap::from([("test:b".into(), BiomeId(0))]);
        let bindings = BiomePredicateBindings::new(&names, &BTreeMap::new()).unwrap();
        let json = serde_json::to_string(&vec!["test:b"; 8193]).unwrap();
        assert_eq!(bindings.resolve(&json).unwrap().len(), 1);
    }

    #[test]
    fn custom_holder_set_kind_sees_biome_registry_and_tag_order() {
        use crate::holder_set::{
            CustomHolderSetKind, CustomHolderSetKinds, CustomHolderSetLookup,
            with_custom_holder_set_kinds,
        };
        struct FirstOfTag;
        impl CustomHolderSetKind for FirstOfTag {
            fn resolve(
                &self,
                object: &serde_json::Map<String, serde_json::Value>,
                lookup: &dyn CustomHolderSetLookup,
            ) -> Result<Vec<String>, String> {
                assert_eq!(lookup.registry(), "minecraft:worldgen/biome");
                assert_eq!(
                    lookup.all()?,
                    vec!["minecraft:plains", "minecraft:ocean", "minecraft:desert"]
                );
                let tag = object
                    .get("tag")
                    .and_then(serde_json::Value::as_str)
                    .ok_or_else(|| "missing tag".to_owned())?;
                Ok(lookup.tag(tag)?.into_iter().take(1).collect())
            }
        }
        let names = BTreeMap::from([
            ("minecraft:plains".into(), BiomeId(0)),
            ("minecraft:ocean".into(), BiomeId(1)),
            ("minecraft:desert".into(), BiomeId(2)),
        ]);
        let tags = BTreeMap::from([(
            "test:ordered".into(),
            vec!["minecraft:desert".into(), "minecraft:plains".into()],
        )]);
        let bindings = BiomePredicateBindings::new(&names, &tags).unwrap();
        let mut kinds: CustomHolderSetKinds = BTreeMap::new();
        kinds.insert("test:first_of_tag".into(), Arc::new(FirstOfTag));
        let resolved = with_custom_holder_set_kinds(kinds, || {
            bindings
                .resolve(r#"{"type":"test:first_of_tag","tag":"test:ordered"}"#)
                .unwrap()
        });
        assert_eq!(*resolved, BTreeSet::from([BiomeId(2)]));
    }
}
