//! Holder sets as data files write them, read by one decoder for every field
//! vanilla types as a `HolderSet`: an id, a `#tag`, a list of ids
//! (`HolderSetCodec`), NeoForge's `neoforge:any`, `neoforge:and` /
//! `neoforge:or` (`values`) and `neoforge:not` (`value`) objects, and
//! mod-registered custom holder-set kinds (`neoforge:holder_set_type`), nested
//! freely (`AnyHolderSet`, `AndHolderSet`, `OrHolderSet`, `NotHolderSet`,
//! `ICustomHolderSet`).
use serde_json::Value;
use std::{
    any::Any,
    cell::RefCell,
    collections::{BTreeMap, BTreeSet},
    panic::{AssertUnwindSafe, catch_unwind},
    sync::{Arc, OnceLock},
};

/// Engine-layer callback for resolving a mod-registered custom holder-set kind
/// (`{"type": "<ns>:<name>", ...}`).
pub trait CustomHolderSetKind: Send + Sync {
    /// Decode `object` and resolve it against `lookup`, returning canonical
    /// entry identifiers in observable iteration order.
    fn resolve(
        &self,
        object: &serde_json::Map<String, Value>,
        lookup: &dyn CustomHolderSetLookup,
    ) -> Result<Vec<String>, String>;
}

/// Key-level registry and tag lookup passed to a [`CustomHolderSetKind`].
pub trait CustomHolderSetLookup {
    /// Canonical registry identifier (for example `"minecraft:worldgen/biome"`,
    /// `"minecraft:item"`, `"minecraft:block"`, `"minecraft:fluid"`).
    fn registry(&self) -> &str;

    /// Every entry identifier in this registry, in registry order.
    fn all(&self) -> Result<Vec<String>, String>;

    /// Entry identifiers in `tag` (with or without leading `#`), in tag order.
    /// Missing tags return `Err("Missing tag: '...' in '...'")`; defined empty
    /// tags return `Ok(vec![])`.
    fn tag(&self, tag: &str) -> Result<Vec<String>, String>;

    /// Resolve a nested holder-set value through the same decoder as top-level
    /// sets, with cycle detection.
    fn resolve_nested(&self, value: &Value) -> Result<Vec<String>, String>;
}

/// Installed custom holder-set kinds, `modid:kind` -> resolver.
pub type CustomHolderSetKinds = BTreeMap<String, Arc<dyn CustomHolderSetKind>>;

static MOD_HOLDER_SET_KINDS: OnceLock<CustomHolderSetKinds> = OnceLock::new();
static EMPTY_KINDS: CustomHolderSetKinds = BTreeMap::new();

thread_local! {
    static SCOPED_KINDS: RefCell<Option<Arc<CustomHolderSetKinds>>> = const { RefCell::new(None) };
}

/// Install the process-wide custom holder-set kinds table once; a second
/// installation keeps the first.
pub fn install_mod_holder_set_kinds(
    kinds: CustomHolderSetKinds,
) -> Result<(), CustomHolderSetKinds> {
    MOD_HOLDER_SET_KINDS.set(kinds)
}

/// The installed process-wide custom holder-set kinds: empty until installed.
pub fn mod_holder_set_kinds() -> &'static CustomHolderSetKinds {
    MOD_HOLDER_SET_KINDS.get().unwrap_or(&EMPTY_KINDS)
}

/// Run `f` with `kinds` active as the custom holder-set kinds on this thread.
pub fn with_custom_holder_set_kinds<T>(kinds: CustomHolderSetKinds, f: impl FnOnce() -> T) -> T {
    struct Guard(Option<Arc<CustomHolderSetKinds>>);
    impl Drop for Guard {
        fn drop(&mut self) {
            SCOPED_KINDS.with(|slot| *slot.borrow_mut() = self.0.take());
        }
    }
    let previous = SCOPED_KINDS.with(|slot| slot.borrow_mut().replace(Arc::new(kinds)));
    let _guard = Guard(previous);
    f()
}

/// One registry, as a reader binds it: what an id and a tag resolve to.
pub trait HolderLookup {
    type Id: Ord + Clone;
    /// The registry's entry noun in errors (`biome`, `block`, `item`...).
    fn what(&self) -> &str;
    /// The members one entry id stands for (a block stands for all its states).
    fn entry(&self, id: &str) -> Result<Vec<Self::Id>, String>;
    /// A tag's members; `tag` has no `#`.
    fn tag(&self, tag: &str) -> Result<Vec<Self::Id>, String>;
    /// Every entry: what `any` holds and what `not` takes its value from.
    fn all(&self) -> Result<Vec<Self::Id>, String>;

