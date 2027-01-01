//! World read view (`MobWorld`), player snapshots (`PlayerView`), teams, and entity RNG helpers.
use super::{
    HurtWho, Mob, MobData, MobEvent, Seen, TargetInfo, Who, leash, living, mob_hooks, part_goals,
    player_selection, seen_grid, spawning, species_slots, vehicle_boxes, village_index, villager,
    visibility,
};
use crate::{blocks::BlockFacts, health::DamageLevel, world::World};
use horizon_core::{
    geometry::{Aabb, Vec3},
    random::{EntityRandom, LegacyRandom, RandomSource},
};
use horizon_world::block_collision::BlockCollisionRegistry;
use std::{collections::HashMap, sync::Arc};

/// The player as mobs see it.
#[derive(Clone, Debug)]
pub struct PlayerView {
    pub position: Vec3,
    pub bounds: Aabb,
    pub eye: [f64; 3],
    pub alive: bool,
    /// `LivingEntity.getHealth`, which `Witch.performRangedAttack` picks Poison or Harming by.
    pub health: f32,
    /// The `invulnerable` ability, the `Invulnerable` flag or its window,
    /// which `asValidTarget` refuses a target by (arismoko/horizon#1175, arismoko/horizon#916): a
    /// valid-target rule a goal tick's view asks.
    pub invulnerable: bool,
    /// `Entity.isInvulnerable()`: the permanent flag or the temporary
    /// window (`invulnerableTime > 0`), without the ability above. Vanilla
    /// `Warden.canTargetEntity` asks this one; the `canBeSeenAsEnemy`
    /// consumers ask the ability-inclusive `invulnerable`.
    pub entity_invulnerable: bool,
    pub creative: bool,
    pub sneaking: bool,
    /// `Entity.isSwimming`.
    pub swimming: bool,
    pub look: [f64; 3],
    pub main_hand: Option<Arc<str>>,
    pub off_hand: Option<Arc<str>>,
    pub head: Option<Arc<str>>,
    /// `getItemBySlot` for chest, legs and feet.
    pub chest: Option<Arc<str>>,
    pub legs: Option<Arc<str>>,
    pub feet: Option<Arc<str>>,
    pub armor_cover: f32,
    /// The `mob_visibility` components of what the player wears and holds
    /// (`visibility::worn`).
    pub mob_visibility: visibility::Worn,
    /// The Invisibility effect (`isInvisible`).
    pub invisible: bool,
    pub spectator: bool,
    /// Vanished via `player_hide` / `player_hide_node`: mobs do not target or aggro on this player.
    pub hidden: bool,
    /// `Player.onClimbable`: a climbable block at its feet (`LivingEntity.isPushable` vetoes it).
    pub on_climbable: bool,
    /// `PiglinAi.isWearingSafeArmor`: some golden armour.
    pub gold_armor: bool,
    /// `getLastHurtByMob` (within 100 ticks) and when: a player who hurt
    /// this player is named by UUID (`HurtWho::Player`), not the generic
    /// `Who::Player` marker, so a pet can tell them from a bystander.
    pub hurt_by: Option<(HurtWho, i64)>,
    /// `getLastHurtMob` and when, player victims named likewise.
    pub last_hurt: Option<(HurtWho, i64)>,
    /// This player's scoreboard team as (name, `allowFriendlyFire`), for
    /// `Player.canHarmPlayer` between two players; None on no team.
    pub team: Option<(Arc<str>, bool)>,
    pub velocity: Vec3,
    pub yaw: f32,
    /// `Player.isSprinting` and `isPassenger` (what scares an armadillo).
    pub sprinting: bool,
    pub riding: bool,
    /// The Hero of the Village effect.
    pub hero: bool,
    /// `getAttributeValue(KNOCKBACK_RESISTANCE)`: the host player's own
    /// value (a guest view keeps the host's until guests report theirs).
    pub knockback_resistance: f64,
    /// The active effects, without namespace (`slowness`, `poison`...).
    pub effects: Vec<&'static str>,
    /// The player's UUID (villagers' gossip is keyed by it).
    pub uuid: [i32; 4],
    /// The mobs on the player's team (`isAlliedTo`): combat targeting leaves the player alone.
    pub allies: std::sync::Arc<std::collections::HashSet<u32>>,
    /// A LAN guest: its own client moves it, and touching mobs push it there
    /// (`EntitySelector.pushableBy` on the client).
    pub remote: bool,
    /// `isSleeping` and `getSleepTimer` (100 once slept through, then the
    /// ticks fading out after waking up).
    pub sleeping: bool,
    pub sleep_timer: u32,
    /// `isPassenger`.
    pub passenger: bool,
    /// The vehicle entity id, including mounts without a `Vehicle` follow view.
    pub riding_vehicle: Option<u32>,
    /// How far above its feet the player's seat is while it rides (`PlayerMotion::vehicle_attachment`).
    pub vehicle_attachment: f64,
    /// The boat or nautilus the player rides and steers (`getControllingPassenger`).
    pub vehicle: Option<Vehicle>,
}
/// What a player rides, for the mobs that follow it (`FollowPlayerRiddenEntityGoal`).
#[derive(Clone, Debug)]
pub struct Vehicle {
    pub nautilus: bool,
    pub bounds: Aabb,
    /// `Entity.getKnownSpeed`: what it moved in its last tick.
    pub velocity: Vec3,
}
impl PlayerView {
    /// `LivingEntity.getVisibilityPercent(level, looking)` before the visibility
    /// event and the clamp: sneaking, invisibility by armour cover, and the
    /// `mob_visibility` of what the player wears, for the `looking` type.
    pub fn visibility_percent(&self, looking: &str) -> f64 {
        let mut visibility = 1.0;
        if self.sneaking {
            visibility *= 0.8;
        }
        if self.invisible {
            visibility *= 0.7 * f64::from(self.armor_cover).max(0.1);
        }
        visibility * visibility::worn_visibility(&self.mob_visibility, looking)
    }
    /// `LivingEntity.hasEffect`, by id without namespace.
    pub fn has_effect(&self, effect: &str) -> bool {
        self.effects.contains(&effect)
    }
}
/// `Animal.finalizeSpawnChildFromBreeding`: draw only when mob drops are enabled.
pub fn breeding_experience(parent: &mut Mob, mob_drops: bool) -> Option<u32> {
    mob_drops.then(|| 1 + parent.random.next_int_bound(7).unwrap_or(0) as u32)
}

