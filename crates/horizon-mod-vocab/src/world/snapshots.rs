//! Owned placement and loot data; none of these snapshots borrows an engine context.
use crate::{BlockPos, Direction, ItemKey};
use horizon_core::nbt::Tag;

/// Who or what is placing a block: a player with view angles (`BlockPlaceContext` with a player)
/// or a non-player directional placer (`DirectionalPlaceContext`, such as a dispenser).
#[derive(Clone, Copy, Debug, PartialEq)]
#[non_exhaustive]
#[derive(horizon_mod_api_macros::Wire)]
pub enum PlacementSource {
    /// A player's placement (`BlockPlaceContext` with `getPlayer() != null`).
    Player {
        /// Placer yaw in degrees.
        yaw: f32,
        /// Placer pitch in degrees.
        pitch: f32,
        /// Whether secondary use is active.
        sneaking: bool,
    },
    /// A non-player directional placement (`DirectionalPlaceContext`).
    Directional {
        /// Facing direction of the directional placer.
        direction: Direction,
    },
}

/// Inputs to selecting a block's placement state.
#[derive(Clone, Debug, PartialEq)]
#[non_exhaustive]
#[derive(horizon_mod_api_macros::Wire)]
#[wire(via = crossing::PlacementContext)]
pub struct PlacementContext {
    /// Resolved destination of the block being placed.
    pub pos: BlockPos,
    /// Position of the clicked block.
    pub hit_pos: BlockPos,
    /// Clicked face.
    pub face: Direction,
    /// World-space click location.
    pub hit: [f64; 3],
    /// Whether the click originated inside the block's shape.
    pub inside: bool,
    /// Whether the placement comes from a player or a directional placer. Change it with
    /// [`Self::set_source`], so that the three fields below follow. [`Self::placer`] is what the
    /// game places by.
    pub source: PlacementSource,
    /// The yaw of [`Self::source`] in degrees; for a directional placer, that of its direction
    /// (`DirectionalPlaceContext.getRotation`). Changing it, [`Self::pitch`] or
    /// [`Self::sneaking`] makes the placer a player with these three, whatever `source` says.
    pub yaw: f32,
    /// The pitch of [`Self::source`] in degrees; 0 for a directional placer.
    pub pitch: f32,
    /// Whether [`Self::source`] is a player with secondary use active.
    pub sneaking: bool,
    /// The resolved item in the placing hand; `None` for an empty hand.
    pub item: Option<ItemKey>,
    /// Whether the clicked block itself is replaced.
    pub replace_clicked: bool,
    /// `yaw`, `pitch` and `sneaking` as [`Self::set_source`] left them, to tell a mod's change.
    angles: (f32, f32, bool),
}

/// [`PlacementContext`] as it crosses to a wasm mod: its placer, without the three fields that
/// follow from it.
mod crossing {
    use super::{BlockPos, Direction, ItemKey, PlacementSource};

    #[derive(horizon_mod_api_macros::Wire)]
    // exhaustive: only the conversions below build and read it
    pub struct PlacementContext {
        pub pos: BlockPos,
        pub hit_pos: BlockPos,
        pub face: Direction,
        pub hit: [f64; 3],
        pub inside: bool,
        pub source: PlacementSource,
        pub item: Option<ItemKey>,
        pub replace_clicked: bool,
    }
}

impl From<&PlacementContext> for crossing::PlacementContext {
    fn from(context: &PlacementContext) -> Self {
        Self {
            pos: context.pos,
            hit_pos: context.hit_pos,
            face: context.face,
            hit: context.hit,
            inside: context.inside,
            source: context.placer(),
            item: context.item,
            replace_clicked: context.replace_clicked,
        }
    }
}

impl From<crossing::PlacementContext> for PlacementContext {
    fn from(sent: crossing::PlacementContext) -> Self {
        let mut context = Self {
            hit_pos: sent.hit_pos,
            hit: sent.hit,
            inside: sent.inside,
            replace_clicked: sent.replace_clicked,
            ..Self::new(sent.pos, sent.face, sent.item)
        };
        context.set_source(sent.source);
        context
    }
}

