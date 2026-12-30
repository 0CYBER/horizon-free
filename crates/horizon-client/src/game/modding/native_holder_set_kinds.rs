//! Native custom holder-set kind adapter: mods' `HolderSetKind`s as the engine's.
use horizon_world::holder_set::{
    CustomHolderSetKind, CustomHolderSetKinds, CustomHolderSetLookup, install_mod_holder_set_kinds,
};
use mod_api::{
    __private::ErasedHolderSetKind, DatapackValue, HOLDER_SET_TYPES_REGISTRY, HolderSetError,
    HolderSetLookup,
};
use serde_json::{Number, Value};
use std::sync::Arc;

/// Built-in NeoForge holder-set types always present in `neoforge:holder_set_type`.
const BUILTIN_HOLDER_SET_TYPES: [&str; 4] = [
    "neoforge:any",
    "neoforge:and",
    "neoforge:or",
    "neoforge:not",
];

struct LookupBridge<'a>(&'a dyn CustomHolderSetLookup);

impl HolderSetLookup for LookupBridge<'_> {
    fn registry(&self) -> &str {
        self.0.registry()
    }

    fn all(&self) -> Result<Vec<String>, HolderSetError> {
        self.0.all().map_err(HolderSetError)
    }

    fn tag(&self, tag: &str) -> Result<Vec<String>, HolderSetError> {
        self.0.tag(tag).map_err(HolderSetError)
    }

    fn resolve_nested(&self, value: &DatapackValue) -> Result<Vec<String>, HolderSetError> {
        let json = datapack_to_json(value)?;
        self.0.resolve_nested(&json).map_err(HolderSetError)
    }
}

struct Adapter {
    kind: Arc<dyn ErasedHolderSetKind>,
}

impl CustomHolderSetKind for Adapter {
    fn resolve(
        &self,
        object: &serde_json::Map<String, Value>,
        lookup: &dyn CustomHolderSetLookup,
    ) -> Result<Vec<String>, String> {
        let data = json_object_to_datapack(object)?;
        let bridge = LookupBridge(lookup);
        self.kind.resolve_value(&data, &bridge).map_err(|err| err.0)
    }
}

fn json_to_datapack(value: &Value) -> Result<DatapackValue, String> {
    match value {
        Value::Bool(b) => Ok(DatapackValue::Bool(*b)),
        Value::Number(n) => {
            if let Some(i) = n.as_i64() {
                Ok(DatapackValue::Int(i))
            } else if n.is_u64() {
                Err(format!("holder set integer {n} exceeds i64::MAX"))
            } else if let Some(f) = n.as_f64() {
                Ok(DatapackValue::Float(f))
            } else {
                Err("unsupported JSON number in holder set".to_owned())
            }
        }
        Value::String(s) => Ok(DatapackValue::Text(s.clone())),
        Value::Array(items) => {
            let mut out = Vec::with_capacity(items.len());
            for item in items {
                out.push(json_to_datapack(item)?);
            }
            Ok(DatapackValue::List(out))
        }
        Value::Object(map) => json_object_to_datapack(map),
        Value::Null => Err("null is not a valid holder set value".to_owned()),
    }
}

fn json_object_to_datapack(map: &serde_json::Map<String, Value>) -> Result<DatapackValue, String> {
    let mut fields = Vec::with_capacity(map.len());
    for (k, v) in map {
        fields.push((k.clone(), json_to_datapack(v)?));
    }
    Ok(DatapackValue::Object(fields))
}

fn datapack_to_json(value: &DatapackValue) -> Result<Value, HolderSetError> {
    match value {
        DatapackValue::Bool(b) => Ok(Value::Bool(*b)),
        DatapackValue::Int(i) => Ok(Value::Number(Number::from(*i))),
        DatapackValue::Float(f) => Number::from_f64(*f)
            .map(Value::Number)
            .ok_or_else(|| HolderSetError(format!("non-finite float {f} in nested holder set"))),
        DatapackValue::Text(s) => Ok(Value::String(s.clone())),
        DatapackValue::List(items) => {
            let mut out = Vec::with_capacity(items.len());
            for item in items {
                out.push(datapack_to_json(item)?);
            }
            Ok(Value::Array(out))
        }
        DatapackValue::Object(fields) => {
            let mut map = serde_json::Map::with_capacity(fields.len());
            for (k, v) in fields {
                map.insert(k.clone(), datapack_to_json(v)?);
            }
            Ok(Value::Object(map))
        }
        _ => Err(HolderSetError(
            "unsupported DatapackValue variant in nested holder set".to_owned(),
        )),
    }
}

