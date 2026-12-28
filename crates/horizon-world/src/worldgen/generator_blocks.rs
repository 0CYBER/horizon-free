//! Optional block-behavior registries used by feature placement: physical
//! properties, face support, collision and survival rules. Loaded from the
//! bundle's `blocks/` directory (Java-exported, see crates/horizon-prepare).
use super::generator::GeneratorError;
use crate::{
    block_collision::BlockCollisionRegistry,
    block_properties::BlockPropertiesRegistry,
    block_support::BlockSupportRegistry,
    block_survival::{BlockSurvivalRegistry, SurvivalDefinitions, SurvivalRule},
    collision::CachedCollisionRegistry,
    registry::{BlockRegistry, BlockTableFile, StateSet},
};
use serde_json::Value;
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::Path,
    sync::Arc,
};

mod snapshot;

pub(super) struct BlockBehavior {
    pub(super) properties: BlockPropertiesRegistry<'static>,
    pub(super) support: Arc<BlockSupportRegistry<'static>>,
    pub(super) collision: Arc<BlockCollisionRegistry<'static>>,
    pub(super) survival: BlockSurvivalRegistry<'static>,
    pub(super) double_plants: BTreeSet<String>,
    pub(super) mossy_carpets: BTreeSet<String>,
}
fn resource(message: impl Into<String>) -> GeneratorError {
    GeneratorError::Resource(message.into())
}
#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct GrowingPlantFamilyDefinition {
    head: String,
    body: String,
    direction: String,
    #[serde(default)]
    kelp: bool,
}

fn rule(value: &Value) -> Option<SurvivalRule> {
    use SurvivalRule::*;
    let Some(name) = value.as_str() else {
        let family: GrowingPlantFamilyDefinition = serde_json::from_value(value.clone()).ok()?;
        let direction = match family.direction.as_str() {
            "up" => horizon_core::geometry::Direction::Up,
            "down" => horizon_core::geometry::Direction::Down,
            _ => return None,
        };
        return Some(GrowingPlantFamily {
            head: family.head,
            body: family.body,
            direction,
            kelp: family.kelp,
        });
    };
    if let Some(tag) = name.strip_prefix("TagBelow:") {
        return Some(TagBelow(tag.to_owned()));
    }
    Some(match name {
        "CactusFlower" => CactusFlower,
        "Seagrass" => Seagrass,
        "BubbleColumn" => BubbleColumn,
        "RedstoneWire" => RedstoneWire,
        "DoublePlant" => DoublePlant,
        "Door" => Door,
        "BigDripleaf" => BigDripleaf,
        "BigDripleafStem" => BigDripleafStem,
        "Farmland" => Farmland,
        "Cocoa" => Cocoa,
        "Crop" => Crop,
        "GrowingPlant" => GrowingPlant,
        "MangrovePropagule" => MangrovePropagule,
        "Speleothem" => Speleothem,
        "Scaffolding" => Scaffolding,
        "PistonHead" => PistonHead,
        "ChorusPlant" => ChorusPlant,
        "ChorusFlower" => ChorusFlower,
        "PitcherCrop" => PitcherCrop,
        "Multiface" => Multiface,
        "Vine" => Vine,
        "HangingMoss" => HangingMoss,
        "SnowLayer" => SnowLayer,
        "SeaPickle" => SeaPickle,
        "Fire" => Fire,
        "Cactus" => Cactus,
        "Path" => Path,
        "Mushroom" => Mushroom,
        "Bell" => Bell,
        "SugarCane" => SugarCane,
        "LilyPad" => LilyPad,
        "Frogspawn" => Frogspawn,
        "SporeBlossom" => SporeBlossom,
        "SmallDripleaf" => SmallDripleaf,
        "TallSeagrass" => TallSeagrass,
        "Always" => Always,
        "SolidBelow" => SolidBelow,
        "SolidBehind" => SolidBehind,
        "NonAirBelow" => NonAirBelow,
        "MossCarpet" => MossCarpet,
        "CenterBelow" => CenterBelow,
        "Lantern" => Lantern,
        "FullAbove" => FullAbove,
        "FullBehind" => FullBehind,
        "RigidOrCenterBelow" => RigidOrCenterBelow,
        "RigidBelow" => RigidBelow,
        "FullBelow" => FullBelow,
        "CenterAbove" => CenterAbove,
        "FaceAttached" => FaceAttached,
        "SupportsBamboo" => SupportsBamboo,
        _ => return None,
    })
}
/// The three block tables from their files: the support table on a thread of
/// its own while the collision and property tables (which need the
/// collisions) read on this one.
fn read_tables(
    dir: &Path,
    registry: &'static BlockRegistry,
) -> Result<snapshot::Tables, GeneratorError> {
    let read = |name: &str| -> Result<BlockTableFile<'static>, GeneratorError> {
        BlockTableFile::open(&dir.join(name), registry)
            .map_err(|e| resource(format!("{name}: {e}")))
    };
    std::thread::scope(|scope| {
        let support = scope.spawn(|| -> Result<_, GeneratorError> {
            Ok(BlockSupportRegistry::from_table(
                read("cached-support.nbt")?.table("support")?,
            )?)
        });
        let collisions =
            CachedCollisionRegistry::from_table(read("cached-collision.nbt")?.table("collision")?)?;
        let properties = BlockPropertiesRegistry::from_table(
            read("block-properties.nbt")?.table("block property")?,
            &collisions,
        )?;
        let support = support
            .join()
            .unwrap_or_else(|panic| std::panic::resume_unwind(panic))?;
        Ok((collisions, properties, Arc::new(support)))
    })
}

