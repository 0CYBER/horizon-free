//! Mobs: entity types (dimensions and default attributes exported from vanilla), models (vanilla
//! `LayerDefinitions` baked part trees) and the `Mob` entity with vanilla's AI framework: goal and
//! target selectors with priorities and control flags (`goals`), A* pathfinding with walk, swim,
//! fly and amphibious node evaluators (`path`, `nav`), move/look/jump/body controls (`control`),
//! `LivingEntity` physics (`living`) and per-species behaviour, models, animations and sounds.
pub mod ai;
mod ai_pause;
pub mod allay;
pub mod ambient;
pub mod anim;
pub mod animal_brain;
pub mod aquatic;
pub mod armadillo;
pub mod armor;
pub mod axolotl;
pub mod bat;
pub mod bee;
pub mod behaviour_flags;
pub mod body_anim;
pub mod brain;
pub mod breeze;
pub mod camel;
pub mod caravan;
pub mod cem;
pub mod cem_anim;
pub mod combat;
pub mod control;
pub mod conversion;
pub mod copper_golem;
pub mod creaking;
pub mod creaking_heart;
mod crouch_pose;
pub mod cube;
pub mod dab;
pub mod data;
pub mod dolphin;
pub mod doors;
pub mod drops;
pub mod enderman;
pub mod entity_components;
pub mod entity_sounds;
pub mod equine;
pub mod equip;
pub mod farm;
pub mod finalize;
pub mod fox;
pub mod frog;
pub mod gear;
pub mod goals;
pub mod goat;
pub mod golem;
pub mod guardian;
pub mod happy_ghast;
pub mod hostile;
mod hurt_by;
pub mod illager;
pub mod illusioner;
pub mod invulnerable;
pub mod item_break;
pub mod keyframes;
pub mod landing;
pub mod leash;
pub mod living;
pub mod llama;
mod mob_slot;
pub mod mod_behaviors;
pub mod model_layers;
pub mod monster_brain;
pub mod nautilus;
pub mod neutral_anger;
pub use mob_slot::{MobSlot, position_by_id};
mod push;
mod type_attributes;
pub use neutral_anger::{
    adopt_anger_end, anger_left, finish_load_anger, persistent_anger, resume_anger,
    settle_anger_end,
};
mod hit_attempt;
mod knockback;
pub mod level_players;
pub mod nav;
pub mod nether;
pub mod pack_variants;
pub mod panda;
pub mod parrot;
pub mod part_goals;
pub mod path;
#[cfg(test)]
mod path_bench_tests;
pub mod phantom;
pub mod piglin;
pub mod player_selection;
pub use level_players::PlayerKey;
pub mod held;
pub mod polar_bear;
pub mod rabbit;
pub mod raider;
pub mod random_textures;
pub mod ravager;
pub mod render;
pub mod renderer_facts;
pub mod riders;
pub mod seen_grid;
pub mod sheep_dye;
pub mod shulker;
pub mod skin;
pub mod skin_batch;
pub mod skin_layers;
pub mod sniffer;
pub mod spawn_rules;
pub mod spawn_selection;
pub mod spawn_tuning;
pub mod spawner;
pub mod spawning;
pub mod spear_use;
pub mod species;
pub mod species_slots;
pub mod stock_layer_mask;
pub mod strider;
pub mod stuck;
pub mod suffocation;
pub mod sulfur_cube;
pub mod sync;
pub mod tame;
mod target;
pub mod trader;
pub mod transport_items;
pub mod trial_spawner;
pub mod turtle;
pub mod undead;
pub mod vehicle_boxes;
pub mod vex;
pub mod village_index;
pub mod villager;
pub mod villager_brain;
pub mod villager_hats;
pub mod villager_types;
pub mod visibility;
pub mod warden;
pub mod warden_brain;
pub mod witch;
pub mod wither;
pub mod wolf;

#[cfg(test)]
mod effect_tick_tests;
#[cfg(test)]
mod invisible_follow_tests;
mod stored_effect;
#[cfg(test)]
mod vanish_target_tests;
pub(crate) use stored_effect::store_effect_details;
mod world;
pub use world::{TargetInfo, VisualShape, single_player_pos, visual_clip, visual_shape};
pub mod dragon_contacts;
pub mod zombie_villager;

mod brain_events;
mod damage;
mod effects;
mod events;
mod extra;
mod hurt;
mod mob_hooks;
mod mob_type;
mod mob_world;
mod model_render;
mod pending_pushes;
mod projectile_damage;

pub use brain_events::{
    apply_brain_events, apply_brain_events_slots, blocks_changed, collision_changes,
};
pub use damage::{Aim, Damage, DamageKind, NamedDamage};
pub use effects::StoredEffect;
pub use events::{BreedExperience, MobEvent, after_break};
pub use extra::{Attrs, BoxReach, Extra, GearKnockback, HandProtection, WOLF_ARMOR_DURABILITY};
pub use horizon_client_core::who::{HurtWho, Who};
pub use mob_hooks::MobHooks;
#[cfg(test)]
pub(crate) use mob_type::exact_attributes;
pub use mob_type::{MobType, MobTypes};
pub use mob_world::{
    ForeignSeen, LiveMobs, MobWorld, ModEffectTicks, PlayerView, TargetChange, Teams, Vehicle,
    WhoLookup, breeding_experience, entity_random, infested_silverfish, living_random,
};
pub use model_render::{
    ElytraAnimation, EntityModelDocument, SwimAnimation, load_model, render, render_model,
};
pub use pending_pushes::{PendingPushes, apply_mob_pushes, take_mob_pushes};

use crate::health::DamageLevel;
#[cfg(test)]
use crate::mesher::Vertex;
pub use data::MobData;
#[cfg(test)]
use horizon_core::random::LegacyRandom;
use horizon_core::{
    geometry::{Aabb, Vec3},
    random::{EntityRandom, RandomSource},
};
#[cfg(test)]
use std::collections::HashMap;
use std::sync::Arc;

mod model;
use model::ModelNormals;
pub use model::{LIMBS, Limb, Part, Polygon, bends_limbs};

/// Kept for callers of the earlier simple AI; species now select behaviour.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Brain {
    Passive,
    Chicken,
    Zombie,
    Skeleton,
    Spider,
    Creeper,
}
/// Model animation family (vanilla `EntityModel.setupAnim` implementations).
pub use anim::Anim;
pub use species::Species;

mod breeding;
pub use breeding::{draws_parent_variant, orb_after_child};

mod collision_subject;
mod flags;
pub use flags::Flags;
#[cfg(test)]
mod powder_snow_move_tests;