    /// Canonical registry identifier (for example `"minecraft:worldgen/biome"`).
    fn registry_key(&self) -> String {
        let what = self.what();
        if what.contains(':') {
            what.to_owned()
        } else {
            format!("minecraft:{what}")
        }
    }

    /// Every entry identifier in this registry, in registry order, for custom
    /// holder-set kinds.
    fn all_keys(&self) -> Result<Vec<String>, String> {
        Err(format!("{} universe is unavailable", self.what()))
    }

    /// Entry identifiers in `tag` (without leading `#`), in tag order, for
    /// custom holder-set kinds. Missing tags return `Err`; defined empty tags
    /// return `Ok(vec![])`.
    fn tag_keys(&self, tag: &str) -> Result<Vec<String>, String> {
        Err(format!("Missing tag: '{tag}' in '{}'", self.registry_key()))
    }

    /// Validate `id` exists in this registry and return its canonical string
    /// identifier.
    fn entry_key(&self, id: &str) -> Result<String, String> {
        let _ = self.entry(id)?;
        Ok(horizon_core::identifier::parse_or_keep(id))
    }
}

/// The members `value` names in `lookup`'s registry, in holder-set order
/// without repeats: `or` concatenates its values, `and` keeps its first
/// value's order, `any` and `not` follow `all`.
pub fn resolve<L: HolderLookup + ?Sized>(value: &Value, lookup: &L) -> Result<Vec<L::Id>, String> {
    let scoped = SCOPED_KINDS.with(|slot| slot.borrow().clone());
    match scoped {
        Some(kinds) => resolve_with_kinds(value, lookup, &kinds),
        None => resolve_with_kinds(value, lookup, mod_holder_set_kinds()),
    }
}

/// Like [`resolve`], using an explicit table of custom holder-set kinds.
pub fn resolve_with_kinds<L: HolderLookup + ?Sized>(
    value: &Value,
    lookup: &L,
    kinds: &CustomHolderSetKinds,
) -> Result<Vec<L::Id>, String> {
    let mut active = Vec::new();
    eval_ids(value, lookup, kinds, &mut active)
}

enum EvalFrame<'a, T> {
    Or {
        remaining: std::slice::Iter<'a, Value>,
        acc: Vec<T>,
    },
    And {
        remaining: std::slice::Iter<'a, Value>,
        acc: Option<Vec<T>>,
    },
    Not,
}