pub(in crate::game) fn installed_holder_set_kinds() -> CustomHolderSetKinds {
    mod_api::__private::holder_set_type_declarations()
        .iter()
        .map(|(id, _, kind)| {
            (
                id.to_string(),
                Arc::new(Adapter {
                    kind: Arc::clone(kind),
                }) as Arc<dyn CustomHolderSetKind>,
            )
        })
        .collect()
}

/// Hand the custom holder-set kinds mods registered to the engine, before any world opens.
pub(in crate::game) fn install() {
    if install_mod_holder_set_kinds(installed_holder_set_kinds()).is_err() {
        log::warn!("Mod holder-set kinds already installed; keeping the first table");
    }
}

/// All entry identifiers in `neoforge:holder_set_type` (built-in + mod-registered).
pub(in crate::game) fn registered_ids() -> Vec<String> {
    let mut ids: Vec<String> = BUILTIN_HOLDER_SET_TYPES
        .into_iter()
        .map(str::to_owned)
        .collect();
    for (id, _, _) in mod_api::__private::holder_set_type_declarations().iter() {
        ids.push(id.to_string());
    }
    ids
}

/// Whether `registry` is `neoforge:holder_set_type`.
pub(in crate::game) fn is_holder_set_types_registry(registry: &str) -> bool {
    registry == HOLDER_SET_TYPES_REGISTRY
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::game::api_values::install_parts;
    use horizon_world::holder_set::{StringLookup, resolve, with_custom_holder_set_kinds};
    use mod_api::{Hooks, ModEntry, Registrar, RegistrationContext};
    use serde_json::json;

    #[test]
    fn oversized_integers_are_not_rounded_to_floats() {
        assert!(json_to_datapack(&json!(u64::MAX)).is_err());
    }

    struct WrapNested;
    impl mod_api::HolderSetKind for WrapNested {
        type Config = DatapackValue;
        fn decode(&self, data: &DatapackValue) -> Result<Self::Config, HolderSetError> {
            let DatapackValue::Object(fields) = data else {
                return Err(HolderSetError("expected object".into()));
            };
            fields
                .iter()
                .find_map(|(k, v)| (k == "target").then(|| v.clone()))
                .ok_or_else(|| HolderSetError("missing target".into()))
        }
        fn resolve(
            &self,
            target: &Self::Config,
            lookup: &dyn HolderSetLookup,
        ) -> Result<Vec<String>, HolderSetError> {
            let mut ids = lookup.resolve_nested(target)?;
            ids.reverse();
            Ok(ids)
        }
    }

    #[test]
    fn registered_holder_set_kind_bridges_to_engine_and_resolves_recursively() {
        struct Registers;
        #[mod_api::__subscriptions]
        impl Hooks for Registers {
            fn register(&self, r: &mut dyn Registrar, _: &RegistrationContext) {
                r.register_holder_set_type("wrap", WrapNested);
            }
        }
        install_parts(&[ModEntry::new("demo", Box::new(Registers))]).unwrap();
        let kinds = installed_holder_set_kinds();
        assert!(kinds.contains_key("demo:wrap"));
        assert!(registered_ids().contains(&"demo:wrap".to_owned()));

        let all = || {
            vec![
                "minecraft:plains".to_owned(),
                "minecraft:ocean".to_owned(),
                "minecraft:desert".to_owned(),
            ]
        };
        let tag = |t: &str| match t {
            "minecraft:wet" => Ok(vec!["minecraft:ocean".to_owned()]),
            _ => Err(format!("Missing tag: '{t}' in 'minecraft:worldgen/biome'")),
        };
        let entry = |id: &str| Ok(vec![id.to_owned()]);
        let lookup = StringLookup {
            what: "worldgen/biome",
            ids: Some(&all),
            tag: &tag,
            entry: &entry,
        };

        let resolved = with_custom_holder_set_kinds(kinds, || {
            resolve(
                &json!({
                    "type": "demo:wrap",
                    "target": {
                        "type": "neoforge:or",
                        "values": ["minecraft:plains", "#minecraft:wet"]
                    }
                }),
                &lookup,
            )
        })
        .unwrap();
        assert_eq!(
            resolved,
            vec!["minecraft:ocean".to_owned(), "minecraft:plains".to_owned()]
        );
    }
}