#[derive(Clone, Debug)]
pub struct Mob {
    /// Which pre-vehicle snapshot row still describes this mob. Cleared on mutable access.
    vehicle_view: VehicleView,
    /// Entity-owned registration metadata; content clones are detached.
    pub attachment_lifetime: horizon_mod_runtime::attachments::AttachmentLifetime,
    /// When it joined its list ([`crate::join_seq`]); set by the list, not by the spawn site.
    pub join: crate::join_seq::JoinSeq,
    pub id: u32,
    pub kind: Arc<MobType>,
    pub position: Vec3,
    pub previous: Vec3,
    pub velocity: Vec3,
    /// Entity.yRot (movement facing).
    pub yaw: f32,
    pub previous_yaw: f32,
    pub body_yaw: f32,
    pub previous_body_yaw: f32,
    pub head_yaw: f32,
    pub previous_head_yaw: f32,
    /// Entity.xRot
    pub head_pitch: f32,
    pub previous_head_pitch: f32,
    pub on_ground: bool,
    pub horizontal_collision: bool,
    pub vertical_collision: bool,
    pub vertical_collision_below: bool,
    /// `Entity.needsSync`: knocked back, pushed or jumped since its server
    /// last sent it, so the next update goes out at once.
    pub needs_sync: bool,
    /// The mobs it pushed this turn, kept while the collision cap is on (`push::Cap`).
    pub pushed: Vec<u32>,
    /// `Entity.syncPosition`: it bounced this tick (`restituteMovementAfterCollisions`),
    /// so its tracker keeps this position as a step of the next move it sends.
    pub sync_position: bool,
    /// `getAttributeValue(KNOCKBACK_RESISTANCE)` with the modifiers of the
    /// items it wears or holds (`Extra::gear_knockback`), which the game
    /// works out each tick for a mob that has any (the mob itself knows no
    /// item): `None` for the rest.
    pub gear_knockback_resistance: Option<f64>,
    pub health: f32,
    pub hurt_time: i32,
    /// `LivingEntity.damageCooldownTime`: 20 after a hit, counting down;
    /// while it is above 10 a weaker hit does only the difference.
    pub invulnerable: i32,
    /// `Entity.invulnerableTime` (arismoko/horizon#916): the entity-level invulnerability
    /// window, its own field — never the damage cooldown beside it
    /// (`Entity.isTemporarilyInvulnerable`), decremented by the base tick.
    pub invulnerable_time: i32,
    pub death_time: i32,
    /// `LivingEntity.currentImpulseContextResetGraceTime`: ticks left to keep
    /// the impulse context after a wind charge or mace impulse.
    pub impulse_grace_time: i32,
    /// `LivingEntity.currentImpulseImpactPos`: the point fall damage is
    /// measured from while the impulse context stands (`storeNullable`
    /// `current_explosion_impact_pos`, absent when null).
    pub impulse_impact_pos: Option<Vec3>,
    pub age: u32,
    pub limb_position: f32,
    pub limb_speed: f32,
    pub previous_limb_speed: f32,
    pub swell: i32,
    pub previous_swell: i32,
    /// Creeper.maxSwell (`Fuse`): local NBT state, not synced entity data.
    pub max_swell: i32,
    pub ambient_timer: i32,
    pub fall_distance: f64,
    /// `Entity.stuckSpeedMultiplier`: the next move is scaled by it.
    pub stuck_multiplier: Vec3,
    /// `Entity.pistonDeltas` and `pistonDeltasGameTime`: how far a moving
    /// block has pushed this mob this tick (0.51 at most on any axis).
    pub piston: horizon_world::piston_movement::PistonMovement,
    pub persistent: bool,
    /// `CustomName` (plain text) and `CustomNameVisible`.
    pub custom_name: Option<String>,
    /// The styled `CustomName`, when it came from a component.
    pub custom_name_text: Option<crate::text::Text>,
    pub name_visible: bool,
    /// `Entity.DATA_SHARED_FLAGS_ID` bit 0x20: the model is hidden.
    pub invisible: bool,
    /// Effects changed and need a shared flag update on the next tick.
    pub effects_dirty: bool,
    /// Monotonic counter bumped on structural edits to `extra.effects` (add,
    /// remove, retain, load, hidden-chain promotion), used by `tick_effects` to
    /// stop the pass after a structural edit during a tick callback.
    pub(crate) effects_revision: u64,
    pub random: EntityRandom,
    pub ai: Box<ai::Ai>,
    pub extra: Extra,
    pub fluids: living::Fluids,
    /// The dry own-box fluid measure `update_fluids` last took, for
    /// `check_fall_damage` to reuse when the inputs and revision still match.
    pub(crate) fluid_measure: Option<living::FluidMeasureStamp>,
    /// Monotonic count of mod effect ticks run on this mob; a fluid measure
    /// is not reused once one has run between the measures.
    pub(crate) mod_effect_ticks: u64,
    /// Entity.wasEyeInWater: the eyes were in water before this tick's fluid
    /// update (`isUnderWater` reads it).
    pub was_eye_in_water: bool,
    /// `Entity.firstTick`: no splash for a mob that appears in water.
    pub first_tick: bool,
    pub no_gravity: bool,
    /// `Entity.noPhysics`: its moves pass through blocks. No save writes it
    /// (`Entity.saveWithoutId` omits it) and no mob tick rewrites it except a
    /// vex, which sets it only for the length of its own tick.
    pub no_physics: bool,
    /// `Entity.mainSupportingBlockPos`: the block it stood on after its last
    /// move.
    pub supporting: Option<[i32; 3]>,
    /// `Entity.onGroundNoBlocks`: the last supporting-block search found
    /// none, so a later miss stores the empty result instead of keeping
    /// `supporting` (`checkSupportingBlock`).
    pub on_ground_no_blocks: bool,
    /// The block under the mob's feet by name (`minecraft:grass_block`), kept for the
    /// packs' random-model rules (`rule_index`); `None` without rules or off the ground.
    pub standing_on: Option<String>,
    /// `NoAI`: no goals and no movement.
    pub no_ai: bool,
    /// What a mod switched on this mob; not saved (`behaviour_flags`).
    pub behaviour: behaviour_flags::BehaviourFlags,
    /// `Silent`.
    pub silent: bool,
    /// `Invulnerable`: immune to damage (but not to `/kill`).
    pub invulnerable_flag: bool,
    /// The entity that causes the blow being dealt (`source.getEntity()`): its eye, view
    /// direction and feet, which `SulfurCube.knockback` turns the launch by. Set by whoever deals
    /// the blow (`Game::attacker_aim`) and cleared once it is dealt.
    pub attacker_aim: Option<Aim>,
    /// `DamageSource.isCreativePlayer()` of the blow being dealt: its causing entity is a
    /// player in creative mode, whose hits `Entity.isInvulnerableToBase` lets through. Set by
    /// whoever deals the blow (`Game::hurt_by_player`) and cleared once it is dealt.
    pub creative_attacker: bool,
    /// The horizontal motion `(x, z)` of the projectile that is the direct entity of the blow
    /// being dealt (`Projectile.calculateHorizontalHurtKnockbackDirection`): the knock goes the
    /// way it was travelling. None for any other direct entity.
    pub projectile_motion: Option<[f64; 2]>,
    pub climbing: bool,
    /// `LivingEntity.onClimbable` as of the last mob tick, for `isPushable`
    /// checks made outside the mob world (minecarts, boats).
    pub on_climbable: bool,
    /// `ServerLevel.isPositionEntityTicking(blockPosition)` as of the
    /// creature tick's preparation: mobs never override `isAlwaysTicking`,
    /// so `LivingEntity.isPushable` refuses a push from a mob in a loaded
    /// but non-entity-ticking chunk. True until a preparation finds
    /// otherwise (a fixture that never prepares keeps a pushable mob).
    pub entity_ticking: bool,
    pub fire_ticks: i32,
    pub ticks_frozen: i32,
    /// `Entity.isInPowderSnow` as of the last mob tick, for the skeleton's
    /// freezing tracker read at save time.
    /// Whether this mob is in powder snow this tick (`Entity.isInPowderSnow`).
    pub in_powder_snow: bool,
    /// Whether this mob was in powder snow last tick (`Entity.wasInPowderSnow`).
    pub was_in_powder_snow: bool,
    pub glowing: bool,
    pub air: i32,
    pub last_hurt: f32,
    /// `LivingEntity.lastHurtMob`: the target's entity id and the attacker's
    /// tickCount. Independent of AI targeting, retaliation and kill credit.
    pub last_hurt_mob: Option<(u32, i32)>,
    /// `LivingEntity.getAbsorptionAmount`: golden hearts that soak damage before health.
    pub absorption: f32,
    /// Tenths of absorbed damage a player's hit dealt, which the attack awards as
    /// `Stats.DAMAGE_DEALT_ABSORBED` to the player whose turn it is (see [`Mob::soak_hit`]).
    pub dealt_absorbed: i32,
    /// Tenths of damage this mob's Resistance took off a player's hit, which the attack
    /// awards as `Stats.DAMAGE_DEALT_RESISTED` the same way (`getDamageAfterMagicAbsorb`).
    pub dealt_resisted: i32,
    /// Whether the last `hurt_server` reached the `LivingEntity.hurtServer`
    /// tail (past every early return, the sulfur cube's included): the one
    /// place `PLAYER_HURT_ENTITY` may fire for a player's hit.
    pub hurt_tail_ran: bool,
    pub last_damage: Option<(Damage, i64)>,
    pub accepted_hit: Option<std::sync::Arc<crate::health::AcceptedHit>>,
    pub death_canceled: bool,
    /// `DamageSource.getDirectEntity` of `last_damage` when [`Damage`] cannot name it (a
    /// thrown potion, an area effect cloud, a command's explicit direct entity): its entity
    /// type, `Some(None)` for an explicitly absent direct entity, and `None` when the damage
    /// type itself names the projectile.
    pub last_direct: Option<Option<String>>,
    /// The command's direct score holder and whether it also caused this hit.
    pub last_direct_holder: Option<Box<(String, bool)>>,
    /// The saved compound of the projectile behind `last_damage` (its attack's
    /// [`crate::health::Attack::direct_nbt`]), for the kill's `killing_blow`; not saved.
    pub last_direct_nbt: Option<std::sync::Arc<horizon_core::nbt::Tag>>,
    /// `LivingEntity.combatTracker`: the hits taken lately.
    pub combat: combat::Tracker,
    /// Set by `remove`: the mob disappears without dying (conversion, despawn, pickup).
    pub removed: bool,
    /// What `mob_despawn` answered for this tick, read and reset by `check_despawn`.
    pub despawn: mod_api::Despawn,
    /// Client-side animation clocks (attack swing, eating, shaking...).
    pub anim: anim::AnimState,
    /// Attribute values that differ per mob (slime size, babies, effects).
    pub attrs: Attrs,
    /// The player riding this mob and its input.
    pub rider: Option<equine::Rider>,
    /// Events raised outside a tick (hurt and death sounds of damage taken
    /// from the game), handed over with the next tick's events or drained
    /// by the game.
    pub outbox: Vec<MobEvent>,
    /// The skin texture of a player mob (`PlayerInfo.getSkin`), which
    /// replaces the type's default when its download is ready.
    pub skin: Option<String>,
    /// `PlayerSkin.model` is `SLIM`: the player model with 3-pixel arms.
    pub slim: bool,
    /// The 3D skin layers feature's model for this player: its outer layer
    /// with every painted texel extruded (`skin_layers`, off by default).
    pub skin_3d: Option<Arc<Part>>,
    /// `PlayerSkin.cape`: a player's cape texture, once every download of
    /// its skin is ready.
    pub cape: Option<String>,
    /// A pose laid over this player's body after the vanilla animation (`anim::setup`), timed on
    /// `age`: a Horizon emote (docs/cosmetics.md), given by the game. Visual only.
    pub emote: Option<Arc<dyn anim::BodyPose>>,
    /// The parts of [`anim::BODY_PARTS`] a mod posed for this frame (`set_player_pose`), laid over the
    /// emote by `anim::setup`: None for a part it left to vanilla, and for the whole body while
    /// no mod poses it. Set by the game once a frame before drawing. Visual only.
    pub mod_pose: Option<Box<anim::ModPose>>,
    /// A mannequin's `DATA_PROFILE` (ResolvableProfile): the profile's
    /// `textures` property resolves to `skin` like a player's.
    pub profile: Option<horizon_protocol::entity_data::Profile>,
    /// The packs' random texture variants it wears (`random_textures::choose`).
    pub random_textures: random_textures::Choice,
    /// What `entity_size` answered for its pose and vanilla size (`EntityEvent.Size`):
    /// `dims` uses it while it holds.
    pub size_answer: Option<crate::pose::SizeAnswer>,
    /// True for a client's tracked copy of a server entity (`Mob::new_remote`): its pose
    /// is its synched `DATA_POSE`, not server-side bed/camel state.
    pub client_copy: bool,
}
/// A mannequin's `description` and `hide_description` (`Mannequin.updateDescription`):
/// the default `entity.minecraft.mannequin.label`, none at all, or a component.
#[derive(Clone, Debug, Default, PartialEq)]
pub enum MannequinDescription {
    #[default]
    Default,
    Hidden,
    Custom(horizon_core::nbt::Tag),
}
impl MannequinDescription {
    /// Cached default component (`entity.minecraft.mannequin.label`) to avoid per-tick allocations.
    pub fn default_component() -> &'static horizon_core::nbt::Tag {
        static DEFAULT: std::sync::OnceLock<horizon_core::nbt::Tag> = std::sync::OnceLock::new();
        DEFAULT.get_or_init(|| {
            horizon_core::nbt::Tag::compound([(
                "translate",
                horizon_core::nbt::Tag::String("entity.minecraft.mannequin.label".into()),
            )])
        })
    }

    /// `Mannequin.getDescription`: the component `DATA_DESCRIPTION` holds, none when hidden.
    pub fn component(&self) -> Option<horizon_core::nbt::Tag> {
        match self {
            Self::Default => Some(Self::default_component().clone()),
            Self::Hidden => None,
            Self::Custom(tag) => Some(tag.clone()),
        }
    }
    /// `DATA_DESCRIPTION` as a client reads it.
    pub fn from_component(tag: Option<&horizon_core::nbt::Tag>) -> Self {
        match tag {
            None => Self::Hidden,
            Some(tag) if tag == Self::default_component() => Self::Default,
            Some(tag) => Self::Custom(tag.clone()),
        }
    }
}

