//! Vanilla's `context_int_provider` and `context_float_provider` values (furnace
//! fuel times, brewing times), evaluated from the data pack's JSON.
use crate::items::{ItemStack, Items};
use horizon_world::loot::PackOverlay;
use serde_json::Value;
use std::{collections::HashMap, fs, path::Path, sync::Arc};

/// Evaluator for `context_int_provider` / `context_float_provider` values.
pub struct Providers {
    ints: Arc<HashMap<String, Value>>,
    floats: Arc<HashMap<String, Value>>,
}
fn load_dir(
    dir: &Path,
    namespace: &str,
    kind: &str,
    overlay: &PackOverlay,
    out: &mut HashMap<String, Value>,
) {
    let Ok(folder) = horizon_world::json_folder::read(dir) else {
        return;
    };
    for file in &folder.files {
        if overlay.hides(namespace, &format!("{kind}/{}.json", file.name)) {
            continue;
        }
        if let Ok(bytes) = file.bytes()
            && let Ok(value) = serde_json::from_slice(bytes)
        {
            out.insert(format!("{namespace}:{}", file.name), value);
        }
    }
}
fn apply_overlay(kind: &str, overlay: &PackOverlay, out: &mut HashMap<String, Value>) {
    for (id, files) in overlay.kind(kind) {
        let Ok(value) = serde_json::from_slice::<Value>(PackOverlay::top(files)) else {
            continue;
        };
        out.insert(id.to_owned(), value);
    }
    out.retain(|id, value| overlay.conditions.allows_id(value, kind, id));
}
impl Providers {
    pub fn load(root: &Path) -> Self {
        Self::load_with_overlay(root, &PackOverlay::NONE)
    }
    /// Load context number providers from `root`'s data folders with `overlay`'s
    /// pack files, filters, and load conditions applied on top.
    pub fn load_with_overlay(root: &Path, overlay: &PackOverlay) -> Self {
        let mut ints = HashMap::new();
        let mut floats = HashMap::new();
        let mut namespaces: std::collections::BTreeSet<String> =
            std::iter::once("minecraft".to_owned())
                .chain(horizon_items::content_namespaces::namespaces(root))
                .collect();
        namespaces.extend(
            fs::read_dir(root.join("data"))
                .into_iter()
                .flatten()
                .flatten()
                .filter(|entry| entry.path().is_dir())
                .map(|entry| entry.file_name().to_string_lossy().into_owned()),
        );
        for namespace in namespaces {
            let data = root.join("data").join(&namespace);
            load_dir(
                &data.join("context_int_provider"),
                &namespace,
                "context_int_provider",
                overlay,
                &mut ints,
            );
            load_dir(
                &data.join("context_float_provider"),
                &namespace,
                "context_float_provider",
                overlay,
                &mut floats,
            );
        }
        apply_overlay("context_int_provider", overlay, &mut ints);
        apply_overlay("context_float_provider", overlay, &mut floats);
        Self {
            ints: Arc::new(ints),
            floats: Arc::new(floats),
        }
    }
    /// The int providers by id, shared with loot rolls.
    pub fn shared_ints(&self) -> Arc<HashMap<String, Value>> {
        self.ints.clone()
    }
    /// The float providers by id, shared with loot rolls.
    pub fn shared_floats(&self) -> Arc<HashMap<String, Value>> {
        self.floats.clone()
    }
    /// The accepted definitions used by provider evaluation, never a resource-file inventory.
    pub fn registry(&self, registry: &str) -> Option<&HashMap<String, Value>> {
        match registry {
            "minecraft:context_int_provider" => Some(&self.ints),
            "minecraft:context_float_provider" => Some(&self.floats),
            _ => None,
        }
    }
    fn eval(v: &Value, fast: bool, table: &HashMap<String, Value>, depth: u32) -> f64 {
        if depth > 16 {
            return 0.0;
        }
        match v {
            Value::Number(n) => n.as_f64().unwrap_or(0.0),
            Value::String(name) => table
                .get(name)
                .map_or(0.0, |v| Self::eval(v, fast, table, depth + 1)),
            Value::Object(o) => {
                let f =
                    |k: &str| Self::eval(o.get(k).unwrap_or(&Value::Null), fast, table, depth + 1);
                // Vanilla's n-ary providers carry an `inputs` array; the
                // binary ones carry `left`/`right`. A datapack override may
                // use either form, so fold `inputs` when present.
                let inputs: Vec<f64> = o
                    .get("inputs")
                    .and_then(Value::as_array)
                    .map(|items| {
                        items
                            .iter()
                            .map(|item| Self::eval(item, fast, table, depth + 1))
                            .collect()
                    })
                    .unwrap_or_default();
                let has_inputs = o.contains_key("inputs");
                match o.get("type").and_then(Value::as_str).unwrap_or("") {
                    "minecraft:div" => {
                        let r = f("right");
                        if r == 0.0 {
                            0.0
                        } else {
                            (f("left") / r).trunc()
                        }
                    }
                    "minecraft:mul" if has_inputs => inputs.iter().product(),
                    "minecraft:mul" => f("left") * f("right"),
                    "minecraft:add" | "minecraft:sum" if has_inputs => inputs.iter().sum(),
                    "minecraft:add" | "minecraft:sum" => f("left") + f("right"),
                    "minecraft:avg" if has_inputs && !inputs.is_empty() => {
                        inputs.iter().sum::<f64>() / inputs.len() as f64
                    }
                    "minecraft:max" if has_inputs && !inputs.is_empty() => {
                        inputs.iter().copied().fold(f64::MIN, f64::max)
                    }
                    "minecraft:min" if has_inputs && !inputs.is_empty() => {
                        inputs.iter().copied().fold(f64::MAX, f64::min)
                    }
                    "minecraft:sub" => f("left") - f("right"),
                    "minecraft:constant" => f("value"),
                    "minecraft:conditional" => {
                        // The only condition in the pinned data: block/fast_cooking.
                        let condition = o.get("condition").and_then(Value::as_str)
                            == Some("minecraft:block/fast_cooking");
                        if condition && fast {
                            f("on_true")
                        } else {
                            f("on_false")
                        }
                    }
                    _ => 0.0,
                }
            }
            _ => 0.0,
        }
    }
    /// The chance that a `compostable` layers provider adds a layer: the weight of its non-zero
    /// layers in the default distribution (the composter's empty-level case is left out), or its
    /// plain number / deterministic provider value clamped to `[0.0, 1.0]`.
    pub fn layer_chance(&self, v: &Value) -> f32 {
        let mut base = v;
        for _ in 0..16 {
            if let Some(name) = base.as_str() {
                if let Some(target) = self.ints.get(name) {
                    base = target;
                    continue;
                }
                break;
            }
            if let Some(default) = base.get("default") {
                base = default;
                continue;
            }
            break;
        }
        if let Some(n) = base.as_f64() {
            return (n as f32).clamp(0.0, 1.0);
        }
        if let Some(dist) = base.get("distribution").and_then(Value::as_array) {
            let weights: Vec<(f64, f64)> = dist
                .iter()
                .map(|e| {
                    (
                        e["data"].as_f64().unwrap_or(0.0),
                        e["weight"].as_f64().unwrap_or(0.0),
                    )
                })
                .collect();
            let total: f64 = weights.iter().map(|(_, w)| w).sum();
            if total <= 0.0 {
                return 0.0;
            }
            return (weights
                .iter()
                .filter(|(d, _)| *d > 0.0)
                .map(|(_, w)| w)
                .sum::<f64>()
                / total) as f32;
        }
        // Deterministic providers (`minecraft:constant`, `minecraft:add`, `minecraft:mul`,
        // etc., as a datapack override may use) evaluate to a layer count, matching the
        // composter's provider evaluation, clamped to a `[0.0, 1.0]` chance.
        (Self::eval(base, false, &self.ints, 0) as f32).clamp(0.0, 1.0)
    }
    /// A plain `context_int_provider` value or reference (no context conditions).
    pub fn int_value(&self, v: &Value) -> i32 {
        Self::eval(v, false, &self.ints, 0) as i32
    }
    /// A plain `context_float_provider` value or reference; `default` when absent.
    pub fn float_value(&self, v: &Value, default: f32) -> f32 {
        if v.is_null() {
            default
        } else {
            Self::eval(v, false, &self.floats, 0) as f32
        }
    }
    #[cfg(test)]
    pub fn empty() -> Self {
        Self {
            ints: Arc::default(),
            floats: Arc::default(),
        }
    }
    pub fn burn_time(&self, items: &Items, stack: &ItemStack, fast: bool) -> i32 {
        cooking_fuel(items, stack)
            .map_or(0, |(time, _)| Self::eval(&time, fast, &self.ints, 0) as i32)
    }
    pub fn speed(&self, items: &Items, stack: &ItemStack, fast: bool) -> f32 {
        cooking_fuel(items, stack).map_or(1.0, |(_, speed)| match speed {
            FuelSpeed::Literal(f) => f,
            FuelSpeed::Provider(v) => Self::eval(&v, fast, &self.floats, 0) as f32,
        })
    }
}

