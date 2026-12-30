//! The ordered behavior lists shared by the world registry and inline item components.
use crate::{
    block_transform::Transformers,
    items::Items,
    lan::data::world::{Definitions, Refused},
};
use horizon_client_core::identifier::parse_identifier;
use horizon_core::nbt::Tag;
use horizon_world::{loot::PackOverlay, worldgen::value_provider::FloatProvider};
use serde_json::Value;
use std::{collections::HashMap, path::Path, sync::Arc};

pub type Behaviors = HashMap<String, Arc<[Behavior]>>;

/// The prepared registry for standalone probes and pre-world resources.
pub fn load(root: &Path) -> Result<Behaviors, String> {
    crate::lan::data::world::read(root, &PackOverlay::NONE, "dispense_behavior")?
        .into_iter()
        .map(|(id, list, _)| Ok((id, decode(&list)?.into())))
        .collect()
}

/// Resolve the registry holders in every method before publishing a world's lists.
pub fn bind(
    files: &Definitions,
    items: &Items,
    transformers: &Transformers,
) -> Result<Behaviors, Refused> {
    files
        .entries("dispense_behavior")
        .map(|(id, value)| {
            let refuse = |why| Refused::new("dispense_behavior", id, why);
            let methods = decode(value).map_err(refuse)?;
            check_references(&methods, items, transformers).map_err(refuse)?;
            Ok((id.to_owned(), methods.into()))
        })
        .collect()
}

pub fn check_references(
    methods: &[Behavior],
    items: &Items,
    transformers: &Transformers,
) -> Result<(), String> {
    for (registry, id) in methods.iter().filter_map(Behavior::reference) {
        let known = match registry {
            "minecraft:block_transformer" => transformers.contains(id),
            _ => items
                .component_registry
                .ids(registry)
                .iter()
                .any(|s| s == id),
        };
        if !known {
            return Err(format!("unknown {registry} {id}"));
        }
    }
    Ok(())
}

#[derive(Clone, Debug)]
pub enum Behavior {
    BrushArmadillo,
    ChargeRespawnAnchor,
    ConvertToMud,
    DropItem,
    EmptyBucket,
    Equip,
    EquipChest,
    EquipSulfurCube,
    FillBottle,
    FillBucket,
    GrowPlant,
    Ignite,
    InsertIntoContainer,
    PlaceArmorStand,
    PlaceBoat,
    PlaceMinecart,
    PlaceBlock,
    Shear,
    ShootProjectile(Projectile),
    SpawnGolemFromCarvedPumpkin,
    SpawnMob,
    SpawnTnt,
    SpawnWitherFromWitherSkeletonSkull,
    TransformBlock(String),
}

#[derive(Clone, Debug)]
pub struct Projectile {
    pub offset: [f64; 3],
    pub scale: f64,
    pub uncertainty: f32,
    pub power: f32,
    pub sound: Option<Sound>,
}

#[derive(Clone, Debug)]
pub struct Sound {
    pub id: String,
    pub named: bool,
    pub fixed_range: Option<f32>,
    pub volume: FloatProvider,
    pub pitch: FloatProvider,
}

impl Behavior {
    /// Registry holders that must resolve before a list can be used or sent.
    /// A sound defined inline can name an unregistered sound file.
    pub fn reference(&self) -> Option<(&'static str, &str)> {
        match self {
            Self::TransformBlock(id) => Some(("minecraft:block_transformer", id)),
            Self::ShootProjectile(shot) => shot
                .sound
                .as_ref()
                .filter(|sound| sound.named)
                .map(|sound| ("minecraft:sound_event", sound.id.as_str())),
            _ => None,
        }
    }