/// How a spawned-by-kind mob should be set up.
#[derive(Clone, Debug, Default)]
pub struct SpawnSetup {
    pub baby: bool,
    pub size: i32,
    pub yaw: f32,
    pub velocity: [f64; 3],
    pub health: Option<f32>,
    pub persistent: bool,
    pub variant: Option<u8>,
    /// Zombified piglins and zoglins wake up nauseous (`ConversionParams`).
    pub nausea: bool,
    /// Vexes: the summoning mob, the bound origin and the life in ticks.
    pub owner_mob: Option<u32>,
    pub home: Option<[i32; 3]>,
    pub life: Option<i32>,
    /// Whether to skip `finalizeSpawn`'s rolls (e.g. conversions or EntityType.create).
    pub skip_finalize: bool,
}
include!("mobs/seen.rs");

impl Mob {
    /// Its saved stacks as the game that owns `prototypes` takes them in
    /// (`ItemStack.CODEC`, `applyPatch`): its equipment, chest, carried inventory, an
    /// allay's item and a trader's results. A trade's costs are `ItemCost` predicates,
    /// not stacks: they keep what they require.
    pub fn clean_stacks(&mut self, prototypes: &crate::item_data::ItemPrototypes) {
        use crate::item_data::clean_stacks;
        let extra = &mut self.extra;
        clean_stacks(
            extra.equipment.stacks_mut().map(|(_, stack)| stack),
            prototypes,
        );
        clean_stacks(extra.items.iter_mut().flatten(), prototypes);
        clean_stacks(&mut extra.inventory, prototypes);
        if let Some(villager) = extra.villager.as_mut() {
            clean_stacks(&mut villager.inventory, prototypes);
        }
        if let Some(allay) = extra.allay.as_mut() {
            clean_stacks(allay.inventory.as_mut(), prototypes);
        }
        if let Some(trade) = extra.trade.as_mut() {
            clean_stacks(trade.offers.iter_mut().map(|o| &mut o.result), prototypes);
        }
    }

    /// [`Self::clean_stacks`] on a mob decoded from its saved `tag`. A villager's
    /// or piglin's carried stacks merge as they load (`SimpleContainer.fromItemList`),
    /// so they are read again from `tag`, each taken in before it merges.
    pub fn clean_saved_stacks(
        &mut self,
        tag: &horizon_core::nbt::Tag,
        prototypes: &crate::item_data::ItemPrototypes,
    ) {
        villager::reload_container(self, tag, prototypes);
        self.clean_stacks(prototypes);
    }

    /// The name used by command replies: CustomName, style and all, comes before the type.
    pub fn command_name(&self) -> crate::text::Text {
        villager::command_name(self)
    }