/// A `cooking_fuel` speed multiplier: a literal float, which may be non-finite
/// (`ResolvableFloat`'s `Codec.FLOAT` allows NaN and infinities, which JSON
/// cannot hold), or a provider value still to resolve.
#[derive(Clone, Debug, PartialEq)]
pub enum FuelSpeed {
    Literal(f32),
    Provider(Value),
}

/// `ItemStack.get(COOKING_FUEL)`: the stack's (burn_time, speed_multiplier) providers,
/// respecting component patches before falling back to the item's defaults.
pub fn cooking_fuel(items: &Items, stack: &ItemStack) -> Option<(Value, FuelSpeed)> {
    if let Some(data) = stack.data() {
        if data.other("!minecraft:cooking_fuel").is_some() {
            return None;
        }
        if let Some(own) = data.other("minecraft:cooking_fuel") {
            use horizon_core::nbt::Tag;
            fn provider(tag: &Tag) -> Option<Value> {
                match tag {
                    Tag::Byte(n) => Some(Value::from(*n)),
                    Tag::Short(n) => Some(Value::from(*n)),
                    Tag::Int(n) => Some(Value::from(*n)),
                    Tag::Long(n) => Some(Value::from(*n)),
                    // Named and structured providers remain supported.
                    other => horizon_core::json_nbt::tag_to_json(other).ok(),
                }
            }
            fn speed_provider(tag: &Tag) -> Option<FuelSpeed> {
                match tag {
                    Tag::Byte(n) => Some(FuelSpeed::Literal(f32::from(*n))),
                    Tag::Short(n) => Some(FuelSpeed::Literal(f32::from(*n))),
                    Tag::Int(n) => Some(FuelSpeed::Literal(*n as f32)),
                    Tag::Long(n) => Some(FuelSpeed::Literal(*n as f32)),
                    Tag::Float(bits) => Some(FuelSpeed::Literal(f32::from_bits(*bits))),
                    Tag::Double(bits) => Some(FuelSpeed::Literal(f64::from_bits(*bits) as f32)),
                    // Named and structured providers remain supported.
                    other => horizon_core::json_nbt::tag_to_json(other)
                        .ok()
                        .map(FuelSpeed::Provider),
                }
            }
            let burn = provider(own.get("burn_time")?)?;
            let speed = speed_provider(own.get("speed_multiplier")?)?;
            return Some((burn, speed));
        }
    }
    items
        .get(&stack.item)
        .and_then(|i| i.fuel.clone())
        .map(|(burn, speed)| (burn, FuelSpeed::Provider(speed)))
}