    /// `DispenseBehavior.DIRECT_CODEC` dispatches by the registered type.
    fn decode(entry: &Value) -> Result<Self, String> {
        let id = entry["type"]
            .as_str()
            .and_then(parse_identifier)
            .ok_or("invalid dispense behavior type")?;
        Ok(match id.as_str() {
            "minecraft:brush_armadillo" => Self::BrushArmadillo,
            "minecraft:charge_respawn_anchor" => Self::ChargeRespawnAnchor,
            "minecraft:convert_to_mud" => Self::ConvertToMud,
            "minecraft:drop_item" => Self::DropItem,
            "minecraft:empty_bucket" => Self::EmptyBucket,
            "minecraft:equip" => Self::Equip,
            "minecraft:equip_chest" => Self::EquipChest,
            "minecraft:equip_sulfur_cube" => Self::EquipSulfurCube,
            "minecraft:fill_bottle" => Self::FillBottle,
            "minecraft:fill_bucket" => Self::FillBucket,
            "minecraft:grow_plant" => Self::GrowPlant,
            "minecraft:ignite" => Self::Ignite,
            "minecraft:insert_into_container" => Self::InsertIntoContainer,
            "minecraft:place_armor_stand" => Self::PlaceArmorStand,
            "minecraft:place_boat" => Self::PlaceBoat,
            "minecraft:place_minecart" => Self::PlaceMinecart,
            "minecraft:place_block" => Self::PlaceBlock,
            "minecraft:shear" => Self::Shear,
            "minecraft:shoot_projectile" => Self::ShootProjectile(Projectile::decode(entry)?),
            "minecraft:spawn_golem_from_carved_pumpkin" => Self::SpawnGolemFromCarvedPumpkin,
            "minecraft:spawn_mob" => Self::SpawnMob,
            "minecraft:spawn_tnt" => Self::SpawnTnt,
            "minecraft:spawn_wither_from_wither_skeleton_skull" => {
                Self::SpawnWitherFromWitherSkeletonSkull
            }
            "minecraft:transform_block" => Self::TransformBlock(
                entry["transformer"]
                    .as_str()
                    .and_then(parse_identifier)
                    .ok_or("invalid block transformer")?,
            ),
            _ => return Err(format!("unknown dispense behavior type {id}")),
        })
    }
}

impl Projectile {
    /// `ShootProjectileDispenseBehavior.MAP_CODEC`. The builder defaults are
    /// for built-in entries only. A pack must specify all four launch fields.
    fn decode(entry: &Value) -> Result<Self, String> {
        let bounded = |key: &str| {
            let value = entry[key].as_f64()? as f32;
            // ExtraCodecs.floatRange uses Float.compareTo, so -0.0 is below 0.
            (value.total_cmp(&0.0).is_ge() && value <= 128.0).then_some(value)
        };
        Ok(Self {
            offset: serde_json::from_value(entry["offset"].clone())
                .map_err(|_| "invalid offset")?,
            scale: entry["scale"].as_f64().ok_or("invalid scale")?,
            uncertainty: bounded("uncertainty").ok_or("invalid uncertainty")?,
            power: bounded("power").ok_or("invalid power")?,
            sound: entry.get("sound").map(Sound::decode).transpose()?,
        })
    }
}

impl Sound {
    fn decode(value: &Value) -> Result<Self, String> {
        let provider = |key: &str| {
            FloatProvider::from_json(&value[key].to_string())
                .map_err(|why| format!("invalid sound {key}: {why}"))
        };
        let event = &value["sound"];
        Ok(Self {
            id: event
                .as_str()
                .or_else(|| event["sound_id"].as_str())
                .and_then(parse_identifier)
                .ok_or("invalid sound")?,
            named: event.is_string(),
            // SoundEvent.DIRECT_CODEC reads range as a lenient optional float.
            fixed_range: event["range"].as_f64().map(|v| v as f32),
            volume: provider("volume")?,
            pitch: provider("pitch")?,
        })
    }
}

/// `DispenseBehavior.LIST_CODEC` accepts an empty list. Any invalid entry
/// rejects the entire list, including behaviors after a guaranteed success.
pub fn decode(list: &Value) -> Result<Vec<Behavior>, String> {
    list.as_array()
        .ok_or("expected a list of dispense behaviors")?
        .iter()
        .enumerate()
        .map(|(i, entry)| Behavior::decode(entry).map_err(|why| format!("entry {i}: {why}")))
        .collect()
}

pub fn inline(list: &Tag) -> Result<Vec<Behavior>, String> {
    decode(&horizon_client_core::component_codec::raw_tag_json(list))
}
