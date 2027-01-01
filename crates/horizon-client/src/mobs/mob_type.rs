//! Mob type definitions (`MobType`) and resource-pack catalog loading (`MobTypes`).
use super::{
    Anim, Brain, EntityModelDocument, Part, Species, entity_sounds, finalize, flags::Flags, model,
    raider, riders, species, sulfur_cube,
};
use serde_json::Value;
use std::{collections::HashMap, fs, path::Path, sync::Arc};

#[derive(Clone, Debug)]
pub struct MobType {
    /// Resolved content renderer shadow; vanilla uses its normal table.
    pub shadow: Option<(f32, f32)>,
    pub id: String,
    pub species: Species,
    pub width: f64,
    pub height: f64,
    pub eye_height: f64,
    pub category: String,
    pub max_health: f32,
    pub speed: f64,
    pub flying_speed: f64,
    pub attack_damage: f32,
    pub attack_knockback: f64,
    pub follow_range: f64,
    pub step_height: f64,
    pub armor: f32,
    pub armor_toughness: f32,
    pub knockback_resistance: f64,
    pub jump_strength: f64,
    /// The type's `spawn_reinforcements` default, as its attribute row gives
    /// it (0 where the row has none): the value a fresh mob's cached
    /// attribute starts from, read here instead of hashing into
    /// [`Self::attributes`] on every construction.
    pub spawn_reinforcements: f64,
    /// Every default attribute value of the type (`entity-types.json`). Fx-hashed: every mob's
    /// snapshot reads from it, twice a tick for a ticking one.
    pub attributes: Arc<crate::fast_hash::FxHashMap<String, f64>>,
    /// Item defaults used when loading inventory-bearing mobs before a Game exists.
    pub item_stack_limits: Arc<HashMap<String, u32>>,
    /// The bounds `finalize`'s attribute record clamps to, from the catalog.
    pub attribute_bounds: finalize::AttrBounds,
    pub gravity: f64,
    pub safe_fall_distance: f64,
    pub fall_damage_multiplier: f64,
    pub water_efficiency: f64,
    pub water_slowdown: f32,
    /// Air speed for travelFlying mobs (ghast 0.02, phantom 0.2).
    pub air_speed: f32,
    pub baby_scale: f64,
    /// A content type with `baby: true`: `is_baby()` is always true.
    pub always_baby: bool,
    /// A content type's `experience_multiplier`; 1.0 when omitted.
    pub experience_multiplier: f64,
    pub head_rot_speed: f32,
    pub max_head_x_rot: f32,
    pub max_head_y_rot: f32,
    pub ambient_interval: i32,
    pub flags: Flags,
    pub model: Arc<Part>,
    /// Every baked layer of this entity's models keyed by `model#layer`
    /// (e.g. `sheep#wool`, `zombie_baby#main`).
    pub layers: crate::fast_hash::FxHashMap<String, Arc<Part>>,
    pub texture: String,
    pub brain: Brain,
    pub anim: Anim,
    pub sounds: [&'static str; 3],
    pub sound_overrides: entity_sounds::Sounds,
    /// Animal.isFood items (resolved from the item tag).
    pub food: Arc<[String]>,
    /// TemptGoal items when they differ from the food.
    pub tempt: Arc<[String]>,
    pub passenger_attachments: Vec<[f32; 3]>,
}
impl MobType {
    pub fn inventory_stack_limit(&self, stack: &crate::items::ItemStack) -> u32 {
        stack
            .data()
            .and_then(|d| d.other("minecraft:max_stack_size"))
            .and_then(|t| match t {
                horizon_core::nbt::Tag::Int(n) => u32::try_from(*n).ok(),
                _ => None,
            })
            .unwrap_or_else(|| {
                self.item_stack_limits
                    .get(stack.item.as_ref())
                    .copied()
                    .unwrap_or(64)
            })
    }