fn eval_ids<L: HolderLookup + ?Sized>(
    root: &Value,
    lookup: &L,
    kinds: &CustomHolderSetKinds,
    active: &mut Vec<String>,
) -> Result<Vec<L::Id>, String> {
    let mut frames: Vec<EvalFrame<'_, L::Id>> = Vec::new();
    let mut current = root;
    loop {
        let mut produced =
            match current {
                Value::String(name) => unique(match name.strip_prefix('#') {
                    Some(tag) => lookup.tag(tag)?,
                    None => lookup.entry(name)?,
                }),
                Value::Array(list) => {
                    let mut out = Vec::new();
                    for element in list {
                        let id = element
                            .as_str()
                            .filter(|id| !id.starts_with('#'))
                            .ok_or_else(|| format!("a {} list holds ids only", lookup.what()))?;
                        out.extend(lookup.entry(id)?);
                    }
                    unique(out)
                }
                Value::Object(object) => {
                    let kind = object.get("type").and_then(Value::as_str).unwrap_or("");
                    match kind.strip_prefix("neoforge:").unwrap_or(kind) {
                        "any" => unique(lookup.all()?),
                        short @ ("or" | "and") => {
                            let values =
                                object.get("values").and_then(Value::as_array).ok_or_else(
                                    || format!("{} holder set {kind}: no values", lookup.what()),
                                )?;
                            let mut iter = values.iter();
                            if let Some(first) = iter.next() {
                                if short == "or" {
                                    frames.push(EvalFrame::Or {
                                        remaining: iter,
                                        acc: Vec::new(),
                                    });
                                } else {
                                    frames.push(EvalFrame::And {
                                        remaining: iter,
                                        acc: None,
                                    });
                                }
                                current = first;
                                continue;
                            } else {
                                Vec::new()
                            }
                        }
                        "not" => {
                            let value = object.get("value").ok_or_else(|| {
                                format!("{} holder set {kind}: no value", lookup.what())
                            })?;
                            frames.push(EvalFrame::Not);
                            current = value;
                            continue;
                        }
                        _ => {
                            let resolved_keys =
                                eval_custom_keys(kind, object, lookup, kinds, active)?;
                            let mut out = Vec::new();
                            for entry_id in resolved_keys {
                                out.extend(lookup.entry(&entry_id)?);
                            }
                            unique(out)
                        }
                    }
                }
                _ => return Err(format!("not a {} id, tag or list", lookup.what())),
            };

        loop {
            match frames.pop() {
                None => return Ok(produced),
                Some(EvalFrame::Or {
                    mut remaining,
                    mut acc,
                }) => {
                    acc.extend(produced);
                    if let Some(next) = remaining.next() {
                        frames.push(EvalFrame::Or { remaining, acc });
                        current = next;
                        break;
                    }
                    produced = unique(acc);
                }
                Some(EvalFrame::And { mut remaining, acc }) => {
                    let next_acc = match acc {
                        None => produced,
                        Some(mut prev) => {
                            let set: BTreeSet<_> = produced.into_iter().collect();
                            prev.retain(|id| set.contains(id));
                            prev
                        }
                    };
                    if let Some(next) = remaining.next() {
                        frames.push(EvalFrame::And {
                            remaining,
                            acc: Some(next_acc),
                        });
                        current = next;
                        break;
                    }
                    produced = next_acc;
                }
                Some(EvalFrame::Not) => {
                    let inner: BTreeSet<_> = produced.into_iter().collect();
                    produced = unique(lookup.all()?)
                        .into_iter()
                        .filter(|id| !inner.contains(id))
                        .collect();
                }
            }
        }
    }
}

fn eval_keys<L: HolderLookup + ?Sized>(
    root: &Value,
    lookup: &L,
    kinds: &CustomHolderSetKinds,
    active: &mut Vec<String>,
) -> Result<Vec<String>, String> {
    let mut frames: Vec<EvalFrame<'_, String>> = Vec::new();
    let mut current = root;
    loop {
        let mut produced =
            match current {
                Value::String(name) => unique(match name.strip_prefix('#') {
                    Some(tag) => lookup.tag_keys(tag)?,
                    None => vec![lookup.entry_key(name)?],
                }),
                Value::Array(list) => {
                    let mut out = Vec::new();
                    for element in list {
                        let id = element
                            .as_str()
                            .filter(|id| !id.starts_with('#'))
                            .ok_or_else(|| format!("a {} list holds ids only", lookup.what()))?;
                        out.push(lookup.entry_key(id)?);
                    }
                    unique(out)
                }
                Value::Object(object) => {
                    let kind = object.get("type").and_then(Value::as_str).unwrap_or("");
                    match kind.strip_prefix("neoforge:").unwrap_or(kind) {
                        "any" => unique(lookup.all_keys()?),
                        short @ ("or" | "and") => {
                            let values =
                                object.get("values").and_then(Value::as_array).ok_or_else(
                                    || format!("{} holder set {kind}: no values", lookup.what()),
                                )?;
                            let mut iter = values.iter();
                            if let Some(first) = iter.next() {
                                if short == "or" {
                                    frames.push(EvalFrame::Or {
                                        remaining: iter,
                                        acc: Vec::new(),
                                    });
                                } else {
                                    frames.push(EvalFrame::And {
                                        remaining: iter,
                                        acc: None,
                                    });
                                }
                                current = first;
                                continue;
                            } else {
                                Vec::new()
                            }
                        }
                        "not" => {
                            let value = object.get("value").ok_or_else(|| {
                                format!("{} holder set {kind}: no value", lookup.what())
                            })?;
                            frames.push(EvalFrame::Not);
                            current = value;
                            continue;
                        }
                        _ => eval_custom_keys(kind, object, lookup, kinds, active)?,
                    }
                }
                _ => return Err(format!("not a {} id, tag or list", lookup.what())),
            };

        loop {
            match frames.pop() {
                None => return Ok(produced),
                Some(EvalFrame::Or {
                    mut remaining,
                    mut acc,
                }) => {
                    acc.extend(produced);
                    if let Some(next) = remaining.next() {
                        frames.push(EvalFrame::Or { remaining, acc });
                        current = next;
                        break;
                    }
                    produced = unique(acc);
                }
                Some(EvalFrame::And { mut remaining, acc }) => {
                    let next_acc = match acc {
                        None => produced,
                        Some(mut prev) => {
                            let set: BTreeSet<_> = produced.into_iter().collect();
                            prev.retain(|id| set.contains(id));
                            prev
                        }
                    };
                    if let Some(next) = remaining.next() {
                        frames.push(EvalFrame::And {
                            remaining,
                            acc: Some(next_acc),
                        });
                        current = next;
                        break;
                    }
                    produced = next_acc;
                }
                Some(EvalFrame::Not) => {
                    let inner: BTreeSet<_> = produced.into_iter().collect();
                    produced = unique(lookup.all_keys()?)
                        .into_iter()
                        .filter(|id| !inner.contains(id))
                        .collect();
                }
            }
        }
    }
}

