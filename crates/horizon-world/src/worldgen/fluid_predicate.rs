//! Resolved fluid holder sets bound to immutable vanilla block-state identities.
use super::{DecodeError, density::identifier};
use crate::{
    fluid::{FluidKind, FluidStateTable},
    registry::{BlockRegistry, BlockStateId},
};
use std::{collections::BTreeMap, sync::Arc};
#[derive(Clone)]
pub struct FluidPredicateBindings {
    table: Arc<FluidStateTable>,
    tags: BTreeMap<String, u8>,
    tag_order: BTreeMap<String, Vec<String>>,
}
impl FluidPredicateBindings {
    pub fn new(registry: &BlockRegistry) -> Result<Self, DecodeError> {
        Ok(Self {
            table: Arc::new(
                FluidStateTable::new(registry).map_err(|e| DecodeError::Registry(e.to_string()))?,
            ),
            tags: BTreeMap::new(),
            tag_order: BTreeMap::new(),
        })
    }
    pub fn with_resolved_tags(
        mut self,
        tags: &BTreeMap<String, Vec<String>>,
    ) -> Result<Self, DecodeError> {
        let mut resolved = BTreeMap::new();
        let mut tag_order = BTreeMap::new();
        for (tag, names) in tags {
            let mut mask = 0;
            let mut ordered = Vec::with_capacity(names.len());
            for name in names {
                mask |= fluid(name)?.mask();
                ordered.push(identifier(name)?);
            }
            let key = super::tags::identifier(tag)?;
            if resolved.insert(key.clone(), mask).is_some() {
                return Err(DecodeError::Field("duplicate fluid tag"));
            }
            tag_order.insert(key, ordered);
        }
        self.tags = resolved;
        self.tag_order = tag_order;
        Ok(self)
    }
    pub(crate) fn table(&self) -> &Arc<FluidStateTable> {
        &self.table
    }
    pub fn state(&self, block: BlockStateId) -> Option<crate::fluid::FluidState> {
        self.table.get(block)
    }
    /// Missing tags have no members, as for a native tag-key membership query.
    pub fn state_matches_tag(&self, block: BlockStateId, tag: &str) -> bool {
        self.table.get(block).is_some_and(|state| {
            self.tags
                .get(tag)
                .is_some_and(|mask| state.kind().mask() & mask != 0)
        })
    }
    /// A fluid holder set in any form `crate::holder_set` reads, as a mask.
    pub fn resolve(&self, json: &str) -> Result<BoundFluidSet, DecodeError> {
        let set: serde_json::Value = serde_json::from_str(json)?;
        if set.as_array().is_some_and(|names| names.len() > 8192) {
            return Err(DecodeError::Field("fluid holder list"));
        }
        let mask = crate::holder_set::resolve(&set, self)
            .map_err(DecodeError::Registry)?
            .into_iter()
            .fold(0, |mask, bit| mask | bit);
        Ok(BoundFluidSet {
            table: self.table.clone(),
            mask,
        })
    }
}
/// Members are single mask bits, so `not` complements the mask.
impl crate::holder_set::HolderLookup for FluidPredicateBindings {
    type Id = u8;
    fn what(&self) -> &str {
        "fluid"
    }
    fn registry_key(&self) -> String {
        "minecraft:fluid".to_owned()
    }
    fn entry(&self, id: &str) -> Result<Vec<u8>, String> {
        fluid(id)
            .map(|kind| bits(kind.mask()))
            .map_err(|e| e.to_string())
    }
    fn tag(&self, tag: &str) -> Result<Vec<u8>, String> {
        let tag = super::tags::identifier(tag).map_err(|e| e.to_string())?;
        self.tags
            .get(&tag)
            .map(|mask| bits(*mask))
            .ok_or_else(|| format!("unknown fluid tag {tag}"))
    }
    fn all(&self) -> Result<Vec<u8>, String> {
        Ok(bits(u8::MAX))
    }
    fn all_keys(&self) -> Result<Vec<String>, String> {
        let mods = crate::fluid::mod_fluids();
        let mut keys = Vec::with_capacity(FluidKind::ALL.len() + 2 * mods.len());
        keys.extend(FluidKind::ALL.map(|kind| kind.name().to_owned()));
        for (_, fluid) in mods {
            keys.push(fluid.id.clone());
            keys.push(fluid.flowing_id.clone());
        }
        Ok(keys)
    }
    fn tag_keys(&self, tag: &str) -> Result<Vec<String>, String> {
        let key = super::tags::identifier(tag).map_err(|e| e.to_string())?;
        self.tag_order
            .get(&key)
            .cloned()
            .ok_or_else(|| format!("Missing tag: '{key}' in 'minecraft:fluid'"))
    }
}
fn bits(mask: u8) -> Vec<u8> {
    (0..8)
        .map(|bit| 1 << bit)
        .filter(|bit| mask & bit != 0)
        .collect()
}
fn fluid(name: &str) -> Result<FluidKind, DecodeError> {
    FluidKind::from_name(&identifier(name)?)
        .ok_or_else(|| DecodeError::Registry(format!("unknown fluid {name}")))
}