    /// What the mob holds and wears, by `EquipmentSlot` ordinal: main hand,
    /// off hand, feet, legs, chest, head, body and saddle
    /// (`ClientboundSetEquipmentPacket`'s slots).
    pub fn equipment_stacks(&self) -> horizon_items::equipment::Equipment {
        use horizon_items::equipment::{HEAD, MAINHAND};
        let mut out = self.extra.equipment.clone();
        // The worn armour keeps its stack: a dyed leather piece keeps its
        // colour, and the enchantments and trim come from `gear`.
        for slot in MAINHAND..=HEAD {
            if let Some(stack) = finalize::stored_stack(self, slot) {
                out.set(slot, Some(stack));
            }
        }
        out
    }
    /// Remove and return the complete body stack.
    pub fn take_body_equipment(&mut self) -> Option<crate::items::ItemStack> {
        let stack = self.equipment_stacks()[6].clone();
        self.extra.set_body_stack(None);
        stack
    }

    /// Set the complete equipment stack by the protocol slot ordinal.
    pub fn set_equipment_stack(
        &mut self,
        slot: usize,
        stack: Option<crate::items::ItemStack>,
    ) -> bool {
        if slot == 6 {
            self.extra.set_body_stack(stack);
            return true;
        }
        if slot == 7 {
            self.set_saddle(stack);
            return true;
        }
        let gear_slot = match slot {
            0 => gear::MAIN,
            1 => gear::OFF,
            2 => gear::FEET,
            3 => gear::LEGS,
            4 => gear::CHEST,
            5 => gear::HEAD,
            _ => return false,
        };
        if let Some(stack) = stack {
            finalize::set_item_stack(self, slot, stack);
        } else {
            self.extra.set_slot_stack(slot, None);
            gear::set(self, gear_slot, Vec::new());
        }
        true
    }

    /// `getAttributeValue(name)` of an attribute no record of the mob's own
    /// keeps: its live map's value (`Extra::live`, with what its gear and the
    /// gear's enchantments add). An unbuilt map is built first when its loaded
    /// entries or a mod's modifiers name the attribute; otherwise it would read
    /// `default`, the type's base, which is returned without building it.
    pub fn live_attribute(
        &self,
        catalog: &Arc<horizon_world::attributes::entity::Catalog>,
        name: &str,
        default: f64,
    ) -> f64 {
        let live = &self.extra.live;
        if live.built().is_none() && !live.unbuilt_names(name) {
            return default;
        }
        live.read(
            catalog,
            &self.kind.id,
            name,
            horizon_world::attribute_map::ValueKind::Computed,
            || {
                crate::entity_nbt::attribute_entries(self)
                    .into_iter()
                    .map(|(_, entry)| entry)
                    .collect()
            },
        )
        .unwrap_or(default)
    }

    /// `AttributeMap.getInstance(name)` of the mob's type: creates the
    /// attribute's instance at its base value once, when the type's supplier
    /// has it, and persists its saved entry then, so the save keeps it from
    /// then on. False when the type has no such attribute. Unlike
    /// [`Mob::live_attribute`], a read, this is creation on purpose: only the
    /// call sites vanilla makes through `getInstance` use it.
    pub fn ensure_attribute_instance(
        &mut self,
        catalog: &Arc<horizon_world::attributes::entity::Catalog>,
        name: &str,
    ) -> bool {
        // The seed is only read when the map is not built yet.
        let seed = if self.extra.live.built().is_none() {
            crate::entity_nbt::attribute_entries(self)
                .into_iter()
                .map(|(_, entry)| entry)
                .collect()
        } else {
            Vec::new()
        };
        self.extra
            .live
            .ensure_instance(catalog, &self.kind.id, name, || seed)
    }
    pub fn burning_time(&self) -> f64 {
        let base = finalize::value(self, finalize::Attr::BurningTime);
        let protection: u32 = gear::ARMOR
            .into_iter()
            .map(|slot| gear::level(self, slot, "minecraft:fire_protection"))
            .sum();
        (base - 0.15 * f64::from(protection)).max(0.0)
    }
    /// Entity.isOnFire: fire-immune mobs never count as burning, even on the
    /// tick a sun or fire check set their timer before `base_tick` clears it.
    pub fn is_on_fire(&self) -> bool {
        !self.kind.flags.fire_immune && self.fire_ticks > 0
    }
    /// `Entity.isOnFire` as the type answers it: a charged blaze is on fire too, though it is
    /// fire-immune and no fire timer runs (`Blaze.isOnFire`).
    pub fn is_on_fire_by_type(&self) -> bool {
        self.is_on_fire() || self.species() == Species::Blaze && self.extra.flag
    }
    /// `Entity.isCrouching`: the crouching pose, and for a fox its own flag (`Fox.isCrouching`),
    /// which leaves the pose alone.
    pub fn is_crouching(&self) -> bool {
        match self.species() {
            Species::Fox => fox::flag(self, fox::CROUCHING),
            _ => sync::pose_id(self) == sync::CROUCHING,
        }
    }
    /// `Mob.isAggressive`: the mob flag, and for a panda its gene ([`panda::is_aggressive`]).
    pub fn is_aggressive(&self) -> bool {
        match self.species() {
            Species::Panda => panda::is_aggressive(self),
            _ => self.ai.aggressive,
        }
    }
    pub fn ignite_for_ticks(&mut self, ticks: i32) {
        self.fire_ticks = self
            .fire_ticks
            .max((f64::from(ticks) * self.burning_time()).ceil() as i32);
        self.ticks_frozen = 0;
    }
    /// `Entity.extinguishFire`: a burning mob first plays the extinguish sound
    /// (`playEntityOnFireExtinguishedSound`: volume 0.7, pitch from two draws
    /// of its random, at its feet), then `clearFire` keeps only the
    /// fire-immune countdown.
    pub fn extinguish_fire(&mut self) {
        if self.is_on_fire() {
            let pitch = 1.6 + (self.random.next_float() - self.random.next_float()) * 0.4;
            // On the mob's own source: a burning zombie hisses on Hostile.
            let sound = self.played_sound("entity.generic.extinguish_fire", 0.7, pitch);
            self.outbox.push(sound);
        }
        self.fire_ticks = self.fire_ticks.min(0);
    }
    /// `Entity.isFullyFrozen`.
    pub fn is_fully_frozen(&self) -> bool {
        self.ticks_frozen >= crate::motion::PlayerMotion::TICKS_REQUIRED_TO_FREEZE
    }