/// Read-only access to the live mobs outside the actor's current tick loan.
pub trait LiveMobs {
    fn find(&self, id: u32) -> Option<&Mob>;
    /// Visit each mob in the disjoint loan, without allocating a snapshot.
    fn for_each(&self, visitor: &mut dyn FnMut(&Mob));
}
#[derive(Clone)]
pub struct MobWorld<'a> {
    pub mob_maps: &'a crate::neoforge_mob_maps::NeoForgeMobMaps,
    pub professions: &'a villager::ResolvedProfessions,
    /// What the motion value hooks are given: the loop context of the side that
    /// ticks these mobs.
    pub loop_context: &'a horizon_world::native_load_context::LoopContext,
    pub world: &'a World,
    pub registry: &'a horizon_world::registry::BlockRegistry,
    pub facts: &'a BlockFacts,
    /// Fluid states and flow facts, for the currents that push mobs.
    pub fluid_tables: &'a crate::motion::FluidResources,
    /// The owning side's attribute definitions for species-specific writes.
    pub attributes: &'a Arc<horizon_world::attributes::entity::Catalog>,
    pub movement: &'a horizon_world::movement_properties::BoundMovementProperties,
    /// `LivingEntity.onClimbable` tags plus open trapdoors and ladders, O(1) by `BlockStateId`.
    pub climbing: &'a horizon_world::climbing::ClimbingRegistry,
    pub collision: &'a BlockCollisionRegistry,
    pub suffocation: &'a horizon_world::suffocation::SuffocationRegistry,
    pub data: &'a MobData,
    pub player: Option<PlayerView>,
    /// Switchable per-tick player views, present only when target listeners
    /// can redirect a mob to a different real player.
    pub player_selection: Option<&'a player_selection::PlayerSelection>,
    /// The uuid and entity id of the player whose view `player` is (arismoko/horizon#1077):
    /// captured once where the tick lends its player — the game's own, or the
    /// guest a server's mob sees — so a goal resolves that player without a
    /// scan, and a fake player's view resolves as none. None when `player` is
    /// None.
    pub player_identity: Option<([i32; 4], u32)>,
    /// `getKnownMovement` of a mob's controlling player passenger, if any.
    pub controlling_player_movement: Option<Vec3>,
    /// `getNearestPlayer(mob, -1)`: where the nearest non-spectator of every
    /// player in the level stands, alive or not (the despawn distance).
    pub nearest_player: Option<Vec3>,
    /// A connectionless player's distance for `Mob.checkDespawn` only. AI
    /// activation and targeting continue to use real players.
    pub fake_despawn_distance_sqr: Option<f64>,
    pub others: &'a [Seen],
    /// Retained passenger objects for topology only, never targets or colliders.
    pub passenger_objects: &'a [Seen],
    /// Disjoint live mob state, available only while an actor is ticked.
    pub live_mobs: Option<&'a dyn LiveMobs>,
    /// The separately simulated living dragons, visible to revenge and melee goals.
    pub dragons: Vec<(u32, TargetInfo)>,
    /// The level's armor stands a living-entity search can pick
    /// (`ArmorStand.canBeSeenByAnyone`: neither invisible nor a marker), by
    /// id, for the goals that choose any `LivingEntity` (a goat's ram). Empty
    /// where the caller keeps none.
    pub armor_stands: &'a [(u32, TargetInfo)],
    /// The boats and rafts a lead can hang on (`Holder::Boat`): id and state.
    pub leash_boats: &'a [(u32, leash::HolderState)],
    /// `others` by position, when the caller keeps one (the mob ticks).
    pub others_grid: Option<&'a seen_grid::SeenGrid>,
    /// Where each id stands in `others`, when the caller keeps one.
    pub others_index: Option<&'a crate::fast_hash::FxHashMap<u32, u32>>,
    /// The slots of `others` holding a villager, in order, when the caller
    /// keeps them (the mob ticks: a slot keeps its mob, and its species, all
    /// tick). Each zombie looking for a village read every slot.
    pub others_villagers: Option<&'a [u32]>,
    /// The villagers' village sections of `others`, when the caller keeps them up to date.
    pub village: Option<&'a village_index::VillageIndex>,
    /// The slots of `others` by species, when the caller keeps them (the mob loops).
    pub species_slots: Option<&'a species_slots::SpeciesSlots>,
    /// The slots of `others` that may stop a moving mob
    /// ([`Seen::may_block_mobs`]), when the caller keeps them; None: any.
    pub others_solid: Option<&'a [u32]>,
    /// Extra non-mob solid entities (`Entity.canBeCollidedWith`), such as
    /// collidable mod-declared general entities, as `(id, mount, bounds)`.
    pub solid_entities: &'a [(u32, Option<u32>, Aabb)],
    /// The boats and minecarts that count for `maxEntityCramming`. None where the caller keeps
    /// none.
    pub vehicles: Option<&'a vehicle_boxes::VehicleBoxes>,
    pub daylight: bool,
    /// The `gameplay/monsters_burn` attribute: the overworld day timeline's
    /// step track, false in every other dimension.
    pub monsters_burn: bool,
    pub game_time: i64,
    pub day_time: i64,
    pub raining: bool,
    pub thundering: bool,
    pub level: horizon_core::LevelKey,
    pub block_tags: &'a HashMap<String, std::collections::HashSet<String>>,
    /// The entity type tags with the world's packs' over the game's own
    /// (`TagLoader.loadTagsForExistingRegistries`); None: the game's own
    /// ([`MobData::entity_tags`]). See [`MobWorld::entity_type_is`].
    pub entity_tags: Option<&'a HashMap<String, std::collections::HashSet<String>>>,
    /// Each block's `fallOn` rule (the player's landing registry).
    pub landing: &'a horizon_world::block_landing::BlockLandingRegistry,
    pub biomes: &'a crate::biome::Biomes,
    /// The owning side's block behaviours, for a mob-side sound query's rain and fluid reads
    /// (`SoundLevel::from_mob_world`); None where the host keeps none.
    pub behaviours: Option<&'a horizon_world::level::Behaviours>,
    /// Resolve block state strings in a mob's read-only sound level.
    pub block_registries: Option<&'a crate::command::args::Registries>,
    /// The world's enabled feature flags, for a mob-side sound query; None: the vanilla default.
    pub enabled_features: Option<&'a std::sync::Arc<[String]>>,
    /// The owning level as the mod API names it, for a mob-side sound query's block-entity
    /// reads; None where the host names none.
    pub api_level: Option<mod_api::LevelRef>,
    /// The `mob_griefing` game rule.
    pub mob_griefing: bool,
    /// The `universal_anger` game rule (`NeutralMob.isAngryAtAllPlayers`).
    pub universal_anger: bool,
    /// The `mob_drops` game rule (`shouldDropLoot`).
    pub mob_drops: bool,
    /// The `pvp` game rule (`ServerPlayer.canHarmPlayer`): whether a player
    /// may hurt another player at all, before their teams are asked.
    pub pvp: bool,
    /// The `max_entity_cramming` game rule.
    pub max_entity_cramming: i32,
    /// `getCurrentDifficultyAt` at the mob being ticked (near the player
    /// outside the mob tick).
    pub difficulty: spawning::LocalDifficulty,
    /// The level's dimension type.
    pub dimension_type: &'a horizon_world::dimension_type::DimensionFacts,
    /// The world seed (slime chunks).
    pub world_seed: i64,
    /// `Level.getSeaLevel` (63 in the overworld, -63 in a flat world).
    pub sea_level: i32,
    /// The scoreboard teams of the player and the mobs (collision rules),
    /// shared: the mob ticks build them once a tick, not once a mob.
    pub teams: std::sync::Arc<Teams<'a>>,
    /// Item data (max stack sizes), when the host has it.
    pub items: Option<&'a crate::items::Items>,
    /// `ChestBlockEntity.getOpenCount`: the players with each chest open.
    pub lid_openers: &'a HashMap<(i32, i32, i32), i32>,
    /// What a content mod's effects do, on a server (None on a client).
    pub mod_effects: Option<&'a dyn ModEffectTicks>,
    /// The mod hooks the AI asks mid-tick, on a server where a mod listens
    /// (None otherwise: the AI asks nothing).
    pub mob_hooks: Option<&'a dyn MobHooks>,
    /// The goal view's facts (arismoko/horizon#1077), on the native-authoritative side where
    /// a mod attached an entity part or listens to a hook asked through this view (None
    /// otherwise: no mod goal runs).
    pub goal_host: Option<&'a dyn part_goals::GoalHost>,
    /// Whether a listener can cancel animal taming.
    pub asks_animal_tame: bool,
    /// Whether a listener can cancel a mob's block destruction.
    pub asks_living_destroy_block: bool,
    /// Whether a server listener can cancel baby spawning.
    pub asks_baby_spawn: bool,
    /// Whether any mod block part subscribes to `IBlockExtension.isLadder`.
    pub asks_is_ladder: bool,
    /// `Level.getEntity(uuid)`, for the UUIDs a mob kept of entities that were
    /// not in the level (a warden's anger, `AngerManagement.angerByUuid`).
    /// None: this world keeps no entity UUIDs, so nothing is resolved.
    pub who_lookup: Option<&'a dyn WhoLookup>,
    /// Another thread's mobs, for a lookup by id that misses `others`: a group of the server's
    /// parallel mob loop (`game/mob_islands.rs`) answers as the serial loop would.
    pub foreign: Option<&'a dyn ForeignSeen>,
    /// The level's world border, whose walls stop a mob's moves
    /// (`Entity.collectColliders`); None: nothing stops them there.
    pub border: Option<&'a horizon_core::geometry::border::BorderGeometry>,
    /// The dedicated server's compact tickets, whose loader blocks stand in for a player in a
    /// monster's spawn and despawn distance ([`MobWorld::loader_distance_sqr`]).
    pub compact_tickets: Option<
        &'a crate::fast_hash::FxHashMap<(i32, i32), crate::mod_chunk_tickets::CompactForced>,
    >,
    pub section_writer: Option<living::section_writes::Observer>,
}
/// `MobEffectInstance.tickServer` for a content mod's effect: its
/// `shouldApplyEffectTickThisTick` and `applyEffectTick`, which the game's
/// native mods answer. False removes the effect. `world` is the mob's tick
/// view, which a target the effect sets resolves in; None sets none.
pub trait ModEffectTicks {
    fn tick_mod_effect(
        &self,
        world: Option<&MobWorld<'_>>,
        level: &mut DamageLevel<'_>,
        effect: usize,
        mob: &mut Mob,
        tick_count: i32,
        amplifier: i32,
    ) -> bool;
    /// `MobEffectEvent.Expired`: `mob`'s `effect` (`amplifier` from 0)
    /// counted down to nothing. A mod that cancels refuses the expiry: the
    /// effect stays at no ticks and asks again next tick.
    fn effect_expired(&self, mob: u32, effect: usize, amplifier: i32, cancel: &mut bool);
}

