//! Java 26.3 compact/full block-state JSON codecs over a pinned registry.
use super::{BlockRegistry, BlockStateId};
use crate::compression::invalid;
use horizon_core::fast_hash::FxHashSet;
use serde_json::Value;
use std::{collections::BTreeSet, io, sync::OnceLock};

/// Property kinds accompany the imported state registry. Integer properties
/// parse Java decimal strings; enum and boolean properties use exact names.
pub struct BlockStateJsonCodec<'a> {
    registry: &'a BlockRegistry,
    integers: BTreeSet<(String, String)>,
    /// Names occurring on more than one state, built on the first `encode`
    /// that needs the distinction: the creation paths only decode, so they
    /// never pay for this index. Owned strings keep this field free of
    /// `'a`, so the codec stays covariant like the plain registry
    /// reference alone did.
    multi_state: OnceLock<FxHashSet<String>>,
}
impl<'a> BlockStateJsonCodec<'a> {
    pub fn new(
        registry: &'a BlockRegistry,
        integers: BTreeSet<(String, String)>,
    ) -> io::Result<Self> {
        for (block, property) in &integers {
            let state = registry
                .default_state(block)
                .and_then(|id| registry.state(id));
            if !state.is_some_and(|state| state.properties.contains_key(property)) {
                return Err(invalid("integer property is absent from block registry"));
            }
        }
        Ok(Self {
            registry,
            integers,
            multi_state: OnceLock::new(),
        })
    }
    /// `full` selects FULL_CODEC, which requires the object representation.
    /// Invalid/missing properties keep their defaults, as vanilla's codec does.
    pub fn decode(&self, json: &str, full: bool) -> io::Result<BlockStateId> {
        let value: Value = serde_json::from_str(json).map_err(|e| invalid(e.to_string()))?;
        let name = if !full && value.is_string() {
            value.as_str()
        } else {
            value.get("id").and_then(Value::as_str)
        }
        .ok_or_else(|| invalid("missing block identifier"))?;
        let (namespace, path) = name.split_once(':').unwrap_or(("minecraft", name));
        let name = format!(
            "{}:{path}",
            if namespace.is_empty() {
                "minecraft"
            } else {
                namespace
            }
        );
        let default = self
            .registry
            .default_state(&name)
            .ok_or_else(|| invalid("unknown block identifier"))?;
        let mut state = self.registry.state(default).unwrap().clone();
        if let Some(properties) = value.get("properties").and_then(Value::as_object) {
            for (key, raw) in properties {
                if !state.properties.contains_key(key) {
                    continue;
                }
                let Some(value) = raw.as_str() else {
                    continue;
                };
                let candidate = if self.integers.contains(&(name.clone(), key.clone())) {
                    let Some(value) = java_integer(value) else {
                        continue;
                    };
                    value.to_string()
                } else {
                    value.to_owned()
                };
                let previous = state.properties.insert(key.clone(), candidate).unwrap();
                if self.registry.id(&state).is_none() {
                    state.properties.insert(key.clone(), previous);
                }
            }
        }
        self.registry
            .id(&state)
            .ok_or_else(|| invalid("block state is absent from registry"))
    }
    pub fn encode(&self, id: BlockStateId, full: bool) -> io::Result<String> {
        let state = self
            .registry
            .state(id)
            .ok_or_else(|| invalid("unknown block state ID"))?;
        let value = if !full && self.registry.default_state(&state.name) == Some(id) {
            Value::String(state.name.clone())
        } else if !self.multi_state_names().contains(state.name.as_str()) {
            serde_json::json!({"id":state.name})
        } else {
            serde_json::json!({"id":state.name,"properties":state.properties})
        };
        serde_json::to_string(&value).map_err(|e| invalid(e.to_string()))
    }
    /// The block names with more than one state in the registry: every other
    /// name in it (and `encode` only asks about names taken from it) has
    /// exactly one state. Built once, on first use.
    fn multi_state_names(&self) -> &FxHashSet<String> {
        self.multi_state.get_or_init(|| {
            let mut seen = FxHashSet::default();
            let mut multi = FxHashSet::default();
            for state in &self.registry.data.states {
                let name = state.name.as_str();
                if !seen.insert(name) && !multi.contains(name) {
                    multi.insert(name.to_owned());
                }
            }
            multi
        })
    }
}

pub(crate) use horizon_core::text::parse_java_integer as java_integer;

#[cfg(test)]
mod tests {
    use super::*;
    use horizon_core::nbt::{Compound, JavaString, Tag};

    fn state(name: &str, properties: &[(&str, &str)]) -> Tag {
        let mut map = Compound::new();
        map.insert(JavaString::from("id"), Tag::String(name.into()));
        if !properties.is_empty() {
            let mut props = Compound::new();
            for (key, value) in properties {
                props.insert(JavaString::from(*key), Tag::String((*value).into()));
            }
            map.insert(JavaString::from("properties"), Tag::Compound(props));
        }
        Tag::Compound(map)
    }

    /// `encode` keeps the eager count index's answers: a block with one
    /// state (even one carrying a property) omits `properties` in full
    /// form, a multi-state block includes them, and compact form is the
    /// bare name exactly for the default state.
    #[test]
    fn encode_branches_match_the_state_counts() {
        let registry = BlockRegistry::from_nbt(&Tag::compound([
            ("DataVersion", Tag::Int(crate::DATA_VERSION)),
            (
                "states",
                Tag::List(
                    [
                        state("minecraft:air", &[]),
                        state("minecraft:stone", &[]),
                        state("test:log", &[("axis", "x")]),
                        state("test:log", &[("axis", "y")]),
                        state("test:fixed", &[("mode", "only")]),
                    ]
                    .into(),
                ),
            ),
            (
                "defaults",
                Tag::compound(
                    [
                        ("minecraft:air", 0),
                        ("minecraft:stone", 1),
                        ("test:log", 2),
                        ("test:fixed", 4),
                    ]
                    .into_iter()
                    .map(|(name, id)| (name, Tag::Int(id)))
                    .collect::<Vec<_>>(),
                ),
            ),
        ]))
        .unwrap();
        let codec = BlockStateJsonCodec::new(&registry, BTreeSet::new()).unwrap();
        let id = BlockStateId;
        assert_eq!(codec.encode(id(1), false).unwrap(), "\"minecraft:stone\"");
        assert_eq!(
            codec.encode(id(1), true).unwrap(),
            "{\"id\":\"minecraft:stone\"}"
        );
        assert_eq!(codec.encode(id(4), false).unwrap(), "\"test:fixed\"");
        assert_eq!(
            codec.encode(id(4), true).unwrap(),
            "{\"id\":\"test:fixed\"}"
        );
        assert_eq!(codec.encode(id(2), false).unwrap(), "\"test:log\"");
        assert_eq!(
            codec.encode(id(2), true).unwrap(),
            "{\"id\":\"test:log\",\"properties\":{\"axis\":\"x\"}}"
        );
        assert_eq!(
            codec.encode(id(3), false).unwrap(),
            "{\"id\":\"test:log\",\"properties\":{\"axis\":\"y\"}}"
        );
        assert_eq!(
            codec.encode(id(3), true).unwrap(),
            "{\"id\":\"test:log\",\"properties\":{\"axis\":\"y\"}}"
        );
        // Repeated encodes reuse the lazily built index.
        assert_eq!(
            codec.encode(id(4), true).unwrap(),
            "{\"id\":\"test:fixed\"}"
        );
    }
}