impl PlacementContext {
    /// A player placement at `pos`, with a click on `face` and an optional held item.
    /// The click starts at the block origin, with zero view angles and no flags set.
    pub fn new(pos: BlockPos, face: Direction, item: Option<ItemKey>) -> Self {
        Self {
            pos,
            hit_pos: pos,
            face,
            hit: [f64::from(pos.x), f64::from(pos.y), f64::from(pos.z)],
            inside: false,
            source: PlacementSource::Player {
                yaw: 0.0,
                pitch: 0.0,
                sneaking: false,
            },
            yaw: 0.0,
            pitch: 0.0,
            sneaking: false,
            item,
            replace_clicked: false,
            angles: (0.0, 0.0, false),
        }
    }

    /// A non-player directional placement (`DirectionalPlaceContext`) at `pos`, facing `direction`,
    /// clicking `face`, with an optional item.
    pub fn directional(
        pos: BlockPos,
        direction: Direction,
        face: Direction,
        item: Option<ItemKey>,
    ) -> Self {
        let mut context = Self {
            hit: [
                f64::from(pos.x) + 0.5,
                f64::from(pos.y),
                f64::from(pos.z) + 0.5,
            ],
            ..Self::new(pos, face, item)
        };
        context.set_source(PlacementSource::Directional { direction });
        context
    }

    /// Makes `source` the placer, with its view angles and secondary use.
    pub fn set_source(&mut self, source: PlacementSource) {
        self.source = source;
        (self.yaw, self.pitch, self.sneaking) = match source {
            PlacementSource::Player {
                yaw,
                pitch,
                sneaking,
            } => (yaw, pitch, sneaking),
            PlacementSource::Directional { direction } => {
                let yaw = match direction {
                    Direction::South => 0.0,
                    Direction::West => 90.0,
                    Direction::North => 180.0,
                    Direction::East => 270.0,
                    Direction::Up | Direction::Down => -90.0,
                };
                (yaw, 0.0, false)
            }
        };
        self.angles = (self.yaw, self.pitch, self.sneaking);
    }

    /// Who places the block: [`Self::source`], or a player with [`Self::yaw`], [`Self::pitch`]
    /// and [`Self::sneaking`] when one of those was changed since the source was set.
    pub fn placer(&self) -> PlacementSource {
        let (yaw, pitch, sneaking) = self.angles;
        if self.yaw.to_bits() == yaw.to_bits()
            && self.pitch.to_bits() == pitch.to_bits()
            && self.sneaking == sneaking
        {
            self.source
        } else {
            PlacementSource::Player {
                yaw: self.yaw,
                pitch: self.pitch,
                sneaking: self.sneaking,
            }
        }
    }
}

/// A loot function's intermediate item candidate, before inventory materialization.
/// Counts can be non-positive while loot functions run; unlike `ItemStack`, this
/// is a roll's intermediate data and does not represent an occupied inventory slot.
#[derive(Clone, Debug, PartialEq)]
#[non_exhaustive]
#[derive(horizon_mod_api_macros::Wire)]
pub struct LootStack {
    /// Resolved candidate item.
    pub item: ItemKey,
    /// Intermediate count; a non-positive result produces no item.
    pub count: i32,
    /// Intermediate damage value.
    pub damage: i32,
    /// Enchantment identifiers and levels in loot-function order.
    pub enchantments: Vec<(String, i32)>,
    /// Potion identifier.
    pub potion: Option<String>,
    /// Whether to create the map ID component after the roll.
    pub map: bool,
    /// A deferred exploration-map search.
    pub exploration: Option<Box<ExplorationMap>>,
    /// Ominous bottle amplifier.
    pub ominous_amplifier: Option<i32>,
    /// Suspicious stew effect identifiers and durations in ticks.
    pub stew_effects: Vec<(String, i32)>,
    /// Custom or item name components, still unresolved styled trees.
    pub names: Vec<(String, crate::text::Text)>,
    /// Ordered component patches; `None` removes a component.
    pub components: Vec<(String, Option<horizon_core::nbt::Tag>)>,
}