    pub fn layer(&self, key: &str) -> Option<&Arc<Part>> {
        self.layers.get(key)
    }
    /// `instanceof Enemy` for the type's mobs. The zombie horse, camel husk and zombie nautilus
    /// are in the monster category but extend `Animal`/`AbstractNautilus`, and the sulfur cube
    /// extends `AbstractCubeMob` without `Enemy`, as the slime and magma cube add it: none of
    /// them implements `Enemy`.
    pub fn is_enemy(&self) -> bool {
        self.category == "monster"
            && !matches!(
                self.species,
                Species::ZombieHorse
                    | Species::CamelHusk
                    | Species::ZombieNautilus
                    | Species::SulfurCube
            )
    }
}
/// Each type's default attribute values, parsed exactly (serde_json's
/// default float parsing can miss the nearest double by one ulp).
pub(crate) fn exact_attributes(bytes: &[u8]) -> HashMap<String, HashMap<String, f64>> {
    use serde_json::value::RawValue;
    type Raw = HashMap<String, Box<RawValue>>;
    let Ok(types) = serde_json::from_slice::<Raw>(bytes) else {
        return HashMap::new();
    };
    types
        .into_iter()
        .filter_map(|(id, t)| {
            let t: Raw = serde_json::from_str(t.get()).ok()?;
            let attrs: Raw = serde_json::from_str(t.get("attributes")?.get()).ok()?;
            let values = attrs
                .into_iter()
                .filter_map(|(k, v)| v.get().trim().parse::<f64>().ok().map(|v| (k, v)))
                .collect();
            Some((id, values))
        })
        .collect()
}

/// The models that draw with `RenderTypes::entityCutoutCull`.
fn culls_back_faces(key: &str) -> bool {
    matches!(key, "minecraft:bat#main" | "minecraft:turtle_baby#main")
}

pub struct MobTypes {
    pub types: HashMap<String, MobType>,
    /// Content additions in registry order, one list per regular wave and
    /// a separate list for bonus waves.
    pub raid_waves: [Vec<(String, u8)>; 8],
}
impl MobTypes {
    /// The types with the attribute catalog of the same resources
    /// (`attributes.json`), for a caller without the game's own.
    pub fn load(root: &Path) -> crate::Result<Self> {
        Self::load_with_models(root, true, None, None, &Self::root_catalog(root)?)
    }

    /// Load client mob data using defaults already decoded by the resource
    /// bootstrap. This avoids decoding `items.json` a second time for Allay
    /// inventory limits.
    pub fn load_with_defaults(
        root: &Path,
        defaults: &horizon_world::item_defaults::Defaults,
        attributes: &horizon_world::attributes::entity::Catalog,
    ) -> crate::Result<Self> {
        Self::load_with_models(root, true, None, Some(defaults), attributes)
    }

    /// The dedicated server needs entity facts and AI, but never their render
    /// geometry. Keep one empty part for the fields shared with the client
    /// rather than parsing and retaining every entity-model layer.
    pub fn load_for_server(
        root: &Path,
        attributes: &horizon_world::attributes::entity::Catalog,
    ) -> crate::Result<Self> {
        Self::load_with_models(root, false, None, None, attributes)
    }

    /// The client startup already parsed `entity-models.json` for the handoff
    /// and the other model loaders; read the model layers from that copy.
    pub fn load_with_document(root: &Path, document: &EntityModelDocument) -> crate::Result<Self> {
        Self::load_with_models(root, true, Some(document), None, &Self::root_catalog(root)?)
    }

    /// The client startup already has the entity model document, the item
    /// defaults and the attribute catalog. Reuse them instead of decoding
    /// their files again.
    pub fn load_with_document_and_defaults(
        root: &Path,
        document: &EntityModelDocument,
        defaults: &horizon_world::item_defaults::Defaults,
        attributes: &horizon_world::attributes::entity::Catalog,
    ) -> crate::Result<Self> {
        Self::load_with_models(root, true, Some(document), Some(defaults), attributes)
    }

    pub(crate) fn root_catalog(
        root: &Path,
    ) -> crate::Result<horizon_world::attributes::entity::Catalog> {
        let json = horizon_world::json_file::read(&root.join("attributes.json"))?;
        Ok(horizon_world::attributes::entity::Catalog::from_json(
            &json,
        )?)
    }

