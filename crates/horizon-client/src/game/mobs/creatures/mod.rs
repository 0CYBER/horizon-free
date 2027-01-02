//! Mobs in the game loop: ticking with entity snapshots, natural and
//! chunk-generation spawning (`NaturalSpawner`), mob events (attacks,
//! breeding, conversions, drops), projectiles, player interactions
//! (feeding, shearing, milking, spawn eggs, throwing) and rendering.
#[path = "../../creatures/biome_facts.rs"]
pub(super) mod biome_facts;
#[cfg(test)]
mod borrowed_panic_tests;
mod borrowed_tick;
mod breeding;
mod combat_adaptations;
mod conversion_identity;
mod death_tail;
pub(in crate::game) mod distant_mobs;
mod event_dispatch;
mod hoglin_target;
mod interaction;
mod invisible_pass;
mod mob_bodies;
#[path = "../../creatures/mob_conversion.rs"]
mod mob_conversion;
#[cfg(test)]
mod mob_dispatch_panic_tests;
mod player_cramming;
mod player_loot_entity;
mod projectile_impact;
mod projectile_targets;
mod projectile_world;
pub(super) use projectile_world::ProjWorld;
#[cfg(test)]
#[path = "elder_curse_tests.rs"]
mod elder_curse_tests;
mod pufferfish_player;
mod residency;
#[cfg(test)]
mod retained_limits_tests;
pub(in crate::game) mod section_steps;
#[cfg(test)]
#[path = "../../creatures/spawn_egg_mob_tests.rs"]
mod spawn_egg_mob_tests;
#[cfg(test)]
#[path = "../../creatures/spawn_egg_tests.rs"]
mod spawn_egg_tests;
#[cfg(test)]
#[path = "../../creatures/spawn_eggs_tests.rs"]
mod spawn_eggs_tests;
#[cfg(test)]
#[path = "../../creatures/spectator_view_tests.rs"]
mod spectator_view_tests;
mod template_tick;
mod world_view;
use super::api_values::TryIntoApi;
use super::level_sounds::LevelSound;
use super::{
    Dim, Game, InteractTarget, entity_culling::EntityCullDecision, native_mob_draw::PlayerRender,
    native_projectiles::Impact, view_vector,
};
use horizon_assets::item_model::DisplayContext;
use horizon_client::actions::Action;
use horizon_client::{
    Result,
    arrows::EntityHit,
    collisions::{PowderSnowSubject, SceneCollisions},
    crafting::Recipes,
    graphics::EntityCullingMode,
    health::{Attack, HealthEvent, HurtSource, Hurting, Knock},
    items::{ItemStack, Items},
    mesher::Vertex,
    mobs::{
        Damage, DamageKind, HurtWho, Mob, MobEvent, MobWorld, PlayerView, Seen, SpawnSetup,
        Species, Who,
        ai::{eating_sound, eating_sound_is_bound, feed_animal_with_love_decision, takes_food},
        entity_sounds::full_id,
        finalize::Group,
        sheep_dye::Answer,
        spawning::{self, BiomeFacts},
    },
    particles::{ParticleOptions, ParticleType},
    projectiles::{Hit, Projectile, ProjectileKind, ProjectileWorld, border_stop},
};
use horizon_client_render::render_geometry::EntitySpan;
use horizon_core::{
    geometry::{Aabb, Direction, Vec3, traverse_blocks, trig::Mth},
    position::BlockPos,
    random::RandomSource,
};
use mod_api::{EquipmentSlot, LootDrops, SoundSource};
use std::sync::Arc;
pub(super) type SpawnReason = horizon_client::mobs::spawn_rules::Reason;
/// Whether vanilla calls `finalizeSpawn` for a mob a spawn site makes, and with
/// which reason. The reason is vanilla's `EntitySpawnReason` at that site.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum SpawnSite {
    /// Vanilla calls `finalizeSpawn` with this reason: `finalize_spawn` is told.
    Finalizing(SpawnReason),
    /// Vanilla creates the mob without `finalizeSpawn` (a breeding, a block's or
    /// an item's mob): the game finalizes it as before, and no mod is told.
    Plain,
    Raw,
}
/// What a spawn site does with a mob after `finalize_spawn` was heard.
#[derive(Debug, PartialEq)]
pub(super) enum Finalized {
    /// Finalized as vanilla does; the site goes on to the class's follow-ups.
    Done,
    /// A mod skipped finalization: the mob spawns uninitialised.
    Skipped,
    /// A mod stopped the spawn: the mob is not added.
    Cancelled,
}
mod death_source;
mod death_weapon;
mod destroy_rules;
pub(in crate::game) use death_source::death_hurt_source;
/// A dying entity whose items drop (`LivingDropsEvent`).
pub(super) struct DyingDrops<'a> {
    pub(super) entity: u32,
    pub(super) kind: &'a str,
    /// The UUID of a dying player.
    pub(super) player: Option<u128>,
    /// The killing blow; none when no mod listens.
    pub(super) source: Option<HurtSource<'a>>,
    /// Whether a player hurt it within 100 ticks.
    pub(super) recently_hit: bool,
    pub(super) mint: Option<MobMint>,
}
pub(super) struct MobMint {
    actor: horizon_core::provenance::Actor,
    transfers: std::cell::RefCell<Vec<ItemStack>>,
}
impl MobMint {
    pub(super) fn new(actor: horizon_core::provenance::Actor) -> Self {
        Self {
            actor,
            transfers: Default::default(),
        }
    }
    /// `stacks` were the dying entity's own. One with an ID is known as that by it.
    pub(super) fn moves(&self, stacks: &[ItemStack]) {
        let untracked = stacks.iter().filter(|stack| !stack.stack_id.is_tracked());
        self.transfers.borrow_mut().extend(untracked.cloned());
    }
    fn report(&self, game: &Game<'_>, stack: &mut ItemStack, pos: [f64; 3]) {
        let mut remaining = stack.count;
        for old in self.transfers.borrow_mut().iter_mut() {
            if remaining == 0 {
                break;
            }
            if old.same_item_same_components(stack) {
                let moved = remaining.min(old.count);
                old.count -= moved;
                remaining -= moved;
            }
        }
        let pos = pos.map(|coordinate| coordinate.floor() as i32);
        let source = horizon_core::provenance::MintSource::MobDrop;
        if remaining == stack.count {
            game.provenance_minted([stack], source, self.actor, pos);
        } else if remaining != 0 {
            game.provenance_minted_count_by(stack, remaining, source, self.actor, pos);
        }
    }
}
/// A sound a native mod queued, sent when the host is free.
pub(super) struct NativeSound {
    pub dimension: &'static str,
    pub sound: String,
    pub at: [f64; 3],
    pub source: i32,
    pub volume: f32,
    pub pitch: f32,
    pub seed: i64,
    /// The connection of a player who doesn't hear it, as
    /// `Level.playSound(except, ...)`.
    pub except: Option<u32>,
    /// The entity the sound follows (`ClientboundSoundEntityPacket`), sent
    /// from `at`, where it was when the mod queued the sound.
    pub entity: Option<i32>,
}
#[derive(Default)]
struct NormalActionFrame {
    events: std::collections::VecDeque<MobEvent>,
    broke: Vec<u32>,
    actor: Option<u32>,
}
#[derive(Default)]
struct NormalMobActions {
    root: NormalActionFrame,
    nested: Vec<NormalActionFrame>,
}
impl NormalMobActions {
    fn new(events: Vec<MobEvent>) -> Self {
        Self {
            root: NormalActionFrame {
                events: events.into(),
                broke: Vec::new(),
                actor: None,
            },
            nested: Vec::new(),
        }
    }
}
struct MobOutputBatch {
    normal: NormalMobActions,
    guests: Vec<(u32, u32, MobEvent)>,
}
// Backpressure applies to producer passes retained behind either producer or
// consumer failure, never to healthy mob counts. Empty delivery resets the quota.
// Sixteen retained passes permit 0.8 seconds of production at the vanilla tick rate.
const MAX_PENDING_MOB_PASSES: usize = 16;
#[derive(Default)]
struct PendingMobBatch {
    batches: std::collections::VecDeque<MobOutputBatch>,
    pushes: horizon_client::mobs::PendingPushes,
    retained_passes: usize,
    refusal_logged: bool,
}
/// Remove the current action before dispatch; retain only the unentered tail on unwind.
pub(super) struct RemainingActions<'a, T> {
    remaining: std::vec::IntoIter<T>,
    target: &'a mut Vec<T>,
}
impl<'a, T> RemainingActions<'a, T> {
    pub(super) fn new(target: &'a mut Vec<T>) -> Self {
        Self {
            remaining: std::mem::take(target).into_iter(),
            target,
        }
    }
}
impl<T> Iterator for RemainingActions<'_, T> {
    type Item = T;
    fn next(&mut self) -> Option<T> {
        self.remaining.next()
    }
}
impl<T> Drop for RemainingActions<'_, T> {
    fn drop(&mut self) {
        let remaining = std::mem::replace(&mut self.remaining, Vec::new().into_iter());
        *self.target = remaining.collect();
    }
}
/// Which mobs a creature tick pass visits.
#[derive(Clone, Copy)]
pub(in crate::game) enum MobTickFilter<'a> {
    /// Every mob in the level (ordinary `tick_creature_entities` pass).
    All,
    /// Only the listed mob ids (pre-vehicle non-passenger turn for earlier mobs).
    Only(&'a horizon_client::fast_hash::FxHashSet<u32>),
    /// Every mob except the listed mob ids (main pass skipping already-ticked
    /// mobs that did not board a later vehicle).
    Skip(&'a horizon_client::fast_hash::FxHashSet<u32>),
}
impl MobTickFilter<'_> {
    #[inline]
    pub(in crate::game) fn includes(self, id: u32) -> bool {
        match self {
            Self::All => true,
            Self::Only(ids) => ids.contains(&id),
            Self::Skip(ids) => !ids.contains(&id),
        }
    }
}
/// Vehicle kind asking to pre-tick earlier unmounted pickup candidates before
/// moving (`ServerLevel.tickNonPassenger`).
#[derive(Clone, Copy)]
pub(in crate::game) enum PickupVehicle {
    /// With its `Entity.getBbWidth`, which a mod may have changed.
    Boat {
        width: f32,
    },
    Cart,
}
/// Mob-system state owned by the game.
#[derive(Default)]
pub(super) struct Creatures {
    pub projectiles: horizon_client::join_seq::JoinList<Projectile, false>,
    /// The entities a family tells the mods ticked, kept between ticks
    /// (game/modding/native_ticks.rs).
    pub tick_buffer: Vec<(u32, super::native_ticks::TickKind)>,
    /// Wind bursts from a guest's turn, waiting for it to end (game/interface/wind.rs).
    pub wind_bursts: Vec<super::wind::Burst>,
    /// The wind charge whose burst is being handled, by entity id: which
    /// entities have already ticked in vanilla's spawn-ordered tick list
    /// (game/interface/wind.rs).
    pub wind_source: Option<horizon_client::join_seq::JoinSeq>,
    /// Wind bursts held for the entities whose own tick has still to run
    /// (game/interface/wind.rs `apply_late_wind_pushes`).
    pub late_wind_pushes: Vec<super::wind::LateWindBurst>,
    /// The blocks the tick's bursts changed while those were held.
    pub late_wind_changes: super::wind::LateWindChanges,
    /// The players a fishing hook can catch, taken as the hooks tick, and
    /// the pulls on them waiting for the hub (game/items/fishing.rs).
    pub hook_targets: Vec<super::fishing::HookTarget>,
    pub hook_pulls: Vec<(u32, horizon_core::geometry::Vec3)>,
    /// Mace smash knockback on the other players from a guest's turn, waiting
    /// for it to end (game/items/mace.rs).
    pub smash_pushes: Vec<super::mace::SmashPush>,
    /// Sweep attacks from a guest's turn, waiting for it to end
    /// (game/network/lan_pvp.rs).
    pub sweeps: Vec<super::lan_pvp::Sweep>,
    /// Explosion packets from a guest's turn, waiting for it to end
    /// (game/network/lan_particles.rs).
    pub lan_explosions: Vec<super::lan_particles::LanExplosion>,
    /// Filtered vehicle passes keep their rows for the next one. The main pass
    /// starts fresh and leaves only the allocation for the next tick.
    seen_buf: Vec<Seen>,
    vehicle_views: horizon_client::mobs::VehicleViews,
    /// Per-tick scratch retained between creature ticks.
    event_buf: Vec<MobEvent>,
    /// The pre-tick `on_climbable` answers, retained between creature ticks
    /// like `seen_buf`: sized by the mob count, so a fresh `Vec` would
    /// allocate and free it every tick.
    climb_buf: Vec<Option<bool>>,
    /// The dropped-item cells the item passes rebuild each tick, retained
    /// between ticks (through `MobParts::item_areas`): a fresh grid per pass
    /// re-grew its map and per-cell lists every tick.
    pub(super) item_areas: horizon_gameplay::item_areas::ItemAreas,
    pub(super) tick_keep: Vec<bool>,
    pub(super) tick_grid: horizon_client::mobs::seen_grid::SeenGrid,
    pub(super) tick_index: horizon_client::fast_hash::FxHashMap<u32, u32>,
    pub(super) tick_villager_slots: Vec<u32>,
    pub(super) tick_solid_slots: Vec<u32>,
    pub(super) tick_species_slots: horizon_client::mobs::species_slots::SpeciesSlots,
    pickable_projectile_targets: Vec<(Who, Aabb)>,
    pending: std::collections::HashMap<&'static str, PendingMobBatch>,
    /// The mobs whose own tick ran in the last `tick_creature_entities`:
    /// `ServerLevel.tick` ticks only the entities in entity-ticking range, so
    /// what the passes after the loop do for a mob's `aiStep`, goals or brain
    /// (pickups, item searches) is for these alone.
    pub ticked: horizon_client::fast_hash::FxHashSet<u32>,
    /// Mobs attempted during pre-vehicle non-passenger turns this server tick
    /// (`pre_tick_mobs_before_vehicle`). Skipped in `tick_creature_entities`
    /// unless they boarded a live vehicle afterwards.
    pub(in crate::game) pre_ticked_mobs: horizon_client::fast_hash::FxHashSet<u32>,
    /// Subset of `pre_ticked_mobs` whose tick actually ran, merged into
    /// `ticked` at the end of `tick_creature_entities`.
    pub(in crate::game) pre_ticked_ran: horizon_client::fast_hash::FxHashSet<u32>,
    /// Mobs from `pre_ticked_mobs` (and their mob passengers) that boarded a
    /// vehicle during its tick, mapped to the vehicle id they boarded.
    pub(in crate::game) boarded_after_pre_tick: horizon_client::fast_hash::FxHashMap<u32, u32>,
    /// Mobs that already decremented `boarding_cooldown` during a pre-vehicle
    /// tick and were skipped in the main pass, so `sync_riders` does not
    /// decrement them a second time.
    pub(in crate::game) boarding_cooldown_done: horizon_client::fast_hash::FxHashSet<u32>,
    /// Mobs spawned while delivering a pre-vehicle mob pass (e.g. breeding
    /// children). Excluded from the main mob pass of the same tick so they
    /// begin ticking on the next tick, matching vanilla.
    pub(in crate::game) spawned_during_pre_tick: horizon_client::fast_hash::FxHashSet<u32>,
    pub deferred_hits: bool,
    /// The wandering trader spawner's clock.
    pub trader: super::wandering_trader::Spawner,
    /// When each player last put a parrot on a shoulder (`timeEntitySatOnShoulder`).
    pub shoulder_time: std::collections::HashMap<[i32; 4], i64>,
    /// The cat spawner's countdown (`CatSpawner.nextTick`).
    pub cat: super::cat_spawner::CatSpawner,
    /// Each level's custom spawners, built when its first tick asks (game/mobs/custom_spawners.rs).
    pub custom_spawners: std::collections::HashMap<super::Dim, mod_api::CustomSpawners>,
    /// Native sounds waiting for the server host to be available.
    pub lan_sounds: Vec<NativeSound>,
    /// Particles from a guest's turn, waiting for it to end.
    pub lan_particles: Vec<super::lan_particles::QueuedParticle>,
}
/// `Projectile.isPickable`: a projectile in `#minecraft:redirectable_projectile`
/// (a ghast's fireball and both wind charges) is pickable, so another
/// projectile's `ProjectileUtil.getEntityHitResult` can strike it
/// (`Projectile.onHit` then redirects it). `PICKABLE_PROJECTILE_IDS + j` is
/// `projectiles[j]` during `tick_projectiles`, below the dragon's reserved ids.
const PICKABLE_PROJECTILE_IDS: u32 = super::dragon::SPECIAL - 0x10000;
/// The index of the projectile a `pickable_projectile_hitboxes` id stands for.
pub(super) fn pickable_projectile_hit(id: u32) -> Option<usize> {
    (PICKABLE_PROJECTILE_IDS..super::dragon::SPECIAL)
        .contains(&id)
        .then(|| (id - PICKABLE_PROJECTILE_IDS) as usize)
}
pub(super) fn seen(m: &Mob, player: Option<[i32; 4]>, items: &Items) -> Seen {
    m.seen(player, items)
}
/// Whether a mob a packet named may take the click: `mob_hit` skips a mob in
/// its death animation, the one the player rides (it shares the player's root
/// vehicle) and the camera entity the pick starts from, so a packet that names
/// one of those does nothing rather than reaching the feed, shear, leash or
/// name paths the pick path refuses.
pub(super) fn named_mob_pickable(
    alive: bool,
    id: u32,
    riding: Option<u32>,
    camera: Option<u32>,
) -> bool {
    alive && Some(id) != riding && Some(id) != camera
}
/// What an entity drew on the GPU path: the skin frame's mark before its draws, and their
/// camera-relative bounds (`cull_skinned`).
pub(super) type Skinned = Option<((usize, usize, u32), Option<(glam::Vec3, glam::Vec3)>)>;
/// What a block's `onProjectileHit` reads of the projectile that struck it:
/// a thrown projectile ([`ProjectileHitter::of`]), a firework rocket or a fishing bobber
/// (`FishingHook.onHitBlock` calls `Projectile.onHitBlock` too).
#[derive(Clone, Copy, Debug)]
pub(super) struct ProjectileHitter {
    /// Its entity id.
    pub(super) id: u32,
    /// `Projectile.getOwner`.
    pub(super) owner: Option<Who>,
    /// On a server, the guest (by connection) who owns it.
    pub(super) guest: Option<u32>,
    /// An `AbstractArrow` (a target block resets after 20 ticks, not 8).
    pub(super) arrow: bool,
    /// Its entity type, for `target_hit`'s projectile predicate.
    pub(super) kind: &'static str,
    pub(super) position: Vec3,
}
impl ProjectileHitter {
    pub(super) fn of(p: &Projectile) -> Self {
        Self {
            id: p.id,
            owner: p.owner,
            guest: p.guest,
            arrow: p.arrow.is_some(),
            kind: p.entity_type(),
            position: p.position,
        }
    }
}
#[derive(Clone, Copy, PartialEq, Eq)]
enum OrbOrder {
    BeforeChild,
    AfterChild,
}
impl Creatures {
    /// Gives back the room the mob tick's buffers kept from more than `mobs` of them.
    pub(in crate::game) fn trim_scratch(&mut self, mobs: usize) {
        horizon_core::room::vec(&mut self.seen_buf, mobs);
        horizon_core::room::vec(&mut self.event_buf, mobs);
        horizon_core::room::vec(&mut self.climb_buf, mobs);
    }
}
impl Game<'_> {
    /// The game's own player's uuid and entity id — the identity behind
    /// [`Self::player_view`], so a tick that lends no guest's view names its
    /// player (arismoko/horizon#1077). None where the view stands for nobody: no player of
    /// the game's own, a fake one, or a guest's turn acting in its place.
    pub(super) fn player_identity(&self) -> Option<([i32; 4], u32)> {
        if self.lan_acting_fake || self.lan_acting_uuid.is_some() || self.player.is_none() {
            return None;
        }
        let uuid = self.level.player_uuid?;
        let id = u32::try_from(self.player.as_ref()?.entity_id).ok()?;
        Some((uuid, id))
    }
    /// A sulfur cube's attribute map (`LivingEntity.attributes`), from its
    /// type's defaults and the saved bases and permanent modifiers its load
    /// restored, before its first tick adopts the body's archetype
    /// modifiers. A map already there (commands, armor) is kept.
    fn init_sulfur_attribute_maps(&mut self) {
        for i in 0..self.mobs.len() {
            if self.mobs[i].species() == horizon_client::mobs::Species::SulfurCube {
                horizon_client::mobs::armor::ensure_map(&mut self.mobs[i], &self.motion.attributes);
            }
        }
    }
    pub(super) fn player_view(&self) -> Option<PlayerView> {
        if self.lan_acting_fake {
            return None;
        }
        let p = self.player.as_ref()?;
        let w = f64::from(p.dimensions.width) / 2.0;
        let bounds = Aabb::new(
            Vec3::new(p.position.x - w, p.position.y, p.position.z - w),
            Vec3::new(
                p.position.x + w,
                p.position.y + f64::from(p.dimensions.height),
                p.position.z + w,
            ),
        );
        let entity_invulnerable =
            p.health.permanently_invulnerable || p.health.invulnerable_time > 0;
        let own_id = u32::try_from(p.entity_id).ok();
        Some(PlayerView {
            position: p.position,
            bounds,
            eye: [
                p.position.x,
                p.position.y + f64::from(p.dimensions.eye_height),
                p.position.z,
            ],
            alive: !p.health.dead_or_dying(),
            health: p.health.health(),
            invulnerable: p.invulnerable || entity_invulnerable,
            entity_invulnerable,
            creative: self.creative || self.spectator(),
            on_climbable: p.on_climbable,
            sneaking: self.keys.held(Action::Sneak),
            swimming: p.swimming,
            look: view_vector(self.yaw, self.pitch),
            main_hand: self.held().map(|s| s.item.clone()),
            off_hand: self.offhand.as_ref().map(|s| s.item.clone()),
            head: self.armor[0].as_ref().map(|s| s.item.clone()),
            chest: self.armor[1].as_ref().map(|s| s.item.clone()),
            legs: self.armor[2].as_ref().map(|s| s.item.clone()),
            feet: self.armor[3].as_ref().map(|s| s.item.clone()),
            armor_cover: self.armor.iter().filter(|a| a.is_some()).count() as f32 / 4.0,
            mob_visibility: horizon_client::mobs::visibility::player_worn(
                self.items(),
                self.inventory.get(self.selected).and_then(Option::as_ref),
                self.offhand.as_ref(),
                &self.armor,
                &self.equipment,
            ),
            invisible: self.potions.effects.get("invisibility").is_some(),
            spectator: self.spectator(),
            hidden: self.lan.as_ref().is_some_and(|host| {
                self.lan_acting_uuid
                    .or_else(|| {
                        self.level
                            .player_uuid
                            .map(horizon_client::lan::playerdata::ints_uuid)
                    })
                    .is_some_and(|uuid| host.hub.hidden.contains_key(&uuid))
            }),
            gold_armor: self.wearing_gold(),
            hurt_by: self.player_hurt_by(),
            last_hurt: self
                .combat
                .last_hurt_mob
                .map(|(id, at)| (self.hurt_mob_who(id, own_id), i64::from(at))),
            team: self
                .player_team()
                .map(|t| (std::sync::Arc::from(t.name.as_str()), t.allow_friendly_fire)),
            velocity: p.velocity,
            yaw: self.yaw,
            sprinting: p.sprinting,
            riding: self.riding.is_some(),
            hero: self.potions.effects.get("hero_of_the_village").is_some(),
            knockback_resistance: p
                .attribute_value("minecraft:knockback_resistance")
                .unwrap_or(0.0),
            effects: self.potions.effects.list.iter().map(|e| e.id).collect(),
            uuid: self.acting_uuid(),
            allies: std::sync::Arc::new(self.player_allies()),
            remote: false,
            sleeping: self.sleeping.is_some(),
            sleep_timer: self.sleep_timer,
            passenger: self.riding.is_some(),
            riding_vehicle: self.riding,
            vehicle_attachment: p.vehicle_attachment(),
            vehicle: self.riding.and_then(|id| {
                if let Some(b) = self.boats.iter().find(|b| b.id == id) {
                    // A boat's box: 1.375 wide and 0.5625 high around its position.
                    let w = 0.6875;
                    return Some(horizon_client::mobs::Vehicle {
                        nautilus: false,
                        bounds: Aabb::new(
                            Vec3::new(b.position.x - w, b.position.y, b.position.z - w),
                            Vec3::new(b.position.x + w, b.position.y + 0.5625, b.position.z + w),
                        ),
                        velocity: b.velocity,
                    });
                }
                let m = self.mobs.iter().find(|m| m.id == id)?;
                matches!(m.species(), Species::Nautilus | Species::ZombieNautilus).then(|| {
                    horizon_client::mobs::Vehicle {
                        nautilus: true,
                        bounds: m.bounds(),
                        velocity: m.velocity,
                    }
                })
            }),
        })
    }
    /// An entity id as a `HurtWho`: a mob by id, or the player that id
    /// names (a guest in play, the acting player themself, or the host
    /// while a guest view has their body swapped out — `guest_view_host`),
    /// by UUID. Classifying the recorded id itself, never a second record
    /// raced against it: a hit writes the mob record and the player
    /// kill-credit at the same tick, and a wolf's hit credits its owner,
    /// but `getLastHurtByMob` names the wolf.
    pub(in crate::game) fn hurt_mob_who(&self, id: u32, own_id: Option<u32>) -> HurtWho {
        if self.mobs.iter().any(|m| m.id == id) {
            return HurtWho::Mob(id);
        }
        if let Some(uuid) = self.lan.as_ref().and_then(|host| {
            host.hub
                .guests
                .find_entity(id as i32, |_| true)
                .map(|g| g.uuid)
        }) {
            return HurtWho::Player(horizon_client::lan::playerdata::uuid_ints(uuid));
        }
        if own_id == Some(id) {
            return HurtWho::Player(self.acting_uuid());
        }
        if let Some((uuid, host_id)) = self.guest_view_host
            && host_id == id
        {
            return HurtWho::Player(uuid);
        }
        HurtWho::Mob(id)
    }
    /// `MushroomCow.shear`'s `sendParticles(EXPLOSION, x, getY(0.5), z, 1, 0, 0, 0, 0)`:
    /// one puff over a sheared mooshroom, half its `height` up, shown here and to
    /// the players within range.
    pub(super) fn mooshroom_shear_puff(&mut self, at: [f64; 3], height: f64) {
        let at = [at[0], at[1] + 0.5 * height, at[2]];
        let options = ParticleOptions::simple(ParticleType::Explosion);
        self.particles
            .send_particles(&options, at, [0.0; 3], 0.0, 1);
        self.lan_level_particles(&options, at, [0.0; 3], 0.0, 1, None);
    }
    /// `Entity.sendBubbleColumnParticles` at the top of the column block `pos`: two
    /// splashes and two bubbles over it, which the level random places, shown here
    /// and to the players within range.
    pub(super) fn bubble_column_particles(&mut self, pos: BlockPos) {
        for _ in 0..2 {
            let r = &mut self.world.random;
            let splash = [
                f64::from(pos.x) + r.next_double(),
                f64::from(pos.y + 1),
                f64::from(pos.z) + r.next_double(),
            ];
            let bubble = [
                f64::from(pos.x) + r.next_double(),
                f64::from(pos.y + 1),
                f64::from(pos.z) + r.next_double(),
            ];
            let splash_options = ParticleOptions::simple(ParticleType::Splash);
            self.particles
                .send_particles(&splash_options, splash, [0.0; 3], 1.0, 1);
            self.lan_level_particles(&splash_options, splash, [0.0; 3], 1.0, 1, None);
            let bubble_options = ParticleOptions::simple(ParticleType::Bubble);
            self.particles
                .send_particles(&bubble_options, bubble, [0.0, 0.01, 0.0], 0.2, 1);
            self.lan_level_particles(&bubble_options, bubble, [0.0, 0.01, 0.0], 0.2, 1, None);
        }
    }
    /// A mob's projectile enters the level.
    fn launch_mob_projectile(&mut self, mut p: Projectile) {
        self.next_entity += 1;
        p.id = self.next_entity;
        let at = [p.position.x, p.position.y, p.position.z];
        // LlamaSpit.recreateFromPacket: the spit's burst on the client.
        if p.kind == ProjectileKind::LlamaSpit {
            let v = p.velocity;
            self.particles.llama_spit_burst(at, [v.x, v.y, v.z]);
        }
        self.spawn_mob_projectile(p);
    }
    /// `Entity.igniteForSeconds`: `seconds * 20` ticks of fire, scaled by the
    /// target's burning-time attribute.
    fn ignite_entity(&mut self, target: Who, seconds: i32) -> Result<()> {
        match target {
            Who::Player => {
                if !self.creative
                    && let Some(p) = self.player.as_mut()
                {
                    p.ignite_for_ticks(seconds * 20)?;
                }
            }
            Who::Mob(id) => {
                if let Some(m) = self.mobs.iter_mut().find(|m| m.id == id) {
                    m.ignite_for_ticks(seconds * 20);
                }
            }
        }
        Ok(())
    }
    pub(super) fn handle_mob_events(&mut self, mut events: Vec<MobEvent>) -> Result<()> {
        self.handle_mob_events_reusable(&mut events)
    }
    pub(in crate::game) fn handle_mob_events_reusable(
        &mut self,
        events: &mut Vec<MobEvent>,
    ) -> Result<()> {
        let mut actions = NormalMobActions::new(std::mem::take(events));
        let result = self.handle_mob_events_pending(&mut actions);
        *events = actions.root.events.into();
        result
    }
    fn handle_mob_events_pending(&mut self, actions: &mut NormalMobActions) -> Result<()> {
        loop {
            let frame = actions.nested.last_mut().unwrap_or(&mut actions.root);
            let Some(e) = frame.events.pop_front() else {
                if actions.nested.pop().is_some() {
                    continue;
                }
                return Ok(());
            };
            // The block changes the event makes are its mob's (`block_changed_by`).
            let _cause = if horizon_world::level::change_cause::active() {
                super::block_change_cause::mob_event_mob(&e)
                    .and_then(|id| self.mob_change_cause(id))
                    .map(horizon_world::level::change_cause::enter)
            } else {
                None
            };
            if let Some(follow) = self.dispatch_mob_event(e, frame.actor, &mut frame.broke)? {
                actions.nested.push(follow);
            }
        }
    }
    /// `BrittleIceBlock.stepOn` for an entity that may crack the ice at `pos`.
    pub(in crate::game) fn brittle_ice_step(&mut self, pos: BlockPos) -> Result<()> {
        self.with_level(|b, level, ticks| b.brittle_ice_step(level, ticks, pos));
        self.process_level_events()
    }
    /// `TurtleEggBlock.decreaseEggs` after an entity's step or landing won its
    /// roll (`destroyEgg`): the break sound and the remaining eggs (a stack of
    /// one is destroyed after it).
    pub(super) fn crack_turtle_egg(&mut self, pos: [i32; 3]) -> Result<()> {
        let state = self.world.block(pos[0], pos[1], pos[2]);
        let eggs = self
            .pack
            .assets
            .registry
            .state(state)
            .filter(|s| s.name == "minecraft:turtle_egg")
            .and_then(|s| s.properties.get("eggs"))
            .and_then(|e| e.parse::<i32>().ok());
        if let Some(eggs) = eggs {
            let at = BlockPos::new(pos[0], pos[1], pos[2]);
            self.with_level(|b, level, ticks| {
                b.turtle_egg_destroyed_by_player(level, ticks, at, state);
                if eggs <= 1 {
                    b.destroy_block(level, ticks, at, false);
                }
            });
            self.process_level_events()?;
        }
        Ok(())
    }
    /// `TurtleEggBlock.randomTick` at the last hatch stage: one baby turtle
    /// per egg, a day from grown, with the egg as its home (the sound, the
    /// crumbs and the block's removal came from the level).
    pub(super) fn hatch_turtles(
        &mut self,
        pos: [i32; 3],
        state: horizon_world::registry::BlockStateId,
    ) {
        let eggs = self
            .pack
            .assets
            .registry
            .state(state)
            .and_then(|s| s.properties.get("eggs"))
            .and_then(|v| v.parse::<i32>().ok())
            .unwrap_or(1);
        for i in 0..eggs {
            let at = [
                f64::from(pos[0]) + 0.3 + f64::from(i) * 0.2,
                f64::from(pos[1]),
                f64::from(pos[2]) + 0.3,
            ];
            if let Some(id) = self.spawn_mob_raw("minecraft:turtle", at, true)
                && let Some(m) = self.mobs.iter_mut().find(|m| m.id == id)
            {
                m.extra.age = -24000;
                m.extra.home = Some(pos);
                m.yaw = 0.0;
                m.body_yaw = 0.0;
                m.head_yaw = 0.0;
            }
        }
    }
    /// `AgeableMob.mobInteract`: whether a click with `item` on `m` gets to
    /// the golden dandelion check (`canUseGoldenDandelion`, which a tadpole
    /// calls with `isBaby` true). A panda that is scared or on its back and an
    /// armadillo in its shell answer in their own `mobInteract` first.
    pub(super) fn age_lock_takes(&self, m: &Mob, item: &str) -> bool {
        let species = m.species();
        let baby = if species == Species::Tadpole {
            true
        } else if horizon_client::mobs::finalize::ageable(species) {
            m.is_baby()
                && !(species == Species::Panda
                    && (horizon_client::mobs::panda::scared(m)
                        || horizon_client::mobs::panda::is_on_back(m)))
                && !(species == Species::Armadillo && horizon_client::mobs::armadillo::scared(m))
        } else {
            false
        };
        let cannot = self.entity_type_is("minecraft:cannot_be_age_locked", &m.kind.id);
        horizon_client::mobs::ai::can_use_golden_dandelion(
            item,
            baby,
            m.extra.age_lock_particle_timer,
            cannot,
        )
    }
    /// `AgeableMob.setAgeLocked`: a golden dandelion on mob `index` flips its
    /// age lock (a tadpole's or an ageable mob's own `setAgeLockedData`) and is
    /// used up; a locked mob stays (`setPersistenceRequired`), and the lock's
    /// use or unuse sound plays at its block for everyone near.
    pub(super) fn set_age_locked(&mut self, index: usize) {
        let m = &mut self.mobs[index];
        if m.species() == Species::Tadpole {
            horizon_client::mobs::aquatic::set_age_locked_data(m);
        } else {
            horizon_client::mobs::ai::set_age_locked_data(m);
        }
        self.consume_held();
        let m = &mut self.mobs[index];
        let locked = m.extra.age_locked;
        if locked {
            m.persistent = true;
        }
        // Level.playSound(null, blockPosition, ..): the middle of the block.
        let at = [
            m.position.x.floor() + 0.5,
            m.position.y.floor() + 0.5,
            m.position.z.floor() + 0.5,
        ];
        let chunk = (
            m.position.x.floor() as i32 >> 4,
            m.position.z.floor() as i32 >> 4,
        );
        self.world.mark_dirty(chunk);
        let sound = if locked {
            "minecraft:item.golden_dandelion.use"
        } else {
            "minecraft:item.golden_dandelion.unuse"
        };
        self.audio.play(sound, Some(at), 1.0, 1.0);
    }
    /// The mob a normal interaction can reach: a packet's exact validated ID,
    /// or the crosshair's mob before its blocking shape.
    pub(in crate::game) fn mob_interaction_target(
        &self,
        target: Option<InteractTarget>,
    ) -> Option<usize> {
        let (index, distance, _) = (match target {
            // The id the packet named, under the filters the crosshair pick
            // applies (`mob_hit`): a mob in its death animation is not clicked
            // by either path, so naming one in a packet must not reach the
            // feed, shear, leash or name paths either. Nor does a mob discarded
            // earlier this tick (a fish in a bucket): it waits in the list for the
            // creature pass, but `Entity.discard` takes it out of the level at once.
            Some(t) => Self::named_entity(&self.mobs, t.id, |m| m.id)
                .filter(|&i| {
                    let m = &self.mobs[i];
                    !m.removed
                        && named_mob_pickable(m.alive(), m.id, self.riding, self.remote_camera_id())
                })
                .map(|i| (i, 0.0, [0.0; 3])),
            None => self.mob_hit(),
        })?;
        // Only a client's own pick is stopped by a block: the range check passed.
        if target.is_none()
            && let Some(hit) = self.pick_unfiltered()
            && let Some(eye) = self.eye_position()
        {
            let d = ((hit.point[0] - eye[0]).powi(2)
                + (hit.point[1] - eye[1]).powi(2)
                + (hit.point[2] - eye[2]).powi(2))
            .sqrt();
            if d < distance {
                return None;
            }
        }
        Some(index)
    }
    /// PlayerInteractTrigger for a click that mob `id` took, whatever it did: with the hand's
    /// stack as it was, empty or not, and the mob as the click left it. `handleInteract` still
    /// holds a mob that a reward function took to another level.
    pub(super) fn mob_took_click(&mut self, id: u32, used: Option<&ItemStack>) {
        let target = self.clicked_mob_entity(id);
        self.clicked_mob = None;
        if let Some(target) = target {
            self.trigger_taken_click(used, &target);
        }
    }
    /// Mob `id` as the click in progress holds it, also after a reward function took it to another
    /// level.
    pub(super) fn clicked_mob_entity(
        &self,
        id: u32,
    ) -> Option<horizon_client::advancements::EntityView> {
        if let Some((clicked, Some(left))) = &self.clicked_mob
            && *clicked == id
        {
            return Some(self.left_mob_entity(left));
        }
        let mob = self.mobs.iter().find(|m| m.id == id)?;
        Some(if mob.removed {
            self.removed_mob_entity(mob)
        } else {
            self.mob_entity(mob)
        })
    }
    /// The place of mob `id` in the level's list, unless a reward function took it to another level
    /// during the click: the mob that arrives there, or comes back, is a copy.
    pub(super) fn clicked_mob_index(&self, id: u32) -> Option<usize> {
        if matches!(self.clicked_mob, Some((clicked, Some(_))) if clicked == id) {
            return None;
        }
        self.mobs.iter().position(|m| m.id == id)
    }
    /// The place of pet `index` in the level's list once the mods let the acting player tame it. None
    /// if a mod refused, or took the pet to another level.
    pub(super) fn mods_allow_taming(&mut self, index: usize) -> Option<usize> {
        let id = self.mobs[index].id;
        let (tamer, tamer_entity_id) = (self.native_acting_id(), self.own_entity_id());
        if self.animal_tame_cancelled(index, tamer, tamer_entity_id) {
            return None;
        }
        self.clicked_mob_index(id)
    }
    /// `TamableAnimal.tame` by the acting player: `tame_animal` fires before the pet sits down or
    /// shows hearts, and its reward function may take the pet to another level. `index` is stale then.
    pub(super) fn tame_pet(&mut self, index: usize) {
        let owner = self.acting_player_uuid();
        let m = &mut self.mobs[index];
        m.extra.tame = true;
        m.extra.owner = Some(owner);
        let view = self.mob_entity(&self.mobs[index]);
        self.trigger_entity("minecraft:tame_animal", "entity", &view);
    }
    /// `setOrderedToSit(true)` on the pet `id` of the click in progress.
    fn sit_clicked_pet(&mut self, id: u32) {
        if let Some(index) = self.clicked_mob_index(id) {
            self.mobs[index].extra.sitting = true;
        } else if let Some((_, Some(left))) = &mut self.clicked_mob {
            left.sit();
        }
    }
    /// The end of `tryToTame` on pet `id`: entity event 7 or 6
    /// (`TamableAnimal.spawnTamingParticles`), the save, and the mods.
    pub(super) fn pet_tried(&mut self, id: u32, tamed: bool) {
        let Some(index) = self.clicked_mob_index(id) else {
            if tamed && let Some(pet) = self.clicked_mob_entity(id) {
                let owner = self.native_acting_id();
                let kind = crate::game::native_namespaced_id::namespaced(&pet.kind);
                self.native_entity_tame(id, &kind, Some(owner));
            }
            return;
        };
        self.mob_event_particles(id, if tamed { 7 } else { 6 });
        let at = self.mobs[index].position;
        self.world
            .mark_dirty((at.x.floor() as i32 >> 4, at.z.floor() as i32 >> 4));
        if tamed {
            self.pet_tamed(index);
        }
    }
    /// The end of `Bucketable.bucketMobPickup`: `bucket` holds the mob and takes the place of the
    /// empty one in the hand, `filled_bucket` fires, and the mob leaves its lead and the level.
    pub(super) fn bucket_mob(&mut self, index: usize, bucket: &str) {
        let id = self.mobs[index].id;
        let mut filled = ItemStack::new(bucket, 1);
        filled.extra = Some(std::sync::Arc::new(
            horizon_client::entity_nbt::bucket_components(&self.mobs[index]),
        ));
        if self.filled_result_in(self.held_slot(), filled.clone(), false) {
            // The trigger reads the stack that `Inventory.add` emptied.
            filled = ItemStack::new("minecraft:air", 0);
        }
        self.trigger_item("minecraft:filled_bucket", &filled);
        // Leashable.dropLeash, then discard: a reward function may have taken the mob away.
        self.break_leash(id, true, false);
        if let Some(mob) = self.mobs.iter_mut().find(|m| m.id == id) {
            mob.removed = true;
        }
        if let (Some(player), Some(name)) = (self.lan_acting_uuid, self.lan_acting_name.clone()) {
            let species = bucket.trim_end_matches("_bucket");
            self.native_player_bucket_entity(player, &name, id as i32, species);
        }
    }
    /// Right click on a mob (Mob.interact / mobInteract), on the mob under the
    /// crosshair or on the one a guest's interact packet named: returns true
    /// when consumed.
    pub(super) fn interact_mob(&mut self, target: Option<InteractTarget>) -> Result<bool> {
        let Some(index) = self.mob_interaction_target(target) else {
            return Ok(false);
        };
        self.interact_with_target_mob(index)
    }
    /// `SnowGolem.mobInteract` and `Bogged.mobInteract` with shears: the
    /// pumpkin or the mushrooms come off (the shearing loot table), the shear
    /// game event is posted and the tool takes one damage.
    fn interact_shear_mob(&mut self, index: usize, shears: bool) -> bool {
        let m = &self.mobs[index];
        if !shears || !m.alive() || m.extra.sheared {
            return false;
        }
        let (sound, table, height) = match m.species() {
            Species::SnowGolem => (
                "minecraft:entity.snow_golem.shear",
                "minecraft:shearing/snow_golem",
                m.eye_height(),
            ),
            Species::Bogged => (
                "minecraft:entity.bogged.shear",
                "minecraft:shearing/bogged",
                f64::from(m.height()),
            ),
            _ => return false,
        };
        let at = m.position;
        let mob = (m.id, super::native_hooks::mob_kind(m));
        let tool = self.held().cloned();
        // shear: level.playSound(null, this, sound, PLAYERS, 1, 1).
        let shear =
            LevelSound::new(sound, [at.x, at.y, at.z], 1.0, 1.0).in_source(SoundSource::Players);
        self.play_bound_sound(shear, mob.0, None);
        self.mobs[index].extra.sheared = true;
        let origin = [at.x, at.y, at.z];
        let mut stacks = self.sequence_loot(table, table, tool.as_ref(), origin);
        let player = Some(self.native_acting_id());
        self.native_use_drops(
            table,
            origin,
            None,
            Some((mob.0, &mob.1)),
            player,
            tool.as_ref(),
            &mut stacks,
        );
        for stack in stacks {
            self.spawn_at_location(at, height, stack);
        }
        let ctx = self.who_context(Some(horizon_client::mobs::Who::Player), None);
        self.post_game_event("minecraft:shear", [at.x, at.y, at.z], ctx);
        self.damage_held_tool();
        true
    }
    /// `Armadillo.mobInteract`: a brush brushes a scute off an adult
    /// (`brushOffScute`) and loses 16 durability.
    fn interact_armadillo(&mut self, index: usize, _item: &str) -> bool {
        let can_brush = self.held().is_some_and(|s| {
            self.stack_can_perform(
                s,
                super::item_abilities::ability::BRUSH_BRUSH,
                &*s.item == "minecraft:brush",
            )
        });
        let m = &self.mobs[index];
        if !can_brush || m.species() != Species::Armadillo || !m.alive() || m.is_baby() {
            return false;
        }
        let (id, at) = (m.id, m.position);
        let feet = [at.x, at.y, at.z];
        let tool = self.held().cloned();
        let table = "minecraft:brush/armadillo";
        // `dropFromEntityInteractLootTable`: the armadillo is the target
        // entity and the brushing player the interacting entity.
        let target = self.death_loot_entity(super::commands::Target::Mob(id));
        let interacting = self.killer_loot_entity(None);
        let mut stacks = self.sequence_loot_entity_interact(
            table,
            tool.as_ref(),
            target.as_ref(),
            Some(&interacting),
        );
        let kind = super::native_hooks::mob_kind(&self.mobs[index]);
        let player = Some(self.native_acting_id());
        self.native_use_drops(
            table,
            feet,
            None,
            Some((id, &kind)),
            player,
            tool.as_ref(),
            &mut stacks,
        );
        for d in stacks {
            self.spawn_at_location(at, 0.0, d);
        }
        self.audio
            .play("minecraft:entity.armadillo.brush", Some(feet), 1.0, 1.0);
        let ctx = self.who_context(Some(Who::Mob(id)), None);
        self.post_game_event("minecraft:entity_interact", feet, ctx);
        // ItemStack.hurtAndBreak(16).
        if !self.creative {
            self.damage_held(16);
        }
        true
    }
    /// `ItemStack.hurtAndBreak(1, ...)` on the held tool: Unbreaking, break sound and stat.
    pub(super) fn damage_held_tool(&mut self) {
        self.damage_held(1);
    }
}
/// `Bucketable.getBucketItemStack` and `getPickupSound` of a mob that a water
/// bucket picks up.
fn bucketable(species: Species) -> Option<(&'static str, &'static str)> {
    let fish = "minecraft:item.bucket.fill_fish";
    Some(match species {
        Species::Cod => ("minecraft:cod_bucket", fish),
        Species::Salmon => ("minecraft:salmon_bucket", fish),
        Species::Pufferfish => ("minecraft:pufferfish_bucket", fish),
        Species::TropicalFish => ("minecraft:tropical_fish_bucket", fish),
        Species::Tadpole => (
            "minecraft:tadpole_bucket",
            "minecraft:item.bucket.fill_tadpole",
        ),
        Species::Axolotl => (
            "minecraft:axolotl_bucket",
            "minecraft:item.bucket.fill_axolotl",
        ),
        _ => return None,
    })
}
pub(super) use horizon_client::health::{damage_type, melee, source_damage_type};
/// The direct entity's id of a projectile hit (`DamageSource.getDirectEntity`).
pub(super) fn projectile_entity(kind: horizon_client::mobs::DamageKind) -> Option<&'static str> {
    use horizon_client::mobs::DamageKind as K;
    match kind {
        K::Arrow => Some("minecraft:arrow"),
        K::Trident => Some("minecraft:trident"),
        K::Fireball => Some("minecraft:fireball"),
        K::WitherSkull => Some("minecraft:wither_skull"),
        K::Fireworks => Some("minecraft:firework_rocket"),
        _ => None,
    }
}
/// A Horizon item stack as a loot stack: id, count, damage, enchantments,
/// and its component patch for item predicates.
fn to_loot(stack: &ItemStack) -> horizon_world::loot::LootStack {
    horizon_world::loot::LootStack {
        item: stack.item.to_string(),
        count: stack.count as i32,
        damage: stack.damage as i32,
        enchantments: stack
            .all_enchantments()
            .iter()
            .map(|(e, l)| (e.to_string(), *l as i32))
            .collect(),
        potion: None,
        map: false,
        exploration: None,
        ominous_amplifier: None,
        stew_effects: Vec::new(),
        names: Vec::new(),
        components: stack.loot_components(),
    }
}
/// A generated loot stack as a Horizon item stack.
pub(in crate::game) fn from_loot(stack: &horizon_world::loot::LootStack) -> ItemStack {
    let mut item = ItemStack {
        stack_id: horizon_core::provenance::StackId::NONE,
        item: Arc::from(stack.item.as_str()),
        count: stack.count.max(1) as u32,
        damage: stack.damage.max(0) as u32,
        extra: None,
    };
    for (id, level) in &stack.enchantments {
        item.enchant(id, (*level).max(0) as u32);
    }
    if let Some(potion) = &stack.potion {
        item = item.with_potion(potion);
    }
    if let Some(amplifier) = stack.ominous_amplifier.filter(|a| *a > 0) {
        item.data_mut().ominous_amplifier = Some(amplifier as u8);
    }
    if !stack.stew_effects.is_empty() {
        item.data_mut().stew_effects = stack
            .stew_effects
            .iter()
            .map(|(id, ticks)| (Arc::from(id.as_str()), *ticks))
            .collect();
    }
    for (id, text) in &stack.names {
        item.data_mut().set_loot_name(id, text);
    }
    for (id, value) in &stack.components {
        item.data_mut().set_loot_component(id, value);
    }
    item
}
include!("mob_query_hooks.rs");
include!("breeding_exec.rs");
include!("combat.rs");
include!("death.rs");
include!("mob_spawning.rs");
include!("projectile_hits.rs");
include!("projectile_tick.rs");
include!("render.rs");
include!("spawn_eggs.rs");
include!("tick.rs");
#[cfg(test)]
mod armadillo_brush_tests;
#[cfg(test)]
mod armor_destroy_tests;
#[cfg(test)]
mod breeding_heart_tests;
#[cfg(test)]
mod breeding_orb_tests;
#[cfg(test)]
mod breeding_tests;
#[cfg(test)]
#[path = "tests/breeze_random_tests.rs"]
mod breeze_random_tests;
#[cfg(test)]
#[path = "tests/cat_gift_loot_tests.rs"]
mod cat_gift_loot_tests;
#[cfg(test)]
mod chorus_projectile_drop_tests;
#[cfg(test)]
#[path = "tests/conversion_subscriber_tests.rs"]
mod conversion_subscriber_tests;
#[cfg(test)]
#[path = "tests/conversion_tag_tests.rs"]
mod conversion_tag_tests;
#[cfg(test)]
#[path = "tests/damage_type_tests.rs"]
mod damage_type_tests;
#[cfg(test)]
mod death_loot_context_tests;
#[cfg(test)]
#[path = "tests/dye_mix_tests.rs"]
mod dye_mix_tests;
#[cfg(test)]
#[path = "tests/enchanted_block_loot_breaker_tests.rs"]
mod enchanted_block_loot_breaker_tests;
#[cfg(test)]
mod enchanted_entity_loot_tests;
#[cfg(test)]
#[path = "tests/enderman_anger_tests.rs"]
mod enderman_anger_tests;
#[cfg(test)]
mod entity_sound_source_tests;
#[cfg(test)]
#[path = "frame_projectile_tests.rs"]
mod frame_projectile_tests;
#[cfg(test)]
mod h169_glide_travel_tests;
#[cfg(test)]
mod hurting_projectile_discard_tests;
mod knockback;
#[cfg(test)]
#[path = "tests/knockback_tests.rs"]
mod knockback_tests;
#[cfg(test)]
#[path = "../../entities/tests/leash_without_item_criterion_tests.rs"]
mod leash_without_item_criterion_tests;
#[cfg(test)]
#[path = "../../entities/tests/leash_without_item_postbaseline_controls.rs"]
mod leash_without_item_postbaseline_controls;
#[cfg(test)]
#[path = "tests/living_drops_tests.rs"]
mod living_drops_tests;
#[cfg(test)]
#[path = "tests/living_visibility_tests.rs"]
mod living_visibility_tests;
#[cfg(test)]
mod loaded_arrow_shot_tests;
#[cfg(test)]
#[path = "tests/loaded_mob_arrow_permission_tests.rs"]
mod loaded_mob_arrow_permission_tests;
#[cfg(test)]
#[path = "tests/local_sound_event_tests.rs"]
mod local_sound_event_tests;
#[cfg(test)]
mod love_mode_tests;
#[cfg(test)]
mod mob_break_tests;
#[cfg(test)]
#[path = "mob_griefing_tests.rs"]
mod mob_griefing_tests;
#[cfg(feature = "upstream-parallel-mobs")]
#[path = "../../creatures/mob_group.rs"]
mod mob_group;
#[cfg(feature = "upstream-parallel-mobs")]
#[path = "../../creatures/mob_islands.rs"]
mod mob_islands;
#[cfg(test)]
mod mob_milk_hook_tests;
#[cfg(test)]
mod mob_pearl_hook_tests;
#[cfg(test)]
#[path = "tests/mob_subscription_tests.rs"]
mod mob_subscription_tests;
#[cfg(test)]
mod pearl_tests;
#[cfg(test)]
#[path = "tests/pickable_projectile_tests.rs"]
mod pickable_projectile_tests;
#[cfg(feature = "upstream-parallel-mobs")]
#[path = "../../creatures/prep.rs"]
pub(in crate::game) mod prep;
#[cfg(test)]
mod projectile_batch_tests;
#[cfg(test)]
#[path = "tests/projectile_can_break_tests.rs"]
mod projectile_can_break_tests;
#[cfg(test)]
mod projectile_hit_effect_tests;
#[cfg(test)]
mod projectile_nbt_predicate_tests;
#[cfg(test)]
mod projectile_reach_tests;
#[cfg(test)]
mod projectile_spawn_rotation_tests;
#[cfg(test)]
#[path = "rabbit_colour_tests.rs"]
mod rabbit_colour_tests;
#[cfg(test)]
#[path = "../tests/revenge_home_tests.rs"]
mod revenge_home_tests;
#[cfg(test)]
mod shooter_border_tests;
#[cfg(test)]
#[path = "tests/shulker_arrow_tests.rs"]
mod shulker_arrow_tests;
#[cfg(test)]
mod shulker_bullet_impact_tests;
#[cfg(test)]
#[path = "tests/core_tests.rs"]
mod tests;
#[cfg(test)]
mod vehicle_cramming_tests;