pub use mob_hooks::MobHooks;
/// Outcome of a target-change event.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TargetChange {
    /// Apply the resulting target.
    Set(Option<Who>),
    /// Keep the previous target.
    Keep,
}
impl MobWorld<'_> {
    /// `LevelAccessor.getDifficulty`: the level's difficulty.
    pub fn level_difficulty(&self) -> u8 {
        self.difficulty.id
    }
    /// The squared distance from `pos` to the nearest loader block whose area covers it,
    /// measured as from a player standing on that block (its middle across, its bottom up):
    /// what a monster there despawns by. None where no loader reaches. A loader is never a
    /// player: nothing targets it.
    pub fn loader_distance_sqr(&self, pos: Vec3) -> Option<f64> {
        self.nearest_loader(pos, |_| true)
    }
    /// [`Self::loader_distance_sqr`] of the loaders that spawn monsters: what a spawn there is
    /// placed by.
    pub fn loader_spawn_distance_sqr(&self, pos: Vec3) -> Option<f64> {
        self.nearest_loader(pos, |loader| loader.monsters)
    }
    fn nearest_loader(
        &self,
        pos: Vec3,
        counts: impl Fn(crate::mod_chunk_tickets::CenterLoader) -> bool,
    ) -> Option<f64> {
        let tickets = self.compact_tickets?;
        let (x, z) = (pos.x.floor() as i32 >> 4, pos.z.floor() as i32 >> 4);
        (-1..=1i32)
            .flat_map(|dx| (-1..=1i32).map(move |dz| (dx, dz)))
            .filter_map(|(dx, dz)| {
                let loader = tickets.get(&(x + dx, z + dz))?.loader?;
                (counts(loader) && dx.abs().max(dz.abs()) <= loader.radius).then_some(loader.block)
            })
            .map(|[x, y, z]| {
                pos.distance_squared(Vec3::new(
                    f64::from(x) + 0.5,
                    f64::from(y),
                    f64::from(z) + 0.5,
                ))
            })
            .reduce(f64::min)
    }

    /// `EntityType.is(TagKey)`: whether the entity type `id` is in the entity
    /// type tag `tag`, as the world's packs bind it.
    pub fn entity_type_is(&self, tag: &str, id: &str) -> bool {
        match self.entity_tags {
            Some(tags) => tags.get(tag).is_some_and(|members| members.contains(id)),
            None => self.data.entity_has(tag, id),
        }
    }
    /// The entity type tags `EntityType.is` reads in this world: the data
    /// packs' when the world has some, the game's own otherwise.
    pub fn entity_type_tags(&self) -> &HashMap<String, std::collections::HashSet<String>> {
        self.entity_tags.unwrap_or(&self.data.entity_tags)
    }

    /// The currently selected player view. The ordinary tick uses `player`;
    /// target-change callbacks can switch a scoped selection during a tick.
    pub fn selected_player(&self) -> Option<&PlayerView> {
        match self.player_selection {
            Some(selection) => selection.selected().map(|player| &player.view),
            None => self.player.as_ref(),
        }
    }

    /// The player in this tick's level whose UUID is `uuid`, selected or
    /// not: among every player a tick selection carries, else the selected
    /// player when they are the one named. A nearer bystander never hides
    /// the named player from a lookup by identity.
    pub fn player_by_uuid(&self, uuid: [i32; 4]) -> Option<&PlayerView> {
        if let Some(selection) = self.player_selection
            && let Some(player) = selection.by_uuid(uuid)
        {
            return Some(&player.view);
        }
        self.selected_player().filter(|p| p.uuid == uuid)
    }

    /// UUID and entity ID of the currently selected player, if any.
    pub fn selected_player_identity(&self) -> Option<([i32; 4], u32)> {
        match self.player_selection {
            Some(selection) => selection
                .selected()
                .map(|player| (player.view.uuid, player.entity_id)),
            None => self.player_identity,
        }
    }

    /// `LivingEntity.setLastHurtMob` at the end of a mob's attack. Queue
    /// it with the same player selection as the hit, whose outcome only
    /// becomes available when the game applies the events in order.
    pub(super) fn set_last_hurt_mob(
        &self,
        attacker: u32,
        target: Who,
        require_damage: bool,
    ) -> MobEvent {
        self.route_player_event(MobEvent::RememberHurtTarget {
            attacker,
            target,
            require_damage,
        })
    }

    /// Capture a player-directed event's recipient after a listener switches
    /// the selected player. Before the first switch retain the plain event and
    /// the existing allocation-free routing path.
    pub fn route_player_event(&self, event: MobEvent) -> MobEvent {
        if event.targets_player()
            && let Some(selection) = self.player_selection
            && selection.has_switched()
            && let Some(player) = selection.selected()
        {
            return MobEvent::ForPlayer {
                conn: player.connection,
                event: Box::new(event),
            };
        }
        event
    }

    /// An action directed at the player already bound at tick start, such as
    /// retaliation against the attacker, must not follow a later target change.
    pub fn route_initial_player_event(&self, event: MobEvent) -> MobEvent {
        if event.targets_player()
            && let Some(selection) = self.player_selection
            && selection.has_switched()
            && let Some(player) = selection.initial()
        {
            return MobEvent::ForPlayer {
                conn: player.connection,
                event: Box::new(event),
            };
        }
        event
    }

    /// Keep a mount's rider as the recipient even when a target-change hook
    /// redirects the mount to a different player later in the same tick.
    /// Before any switch the existing allocation-free routing is unchanged.
    pub fn route_rider_event(&self, mount: u32, event: MobEvent) -> MobEvent {
        if event.targets_player()
            && let Some(selection) = self.player_selection
            && selection.has_switched()
            && let Some(rider) = selection.rider(mount).or_else(|| selection.initial())
        {
            return MobEvent::ForPlayer {
                conn: rider.connection,
                event: Box::new(event),
            };
        }
        event
    }

    /// Dispatch a proposed AI target change, validating a substituted target.
    pub fn change_target(
        &self,
        mob: &mut Mob,
        is_brain: bool,
        target: Option<Who>,
    ) -> TargetChange {
        let Some(hooks) = self.mob_hooks else {
            return TargetChange::Set(target);
        };
        match hooks.living_change_target(mob, self, is_brain, target) {
            TargetChange::Set(Some(who))
                if Some(who) != target && self.target_info(who).is_none() =>
            {
                TargetChange::Keep
            }
            change => change,
        }
    }
    /// Whether a mob may grief here at all: the rule, or a mod that may say
    /// yes against it.
    pub fn griefing_possible(&self) -> bool {
        self.mob_griefing || self.mob_hooks.is_some_and(|hooks| hooks.grief_hooked())
    }
    /// `EventHooks.canEntityGrief(level, mob)`: the `mob_griefing` rule, or
    /// what a mod answers for this mob (`native_entity_mob_griefing`); the
    /// places vanilla reads the rule with no entity still read `mob_griefing`.
    pub fn can_grief(&self, mob: u32) -> bool {
        match self.mob_hooks {
            Some(hooks) => hooks.can_grief(mob, self.mob_griefing),
            None => self.mob_griefing,
        }
    }
    /// `LivingEntity.getVisibilityPercent(level, looking)` of the player `p`:
    /// `visibility` holds vanilla's factors; NeoForge's `LivingVisibilityEvent`
    /// scales it last, before the clamp to 0..=10.
    pub fn player_visibility(&self, p: &PlayerView, looking: u32, visibility: f64) -> f64 {
        let visibility = match self.mob_hooks {
            Some(hooks) => hooks.living_visibility(p, looking, visibility),
            None => visibility,
        };
        visibility.clamp(0.0, 10.0)
    }
}
/// `Level.getEntity(UUID)` for a reference a mob stored: the entity that UUID
/// names while it is in the level, never some other entity as a stand-in. Only
/// the game layer keeps entity UUIDs, so it answers this (`Game::who_by_uuid`)
/// and the mob layer reaches it through `MobWorld`.
/// A mob outside this thread's part of the mob loop, as the serial loop would see it now.
pub trait ForeignSeen {
    fn seen(&self, id: u32) -> Option<&Seen>;
}
pub trait WhoLookup {
    fn who_by_uuid(&self, uuid: [i32; 4]) -> Option<Who>;
    /// Whether the living player `uuid` is in this level without a view in the
    /// mob tick: still loading in, or held by another region.
    fn player_in_level(&self, _uuid: [i32; 4]) -> bool {
        false
    }
}
/// `Entity.getTeam` of the player and of the mobs on a team. `mobs` holds the
/// guests too, by entity id (`MobWorld::team_of`).
#[derive(Clone, Debug, Default)]
pub struct Teams<'a> {
    pub player: Option<&'a crate::scoreboard::Team>,
    pub mobs: HashMap<u32, &'a crate::scoreboard::Team>,
}
impl<'a> Teams<'a> {
    pub fn of(&self, who: Who) -> Option<&'a crate::scoreboard::Team> {
        match who {
            Who::Player => self.player,
            Who::Mob(id) => self.mobs.get(&id).copied(),
        }
    }
}
/// `InfestedMobEffect.onMobHurt`'s draws from the bearer's random
/// (`mob.getRandom()`): a 10% chance of one or two silverfish, each thrown
/// along `look` (`spawnSilverfish`). Their velocities; none when the chance
/// fails.
pub fn infested_silverfish(random: &mut impl RandomSource, look: [f64; 3]) -> Vec<Vec3> {
    if random.next_float() > 0.1 {
        return Vec::new();
    }
    let count = 1 + random.next_int_bound(2).unwrap_or(0);
    (0..count)
        .map(|_| {
            // Mth.randomBetween(-PI / 2, PI / 2), then in floats (JOML
            // Vector3f): the look direction `.mul(0.3f).mul(1, 1.5f, 1)`,
            // `.rotateY(angle)`.
            let half = std::f32::consts::FRAC_PI_2;
            let angle = random.next_float() * (2.0 * half) - half;
            let sin = horizon_assets::math::joml_sin(angle);
            let cos = horizon_assets::math::cos_from_sin(sin, angle);
            let x = look[0] as f32 * 0.3;
            let y = look[1] as f32 * 0.3 * 1.5;
            let z = look[2] as f32 * 0.3;
            Vec3::new(
                f64::from(x * cos + z * sin),
                f64::from(y),
                f64::from(-x * sin + z * cos),
            )
        })
        .collect()
}
/// `Entity.random` of a client's copy of entity `id` first seen at `position`: vanilla's is its
/// own (`RandomSource.create()`), drawn on by nothing else; this one is seeded from the two.
pub fn entity_random(id: u32, position: Vec3) -> EntityRandom {
    let mut random = LegacyRandom::new(
        i64::from(id).wrapping_mul(0x5DEE_CE66D)
            ^ (position.x.to_bits() as i64)
            ^ (position.z.to_bits() as i64).rotate_left(17),
    );
    let _ = random.next_int();
    EntityRandom::own(random)
}
/// The own random (`Entity.random`) of a living entity the server makes, as
/// `LivingEntity.<init>` leaves it: its first two draws made the UUID
/// (`Mth.createInsecureUUID`), returned here, then the kind's constructor draws its synced data and yaw in `constructor_draws`.
pub fn living_random() -> (EntityRandom, [i32; 4]) {
    let mut random = crate::random_source::entity();
    let uuid = crate::save::insecure_uuid(&mut random);
    (EntityRandom::own(random), uuid)
}