    /// `attributes`: the catalog whose bounds the types' mobs clamp to.
    fn load_with_models(
        root: &Path,
        models_needed: bool,
        document: Option<&EntityModelDocument>,
        item_defaults: Option<&horizon_world::item_defaults::Defaults>,
        attributes: &horizon_world::attributes::entity::Catalog,
    ) -> crate::Result<Self> {
        let attribute_bounds = finalize::AttrBounds::of(attributes);
        let bytes = fs::read(root.join("entity-types.json"))?;
        let types: Value = serde_json::from_slice(&bytes)?;
        let exact = exact_attributes(&bytes);
        let models = models_needed
            .then(|| -> crate::Result<EntityModelDocument> {
                match document {
                    Some(document) => Ok(document.clone()),
                    None => EntityModelDocument::load(root),
                }
            })
            .transpose()?;
        let entity_type_tags =
            crate::items::load_tags(root, "entity_type", &horizon_world::loot::PackOverlay::NONE)?;
        let empty_model = Arc::new(Part::parse("root", &Value::Null));
        let item_tags =
            crate::items::load_tags(root, "item", &horizon_world::loot::PackOverlay::NONE)
                .unwrap_or_default();
        sulfur_cube::load_archetype_items(&item_tags);
        let tag = |name: &str| -> Arc<[String]> {
            let mut v: Vec<String> = item_tags
                .get(&format!("minecraft:{name}"))
                .into_iter()
                .flatten()
                .cloned()
                .collect();
            v.sort();
            v.into()
        };
        // The Allay's InventoryCarrier loading needs item limits before a
        // Game exists. Other mob-only resource sets need no item data.
        let item_stack_limits: Arc<HashMap<String, u32>> = if types.get("minecraft:allay").is_some()
        {
            match item_defaults {
                Some(items) => Arc::new(
                    items
                        .iter()
                        .map(|(id, components)| {
                            (
                                id.clone(),
                                components["minecraft:max_stack_size"]
                                    .as_u64()
                                    .unwrap_or(64) as u32,
                            )
                        })
                        .collect(),
                ),
                None => {
                    let items: HashMap<String, Value> =
                        serde_json::from_slice(&fs::read(root.join("items.json"))?)?;
                    Arc::new(
                        items
                            .into_iter()
                            .map(|(id, components)| {
                                (
                                    id,
                                    components["minecraft:max_stack_size"]
                                        .as_u64()
                                        .unwrap_or(64) as u32,
                                )
                            })
                            .collect(),
                    )
                }
            }
        } else {
            Arc::new(HashMap::new())
        };
        let mut out = HashMap::new();
        let mut raid_waves: [Vec<(String, u8)>; 8] = Default::default();
        // A content mod's living type copies its template's mob under its own id.
        let mod_types = types
            .as_object()
            .into_iter()
            .flatten()
            .filter_map(|(id, row)| {
                let template = row["template"].as_str()?.strip_prefix("minecraft:")?;
                let def = species::ALL.iter().find(|d| d.name == template)?;
                Some((id.clone(), def))
            });
        let vanilla = species::ALL
            .iter()
            .map(|def| (format!("minecraft:{}", def.name), def));
        for (id, def) in vanilla.chain(mod_types) {
            let t = &types[&id];
            if t.is_null() {
                continue;
            }
            let model_key = format!("minecraft:{}", def.model);
            let model = models
                .as_ref()
                .and_then(|models| models.value().get(&model_key));
            if models_needed && model.is_none() {
                continue;
            }
            let defaults = exact.get(&id).cloned().unwrap_or_default();
            let fields = MobType::catalog_fields(&defaults, attributes);
            let mut layers = crate::fast_hash::FxHashMap::default();
            if let Some(all) = models.as_ref().and_then(|m| m.value().as_object()) {
                for prefix in def.layer_prefixes() {
                    let start = format!("minecraft:{prefix}#");
                    for (k, v) in all.iter().filter(|(k, _)| k.starts_with(&start)) {
                        let mut part = Part::parse("root", v);
                        if culls_back_faces(k) {
                            part.set_cull_back();
                        }
                        if model::bends_limbs(k) {
                            part.split_limbs();
                        }
                        layers.insert(
                            k.trim_start_matches("minecraft:").to_owned(),
                            Arc::new(part),
                        );
                    }
                }
            }
            let category = t["category"].as_str().unwrap_or("creature").to_owned();
            let mut flags = def.flags(t["fire_immune"].as_bool().unwrap_or(false));
            if let Some(members) = entity_type_tags.get("minecraft:fall_damage_immune") {
                flags.fall_immune = members.contains(&id)
                    || !id.starts_with("minecraft:")
                        && members.contains(&format!("minecraft:{}", def.name));
            }
            flags.powder_snow_walkable = entity_type_tags
                .get("minecraft:powder_snow_walkable_mobs")
                .is_some_and(|members| members.contains(&id));
            flags.no_anger_from_wind_charge = entity_type_tags
                .get("minecraft:no_anger_from_wind_charge")
                .is_some_and(|members| members.contains(&id));
            flags.cannot_be_dismounted_by_item_usage = entity_type_tags
                .get("minecraft:cannot_be_dismounted_by_item_usage")
                .is_some_and(|members| members.contains(&id));
            flags.apply_overrides(t);
            let passenger_attachments =
                riders::parse_passenger_attachments(&t["passenger_attachments"]);
            let sound_overrides = entity_sounds::Sounds::load(&id, t)?;
            if let Some(waves) = t.get("raid_waves") {
                let counts: [u8; 8] = serde_json::from_value(waves.clone())?;
                if !raider::is_raider(def.species) || t.get("template").is_none() {
                    return Err(format!("{id}: raid_waves requires a Raider template").into());
                }
                for (entries, count) in raid_waves.iter_mut().zip(counts) {
                    if count != 0 {
                        entries.push((id.clone(), count));
                    }
                }
            }
            let ambient_interval = sound_overrides
                .ambient_interval
                .unwrap_or_else(|| def.ambient_interval());
            out.insert(
                id.clone(),
                MobType {
                    shadow: crate::shadows::content_shadow(t),
                    species: def.species,
                    item_stack_limits: item_stack_limits.clone(),
                    attribute_bounds,
                    width: t["width"].as_f64().unwrap_or(0.6),
                    height: t["height"].as_f64().unwrap_or(1.8),
                    eye_height: t["eye_height"].as_f64().unwrap_or(1.6),
                    max_health: fields.max_health,
                    speed: fields.speed,
                    flying_speed: fields.flying_speed,
                    attack_damage: fields.attack_damage,
                    attack_knockback: fields.attack_knockback,
                    follow_range: fields.follow_range,
                    step_height: fields.step_height,
                    armor: fields.armor,
                    armor_toughness: fields.armor_toughness,
                    knockback_resistance: fields.knockback_resistance,
                    jump_strength: fields.jump_strength,
                    spawn_reinforcements: defaults
                        .get("minecraft:spawn_reinforcements")
                        .copied()
                        .unwrap_or(0.0),
                    attributes: Arc::new(defaults.clone().into_iter().collect()),
                    gravity: fields.gravity,
                    safe_fall_distance: fields.safe_fall_distance,
                    fall_damage_multiplier: fields.fall_damage_multiplier,
                    water_efficiency: fields.water_efficiency,
                    water_slowdown: def.water_slowdown(),
                    air_speed: def.air_speed(),
                    baby_scale: def.baby_scale(),
                    always_baby: t["baby"].as_bool().unwrap_or(false),
                    experience_multiplier: t["experience_multiplier"].as_f64().unwrap_or(1.0),
                    head_rot_speed: def.head_rot_speed(),
                    max_head_x_rot: def.max_head_x_rot(),
                    max_head_y_rot: def.max_head_y_rot(),
                    ambient_interval,
                    flags,
                    model: model.map_or_else(
                        || empty_model.clone(),
                        |model| {
                            Arc::new({
                                let mut part = Part::parse("root", model);
                                if culls_back_faces(&model_key) {
                                    part.set_cull_back();
                                }
                                if model::bends_limbs(&model_key) {
                                    part.split_limbs();
                                }
                                part
                            })
                        },
                    ),
                    layers,
                    texture: def.texture.to_owned(),
                    brain: def.brain(),
                    anim: def.anim,
                    sounds: def.sounds,
                    sound_overrides,
                    food: def.food_tag().map_or_else(|| Arc::from(Vec::new()), tag),
                    tempt: def
                        .tempt_tag()
                        .or(def.food_tag())
                        .map_or_else(|| Arc::from(Vec::new()), tag),
                    passenger_attachments,
                    category,
                    id,
                },
            );
        }
        for entries in &mut raid_waves {
            entries.sort_unstable();
        }
        Ok(Self {
            types: out,
            raid_waves,
        })
    }
}