/// A deferred exploration-map search requested by a loot function.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
#[derive(horizon_mod_api_macros::Wire)]
pub struct ExplorationMap {
    /// Destination structure tag, without `#`.
    pub destination: String,
    /// Map decoration identifier.
    pub decoration: String,
    /// Map zoom.
    pub zoom: u8,
    /// Search radius in chunks.
    pub search_radius: i32,
    /// Whether to skip previously discovered structures.
    pub skip_existing_chunks: bool,
}

/// Inputs to [`crate::LevelRef::roll_loot_with`]. Start with [`Self::new`] at a position or
/// [`Self::default`] for a roll without an origin. Only the parameters you set are supplied.
#[derive(Clone, Debug, Default, PartialEq, horizon_mod_api_macros::Wire)]
#[non_exhaustive]
pub struct LootRoll {
    /// `ORIGIN` for location checks and exploration maps, in world coordinates.
    pub origin: Option<[f64; 3]>,
    /// `TOOL` for tool predicates and enchantment bonuses.
    pub tool: Option<crate::ItemStack>,
    /// `THIS_ENTITY` for the table's vanilla predicates. The items engine's
    /// `loot_condition` and `loot_function` hooks keep their usual empty entity field.
    pub entity: Option<crate::EntityRef>,
    /// `LootParams.Builder.withLuck` for bonus rolls and entry quality. Defaults to zero.
    pub luck: Option<f32>,
    /// `BLOCK_STATE` for `match_block` and `copy_state`, independent of the block at `origin`.
    pub block_state: Option<crate::BlockState>,
    /// `BLOCK_ENTITY` for block predicates and functions that copy data or components.
    pub block_entity: Option<LootBlockEntity>,
    /// `EXPLOSION_RADIUS` for `survives_explosion` and `explosion_decay`.
    /// Without it neither consumes any random draws.
    pub explosion_radius: Option<f32>,
}

impl LootRoll {
    /// A roll with only `ORIGIN` set.
    pub fn new(origin: [f64; 3]) -> Self {
        Self {
            origin: Some(origin),
            ..Self::default()
        }
    }
}

/// A block entity a [`LootRoll`] reads without placing or breaking a block.
#[derive(Clone, Debug, PartialEq, horizon_mod_api_macros::Wire)]
#[non_exhaustive]
pub enum LootBlockEntity {
    /// Read a loaded block entity in the rolling level, including its collected components.
    Loaded(crate::BlockEntityRef),
    /// A detached block entity's saved compound. Include its `id` for type-specific components
    /// and any position metadata the table should see. No world data is filled in.
    Saved(crate::Compound),
}

/// An owned view of the parameters supplied to a mod's loot kind.
/// The game fills it only when that kind has subscribed listeners.
#[derive(Clone, Debug, PartialEq)]
#[non_exhaustive]
#[derive(horizon_mod_api_macros::Wire)]
pub struct LootContext {
    /// Queried root id, written after all nested rolls, before global modifiers (arismoko/horizon#1270).
    /// The first id wins; nested rolls never write it. Unset is `UNKNOWN_LOOT_TABLE`.
    pub queried_table_id: String,
    /// Stack whose data is queried, unchanged through nested rolls; absent in existing callers.
    pub queried_stack: Option<crate::ItemStack>,
    /// Entity named by the table, if any.
    pub entity: Option<LootEntity>,
    /// Killing damage, if any.
    pub damage: Option<LootDamage>,
    /// Player whose kill produced this roll, if any.
    pub player: Option<LootEntity>,
    /// Tool used for the roll, if any.
    pub tool: Option<LootTool>,
    /// Block identifier for a block-drop roll.
    pub block: Option<String>,
    /// Luck applied to this roll.
    pub luck: f32,
    /// Biome identifier, when available.
    pub biome: Option<String>,
    /// Seed drawn by the engine only when the mod's kind participates.
    pub seed: i64,
    /// Origin, block entity and level facts at the moment of the roll.
    pub place: Option<LootPlace>,
}