impl BlockBehavior {
    /// Files: `block-properties.nbt`, `cached-collision.nbt`,
    /// `cached-support.nbt`, `survival-rules.json`,
    /// `survival-extra-definitions.json` and `placement-definitions.json`.
    /// `asks_their_ground` is the block behaviours' answer to which templates ask the
    /// ground they stand on (`Behaviours::states_asking_their_ground`), empty without them.
    pub(super) fn load(
        dir: &Path,
        registry: &'static BlockRegistry,
        tags: &BTreeMap<String, Vec<String>>,
        fluid_tags: &BTreeMap<String, Vec<String>>,
        asks_their_ground: StateSet,
    ) -> Result<Option<Self>, GeneratorError> {
        if !dir.join("block-properties.nbt").exists() {
            return Ok(None);
        }
        let json = |name: &str| -> Result<Value, GeneratorError> {
            Ok(serde_json::from_str(&fs::read_to_string(dir.join(name))?)?)
        };
        let (collisions, properties, support) = match snapshot::read(dir, registry) {
            Some(tables) => tables,
            None => {
                let before = snapshot::stamps_before_load(dir);
                let tables = read_tables(dir, registry)?;
                if let Some(before) = before {
                    snapshot::store(dir, registry, &tables, before);
                }
                tables
            }
        };
        let collision = Arc::new(BlockCollisionRegistry::new(Arc::new(collisions))?);
        let rules = json("survival-rules.json")?
            .as_object()
            .ok_or_else(|| resource("survival rules"))?
            .iter()
            .map(|(name, value)| {
                rule(value)
                    .map(|rule| (name.clone(), rule))
                    .ok_or_else(|| resource(format!("unknown survival rule {value}")))
            })
            .collect::<Result<_, _>>()?;
        let extra = json("survival-extra-definitions.json")?;
        let definitions = SurvivalDefinitions {
            rules,
            ignition_odds: serde_json::from_value(extra["ignition_odds"].clone())?,
            fence_gates: serde_json::from_value(extra["fence_gates"].clone())?,
        };
        let survival = BlockSurvivalRegistry::new(
            registry,
            &properties,
            support.clone(),
            collision.clone(),
            &definitions,
            tags,
            fluid_tags,
            asks_their_ground,
        )?;
        let placement = json("placement-definitions.json")?;
        Ok(Some(Self {
            double_plants: serde_json::from_value(placement["double_plants"].clone())?,
            mossy_carpets: serde_json::from_value(placement["mossy_carpets"].clone())?,
            properties,
            support,
            collision,
            survival,
        }))
    }
}