    /// What other mobs see of this one this tick, its villager food counted by `items` (`_player`
    /// is unused: it keyed the villager reputation that nothing read). Inline: the game's snapshot
    /// of every mob writes each one in its slot, not through a copy.
    #[inline]
    pub fn seen(&self, _player: Option<[i32; 4]>, items: &crate::items::Items) -> Seen {
        let (m, villager) = (self, self.species() == Species::Villager);
        let (bounds, eye_height) = m.bounds_and_eye_height();
        // The attributes a foal is drawn from; nothing else reads another mob's.
        let breeds_attributes = equine::is_equine(m.species()) || camel::is_camel(m.species());
        let base = |attribute| {
            if breeds_attributes {
                finalize::base_value(m, attribute)
            } else {
                0.0
            }
        };
        Seen {
            kind: Arc::clone(&m.kind),
            in_water: self.fluids.in_water,
            playing_dead: axolotl::is_playing_dead(self),
            last_damage: self.last_damage.map(|(d, _)| d),
            id: m.id,
            species: m.species(),
            position: m.position,
            bounds,
            hitbox: m.hitbox_of(bounds),
            eye_y: m.position.y + eye_height,
            alive: m.alive(),
            removed: m.removed,
            invulnerable: m.is_invulnerable(),
            baby: m.is_baby(),
            no_ai: m.no_ai,
            player_controlled: equine::controlled(m),
            // A villager is "in love" when it is willing to breed (`canBreed`).
            in_love: if villager {
                villager::can_breed(m, items)
            } else {
                m.extra.in_love > 0
            },
            tame: m.extra.tame,
            bred: m.extra.bred,
            owner: m.extra.owner,
            invisible: m.invisible || m.has_effect("minecraft:invisibility"),
            hostile: m.is_enemy(),
            targetable: !m.behaviour.untargetable,
            target: m.ai.target,
            health: m.health,
            variant: m.extra.variant,
            size: m.extra.size,
            color: m.extra.color,
            job: villager
                .then_some(m.extra.home)
                .flatten()
                .filter(|&p| villager_brain::ticket_current(m, p)),
            bed: villager
                .then_some(m.extra.bed)
                .flatten()
                .filter(|&p| villager_brain::ticket_current(m, p)),
            yaw: m.yaw,
            velocity: m.velocity,
            known_speed: m.position.subtract(m.previous),
            leash: m.extra.leash,
            caravan: caravan::head_of(m),
            school: (m.extra.leader, m.extra.followers),
            section: (m.extra.section, m.extra.section_seq),
            delay: m.extra.ints[5],
            hurt_by: m.ai.last_hurt_by.map(|w| (w, m.ai.last_hurt_by_time)),
            last_hurt_mob: m.last_hurt_mob,
            cover: visibility::cover(m, items),
            panicking: m.ai.panicking,
            active_raid: raider::has_active_raid(m),
            opened_chest: m.extra.opened_chest,
            passenger: m.extra.mount.is_some(),
            vehicle: m.extra.mount,
            pushable: m.pushable(),
            sleeping: m.is_sleeping(),
            cold_strider: strider::suffocating(m),
            blind: ravager::blind(m),
            category: m.category(),
            potential_job: villager_brain::potential_job_site(m)
                .filter(|&p| villager_brain::ticket_current(m, p)),
            meeting: villager
                .then_some(m.extra.meeting)
                .flatten()
                .filter(|&p| villager_brain::ticket_current(m, p)),
            profession: villager.then(|| m.extra.profession.index()).flatten(),
            custom_profession: villager::seen_profession_name(m, villager),
            secondary_variant: m.extra.variant2,
            xp: villager::xp(m),
            villager: villager.then(|| Arc::new(villager::seen(m, items))),
            // The health stays the attribute's value: `canParent` compares the
            // partner's health with `getMaxHealth`.
            stats: [
                f64::from(m.attrs.max_health),
                base(finalize::Attr::JumpStrength),
                base(finalize::Attr::MovementSpeed),
            ],
            sitting: m.extra.sitting,
            sitting_pose: m.extra.sitting_pose,
            silent: m.silent,
            lying: m.species() == Species::Cat && (m.extra.flag || m.extra.relax_one),
            ridden: m.rider.is_some() || m.extra.rider.is_some() || m.extra.mount.is_some(),
            is_vehicle: equine::is_vehicle(m),
            still: m.species() == Species::HappyGhast && happy_ghast::on_still_timeout(m),
            armadillo_scared: m.species() == Species::Armadillo && armadillo::scared(m),
            carrying: m.rider.is_some() || m.extra.rider.is_some(),
            collisions: 0,
            knockback_resistance: m.attrs.knockback_resistance,
            effects: m
                .extra
                .effects
                .iter()
                .map(|e| e.id.trim_start_matches("minecraft:"))
                .collect(),
            hunted_recently: m.species() == Species::Piglin && m.extra.piglin.hunted_recently(),
            hurt_recently: m.species() == Species::Piglin && m.extra.piglin.hurt,
            huntable: m.species() == Species::Hoglin && !m.is_baby() && !m.extra.cannot_be_hunted,
            cannot_hunt: m.extra.piglin.cannot_hunt,
            angry_at: (matches!(m.species(), Species::Piglin | Species::PiglinBrute)
                && m.extra.anger > 0)
                .then_some(m.extra.piglin.angry_at)
                .flatten(),
            follow_range: m.attrs.follow_range,
        }
    }
    /// `EntityType.getCategory`'s name.
    pub fn category(&self) -> &'static str {
        match self.kind.category.as_str() {
            "monster" => "monster",
            "creature" => "creature",
            "ambient" => "ambient",
            "axolotls" => "axolotls",
            "underground_water_creature" => "underground_water_creature",
            "water_creature" => "water_creature",
            "water_ambient" => "water_ambient",
            _ => "misc",
        }
    }
}
impl Mob {
    /// `LivingEntity.isSleeping`: a villager or a wandering trader in its bed, or a fox asleep,
    /// which has no bed (`Fox.isSleeping` is its own flag).
    pub fn is_sleeping(&self) -> bool {
        villager::sleeping(self) || self.species() == Species::Fox && fox::flag(self, fox::SLEEPING)
    }
}

/// The part of `LivingEntity.canUsePortal` a mob's own state decides: it is alive,
/// not sleeping (including fox sleep, but not bat resting or cat lying),
/// it is not a boss that never travels, and — over `Monster.canUsePortal` —
/// it is not a creaking bound to a heart (`Creaking.canUsePortal`). The
/// rides and the players a side carries are the caller's half.
pub fn mob_can_use_portal(m: &Mob) -> bool {
    m.alive() && !m.is_sleeping() && m.species() != Species::Wither && creaking::can_use_portal(m)
}

/// While the mob at `at` ticks, the CPU starts loading the rows of the ones after it: a level's
/// mobs are far more memory than the caches near the core hold, and each tick reads most of
/// its row.
pub fn load_ahead(mobs: &[Mob], snapshot: &[Seen], at: usize) {
    use horizon_simd::prefetch::prefetch_read;
    if let Some(next) = snapshot.get(at + 1) {
        prefetch_read(next);
    }
    if let Some(next) = mobs.get(at + 1) {
        prefetch_read(&*next.ai);
    }
    if let Some(later) = mobs.get(at + 2) {
        prefetch_read(later);
    }
}

impl Mob {
    /// The head pitch the model is posed at, this tick's then the last tick's: a mod's
    /// [`shown_head_pitch`](Extra::shown_head_pitch) where it set one, else the look's.
    pub fn posed_head_pitch(&self) -> [f32; 2] {
        let [pitch, previous] = self.extra.shown_head_pitch;
        [
            pitch.unwrap_or(self.head_pitch),
            previous.unwrap_or(self.previous_head_pitch),
        ]
    }