/// A fluid-family mask over one shared immutable state table. Membership needs
/// one indexed lookup and avoids allocating large sets of equivalent states.
#[derive(Clone, Debug)]
pub struct BoundFluidSet {
    table: Arc<FluidStateTable>,
    mask: u8,
}
impl BoundFluidSet {
    pub fn contains(&self, state: BlockStateId) -> bool {
        self.table
            .get(state)
            .is_some_and(|value| value.kind().mask() & self.mask != 0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::holder_set::{
        CustomHolderSetKind, CustomHolderSetKinds, CustomHolderSetLookup, HolderLookup,
        with_custom_holder_set_kinds,
    };

    #[test]
    fn fluid_lookup_uses_vanilla_registry_order_and_resolves_custom_kinds() {
        struct CheckFluids;
        impl CustomHolderSetKind for CheckFluids {
            fn resolve(
                &self,
                _: &serde_json::Map<String, serde_json::Value>,
                lookup: &dyn CustomHolderSetLookup,
            ) -> Result<Vec<String>, String> {
                assert_eq!(lookup.registry(), "minecraft:fluid");
                assert_eq!(
                    &lookup.all()?[..FluidKind::ALL.len()],
                    [
                        "minecraft:empty",
                        "minecraft:flowing_water",
                        "minecraft:water",
                        "minecraft:flowing_lava",
                        "minecraft:lava",
                    ]
                );
                lookup.tag("minecraft:water")
            }
        }
        let facts = br#"{"states":[
            ["minecraft:air", true, false, "x", {"id": "minecraft:air"}],
            ["minecraft:water", true, false, "x", {"id": "minecraft:water", "properties": {"level": "0"}}]
        ], "defaults": {"minecraft:air": 0, "minecraft:water": 1}}"#;
        let (registry, _) = BlockRegistry::from_facts_json_bytes(facts).unwrap();
        let bindings = FluidPredicateBindings::new(&registry)
            .unwrap()
            .with_resolved_tags(&BTreeMap::from([(
                "minecraft:water".into(),
                vec!["minecraft:water".into(), "minecraft:flowing_water".into()],
            )]))
            .unwrap();
        assert_eq!(
            &bindings.all_keys().unwrap()[..FluidKind::ALL.len()],
            [
                "minecraft:empty",
                "minecraft:flowing_water",
                "minecraft:water",
                "minecraft:flowing_lava",
                "minecraft:lava",
            ]
        );
        let mut kinds: CustomHolderSetKinds = BTreeMap::new();
        kinds.insert("test:water_tag".into(), Arc::new(CheckFluids));
        let set = with_custom_holder_set_kinds(kinds, || {
            bindings.resolve(r#"{"type":"test:water_tag"}"#).unwrap()
        });
        assert!(set.contains(registry.default_state("minecraft:water").unwrap()));
        assert!(!set.contains(registry.default_state("minecraft:air").unwrap()));
    }
}