fn eval_custom_keys<L: HolderLookup + ?Sized>(
    kind: &str,
    object: &serde_json::Map<String, Value>,
    lookup: &L,
    kinds: &CustomHolderSetKinds,
    active: &mut Vec<String>,
) -> Result<Vec<String>, String> {
    let Some(handler) = kinds.get(kind) else {
        return Err(format!("{} set type {kind:?} is not read", lookup.what()));
    };
    // Built-ins use frames, but each nested custom callback consumes native stack.
    if active.len() >= 32 {
        return Err(format!("custom holder set depth limit exceeded in {kind}"));
    }
    let mut cycle_key = String::new();
    write_canonical_object(object, &mut cycle_key);
    if active.contains(&cycle_key) {
        return Err(format!(
            "cyclic {} holder set reference in {kind}",
            lookup.what()
        ));
    }
    active.push(cycle_key);
    let registry = lookup.registry_key();
    let nested = NestedLookup {
        registry: &registry,
        lookup,
        kinds,
        active: RefCell::new(std::mem::take(active)),
    };
    let result = match catch_unwind(AssertUnwindSafe(|| handler.resolve(object, &nested))) {
        Ok(res) => res,
        Err(payload) => Err(format!(
            "custom {} holder set {kind} panicked: {}",
            lookup.what(),
            panic_message(payload)
        )),
    };
    *active = nested.active.into_inner();
    active.pop();
    let raw_ids = result?;
    let mut validated = Vec::with_capacity(raw_ids.len());
    for id in raw_ids {
        validated.push(lookup.entry_key(&id)?);
    }
    Ok(unique(validated))
}

struct NestedLookup<'a, L: HolderLookup + ?Sized> {
    registry: &'a str,
    lookup: &'a L,
    kinds: &'a CustomHolderSetKinds,
    active: RefCell<Vec<String>>,
}

impl<L: HolderLookup + ?Sized> CustomHolderSetLookup for NestedLookup<'_, L> {
    fn registry(&self) -> &str {
        self.registry
    }

    fn all(&self) -> Result<Vec<String>, String> {
        self.lookup.all_keys()
    }

    fn tag(&self, tag: &str) -> Result<Vec<String>, String> {
        let stripped = tag.strip_prefix('#').unwrap_or(tag);
        self.lookup.tag_keys(stripped)
    }

    fn resolve_nested(&self, value: &Value) -> Result<Vec<String>, String> {
        let mut active = self
            .active
            .try_borrow_mut()
            .map_err(|_| "re-entrant holder set lookup is not allowed".to_owned())?;
        eval_keys(value, self.lookup, self.kinds, &mut active)
    }
}

fn write_canonical_object(map: &serde_json::Map<String, Value>, out: &mut String) {
    out.push('{');
    let mut keys: Vec<_> = map.keys().collect();
    keys.sort_unstable();
    for (i, k) in keys.into_iter().enumerate() {
        if i > 0 {
            out.push(',');
        }
        out.push_str(&serde_json::to_string(k).unwrap_or_default());
        out.push(':');
        write_canonical_value(&map[k], out);
    }
    out.push('}');
}