    /// A mob as its authoritative side builds it — spawned, or loaded from a
    /// chunk (`Mob.finalizeSpawn` runs around it): the species' own goals, then
    /// the goals every mod part attached to its type (arismoko/horizon#1077), vanilla's
    /// `registerGoals` moment.
    pub fn new(id: u32, kind: Arc<MobType>, position: Vec3, yaw: f32) -> Self {
        Self::with_random(id, kind, position, yaw, entity_random(id, position))
    }
    pub fn with_random(
        id: u32,
        kind: Arc<MobType>,
        position: Vec3,
        yaw: f32,
        random: EntityRandom,
    ) -> Self {
        let mut mob = Self::remote_with_random(id, kind, position, yaw, random);
        // The parts a mod attached to this entity type add their goals right
        // after the species' own (arismoko/horizon#1077): vanilla's `registerGoals` moment,
        // which belongs to the authoritative construction. A type with no
        // brain is told so at the same moment (arismoko/horizon#824); a brain-driven type
        // registers its behaviors at the brain's own construction.
        part_goals::attach(&mut mob);
        mod_behaviors::attach_at_construction(&mob);
        mob
    }
    /// The same construction without the mod parts' goals: a client's copy of
    /// a server's mob, from its spawn packet. The species' goals stand — the
    /// client's own reads of its copy ask them — but a mod part's
    /// `register_goals` runs nowhere here: the authoritative side already ran
    /// it for the mob itself, and a copy's would only allocate goal state no
    /// tick runs (arismoko/horizon#1077).
    pub fn new_remote(id: u32, kind: Arc<MobType>, position: Vec3, yaw: f32) -> Self {
        let mut mob =
            Self::remote_with_random(id, kind, position, yaw, entity_random(id, position));
        mob.client_copy = true;
        mob
    }
    pub(crate) fn remote_with_random(
        id: u32,
        kind: Arc<MobType>,
        position: Vec3,
        yaw: f32,
        random: EntityRandom,
    ) -> Self {
        let mut mob = Self {
            vehicle_view: VehicleView::default(),
            emote: None,
            mod_pose: None,
            attachment_lifetime: Default::default(),
            join: Default::default(),
            id,
            health: kind.max_health,
            position,
            previous: position,
            velocity: Vec3::ZERO,
            yaw,
            previous_yaw: yaw,
            body_yaw: yaw,
            previous_body_yaw: yaw,
            head_yaw: yaw,
            previous_head_yaw: yaw,
            head_pitch: 0.0,
            previous_head_pitch: 0.0,
            on_ground: false,
            horizontal_collision: false,
            vertical_collision: false,
            vertical_collision_below: false,
            needs_sync: false,
            pushed: Vec::new(),
            sync_position: false,
            gear_knockback_resistance: None,
            hurt_time: 0,
            invulnerable: 0,
            invulnerable_time: 0,
            death_time: 0,
            impulse_grace_time: 0,
            impulse_impact_pos: None,
            age: 0,
            limb_position: 0.0,
            limb_speed: 0.0,
            previous_limb_speed: 0.0,
            swell: 0,
            previous_swell: 0,
            max_swell: 30,
            // Mob.ambientSoundTime starts at 0.
            ambient_timer: 0,
            fall_distance: 0.0,
            stuck_multiplier: Vec3::ZERO,
            piston: Default::default(),
            persistent: false,
            random,
            ai: Box::default(),
            extra: Extra::default(),
            fluids: living::Fluids::default(),
            fluid_measure: None,
            mod_effect_ticks: 0,
            was_eye_in_water: false,
            first_tick: true,
            no_gravity: false,
            no_physics: false,
            supporting: None,
            on_ground_no_blocks: false,
            standing_on: None,
            no_ai: false,
            behaviour: Default::default(),
            silent: false,
            invulnerable_flag: false,
            attacker_aim: None,
            creative_attacker: false,
            projectile_motion: None,
            climbing: false,
            on_climbable: false,
            entity_ticking: true,
            fire_ticks: 0,
            ticks_frozen: 0,
            in_powder_snow: false,
            was_in_powder_snow: false,
            glowing: false,
            air: 300,
            last_hurt: 0.0,
            last_hurt_mob: None,
            absorption: 0.0,
            dealt_absorbed: 0,
            dealt_resisted: 0,
            hurt_tail_ran: false,
            last_damage: None,
            accepted_hit: None,
            death_canceled: false,
            last_direct: None,
            last_direct_holder: None,
            last_direct_nbt: None,
            combat: combat::Tracker::default(),
            removed: false,
            despawn: mod_api::Despawn::Default,
            custom_name: None,
            custom_name_text: None,
            name_visible: false,
            invisible: false,
            effects_dirty: true,
            effects_revision: 0,
            anim: anim::AnimState::default(),
            rider: None,
            outbox: Vec::new(),
            skin: None,
            slim: false,
            skin_3d: None,
            cape: None,
            profile: None,
            random_textures: Default::default(),
            size_answer: None,
            client_copy: false,
            attrs: Attrs {
                speed: kind.speed,
                attack_damage: kind.attack_damage,
                attack_knockback: kind.attack_knockback,
                max_health: kind.max_health,
                follow_range: kind.follow_range,
                knockback_resistance: kind.knockback_resistance,
                spawn_reinforcements: kind.spawn_reinforcements,
                jump_strength: kind.jump_strength,
            },
            kind,
        };
        // setCanPickUpLoot(true) in the Villager, AbstractPiglin, Dolphin,
        // Fox and Panda constructors (an allay's is false until it holds
        // something: it overrides canPickUpLoot).
        mob.extra.pick_up_loot = matches!(
            mob.species(),
            Species::Villager
                | Species::Piglin
                | Species::PiglinBrute
                | Species::Dolphin
                | Species::Fox
                | Species::Panda
        );
        // Salmon.defineSynchedData: DATA_TYPE starts at Variant.DEFAULT (MEDIUM,
        // id 1), so a salmon finalizeSpawn never sized keeps the type's box.
        if mob.species() == Species::Salmon {
            mob.extra.variant = 1;
        }
        zombie_villager::constructor_draws(&mut mob);
        neutral_anger::init(&mut mob);
        // `Creeper.explosionRadius = 3` until a save or a command sets it.
        mob.extra.explosion_radius = 3;
        // The PathNavigation constructor: the base follow range.
        mob.ai.nav.max_visited_nodes = (mob.kind.follow_range * 16.0).floor() as i32;
        ai::register(&mut mob);
        mob
    }
    /// `Mob.canPickUpLoot`, with the overrides: an allay that holds
    /// something off its pickup cooldown, a sulfur cube with no block.
    pub fn can_pick_up_loot(&self) -> bool {
        match self.species() {
            Species::Allay => allay::can_pick_up_loot(self),
            Species::SulfurCube => !sulfur_cube::has_body(self),
            _ => self.extra.pick_up_loot,
        }
    }
    #[inline]
    /// `LivingEntity.getHitbox`: a rider's box starts no lower than its seat
    /// (`vehicle.getPassengerRidingPosition(this).y`).
    pub fn hitbox(&self) -> Aabb {
        self.hitbox_of(self.bounds())
    }
    /// [`Self::hitbox`] from its [`Self::bounds`].
    fn hitbox_of(&self, b: Aabb) -> Aabb {
        match self.extra.seat.filter(|s| self.extra.mount == Some(s.0)) {
            Some((_, offset, _)) => {
                let (lo, hi) = (b.min_position(), b.max_position());
                let y = (self.position.y + offset).max(lo.y);
                Aabb::new(Vec3::new(lo.x, y, lo.z), hi)
            }
            None => b,
        }
    }
    /// `Mob.getAttackBoundingBox(range)`: its box, widened to its vehicle's
    /// (`vehicle`, when it rides) on x and z, grown by `range` on x and z.
    pub fn attack_box(&self, range: f64, vehicle: Option<Aabb>) -> Aabb {
        let b = self.bounds();
        let (mut lo, mut hi) = (b.min_position(), b.max_position());
        if let Some(vehicle) = vehicle.filter(|_| self.extra.mount.is_some()) {
            let (vlo, vhi) = (vehicle.min_position(), vehicle.max_position());
            lo = Vec3::new(lo.x.min(vlo.x), lo.y, lo.z.min(vlo.z));
            hi = Vec3::new(hi.x.max(vhi.x), hi.y, hi.z.max(vhi.z));
        }
        Aabb::new(lo, hi).inflate(Vec3::new(range, 0.0, range))
    }
    /// `positionRider` seated it on vehicle `id`: its own vehicle attachment
    /// and the vehicle's box, good while it rides that vehicle.
    pub fn seated(&mut self, id: u32, offset: f64, vehicle: Aabb) {
        self.extra.seat = Some((id, offset, vehicle));
    }
    pub fn bounds(&self) -> Aabb {
        self.bounds_at(self.position)
    }
    /// [`Self::bounds`] and [`Self::eye_height`] from one read of its size.
    fn bounds_and_eye_height(&self) -> (Aabb, f64) {
        let (width, height, eye_height) = self.dims();
        let bounds = if self.kind.species == Species::Shulker {
            self.bounds()
        } else {
            Self::box_at(self.position, width, height)
        };
        (bounds, eye_height)
    }
    /// `Entity.makeBoundingBox(position)`.
    pub fn bounds_at(&self, position: Vec3) -> Aabb {
        // Shulker.makeBoundingBox: the lid's lift, not the dimensions, unless an
        // `entity_size` answer currently holds for its pose and vanilla size.
        if self.kind.species == Species::Shulker
            && self
                .size_answer
                .and_then(|a| a.holds(self.pose(), self.vanilla_dims()))
                .is_none()
        {
            return shulker::bounds_at(self, position);
        }
        // `width()` and `height()` in one `dims()`: every box asked for (each
        // collision, push and cart test) read the whole size twice.
        let (width, height, _) = self.dims();
        Self::box_at(position, width, height)
    }
    /// `EntityDimensions.makeBoundingBox(position)`.
    fn box_at(position: Vec3, width: f64, height: f64) -> Aabb {
        let w = f64::from(width as f32) / 2.0;
        Aabb::new(
            Vec3::new(position.x - w, position.y, position.z - w),
            Vec3::new(
                position.x + w,
                position.y + f64::from(height as f32),
                position.z + w,
            ),
        )
    }
    /// `CombatTracker.recordDamage`: a hit that took `damage` health, with
    /// the fall it ends.
    pub fn record_damage(&mut self, source: Damage, damage: f32) {
        let entry = combat::Entry {
            source,
            damage,
            in_water: self.fluids.in_water,
            fall_distance: self.fall_distance as f32,
        };
        self.combat.record(entry, self.age);
    }
    #[inline]
    pub fn alive(&self) -> bool {
        self.health > 0.0
    }
    /// The hurt entity's read-only snapshot for a damage hook's level host
    /// (`LevelRandomHost::hit_entity`): its id, position, health, maximum health, absorption
    /// and whether it is alive, as it stands in the middle of its own tick.
    pub fn hit_entity(&self) -> mod_api::HitEntity {
        mod_api::HitEntity::new(
            self.id as i32,
            self.position,
            self.health,
            self.attrs.max_health,
            self.absorption,
            self.alive(),
        )
    }
    /// `Entity.isInvulnerable` (arismoko/horizon#916): the permanent `Invulnerable` flag or
    /// the temporary window `invulnerableTime > 0` — what damage refusal
    /// (`isInvulnerableToBase`) and enemy targeting (`canBeSeenAsEnemy`)
    /// both read.
    pub fn is_invulnerable(&self) -> bool {
        self.invulnerable_flag || self.invulnerable_time > 0
    }
    pub fn hostile(&self) -> bool {
        self.kind.category == "monster"
    }
    /// `instanceof Enemy`: its type's ([`MobType::is_enemy`]).
    pub fn is_enemy(&self) -> bool {
        self.kind.is_enemy()
    }
    #[inline]
    pub fn species(&self) -> Species {
        self.kind.species
    }
    /// Entity.getMaxAirSupply and the aquatic species' overrides.
    pub fn max_air_supply(&self) -> i32 {
        match self.species() {
            Species::Axolotl => axolotl::MAX_AIR,
            Species::Dolphin => 4800,
            _ => 300,
        }
    }
    /// `Entity.getSoundSource`: the mixer group this mob's sounds play in,
    /// hostile for a killer bunny whatever its species' default.
    pub fn sound_source(&self) -> mod_api::SoundSource {
        if (self.species() == Species::Rabbit && self.extra.variant == rabbit::EVIL)
            || ai::hostile_species(self.species())
        {
            mod_api::SoundSource::Hostile
        } else {
            mod_api::SoundSource::Neutral
        }
    }
    /// `Mob.getMainArm`: the left arm when the mob is left-handed, a player's
    /// `mainHand` option for a player mob.
    pub fn main_arm_left(&self) -> bool {
        self.extra.main_hand_left || self.extra.left_handed
    }
    /// `LivingEntity.isSwinging`: whether the entity is currently swinging an arm.
    /// The local player model mirrors its swing through `swing_right_arm`, other
    /// humanoids through `ai.swinging`.
    pub fn is_swinging(&self) -> bool {
        self.ai.swinging || self.extra.swing_right_arm.is_some()
    }
    /// One game tick. Returns false once the mob should be removed.
    pub fn tick(
        &mut self,
        w: &MobWorld,
        level: &mut DamageLevel<'_>,
        events: &mut Vec<MobEvent>,
    ) -> bool {
        self.prepare_tick();
        neutral_anger::around_tick(self, w.game_time, |m| ai::tick(m, w, level, events))
    }
    /// A game-owned tick may pause before fox consumption to release its loans.
    pub fn tick_until_consumption(
        &mut self,
        w: &MobWorld,
        level: &mut DamageLevel<'_>,
        events: &mut Vec<MobEvent>,
    ) -> ai::TickProgress {
        self.prepare_tick();
        neutral_anger::tick_until_consumption(self, w, level, events)
    }
    pub(crate) fn prepare_tick(&mut self) {
        self.track_section();
        // LivingEntity.tick: CombatTracker.recheckStatus.
        let alive = self.alive();
        self.combat.recheck(alive, self.age);
        self.extra.stuck.tick();
    }