/// `ItemStack.get(COMPOSTABLE)`: the stack's `compostable.layers` provider,
/// respecting component patches before falling back to the item's default.
pub fn compostable_layers(items: &Items, stack: &ItemStack) -> Option<Value> {
    if let Some(data) = stack.data() {
        if data.other("!minecraft:compostable").is_some() {
            return None;
        }
        if let Some(own) = data.other("minecraft:compostable") {
            let layers = own.get("layers")?;
            let resolved = horizon_items::properties::resolvable::int(layers)?;
            return horizon_core::json_nbt::tag_to_json(&resolved.to_tag()).ok();
        }
    }
    items.get(&stack.item).and_then(|i| i.compostable.clone())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn a_compost_chance_is_the_weight_of_the_non_zero_layers() {
        let providers = Providers::empty();
        assert_eq!(providers.layer_chance(&json!(0.3)), 0.3);
        let layers = json!({"default": {"distribution": [
            {"data": 0, "weight": 1}, {"data": 1, "weight": 3}]}});
        assert_eq!(providers.layer_chance(&layers), 0.75);
        assert_eq!(providers.layer_chance(&json!("minecraft:missing")), 0.0);
        // A constant provider resolves to its value clamped to [0.0, 1.0], inline and by name.
        let constant = json!({"type": "minecraft:constant", "value": 1});
        assert_eq!(providers.layer_chance(&constant), 1.0);
        assert_eq!(
            providers.layer_chance(&json!({"type": "minecraft:constant", "value": 2})),
            1.0
        );
        assert_eq!(
            providers.layer_chance(&json!({"type": "minecraft:constant", "value": -1})),
            0.0
        );
        // Deterministic arithmetic providers evaluate and clamp to [0.0, 1.0].
        let add_one = json!({"type": "minecraft:add", "inputs": [1, 0]});
        assert_eq!(providers.layer_chance(&add_one), 1.0);
        assert_eq!(
            providers.layer_chance(&json!({"type": "minecraft:sub", "left": 1, "right": 1})),
            0.0
        );
        let named = Providers {
            ints: HashMap::from([
                ("test:layers/one".to_owned(), constant),
                ("test:layers/add_one".to_owned(), add_one),
            ])
            .into(),
            floats: Arc::default(),
        };
        assert_eq!(named.layer_chance(&json!("test:layers/one")), 1.0);
        assert_eq!(named.layer_chance(&json!("test:layers/add_one")), 1.0);
    }

    #[test]
    fn a_burn_time_is_the_provider_resolved() {
        let providers = Providers::empty();
        assert_eq!(providers.int_value(&json!(200)), 200);
        let sum = json!({"type": "minecraft:add", "left": 100, "right": 50});
        assert_eq!(providers.int_value(&sum), 150);
        // The n-ary `inputs` form a datapack override uses folds every input.
        let inputs_add = json!({"type": "minecraft:add", "inputs": [100, 200]});
        assert_eq!(providers.int_value(&inputs_add), 300);
        let inputs_mul = json!({"type": "minecraft:mul", "inputs": [2, 3, 4]});
        assert_eq!(providers.int_value(&inputs_mul), 24);
        let inputs_avg = json!({"type": "minecraft:avg", "inputs": [10, 20, 60]});
        assert_eq!(providers.int_value(&inputs_avg), 30);
    }

    #[test]
    fn registry_reads_share_accepted_names_with_provider_evaluation() {
        let root = std::env::temp_dir().join(format!(
            "horizon-provider-entries-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos(),
        ));
        let folder = root.join("data/example/context_int_provider/sub");
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::write(folder.join("value.json"), "17").unwrap();
        std::fs::write(folder.join("invalid.json"), "{").unwrap();
        let providers = Providers::load(&root);
        let table = providers
            .registry("minecraft:context_int_provider")
            .unwrap();
        assert_eq!(table.len(), 1);
        assert_eq!(table.get("example:sub/value"), Some(&json!(17)));
        assert!(!table.contains_key("example:sub/invalid"));
        assert_eq!(providers.int_value(&json!("example:sub/value")), 17);
        assert!(providers.registry("example:unknown").is_none());
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn overlay_overrides_adds_and_filters_root_providers() {
        let root = std::env::temp_dir().join(format!(
            "horizon-provider-overlay-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos(),
        ));
        let int_dir = root.join("data/minecraft/context_int_provider/fuel");
        let float_dir = root.join("data/minecraft/context_float_provider/fuel");
        std::fs::create_dir_all(&int_dir).unwrap();
        std::fs::create_dir_all(&float_dir).unwrap();
        std::fs::write(int_dir.join("burn.json"), "200").unwrap();
        std::fs::write(int_dir.join("hidden.json"), "99").unwrap();
        std::fs::write(float_dir.join("speed.json"), "1.0").unwrap();

        let root_only = Providers::load(&root);
        assert_eq!(root_only.int_value(&json!("minecraft:fuel/burn")), 200);
        assert_eq!(root_only.int_value(&json!("minecraft:fuel/hidden")), 99);
        assert_eq!(
            root_only.float_value(&json!("minecraft:fuel/speed"), 0.0),
            1.0
        );

        let files = vec![
            (
                "context_int_provider/minecraft:fuel/burn".to_owned(),
                vec![b"300".to_vec(), b"640".to_vec()],
            ),
            (
                "context_int_provider/demo:extra".to_owned(),
                vec![b"5".to_vec()],
            ),
            (
                "context_float_provider/minecraft:fuel/speed".to_owned(),
                vec![b"8.0".to_vec()],
            ),
        ];
        let filter = horizon_world::pack_filter::PackFilter::from_meta(
            "test",
            &json!({"filter":{"block":[{"namespace":"minecraft","path":"context_int_provider/fuel/hidden\\.json"}]}}),
        )
        .unwrap();
        let hidden = [filter];
        let overlay = PackOverlay {
            files: &files,
            conditions: PackOverlay::NONE.conditions,
            hidden: &hidden,
        };
        let overlaid = Providers::load_with_overlay(&root, &overlay);
        assert_eq!(overlaid.int_value(&json!("minecraft:fuel/burn")), 640);
        assert_eq!(overlaid.int_value(&json!("demo:extra")), 5);
        assert_eq!(overlaid.int_value(&json!("minecraft:fuel/hidden")), 0);
        assert!(
            !overlaid
                .registry("minecraft:context_int_provider")
                .unwrap()
                .contains_key("minecraft:fuel/hidden")
        );
        assert_eq!(
            overlaid.float_value(&json!("minecraft:fuel/speed"), 0.0),
            8.0
        );
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn world_pack_providers_drive_brewing_and_component_reads() {
        use crate::brewing::{Brewing, BrewingStand};
        use crate::datapack::{DataPack, DataStore};

        let scratch = std::env::temp_dir().join(format!(
            "horizon-world-pack-providers-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos(),
        ));
        let root = scratch.join("root");
        let root_int = root.join("data/minecraft/context_int_provider");
        let root_float = root.join("data/minecraft/context_float_provider");
        let root_brew = root.join("data/minecraft/recipe/brewing");
        std::fs::create_dir_all(root_int.join("brewing")).unwrap();
        std::fs::create_dir_all(root_int.join("cooking")).unwrap();
        std::fs::create_dir_all(root_int.join("compostable")).unwrap();
        std::fs::create_dir_all(root_float.join("brewing")).unwrap();
        std::fs::create_dir_all(&root_brew).unwrap();
        std::fs::write(root_int.join("brewing/uses_default.json"), "20").unwrap();
        std::fs::write(root_float.join("brewing/speed_default.json"), "1.0").unwrap();
        std::fs::write(root_int.join("cooking/time_coal.json"), "1600").unwrap();
        std::fs::write(root_int.join("compostable/medium.json"), "0.65").unwrap();
        std::fs::write(
            root_brew.join("awkward.json"),
            r#"{"type":"minecraft:brewing","input":{"item":"minecraft:potion","components":{"minecraft:potion_contents":{"potion":"minecraft:water"}}},"reagent":{"item":"minecraft:nether_wart"},"output":{"id":"minecraft:potion","components":{"minecraft:potion_contents":{"potion":"minecraft:awkward"}}}}"#,
        )
        .unwrap();

        let pack_dir = scratch.join("pack");
        let pack_int = pack_dir.join("data/minecraft/context_int_provider");
        let pack_float = pack_dir.join("data/minecraft/context_float_provider");
        std::fs::create_dir_all(pack_int.join("brewing")).unwrap();
        std::fs::create_dir_all(pack_int.join("cooking")).unwrap();
        std::fs::create_dir_all(pack_int.join("compostable")).unwrap();
        std::fs::create_dir_all(pack_float.join("brewing")).unwrap();
        std::fs::write(
            pack_dir.join("pack.mcmeta"),
            r#"{"pack":{"description":"world providers"}}"#,
        )
        .unwrap();
        std::fs::write(pack_int.join("brewing/uses_default.json"), "5").unwrap();
        std::fs::write(pack_float.join("brewing/speed_default.json"), "8.0").unwrap();
        std::fs::write(pack_int.join("cooking/time_coal.json"), "640").unwrap();
        std::fs::write(pack_int.join("compostable/medium.json"), "0.25").unwrap();

        let pack = DataPack::from_source(
            "file/world_providers".into(),
            horizon_assets::resource_source::ResourceSource::directory(pack_dir),
        );
        let store = DataStore::load(&[&pack]);
        let files: Vec<_> = store.files.into_iter().collect();
        let overlay = PackOverlay::new(&files);

        // Root-only fallback before a world opens.
        let root_providers = Providers::load(&root);
        assert_eq!(
            root_providers.int_value(&json!("minecraft:cooking/time_coal")),
            1600
        );
        assert_eq!(
            root_providers.layer_chance(&json!("minecraft:compostable/medium")),
            0.65
        );

        // Overlaid world providers override component and brewing fuel providers.
        let world_providers = Providers::load_with_overlay(&root, &overlay);
        assert_eq!(
            world_providers.int_value(&json!("minecraft:cooking/time_coal")),
            640
        );
        assert_eq!(
            world_providers.layer_chance(&json!("minecraft:compostable/medium")),
            0.25
        );

        let mut items = Items::empty();
        std::sync::Arc::make_mut(&mut items.items).insert(
            "minecraft:blaze_powder".into(),
            crate::items::ItemInfo {
                brewing_fuel: Some((
                    json!("minecraft:brewing/uses_default"),
                    json!("minecraft:brewing/speed_default"),
                )),
                ..Default::default()
            },
        );
        let brewing = Brewing::load(&root, &items, &PackOverlay::NONE);
        let mut stand = BrewingStand {
            items: [
                Some(ItemStack::new("minecraft:potion", 1).with_potion("minecraft:water")),
                None,
                None,
                Some(ItemStack::new("minecraft:nether_wart", 1)),
                Some(ItemStack::new("minecraft:blaze_powder", 1)),
            ],
            brew_time: 0,
            total_brew_time: 400,
            fuel: 0,
            total_fuel: 20,
            speed: 1.0,
            ingredient: None,
            last_bottles: None,
        };
        let (_, due) = stand.tick_to_brew(&brewing, &items, &world_providers, &|_| None);
        assert!(!due);
        assert_eq!(stand.total_fuel, 5);
        assert_eq!(stand.fuel, 4);
        assert_eq!(stand.speed, 8.0);
        assert_eq!(stand.brew_time, 50);

        for _ in 0..49 {
            let (_, due) = stand.tick_to_brew(&brewing, &items, &world_providers, &|_| None);
            assert!(!due);
        }
        assert_eq!(stand.brew_time, 1);
        let (_, due) = stand.tick_to_brew(&brewing, &items, &world_providers, &|_| None);
        assert!(due);
        assert_eq!(stand.brew_time, 0);

        std::fs::remove_dir_all(scratch).unwrap();
    }

    #[test]
    fn stack_compostable_governs_layers_before_the_item_default() {
        use horizon_core::nbt::Tag;
        let mut items = Items::empty();
        std::sync::Arc::make_mut(&mut items.items).insert(
            "minecraft:wheat_seeds".into(),
            crate::items::ItemInfo {
                compostable: Some(json!("minecraft:compostable/medium")),
                ..Default::default()
            },
        );
        let stack_with = |id: &str, layers: Tag| {
            let mut stack = ItemStack::new(id, 1);
            stack.data_mut().set_loot_component(
                "minecraft:compostable",
                &Some(Tag::compound([("layers", layers)])),
            );
            stack
        };

        // No patch: the item's default `compostable` layers provider applies.
        assert_eq!(
            compostable_layers(&items, &ItemStack::new("minecraft:wheat_seeds", 1)),
            Some(json!("minecraft:compostable/medium"))
        );
        assert_eq!(
            compostable_layers(&items, &ItemStack::new("minecraft:stick", 1)),
            None
        );

        // `[!compostable]` removes the component even on a compostable item.
        let mut removed = ItemStack::new("minecraft:wheat_seeds", 1);
        removed.data_mut().set_other(
            "!minecraft:compostable",
            Some(Tag::Compound(Default::default())),
        );
        assert_eq!(compostable_layers(&items, &removed), None);

        // `stick[compostable={layers:3}]` adds a non-compostable item at 3 layers.
        assert_eq!(
            compostable_layers(&items, &stack_with("minecraft:stick", Tag::Int(3))),
            Some(json!(3))
        );
        // An override replaces the item's default (both a constant and a named provider).
        assert_eq!(
            compostable_layers(&items, &stack_with("minecraft:wheat_seeds", Tag::Byte(0))),
            Some(json!(0))
        );
        assert_eq!(
            compostable_layers(
                &items,
                &stack_with(
                    "minecraft:wheat_seeds",
                    Tag::String("minecraft:compostable/always_add_one".into()),
                ),
            ),
            Some(json!("minecraft:compostable/always_add_one"))
        );

        // A malformed stack `compostable` value is not compostable, not the item default.
        let mut malformed = ItemStack::new("minecraft:wheat_seeds", 1);
        malformed.data_mut().set_loot_component(
            "minecraft:compostable",
            &Some(Tag::compound([("other", Tag::Int(1))])),
        );
        assert_eq!(compostable_layers(&items, &malformed), None);
    }

    #[test]
    fn stack_cooking_fuel_governs_burn_time_and_speed() {
        use horizon_core::nbt::Tag;
        let mut items = Items::empty();
        std::sync::Arc::make_mut(&mut items.items).insert(
            "test:coal".into(),
            crate::items::ItemInfo {
                fuel: Some((json!(200), json!(1.0))),
                ..Default::default()
            },
        );
        let providers = Providers {
            ints: HashMap::from([("test:burn".to_owned(), json!(42))]).into(),
            floats: HashMap::from([("test:speed".to_owned(), json!(2.5))]).into(),
        };
        let patched = |id: &str, burn: Tag, speed: Tag| {
            let mut stack = ItemStack::new(id, 1);
            stack.data_mut().set_loot_component(
                "minecraft:cooking_fuel",
                &Some(Tag::compound([
                    ("burn_time", burn),
                    ("speed_multiplier", speed),
                ])),
            );
            stack
        };
        let removed = |id: &str| {
            let mut stack = ItemStack::new(id, 1);
            stack.data_mut().set_other(
                "!minecraft:cooking_fuel",
                Some(Tag::Compound(Default::default())),
            );
            stack
        };
        // The type default stands where the stack carries no patch.
        let plain = ItemStack::new("test:coal", 1);
        assert_eq!(
            cooking_fuel(&items, &plain),
            Some((json!(200), FuelSpeed::Provider(json!(1.0))))
        );
        assert_eq!(providers.burn_time(&items, &plain, false), 200);
        assert_eq!(providers.speed(&items, &plain, false), 1.0);
        // A replaced component wins over the default.
        let replaced = patched("test:coal", Tag::Int(37), Tag::Float(0.5_f32.to_bits()));
        assert_eq!(providers.burn_time(&items, &replaced, false), 37);
        assert_eq!(providers.speed(&items, &replaced, false), 0.5);
        // Provider names in a patch resolve through the providers, as defaults do.
        let reference = patched(
            "test:coal",
            Tag::String("test:burn".into()),
            Tag::String("test:speed".into()),
        );
        assert_eq!(providers.burn_time(&items, &reference, false), 42);
        assert_eq!(providers.speed(&items, &reference, false), 2.5);
        // A removed component means no fuel at all, whatever the type carries.
        let removed = removed("test:coal");
        assert_eq!(cooking_fuel(&items, &removed), None);
        assert_eq!(providers.burn_time(&items, &removed, false), 0);
        assert_eq!(providers.speed(&items, &removed, false), 1.0);
        // An added component makes a non-fuel item burn.
        let added = patched("test:stone", Tag::Int(55), Tag::Float(1.0_f32.to_bits()));
        assert_eq!(providers.burn_time(&items, &added, false), 55);
        assert_eq!(cooking_fuel(&items, &ItemStack::new("test:stone", 1)), None);
        // A malformed patch is no fuel, not the type default (as `brewing_fuel`).
        let mut malformed = ItemStack::new("test:coal", 1);
        malformed.data_mut().set_loot_component(
            "minecraft:cooking_fuel",
            &Some(Tag::compound([("burn_time", Tag::Int(10))])),
        );
        assert_eq!(cooking_fuel(&items, &malformed), None);
        // Non-finite literal speeds stay valid fuel: `Codec.FLOAT` permits
        // NaN and infinities, which JSON (and `tag_to_json`) cannot hold.
        let nan = patched("test:stone", Tag::Int(55), Tag::Float(f32::NAN.to_bits()));
        assert!(matches!(
            cooking_fuel(&items, &nan),
            Some((_, FuelSpeed::Literal(f))) if f.is_nan()
        ));
        assert_eq!(providers.burn_time(&items, &nan, false), 55);
        assert!(providers.speed(&items, &nan, false).is_nan());
        let inf = patched(
            "test:stone",
            Tag::Int(55),
            Tag::Double(f64::INFINITY.to_bits()),
        );
        assert_eq!(providers.speed(&items, &inf, false), f32::INFINITY);
        let neg_inf = patched(
            "test:stone",
            Tag::Int(55),
            Tag::Float(f32::NEG_INFINITY.to_bits()),
        );
        assert_eq!(providers.speed(&items, &neg_inf, false), f32::NEG_INFINITY);
    }
}