fn write_canonical_value(value: &Value, out: &mut String) {
    match value {
        Value::Null => out.push_str("null"),
        Value::Bool(b) => out.push_str(if *b { "true" } else { "false" }),
        Value::Number(n) => out.push_str(&n.to_string()),
        Value::String(s) => out.push_str(&serde_json::to_string(s).unwrap_or_default()),
        Value::Array(arr) => {
            out.push('[');
            for (i, item) in arr.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                write_canonical_value(item, out);
            }
            out.push(']');
        }
        Value::Object(map) => write_canonical_object(map, out),
    }
}

fn panic_message(payload: Box<dyn Any + Send>) -> String {
    if let Some(s) = payload.downcast_ref::<&str>() {
        (*s).to_owned()
    } else if let Some(s) = payload.downcast_ref::<String>() {
        s.clone()
    } else {
        "non-string panic payload".to_owned()
    }
}

/// `ids` in order, each first occurrence kept.
fn unique<T: Ord + Clone>(ids: Vec<T>) -> Vec<T> {
    let mut seen = BTreeSet::new();
    ids.into_iter()
        .filter(|id| seen.insert(id.clone()))
        .collect()
}

/// The ids a holder set names in a registry of string ids: the shape loot,
/// enchantment and biome-modifier readers keep.
pub struct StringLookup<'a> {
    pub what: &'a str,
    /// The registry's ids; `None` when the reader can't list them, so `any`
    /// and `not` fail with an error naming the registry.
    pub ids: Option<&'a dyn Fn() -> Vec<String>>,
    pub tag: &'a dyn Fn(&str) -> Result<Vec<String>, String>,
    /// What one id stands for: itself, or an error for an id the reader refuses.
    pub entry: &'a dyn Fn(&str) -> Result<Vec<String>, String>,
}
impl HolderLookup for StringLookup<'_> {
    type Id = String;
    fn what(&self) -> &str {
        self.what
    }
    fn entry(&self, id: &str) -> Result<Vec<String>, String> {
        (self.entry)(id)
    }
    fn tag(&self, tag: &str) -> Result<Vec<String>, String> {
        (self.tag)(tag)
    }
    fn all(&self) -> Result<Vec<String>, String> {
        self.ids
            .map(|ids| ids())
            .ok_or_else(|| format!("{} universe is unavailable", self.what))
    }
    fn all_keys(&self) -> Result<Vec<String>, String> {
        self.all()
    }
    fn tag_keys(&self, tag: &str) -> Result<Vec<String>, String> {
        self.tag(tag)
    }
    fn entry_key(&self, id: &str) -> Result<String, String> {
        let canonical = horizon_core::identifier::parse_or_keep(id);
        if let Some(ids) = self.ids {
            let universe = ids();
            if !universe.iter().any(|known| known == &canonical) {
                return Err(format!("unknown {} {canonical}", self.what));
            }
            self.entry(id)?;
            return Ok(canonical);
        }
        let resolved = self.entry(id)?;
        resolved
            .into_iter()
            .next()
            .ok_or_else(|| format!("unknown {} {id}", self.what))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    struct Biomes;
    impl HolderLookup for Biomes {
        type Id = &'static str;
        fn what(&self) -> &str {
            "biome"
        }
        fn registry_key(&self) -> String {
            "minecraft:worldgen/biome".to_owned()
        }
        fn entry(&self, id: &str) -> Result<Vec<&'static str>, String> {
            ["minecraft:plains", "minecraft:ocean", "minecraft:desert"]
                .into_iter()
                .find(|b| *b == id)
                .map(|b| vec![b])
                .ok_or_else(|| format!("unknown biome {id}"))
        }
        fn tag(&self, tag: &str) -> Result<Vec<&'static str>, String> {
            match tag {
                "minecraft:is_ocean" => Ok(vec!["minecraft:ocean"]),
                "minecraft:is_dry" => Ok(vec!["minecraft:desert"]),
                "minecraft:empty_tag" => Ok(Vec::new()),
                _ => Err(format!(
                    "Missing tag: '{tag}' in 'minecraft:worldgen/biome'"
                )),
            }
        }
        fn all(&self) -> Result<Vec<&'static str>, String> {
            Ok(vec![
                "minecraft:plains",
                "minecraft:ocean",
                "minecraft:desert",
            ])
        }
        fn all_keys(&self) -> Result<Vec<String>, String> {
            Ok(self.all()?.into_iter().map(str::to_owned).collect())
        }
        fn tag_keys(&self, tag: &str) -> Result<Vec<String>, String> {
            Ok(self.tag(tag)?.into_iter().map(str::to_owned).collect())
        }
    }

    fn set(value: Value) -> Result<Vec<&'static str>, String> {
        resolve(&value, &Biomes)
    }

    #[test]
    fn unavailable_universes_and_missing_object_fields_name_the_registry() {
        let lookup = StringLookup {
            what: "instrument",
            ids: None,
            tag: &|_| Ok(Vec::new()),
            entry: &|id| Ok(vec![id.to_owned()]),
        };
        for value in [
            json!({"type":"neoforge:any"}),
            json!({"type":"neoforge:not", "value":[]}),
        ] {
            let error = resolve(&value, &lookup).unwrap_err();
            assert!(
                error.contains("instrument") && error.contains("unavailable"),
                "{error}"
            );
        }
        for kind in ["neoforge:and", "neoforge:or", "neoforge:not"] {
            let error = resolve(&json!({"type":kind}), &lookup).unwrap_err();
            assert!(
                error.contains("instrument") && error.contains(kind),
                "{error}"
            );
        }
    }

    #[test]
    fn plain_forms_resolve_as_vanilla_reads_them() {
        assert_eq!(set(json!("minecraft:plains")), Ok(vec!["minecraft:plains"]));
        assert_eq!(
            set(json!("#minecraft:is_ocean")),
            Ok(vec!["minecraft:ocean"])
        );
        assert_eq!(
            set(json!([
                "minecraft:plains",
                "minecraft:desert",
                "minecraft:plains"
            ])),
            Ok(vec!["minecraft:plains", "minecraft:desert"])
        );
        assert!(set(json!(["#minecraft:is_ocean"])).is_err());
        assert!(set(json!(3)).is_err());
    }

    #[test]
    fn neoforge_objects_nest() {
        assert_eq!(
            set(json!({"type": "neoforge:not", "value": "#minecraft:is_ocean"})),
            Ok(vec!["minecraft:plains", "minecraft:desert"])
        );
        assert_eq!(
            set(json!({"type": "neoforge:and", "values": [
                {"type": "neoforge:any"},
                {"type": "neoforge:not", "value": {"type": "neoforge:or", "values": [
                    "#minecraft:is_ocean", "minecraft:plains"]}}
            ]})),
            Ok(vec!["minecraft:desert"])
        );
        assert_eq!(set(json!({"type": "neoforge:any"})).unwrap().len(), 3);
        assert!(set(json!({"type": "neoforge:or"})).is_err());
        assert!(set(json!({"type": "example:custom"})).is_err());
    }

    #[test]
    fn iterative_deep_nesting_does_not_overflow_stack() {
        let mut expr = Value::String("minecraft:plains".into());
        for _ in 0..2000 {
            let mut map = serde_json::Map::new();
            map.insert("type".into(), Value::String("neoforge:or".into()));
            map.insert("values".into(), Value::Array(vec![expr]));
            expr = Value::Object(map);
        }
        assert_eq!(resolve(&expr, &Biomes), Ok(vec!["minecraft:plains"]));
        // Dismantle iteratively so `serde_json::Value`'s recursive `Drop` does not
        // overflow the test thread's debug stack after `resolve` succeeded.
        let mut cur = expr;
        while let Value::Object(mut map) = cur {
            match map.remove("values") {
                Some(Value::Array(mut arr)) if !arr.is_empty() => cur = arr.pop().unwrap(),
                _ => break,
            }
        }
    }

    #[test]
    fn custom_kinds_resolve_recursively_preserve_order_and_isolate_cycles_and_failures() {
        struct ReverseNested;
        impl CustomHolderSetKind for ReverseNested {
            fn resolve(
                &self,
                object: &serde_json::Map<String, Value>,
                lookup: &dyn CustomHolderSetLookup,
            ) -> Result<Vec<String>, String> {
                let inner = object
                    .get("inner")
                    .ok_or_else(|| "missing inner".to_owned())?;
                let mut ids = lookup.resolve_nested(inner)?;
                ids.reverse();
                Ok(ids)
            }
        }

        struct SelfCycle;
        impl CustomHolderSetKind for SelfCycle {
            fn resolve(
                &self,
                object: &serde_json::Map<String, Value>,
                lookup: &dyn CustomHolderSetLookup,
            ) -> Result<Vec<String>, String> {
                lookup.resolve_nested(&Value::Object(object.clone()))
            }
        }

        struct Panicker;
        impl CustomHolderSetKind for Panicker {
            fn resolve(
                &self,
                _: &serde_json::Map<String, Value>,
                _: &dyn CustomHolderSetLookup,
            ) -> Result<Vec<String>, String> {
                panic!("custom kind exploded");
            }
        }

        struct UnknownEntry;
        impl CustomHolderSetKind for UnknownEntry {
            fn resolve(
                &self,
                _: &serde_json::Map<String, Value>,
                _: &dyn CustomHolderSetLookup,
            ) -> Result<Vec<String>, String> {
                Ok(vec!["minecraft:bogus".into()])
            }
        }

        struct TagCheck;
        impl CustomHolderSetKind for TagCheck {
            fn resolve(
                &self,
                object: &serde_json::Map<String, Value>,
                lookup: &dyn CustomHolderSetLookup,
            ) -> Result<Vec<String>, String> {
                let tag = object
                    .get("tag")
                    .and_then(Value::as_str)
                    .ok_or_else(|| "missing tag".to_owned())?;
                lookup.tag(tag)
            }
        }

        let mut kinds: CustomHolderSetKinds = BTreeMap::new();
        kinds.insert("example:reverse".into(), Arc::new(ReverseNested));
        kinds.insert("example:cycle".into(), Arc::new(SelfCycle));
        kinds.insert("example:panic".into(), Arc::new(Panicker));
        kinds.insert("example:unknown_entry".into(), Arc::new(UnknownEntry));
        kinds.insert("example:tag_check".into(), Arc::new(TagCheck));

        let mut deep = json!("minecraft:plains");
        for _ in 0..40 {
            deep = json!({"type": "example:reverse", "inner": deep});
        }
        assert!(
            resolve_with_kinds(&deep, &Biomes, &kinds)
                .unwrap_err()
                .contains("depth limit")
        );

        let refused = StringLookup {
            what: "biome",
            ids: Some(&|| vec!["minecraft:plains".into()]),
            tag: &|_| Ok(Vec::new()),
            entry: &|_| Err("refused biome".into()),
        };
        assert_eq!(
            resolve_with_kinds(
                &json!({"type": "example:reverse", "inner": "minecraft:plains"}),
                &refused,
                &kinds,
            ),
            Err("refused biome".into())
        );

        // Recursive resolution + preserved order.
        let reversed = resolve_with_kinds(
            &json!({
                "type": "example:reverse",
                "inner": {
                    "type": "neoforge:or",
                    "values": ["minecraft:plains", "#minecraft:is_ocean", "minecraft:desert"]
                }
            }),
            &Biomes,
            &kinds,
        )
        .unwrap();
        assert_eq!(
            reversed,
            vec!["minecraft:desert", "minecraft:ocean", "minecraft:plains"]
        );

        // Missing tag vs defined empty tag.
        assert_eq!(
            resolve_with_kinds(
                &json!({"type": "example:tag_check", "tag": "minecraft:empty_tag"}),
                &Biomes,
                &kinds,
            ),
            Ok(Vec::new())
        );
        let missing = resolve_with_kinds(
            &json!({"type": "example:tag_check", "tag": "minecraft:no_such_tag"}),
            &Biomes,
            &kinds,
        )
        .unwrap_err();
        assert!(missing.contains("Missing tag"), "{missing}");

        // Cycle refusal.
        let cycle_err =
            resolve_with_kinds(&json!({"type": "example:cycle"}), &Biomes, &kinds).unwrap_err();
        assert!(cycle_err.contains("cyclic"), "{cycle_err}");

        // Decode/resolve error.
        let decode_err =
            resolve_with_kinds(&json!({"type": "example:reverse"}), &Biomes, &kinds).unwrap_err();
        assert!(decode_err.contains("missing inner"), "{decode_err}");

        // Panic isolation.
        let panic_err =
            resolve_with_kinds(&json!({"type": "example:panic"}), &Biomes, &kinds).unwrap_err();
        assert!(panic_err.contains("custom kind exploded"), "{panic_err}");

        // Unknown entry returned by custom kind is rejected.
        let unknown_err =
            resolve_with_kinds(&json!({"type": "example:unknown_entry"}), &Biomes, &kinds)
                .unwrap_err();
        assert!(unknown_err.contains("unknown biome"), "{unknown_err}");
    }
}