    /// Whether this mob is a stationary, immovable, invulnerable mannequin whose tick has no
    /// block-contact, damage, or finite-effect countdown side effects once verified for the
    /// current `(world.revision, position)` stamp.
    pub fn is_static_mannequin(&self) -> bool {
        self.species() == Species::Mannequin
            && self.extra.immovable
            && self.invulnerable_flag
            && !self.removed
            && self.alive()
            && !self.first_tick
            && !self.effects_dirty
            && self.extra.mount.is_none()
            && self.rider.is_none()
            && self.extra.rider.is_none()
            && self.extra.leash.is_none()
            && self.extra.leash_pending.is_none()
            && self.fire_ticks == 0
            && self.ticks_frozen == 0
            && self.hurt_time == 0
            && self.invulnerable == 0
            && self.invulnerable_time == 0
            && self.ai.last_hurt_by_player == 0
            && self.last_hurt_mob.is_none()
            && self.ai.last_hurt_by_player_ref.is_none()
            && self.impulse_grace_time == 0
            && self.impulse_impact_pos.is_none()
            && !self.ai.swinging
            && self.velocity == Vec3::ZERO
            && self.position == self.previous
            && !self.fluids.in_water
            && !self.fluids.in_lava
            && !self.in_powder_snow
            && !self.was_in_powder_snow
            && self.air >= self.max_air_supply()
            && self.outbox.is_empty()
            && self.extra.effect_chains.is_empty()
            && self.extra.effects.iter().all(|e| {
                e.duration == -1
                    && matches!(
                        e.id,
                        "minecraft:resistance"
                            | "minecraft:fire_resistance"
                            | "minecraft:water_breathing"
                            | "minecraft:invisibility"
                            | "minecraft:night_vision"
                            | "minecraft:slow_falling"
                            | "minecraft:glowing"
                            | "minecraft:speed"
                            | "minecraft:slowness"
                    )
            })
    }
    /// The section the mob is in, noted when it changes (`EntitySection` lists).
    fn track_section(&mut self) {
        static SEQUENCE: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
        let section = [
            (self.position.x.floor() as i32) >> 4,
            (self.position.y.floor() as i32) >> 4,
            (self.position.z.floor() as i32) >> 4,
        ];
        if self.extra.section_seq == 0 || section != self.extra.section {
            self.extra.section = section;
            self.extra.section_seq = SEQUENCE.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        }
    }
    pub fn distance_to(&self, p: [f64; 3]) -> f64 {
        let d = [
            p[0] - self.position.x,
            p[1] - self.position.y,
            p[2] - self.position.z,
        ];
        (d[0] * d[0] + d[1] * d[1] + d[2] * d[2]).sqrt()
    }
    pub fn distance_sqr(&self, p: Vec3) -> f64 {
        (p.x - self.position.x).powi(2)
            + (p.y - self.position.y).powi(2)
            + (p.z - self.position.z).powi(2)
    }
    /// Movement speed attribute bonus (baby zombies, sprinting modifiers).
    /// MOVEMENT_SPEED including the modifiers Speed and Slowness stored.
    pub fn movement_speed(&self) -> f64 {
        // Soul Speed's `add_value` modifier adds to the base before the multipliers.
        let soul = self
            .extra
            .location_effects
            .as_ref()
            .map_or(0.0, |l| l.speed);
        let mut v = strider::movement_speed(self, witch::speed(self, self.attrs.speed + soul))
            * self.speed_bonus();
        // LivingEntity.SPEED_MODIFIER_SPRINTING: 0.3F, ADD_MULTIPLIED_TOTAL.
        if self.extra.sprinting {
            v *= 1.0 + f64::from(0.3f32);
        }
        // `AttributeInstance.calculateValue` ends with `RangedAttribute.sanitizeValue`.
        self.kind.attribute_bounds.sanitize(
            finalize::Attr::MovementSpeed,
            v * finalize::effect_speed_factor(self),
        )
    }
    pub fn speed_bonus(&self) -> f64 {
        ai::speed_bonus(self)
    }
    pub fn center(&self) -> [f64; 3] {
        [
            self.position.x,
            self.position.y + f64::from(self.height()) / 2.0,
            self.position.z,
        ]
    }
    /// `Entity.playSound(event, 1.0, 1.0)`: at the feet, and nothing while silent.
    pub fn sound(&self, event: &'static str, events: &mut Vec<MobEvent>) {
        events.extend(self.play_sound(event, 1.0, 1.0));
    }
    /// `Entity.playSound(event, volume, pitch)`: the sound at the entity's
    /// feet, or nothing while it is silent. Draw a random pitch before calling
    /// it, as Java computes its arguments before `isSilent` is read.
    pub fn play_sound(&self, event: &'static str, volume: f32, pitch: f32) -> Option<MobEvent> {
        let at = [self.position.x, self.position.y, self.position.z];
        (!self.silent).then_some(MobEvent::Sound(event, at, volume, pitch))
    }
    /// `Mob.getAmbientSoundInterval`; `HappyGhast` waits six times as long
    /// while it carries a passenger.
    pub fn ambient_interval(&self) -> i32 {
        let ridden = self.rider.is_some() || self.extra.rider.is_some();
        if self.species() == Species::HappyGhast && ridden {
            self.kind.ambient_interval.wrapping_mul(6)
        } else {
            self.kind.ambient_interval
        }
    }
    /// LivingEntity.getVoicePitch.
    pub fn voice_pitch(&mut self) -> f32 {
        let declared = self.kind.sound_overrides.voice_pitch;
        let base = declared.unwrap_or(1.0);
        // HappyGhast.getVoicePitch: always 1.0 (or declared base), babies and all.
        if self.species() == Species::HappyGhast {
            return base;
        }
        // Parrot.getVoicePitch is `getPitch(random)`, the plain 1.0 ± 0.2 an
        // adult gets below: a parrot is never a baby (`Parrot.canBeABaby`), so
        // the 1.5 `AgeableMob` gives a baby cannot reach it and the override
        // needs no arm of its own.
        // ZombieVillager.getVoicePitch: babies are 2.0, not 1.5.
        let baby = if self.species() == Species::ZombieVillager {
            2.0
        } else {
            1.5
        };
        let pitch = (self.random.next_float() - self.random.next_float()) * 0.2
            + if self.is_baby() { baby * base } else { base };
        // Bat.getVoicePitch: a little lower.
        if self.species() == Species::Bat && declared.is_none() {
            pitch * 0.95
        } else {
            pitch
        }
    }
    /// Mob.playSound with LivingEntity.getVoicePitch.
    pub fn voice(&mut self, event: &'static str, events: &mut Vec<MobEvent>) {
        // Java draws the pitch before `Entity.playSound` looks at isSilent, so a
        // silent entity draws it and then plays nothing.
        let pitch = self.voice_pitch();
        if self.silent {
            return;
        }
        // Entity.playSound: at the entity's feet.
        events.push(self.played_sound(event, ai::sound_volume(self), pitch));
    }
    /// `Entity.playSound(sound, volume, pitch)`: `sound` at the mob's feet on
    /// its own `getSoundSource`, whatever the event's name says (a cow's
    /// `block.grass.step` on Neutral, a zombie's
    /// `entity.generic.extinguish_fire` on Hostile). It stays a plain `Sound`
    /// when the name table (`settings::sound_source`) already gives that
    /// source, so a reader of `Sound` sees no change; otherwise it is a
    /// `SourcedSound`.
    pub fn played_sound(&self, sound: &'static str, volume: f32, pitch: f32) -> MobEvent {
        let at = [self.position.x, self.position.y, self.position.z];
        let source = self.sound_source();
        if crate::settings::sound_source(sound) == source.index() {
            MobEvent::Sound(sound, at, volume, pitch)
        } else {
            MobEvent::SourcedSound(sound, source, at, volume, pitch)
        }
    }
    /// `played_sound` for a sound id that may not be static (a block's own
    /// sound type): `SoundId` or `SourcedSoundId`.
    pub fn played_sound_id(
        &self,
        sound: std::borrow::Cow<'static, str>,
        volume: f32,
        pitch: f32,
    ) -> MobEvent {
        let sound = match sound {
            std::borrow::Cow::Borrowed(name) => return self.played_sound(name, volume, pitch),
            std::borrow::Cow::Owned(name) => name,
        };
        let at = [self.position.x, self.position.y, self.position.z];
        let source = self.sound_source();
        if crate::settings::sound_source(&sound) == source.index() {
            MobEvent::SoundId(sound, at, volume, pitch)
        } else {
            MobEvent::SourcedSoundId(sound, source, at, volume, pitch)
        }
    }
}