/// Tool facts supplied by the item engine to a loot roll.
#[derive(Clone, Debug, PartialEq)]
#[non_exhaustive]
#[derive(horizon_mod_api_macros::Wire)]
pub struct LootTool {
    /// Resolved tool item.
    pub item: ItemKey,
    /// Enchantment identifiers and levels.
    pub enchantments: Vec<(String, i32)>,
}

/// Entity predicate facts captured for a loot roll, not a live entity handle.
#[derive(Clone, Debug, Default, PartialEq)]
#[non_exhaustive]
#[derive(horizon_mod_api_macros::Wire)]
pub struct LootEntity {
    /// Entity type identifier.
    pub kind: String,
    /// Whether the entity is living.
    pub living: bool,
    /// Whether the entity is on fire.
    pub on_fire: bool,
    /// Whether the entity is a baby.
    pub baby: bool,
    /// Its vehicle at the moment of the roll.
    pub vehicle: Option<Box<LootEntity>>,
    /// Cube mob size, if applicable.
    pub cube_size: Option<i32>,
    /// Sheep colour and sheared state, if applicable.
    pub sheep: Option<(String, bool)>,
    /// Raider captain state, if applicable.
    pub captain: Option<bool>,
    /// Frog variant identifier, if applicable.
    pub frog_variant: Option<String>,
    /// Chicken variant identifier, if applicable.
    pub chicken_variant: Option<String>,
    /// Charged creeper state.
    pub powered: bool,
    /// Equipment slot names and their intermediate loot candidates.
    pub equipment: Vec<(String, LootStack)>,
}

/// Damage-source facts captured for a loot roll.
#[derive(Clone, Debug, Default, PartialEq)]
#[non_exhaustive]
#[derive(horizon_mod_api_macros::Wire)]
pub struct LootDamage {
    /// Damage type identifier.
    pub kind: String,
    /// Attacker, such as a projectile's shooter.
    pub source: Option<LootEntity>,
    /// Direct attacker, such as the projectile itself.
    pub direct: Option<LootEntity>,
}

/// Place facts captured around a loot roll.
#[derive(Clone, Debug, Default, PartialEq)]
#[non_exhaustive]
#[derive(horizon_mod_api_macros::Wire)]
pub struct LootPlace {
    /// World-space origin.
    pub origin: Option<[f64; 3]>,
    /// Block entity saved before removal, with its full metadata.
    pub block_entity: Option<Tag>,
    /// Level facts, when available.
    pub level: Option<LootLevel>,
}

/// Level facts captured around a loot roll.
#[derive(Clone, Debug, Default, PartialEq)]
#[non_exhaustive]
#[derive(horizon_mod_api_macros::Wire)]
pub struct LootLevel {
    /// Dimension identifier, including custom dimensions.
    pub dimension: String,
    /// Elapsed game ticks.
    pub game_time: i64,
    /// Day time; the time of day is its remainder modulo 24,000.
    pub day_time: i64,
    /// Whether it is raining.
    pub raining: bool,
    /// Whether it is thundering.
    pub thundering: bool,
}