impl Mob {
    /// The saddle worn, with its components.
    pub fn saddle_item(&self) -> Option<crate::items::ItemStack> {
        self.extra
            .equipment
            .get(horizon_items::equipment::SADDLE)
            .cloned()
    }
    /// Wear (or take off) a saddle stack, keeping its components.
    pub fn set_saddle(&mut self, saddle: Option<crate::items::ItemStack>) {
        self.extra
            .equipment
            .set(horizon_items::equipment::SADDLE, saddle);
    }
}

impl crate::join_seq::Joined for Mob {
    fn join_seq(&self) -> crate::join_seq::JoinSeq {
        self.join
    }

    fn set_join_seq(&mut self, seq: crate::join_seq::JoinSeq) {
        self.join = seq;
    }

    fn touch(&mut self) {
        self.vehicle_view = VehicleView::default();
    }
}
horizon_mod_runtime::impl_attachment_lifetime!(Mob);

#[cfg(test)]
#[path = "mobs/lighting_tests.rs"]
mod lighting_tests;

#[cfg(test)]
#[path = "mobs/content_box_tests.rs"]
mod content_box_tests;

#[cfg(test)]
#[path = "mobs/tests/allay_damage_identity_tests.rs"]
mod allay_damage_identity_tests;
#[cfg(test)]
mod armor_hurt_tests;
#[cfg(test)]
#[path = "mobs/tests/collision_shape_tests.rs"]
mod collision_shape_tests;
#[cfg(test)]
#[path = "mobs/tests/effect_refusal_tests.rs"]
mod effect_refusal_tests;
#[cfg(test)]
#[path = "mobs/tests/elytra_tests.rs"]
mod elytra_tests;
#[cfg(test)]
#[path = "mobs/tests/fire_resistance_damage_tests.rs"]
mod fire_resistance_damage_tests;
#[cfg(test)]
mod guardian_tests;
#[cfg(test)]
#[path = "mobs/tests/held_stack_tests.rs"]
mod held_stack_tests;
#[cfg(test)]
#[path = "mobs/tests/hidden_speed_mob_tick_tests.rs"]
mod hidden_speed_mob_tick_tests;
#[cfg(test)]
#[path = "mobs/tests/hurt_cooldown_incoming_tests.rs"]
mod hurt_cooldown_incoming_tests;
#[cfg(test)]
#[path = "mobs/tests/magic_absorb_tests.rs"]
mod magic_absorb_tests;
#[cfg(test)]
#[path = "mobs/tests/model_document_sharing_tests.rs"]
mod model_document_sharing_tests;
#[cfg(test)]
#[path = "mobs/tests/named_damage_tests.rs"]
mod named_damage_tests;
#[cfg(test)]
#[path = "mobs/tests/pending_push_tests.rs"]
mod pending_push_tests;
#[cfg(test)]
#[path = "mobs/tests/push_tests.rs"]
mod push_tests;
#[cfg(test)]
#[path = "mobs/tests/sensor_scan_tests.rs"]
pub(crate) mod sensor_scan_tests;
#[cfg(test)]
#[path = "mobs/tests/silent_voice_tests.rs"]
mod silent_voice_tests;
#[cfg(test)]
#[path = "mobs/tests/spear_knockback_tests.rs"]
mod spear_knockback_tests;
#[cfg(test)]
#[path = "mobs/tests/teams_tests.rs"]
mod teams_tests;
#[cfg(test)]
#[path = "mobs/tests/totem_tests.rs"]
mod totem_tests;
#[cfg(test)]
#[path = "mobs/tests/visibility_percent_tests.rs"]
mod visibility_percent_tests;