impl LootStack {
    /// A candidate with signed count, before inventory materialization.
    pub fn new(item: ItemKey, count: i32) -> Self {
        Self {
            item,
            count,
            damage: 0,
            enchantments: Vec::new(),
            potion: None,
            map: false,
            exploration: None,
            ominous_amplifier: None,
            stew_effects: Vec::new(),
            names: Vec::new(),
            components: Vec::new(),
        }
    }
}
impl LootContext {
    /// An empty roll context with its captured random seed.
    pub fn new(seed: i64) -> Self {
        Self {
            queried_table_id: horizon_core::UNKNOWN_LOOT_TABLE.into(),
            queried_stack: None,
            entity: None,
            damage: None,
            player: None,
            tool: None,
            block: None,
            luck: 0.0,
            biome: None,
            seed,
            place: None,
        }
    }
}
impl LootTool {
    /// Tool facts for a resolved item.
    pub fn new(item: ItemKey, enchantments: Vec<(String, i32)>) -> Self {
        Self { item, enchantments }
    }
}
impl ExplorationMap {
    /// A deferred vanilla exploration-map request, without running its search.
    pub fn new(
        destination: String,
        decoration: String,
        zoom: u8,
        search_radius: i32,
        skip_existing_chunks: bool,
    ) -> Self {
        Self {
            destination,
            decoration,
            zoom,
            search_radius,
            skip_existing_chunks,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn loot_snapshot_retains_unknown_patch_removal_and_order() {
        let patches = vec![
            ("test:unknown".to_owned(), Some(Tag::Int(42))),
            ("minecraft:damage".to_owned(), None),
            ("test:unknown".to_owned(), Some(Tag::String("later".into()))),
        ];
        let stack = LootStack {
            item: ItemKey(0),
            count: -1,
            damage: 0,
            enchantments: vec![],
            potion: None,
            map: false,
            exploration: None,
            ominous_amplifier: None,
            stew_effects: vec![],
            names: vec![],
            components: patches,
        };
        assert_eq!(
            stack.components[0],
            ("test:unknown".into(), Some(Tag::Int(42)))
        );
        assert_eq!(stack.components[1], ("minecraft:damage".into(), None));
        assert_eq!(
            stack.components[2],
            ("test:unknown".into(), Some(Tag::String("later".into())))
        );
    }

    #[test]
    fn placement_context_distinguishes_player_and_directional_sources() {
        let pos = BlockPos::new(4, 64, -2);
        let player = PlacementContext::new(pos, Direction::Up, Some(ItemKey(7)));
        let directional =
            PlacementContext::directional(pos, Direction::South, Direction::Up, Some(ItemKey(7)));
        assert_eq!(
            player.source,
            PlacementSource::Player {
                yaw: 0.0,
                pitch: 0.0,
                sneaking: false,
            }
        );
        assert_eq!(
            directional.source,
            PlacementSource::Directional {
                direction: Direction::South,
            }
        );
        assert_eq!(directional.hit, [4.5, 64.0, -1.5]);
        assert_ne!(player, directional);
    }

    /// Mods built before `source` existed write the angles; newer ones write `source`.
    #[test]
    fn a_placement_follows_the_angles_an_older_mod_writes() {
        let player = |yaw, pitch, sneaking| PlacementSource::Player {
            yaw,
            pitch,
            sneaking,
        };
        let pos = BlockPos::new(4, 64, -2);
        let mut context = PlacementContext::new(pos, Direction::Up, None);
        context.yaw = 90.0;
        assert_eq!(context.placer(), player(90.0, 0.0, false));
        // The angles win over a source written beside them.
        context.source = player(10.0, 20.0, true);
        assert_eq!(context.placer(), player(90.0, 0.0, false));

        let mut context = PlacementContext::directional(pos, Direction::West, Direction::Up, None);
        assert_eq!((context.yaw, context.pitch), (90.0, 0.0));
        assert_eq!(context.placer(), context.source);
        context.sneaking = true;
        assert_eq!(context.placer(), player(90.0, 0.0, true));

        let mut context = PlacementContext::new(pos, Direction::Up, None);
        context.source = player(10.0, 20.0, true);
        assert_eq!(context.placer(), context.source);
    }

    #[test]
    fn a_placement_crosses_to_wasm_as_its_placer() {
        let mut context = PlacementContext::new(BlockPos::new(4, 64, -2), Direction::Up, None);
        context.hit_pos = BlockPos::new(4, 63, -2);
        context.inside = true;
        context.replace_clicked = true;
        context.pitch = -30.0;
        let mut out = crate::wire::Writer::new();
        out.put(&context);
        let read: PlacementContext = crate::wire::Reader::decode(out.bytes()).unwrap();
        let source = PlacementSource::Player {
            yaw: 0.0,
            pitch: -30.0,
            sneaking: false,
        };
        assert_eq!((read.source, read.pitch), (source, -30.0));
        context.set_source(source);
        assert_eq!(read, context);
    }
}
