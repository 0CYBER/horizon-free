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
mod hoglin_target;
mod invisible_pass;
mod mob_bodies;
#[path = "../../creatures/mob_conversion.rs"]
mod mob_conversion;
#[cfg(test)]
mod mob_dispatch_panic_tests;
mod player_cramming;
mod player_loot_entity;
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
use super::piston_push::Lid;
use super::{
    Dim, Game, InteractTarget, entity_culling::EntityCullDecision, native_mob_draw::PlayerRender,
    native_projectiles::Impact, view_vector,
};
use horizon_assets::item_model::DisplayContext;
use horizon_client::actions::Action;
use horizon_client::{
    Result,
    arrows::EntityHit,
    blocks::Fluid,
    collisions::SceneCollisions,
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

/// `AbstractArrow.onHitEntity` when `hurtOrSimulate` returned false.
/// An enderman that teleported (`projectileReceivesSideEffectsOnHit` is
/// false) leaves the arrow in flight. Every other refusal, including
/// `Shulker.hurtServer` while `isClosed()`, is
/// `deflect(ProjectileDeflection.REVERSE, entity, owner, false, 0.2)`.
fn arrow_miss(dodged: bool) -> EntityHit {
    if dodged {
        EntityHit::Dodged
    } else {
        EntityHit::Refused
    }
}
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
    Boat,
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
    /// The snapshot's buffer between ticks, empty: ~400 bytes a mob, so
    /// thousands of mobs would allocate and free megabytes every tick.
    seen_buf: Vec<Seen>,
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

/// The pearl already received its push in Projectile::tick. Only collect the
/// bubble-column tops for the server's particle pass.
fn collect_pearl_bubble_tops(
    w: &MobWorld<'_>,
    p: &Projectile,
    keep: bool,
    hit: Hit,
    bubble_tops: &mut Vec<BlockPos>,
) {
    if keep && hit == Hit::None && matches!(p.kind, ProjectileKind::EnderPearl) {
        let (at, h) = (p.position, 0.125);
        bubble_tops.extend(horizon_client::motion::bubble_column_surfaces(
            w.world,
            w.registry,
            w.facts,
            w.collision,
            Aabb::new(
                Vec3::new(at.x - h, at.y, at.z - h),
                Vec3::new(at.x + h, at.y + 2.0 * h, at.z + h),
            ),
        ));
    }
}

/// The index of the projectile a `pickable_projectile_hitboxes` id stands for.
pub(super) fn pickable_projectile_hit(id: u32) -> Option<usize> {
    (PICKABLE_PROJECTILE_IDS..super::dragon::SPECIAL)
        .contains(&id)
        .then(|| (id - PICKABLE_PROJECTILE_IDS) as usize)
}

/// The indices of the projectiles whose entity type is in
/// `#minecraft:redirectable_projectile` (`members`), in list order: the only
/// ones [`pickable_projectile_hitboxes_with_tags_into`] can find, so each
/// projectile's search goes over these instead of the whole list (every
/// arrow in flight read every other projectile each tick). A projectile's
/// entity type never changes, so a list made once from the tag set holds
/// for a whole tick; the stuck check still happens per search.
fn redirectable_projectile_indices(
    projectiles: &[Projectile],
    members: &std::collections::HashSet<String>,
) -> Vec<usize> {
    projectiles
        .iter()
        .enumerate()
        .filter(|(_, q)| members.contains(q.entity_type()))
        .map(|(j, _)| j)
        .collect()
}

/// The boxes of the redirectable projectiles a projectile's tick can strike:
/// of `candidates` ([`redirectable_projectile_indices`] of `projectiles`),
/// those still alive and redirectable, not `skip` itself.
fn pickable_projectile_hitboxes_with_tags_into(
    projectiles: &[Projectile],
    candidates: &[usize],
    alive: &[bool],
    skip: usize,
    redirectable: &std::collections::HashSet<String>,
    out: &mut Vec<(Who, Aabb)>,
) {
    out.clear();
    out.extend(
        candidates
            .iter()
            .map(|&j| (j, &projectiles[j]))
            .filter(|(j, q)| {
                *j != skip && alive[*j] && super::deflect::redirectable_in(q, redirectable)
            })
            .map(|(j, q)| (Who::Mob(PICKABLE_PROJECTILE_IDS + j as u32), q.aabb())),
    );
}

#[cfg(test)]
fn pickable_projectile_hitboxes(
    projectiles: &[Projectile],
    alive: &[bool],
    skip: usize,
    redirectable: &std::collections::HashSet<String>,
) -> Vec<(Who, Aabb)> {
    let mut out = Vec::new();
    let candidates = redirectable_projectile_indices(projectiles, redirectable);
    pickable_projectile_hitboxes_with_tags_into(
        projectiles,
        &candidates,
        alive,
        skip,
        redirectable,
        &mut out,
    );
    out
}

/// `FlameFeatureRenderer`: fire quads stacked up a burning entity's box,
/// turned to the camera around Y, at full block light. `at` is the entity's
/// feet relative to the camera.
fn flame_geometry(
    atlas: &horizon_client::hud::HudAtlas,
    at: glam::Vec3,
    width: f32,
    height: f32,
    camera_yaw: f32,
    light: u8,
    out: &mut Vec<Vertex>,
) {
    let (Some(fire0), Some(fire1)) = (
        atlas.sprites.get("block/fire_0").copied(),
        atlas.sprites.get("block/fire_1").copied(),
    ) else {
        return;
    };
    let s = width * 1.4;
    let mut h = height / s;
    // Mth.rotationAroundAxis(Y, camera.orientation): the camera's turn about Y.
    let turn = glam::Mat3::from_rotation_y(std::f32::consts::PI - camera_yaw.to_radians());
    let lift = 0.3 - (h as i32) as f32 * 0.02;
    let packed = (u32::from(light >> 4) * 16) | ((15 * 16) << 8);
    let (mut r, mut yo, mut zo, mut ss) = (0.5f32, 0.0f32, 0.0f32, 0);
    while h > 0.0 {
        let tex = if ss % 2 == 0 { fire0 } else { fire1 };
        let (mut u0, v0, mut u1, v1) = (tex.u0, tex.v0, tex.u1, tex.v1);
        if ss / 2 % 2 == 0 {
            std::mem::swap(&mut u0, &mut u1);
        }
        for (x, y, uv) in [
            (-r, -yo, [u1, v1]),
            (r, -yo, [u0, v1]),
            (r, 1.4 - yo, [u0, v0]),
            (-r, 1.4 - yo, [u1, v0]),
        ] {
            let p = at + turn * glam::Vec3::new(x, y, zo + lift) * s;
            out.push(Vertex {
                normal: [0; 4],
                pos: p.to_array(),
                uv,
                // HDR output: the flames shine like fire (entity.wgsl hdr_entity_mark).
                layer: u32::from(horizon_client::mesher::INCANDESCENT) << 16,
                color: 0xFFFF_FFFF,
                light: packed,

                glint_uv: [0.0, 0.0],
            });
        }
        h -= 0.45;
        yo -= 0.45;
        r *= 0.9;
        zo -= 0.03;
        ss += 1;
    }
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
        for m in &mut self.mobs {
            if m.species() == horizon_client::mobs::Species::SulfurCube {
                horizon_client::mobs::armor::ensure_map(m, &self.motion.attributes);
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
    /// Biome facts at `level.getBiome(pos)` (zoomed) for finalizeSpawn and variants.
    pub(super) fn biome_facts(&self, x: i32, y: i32, z: i32) -> BiomeFacts {
        let Some(id) = self.zoomed_biome_id([x, y, z]) else {
            return BiomeFacts::default();
        };
        biome_facts::biome_facts_of(
            &self.world,
            world_biomes!(self),
            self.res.mob_data(),
            self.dimension_type(),
            id,
        )
    }
    /// Create a mob of `kind` at a position, finalized like a natural spawn.
    pub(super) fn spawn_mob(
        &mut self,
        kind: &str,
        at: [f64; 3],
        persistent: bool,
        site: SpawnSite,
    ) -> Option<u32> {
        let mob = self.create_mob_reason(kind, at, persistent, site, None)?;
        self.insert_spawned_mob(mob)
    }
    /// [`spawn_mob`](Self::spawn_mob) for a creation that snaps the mob to a
    /// yaw (`snapTo(pos, yaw, 0)`): the facing takes no draw from the level.
    pub(super) fn spawn_mob_facing(
        &mut self,
        kind: &str,
        at: [f64; 3],
        persistent: bool,
        site: SpawnSite,
        yaw: f32,
    ) -> Option<u32> {
        let mob = self.create_mob_reason(kind, at, persistent, site, Some(yaw))?;
        self.insert_spawned_mob(mob)
    }
    /// Create a mob of `kind` at a position without `finalizeSpawn`'s rolls,
    /// matching vanilla `EntityType.create(level, reason)`.
    pub(super) fn spawn_mob_raw(
        &mut self,
        kind: &str,
        at: [f64; 3],
        persistent: bool,
    ) -> Option<u32> {
        self.spawn_mob(kind, at, persistent, SpawnSite::Raw)
    }
    /// `SummonCommand` and `SpawnEggItem`: vanilla spawns the mob, but it
    /// never calls `Mob.setPersistenceRequired` for it, so the mob is not
    /// persistent: the despawn rule holds it like any other mob, and only
    /// its NBT can make it persistent.
    pub(super) fn spawn_mob_spawned(
        &mut self,
        kind: &str,
        at: [f64; 3],
        site: SpawnSite,
    ) -> Option<u32> {
        // Dragons have a separate entity implementation, but eggs use the same spawn path.
        if matches!(kind, "ender_dragon" | "minecraft:ender_dragon") {
            return self.spawn_dragon_spawned(at, site);
        }
        // The spawn is not a natural one (no jockeys, the patrol leader roll
        // stays), but the mob is not persistent: vanilla's SummonCommand
        // never calls setPersistenceRequired. The flag is false from the
        // start, before the mob joins the level, so a mod's own write in the
        // entity_join hook survives it - clearing it after the join would
        // wipe what the hook set (Mob.setPersistenceRequired from
        // entity_join_level).
        self.spawn_mob(kind, at, false, site)
    }
    fn create_mob_reason(
        &mut self,
        kind: &str,
        at: [f64; 3],
        persistent: bool,
        site: SpawnSite,
        fixed_yaw: Option<f32>,
    ) -> Option<Mob> {
        let kind = if kind.contains(':') {
            kind.to_owned()
        } else {
            format!("minecraft:{kind}")
        };
        let t = self.res.mob_types().get(&kind).cloned()?;
        self.next_entity += 1;
        // Yaw belongs to the vanilla creation path, independently of whether
        // the fork's SpawnSite allows finalizeSpawn (and its hook).
        let yaw = match (fixed_yaw, site) {
            (Some(yaw), _) => yaw,
            (None, SpawnSite::Finalizing(SpawnReason::Command)) => 0.0,
            (None, SpawnSite::Finalizing(SpawnReason::SpawnItemUse | SpawnReason::Dispenser)) => {
                horizon_client::camera::wrap_degrees(self.world.random.next_float() * 360.0)
            }
            _ => self.world.random.next_float() * 360.0,
        };
        // Entity.random first supplies the UUID, then LivingEntity's initial
        // yaw; species constructor draws continue from that same stream.
        let (own, uuid) = horizon_client::mobs::living_random();
        self.persist.uuids.insert(self.next_entity, uuid);
        let mut mob = Mob::with_random(
            self.next_entity,
            t,
            Vec3::new(at[0], at[1], at[2]),
            yaw,
            own,
        );
        // `EntityType.create`: the mob is constructed before `finalizeSpawn`.
        self.initialize_entity(mod_api::Holder::Entity(mob.id), &kind);
        mob.persistent = persistent;
        match site {
            SpawnSite::Raw => return Some(mob),
            SpawnSite::Finalizing(reason) => match self.finalize_with(&mut mob, reason, None) {
                Finalized::Cancelled => return self.discard_unjoined_mob(mob.id),
                Finalized::Skipped => return Some(mob),
                Finalized::Done => horizon_client::mobs::shulker::finalize_spawn(&mut mob),
            },
            // A plain spawn finalizes as a summoned one (vanilla's /summon
            // and egg path): its few reason-gated arms behave the same.
            SpawnSite::Plain => {
                let difficulty =
                    self.local_difficulty([mob.position.x, mob.position.y, mob.position.z]);
                self.finalize_plain(
                    &mut mob,
                    &difficulty,
                    horizon_client::mobs::spawn_rules::Reason::MobSummoned,
                );
                horizon_client::mobs::shulker::finalize_spawn(&mut mob);
            }
        }
        Some(mob)
    }

    fn insert_spawned_mob(&mut self, mob: Mob) -> Option<u32> {
        let id = mob.id;
        self.mobs.push(mob);
        self.native_mobs_joined(self.mobs.len() - 1, false);
        if !self.mobs.iter().any(|m| m.id == id) {
            return None;
        }
        Some(id)
    }
    /// `Mob.burnUndead` for a mob in daylight with an item on its sun
    /// protection slot (the head, or the body for a zombie horse or
    /// nautilus): `hurtAndBreak(random.nextInt(2))` on a damageable item, and
    /// when it breaks the slot empties and `onEquippedItemBroken` broadcasts
    /// the break event.
    fn wear_sun_protection(&mut self, id: u32) {
        use horizon_core::equipment_slot::EquipmentSlot;
        let Some(m) = self.mobs.iter().find(|m| m.id == id) else {
            return;
        };
        let slot = m.sun_protection_slot();
        let body = slot == EquipmentSlot::Body;
        let Some(stack) = m.item_by_slot(slot) else {
            return;
        };
        if !horizon_client::stations::is_damageable(self.res.items(), &stack) {
            return;
        }
        let at = [m.position.x, m.position.y, m.position.z];
        let Some(m) = self.mobs.iter_mut().find(|m| m.id == id) else {
            return;
        };
        let amount = m.random.next_int_bound(2).unwrap_or(0) as u32;
        if amount == 0 {
            return;
        }
        let (updated, broken) = self.damage_living_stack(&stack, amount, id);
        let Some(m) = self.mobs.iter_mut().find(|m| m.id == id) else {
            return;
        };
        if m.item_by_slot(slot).as_ref() != Some(&stack) {
            return;
        }
        m.set_equipment_stack(slot as usize, updated);
        if broken.is_some() {
            // LivingEntity.entityEventForEquipmentBreak: head 49, body 65.
            self.lan_entity_event(id as i32, if body { 65 } else { 49 }, at);
        }
    }
    /// `LivingEntity.updateFallFlying`'s wear, `ItemStack.hurtAndBreak(1, this,
    /// slot)` on the glider `MobEvent::GliderWear` picked: Unbreaking (from the
    /// level's random, `Enchantment.modifyItemFilteredCount`) may save it, and
    /// the rest goes on the stack where it is worn. Only a part's `break_now`
    /// breaks one (`canGlideUsing` picks none a point would break): emptied, with its event.
    pub(in crate::game) fn wear_mob_glider(
        &mut self,
        id: u32,
        slot: horizon_core::equipment_slot::EquipmentSlot,
    ) {
        let Some(stack) = self
            .mobs
            .iter()
            .find(|m| m.id == id)
            .and_then(|m| horizon_client::mobs::finalize::equipment_stack(m, slot))
        else {
            return;
        };
        if !horizon_client::stations::is_damageable(self.res.items(), &stack) {
            return;
        }
        let (updated, broken) = self.damage_living_stack(&stack, 1, id);
        let Some(m) = self.mobs.iter_mut().find(|m| m.id == id) else {
            return;
        };
        let at = [m.position.x, m.position.y, m.position.z];
        m.set_equipment_stack(slot as usize, updated);
        if broken.is_some() {
            let event = horizon_client::mobs::item_break::equipment_break_event(slot);
            self.lan_entity_event(id as i32, event, at);
        }
    }
    /// `LivingEntity.hurtArmor` -> `LivingEntity.doHurtEquipment`, from the hit
    /// `MobEvent::ArmorHurt` reported. `Horse` and `Wolf` override `hurtArmor`,
    /// and both ask for the BODY slot alone, so the body piece is the only one
    /// this wears: it loses `max(1, damage / 4)` durability,
    /// Unbreaking applied, and at its maximum the slot empties and the break
    /// event goes out (`LivingEntity.entityEventForEquipmentBreak`: 65 for the
    /// body — 49 to 52 are the four armour slots, which only a player's own
    /// pieces reach). A fire hit leaves a fire-resistant piece alone
    /// (`ItemStack.canBeHurtBy`). A wolf's wolf armour wears inside the hit
    /// (`wolf::wear_body`) instead, so that a hit the same tick breaks it cannot
    /// absorb the next one.
    fn hurt_mob_armor(&mut self, id: u32, damage: f32, source: &HurtSource<'_>) {
        use horizon_core::equipment_slot::EquipmentSlot;
        if damage <= 0.0 {
            return;
        }
        let Some(m) = self.mobs.iter().find(|m| m.id == id) else {
            return;
        };
        let at = [m.position.x, m.position.y, m.position.z];
        let amount = ((damage / 4.0) as u32).max(1);
        let name = source.damage_type;
        // A piece's maximum, or none when it may not lose durability at all.
        // `doHurtEquipment` starts from the item's `equippable` component
        // (`Equippable equippable = item.get(DataComponents.EQUIPPABLE)`), so a
        // damageable item with no such component — a sword put in a horse's body
        // slot by `/item replace` — never wears; `equip_damage_on_hurt` alone
        // cannot say that, since it defaults to true when the component is absent.
        fn wearable(me: &Game<'_>, stack: &ItemStack, name: &str) -> Option<u32> {
            let info = me.res.items().get(&stack.item)?;
            if info.equip_slot.is_none()
                || !horizon_client::item_sync::damage_on_hurt(stack, info.equip_damage_on_hurt)
                || info.max_damage == 0
                || !horizon_client::stations::is_damageable(me.res.items(), stack)
                || !me.stack_can_be_hurt_by(stack, name).unwrap_or(true)
            {
                return None;
            }
            Some(info.max_damage)
        }
        let Some(body) = self
            .mobs
            .iter()
            .find(|m| m.id == id)
            .and_then(|m| m.item_by_slot(EquipmentSlot::Body))
        else {
            return;
        };
        if wearable(self, &body, name).is_none() {
            return;
        }
        // ArmorHurtEvent for a mob's body armor.
        let mut amount = amount;
        if mod_api::__private::listened(mod_api::HookId::ArmorHurt)
            && let Ok(body_snapshot) = body.try_into_api()
        {
            let kind = self
                .mobs
                .iter()
                .find(|m| m.id == id)
                .map(super::native_hooks::mob_kind)
                .unwrap_or_default();
            let mut entries = vec![mod_api::ArmorHurt {
                slot: EquipmentSlot::Body,
                stack: body_snapshot,
                damage: super::durability_damage(damage),
                new_damage: super::durability_damage(damage),
            }];
            let mut cancel = false;
            self.native_armor_hurt(None, id, &kind, source, &mut entries, &mut cancel);
            if cancel {
                return;
            }
            amount = super::answered_wear(&entries, EquipmentSlot::Body, amount);
            if amount == 0 {
                return;
            }
            // A mod may have swapped the piece: it is not worn by this hit.
            if self
                .mobs
                .iter()
                .find(|m| m.id == id)
                .and_then(|m| m.item_by_slot(EquipmentSlot::Body))
                != Some(body.clone())
            {
                return;
            }
        }
        let (updated, broken) = self.damage_living_stack(&body, amount, id);
        let Some(m) = self.mobs.iter_mut().find(|m| m.id == id) else {
            return;
        };
        if m.item_by_slot(EquipmentSlot::Body).as_ref() != Some(&body) {
            return;
        }
        m.set_equipment_stack(EquipmentSlot::Body as usize, updated);
        if broken.is_some() {
            // LivingEntity.onEquippedItemBroken through the level's broadcast.
            let event =
                horizon_client::mobs::item_break::equipment_break_event(EquipmentSlot::Body);
            self.lan_entity_event(id as i32, event, at);
        }
    }
    /// Finalize a converted frog or witch before it joins the level.
    fn finalize_converted(&mut self, mob: &mut Mob) {
        // A mod that stops a conversion's finalization leaves the mob as converted.
        self.finalize_with(mob, SpawnReason::Conversion, None);
        mob.persistent = true;
    }
    /// `Mob.convertTo(type, ConversionParams.single(...))`: a new mob of
    /// `kind`, made without spawn finalization unless its conversion asks, takes
    /// its place with what `conversion::single` carries over, and the old
    /// mob's riders move onto it. A zombie that comes out of it rolls
    /// `Zombie.handleAttributes(special, CONVERSION)` (the
    /// `postConversionStep` of its `ConversionTracker`). `pre_checked` skips
    /// `LivingConversionEvent.Pre`, which the lightning asks before it picks
    /// its outcome.
    pub(super) fn convert_to(
        &mut self,
        from: &Mob,
        kind: &str,
        params: horizon_client::mobs::conversion::Params,
        pre_checked: bool,
        after: impl FnOnce(&mut Self, &mut Mob),
    ) -> Option<u32> {
        // Tick conversions can have been removed from the tick list before
        // their queued event is handled. Restore them until Post has returned.
        match self.mobs.iter_mut().find(|m| m.id == from.id) {
            Some(old) => old.removed = false,
            None => {
                let mut old = from.clone();
                old.removed = false;
                self.mobs.push(old);
            }
        }
        let t = self.res.mob_types().get(kind).cloned()?;
        let mut cancel = false;
        let from_kind = (mod_api::__private::listened(mod_api::HookId::LivingConversionPre)
            || mod_api::__private::listened(mod_api::HookId::LivingConversionPost))
        .then(|| super::native_hooks::mob_kind(from));
        if !pre_checked && let Some(from_kind) = &from_kind {
            self.native_living_conversion_pre(from.id, from_kind, kind, &mut cancel);
        }
        if cancel {
            return None;
        }
        let from = self.mobs.iter().find(|m| m.id == from.id)?.clone();
        self.next_entity += 1;
        let mut mob = Mob::new(self.next_entity, t, from.position, from.yaw);
        horizon_client::mobs::conversion::single(&from, &mut mob, params);
        self.transfer_conversion_identity(from.id, mob.id);
        if horizon_client::mobs::doors::is_zombie(from.species())
            && horizon_client::mobs::doors::is_zombie(mob.species())
        {
            let at = [from.position.x, from.position.y, from.position.z];
            let special = self.local_difficulty(at).special();
            horizon_client::mobs::finalize::zombie_attributes(
                &mut mob,
                special,
                horizon_client::mobs::spawn_rules::Reason::Conversion,
            );
        }
        match (from.species(), kind) {
            (Species::Tadpole, "minecraft:frog") | (Species::Villager, "minecraft:witch") => {
                self.finalize_converted(&mut mob);
            }
            (Species::Pig, "minecraft:zombified_piglin") => {
                let old = self.mobs.iter_mut().find(|m| m.id == from.id)?;
                horizon_client::mobs::conversion::pig_thunder_hit(old, &mut mob);
            }
            (Species::Hoglin, "minecraft:zoglin")
            | (Species::Piglin | Species::PiglinBrute, "minecraft:zombified_piglin") => {
                mob.add_effect("minecraft:nausea", 200, 0);
            }
            _ => {}
        }
        after(self, &mut mob);
        let id = mob.id;
        self.mobs.push(mob);
        // ConversionType.SINGLE: `to.startRiding(vehicle, false, false)`.
        self.seat_mob(id);
        self.copy_conversion_attachments(from.id, id, kind);
        self.native_mobs_joined(self.mobs.len() - 1, false);
        let transformed = self.mobs.iter().find(|m| m.id == id)?;
        let transformed_kind = from_kind.as_ref().map(|_| transformed.kind.id.clone());
        // Only move passengers once the new mob's join has succeeded.
        for rider in self.mobs.iter_mut() {
            if rider.extra.mount == Some(from.id) {
                rider.extra.mount = Some(id);
            }
        }
        if let (Some(from_kind), Some(transformed_kind)) = (from_kind, transformed_kind) {
            self.native_living_conversion_post(from.id, &from_kind, id, &transformed_kind);
        }
        if let Some(old) = self.mobs.iter_mut().find(|m| m.id == from.id) {
            old.removed = true;
        }
        // The join succeeded: the replacement carries the portal cooldown
        // (copied in `transfer_conversion_identity`), so the source's
        // id-keyed entry goes now.
        self.portals.level.entities.remove(&from.id);
        Some(id)
    }
    /// Default position for a summon command (3 blocks in front of the player).
    pub(super) fn default_summon_position(&self) -> Result<[f64; 3]> {
        let p = self.player.as_ref().ok_or("no player yet")?;
        let d = view_vector(self.yaw, 0.0);
        Ok([
            p.position.x + d[0] * 3.0,
            p.position.y,
            p.position.z + d[2] * 3.0,
        ])
    }
    /// The `summon` command: spawn a mob in front of the player or at a position.
    pub(super) fn summon_command_mob(
        &mut self,
        kind: &str,
        at: Option<[f64; 3]>,
        baby: bool,
    ) -> Result<u32> {
        let at = match at {
            Some(a) => a,
            None => self.default_summon_position()?,
        };
        let id = self
            .spawn_mob_spawned(kind, at, SpawnSite::Finalizing(SpawnReason::Command))
            .ok_or_else(|| format!("unknown or unsupported mob {kind}"))?;
        if baby && let Some(m) = self.mobs.iter_mut().find(|m| m.id == id) {
            m.extra.age = if m.species() == Species::Sniffer {
                horizon_client::mobs::sniffer::BABY_START_AGE
            } else {
                -24000
            };
        }
        Ok(id)
    }
    /// The `mobs` command: nearby mobs with position, health and running goals.
    pub(super) fn control_mobs(&self, radius: f64) -> serde_json::Value {
        let center = self.player.as_ref().map_or(Vec3::ZERO, |p| p.position);
        self.control_mobs_at(radius, center)
    }
    pub(super) fn control_mobs_at(&self, radius: f64, center: Vec3) -> serde_json::Value {
        let list: Vec<serde_json::Value> = self
            .mobs
            .iter()
            .filter(|m| m.distance_sqr(center) <= radius * radius)
            .map(|m| {
                let mut state = serde_json::json!({
                    "id": m.id,
                    "kind": m.kind.id,
                    "pos": [m.position.x, m.position.y, m.position.z],
                    "health": m.health,
                    "baby": m.is_baby(),
                    "target": m.ai.target.map(|t| format!("{t:?}")),
                    "goals": m.ai.goals.running_names(),
                    "held": m.extra.main_hand_id(),
                    "mount": m.extra.mount,
                    "rider": m.extra.rider,
                    // A player's input this tick, and whether it steers.
                    "ridden": m.rider.map(|r| r.steer),
                    "controlled": horizon_client::mobs::equine::controlled(m),
                    "saddled": m.extra.saddled(),
                    "enchants": horizon_client::mobs::gear::gear(m).map(|g| g.slots.iter().map(|s| s.iter().map(|(e, l)| format!("{e}:{l}")).collect::<Vec<_>>()).collect::<Vec<_>>()),
                    "ints": m.extra.ints,
                    "pois": [m.extra.home, m.extra.bed, m.extra.meeting],
                    "profession": m.extra.profession.index(),
                    "targets": m.ai.targets.running_names(),
                    "path": m.ai.nav.path.as_ref().map(|p| p.nodes.len() - p.next.min(p.nodes.len())),
                    "on_ground": m.on_ground,
                    "variant": m.extra.variant,
                    "color": m.extra.color,
                    "sheared": m.extra.sheared,
                    "burning": m.fire_ticks > 0,
                    "size": m.extra.size,
                    "leash": m.extra.leash.map(|h| format!("{h:?}")),
                    "tame": m.extra.tame,
                    "sitting": m.extra.sitting,
                    "temper": if horizon_client::mobs::equine::is_equine(m.species()) {
                        horizon_client::mobs::equine::temper(m)
                    } else { i32::from(m.extra.variant3) },
                    "chested": m.extra.chested,
                });
                // Set apart: one json! with every key goes past the default macro recursion
                // limit, and horizon-client can't raise it (#8169).
                // `sitting` is the saved order; clients only learn the rendered pose.
                state["sitting_pose"] = m.extra.sitting_pose.into();
                state["head"] = m.extra.head_id().into();
                state["body"] = m.extra.body_id().into();
                state["warden"] = serde_json::json!(horizon_client::mobs::warden::describe(m));
                state["villager"] = serde_json::json!(horizon_client::mobs::villager::ext(m).map(|e| serde_json::json!({
                    "food_level": e.food_level,
                    "inventory": e.inventory.iter().map(|s| format!("{}x{}", s.count, s.item)).collect::<Vec<_>>(),
                    "gossips": e.gossips.len(),
                    "last_slept": e.last_slept,
                    "raid": e.raid,
                })));
                state["raider"] = serde_json::json!(horizon_client::mobs::raider::state(m).map(|s| serde_json::json!({
                    "raid": s.raid_id,
                    "wave": s.wave,
                    "leader": s.patrol_leader,
                    "patrolling": s.patrolling,
                    "patrol_target": s.patrol_target,
                    "vehicle": m.extra.mount,
                })));
                // Drawn seated (Entity.isPassenger).
                state["passenger"] = m.extra.passenger.into();
                state["guardian_beam"] = serde_json::json!(horizon_client::mobs::guardian::beam(m, 0.0));
                state
            })
            .collect();
        serde_json::json!({ "count": self.mobs.len(), "near": list, "projectiles": self.creatures.projectiles.len() })
    }
    /// Highest motion-blocking (no leaves) block + 1 (Heightmap MOTION_BLOCKING_NO_LEAVES).
    pub(super) fn motion_top(&self, x: i32, z: i32) -> i32 {
        self.motion_top_in(self.dim, &self.world, x, z)
    }
    /// [`Self::motion_top`] in any open level's world (in place or parked).
    pub(super) fn motion_top_in(
        &self,
        dim: Dim,
        world: &horizon_client::world::World,
        x: i32,
        z: i32,
    ) -> i32 {
        let top = if dim == Dim::Nether { 127 } else { 319 };
        for y in (world.bottom_y()..=top).rev() {
            let f = self.res.facts().get(world.block(x, y, z));
            if (f.full_collision || f.fluid != Fluid::None) && !f.name.ends_with("leaves") {
                return y + 1;
            }
        }
        world.bottom_y()
    }
    /// What the generator finalizes this level's structure mobs with.
    pub(super) fn share_spawn_conditions(&self) {
        if let Some(terrain) = self.end.locator() {
            terrain.set_spawn_conditions(self.difficulty_id() as u8, self.world.day_time);
        }
    }
    /// `Mob.finalizeSpawn` behind `FinalizeSpawnEvent`: the one fire point for
    /// the mobs the game spawns where vanilla calls `finalizeSpawn`. The class's
    /// follow-ups (raider flags and the like) are part of `finalizeSpawn`, so a
    /// site skips them on [`Finalized::Skipped`].
    pub(super) fn finalize_with(
        &mut self,
        mob: &mut Mob,
        reason: SpawnReason,
        spawner: Option<mod_api::SpawnSource>,
    ) -> Finalized {
        let mut group = None;
        let (outcome, difficulty) = self.finalize_spawn_event(mob, reason, spawner, &mut group);
        if outcome == Finalized::Done {
            self.finalize_grouped(mob, &difficulty, reason, group);
        }
        outcome
    }
    /// `Mob.finalizeSpawn`'s event, the half listeners own: they hear the
    /// spawn, cancel it, take it over, set its difficulty, edit the mob
    /// through its lend and change the pack's `group`, which finalization then
    /// reads. The decision and the difficulty the spawn finalizes with come
    /// back together.
    pub(super) fn finalize_spawn_event(
        &self,
        mob: &mut Mob,
        reason: SpawnReason,
        spawner: Option<mod_api::SpawnSource>,
        group: &mut Option<Group>,
    ) -> (Finalized, spawning::LocalDifficulty) {
        let at = [mob.position.x, mob.position.y, mob.position.z];
        let difficulty = self.local_difficulty(at);
        if !mod_api::__private::listened(mod_api::HookId::FinalizeSpawn) {
            return (Finalized::Done, difficulty);
        }
        let kind = mob.kind.id.clone();
        self.finalize_spawn_lent(&kind, at, reason, spawner, difficulty, Some(mob), group)
    }
    /// `Mob.getMaxSpawnClusterSize` as the entity parts of the finalized `mob`'s type answer it
    /// (`EntityPart::spawn_cluster_size`), asked with `mob` lent as it stands before it joins the
    /// level: the first part in dispatch order to answer wins, and none answering leaves vanilla's
    /// `vanilla` to the spawner. A type with no part costs one table lookup. Server-side.
    pub(super) fn spawn_cluster_size(
        &self,
        mob: &mut Mob,
        reason: SpawnReason,
        spawner: Option<mod_api::SpawnSource>,
        vanilla: u32,
    ) -> Option<u32> {
        if !mod_api::__private::has_entity_parts() {
            return None;
        }
        let parts = mod_api::__private::entity_parts();
        let kind = mob.kind.id.clone();
        let list = parts.entity_parts(&kind);
        if list.is_empty() {
            return None;
        }
        let at = [mob.position.x, mob.position.y, mob.position.z];
        self.lend_unspawned(&kind, at, Some(mob), |lent, _| {
            list.iter().find_map(|attached| {
                let _guard =
                    mod_api::content::crash::enter_native_mod(mod_api::content::crash::ModCall {
                        id: attached.mod_id(),
                        hook: "spawn_cluster_size",
                        part: Some(attached.type_name()),
                    });
                attached
                    .part()
                    .spawn_cluster_size(self, lent, reason, spawner, vanilla)
            })
        })
    }
    /// The shared finalization decision for a mob type the game keeps apart
    /// from mobs (the dragon), before the entity joins the level: its lend has
    /// a kind and a position and no mob.
    pub(super) fn finalize_spawn_at(
        &self,
        kind: &str,
        at: [f64; 3],
        reason: SpawnReason,
        spawner: Option<mod_api::SpawnSource>,
    ) -> (Finalized, spawning::LocalDifficulty) {
        let difficulty = self.local_difficulty(at);
        if !mod_api::__private::listened(mod_api::HookId::FinalizeSpawn) {
            return (Finalized::Done, difficulty);
        }
        self.finalize_spawn_lent(kind, at, reason, spawner, difficulty, None, &mut None)
    }
    /// Fires `finalize_spawn` with `mob` lent to it and the group data as the
    /// API's; a group the listener changed comes back as the game's.
    fn finalize_spawn_lent(
        &self,
        kind: &str,
        at: [f64; 3],
        reason: SpawnReason,
        spawner: Option<mod_api::SpawnSource>,
        difficulty: spawning::LocalDifficulty,
        mob: Option<&mut Mob>,
        group: &mut Option<Group>,
    ) -> (Finalized, spawning::LocalDifficulty) {
        let mut heard = mod_api::Difficulty::from(difficulty);
        let (mut spawn_cancelled, mut skip) = (false, false);
        let given = group
            .as_ref()
            .and_then(|g| super::native_unspawned_mob::native_spawn_group(g, self.lend_epoch()));
        let mut native_group = given.clone();
        self.lend_unspawned(kind, at, mob, |mob, edits| {
            self.native_finalize_spawn(mod_api::__private::FinalizeSpawnCall {
                dimension: self.dim.id(),
                kind,
                reason,
                pos: at,
                spawner,
                difficulty: &mut heard,
                spawn_cancelled: &mut spawn_cancelled,
                mob,
                edits,
                group: &mut native_group,
                cancel: &mut skip,
            });
        });
        if native_group != given {
            *group = native_group
                .as_ref()
                .and_then(super::native_unspawned_mob::spawn_group);
        }
        if spawn_cancelled {
            return (Finalized::Cancelled, difficulty);
        }
        if skip {
            return (Finalized::Skipped, difficulty);
        }
        (Finalized::Done, heard.into())
    }
    /// `ServerLevel.getCurrentDifficultyAt` in the level in place.
    pub(super) fn local_difficulty(&self, at: [f64; 3]) -> spawning::LocalDifficulty {
        let moon = self.moon_brightness_at(&self.world, self.dim, at);
        self.local_difficulty_with_moon(at, moon)
    }
    /// [`Self::local_difficulty`] with its moon brightness already sampled (it
    /// depends only on the loaded chunk's biome at `at`, the clocks and the
    /// weather, so a caller sampling many positions of one tick can reuse it
    /// per biome).
    pub(super) fn local_difficulty_with_moon(
        &self,
        at: [f64; 3],
        moon: Option<f32>,
    ) -> spawning::LocalDifficulty {
        let dimension = self.dimension_type();
        local_difficulty_in(
            &self.world,
            dimension,
            at,
            self.named_clock_time("minecraft:overworld"),
            moon,
        )
    }
    /// `ServerLevel.getMoonBrightness(at)` in `world` of the level `dimension`: the
    /// `visual/moon_phase` environment attribute sampled at `at` (a timeline
    /// track reads the clock it names, a biome layer the biome stored there),
    /// through `MOON_BRIGHTNESS_PER_PHASE`. None where the chunk at `at` is
    /// not loaded, matching the difficulty's own gate. The environment is the
    /// level's own (a custom level's registered one, not the Overworld's for
    /// want of a dimension-type table) and the biome is read through the
    /// world's biome table, whose ids the chunks store.
    pub(in crate::game) fn moon_brightness_at(
        &self,
        world: &horizon_client::world::World,
        dimension: Dim,
        at: [f64; 3],
    ) -> Option<f32> {
        use horizon_world::dimension_type::MOON_BRIGHTNESS_PER_PHASE;
        use horizon_world::environment_attributes::Value;
        let (x, y, z) = (
            at[0].floor() as i32,
            at[1].floor() as i32,
            at[2].floor() as i32,
        );
        let chunk = world.chunks.get(&(x >> 4, z >> 4))?;
        let info = world_biomes!(self).get(chunk.biome(x, y, z));
        let (environment, _, _) = self.level_environment_in(world, dimension);
        let attributes = environment.biome(&info.name).unwrap_or(&info.attributes);
        let weather = if std::ptr::eq(world, &self.world) {
            self.weather_levels(1.0)
        } else {
            (0.0, 0.0)
        };
        let value = environment.value_at(
            "visual/moon_phase",
            &|name: &str| self.named_clock_time(name),
            weather,
            Some(attributes),
            Some(attributes),
        )?;
        // `MoonPhase.index` of the sampled name, `FULL_MOON` (0) for the
        // attribute's default and anything unrecognized.
        let phase = match &value {
            Value::Other(name) => match name.as_str() {
                Some("waning_gibbous") => 1,
                Some("third_quarter") => 2,
                Some("waning_crescent") => 3,
                Some("new_moon") => 4,
                Some("waxing_crescent") => 5,
                Some("first_quarter") => 6,
                Some("waxing_gibbous") => 7,
                _ => 0,
            },
            _ => 0,
        };
        Some(MOON_BRIGHTNESS_PER_PHASE[phase])
    }
    /// Generation's animals for the chunks generated since, once lit: chunk
    /// generation places them whether the level ticks or not.
    pub(super) fn spawn_fresh_chunks(&mut self) {
        if !self.world.chunks.has_fresh() {
            return;
        }
        let fresh: Vec<(i32, i32)> = self
            .world
            .chunks
            .fresh_keys_ordered()
            .into_iter()
            .filter(|k| self.world.chunks.get(k).is_some_and(|c| c.fresh && c.lit))
            .collect();
        for key in fresh {
            let spawn = (self.world.chunks.get(&key)).is_some_and(|c| !c.no_original_mobs);
            self.world.chunks.mutate_chunk(key, |c| {
                Arc::make_mut(c).fresh = false;
            });
            self.world.chunks.remove_fresh(&key);
            // A stand-in's saved chunk had its own, which are stored beside it: more would join
            // them on every visit.
            if spawn && !self.is_stand_in(key) {
                self.spawn_generation_creatures(key.0, key.1);
            }
        }
    }
    /// Advance every mob one tick, then apply their events.
    pub(super) fn tick_creatures(&mut self) -> Result<()> {
        // Hurts dealt since the last creature tick (explosions, commands, the
        // systems after it) teleport an enderman before it ticks, not in its AI step.
        self.settle_hurt_teleports()?;
        self.attack_ticks = self.attack_ticks.wrapping_add(1);
        self.refresh_gear_knockback_resistance();
        self.tick_leads();
        // Vanilla's spawning and raids run before ChunkMap.tick.
        use crate::game::region_profile::{Phase, lap};
        lap(Phase::Mobs);
        horizon_client::spans::time("tick_spawners", || self.tick_spawners());
        lap(Phase::Spawning);
        let ticked =
            horizon_client::spans::time("tick_creature_entities", || self.tick_creature_entities());
        self.dismount_underwater_mob_riders();
        ticked
    }
    /// `DistanceManager.inEntityTickingRange` in an entity-ticking chunk
    /// (block coordinates), from every player's tickets (`update_chunk_tickets`).
    pub(super) fn entity_ticking_area(&self) -> impl Fn(i32, i32) -> bool + use<> {
        let levels = self.tickets.levels();
        move |x, z| levels.entity_ticking_at(x, z)
    }
    /// `EntityTickList` membership (block coordinates): the chunk's loading
    /// status is entity ticking, whatever the simulation distance
    /// (`PersistentEntitySectionManager.startTicking`). `ServerLevel.tick` runs
    /// `checkDespawn` for every such entity before `inEntityTickingRange`
    /// decides whether it ticks, so past the simulation distance but inside
    /// the view distance a mob is only checked for despawning (#20587).
    pub(super) fn entity_tick_list_area(&self) -> impl Fn(i32, i32) -> bool + use<> {
        let levels = self.tickets.levels();
        move |x, z| levels.loaded_entity_ticking(x >> 4, z >> 4)
    }
    /// Clears per-tick pre-vehicle mob bookkeeping at the start of a level tick.
    pub(in crate::game) fn clear_pre_ticked_mobs(&mut self) {
        self.creatures.pre_ticked_mobs.clear();
        self.creatures.pre_ticked_ran.clear();
        self.creatures.boarded_after_pre_tick.clear();
        self.creatures.boarding_cooldown_done.clear();
        self.creatures.spawned_during_pre_tick.clear();
    }

    /// `ServerLevel.tickNonPassenger`: when a vehicle picks up a mob that
    /// already took its own turn earlier in this tick, that mob (and any mob
    /// passengers riding it) still gets a passenger turn under the vehicle in
    /// the same tick.
    pub(in crate::game) fn note_vehicle_picked_up_mob(&mut self, mob_id: u32, vehicle_id: u32) {
        if !self.creatures.pre_ticked_mobs.contains(&mob_id) {
            return;
        }
        let mut stack = vec![mob_id];
        while let Some(current) = stack.pop() {
            if self.creatures.pre_ticked_mobs.contains(&current)
                && self
                    .creatures
                    .boarded_after_pre_tick
                    .insert(current, vehicle_id)
                    .is_none()
            {
                for m in &self.mobs {
                    if !m.removed && m.extra.mount == Some(current) {
                        stack.push(m.id);
                    }
                }
            }
        }
    }

    /// Whether mob `mob_id` is still mounted (directly or via other mobs) on
    /// the live boat or minecart `vehicle_id`.
    fn mob_rides_live_vehicle(&self, mob_id: u32, vehicle_id: u32) -> bool {
        let live_vehicle = self.carts.iter().any(|c| c.id == vehicle_id)
            || self.boats.iter().any(|b| b.id == vehicle_id);
        if !live_vehicle {
            return false;
        }
        let mut current = mob_id;
        let mut seen = horizon_client::fast_hash::FxHashSet::default();
        while seen.insert(current) {
            let Some(mob) = self.mobs.iter().find(|m| m.id == current && !m.removed) else {
                return false;
            };
            let Some(mount) = mob.extra.mount else {
                return false;
            };
            if mount == vehicle_id {
                return true;
            }
            current = mount;
        }
        false
    }

    /// `ServerLevel.tick`: a mob that joined before a rideable boat or
    /// minecart takes its own non-passenger turn before that vehicle moves and
    /// can pick it up. If the vehicle then boards it, the mob remains eligible
    /// for its passenger turn in `tick_creature_entities`
    /// (`ServerLevel.tickNonPassenger`).
    pub(in crate::game) fn pre_tick_mobs_before_vehicle(
        &mut self,
        vehicle_id: u32,
        vehicle_join: horizon_client::join_seq::JoinSeq,
        search_box: Aabb,
        kind: PickupVehicle,
    ) -> Result<bool> {
        if self.remote.is_some() || self.mobs.is_empty() {
            return Ok(false);
        }
        let vehicle_turn = self.ordered.tick_key(vehicle_join);
        if self.mobs.min_join().is_none_or(|min| min >= vehicle_turn) {
            return Ok(false);
        }
        if self.vehicle_rides(vehicle_id) {
            return Ok(false);
        }
        let mut candidates = horizon_client::fast_hash::FxHashSet::default();
        self.mobs_meeting(search_box, |_, m, _| {
            if m.removed
                || !m.alive()
                || m.extra.mount.is_some()
                || self.creatures.pre_ticked_mobs.contains(&m.id)
                || self.creatures.spawned_during_pre_tick.contains(&m.id)
                || self.ordered.tick_key(m.join) >= vehicle_turn
            {
                return;
            }
            let eligible = match kind {
                PickupVehicle::Cart => {
                    horizon_gameplay::minecarts::offered_pickup(
                        m.pushable(),
                        m.species(),
                        m.alive(),
                    ) && horizon_gameplay::minecarts::pickup_instead_of_push(
                        m.species(),
                        false,
                        false,
                    ) && horizon_gameplay::minecarts::can_ride_cart(m.species(), 0)
                        && &*m.kind.id != "minecraft:player"
                }
                PickupVehicle::Boat => {
                    horizon_gameplay::minecarts::offered_pickup(
                        m.pushable(),
                        m.species(),
                        m.alive(),
                    ) && super::boat_passengers::species_can_ride(m.species())
                        && m.width() < super::boats::WIDTH as f32
                        && !self.entity_type_is("minecraft:cannot_be_pushed_onto_boats", &m.kind.id)
                }
            };
            if eligible {
                candidates.insert(m.id);
            }
        });
        if candidates.is_empty() {
            return Ok(false);
        }
        // `ServerLevel.tickNonPassenger`: each root mob's own passengers tick
        // inside its turn. Collect every live mob descendant with a cycle guard.
        let mut stack: Vec<u32> = candidates.iter().copied().collect();
        while let Some(parent) = stack.pop() {
            for m in &self.mobs {
                if !m.removed && m.extra.mount == Some(parent) && candidates.insert(m.id) {
                    stack.push(m.id);
                }
            }
        }
        let before_ids: horizon_client::fast_hash::FxHashSet<u32> =
            self.mobs.iter().map(|m| m.id).collect();
        self.vehicles_ticking(false);
        let result = (|| -> Result<horizon_client::fast_hash::FxHashSet<u32>> {
            self.settle_hurt_teleports()?;
            self.refresh_gear_knockback_resistance();
            let empty = horizon_client::fast_hash::FxHashSet::default();
            Ok(self
                .run_mob_tick_pass(MobTickFilter::Only(&candidates), false, &empty, &empty)?
                .unwrap_or_default())
        })();
        self.vehicles_ticking(true);
        for m in &self.mobs {
            if !before_ids.contains(&m.id) {
                self.creatures.spawned_during_pre_tick.insert(m.id);
            }
        }
        let ran = result?;
        self.creatures
            .pre_ticked_mobs
            .extend(candidates.iter().copied());
        self.creatures.pre_ticked_ran.extend(ran);
        Ok(true)
    }

    /// The entity phase of `tick_creatures`: every mob's tick, deaths, and the
    /// projectiles and effects that follow from them.
    pub(super) fn tick_creature_entities(&mut self) -> Result<()> {
        let pre_ticked_mobs = std::mem::take(&mut self.creatures.pre_ticked_mobs);
        let pre_ticked_ran = std::mem::take(&mut self.creatures.pre_ticked_ran);
        let boarded_after_pre_tick = std::mem::take(&mut self.creatures.boarded_after_pre_tick);
        let spawned_during_pre_tick = std::mem::take(&mut self.creatures.spawned_during_pre_tick);
        self.creatures.boarding_cooldown_done.clear();
        let mut skip_mobs = horizon_client::fast_hash::FxHashSet::default();
        for id in pre_ticked_mobs {
            let still_boarded = boarded_after_pre_tick
                .get(&id)
                .is_some_and(|&vehicle_id| self.mob_rides_live_vehicle(id, vehicle_id));
            if !still_boarded {
                skip_mobs.insert(id);
            }
        }
        for id in spawned_during_pre_tick {
            if !boarded_after_pre_tick.contains_key(&id) {
                skip_mobs.insert(id);
            }
        }
        let filter = if skip_mobs.is_empty() {
            MobTickFilter::All
        } else {
            MobTickFilter::Skip(&skip_mobs)
        };
        let _ = self.run_mob_tick_pass(filter, true, &pre_ticked_ran, &skip_mobs)?;
        Ok(())
    }

    fn run_mob_tick_pass(
        &mut self,
        filter: MobTickFilter<'_>,
        main_pass: bool,
        pre_ticked_ran: &horizon_client::fast_hash::FxHashSet<u32>,
        skip_mobs: &horizon_client::fast_hash::FxHashSet<u32>,
    ) -> Result<Option<horizon_client::fast_hash::FxHashSet<u32>>> {
        // Its steps as spans for `horizon-report` (nothing is read while spans are off).
        let mut laps = horizon_client::spans::laps();
        let blocked = self.mobs_below_off_level();
        // `ServerLevel.tickPassenger`: a mounted mob ticks only inside its
        // vehicle's tick. A passenger a piston pushed into a ticking chunk
        // while its vehicle stayed lazy does not tick on its own (it would
        // fall under gravity away from the vehicle it still rides).
        let lazy_passengers = {
            let none_ticked: horizon_client::fast_hash::FxHashSet<u32> = Default::default();
            self.lazy_vehicle_passengers(&none_ticked)
        };
        let level_id = self.dim.id();
        if let Some(pending) = self.creatures.pending.get_mut(level_id)
            && (pending.refusal_logged || pending.retained_passes >= MAX_PENDING_MOB_PASSES)
        {
            if !main_pass {
                return Ok(Some(Default::default()));
            }
            if !pending.refusal_logged {
                log::warn!(
                    "Refusing mob production in {level_id}: {} retained producer passes (limit {MAX_PENDING_MOB_PASSES}); draining before retry",
                    pending.retained_passes
                );
                pending.refusal_logged = true;
            }
            // No new producer work until the backlog drains. Unrelated projectile
            // phases still advance; mob-specific follow-up must not reuse old ticks.
            self.creatures.ticked.clear();
            let primable = self.sulfur_cubes_adopted_explosive();
            self.deliver_pending_mob_actions(level_id)?;
            self.finish_creature_entities(&mut laps, &primable)?;
            return Ok(None);
        }
        // `EntityEvent.Size` for the sizes that changed outside the mob ticks (spawns,
        // commands, a player's interaction), before the ticks move by them.
        self.native_mob_sizes();
        // Resolve saved attacker UUIDs and restore saved player credit
        // before anything reads them — a loaded mob already dead at the
        // start of this pass takes its killer from the credit map in
        // `mob_died` below.
        self.resolve_last_hurt_by_refs();
        // LivingEntity.die runs when the killing blow lands: mobs killed
        // since the last tick (by the player, explosions...) die first.
        let killed: Vec<Mob> = self
            .mobs
            .iter()
            .filter(|m| {
                (main_pass || filter.includes(m.id))
                    && !m.alive()
                    && !m.removed
                    && !self.died.contains(&m.id)
            })
            .cloned()
            .collect();
        for m in killed {
            self.died.insert(m.id);
            self.mob_died(&m);
        }
        // Their victims have been looted and mourned: no charged creeper is
        // waiting any more.
        // Resolve saved anger UUIDs before the mobs run baseTick.
        self.resolve_angry_at_refs();
        if main_pass {
            self.combat.charged_exploders.clear();
            self.combat.exploded.clear();
            self.combat.exploded_kinds.clear();
        }
        // EntityTickEvent.Pre for the mobs about to tick, before the loop holds them.
        let mut round = self.native_tick_round();
        if round.listening() || mod_api::__private::listened(mod_api::HookId::CanContinueSleeping) {
            let ticking = self.entity_ticking_area();
            let mut i = 0;
            while let Some(m) = self.mobs.get(i) {
                let (x, z) = (m.position.x.floor() as i32, m.position.z.floor() as i32);
                if filter.includes(m.id)
                    && !blocked.contains(&m.id)
                    && !lazy_passengers.contains(&m.id)
                    && self.world.loaded(x, z)
                    && ticking(x, z)
                {
                    if round.each(&m.kind.id) {
                        i += 1;
                        continue;
                    }
                    let (id, kind) = (m.id, super::native_ticks::TickKind::Mob(m.kind.clone()));
                    if self.native_tick_pre_batch(&mut round, id, kind) {
                        self.sync_sleeping_mob(i);
                    }
                }
                i += 1;
            }
        }
        // LivingEntity.baseTick's enchantment effects (Frost Walker, Soul Speed) of
        // what the mobs wear, from where their last move left them: not for a mob whose
        // tick a mod canceled.
        self.mob_location_effects(&round, &lazy_passengers, filter);
        self.init_sulfur_attribute_maps();
        let uuid = self.level.player_uuid;
        // A cloud's mob doses go just before the first mob that joined after it
        // (`potions/cloud_tick.rs`), so the walk is in join order.
        self.order_mobs_for_cloud_doses();
        // LivingEntity.isPushable reads onClimbable live; a mob's cached one
        // is only refreshed by its own push step, so one that has not ticked
        // yet (the first tick after a load, a fresh spawn) or has moved since
        // would be pushed out of a ladder or scaffolding. Refreshed here, from
        // where each mob stands now, before the snapshot others push it by.
        // Only a mob that ticks, or stands within a chunk of one that does, can
        // be pushed or read this tick; the rest keep theirs until they come in
        // reach, so their idle chunks are not read every tick.
        // Also refresh the entity-ticking gate for every mob before snapshotting.
        let mut climbing = std::mem::take(&mut self.creatures.climb_buf);
        climbing.clear();
        if !self.mobs.is_empty() {
            let w = self.mob_world_base(&[]);
            let levels = self.tickets.levels();
            let near = |x: i32, z: i32| {
                (-1..=1).any(|dx| (-1..=1).any(|dz| levels.entity_ticking(x + dx, z + dz)))
            };
            climbing.extend(self.mobs.iter().map(|m| {
                let (x, z) = (
                    m.position.x.floor() as i32 >> 4,
                    m.position.z.floor() as i32 >> 4,
                );
                near(x, z).then(|| m.on_climbable(&w))
            }));
        }
        let ticking = self.entity_ticking_area();
        for (m, &climbing) in self.mobs.iter_mut().zip(climbing.iter()) {
            if let Some(climbing) = climbing {
                m.on_climbable = climbing;
            }
            m.entity_ticking = ticking(m.position.x.floor() as i32, m.position.z.floor() as i32);
        }
        self.creatures.climb_buf = climbing;
        let mut snapshot = std::mem::take(&mut self.creatures.seen_buf);
        snapshot.extend(self.mobs.iter().map(|m| seen(m, uuid, self.items())));
        let mut events = std::mem::take(&mut self.creatures.event_buf);
        events.clear();
        let passenger_objects = self.retained_passenger_snapshot(uuid);
        let mut pending = self.creatures.pending.remove(level_id).unwrap_or_default();
        let primable = self.sulfur_cubes_adopted_explosive();
        let mut mobs = self.mobs.lift();
        #[cfg(test)]
        super::entity::taken_pass_tests::after_take(self);
        // The clouds whose doses wait for their place in the mob loop, out of the level
        // while the mobs tick (`potions/cloud_tick.rs`).
        let mut doses = self.take_cloud_doses();
        let mut dead = Vec::new();
        let mut corpses = Vec::new();
        let mut died = std::mem::take(&mut self.died);
        let saved_ticked = (!main_pass).then(|| std::mem::take(&mut self.creatures.ticked));
        let mut ticked = if main_pass {
            let mut t = std::mem::take(&mut self.creatures.ticked);
            t.clear();
            t
        } else {
            horizon_client::fast_hash::FxHashSet::default()
        };
        // With guests on, each mob sees its nearest player (game/network/lan_mobs.rs).
        let mut guests = self.lan_guest_views();
        // What stands in a guest's slot while a mob holds that guest's view for
        // its tick (see `lent` below).
        let mut spare = guests.first().map(|g| g.1.clone());
        let mut bindings = match self.lan.as_mut() {
            Some(host) => std::mem::take(&mut host.mob_players),
            _ => Default::default(),
        };
        // The guests' entity ids by connection, for the shulker bullets fired
        // at the guest a mob sees.
        let mut guest_ids: Vec<(u32, u32)> = match self.lan.as_ref() {
            Some(host) if !guests.is_empty() => host
                .hub
                .guests
                .iter()
                .map(|g| (g.conn, g.entity_id as u32))
                .collect(),
            _ => Vec::new(),
        };
        let mut guest_events = Vec::new();
        let mut player_credit = std::mem::take(&mut self.last_hurt_by_player);
        // The block writes since the last tick: mobs re-path around them.
        // Filtered pre-passes restore `path_writes` (including any writes
        // appended across callback yields) back into `self.world.path_writes`
        // once the pass completes so untouched mobs see them in the main pass.
        let mut path_writes = std::mem::take(self.world.path_writes.get_or_insert_default());
        // The mobs whose bodies go this tick: (id, feet, width, height, split).
        // 🤖 Agent: the last field is the grown slime, magma cube or sulfur
        // cube the body leaves behind (`AbstractCubeMob.remove`), captured as
        // the body goes because it has left the list by the time it splits.
        let mut gone = Vec::new();
        // The level's random and attachments, lent to the mobs (brain behaviours draw from
        // the random, and a hit's damage hooks get both) and taken back after their ticks.
        let lent = horizon_client::health::LentLevel::take(&mut self.world);
        let (lent, dispatch_panic) = self.tick_borrowed_creatures(borrowed_tick::BorrowedMobTick {
            mobs: &mut mobs,
            doses: &mut doses,
            snapshot: &mut snapshot,
            passenger_objects: &passenger_objects,
            blocked: &blocked,
            lazy_passengers: &lazy_passengers,
            filter,
            events: &mut events,
            pushes: &mut pending.pushes,
            dead: &mut dead,
            corpses: &mut corpses,
            died: &mut died,
            ticked: &mut ticked,
            guests: &mut guests,
            spare: &mut spare,
            bindings: &mut bindings,
            guest_ids: &mut guest_ids,
            guest_events: &mut guest_events,
            player_credit: &mut player_credit,
            path_writes: &mut path_writes,
            gone: &mut gone,
            lent,
            laps: &mut laps,
            uuid,
            level_id,
            round: &mut round,
        });
        if dispatch_panic.is_some() {
            // The aborted pass never applies retention, including previously
            // finished despawn answers. Do not carry those into the retry.
            for m in &mut mobs {
                m.despawn = mod_api::Despawn::default();
            }
        }
        lent.give_back(&mut self.world);
        self.last_hurt_by_player = player_credit;
        if let Some(host) = self.lan.as_mut()
            && (!guests.is_empty() || !bindings.is_empty())
        {
            // A set: a scan of every mob for each binding is quadratic, and a
            // server's loaded mobs run into the thousands.
            let live: horizon_client::fast_hash::FxHashSet<u32> =
                mobs.iter().map(|m| m.id).collect();
            bindings.retain(|id, _| live.contains(id));
            host.mob_players = bindings;
        }
        // The mobs added during the tick (into the emptied `self.mobs`) go after the ticked ones,
        // as `EntityTickList.add` puts a new entity at the end of its linked map: they tick after
        // them next tick too (`RestoreOrder::SurvivorsFirst`).
        self.mobs
            .restore(mobs, horizon_client::join_seq::RestoreOrder::SurvivorsFirst);
        if dispatch_panic.is_some() {
            // These death callbacks have not run, and the borrowed block writes
            // must still invalidate paths on the next attempted pass.
            for mob in &dead {
                died.remove(&mob.id);
            }
        }
        if dispatch_panic.is_some() || !main_pass {
            let later = std::mem::take(self.world.path_writes.get_or_insert_default());
            path_writes.extend(later);
            *self.world.path_writes.get_or_insert_default() = path_writes;
        }
        self.died = died;
        snapshot.clear();
        self.creatures.seen_buf = snapshot;
        let pre_ran = (!main_pass).then(|| ticked.clone());
        if main_pass && !pre_ticked_ran.is_empty() {
            for m in &self.mobs {
                if !m.removed && pre_ticked_ran.contains(&m.id) {
                    ticked.insert(m.id);
                }
            }
        }
        self.creatures.ticked = ticked;
        // Completed brain actions are never fed back into the producer pass.
        if !events.is_empty() || !guest_events.is_empty() {
            pending.batches.push_back(MobOutputBatch {
                normal: NormalMobActions::new(std::mem::take(&mut events)),
                guests: std::mem::take(&mut guest_events),
            });
        }
        // A successful producer can still be retained behind a failing consumer.
        // Count before any downstream callbacks; fully empty delivery resets it.
        pending.retained_passes += 1;
        if dispatch_panic.is_none() {
            // The successful final sweep consumed all pushes for surviving mobs.
            pending.pushes.clear();
        }
        // Committed before the dose tail: a callback in it can unwind, and the
        // retained output must not go with the local batch.
        self.creatures.pending.insert(level_id, pending);
        self.creatures.event_buf = events;
        // The tail doses only of a pass that completed; the clouds go back
        // into the level either way (`finish_cloud_doses` / `return_cloud_doses`).
        if main_pass {
            self.finish_cloud_doses(doses, &mut dead, dispatch_panic.is_none());
        } else {
            self.return_cloud_doses(doses);
        }
        if let Some(payload) = dispatch_panic {
            if let Some(saved) = saved_ticked {
                self.creatures.ticked = saved;
            }
            // Restoration may itself panic and replace this payload; a second
            // destructor panic may abort. panic=abort cannot recover at all.
            std::panic::resume_unwind(payload);
        }
        self.native_tick_post_batch(round);
        // ... and entity event 60 goes out as it is: the poof.
        // 🤖 Agent: the split follows the poof, as `LivingEntity.tickDeath`
        // broadcasts event 60 before it calls `remove`.
        for (id, at, width, height, split) in gone {
            self.last_hurt_by_player.remove(&id);
            let at = [at.x, at.y, at.z];
            self.lan_entity_event(id as i32, 60, at);
            self.death_poof(at, width, height);
            if let Some(m) = split {
                self.split_dead_cube(m);
            }
        }
        laps.lap("creature_retain");
        if main_pass {
            if !skip_mobs.is_empty() && !pre_ticked_ran.is_empty() {
                self.creatures.boarding_cooldown_done.extend(
                    skip_mobs
                        .iter()
                        .copied()
                        .filter(|id| pre_ticked_ran.contains(id)),
                );
            }
            self.sync_riders();
            self.creatures.boarding_cooldown_done.clear();
            self.tick_skeleton_traps();
            self.guardian_bubbles();
            self.villager_reputation_tick();
            self.villager_item_sense();
            self.villager_pickups();
            laps.lap("creature_villagers");
        } else if let Some(ran) = pre_ran.as_ref() {
            for m in &mut self.mobs {
                if ran.contains(&m.id) && m.extra.boarding_cooldown > 0 {
                    m.extra.boarding_cooldown -= 1;
                }
            }
            // Seat any mob-on-mob descendants that pre-ticked with their root
            // mob, without touching boat/cart seats.
            if self
                .mobs
                .iter()
                .any(|m| filter.includes(m.id) && m.extra.mount.is_some())
            {
                let index: std::collections::HashMap<u32, usize> = self
                    .mobs
                    .iter()
                    .enumerate()
                    .map(|(i, m)| (m.id, i))
                    .collect();
                for _ in 0..3 {
                    for i in 0..self.mobs.len() {
                        let m = &self.mobs[i];
                        if filter.includes(m.id)
                            && m.extra.mount.is_some()
                            && !blocked.contains(&m.id)
                            && !lazy_passengers.contains(&m.id)
                        {
                            self.position_mob_rider(i, &index);
                        }
                    }
                }
            }
        }
        // A set, as for the bindings above: a scan of every mob for each dead
        // one is quadratic on mass death. `mob_died` can add or remove mobs,
        // so rebuild when its callback changes the list.
        // No death means no callback or membership lookup needs the live set.
        if !dead.is_empty() {
            let mut live: horizon_client::fast_hash::FxHashSet<u32> =
                self.mobs.iter().map(|m| m.id).collect();
            for m in dead {
                let before = self.mobs.len();
                self.mob_died(&m);
                if self.mobs.len() != before {
                    live = self.mobs.iter().map(|m| m.id).collect();
                }
                if !live.contains(&m.id) {
                    self.last_hurt_by_player.remove(&m.id);
                }
            }
        }
        let mut fuse_corpses = Vec::new();
        for mut m in corpses {
            // `SulfurCube.tickFuse` drops the lead before the discard; a
            // normal corpse's lead goes through `tick_leash` instead.
            if m.extra.fuse_discarded
                && let Some(holder) = m.extra.leash
            {
                let at = [m.position.x, m.position.y, m.position.z];
                let kind = super::native_hooks::mob_kind(&m);
                self.drop_fuse_discarded_leash(m.id, holder, at, &kind);
            }
            if m.extra.fuse_discarded {
                // Vanilla explodes before `triggerOnDeathMobEffects`: the
                // blast is queued in the pending batch below, so a fuse
                // cube's death effects run after its delivery, not here.
                fuse_corpses.push(m);
                continue;
            }
            let names: Vec<&'static str> = m
                .extra
                .effects
                .iter()
                .map(|e| e.id.trim_start_matches("minecraft:"))
                .collect();
            let bounds = m.bounds();
            self.effects_on_death(&names, bounds, m.silent, Some(m.id), Some(&mut m.random));
        }
        // The death effects run even when delivery fails after the blast
        // itself landed (the batch is retained and retried next tick, its
        // damage then turned away by invulnerability): the corpses are
        // consumed either way, and losing them would lose the effects.
        let delivery = self.deliver_pending_mob_actions(level_id);
        for mut m in fuse_corpses {
            let names: Vec<&'static str> = m
                .extra
                .effects
                .iter()
                .map(|e| e.id.trim_start_matches("minecraft:"))
                .collect();
            let bounds = m.bounds();
            self.effects_on_death(&names, bounds, m.silent, Some(m.id), Some(&mut m.random));
        }
        if let Some(saved) = saved_ticked {
            self.creatures.ticked = saved;
        }
        delivery?;
        if main_pass {
            self.finish_creature_entities(&mut laps, &primable)?;
            Ok(None)
        } else {
            self.drain_entity_inside();
            let mut queued = Vec::new();
            for m in &mut self.mobs {
                if filter.includes(m.id) {
                    queued.append(&mut m.outbox);
                }
            }
            self.handle_mob_events(queued)?;
            self.settle_hurt_teleports()?;
            self.native_mob_sizes();
            Ok(pre_ran)
        }
    }

    fn deliver_pending_mob_actions(&mut self, level_id: &'static str) -> Result<()> {
        let mut pending = self.creatures.pending.remove(level_id).unwrap_or_default();
        let delivery = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| -> Result<()> {
            while let Some(batch) = pending.batches.front_mut() {
                self.creatures.deferred_hits = true;
                let result = self.handle_mob_events_pending(&mut batch.normal);
                self.creatures.deferred_hits = false;
                result?;
                self.lan_guest_mob_events(&mut batch.guests);
                self.creatures.event_buf = pending
                    .batches
                    .pop_front()
                    .unwrap()
                    .normal
                    .root
                    .events
                    .into();
            }
            if !pending.pushes.is_empty() {
                for mob in &mut self.mobs {
                    horizon_client::mobs::apply_mob_pushes(mob, &mut pending.pushes);
                }
                // As in the producer's successful final sweep, removed targets
                // have no remaining owner to receive a push.
                pending.pushes.clear();
            }
            Ok(())
        }));
        if pending.batches.is_empty() && pending.pushes.is_empty() {
            pending.retained_passes = 0;
            pending.refusal_logged = false;
        }
        self.creatures.pending.insert(level_id, pending);
        match delivery {
            Ok(result) => result,
            Err(payload) => std::panic::resume_unwind(payload),
        }
    }

    fn finish_creature_entities(
        &mut self,
        laps: &mut horizon_client::spans::Laps,
        primable: &[(u32, i32)],
    ) -> Result<()> {
        self.drain_entity_inside();
        laps.lap("creature_events");
        // Carts held behind an earlier mob tick after it and before the
        // ordered entities that joined after them.
        self.tick_deferred_carts()?;
        self.ordered_before(super::ordered_tick::Batch::Projectiles)?;
        let late_cut = self.ordered.late_stand_cut();
        self.tick_projectiles_until(horizon_client::join_seq::JoinSeq::UNJOINED, late_cut, true)?;
        self.drain_entity_inside();
        self.tick_fangs();
        laps.lap("creature_projectiles");
        self.tick_allays();
        self.tick_pandas();
        self.tick_foxes();
        self.tick_dolphins();
        self.tick_mob_looting();
        self.tick_breeze_effects();
        self.tick_sniffer_effects();
        self.piglin_pickups();
        self.sulfur_cube_pickups();
        self.sulfur_cube_power_priming(primable);
        laps.lap("creature_systems");
        // Hurt and death sounds of damage dealt outside the mob ticks.
        let mut queued = Vec::new();
        for m in &mut self.mobs {
            queued.append(&mut m.outbox);
        }
        self.handle_mob_events(queued)?;
        // The enderman teleports those hurts asked for (`Enderman.hurtServer`).
        self.settle_hurt_teleports()?;
        laps.lap("creature_outbox");
        // And for the sizes the ticks changed (a pose, a baby grown, a scale).
        self.native_mob_sizes();
        // `ServerEntity.sendChanges` runs after every entity tick of the
        // tick (`ChunkMap.tick`), projectiles included: the dirty-effects
        // flag update (`LivingEntity.updateInvisibilityStatus`) lands here,
        // so a goal this tick still read the flag as of the last sync, and
        // an effect a splash potion applied in the projectile phase above
        // reaches the next tick's goals and this tick's sync packets.
        let items = world_items!(self);
        for m in &mut self.mobs {
            horizon_client::mobs::ai::update_data_before_sync(m);
            horizon_client::mobs::piglin::extract_admiration(m, items);
        }
        Ok(())
    }
    /// `LivingEntity.makePoofParticles` (entity event 60) about a mob's box.
    pub(super) fn death_poof(&mut self, at: [f64; 3], width: f64, height: f64) {
        let options = horizon_client::particles::ParticleOptions::simple(
            horizon_client::particles::ParticleType::Poof,
        );
        for _ in 0..20 {
            let r = self.particles.level_random();
            let xa = r.next_gaussian() * 0.02;
            let ya = r.next_gaussian() * 0.02;
            let za = r.next_gaussian() * 0.02;
            let x = at[0] + width * (2.0 * r.next_double() - 1.0) - xa * 10.0;
            let y = at[1] + height * r.next_double() - ya * 10.0;
            let z = at[2] + width * (2.0 * r.next_double() - 1.0) - za * 10.0;
            self.particles.add(&options, [x, y, z], [xa, ya, za]);
        }
    }
    /// LivingEntity.die / dropAllDeathLoot.
    pub(super) fn mob_died(&mut self, m: &Mob) {
        // The killing blow for the drop hooks.
        let source = (!mod_api::__private::mods().is_empty()).then(|| self.mob_damage_source(m));
        let killer = self
            .last_hurt_by_player
            .get(&m.id)
            .copied()
            .filter(|_| m.ai.last_hurt_by_player > 0)
            .and_then(|credit| self.resolve_player_credit(credit));
        if self.mob_death_canceled(m) {
            return;
        }
        // LivingEntity.die: a sleeper gets up, and its bed is free again.
        if let Some(bed) = horizon_client::mobs::villager::sleeping_pos(m) {
            self.wake_villager(m.id);
            // The body may be gone already.
            self.set_bed_occupied(bed, false);
        }
        // `LivingEntity.die` calls `stopUsingItem` before anything is dropped:
        // the synced use ends, with its interact-finish vibration.
        let using_off_hand = self
            .mobs
            .iter()
            .find(|body| body.id == m.id)
            .filter(|body| horizon_client::mobs::spear_use::is_using_item(body))
            .map(|body| body.extra.using_off_hand);
        if let Some(off_hand) = using_off_hand {
            // The use ends before the finish vibration (vanilla clears the
            // using flag first): a listener the vibration runs synchronously
            // must find no active use to release a second time.
            let stack = self.mob_hand_stack(m.id, off_hand);
            if let Some(body) = self.mobs.iter_mut().find(|body| body.id == m.id) {
                horizon_client::mobs::spear_use::stop_using_item(body);
            }
            if let Some(stack) = stack {
                self.mob_use_vibration(m.id, &stack, "minecraft:item_interact_finish");
            }
        }
        // `LivingEntity.die`: a named entity's death reaches the server log.
        if !m.removed && (m.custom_name.is_some() || m.custom_name_text.is_some()) {
            let message = self.mob_death_message(m, killer).plain();
            ::log::info!(
                "{}",
                crate::game::combat::named_death_line(m, &self.level.name, &message)
            );
        }
        // LivingEntity.die leaves `lastHurtByPlayer` intact while the body
        // stays in the world; it expires with the memory timer or body removal.
        // TamableAnimal.die, before the rest of LivingEntity.die.
        self.tell_owner_pet_died(m, killer);
        self.love_cause.remove(&m.id);
        let by_player = m.ai.last_hurt_by_player > 0;
        let mut dying = m.clone();
        // LivingEntity.die: the death is heard, and a sculk catalyst nearby
        // takes the experience (before the loot is dropped). It takes what
        // would drop, whoever killed the mob. Experience the catalyst takes is
        // never dropped, so living_experience_drop does not hear of it.
        self.sculk_mob_died(m);
        let mut catalyst_xp = 0;
        let consumed =
            self.catalyst_takes_experience([m.position.x, m.position.y, m.position.z], |_| {
                catalyst_xp = if horizon_client::mobs::drops::drops_experience(&dying) {
                    horizon_client::mobs::drops::base_experience(&mut dying).max(0) as u32
                } else {
                    0
                };
                catalyst_xp
            });
        // `SculkCatalystBlockEntity.CatalystListener.tryAwardItSpreadsAdvancement`:
        // with experience to take, KILL_MOB_NEAR_SCULK_CATALYST goes to the
        // mob's `getLastHurtByMob` only when that is a player. A tame wolf's
        // bite, or a mob's hit after a player's, names that mob there, so no
        // one gets it, though the player credit (`killer`) still takes the
        // kill. When a player hurt it last, that hit also set the credit.
        if consumed && catalyst_xp > 0 && m.ai.last_hurt_by == Some(Who::Player) {
            let who = match killer {
                Some(Some(conn)) if self.lan_acting == Some(conn) => {
                    Some(super::commands::Target::Player)
                }
                Some(Some(conn)) => Some(super::commands::Target::Guest(conn)),
                Some(None) if self.lan_acting.is_none() => Some(super::commands::Target::Player),
                _ => None,
            };
            if let Some(who) = who {
                self.for_player(who, |g| {
                    // CatalystListener: trigger(player, killedEntity, damageSource).
                    let view = g.mob_entity(m);
                    let blow = g.last_blow(m);
                    g.trigger_killed_as(
                        "minecraft:kill_mob_near_sculk_catalyst",
                        &view,
                        blow.as_ref(),
                    );
                });
            }
        }
        if let Some(killer) = killer {
            // Only the resolved player receives statistics and advancements.
            match killer {
                Some(conn) if self.lan_acting != Some(conn) => {
                    self.as_guest(conn, |g| g.credit_kill(m));
                }
                _ => self.credit_kill(m),
            }
        }
        // The body keeps its scores until it is removed (`ServerLevel.
        // EntityCallbacks.onDestroyed` → `Scoreboard.entityRemoved`, run by
        // `score_destroyed_entities`): LivingEntity.die does not reset them.
        // Raider.die's hero and Villager.tellWitnessesThatIWasMurdered go to
        // the causing entity, not the credited player: a tame wolf's kill is
        // neither its owner's heroism nor a murder by them, nor is a fall's.
        let slain_by_player = by_player && super::combat::killed_by_player(m);
        self.raider_died(m, slain_by_player, killer.flatten());
        self.villager_murdered(m, slain_by_player, killer.flatten());
        let pos = [m.position.x, m.position.y, m.position.z];
        let killer_entity = self.killer_loot_entity(killer.flatten());
        // LAST_DAMAGE_PLAYER only while the player is still in the world and
        // the hurt memory lasts (LivingEntity.dropFromLootTable). Experience
        // and equipment use the timer alone (dropExperience / playerKilled):
        // a guest who has left still counts.
        let player = killer
            .filter(|_| m.ai.last_hurt_by_player > 0)
            .and_then(|conn| self.killer_uuid(conn));
        if let Some(player) = player.filter(|_| m.extra.leash.is_some()) {
            self.lead_killers.insert(m.id, (player, self.dim));
        }
        self.drop_death_loot(
            &mut dying,
            player,
            m.ai.last_hurt_by_player > 0,
            killer_entity,
            consumed,
            pos,
            source,
        );
        self.finish_mob_death(m, &mut dying, source);
    }
    /// `AbstractCubeMob.remove`: split only as the dead body is removed.
    fn split_dead_cube(&mut self, mut dying: Mob) {
        if matches!(
            dying.species(),
            Species::Slime | Species::MagmaCube | Species::SulfurCube
        ) && dying.extra.size > 1
        {
            // AbstractCubeMob.remove: convert without spawn finalization.
            let drawn = horizon_client::mobs::cube::split_count(&mut dying);
            if drawn > 0 {
                let count = self.mob_split_count(&dying, drawn);
                // `AbstractCubeMob.remove` captures `getTeam()` into the
                // `ConversionParams` before the loop; `ConversionType.
                // convertCommon` adds each child to that team and takes the
                // parent out of it while it is still the parent's team.
                self.load_scoreboard();
                let dying_name = horizon_client::save::uuid_text(self.uuid_for(dying.id));
                let team = self
                    .score
                    .board
                    .players_team(&dying_name)
                    .map(|t| t.name.clone());
                for i in 0..count {
                    self.next_entity += 1;
                    let mut child =
                        Mob::new(self.next_entity, dying.kind.clone(), dying.position, 0.0);
                    horizon_client::mobs::cube::split_child(&mut dying, &mut child, i);
                    let mut child_name = None;
                    if let Some(team) = &team {
                        let name = horizon_client::save::uuid_text(self.uuid_for(child.id));
                        self.score.board.add_to_team(&name, team);
                        if self
                            .score
                            .board
                            .players_team(&dying_name)
                            .is_some_and(|t| &t.name == team)
                        {
                            self.score.board.remove_from_team(&dying_name);
                        }
                        child_name = Some(name);
                    }
                    let child_id = child.id;
                    // `SPLIT_ON_DEATH`'s convertCommon: each child keeps the
                    // parent's portal cooldown.
                    self.copy_portal_cooldown(dying.id, child_id);
                    self.mobs.push(child);
                    self.native_mobs_joined(self.mobs.len() - 1, false);
                    // A mod canceling the join takes the child back out and
                    // forgets its UUID, so the destroyed-entity cleanup can
                    // no longer find its team entry: drop it here instead.
                    if let Some(name) = child_name
                        && !self.mobs.iter().any(|m| m.id == child_id)
                    {
                        self.score.board.remove_from_team(&name);
                    }
                }
                // The children carry the parent's cooldown now; its own
                // portal entry goes with the parent.
                self.portals.level.entities.remove(&dying.id);
            }
        }
    }
    /// The killer's side of a mob's death: `ServerPlayer.awardKillScore`'s
    /// statistics and scores, and the `player_killed_entity` trigger.
    fn credit_kill(&mut self, m: &Mob) {
        // Player.killedEntity: the killed statistic goes to the causing
        // entity, so a kill by a mob (a tame wolf credited to its owner)
        // leaves it out; ServerPlayer.awardKillScore counts the rest.
        if !killed_by_mob(m) {
            self.award_stat("killed", &m.kind.id, 1);
        }
        self.award_custom_stat("mob_kills", 1);
        self.score_player_killed(super::commands::Target::Mob(m.id));
        let view = self.mob_entity(m);
        let blow = self.last_blow(m);
        self.trigger_killed(&view, blow.as_ref());
    }
    /// The damage source a mob died to (`die`'s), its direct entity included when the mob
    /// recorded one ([`Mob::last_direct`]).
    fn last_blow(&self, m: &Mob) -> Option<horizon_client::advancements::DamageView> {
        let (d, _) = m.last_damage?;
        let mut view = self.damage_view(d);
        if let Some(direct) = &m.last_direct {
            match direct {
                // The source names the actual direct entity: it is the causing one only
                // when their types agree (`DamageSource.isDirect`).
                Some(kind) => {
                    let same = view.source.as_ref().is_some_and(|s| s.kind == *kind);
                    view.direct = if same {
                        view.source.clone()
                    } else {
                        Some(horizon_client::advancements::EntityView {
                            kind: kind.clone(),
                            position: d.from.unwrap_or_default(),
                            // `/damage … by` a projectile: the compound its attack lent.
                            nbt: m.last_direct_nbt.as_deref().cloned(),
                            ..Default::default()
                        })
                    };
                    view.is_direct = same;
                }
                // An explicit source with no direct entity.
                None => {
                    view.direct = None;
                    view.is_direct = view.source.is_none();
                }
            }
        }
        // KilledTrigger reads the projectile `die` was given as it hit: the one
        // behind `last_damage`, since kept on the mob.
        if m.last_direct.is_none()
            && projectile_entity(d.kind).is_some()
            && let Some(direct) = view.direct.as_mut()
        {
            direct.nbt = m.last_direct_nbt.as_deref().cloned();
        }
        Some(view)
    }
    /// A mob's damage source as advancement predicates see it: its type, the
    /// causing entity, and the projectile when one dealt it.
    pub(in crate::game) fn damage_view(
        &self,
        d: Damage,
    ) -> horizon_client::advancements::DamageView {
        let source = match d.attacker {
            // Its callers are KilledTrigger's: the source as their killing_blow sees it.
            Some(Who::Player) => Some(self.player_entity_for_any(&[
                "minecraft:player_killed_entity",
                "minecraft:kill_mob_near_sculk_catalyst",
            ])),
            Some(Who::Mob(id)) => self
                .mobs
                .iter()
                .find(|o| o.id == id)
                .map(|o| self.mob_entity(o)),
            None => None,
        };
        let projectile = projectile_entity(d.kind);
        let direct = match projectile {
            Some(kind) => Some(horizon_client::advancements::EntityView {
                kind: kind.into(),
                position: d.from.unwrap_or_default(),
                ..Default::default()
            }),
            None => source.clone(),
        };
        horizon_client::advancements::DamageView {
            kind: source_damage_type(d).to_owned(),
            // DamageSource.isDirect: the causing entity is the direct one.
            is_direct: projectile.is_none(),
            direct,
            source,
            ..Default::default()
        }
    }
    /// `dropAllDeathLoot` through `mobs::drops`: the entity loot table from the
    /// world's random sequence, equipment by drop chance, species extras and
    /// the experience orbs, spawned in order.
    /// The UUID of the player `last_hurt_by_player` keeps: the guest on
    /// connection `conn` (None once they left), else the player in place
    /// (None on a server, which has none of its own).
    /// The entity id of the player `killer_uuid` names for `conn`.
    pub(super) fn player_entity_id_by_connection(&self, conn: Option<u32>) -> Option<i32> {
        match conn {
            Some(conn) if self.lan_acting != Some(conn) => {
                Some(self.lan.as_ref()?.hub.guest(conn)?.entity_id)
            }
            Some(_) => Some(self.own_entity_id()),
            None if self.lan_acting.is_none() && self.player.is_some() => {
                Some(self.own_entity_id())
            }
            None => None,
        }
    }
    /// [`Self::player_entity_id_by_connection`] for the player who threw or shot something that
    /// lands in a guest's turn, where the host is set aside.
    pub(super) fn thrower_entity_id(&self, conn: Option<u32>) -> Option<i32> {
        self.player_entity_id_by_connection(conn).or_else(|| {
            let host = self.lan_outer_players.iter().find(|o| o.uuid.is_none())?;
            conn.is_none()
                .then(|| host.player.as_ref().map(|p| p.entity_id))?
        })
    }
    fn killer_uuid(&mut self, conn: Option<u32>) -> Option<u128> {
        match conn {
            // During that guest's own turn, the player in place has their UUID.
            Some(conn) if self.lan_acting != Some(conn) => {
                Some(self.lan.as_ref()?.hub.guest(conn)?.uuid)
            }
            Some(_) => Some(self.native_acting_id()),
            None if self.lan_acting.is_none() && self.player.is_some() => {
                Some(self.native_acting_id())
            }
            None => None,
        }
    }
    /// `LivingEntity.dropExperience`: the experience a dying mob or player is worth once
    /// the mods have had their say; 0 when they cancel it.
    pub(super) fn living_experience_drop(
        &mut self,
        entity: u32,
        kind: &str,
        attacker: Option<u128>,
        original: i32,
    ) -> i32 {
        let (mut amount, mut cancel) = (original, false);
        self.native_living_experience_drop(
            entity,
            kind,
            attacker,
            original,
            &mut amount,
            &mut cancel,
        );
        if cancel { 0 } else { amount.max(0) }
    }

    /// Adds the items a dying entity dropped to the level, each at its own
    /// position. `thrown` gives the motion and pickup delay of a stack (by its index)
    /// that is thrown; the others leave with their own random's motion and
    /// `setDefaultPickUpDelay`'s 10 ticks. With mods, they first hear the list
    /// (`native_living_drops`): edited or canceled.
    pub(super) fn drop_death_items(
        &mut self,
        dying: &DyingDrops<'_>,
        stacks: Vec<(ItemStack, [f64; 3], i32)>,
        mut thrown: impl FnMut(&mut Self, usize) -> Option<([f64; 3], u32)>,
    ) {
        let Some(source) = &dying.source else {
            for (i, (mut stack, position, age)) in stacks.into_iter().enumerate() {
                if let Some(mint) = &dying.mint {
                    mint.report(self, &mut stack, position);
                }
                let mut random = super::spill::prepare_item_random(None);
                random.state.age = age;
                let (motion, pickup_delay) = thrown(self, i).unwrap_or((random.velocity, 10));
                self.add_item_entity_prepared(
                    stack,
                    position,
                    Some(motion),
                    pickup_delay,
                    Some(random),
                );
            }
            return;
        };
        // Vanilla builds each item entity (and draws its motion) when it
        // collects the drop, before the event sees the list.
        let mut drops: Vec<super::spill::BlockItemDrop> = stacks
            .into_iter()
            .enumerate()
            .map(|(i, (stack, position, age))| {
                let random = super::spill::prepare_item_random(None);
                let (velocity, pickup_delay) = thrown(self, i).unwrap_or((random.velocity, 10));
                super::spill::BlockItemDrop {
                    random: Some(random),
                    stack,
                    position,
                    velocity,
                    pickup_delay,
                    state: super::spill::DropState {
                        age,
                        ..Default::default()
                    },
                }
            })
            .filter(|drop| drop.stack.count > 0 && &*drop.stack.item != "minecraft:air")
            .collect();
        let mut cancel = false;
        if mod_api::__private::listened(mod_api::HookId::LivingDrops)
            && let Ok(mut snapshots) = drops.try_into_api()
        {
            self.native_living_drops(mod_api::__private::LivingDropsCall {
                entity: dying.entity,
                kind: dying.kind,
                player: dying.player,
                source,
                recently_hit: dying.recently_hit,
                drops: &mut snapshots,
                cancel: &mut cancel,
            });
            if let Ok(mut next) =
                super::api_values::item_drops_into_engine(&snapshots, self.items())
            {
                for (drop, original) in next.iter_mut().zip(&drops) {
                    drop.random = original.random;
                }
                drops = next;
            } else {
                cancel = false;
            }
        }
        if cancel {
            return;
        }
        for mut drop in drops {
            if drop.stack.count > 0 && &*drop.stack.item != "minecraft:air" {
                if let Some(mint) = &dying.mint {
                    mint.report(self, &mut drop.stack, drop.position);
                }
                self.spawn_prepared_drop(drop);
            }
        }
    }
    /// Melee or ranged damage to another mob; whether the hit landed.
    pub(in crate::game) fn mob_hits_mob(
        &mut self,
        target: u32,
        amount: f32,
        mut source: Damage,
    ) -> bool {
        // A named kind read where no catalog was at hand (a mob spear's
        // `damage_type` component) carries no tags: take the catalog's. An
        // unregistered bare id is dropped by vanilla, so the stab falls
        // back to the spear's own damage source.
        if let horizon_client::mobs::DamageKind::Named(named) = source.kind {
            match horizon_client::mobs::NamedDamage::registered(
                &self.health_resources.damage,
                named.name,
            ) {
                Some(registered) => {
                    source.kind = horizon_client::mobs::DamageKind::Named(registered);
                }
                None if named.tags == 0 => {
                    source.kind = horizon_client::mobs::DamageKind::Spear;
                }
                None => {}
            }
        }
        if source.attacker_species.is_none()
            && let Some(Who::Mob(id)) = source.attacker
        {
            source.attacker_species = self.mobs.iter().find(|m| m.id == id).map(|m| m.species());
        }
        let mut killed = false;
        let mut hurt = false;
        let mut infested = Vec::new();
        let catch_up = self.catch_up_countdowns(source.attacker, target);
        let aim = self.attacker_aim(source.attacker);
        // So `living_knockback` sees who hit and what they hold.
        let attack = self.attack_of_who(source.attacker);
        if let Some(target_idx) = self.mobs.iter().position(|m| m.id == target) {
            let causing_mob_idx = match source.attacker {
                Some(Who::Mob(id)) if id != target => {
                    self.mobs.iter().position(|m| m.id == id && !m.removed)
                }
                _ => None,
            };
            let previous_invulnerable = self.mobs[target_idx].invulnerable;
            let hit = {
                let player_causer = matches!(source.attacker, Some(Who::Player))
                    .then(|| crate::game::entity::acting_player_body_of!(self))
                    .flatten();
                let level = horizon_client::health::DamageLevel::of(
                    &mut self.world,
                    self.pack.assets.registry,
                    Some(world_items!(self)),
                    Some(&self.pack.block_registries),
                    &self.damage_hooks,
                )
                .with_attributes(&self.motion.attributes)
                .with_epoch(self.native_lifecycle.epoch())
                .with_entity_attachments(&self.entity_attachments)
                .attacked_by(&attack);
                if let Some(att_idx) = causing_mob_idx
                    && let Ok([t, att]) = self.mobs.get_disjoint_mut([target_idx, att_idx])
                {
                    t.damage_aimed(
                        &mut level.with_causing(Some(horizon_client::health::LivingBody::Mob(att))),
                        amount,
                        source,
                        aim,
                    )
                } else {
                    self.mobs[target_idx].damage_aimed(
                        &mut level.with_causing(player_causer),
                        amount,
                        source,
                        aim,
                    )
                }
            };
            let t = &mut self.mobs[target_idx];
            hurt = hit;
            if hit && catch_up && t.invulnerable > previous_invulnerable {
                t.hurt_time = (t.hurt_time - 1).max(0);
                t.invulnerable = (t.invulnerable - 1).max(0);
            }
            if hit {
                killed = !t.alive();
                // The hurt or death sound the mob raised.
                let center = t.center();
                for event in std::mem::take(&mut t.outbox) {
                    match event {
                        MobEvent::Sound(s, _, volume, pitch) => {
                            self.audio.play(&full_id(s), Some(center), volume, pitch);
                        }
                        // Entity.playSound: where the event recorded it (the feet).
                        MobEvent::SourcedSound(s, sound_source, at, volume, pitch) => {
                            self.audio.play_on(
                                sound_source.index(),
                                &full_id(s),
                                Some(at),
                                volume,
                                pitch,
                            );
                        }
                        MobEvent::Infested { at, velocities } => infested.push((at, velocities)),
                        other => {
                            // Left for the end of the tick.
                            t.outbox.push(other);
                        }
                    }
                }
            }
        }
        self.settle_creaking_hurt(target);
        if hurt {
            self.resolve_player_responsible(target, source);
        }
        for (at, velocities) in infested {
            self.spawn_infested(at, velocities);
        }
        if hurt
            && let Some(Who::Mob(attacker)) = source.attacker
            && let Some(m) = self
                .mobs
                .iter()
                .find(|m| m.id == attacker && m.species() == Species::Axolotl)
        {
            self.audio.play(
                "minecraft:entity.axolotl.attack",
                Some([m.position.x, m.position.y, m.position.z]),
                1.0,
                1.0,
            );
        }
        if killed && let Some(Who::Mob(killer)) = source.attacker {
            self.zombie_killed(killer, target);
        }
        hurt
    }
    /// `LivingEntity.resolvePlayerResponsibleForDamage` after `source` hurt a
    /// mob: a tame wolf's hit is its owner's (`setLastHurtByPlayer(uuid, 100)`),
    /// so the kill drops experience and player-only loot and the owner, when
    /// in the world, gets the credit (`getKillCredit`); a tame wolf without an
    /// owner clears it. A player's own hits are recorded where they land.
    pub(super) fn resolve_player_responsible(&mut self, victim: u32, source: Damage) {
        let Some(Who::Mob(attacker)) = source.attacker else {
            return;
        };
        let Some(owner) = self
            .mobs
            .iter()
            .find(|m| m.id == attacker && m.species() == Species::Wolf && m.extra.tame)
            .map(|m| m.extra.owner)
        else {
            return;
        };
        let Some(m) = self.mobs.iter_mut().find(|m| m.id == victim) else {
            return;
        };
        m.ai.last_hurt_by_player = if owner.is_some() { 100 } else { 0 };
        m.ai.last_hurt_by_player_ref = owner;
        match owner {
            Some(uuid) => self.last_hurt_by_player.insert(
                victim,
                super::combat::PlayerCredit(horizon_client::lan::playerdata::ints_uuid(uuid)),
            ),
            None => self.last_hurt_by_player.remove(&victim),
        };
    }
    /// Remember the acting player for a mob's `lastHurtByPlayer`.
    pub(super) fn remember_mob_player_credit(&mut self, victim: u32) {
        if let Some(uuid) = self.player_uuid_of(self.lan_acting) {
            if let Some(m) = self.mobs.iter_mut().find(|m| m.id == victim) {
                // `setLastHurtByPlayer(player, 100)`: the reference and its
                // memory time are set as one pair, not left to whichever
                // hurt resolve happened to run before this credit.
                m.ai.name_player_hit(uuid);
                m.ai.last_hurt_by_player = 100;
            }
            self.last_hurt_by_player.insert(
                victim,
                super::combat::PlayerCredit(horizon_client::lan::playerdata::ints_uuid(uuid)),
            );
            // The hit that just landed queues its attacker as a bare
            // `Who::Player`; stamp this player's UUID onto it now, before a
            // later hit by someone else replaces the victim-keyed credit
            // above. The reputation tick drains each hit against its own
            // stamped player (`Villager.setLastHurtByMob`).
            if let Some(m) = self
                .mobs
                .iter_mut()
                .find(|m| m.id == victim && m.species() == Species::Villager)
            {
                horizon_client::mobs::villager::ext_mut(m).stamp_pending_hurt_by_player(uuid);
            }
        }
    }

    /// Resolve `EntityReference.getEntity` across levels. None inside means
    /// the player in place; Some is a guest connection.
    pub(super) fn resolve_player_credit(
        &self,
        credit: super::combat::PlayerCredit,
    ) -> Option<Option<u32>> {
        let uuid = horizon_client::lan::playerdata::uuid_ints(credit.0);
        if self.player.is_some()
            && horizon_client::mobs::tame::owned_by(Some(uuid), self.acting_uuid())
        {
            return Some(self.lan_acting);
        }
        let uuid = horizon_client::lan::playerdata::ints_uuid(uuid);
        self.lan
            .iter()
            .flat_map(|h| h.hub.guests.iter())
            .find(|g| g.placed && g.uuid == uuid)
            .map(|g| Some(g.conn))
    }
    /// `LivingEntity.dropFromGiftLootTable`: the gift table from its random
    /// sequence with the mob as `this` (a chicken's egg depends on its
    /// variant); the loot data of the game's resources decides, and without it
    /// the items' table engine (no entity) rolls it. Whether anything dropped.
    fn drop_gift_loot(&mut self, mob: u32, table: &'static str, at: [f64; 3]) -> bool {
        use horizon_world::loot::EntityLootParams;
        let loot = self.server_loot.get();
        let this = self
            .mobs
            .iter()
            .find(|m| m.id == mob)
            .map(|m| self.mob_loot_entity(m));
        let origin = this.as_ref().and_then(|this| this.position).unwrap_or(at);
        let place = self.loot_place_at(origin, None);
        let stacks = horizon_world::loot::with_native_loot_place(place, || match (loot, this) {
            (Some(loot), Some(this)) if loot.has_table(table) => {
                let params = EntityLootParams {
                    origin: this.position,
                    this,
                    ..EntityLootParams::default()
                };
                let seed = self.level.seed;
                // LootContext.Builder.create: the level's random with no sequence.
                let rolled = match loot.random_sequence(table) {
                    Some(id) => loot.roll_entity(table, self.rand_sequences.get(id, seed), &params),
                    None => loot.roll_entity(table, &mut self.world.random, &params),
                };
                rolled
                    .iter()
                    .filter(|s| !s.is_empty())
                    .map(from_loot)
                    .collect()
            }
            _ => world_items!(self).loot_table(table, false, None, &mut self.world.random),
        });
        let dropped = !stacks.is_empty();
        for d in stacks {
            // The ItemEntity constructor's motion, from the entity's own
            // random (not the level's).
            self.spawn_item_own(d, at, 10);
        }
        dropped
    }
    /// Adds a projectile, giving it an id from the entity counter
    /// (`Entity.id`, the same counter as the rest) when it has none. Its id.
    pub(in crate::game) fn add_projectile(
        &mut self,
        mut p: horizon_client::projectiles::Projectile,
    ) -> u32 {
        if p.id == 0 {
            self.next_entity += 1;
            p.id = self.next_entity;
        }
        // The UUID its own random made, unless it already has one (a client
        // copy's from the spawn packet).
        if let Some(uuid) = p.uuid.take() {
            self.persist.uuids.get_or_insert_with(p.id, || uuid);
        }
        // Projectile.setOwner: the acting player's or the mob's UUID, which
        // its save keeps even once the owner is gone.
        if p.owner_uuid.is_none() {
            p.owner_uuid = match p.owner {
                Some(Who::Player) => Some(self.acting_player_uuid()),
                Some(Who::Mob(id)) => Some(self.uuid_for(id)),
                None => None,
            };
        }
        // `ShulkerBullet`'s target reference: `EntityReference.of(target)`,
        // the UUID its save keeps until a tick fails to resolve it (resolved
        // in `tick_projectiles_now`, where a miss latches it away). A loaded
        // bullet already carries the UUID it was saved with.
        if p.target_uuid.is_none()
            && let ProjectileKind::ShulkerBullet {
                target: Some(who), ..
            } = &p.kind
        {
            p.target_uuid = Some(match who {
                Who::Player => self.acting_player_uuid(),
                Who::Mob(id) => self.uuid_for(*id),
            });
        }
        let player = (p.owner == Some(Who::Player))
            .then(|| horizon_client::lan::playerdata::ints_uuid(self.acting_player_uuid()));
        let name = if player.is_some() {
            self.acting_player_name().to_owned()
        } else {
            String::new()
        };
        let (id, kind) = (p.id, p.entity_type());
        if let Some(a) = p.arrow.as_mut()
            && !p.stuck
        {
            a.spawn_pos = Some(p.position);
            a.spawn_velocity = Some(p.velocity);
            a.spawn_rot = Some((p.pitch, p.yaw));
        }
        self.insert_projectile(p);
        self.native_projectile_launch(player, &name, id, kind);
        id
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
            let actor = frame.actor;
            let broke = &mut frame.broke;
            match e {
                // The mob ticks' routing takes it out; one left over does nothing.
                MobEvent::SeePlayer { .. } => {}
                MobEvent::ForPlayer { conn, event } => {
                    let mut event = *event;
                    // An alert carries its player itself rather than running as a guest.
                    if let MobEvent::SetTarget {
                        target: Who::Player,
                        player,
                        ..
                    }
                    | MobEvent::PiglinAngerTarget {
                        target: Who::Player,
                        player,
                        ..
                    }
                    | MobEvent::PiglinUniversalAnger { player, .. } = &mut event
                    {
                        *player = conn;
                        self.handle_mob_events(vec![event])?;
                    // Projectiles are spawned in the world rather than run
                    // as a guest, but must retain the selected guest target.
                    } else if let Some(conn) = conn
                        && let MobEvent::Projectile(p) = &mut event
                        && let ProjectileKind::ShulkerBullet { target, .. } = &mut p.kind
                        && *target == Some(Who::Player)
                    {
                        *target = self.guest_identity(conn).map(|(_, id)| Who::Mob(id));
                        self.handle_mob_events(vec![event])?;
                    } else if let Some(conn) = conn {
                        if let Some(mob) = actor {
                            self.lan_guest_mob_events(&mut vec![(conn, mob, event)]);
                        } else {
                            // No nested block-break actor is in scope. A
                            // missing guest must not redirect to another player.
                            if let Some(result) =
                                self.as_guest(conn, |game| game.handle_mob_events(vec![event]))
                            {
                                result?;
                            }
                        }
                    } else {
                        self.handle_mob_events(vec![event])?;
                    }
                }
                MobEvent::BubbleColumnParticles { pos } => {
                    self.bubble_column_particles(BlockPos::new(pos[0], pos[1], pos[2]))
                }
                MobEvent::LandingDust {
                    state,
                    at,
                    count,
                    speed,
                } => self.landing_dust(state, Vec3::new(at[0], at[1], at[2]), count, speed),
                MobEvent::SquidCycle { mob, at } => self.lan_entity_event(mob as i32, 19, at),
                MobEvent::RabbitHop { mob, at } => self.lan_entity_event(mob as i32, 1, at),
                MobEvent::Drown { mob, at, bubbles } => self.mob_drown(mob, at, bubbles),
                MobEvent::PowderSnowParticle { at, velocity } => {
                    self.snowflake_particle(at, velocity);
                }
                MobEvent::SunProtectionWear { mob } => self.wear_sun_protection(mob),
                MobEvent::ArmorHurt {
                    mob,
                    amount,
                    source,
                } => self.hurt_mob_armor(mob, amount, &source),
                MobEvent::EquipmentBroke {
                    mob,
                    slot,
                    stack,
                    at,
                } => self.mob_equipment_broke(mob, slot, &stack, at),
                MobEvent::GliderWear { mob, slot } => self.wear_mob_glider(mob, slot),
                MobEvent::EntityEvent { mob, event, at } => {
                    // Ravager.roar (event 69 ends it): with the raw mob_griefing rule (not
                    // canEntityGrief), ROAR_TARGET_WITH_GRIEFING also takes the armor stands.
                    if event == 69
                        && self
                            .ui
                            .rules
                            .bool_at(horizon_client::gamerules::vanilla::MOB_GRIEFING)
                        && let Some(area) = self
                            .mobs
                            .iter()
                            .find(|m| m.id == mob && m.species() == Species::Ravager)
                            .map(|m| m.bounds().inflate(Vec3::new(4.0, 4.0, 4.0)))
                    {
                        self.roar_pushes_armor_stands(area, at);
                    }
                    self.lan_entity_event(mob as i32, event, at)
                }
                MobEvent::LevelParticles {
                    kind,
                    at,
                    spread,
                    speed,
                    count,
                } => {
                    if let Some(ty) = horizon_client::particles::ParticleType::from_name(kind) {
                        let options = horizon_client::particles::ParticleOptions::simple(ty);
                        self.particles
                            .send_particles(&options, at, spread, speed, count);
                        self.lan_level_particles(&options, at, spread, speed, count, None);
                    }
                }
                // The LAN packet has no item for a particle yet: the host's window only.
                MobEvent::ItemParticles {
                    item,
                    at,
                    spread,
                    speed,
                    count,
                } => {
                    let options =
                        self.item_particle(&horizon_client::items::ItemStack::new(item, 1));
                    self.particles
                        .send_particles(&options, at, spread, speed, count);
                }
                MobEvent::Sound(name, at, volume, pitch) => {
                    self.audio.play(&full_id(name), Some(at), volume, pitch)
                }
                MobEvent::SourcedSound(name, source, at, volume, pitch) => {
                    self.audio
                        .play_on(source.index(), &full_id(name), Some(at), volume, pitch)
                }
                MobEvent::ProfessionWorkSound(name, at, volume, pitch) => {
                    self.audio.play(&name, Some(at), volume, pitch)
                }
                MobEvent::LocalSound(name, at, volume, pitch) => {
                    self.audio
                        .play_unshared(&full_id(name), Some(at), volume, pitch)
                }
                MobEvent::BoundSound {
                    mob,
                    sound,
                    source,
                    at,
                    volume,
                    pitch,
                } => {
                    let name = full_id(sound);
                    let sound = LevelSound::new(&name, at, volume, pitch).in_source(source);
                    self.play_bound_sound(sound, mob, None);
                }
                MobEvent::LevelEventSound {
                    sound,
                    at,
                    volume,
                    spread,
                } => {
                    // WitherBoss.customServerAiStep: the spawn roar is global
                    // level event 1023 at the block position.
                    if sound == "entity.wither.spawn" {
                        let pos = at.map(|v| v.floor() as i32);
                        self.global_level_event(1023, pos, 0);
                    } else {
                        // The client's own level random: nothing drawn from the server's.
                        let mut r = horizon_core::random::LegacyRandom::new(
                            self.world.game_time.wrapping_mul(341_873_128_712),
                        );
                        let pitch = (r.next_float() - r.next_float()) * spread + 1.0;
                        self.audio.play(&full_id(sound), Some(at), volume, pitch)
                    }
                }
                MobEvent::LevelEventSoundUniform {
                    sound,
                    at,
                    volume,
                    scale,
                    base,
                } => {
                    // The client's own level random: nothing drawn from the server's.
                    let mut r = horizon_core::random::LegacyRandom::new(
                        self.world.game_time.wrapping_mul(341_873_128_712),
                    );
                    let pitch = r.next_float() * scale + base;
                    self.audio.play(&full_id(sound), Some(at), volume, pitch)
                }
                MobEvent::SoundId(name, at, volume, pitch) => {
                    self.audio.play(&name, Some(at), volume, pitch)
                }
                MobEvent::SourcedSoundId(name, source, at, volume, pitch) => {
                    self.audio
                        .play_on(source.index(), &full_id(&name), Some(at), volume, pitch)
                }
                MobEvent::GameEvent {
                    event, at, source, ..
                } if event == "minecraft:flap"
                    && self.mobs.iter().any(|m| {
                        m.id == source && matches!(m.species(), Species::Chicken | Species::Parrot)
                    }) =>
                {
                    let ctx = self.who_context(Some(Who::Mob(source)), None);
                    self.post_game_event(event, at, ctx);
                }
                // A mob's own `gameEvent(..)` calls: Armadillo.rollUp/rollOut's ENTITY_ACTION,
                // PRIME_FUSE, EAT, a fox's DRINK, the shulker's lid, an evoker's vexes
                // (ENTITY_PLACE), TELEPORT, EQUIP/UNEQUIP, updateFallFlying's ELYTRA_GLIDE,
                // a wandering trader's ITEM_INTERACT_START/FINISH around its drink.
                MobEvent::GameEvent {
                    event, at, source, ..
                } if matches!(
                    event,
                    "minecraft:entity_action"
                        | "minecraft:item_interact_start"
                        | "minecraft:item_interact_finish"
                        | "minecraft:prime_fuse"
                        | "minecraft:eat"
                        | "minecraft:drink"
                        | "minecraft:container_open"
                        | "minecraft:container_close"
                        | "minecraft:entity_place"
                        | "minecraft:teleport"
                        | "minecraft:equip"
                        | "minecraft:unequip"
                        | "minecraft:elytra_glide"
                ) =>
                {
                    let ctx = self.who_context(Some(Who::Mob(source)), None);
                    self.post_game_event(event, at, ctx);
                }
                MobEvent::GameEvent {
                    event: event @ ("minecraft:block_place" | "minecraft:block_destroy"),
                    at,
                    source,
                    state,
                } => {
                    let ctx = self.who_context(Some(Who::Mob(source)), Some(state));
                    self.post_game_event(event, at, ctx);
                }
                // `FarmlandBlock.turnToBaseBlock` and `TurtleEggBlock.decreaseEggs`:
                // the landing's own block change posts its game event, from the
                // mob that landed (`Context.of(entity, state)`) unless the block
                // destroyed itself under it (`Context.of(state)`).
                MobEvent::LandingGameEvent {
                    event,
                    at,
                    source,
                    state,
                } => {
                    let who = source.map(Who::Mob);
                    self.post_block_game_event(event, at, who, Some(state));
                }
                // The sculk layer tracks steps and bee/bat flaps itself
                // (`entity_motion_events`, `tick_mob_sculk_events`). Birds
                // above use their movement's flyDist/nextFlap threshold.
                MobEvent::GameEvent { .. } => {}
                MobEvent::AttackPlayer(amount, from, attacker, motion) => {
                    self.combat.melee_mob = Some(attacker);
                    // `Mob.doHurtTarget`: the held weapon's damage effects
                    // and attack bonus run over the base amount first.
                    let (amount, kind) = self.mob_melee_amount_on_player(attacker, amount, motion);
                    let snapshot = self.mob_weapon_snapshot(attacker);
                    self.combat.hit_landed = self.attack_hits_player(amount, from, &kind);
                    if self.combat.hit_landed
                        && let Some(snapshot) = snapshot
                    {
                        self.mob_weapon_post_attack_on_player(snapshot, &kind);
                    }
                }
                // Bee.doHurtTarget: a sting that hurt leaves the stinger in the
                // body, then the poison; the bee's own stinger, calm-down and
                // sound follow only then too.
                MobEvent::Sting {
                    target,
                    amount,
                    poison_ticks,
                    source,
                } => self.sting(target, amount, poison_ticks, source),
                MobEvent::AttackPlayerWithEffect {
                    attacker,
                    amount,
                    from,
                    effect,
                    ticks,
                    amplifier,
                    motion,
                } => {
                    self.combat.melee_mob = Some(attacker);
                    let (amount, kind) = self.mob_melee_amount_on_player(attacker, amount, motion);
                    let attacker = self.mob_weapon_snapshot(attacker);
                    self.combat.hit_landed = self.attack_hits_player(amount, from, &kind);
                    if self.combat.hit_landed {
                        if let Some(attacker) = attacker {
                            self.mob_weapon_post_attack_on_player(attacker, &kind);
                        }
                        self.give_player_effect(effect, ticks, amplifier);
                    }
                }
                MobEvent::DamagePlayer {
                    amount,
                    from,
                    kind,
                    attack,
                    wielder,
                } => {
                    self.combat.post_attack = attack;
                    let wielder = wielder.and_then(|id| self.mob_weapon_snapshot(id));
                    // The landed hit of this blow, as `AttackPlayer` records
                    // it: what follows it in the batch (`IgniteIfHit`, a
                    // spear stab's Fire Aspect, `RememberHurtTarget`) runs only
                    // if it hurt.
                    self.combat.hit_landed = self.mob_hits_player(amount, from, kind);
                    if self.combat.hit_landed
                        && let Some(wielder) = wielder
                    {
                        self.mob_weapon_post_attack_on_player(wielder, kind);
                    }
                }
                MobEvent::RememberHurtTarget {
                    attacker,
                    target,
                    require_damage,
                } => {
                    if !require_damage || self.combat.hit_landed {
                        let id = match target {
                            Who::Mob(id) => id,
                            Who::Player => self.own_entity_id() as u32,
                        };
                        self.set_mob_hurt_target(attacker, Some(id));
                    }
                }
                MobEvent::HitWrite(write) => self.apply_hit_write(*write),
                MobEvent::ElderCurse { mob, at, silent } => self.elder_curse(mob, at, silent),
                MobEvent::SetVelocity { target, velocity } => {
                    let v = Vec3::new(velocity[0], velocity[1], velocity[2]);
                    match target {
                        Who::Player => {
                            if let Some(p) = self.player.as_mut() {
                                p.velocity = v;
                            }
                        }
                        Who::Mob(id) => {
                            if let Some(m) = self.mobs.iter_mut().find(|m| m.id == id) {
                                m.velocity = v;
                            }
                        }
                    }
                }
                MobEvent::RemoveKilled { target } => {
                    // The bite that killed it ran `LivingEntity.die` (loot, such
                    // as a magma cube's froglight, and experience) before
                    // `eatEntity` removes it: a removed mob never reaches the
                    // next tick's deaths, so it dies here first.
                    if let Some(m) = self
                        .mobs
                        .iter()
                        .find(|m| m.id == target && !m.alive() && !m.removed)
                        .cloned()
                    {
                        if self.died.insert(target) {
                            self.mob_died(&m);
                        }
                        if let Some(m) = self.mobs.iter_mut().find(|m| m.id == target) {
                            m.removed = true;
                        }
                    }
                }
                MobEvent::Push { target, velocity } => {
                    let v = Vec3::new(velocity[0], velocity[1], velocity[2]);
                    match target {
                        Who::Player => {
                            if let Some(p) = self.player.as_mut() {
                                p.velocity = p.velocity.add_vector(v);
                            }
                        }
                        Who::Mob(id) => {
                            if let Some(m) = self.mobs.iter_mut().find(|m| m.id == id) {
                                m.velocity = m.velocity.add_vector(v);
                            }
                        }
                    }
                }
                MobEvent::Knockback {
                    target,
                    power,
                    x,
                    z,
                    source,
                    apply_blocking,
                } => match target {
                    // Ram knockback checks blocking independently of the hurt call.
                    Who::Player => self.mob_pushes_player(power, x, z, source, apply_blocking),
                    Who::Mob(id) => {
                        let attack = self.attack_of_who(source.attacker);
                        if let Some(m) = self.mobs.iter_mut().find(|m| m.id == id) {
                            let level = crate::game::entity::damage_level_of!(self, &attack);
                            m.knockback(level, power, x, z, &source, 0.0);
                        }
                    }
                },
                // `LivingEntity.causeExtraKnockback`, from `Mob.doHurtTarget`'s
                // `if (wasHurt)`: a blow a shield took whole, or one the hurt
                // cooldown refused, neither pushes nor slows the attacker.
                MobEvent::KnockbackIfHit {
                    attacker,
                    target,
                    power,
                    x,
                    z,
                    source,
                } => {
                    if self.combat.hit_landed {
                        self.handle_mob_events(vec![MobEvent::Knockback {
                            target,
                            power,
                            x,
                            z,
                            source,
                            apply_blocking: None,
                        }])?;
                        if let Some(m) = self.mobs.iter_mut().find(|m| m.id == attacker) {
                            m.velocity =
                                Vec3::new(m.velocity.x * 0.6, m.velocity.y, m.velocity.z * 0.6);
                        }
                    }
                }
                MobEvent::KnockbackArmorStand {
                    stand,
                    power,
                    x,
                    z,
                    source,
                } => {
                    let attack = self.attack_of_who(source.attacker);
                    let causing = match source.attacker {
                        Some(Who::Mob(id)) => id as i32,
                        _ => 0,
                    };
                    // `RamTarget.tick` pushes with `mobAttack`, not its hurt's source.
                    let hurt = horizon_client::health::HurtSource {
                        damage_type: "minecraft:mob_attack",
                        causing,
                        direct: causing,
                        position: None,
                    };
                    let mut knock = horizon_client::health::Knock {
                        strength: power,
                        x,
                        z,
                    };
                    let pushed = horizon_client::health::Hurting::ArmorStand(stand as i32, hurt);
                    let level = crate::game::entity::damage_level_of!(self, &attack);
                    // The short entry, as a mob's push (`knockback(power, x, z, source, damage)`).
                    let canceled = level.through_short_knockback(|level| {
                        level.knockback_canceled(pushed, &mut knock)
                    });
                    if !canceled {
                        self.knock_armor_stand(stand, knock);
                    }
                }
                MobEvent::LidPush {
                    shulker,
                    area,
                    delta,
                } => {
                    let (lid, delta) = (
                        Lid::Shulker(shulker),
                        Vec3::new(delta[0], delta[1], delta[2]),
                    );
                    // A client of a server pushes only its own player, as
                    // the shulker box's lid does.
                    if self.remote.is_some() {
                        self.lid_push_local(lid, area, delta);
                    } else {
                        self.lid_push(lid, area, delta);
                    }
                }
                MobEvent::Wololo { mob } => {
                    if let Some(m) = self.mobs.iter_mut().find(|m| m.id == mob) {
                        // DyeColor.RED.
                        m.extra.color = 14;
                    }
                }
                MobEvent::Fangs {
                    at,
                    yaw,
                    delay,
                    owner,
                } => self.add_fangs(at, yaw, delay, owner),
                MobEvent::Shoot(..) => {}
                MobEvent::ExplosionSource {
                    mob,
                    charged,
                    name,
                    in_water,
                    kind,
                    bounds,
                } => {
                    self.combat.explosion_source = Some(mob);
                    self.combat.explosion_source_bounds = Some(bounds);
                    self.combat.explosion_in_water = in_water;
                    // The creeper causes the blast's damage, but it is out of
                    // the mob list already: its name comes with the event.
                    self.combat.exploded.push((mob, name));
                    self.combat.exploded_kinds.push((mob, kind));
                    if charged {
                        self.combat.charged_exploders.push(mob);
                    }
                }
                MobEvent::LingeringCloud {
                    at,
                    effects,
                    hidden,
                    ambient,
                    color,
                } => {
                    self.spawn_creeper_cloud(at, effects, hidden, ambient, color);
                }
                MobEvent::Explode(at, radius, species, silent) => {
                    // The exploding mob causes the damage (Creeper.explodeCreeper).
                    let noted = self.combat.explosion_source.is_some();
                    let source_mob = self.combat.explosion_source.or_else(|| {
                        self.mobs
                            .iter()
                            .filter(|m| {
                                (m.position.x - at[0]).powi(2) + (m.position.z - at[2]).powi(2)
                                    < 1.0
                            })
                            .map(|m| m.id)
                            .next()
                    });
                    self.combat.explosion_source = source_mob;
                    self.combat.explosion_source_named = noted;
                    let portal_proof = species == Species::SulfurCube
                        && source_mob.is_some_and(|id| {
                            self.portals
                                .level
                                .entities
                                .get(&id)
                                .is_some_and(|p| p.cooldown > 0)
                        });
                    self.combat.explosion_cause = match species {
                        Species::Creeper => Some("minecraft:creeper"),
                        Species::Wither => Some("minecraft:wither"),
                        Species::SulfurCube => Some("minecraft:sulfur_cube"),
                        _ => None,
                    }
                    .map(|kind| horizon_client::advancements::EntityView {
                        kind: kind.into(),
                        position: at,
                        ..Default::default()
                    });
                    // Only a creeper or a wither empties the hives it blows up.
                    // The creeper is already gone from the list, so the event
                    // carries its kind. A sulfur cube's blast is TNT's.
                    let mut source =
                        super::explosion::ExplosionSource::default().with_silence(silent);
                    // `level.explode(this, ...)`: the mob is the explode event's source.
                    if let Some(id) = source_mob {
                        // The bounds its `ExplosionSource` carried (the mob
                        // itself may be out of the list by now); a source
                        // found among the mobs still standing lends its own.
                        let source_bounds =
                            self.combat.explosion_source_bounds.take().or_else(|| {
                                self.mobs.iter().find(|m| m.id == id).map(|m| m.bounds())
                            });
                        source = source.with_event(crate::game::sculk::BlastEventSource {
                            exploding: noted,
                            source_bounds,
                            ..crate::game::sculk::BlastEventSource::of(
                                horizon_client_core::who::EventSource::Mob(id),
                            )
                        });
                    }
                    if let Some(id) = source_mob
                        && matches!(species, Species::Creeper | Species::Wither)
                    {
                        let kind = match species {
                            Species::Creeper => "minecraft:creeper",
                            _ => "minecraft:wither",
                        };
                        source = source.with_entity(id, kind);
                    }
                    let result = match species {
                        Species::Creeper | Species::Wither => self.with_hive_emptying_blast(|g| {
                            g.explode(source_mob, at, radius, source)
                        }),
                        Species::SulfurCube => self.explode_sulfur_cube(
                            source_mob,
                            at,
                            radius,
                            source.with_portal_proof(portal_proof),
                        ),
                        _ => self.explode(source_mob, at, radius, source),
                    };
                    self.combat.explosion_source = None;
                    self.combat.explosion_source_bounds = None;
                    self.combat.explosion_source_named = false;
                    self.combat.explosion_in_water = false;
                    self.combat.explosion_cause = None;
                    result?
                }
                MobEvent::AttackMob {
                    target,
                    amount,
                    source,
                    motion,
                } => {
                    // `Mob.doHurtTarget`: the held weapon's damage effects
                    // and attack bonus run over the base amount first.
                    let (amount, source) =
                        self.mob_weapon_damage_for_mob(source, target, amount, motion);
                    self.combat.hit_landed = self.mob_attacks_mob(target, amount, source);
                }
                MobEvent::StabPostAttack {
                    attacker,
                    target,
                    damage_type,
                } => {
                    // `LivingEntity.stabAttack`: doPostAttackEffects only
                    // when the stab dealt its damage. An unregistered
                    // `damage_type` id is dropped by vanilla, leaving the
                    // spear's own source.
                    if self.combat.hit_landed {
                        let damage_type = if self.health_resources.damage.id(damage_type).is_some()
                        {
                            damage_type
                        } else {
                            "minecraft:spear"
                        };
                        self.stab_post_attack(attacker, target, damage_type);
                    }
                }
                MobEvent::DamageMob {
                    target,
                    amount,
                    source,
                } => {
                    self.mob_hits_mob(target, amount, source);
                }
                MobEvent::AttackMobWithEffect {
                    target,
                    amount,
                    source,
                    effect,
                    ticks,
                    amplifier,
                    motion,
                } => {
                    // CaveSpider, Husk and WitherSkeleton.doHurtTarget: the
                    // effect sits inside the branch where the hit landed, and
                    // `LivingEntity.addEffect` takes a mob as well as a player.
                    let (amount, source) =
                        self.mob_weapon_damage_for_mob(source, target, amount, motion);
                    self.combat.hit_landed = self.mob_attacks_mob(target, amount, source);
                    if self.combat.hit_landed
                        && let Some(t) = self.mobs.iter_mut().find(|m| m.id == target)
                    {
                        t.add_effect(effect, ticks, amplifier);
                    }
                }
                MobEvent::CubeHurtPlayer { cube, amount, from } => {
                    // AbstractCubeMob.dealDamage: the attack sound (and its
                    // two pitch draws, made even for a silent cube, whose
                    // Entity.playSound is then skipped) only follows a hit
                    // that landed.
                    // AbstractCubeMob.dealDamage runs doPostAttackEffects.
                    self.combat.post_attack = true;
                    if self.hurt_player_from(
                        amount,
                        Some(from),
                        "minecraft:mob_attack",
                        Some(Some(cube)),
                        false,
                    ) && let Some(m) = self.mobs.iter_mut().find(|m| m.id == cube)
                    {
                        let pitch = (m.random.next_float() - m.random.next_float()) * 0.2 + 1.0;
                        let at = m.center();
                        if !m.silent {
                            self.handle_mob_events(vec![MobEvent::Sound(
                                "entity.slime.attack",
                                at,
                                1.0,
                                pitch,
                            )])?;
                        }
                    }
                }
                MobEvent::CubeHurtMob {
                    cube,
                    target,
                    amount,
                    source,
                } => {
                    // AbstractCubeMob.dealDamage: the attack sound (and its
                    // two pitch draws, made even for a silent cube, whose
                    // Entity.playSound is then skipped) only follows a hit
                    // that landed.
                    if self.mob_hits_mob(target, amount, source)
                        && let Some(m) = self.mobs.iter_mut().find(|m| m.id == cube)
                    {
                        let pitch = (m.random.next_float() - m.random.next_float()) * 0.2 + 1.0;
                        let at = m.center();
                        if !m.silent {
                            self.handle_mob_events(vec![MobEvent::Sound(
                                "entity.slime.attack",
                                at,
                                1.0,
                                pitch,
                            )])?;
                        }
                        self.mob_post_attack(
                            target,
                            source.attacker,
                            None,
                            Some(super::creatures::damage_type(source.kind, false)),
                        );
                    }
                }
                MobEvent::SonicBoom {
                    target,
                    attacker,
                    from,
                    direction,
                } => {
                    // SonicBoom: the push only follows a hit that landed, scaled
                    // by the target's KNOCKBACK_RESISTANCE.
                    let (hurt, resistance) = match target {
                        Who::Player => {
                            let hurt = self.mob_hits_player(10.0, from, "minecraft:sonic_boom");
                            let resistance = self.player.as_mut().map_or(0.0, |p| {
                                p.attribute("minecraft:knockback_resistance").unwrap_or(0.0)
                            });
                            (hurt, resistance)
                        }
                        Who::Mob(id) => {
                            let source = Damage {
                                kind: DamageKind::SonicBoom,
                                attacker: Some(Who::Mob(attacker)),
                                from: Some(from),
                                attacker_species: Some(Species::Warden),
                                direct: true,
                                direct_on_fire: false,
                            };
                            let hurt = self.mob_hits_mob(id, 10.0, source);
                            let resistance = self
                                .mobs
                                .iter()
                                .find(|m| m.id == id)
                                .map_or(0.0, super::lan_attributes::mob_knockback_resistance);
                            (hurt, resistance)
                        }
                    };
                    if hurt {
                        let horizontal = 2.5 * (1.0 - resistance);
                        let vertical = 0.5 * (1.0 - resistance);
                        let velocity = [
                            direction[0] * horizontal,
                            direction[1] * vertical,
                            direction[2] * horizontal,
                        ];
                        self.handle_mob_events(vec![MobEvent::Push { target, velocity }])?;
                    }
                }
                MobEvent::FinishAdmiring { mob } => self.finish_admiring(mob),
                MobEvent::Hiss { mob } => {
                    if let Some(m) = self.mobs.iter().find(|m| m.id == mob) {
                        let at = m.center();
                        let sound = horizon_client::mobs::finalize::variant_sound(m, "hiss")
                            .unwrap_or("entity.cat.hiss");
                        self.audio.play(&full_id(sound), Some(at), 1.0, 1.0);
                    }
                }
                MobEvent::Tamed { .. }
                | MobEvent::Buck { .. }
                | MobEvent::StabDismount { .. }
                | MobEvent::EjectPassengers { .. } => self.mount_event(&e),
                MobEvent::IronGolemHit {
                    target,
                    amount,
                    source,
                } => {
                    // IronGolem.doHurtTarget: the toss only follows a hit that
                    // landed, scaled by the target's KNOCKBACK_RESISTANCE.
                    let hurt = match target {
                        Who::Player => {
                            let from = source.from.unwrap_or_default();
                            self.attack_hits_player(amount, from, "minecraft:mob_attack")
                        }
                        Who::Mob(id) => self.mob_hits_mob(id, amount, source),
                    };
                    if self.combat.record_golem_hit {
                        self.combat.hit_landed = hurt;
                    }
                    if hurt {
                        let resistance = match target {
                            Who::Player => self.player.as_mut().map_or(0.0, |p| {
                                p.attribute("minecraft:knockback_resistance").unwrap_or(0.0)
                            }),
                            Who::Mob(id) => {
                                self.mobs.iter().find(|m| m.id == id).map_or(0.0, |m| {
                                    super::lan_attributes::mob_knockback_resistance(m)
                                })
                            }
                        };
                        let up = f64::from(0.4f32) * (1.0 - resistance).max(0.0);
                        match target {
                            Who::Player => {
                                if let Some(p) = self.player.as_mut() {
                                    p.velocity.y += up;
                                }
                            }
                            Who::Mob(id) => {
                                if let Some(m) = self.mobs.iter_mut().find(|m| m.id == id) {
                                    m.velocity.y += up;
                                }
                            }
                        }
                        if let Who::Mob(id) = target {
                            self.mob_post_attack(
                                id,
                                source.attacker,
                                None,
                                Some("minecraft:mob_attack"),
                            );
                        }
                    }
                }
                MobEvent::Bonemeal { mob, pos } => {
                    self.villager_bonemeal(mob, BlockPos::new(pos[0], pos[1], pos[2]));
                }
                MobEvent::RingBell { bell } => {
                    let pos = BlockPos::new(bell[0], bell[1], bell[2]);
                    let rang = self
                        .with_level(|b, level, ticks| b.bell_attempt_to_ring(level, ticks, pos));
                    if rang {
                        let _ = self.process_level_events();
                    }
                }
                MobEvent::ChestOpen { chest, open, mob } => self.golem_chest_open(chest, open, mob),
                MobEvent::ChestSlot { chest, slot, stack } => {
                    self.golem_chest_slot(chest, slot, stack)
                }
                MobEvent::BecomeStatue { mob } => self.golem_become_statue(mob),
                MobEvent::EnterHive { mob, hive } => self.bee_enter_hive(mob, hive),
                MobEvent::ParrotToShoulder { mob } => self.parrot_to_shoulder(mob),
                MobEvent::Infested { at, velocities } => self.spawn_infested(at, velocities),
                MobEvent::Gift { target, item } => self.receive_gift(target, item),
                MobEvent::HurtSelf { mob, kind, amount } => {
                    if let Some(m) = self.mobs.iter_mut().find(|m| m.id == mob) {
                        m.damage(
                            crate::game::entity::damage_level_of!(self, scoped),
                            amount,
                            horizon_client::mobs::Damage::of(kind),
                        );
                    }
                }
                MobEvent::SetTarget {
                    mob,
                    target,
                    player,
                } => {
                    // `alertOther(other, lastHurtByMob)` hands over the attacker itself: a
                    // player target is the one the alerting mob saw when it sent this, not
                    // the receiver's nearest, nor whom an earlier alert in the batch rebound
                    // the alerting mob to.
                    if !self.accepts_mob_alert(mob, target, player) {
                        continue;
                    }
                    let previous_angry = self.mobs.iter().find(|m| m.id == mob).and_then(|m| {
                        (m.extra.anger > 0)
                            .then_some(m.extra.piglin.angry_at)
                            .flatten()
                    });
                    let accepted = self.set_event_ai_target(mob, Some(target), player);
                    // `PiglinAi.setAngerTarget` where the recipient is a
                    // piglin or brute (see `apply_piglin_anger_target`).
                    self.apply_piglin_anger_target(mob, previous_angry, accepted);
                }
                MobEvent::PiglinAlertTarget(alert) => self.piglin_alert_target(alert),
                MobEvent::PiglinUniversalAnger {
                    mob,
                    piglins,
                    player,
                } => self.piglin_universal_anger(mob, &piglins, player),
                MobEvent::HoglinAttackTarget {
                    mob,
                    target,
                    player,
                } => self.hoglin_attack_target(mob, target, player),
                MobEvent::PiglinAngerTarget {
                    mob,
                    target,
                    player,
                } => self.piglin_anger_target(mob, target, player),
                MobEvent::PiglinHuntWait { mob } => {
                    if let Some(m) = self.mobs.iter_mut().find(|m| m.id == mob) {
                        horizon_client::mobs::piglin::dont_hunt_for_a_while(
                            m,
                            &mut self.world.random,
                        );
                    }
                }
                MobEvent::HuntHoglin { mob, target } => {
                    if self
                        .mobs
                        .iter()
                        .any(|m| m.id == mob && m.ai.target.is_none())
                    {
                        let player = self
                            .lan
                            .as_ref()
                            .and_then(|host| host.mob_players.get(&mob).copied())
                            .or(self.lan_acting);
                        if self.set_event_ai_target(mob, Some(Who::Mob(target)), player)
                            && let Some(at) = self.mobs.iter().position(|m| m.id == mob)
                            && let Some(who) = self.mobs[at].ai.target
                        {
                            // `StartHuntingHoglin`'s `broadcastAngerTarget`:
                            // the joined piglin is angry at the hoglin too.
                            // A listener may have redirected the hunt target
                            // (or cleared it, handled by the `who` above), so
                            // the anger follows the accepted target, as in
                            // the `SetTarget` arm.
                            let species = match who {
                                Who::Mob(id) => {
                                    self.mobs.iter().find(|m| m.id == id).map(|m| m.species())
                                }
                                Who::Player => None,
                            };
                            horizon_client::mobs::piglin::set_anger_target(
                                &mut self.mobs[at],
                                who,
                                (species == Some(Species::Hoglin))
                                    .then_some(&mut self.world.random),
                            );
                        }
                    }
                }
                MobEvent::Projectile(p) => self.launch_mob_projectile(p),
                MobEvent::BowShot {
                    mob,
                    weapon,
                    mut arrow,
                } => {
                    self.mob_bow_ammo(mob, &weapon, &mut arrow);
                    if let Some(state) = arrow.arrow.as_mut() {
                        state.fired_from_weapon = Some(weapon);
                        arrow.bonus.damage = 0.0;
                    }
                    self.launch_mob_projectile(arrow);
                }
                MobEvent::CrossbowShot { ammo, mut arrow } => {
                    if &*ammo.item == "minecraft:firework_rocket" {
                        // `CrossbowItem.createProjectile`: a rocket, from 0.15 under the eyes.
                        let mut at = arrow.position;
                        at.y -= f64::from(0.15f32) - 0.1;
                        self.launch_angled_rocket(at, &ammo, arrow.owner, |_| arrow.velocity);
                    } else {
                        Self::arrow_from_ammo(&ammo, &mut arrow);
                        self.launch_mob_projectile(arrow);
                    }
                }
                MobEvent::CrossbowLoad {
                    mob,
                    weapon,
                    at,
                    source,
                    pitch,
                } => {
                    if self.mob_crossbow_ammo(mob, &weapon) {
                        self.audio.play_on(
                            source.index(),
                            "minecraft:item.crossbow.loading_end",
                            Some(at),
                            1.0,
                            pitch,
                        );
                    }
                }
                MobEvent::Spawn(mut m) => {
                    self.next_entity += 1;
                    m.id = self.next_entity;
                    self.mobs.push(*m);
                    self.native_mobs_joined(self.mobs.len() - 1, false);
                }
                MobEvent::SpawnKind { kind, at, setup } => {
                    if let Some(id) = self.spawn_mob(
                        &kind,
                        at,
                        setup.persistent,
                        if setup.skip_finalize {
                            SpawnSite::Raw
                        } else {
                            SpawnSite::Finalizing(
                                horizon_client::mobs::spawn_rules::Reason::MobSummoned,
                            )
                        },
                    ) {
                        self.apply_setup(id, &setup);
                    }
                }
                MobEvent::Convert {
                    from,
                    kind,
                    params,
                    after,
                } => self.convert_event(&from, kind, params, after),
                MobEvent::ThrowItem {
                    mob,
                    stack,
                    at,
                    motion,
                    pickup_delay,
                } => {
                    // `thrownItem.setThrower(the mob)`.
                    if let Some(id) = self.spawn_item(stack, at, motion, pickup_delay) {
                        let thrower = self.mob_uuid(mob);
                        if let Some(thrown) = self.dropped_item_mut(id) {
                            thrown.thrower = Some(thrower);
                        }
                    }
                }
                MobEvent::DropStack { mob, stack, at } => {
                    self.native_entity_drop_item(mob, &stack.item, stack.count as i32, at);
                    self.spawn_item_own(stack, at, 10);
                }
                MobEvent::DropItem {
                    mob,
                    item,
                    count,
                    at,
                } => {
                    self.native_entity_drop_item(mob, &item, count as i32, at);
                    // The ItemEntity constructor's motion, from the entity's
                    // own random (not the level's), so spawnAtLocation drops
                    // (a fox's berries, a panda's held food, a goat's horn)
                    // land apart.
                    self.spawn_item_own(ItemStack::new_arc(item, count), at, 10);
                }
                MobEvent::DropGoatHorn {
                    mob,
                    screaming,
                    at,
                    motion,
                } => {
                    let tag = if screaming {
                        "minecraft:screaming_goat_horns"
                    } else {
                        "minecraft:regular_goat_horns"
                    };
                    let uuid = self.mob_uuid(mob);
                    let tags = &self.items().instrument_tag_order;
                    // A tag that failed to build is omitted from the table
                    // (`TagLoader.build` publishes only built tags): its
                    // lookup is empty, so the drop is the plain horn. Only a
                    // table carrying no instrument tags at all keeps vanilla's
                    // lists (`create_horn`'s `None` fallback).
                    let members = match tags.get(tag) {
                        Some(members) => Some(members.as_slice()),
                        None if tags.is_empty() => None,
                        None => Some(&[][..]),
                    };
                    let instrument =
                        horizon_client::mobs::goat::create_horn(uuid, screaming, members);
                    let mut horn = ItemStack::new("minecraft:goat_horn", 1);
                    // An emptied tag drops the plain horn, with no instrument.
                    if let Some(instrument) = instrument {
                        horn.data_mut().set_other(
                            "minecraft:instrument",
                            Some(horizon_core::nbt::Tag::String(instrument.as_str().into())),
                        );
                    }
                    // Goat.dropHorn's ItemEntity constructor leaves pickupDelay at
                    // 0 (no setDefaultPickUpDelay).
                    self.spawn_item(horn, at, motion, 0);
                }
                MobEvent::DropGift { mob, table, at } => {
                    // `dropFromGiftLootTable`: the table's own random
                    // sequence, not the level random.
                    self.drop_gift_loot(mob, table, at);
                }
                // `Level.setBlockAndUpdate`: neighbour and shape updates, so a crop
                // above trampled farmland breaks and drops.
                MobEvent::SetBlock { pos, state } => self.level_set(pos, state)?,
                MobEvent::EndermanPlaceBlock {
                    mob,
                    pos,
                    carried,
                    occupants,
                } => {
                    self.enderman_place_block(mob, pos, carried, &occupants)?;
                }
                MobEvent::PlaceBlock { mob, pos, state } => {
                    self.mob_place_block(mob, pos, state)?
                }
                MobEvent::CropRaided {
                    pos,
                    state,
                    old,
                    mob,
                } => {
                    self.level_set_with_flags(
                        pos,
                        state,
                        horizon_world::level::flags::UPDATE_CLIENTS,
                    )?;
                    if let Some(old) = old {
                        self.post_block_game_event(
                            "minecraft:block_change",
                            pos,
                            Some(Who::Mob(mob)),
                            None,
                        );
                        self.level_event_at(2001, pos, old.0 as i32);
                    }
                }
                MobEvent::CrackTurtleEgg { pos } => self.crack_turtle_egg(pos)?,
                MobEvent::StepBrittleIce { pos } => {
                    self.brittle_ice_step(BlockPos::new(pos[0], pos[1], pos[2]))?
                }
                MobEvent::BedOccupied { pos, occupied } => self.set_bed_occupied(pos, occupied),
                MobEvent::SetDoorOpen { pos, open } => {
                    let pos = BlockPos::new(pos[0], pos[1], pos[2]);
                    self.with_level(|b, level, ticks| b.set_door_open(level, ticks, pos, open));
                    self.process_level_events()?;
                }
                MobEvent::TakeBlock { mob, pos, state } => {
                    // The block must still be the one the enderman picked.
                    if self.world.block(pos[0], pos[1], pos[2]) == state
                        && self.mob_may_destroy(mob, pos)
                    {
                        let air = self.world.air;
                        self.level_set(pos, air)?;
                    } else if let Some(m) = self.mobs.iter_mut().find(|m| m.id == mob) {
                        m.extra.carried = None;
                    }
                }
                MobEvent::IfBroke {
                    mob,
                    effects,
                    otherwise,
                } => {
                    let follow = if broke.contains(&mob) {
                        effects
                    } else {
                        otherwise
                    };
                    actions.nested.push(NormalActionFrame {
                        events: follow.into(),
                        broke: Vec::new(),
                        actor: Some(mob),
                    });
                }
                MobEvent::Jump { mob } => {
                    if let Some(m) = self.mobs.iter_mut().find(|m| m.id == mob) {
                        m.ai.jumping = true;
                    }
                }
                MobEvent::BreakDoor { mob, pos } => {
                    if !self.mob_may_destroy(mob, pos) {
                        continue;
                    }
                    // BreakDoorGoal.tick: removeBlock, then level events 1021
                    // and 2001 with the state that is there now.
                    let kind = self
                        .mobs
                        .iter()
                        .find(|m| m.id == mob)
                        .map(super::native_hooks::mob_kind)
                        .unwrap_or_default();
                    let air = self.world.air;
                    let at = BlockPos::new(pos[0], pos[1], pos[2]);
                    self.with_level(|b, level, ticks| b.set_block(level, ticks, at, air, 3));
                    self.process_level_events()?;
                    self.level_event_at(1021, pos, 0);
                    let left = self.world.block(pos[0], pos[1], pos[2]);
                    self.level_event_at(2001, pos, left.0 as i32);
                    self.native_entity_break_door(mob, &kind, pos);
                }
                MobEvent::DestroyProgress { mob, pos, progress } => {
                    self.server_destroy_block_progress(mob as i32, pos, progress);
                }
                MobEvent::LevelEvent { id, pos, data } => self.level_event_at(id, pos, data),
                MobEvent::SetBlockName {
                    mob,
                    pos,
                    name,
                    effect,
                    flags,
                } => {
                    if effect {
                        // EatBlockGoal passes the block's default state constant
                        // (Blocks.GRASS_BLOCK.defaultBlockState()), not the live state
                        // (which could be snowy).
                        let old = self.world.block(pos[0], pos[1], pos[2]);
                        let state = self
                            .pack
                            .assets
                            .registry
                            .default_state(&self.res.facts().get(old).name)
                            .unwrap_or(old);
                        self.level_event_at(2001, pos, state.0 as i32);
                    }
                    if let Some(state) = self.pack.assets.registry.default_state(name) {
                        let old_name = self
                            .res
                            .facts()
                            .get(self.world.block(pos[0], pos[1], pos[2]))
                            .name
                            .clone();
                        let mut cancel = false;
                        if let Some(mob) = mob
                            && let Some(kind) = self
                                .mobs
                                .iter()
                                .find(|m| m.id == mob)
                                .map(|m| m.kind.id.clone())
                        {
                            let from = self.world.block(pos[0], pos[1], pos[2]);
                            self.native_entity_change_block_pre(
                                crate::game::native_hooks::EntityChangeBlockPreCall {
                                    player: None,
                                    entity: Some(mob),
                                    kind: &kind,
                                    pos,
                                    from,
                                    to: state,
                                    cancel: &mut cancel,
                                },
                            );
                        }
                        if !cancel {
                            self.level_set_with_flags(pos, state, flags)?;
                            if let Some(mob) = mob
                                && let Some(m) = self.mobs.iter().find(|m| m.id == mob)
                            {
                                let kind = m.kind.id.clone();
                                self.native_entity_change_block(mob, &kind, pos, &old_name, name);
                            }
                        }
                    }
                }
                MobEvent::Infest {
                    pos,
                    infested,
                    poof,
                } => {
                    let registry = &self.pack.assets.registry;
                    let old = self.world.block(pos[0], pos[1], pos[2]);
                    if let Some(mut state) = registry.state(old).cloned() {
                        let (from, to) = if infested {
                            ("minecraft:", "minecraft:infested_")
                        } else {
                            ("minecraft:infested_", "minecraft:")
                        };
                        state.name = state.name.replacen(from, to, 1);
                        if let Ok(id) = registry.resolve(&state) {
                            self.level_set(pos, id)?;
                        }
                    }
                    if let Some(mob) = poof {
                        self.mob_poof(mob);
                    }
                }
                MobEvent::BreakBlock {
                    pos,
                    drop,
                    by,
                    breaker,
                } => {
                    if let Some(mob) = by {
                        if !self.mob_may_destroy(mob, pos) {
                            continue;
                        }
                        broke.push(mob);
                    }
                    let old = self.world.block(pos[0], pos[1], pos[2]);
                    // Block.spawnDestroyParticles. 26.4 dropped
                    // BaseFireBlock's empty override, so fire breaks emit
                    // the generic destroy particles too.
                    self.level_event_at(2001, pos, old.0 as i32);
                    if drop {
                        let entity = by.or(breaker);
                        // `Level.destroyBlock` hands `dropResources` the block
                        // entity: its drop copies from it (a shulker box's
                        // contents, a name, a banner's layers, a pot's sherds).
                        let key = (pos[0], pos[1], pos[2]);
                        // `ShulkerBoxBlock.getDrops` unpacks a loot-table box;
                        // other containers unpack as they spill.
                        if self.res.behaviours().is_shulker_box(old) {
                            self.unpack_loot(
                                crate::game::container_loot::LootTarget::Block(key),
                                None,
                            );
                        }
                        if let Some(block_entity) = self.world.block_entities.get(&key).cloned() {
                            let name = self.res.facts().get(old).name.clone();
                            self.pending
                                .record_from(&self.world, pos, &block_entity, &name);
                        } else if let Some(tag) = crate::game::spill::saved_entity(&self.world, pos)
                        {
                            self.pending.record_saved(pos, &tag);
                        }
                        let dynamic = self.pending.dynamic(pos, &self.items().component_defaults);
                        let roll = horizon_client::items::BlockLootRoll {
                            dynamic: &dynamic,
                            ..Default::default()
                        };
                        let mut drops = self.roll_block_loot(pos, old, entity, roll);
                        self.native_block_loot(pos, old, None, None, None, &mut drops);
                        let dropped = self.entity_block_dropped(pos, old, entity, drops);
                        let canceled = dropped.canceled;
                        self.spawn_block_drops(pos, dropped);
                        self.pending.clear(pos);
                        // InfestedBlock.spawnAfterBreak runs after the drops,
                        // unless BlockDropsEvent canceled it.
                        if !canceled
                            && self
                                .res
                                .facts()
                                .get(old)
                                .name
                                .starts_with("minecraft:infested_")
                            && self
                                .ui
                                .rules
                                .bool_at(horizon_client::gamerules::vanilla::BLOCK_DROPS)
                        {
                            let at = [
                                f64::from(pos[0]) + 0.5,
                                f64::from(pos[1]),
                                f64::from(pos[2]) + 0.5,
                            ];
                            if let Some(id) =
                                self.spawn_mob("minecraft:silverfish", at, false, SpawnSite::Plain)
                            {
                                self.mob_poof(id);
                            }
                        }
                    }
                    // Level.destroyBlock: setBlock(fluidState.createLegacyBlock(), 3),
                    // so water stays water and a waterlogged block leaves its water.
                    let b = self.res.behaviours();
                    let left = b.legacy_block(b.fluid(old));
                    if left != old {
                        self.level_set(pos, left)?;
                    }
                }
                MobEvent::LowerCauldron { pos } => {
                    self.lower_cauldron(BlockPos::new(pos[0], pos[1], pos[2]));
                }
                MobEvent::Particles { kind, at, count } => {
                    // Mob particle bursts (hearts, smoke, splashes) around a point.
                    if let Some(ty) = horizon_client::particles::ParticleType::from_name(kind) {
                        if kind.starts_with("item_") {
                            self.ensure_item_particle_sprites();
                        }
                        let options = horizon_client::particles::ParticleOptions::simple(ty);
                        if ty == horizon_client::particles::ParticleType::SonicBoom {
                            self.lan_sonic_boom(&options, at);
                        }
                        // Count 0: one particle exactly there, at rest.
                        if count == 0 {
                            self.particles.add(&options, at, [0.0; 3]);
                        }
                        for _ in 0..count {
                            let r = &mut self.world.random;
                            let p = [
                                at[0] + (f64::from(r.next_float()) - 0.5),
                                at[1] + (f64::from(r.next_float()) - 0.5) * 0.5,
                                at[2] + (f64::from(r.next_float()) - 0.5),
                            ];
                            let v = [
                                r.next_gaussian() * 0.02,
                                r.next_gaussian() * 0.02,
                                r.next_gaussian() * 0.02,
                            ];
                            self.particles.add(&options, p, v);
                        }
                    }
                }
                MobEvent::AroundSelf {
                    mob,
                    event,
                    kind,
                    feet,
                    width,
                    height,
                    burst,
                } => {
                    self.lan_entity_event(mob as i32, event, feet);
                    self.particles_around(kind, feet, [width, height], burst)
                }
                MobEvent::ParticleAt { kind, at, velocity } => {
                    if let Some(ty) = horizon_client::particles::ParticleType::from_name(kind) {
                        let options = horizon_client::particles::ParticleOptions::simple(ty);
                        self.particles.add(&options, at, velocity);
                    }
                }
                MobEvent::ParticleColored {
                    at,
                    color: [r, g, b],
                } => {
                    let options = horizon_client::particles::ParticleOptions::colored(
                        horizon_client::particles::ParticleType::EntityEffect,
                        [r, g, b, 1.0],
                    );
                    self.particles.add(&options, at, [0.0; 3]);
                }
                MobEvent::Experience { at, amount } => self.add_orb(at, amount),
                MobEvent::AxolotlSupportPlayer { mob } => {
                    let previous = self
                        .potions
                        .effects
                        .get("regeneration")
                        .map_or(0, |e| e.duration);
                    if (0..=2399).contains(&previous) {
                        self.potions
                            .effects
                            .add(horizon_client::effects::EffectInstance::new(
                                "regeneration",
                                (previous + 100).min(2400),
                                0,
                            ));
                    }
                    self.potions
                        .effects
                        .list
                        .retain(|e| e.id != "mining_fatigue");
                    let source = self
                        .mobs
                        .iter()
                        .find(|m| m.id == mob)
                        .map(|m| self.mob_entity(m));
                    self.trigger_effects_changed_by(source);
                }
                MobEvent::DolphinTreasure { mob } => {
                    // ServerLevel.findNearestMapStructure(#dolphin_located, 50).
                    let Some(at) = self.mobs.iter().find(|m| m.id == mob).map(|m| {
                        [m.position.x, m.position.y, m.position.z].map(|v| v.floor() as i32)
                    }) else {
                        continue;
                    };
                    let names = self.structure_tag("minecraft:dolphin_located");
                    let found = self
                        .end
                        .locator()
                        .filter(|_| !names.is_empty())
                        .and_then(|t| t.locate(&names, at, 50));
                    if let Some(m) = self.mobs.iter_mut().find(|m| m.id == mob) {
                        m.extra.home = found.as_ref().map(|(_, p)| *p);
                    }
                    // DolphinSwimToTreasureGoal.start: entity event 38 once it has a treasure.
                    if found.is_some() {
                        self.mob_event_particles(mob, 38);
                    }
                }
                MobEvent::EffectPlayer {
                    effect,
                    ticks,
                    amplifier,
                    ambient,
                } => {
                    self.give_mob_effect(effect, ticks, amplifier, ambient);
                }
                MobEvent::EffectMob {
                    target,
                    effect,
                    ticks,
                    amplifier,
                } => {
                    if let Some(t) = self.mobs.iter_mut().find(|m| m.id == target) {
                        t.add_effect(effect, ticks, amplifier);
                    }
                }
                MobEvent::Ignite(target, seconds) => self.ignite_entity(target, seconds)?,
                MobEvent::IgniteIfHit(target, seconds) if self.combat.hit_landed => {
                    self.ignite_entity(target, seconds)?
                }
                MobEvent::IgniteIfHit(..) => {}
                // `ItemStack.hurtEnemy` of a mob's mace smash, inside
                // `Mob.doHurtTarget`'s `if (wasHurt)`: gated on the blow
                // before it landing, like the knockback and the ignite.
                MobEvent::MaceHurtEnemyIfHit {
                    attacker,
                    target,
                    fall,
                    ..
                } if self.combat.hit_landed => {
                    self.mob_mace_hurt_enemy(attacker, target, fall);
                }
                MobEvent::MaceHurtEnemyIfHit {
                    attacker,
                    impact,
                    fall_velocity_y,
                    prev_impulse,
                    prev_grace,
                    ..
                } => {
                    // The blow did not land: `hurtEnemy` never ran in
                    // vanilla, so the fall stop the tick applied at blow
                    // time comes back — the impulse context found before
                    // the blow (an earlier one this blow reused survives),
                    // and the fall-speed delta the stop removed, while the
                    // mob is still airborne (a landing this tick already
                    // ended the fall; its context is not resurrected).
                    if let Some(m) = self.mobs.iter_mut().find(|m| m.id == attacker) {
                        m.restore_impulse(
                            Vec3::new(impact[0], impact[1], impact[2]),
                            prev_impulse.map(|at| Vec3::new(at[0], at[1], at[2])),
                            prev_grace,
                        );
                        if !m.on_ground {
                            m.velocity.y += fall_velocity_y - f64::from(0.01f32);
                        }
                    }
                }
                // `LivingEntity.postPiercingAttack` at the end of
                // `Mob.doHurtTarget`, whether the blow landed or not.
                MobEvent::PostPiercingAttack { attacker, .. } => {
                    self.mob_post_piercing_attack(attacker)
                }
                MobEvent::Breed {
                    parent,
                    partner,
                    equine,
                    parent_variant,
                    wolf_voice,
                    experience,
                } => {
                    let child = self.breed(
                        parent,
                        partner,
                        equine,
                        parent_variant,
                        wolf_voice,
                        experience,
                    );
                    self.native_entity_breed(parent, partner, child);
                }
                MobEvent::LockGaze { mob, partner } => {
                    if let Some(m) = self.mobs.iter_mut().find(|m| m.id == mob) {
                        horizon_client::mobs::animal_brain::lock_gaze(m, partner);
                    }
                }
                MobEvent::BreedTarget { mob, partner } => {
                    if let Some(m) = self.mobs.iter_mut().find(|m| m.id == mob) {
                        horizon_client::mobs::animal_brain::set_breed_partner(m, partner);
                    }
                }
                MobEvent::Retreat { mob, from, at } => {
                    if let Some(m) = self.mobs.iter_mut().find(|m| m.id == mob) {
                        horizon_client::mobs::piglin::receive_retreat(m, from, at);
                    }
                }
                MobEvent::StartRiding { rider, vehicle } => {
                    self.start_riding_mob(rider, vehicle);
                }
                // Applied after the fish's tick (`apply_brain_events`).
                MobEvent::StartFollowing { .. }
                | MobEvent::SchoolSize { .. }
                | MobEvent::PufferfishSting { .. } => {}
                e @ MobEvent::LeashBreak { at: Some(_), .. } => self.leash_break_event(e),
                MobEvent::LeashBreak {
                    mob, drop, sound, ..
                } => self.tick_break_leash(mob, drop, sound),
                MobEvent::NotifyLeashHolder { holder } => {
                    if let Some(m) = self.mobs.iter_mut().find(|m| m.id == holder) {
                        horizon_client::mobs::happy_ghast::notify_leash_holder(m);
                    }
                }
                MobEvent::Vibration {
                    from,
                    to,
                    ticks,
                    source,
                } => self.mob_vibration_particle(source, from, to, ticks),
                MobEvent::DigParticles { at } => self.warden_dig_particles(at),
                MobEvent::BlockBreakEffect { pos, block } => {
                    // Turtle.aiStep broadcasts LevelEvent 2001, not the
                    // particles themselves: the event carries the particles and
                    // the sand's break sound, and reaches the clients the same
                    // way a broken block's does.
                    let state = self.world.block(block[0], block[1], block[2]);
                    self.level_event_at(2001, pos, state.0 as i32);
                }
                MobEvent::Darkness { at, radius, source } => {
                    self.apply_darkness(at, radius, source)
                }
                MobEvent::CreakingHurt {
                    home,
                    by_player,
                    id,
                } => self.creaking_hurt(home, id, by_player),
                MobEvent::CreakingTearDown { center, spread } => {
                    self.creaking_tear_down(center, spread)
                }
                MobEvent::CureZombieVillager { mob } => self.cure_zombie_villager(mob),
                MobEvent::Reinforcements { mob, target } => self.call_reinforcements(mob, target),
                MobEvent::VillagerMeet { mob, other } => self.villager_meet(mob, other),
                MobEvent::VillagerTrade { mob, player } => self.villager_traded_by(mob, player),
                MobEvent::VillagerOffers { mob } => self.merchant_offers_generated(mob),
                MobEvent::VillagerRestock { mob } => self.merchant_restock_offers(mob),
                MobEvent::VillagerRestocked { mob } => self.merchant_restocked(mob),
                MobEvent::VillagerBirth {
                    parent,
                    partner,
                    child,
                } => self.villager_birth(parent, partner, child),
                MobEvent::VillagerYieldJobSite {
                    from,
                    pos,
                    speed,
                    candidates,
                } => self.villager_yield_job_site(from, pos, speed, &candidates),
                MobEvent::WorkAtComposter { mob, pos } => self.villager_work_at_composter(mob, pos),
                MobEvent::GolemCheck { mob, needed } => self.villager_golem_check(mob, needed),
                MobEvent::Firework { at, color, flight } => {
                    self.villager_firework(at, color, flight)
                }
                MobEvent::ThrowGift { table, from, to } => self.throw_gift(&table, from, to),
                MobEvent::PatrolTarget { mob, target } => {
                    if let Some(m) = self.mobs.iter_mut().find(|m| m.id == mob) {
                        horizon_client::mobs::raider::set_patrol_target(m, target);
                    }
                }
                MobEvent::RaiderTarget {
                    mob,
                    target,
                    aggressive,
                } => {
                    let player = self
                        .lan
                        .as_ref()
                        .and_then(|host| host.mob_players.get(&mob).copied())
                        .or(self.lan_acting);
                    self.set_event_ai_target(mob, Some(target), player);
                    if let Some(m) = self.mobs.iter_mut().find(|m| m.id == mob) {
                        m.ai.aggressive |= aggressive;
                    }
                }
                MobEvent::PandaSneezed { mob } => self.panda_sneezed(mob),
                MobEvent::FallToPassengers {
                    mob,
                    distance,
                    modifier,
                    source,
                } => self.fall_to_passengers(mob, distance, modifier, source),
                MobEvent::ShedScute { mob, at, pitch } => {
                    // The mob already checked `shouldDropLoot` (a baby, `mob_drops`).
                    // Armadillo.customServerAiStep: like an egg, the sound and
                    // the game event only when the shed table gave something.
                    if self.drop_gift_loot(mob, "minecraft:gameplay/armadillo_shed", at) {
                        self.audio.play(
                            "minecraft:entity.armadillo.scute_drop",
                            Some(at),
                            1.0,
                            pitch,
                        );
                        let ctx = self.who_context(Some(Who::Mob(mob)), None);
                        self.post_game_event("minecraft:entity_place", at, ctx);
                    }
                }
                MobEvent::LayEgg { mob, at, pitch } => {
                    // Chicken.aiStep: `dropFromGiftLootTable` says whether
                    // anything dropped; only then the sound and the game event.
                    if self.drop_gift_loot(mob, "minecraft:gameplay/chicken_lay", at) {
                        self.audio
                            .play("minecraft:entity.chicken.egg", Some(at), 1.0, pitch);
                        let ctx = self.who_context(Some(Who::Mob(mob)), None);
                        self.post_game_event("minecraft:entity_place", at, ctx);
                    }
                }
                MobEvent::GiftLoot { mob, table, at } => {
                    // Turtle.ageBoundaryReached and Panda.afterSneeze: only
                    // with mob loot on.
                    if matches!(
                        table,
                        "minecraft:gameplay/turtle_grow" | "minecraft:gameplay/panda_sneeze"
                    ) && !self
                        .ui
                        .rules
                        .bool_at(horizon_client::gamerules::vanilla::MOB_DROPS)
                    {
                        continue;
                    }
                    self.drop_gift_loot(mob, table, at);
                }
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
    fn apply_setup(&mut self, id: u32, setup: &SpawnSetup) {
        // `EvokerSummonSpellGoal.performSpellCasting` (Evoker.java:256,269-271):
        // each summoned vex joins its summoner's scoreboard team, when the
        // summoner has one, before the vex enters the level. `owner_mob` is
        // that summoner; like a conversion's team transfer
        // (`transfer_conversion_identity`), the team is read here, where the
        // scoreboard lives, because the mob tick that emitted the spawn has
        // no scoreboard of its own.
        let summon_team = setup.owner_mob.and_then(|owner| {
            if !self.mobs.iter().any(|m| m.id == owner && m.id != id)
                || !self.mobs.iter().any(|m| m.id == id)
            {
                return None;
            }
            self.load_scoreboard();
            let owner_name = horizon_client::save::uuid_text(self.uuid_for(owner));
            let team = self
                .score
                .board
                .players_team(&owner_name)
                .map(|t| t.name.clone())?;
            let vex_name = horizon_client::save::uuid_text(self.uuid_for(id));
            Some((vex_name, team))
        });
        let Some(m) = self.mobs.iter_mut().find(|m| m.id == id) else {
            return;
        };
        if setup.baby {
            m.extra.age = -24000;
        }
        if setup.nausea {
            m.add_effect("minecraft:nausea", 200, 0);
        }
        if setup.size > 0 {
            m.extra.size = setup.size;
        }
        m.yaw = setup.yaw;
        m.body_yaw = setup.yaw;
        m.head_yaw = setup.yaw;
        m.velocity = Vec3::new(setup.velocity[0], setup.velocity[1], setup.velocity[2]);
        if let Some(h) = setup.health {
            m.health = h;
        }
        if let Some(v) = setup.variant {
            if m.species() == horizon_client::mobs::Species::Rabbit {
                horizon_client::mobs::rabbit::set_variant(m, v);
            } else {
                m.extra.variant = v;
            }
        }
        if let Some(owner) = setup.owner_mob {
            m.extra.counter2 = owner as i32;
        }
        if let Some(home) = setup.home {
            m.extra.home = Some(home);
        }
        if let Some(life) = setup.life {
            m.extra.egg_time = life;
        }
        if let Some((vex_name, team)) = &summon_team {
            self.score.board.add_to_team(vex_name, team);
        }
    }
    /// `Animal.finalizeSpawnChildFromBreeding`'s single experience orb, drawn
    /// from the breeding parent after the rule check.
    fn award_breeding_experience(&mut self, parent: u32, at: [f64; 3]) {
        let mob_drops = self
            .ui
            .rules
            .bool_at(horizon_client::gamerules::vanilla::MOB_DROPS);
        if let Some(amount) = self
            .mobs
            .iter_mut()
            .find(|m| m.id == parent)
            .and_then(|m| horizon_client::mobs::breeding_experience(m, mob_drops))
        {
            self.add_orb(at, amount);
        }
    }
    fn breeding_orb(
        &mut self,
        parent: u32,
        at: [f64; 3],
        experience: horizon_client::mobs::BreedExperience,
    ) {
        match experience {
            horizon_client::mobs::BreedExperience::Deferred => {
                self.award_breeding_experience(parent, at)
            }
            horizon_client::mobs::BreedExperience::Drawn(Some(amount)) => self.add_orb(at, amount),
            horizon_client::mobs::BreedExperience::Drawn(None) => {}
        }
    }
    /// `ServerPlayer.tellNeutralMobsThatIDied`: the mobs within 32 blocks
    /// across and 10 up and down get `NeutralMob.playerDied`, when the
    /// `forgive_dead_players` rule is on. A mob's `Who::Player` is the guest
    /// it is bound to in `bindings` (game/network/lan_mobs.rs), else the host's
    /// player, so only the mobs whose binding is `conn` (`None` for the
    /// host's player) hear it.
    pub(in crate::game) fn tell_neutral_mobs_player_died(
        &mut self,
        feet: [f64; 3],
        conn: Option<u32>,
    ) {
        // A client of someone else's world has the server's mobs only to show.
        if self.remote.is_some()
            || !self
                .ui
                .rules
                .bool_at(horizon_client::gamerules::vanilla::FORGIVE_DEAD_PLAYERS)
        {
            return;
        }
        let block = feet.map(f64::floor);
        let area = Aabb::new(
            Vec3::new(block[0], block[1], block[2]),
            Vec3::new(block[0] + 1.0, block[1] + 1.0, block[2] + 1.0),
        )
        .inflate(Vec3::new(32.0, 10.0, 32.0));
        let Some(host) = self.lan.as_ref() else {
            return;
        };
        let ids: Vec<u32> = self
            .mobs
            .iter()
            .filter(|m| {
                host.mob_players.get(&m.id).copied() == conn
                    && m.bounds().intersects(area)
                    && horizon_client::mobs::ai::forgives_dead_player(m)
            })
            .map(|m| m.id)
            .collect();
        for id in ids {
            let Some(epoch) = self.native_lifecycle.epoch() else {
                if let Some(mob) = self.mobs.iter_mut().find(|m| m.id == id) {
                    horizon_client::mobs::ai::forgive_dead_player(mob);
                }
                continue;
            };
            let mob_ref = mod_api::MobRef::new(mod_api::EntityRef::new(epoch, id));
            let change = self
                .native_mob_target_event(mob_ref, None, false)
                .and_then(|target| self.native_mob_bind_target(id, target))
                .map_or(
                    horizon_client::mobs::TargetChange::Keep,
                    horizon_client::mobs::TargetChange::Set,
                );
            if let Some(mob) = self.mobs.iter_mut().find(|m| m.id == id) {
                horizon_client::mobs::ai::forgive_dead_player_with_change(mob, change);
            }
        }
    }
    /// Animal.spawnChildFromBreeding
    fn breed(
        &mut self,
        parent: u32,
        partner: u32,
        equine: Option<Box<horizon_client::mobs::equine::Offspring>>,
        parent_variant: Option<bool>,
        wolf_voice: Option<u8>,
        experience: horizon_client::mobs::BreedExperience,
    ) -> Option<u32> {
        let p = self.mobs.iter().find(|m| m.id == parent).cloned()?;
        // BabyEntitySpawnEvent: not for an egg (turtle, frog, sniffer).
        if !matches!(
            p.species(),
            Species::Turtle | Species::Frog | Species::Sniffer
        ) && mod_api::__private::listened(mod_api::HookId::BabyEntitySpawn)
        {
            let mule = matches!(
                (
                    p.species(),
                    self.mobs
                        .iter()
                        .find(|m| m.id == partner)
                        .map(|m| m.species())
                ),
                (Species::Horse, Some(Species::Donkey)) | (Species::Donkey, Some(Species::Horse))
            );
            let kind = if mule {
                "minecraft:mule".to_owned()
            } else {
                super::native_hooks::mob_kind(&p)
            };
            let conn = self
                .love_cause
                .get(&parent)
                .or(self.love_cause.get(&partner))
                .copied();
            let player = conn.and_then(|c| self.killer_uuid(c));
            let player_entity_id = conn.and_then(|c| self.player_entity_id_by_connection(c));
            let mut cancel = false;
            self.native_baby_entity_spawn(
                parent,
                partner,
                player,
                player_entity_id,
                &kind,
                &mut cancel,
            );
            if cancel {
                breeding_credit(&mut self.love_cause, parent, partner);
                if let Some(q) = self.mobs.iter_mut().find(|m| m.id == partner) {
                    q.extra.age = 6000;
                    q.extra.in_love = 0;
                }
                return None;
            }
        }
        let q = self.mobs.iter().find(|m| m.id == partner).cloned();
        // Sniffer.spawnChildFromBreeding: an egg instead of a baby.
        if p.species() == Species::Sniffer {
            self.finalize_breeding(&p, partner, None, OrbOrder::BeforeChild);
            self.lay_sniffer_egg(&p);
            return None;
        }
        // TurtleBreedGoal.breed: the goal gave the mother her egg; only the
        // experience is left, and only with mob loot on.
        if matches!(p.species(), Species::Turtle | Species::Frog) {
            self.finalize_breeding(&p, partner, None, OrbOrder::BeforeChild);
            // One `new ExperienceOrb`, not split as `ExperienceOrb.award` does.
            self.award_breeding_experience(parent, [p.position.x, p.position.y, p.position.z]);
            return None;
        }
        let coin = if horizon_client::mobs::draws_parent_variant(p.species()) {
            match parent_variant {
                Some(choice) => choice,
                None => {
                    let parent = self.mobs.iter_mut().find(|m| m.id == parent)?;
                    parent.random.next_boolean()
                }
            }
        } else {
            // Other species either draw their own variants or do not need a coin.
            false
        };
        // The baby's variant; a rabbit draws its own (Rabbit.getBreedOffspring).
        let rabbit_variant = self.bred_rabbit_variant(parent, &p, q.as_ref());
        // Axolotl.getBreedOffspring: useRareVariant (one in 1200) makes it blue,
        // else either parent's variant. The draws come from the mother's random.
        let axolotl = if p.species() == Species::Axolotl {
            let other = q.as_ref().map_or(p.extra.variant, |q| q.extra.variant);
            self.mobs.iter_mut().find(|m| m.id == parent).map(|m| {
                if m.random.next_int_bound(1200).unwrap_or(1) == 0 {
                    // Axolotl.Variant.getRareSpawnVariant: the one blue, still a draw.
                    let _ = m.random.next_int_bound(1);
                    4
                } else if m.random.next_boolean() {
                    p.extra.variant
                } else {
                    other
                }
            })
        } else {
            None
        };
        // MushroomCow.getOffspringVariant, from the mother's random: the other
        // colour 1 time in 1024 when both parents share one, otherwise either
        // parent's colour by a coin flip.
        let mooshroom = if p.species() == Species::Mooshroom {
            let mate = q.as_ref().map_or(p.extra.variant, |q| q.extra.variant);
            let own = p.extra.variant;
            self.mobs.iter_mut().find(|m| m.id == parent).map(|m| {
                if own == mate && m.random.next_int_bound(1024).unwrap_or(1) == 0 {
                    if own == 1 { 0 } else { 1 }
                } else if m.random.next_boolean() {
                    own
                } else {
                    mate
                }
            })
        } else {
            None
        };
        // A horse and a donkey have a mule.
        let kind = match (p.species(), q.as_ref().map(|q| q.species())) {
            (Species::Horse, Some(Species::Donkey)) | (Species::Donkey, Some(Species::Horse)) => {
                "minecraft:mule".to_owned()
            }
            _ => p.kind.id.clone(),
        };
        // Animal.spawnChildFromBreeding: snapTo(this.position(), 0, 0) faces
        // the baby south without a level-random draw.
        let mut child = self.create_mob_reason(
            &kind,
            [p.position.x, p.position.y, p.position.z],
            true,
            SpawnSite::Raw,
            Some(0.0),
        )?;
        'offspring: {
            let child = &mut child;
            child.extra.age = -24000;
            // No Mob.finalizeSpawn either: no follow range bonus, right-handed.
            spawning::bred_offspring(child);
            // getBreedOffspring creates the baby without finalizeSpawn: it keeps
            // the default (`classic`) sound variant.
            child.extra.sound_variant = None;
            // Fox.getBreedOffspring runs no finalizeSpawn: nothing in the
            // baby fox's mouth.
            if p.species() == Species::Fox {
                child.extra.set_main_hand(None);
            }
            // Fox.FoxBreedGoal.breed: the baby trusts the players who fed its
            // parents into love.
            if p.species() == Species::Fox {
                let parent_cause = self
                    .love_cause
                    .get(&parent)
                    .copied()
                    .and_then(|conn| self.killer_uuid(conn));
                let partner_cause = self
                    .love_cause
                    .get(&partner)
                    .copied()
                    .and_then(|conn| self.killer_uuid(conn));
                horizon_client::mobs::fox::trust_breeders(
                    child,
                    parent_cause.map(horizon_client::lan::playerdata::uuid_ints),
                    partner_cause.map(horizon_client::lan::playerdata::uuid_ints),
                );
            }
            // Goat.getBreedOffspring: GoatAi.initMemories, then the baby
            // screams if the parent a coin toss picks does, or on a 2% roll.
            if p.species() == Species::Goat {
                child.extra.lost_horns = [false; 2];
                horizon_client::mobs::finalize::goat_init_memories(child, &mut self.world.random);
                let pick_parent = self.world.random.next_boolean();
                let parent_screams = if pick_parent {
                    p.extra.screaming
                } else {
                    q.as_ref().unwrap_or(&p).extra.screaming
                };
                child.extra.screaming = parent_screams || self.world.random.next_double() < 0.02;
            }
            // Inheritance was drawn synchronously in the breeding goal,
            // before the parent's later same-tick aiStep rolls.
            if let Some(o) = equine {
                horizon_client::mobs::equine::apply_offspring(child, &o);
                break 'offspring;
            }
            // Camel.getBreedOffspring creates a camel with default attributes.
            if horizon_client::mobs::camel::is_camel(p.species()) {
                break 'offspring;
            }
            if p.species() == Species::Cat {
                // Cat.getBreedOffspring.
                let other = q.as_ref().unwrap_or(&p);
                child.extra.variant = if coin {
                    p.extra.variant
                } else {
                    other.extra.variant
                };
                if p.extra.tame {
                    child.extra.tame = true;
                    child.extra.owner = p.extra.owner;
                    let mixed = dye_mix(
                        &self.loop_context,
                        world_recipes!(self),
                        &mut self.world.random,
                        p.extra.color,
                        other.extra.color,
                    );
                    child.extra.color = mixed;
                }
                break 'offspring;
            }
            if p.species() == Species::Wolf {
                // Wolf.getBreedOffspring: a parent's variant; tame parents
                // give a tame baby with their collar colours mixed.
                let other = q.as_ref().unwrap_or(&p);
                child.extra.variant = if coin {
                    p.extra.variant
                } else {
                    other.extra.variant
                };
                if p.extra.tame {
                    horizon_client::mobs::tame::set_tame(child, true);
                    child.extra.owner = p.extra.owner;
                    let mixed = dye_mix(
                        &self.loop_context,
                        world_recipes!(self),
                        &mut self.world.random,
                        p.extra.color,
                        other.extra.color,
                    );
                    child.extra.color = mixed;
                }
                child.extra.sound_variant = wolf_voice.or_else(|| self.bred_wolf_voice(parent));
                break 'offspring;
            }
            // Panda.getBreedOffspring: genes from both parents.
            if p.species() == Species::Panda {
                horizon_client::mobs::panda::inherit(child, &p, q.as_ref().unwrap_or(&p));
                break 'offspring;
            }
            // Axolotl.getBreedOffspring: the drawn variant, and the baby is persistent.
            if let Some(variant) = axolotl {
                child.extra.variant = variant;
                child.persistent = true;
                break 'offspring;
            }
            // Nautilus.getBreedOffspring: a tame parent's baby is tame too.
            if p.species() == Species::Nautilus && p.extra.tame {
                child.extra.tame = true;
                child.extra.owner = p.extra.owner;
                child.persistent = true;
            }
            // Offspring inherit a parent's variant (pigs/cows/chickens) or mixed wool.
            child.extra.variant = p.extra.variant;
            // Fox, Pig, Cow and Chicken.getBreedOffspring: either parent's variant.
            if horizon_client::mobs::draws_parent_variant(p.species())
                && p.species() != Species::Cat
                && !coin
            {
                child.extra.variant = q.as_ref().map_or(p.extra.variant, |q| q.extra.variant);
            }
            // The rabbit's own draw above.
            if let Some(variant) = rabbit_variant {
                horizon_client::mobs::rabbit::set_variant(child, variant);
            }
            if let Some(variant) = mooshroom {
                child.extra.variant = variant;
            }
            // Sheep.getBreedOffspring: the lamb's wool mixes both parents' dyes.
            if p.species() == Species::Sheep {
                let other = q.as_ref().unwrap_or(&p);
                let mixed = dye_mix(
                    &self.loop_context,
                    world_recipes!(self),
                    &mut self.world.random,
                    p.extra.color,
                    other.extra.color,
                );
                child.extra.color = mixed;
            }
        }
        let order = if horizon_client::mobs::orb_after_child(p.species()) {
            OrbOrder::AfterChild
        } else {
            OrbOrder::BeforeChild
        };
        self.finalize_breeding(&p, partner, Some(&child), order);
        let at = [p.position.x, p.position.y, p.position.z];
        match order {
            OrbOrder::AfterChild => {
                let joined = self.insert_spawned_mob(child);
                self.mob_event_particles(parent, 18);
                self.breeding_orb(parent, at, experience);
                joined
            }
            OrbOrder::BeforeChild => {
                self.breeding_orb(parent, at, experience);
                self.insert_spawned_mob(child)
            }
        }
    }
    /// `MobEffectUtil.addEffectToPlayersAround` for an elder guardian:
    /// mining fatigue III for five minutes unless a stronger or longer one
    /// is on, with the curse sound and the elder's apparition.
    fn elder_curse(&mut self, mob: u32, at: [f64; 3], silent: bool) {
        let mut cursed = Vec::new();
        self.for_each_player(|g| {
            if g.elder_curse_player(mob, at, silent) {
                cursed.push(g.lan_acting);
            }
        });
        // A guest's client shows the apparition and plays the curse itself
        // (ClientboundGameEventPacket.GUARDIAN_ELDER_EFFECT), the sound only
        // for 1: `isSilent() ? 0.0F : 1.0F`.
        if let Some(host) = self.lan.as_ref() {
            for conn in cursed.into_iter().flatten() {
                host.hub.send_to(
                    conn,
                    &horizon_protocol::packets::play::Clientbound::GameEvent(
                        horizon_protocol::packets::play::GameEvent {
                            event: horizon_client::lan::hub::game_event::GUARDIAN_ELDER_EFFECT,
                            param: crate::mobs::guardian::elder_curse_param(silent),
                        },
                    ),
                );
            }
        }
    }
    /// The curse on the player in place; whether it took.
    /// `MobEffectUtil.addEffectToPlayersAround` curses players whose game
    /// mode `isSurvival()` — survival or adventure — and never one allied
    /// to the source (`!source.isAlliedTo(player)`).
    fn elder_curse_player(&mut self, mob: u32, at: [f64; 3], silent: bool) -> bool {
        use horizon_client::command::args::GameMode;
        if !matches!(self.mode, GameMode::Survival | GameMode::Adventure) {
            return false;
        }
        if horizon_client::scoreboard::teams_allied(self.mob_team(mob), self.player_team()) {
            return false;
        }
        let Some(p) = self.player.as_ref() else {
            return false;
        };
        let d = p.position.subtract(Vec3::new(at[0], at[1], at[2]));
        if d.x * d.x + d.y * d.y + d.z * d.z >= 2500.0 || p.health.dead_or_dying() {
            return false;
        }
        // The player's effects are kept by their bare name. A curse as strong
        // that won't end within the next minute stays (endsWithin(1199)).
        let active = self.potions.effects.get("mining_fatigue");
        if active.is_some_and(|e| e.amplifier >= 2 && !e.ends_within(1199)) {
            return false;
        }
        let at = [p.position.x, p.position.y, p.position.z];
        self.give_player_effect("minecraft:mining_fatigue", 6000, 2);
        if self.lan_acting.is_none() {
            // ClientPacketListener.handleGameEvent: the apparition always, the
            // curse sound unless the elder is silent.
            if crate::mobs::guardian::elder_curse_param(silent) == 1.0 {
                self.audio
                    .play("minecraft:entity.elder_guardian.curse", Some(at), 1.0, 1.0);
            }
            self.particles.elder_guardian();
        }
        true
    }
    /// `hurtServer` on the player. `from` is the source's position (none: no
    /// direction), `known`: the causing mob when it is given (`/damage`),
    /// else the melee attacker is the mob nearest to `from`.
    /// `DamageSource.getEntity` as `entity_hurt_player` sees it when the hit's captured
    /// attacker is a player: a guest, the player in place, or one a guest's turn displaced.
    fn attacking_player_view(&self, id: i32) -> Option<horizon_client::advancements::EntityView> {
        let id = u32::try_from(id).ok().filter(|&id| id != 0)?;
        self.guest_entity_view(id, "minecraft:entity_hurt_player")
            .or_else(|| {
                let player = self
                    .lan_outer_players
                    .iter()
                    .filter_map(|outer| outer.player.as_ref())
                    .find(|p| p.entity_id as u32 == id)?;
                Some(horizon_client::advancements::EntityView {
                    kind: "minecraft:player".into(),
                    position: [player.position.x, player.position.y, player.position.z],
                    ..Default::default()
                })
            })
    }
    pub(super) fn hurt_player_from(
        &mut self,
        amount: f32,
        from: Option<[f64; 3]>,
        damage_type: &str,
        known: Option<Option<u32>>,
        by_creative_player: bool,
    ) -> bool {
        let post_attack_if_alive = std::mem::take(&mut self.combat.post_attack_if_alive);
        let post_attack = std::mem::take(&mut self.combat.post_attack) || post_attack_if_alive;
        let rocket = std::mem::take(&mut self.combat.rocket_hit);
        let pierce = std::mem::take(&mut self.combat.piercing_hit);
        let melee = self.combat.melee_mob.take();
        // `Player.hurtServer`'s abilities or `ServerPlayer.canHarmPlayer` refuse the hit, both only
        // after `isInvulnerableTo` was asked: the hit runs up to there.
        let refused = self.abilities_refuse_hit(damage_type) || self.combat.refuse_player_hit;
        // A projectile entity dealt it: `#is_projectile`, or a firework
        // rocket (its `fireworks` type is not in the tag).
        let projectile = rocket
            || world_stations!(self)
                .enchantments
                .damage_tags
                .get("minecraft:is_projectile")
                .is_some_and(|t| t.contains(damage_type));
        let blocking = self.player_blocking(from, damage_type, pierce);
        let raised = blocking.is_some();
        // Melee: the attacker stands at `from` (another player's hit has no mob behind it).
        let attacker = match known {
            Some(known) => known,
            None if melee.is_some() => melee,
            // A source that names its projectile is caused by that projectile's owner: llama
            // spit is not `#is_projectile`, and the nearest mob need not be the llama.
            None if !projectile
                && horizon_client::health::names_its_projectile(damage_type)
                && self.combat.attack().projectile_entity.is_some() =>
            {
                self.combat.projectile_owner
            }
            None => from
                .filter(|_| !projectile && damage_type != "minecraft:player_attack")
                .and_then(|from| {
                    self.mobs
                        .iter()
                        .filter(|m| m.alive())
                        .min_by(|a, b| {
                            let d = |m: &horizon_client::mobs::Mob| {
                                (m.position.x - from[0]).powi(2) + (m.position.z - from[2]).powi(2)
                            };
                            d(a).total_cmp(&d(b))
                        })
                        .map(|m| m.id)
                }),
        };
        // The causing entity for the death message.
        let owner = self.combat.projectile_owner.take();
        // The mob that caused the hit, else the attack the caller landed it in (a projectile's
        // owner, another player's blow): `combat.attack`, read through `current_attack`.
        let mut attack = match attacker.or(owner) {
            Some(id) => self.attack_of(id as i32),
            None => self.current_attack(),
        };
        attack.projectile = self.combat.attack().projectile;
        attack.projectile_entity = self.combat.attack().projectile_entity;
        attack.direct_nbt = self.combat.attack().direct_nbt.clone();
        attack.direct = self.combat.attack().direct;
        attack.position = from;
        attack.projectile_weapon = self.combat.attack().projectile_weapon.clone();
        if let Some(a) = attacker.or(owner) {
            self.note_attacker(damage_type, a);
        }
        if let Some((id, name)) = self.combat.projectile_attacker.take() {
            self.note_named_attacker(damage_type, id, name);
        }
        // The projectile is the direct entity: named when it has no owner.
        if let Some(name) = self.combat.projectile_direct.take() {
            self.note_direct_entity(damage_type, name);
        }
        // DamageSource.scalesWithDifficulty: a mob (or its projectile's
        // owner) caused the hit, not a player.
        let living_cause = attacker.or(owner).is_some();
        // The native damage hook's causing entity: the one given, or the
        // owner of the projectile that hit (`projectile_owner` outlives a
        // projectile's other hits), not the guessed melee attacker. A caller that knows no mob
        // did it leaves the attack it landed the hit in: a player's, or none.
        let owner = owner.filter(|_| projectile);
        let causing = match known {
            Some(Some(id)) => id as i32,
            Some(None) => self.combat.attack().attacker,
            None => attacker.or(owner).map_or(attack.attacker, |id| id as i32),
        };
        let mut outcome = horizon_client::health::BlockOutcome::default();
        // The hit's own push, held back until after the shield's (`hurtServer`
        // runs `applyItemBlocking` before `dealDefaultKnockback`).
        let mut default_push: Option<([f64; 2], HurtSource<'_>)> = None;
        let events_before = self.player.as_ref().map_or(0, |p| p.events.len());
        let source_id = self.health_resources.damage.id(damage_type);
        let damage_outcome = if let Some(id) = source_id {
            let weapon = self.player_armor_weapon(attacker, projectile);
            self.hurt_player_equipment(
                id,
                amount,
                blocking,
                living_cause,
                causing,
                by_creative_player,
                &attack,
                weapon,
            )
        } else {
            Ok(Default::default())
        };
        // record_combat consumes the attacker on RecordedDamage or, for a
        // fully absorbed or blocked hit, the criterion alone. A hit ignored
        // during cooldown emits neither.
        let recorded = self
            .player
            .as_ref()
            .is_some_and(|p| super::combat::hit_recorded(p.events.get(events_before..), source_id));
        self.combat.finish_hit(damage_type, !refused && recorded);
        if let Ok(o) = damage_outcome
            && let Some(player) = self.player.as_mut()
            && {
                outcome = o;
                o.hurt
            }
        {
            // LivingEntity.hurtServer's dealDefaultKnockback: not inside the
            // hurt cooldown (a stronger hit there only adds its difference).
            if o.knockback {
                // No source position: a random direction.
                let (xd, zd) = from.map_or((0.0, 0.0), |from| {
                    (from[0] - player.position.x, from[2] - player.position.z)
                });
                // dealDefaultKnockback's `indicateDamage`, unless blocked.
                if o.blocked <= 0.0 {
                    player.health.indicate_damage(xd, zd, player.yaw);
                }
                let source = HurtSource {
                    damage_type,
                    causing,
                    direct: attack.projectile_direct(damage_type),
                    position: None,
                };
                default_push = Some(([xd, zd], source));
            }
            // The thorns hurt the entity that caused the hit, if there is one,
            // and only when the hit is an attack's: `doPostAttackEffects` runs
            // from the attacks, not `hurtServer` (a sonic boom, `/damage`, a
            // roar or Thorns' own hit answer nothing).
            let killed = self.player.as_ref().is_some_and(|p| {
                super::wither::killed(true, p.health.dead_or_dying(), p.health.totem_used)
            });
            if let Some(a) = attacker.or(owner)
                && post_attack
                && !(post_attack_if_alive && killed)
            {
                self.thorns(a);
            }
        }
        // LivingEntity.playSecondaryHurtSound: a thorns hit that landed whole
        // sounds where the player stands, for everyone around.
        if let Some(p) = self.player.as_ref()
            && p.events.get(events_before..).is_some_and(|new| {
                new.iter().any(|e| {
                    matches!(
                        e,
                        horizon_client::motion::MotionEvent::Health(HealthEvent::Phase(
                            "thorns-sound"
                        ))
                    )
                })
            })
        {
            let at = [p.position.x, p.position.y, p.position.z];
            self.audio
                .play("minecraft:enchant.thorns.hit", Some(at), 1.0, 1.0);
        }
        // LivingEntity.hurtServer: ENTITY_HURT_PLAYER, unless it returned
        // early (invulnerable, or inside the hurt cooldown).
        // A hit a native mod canceled records no damage (hurtServer never ran).
        // The view is stashed for `record_combat` to fire when the hurt's
        // Criterion event drains: environmental hurts fire from there too,
        // and no hurt fires twice.
        if outcome.hurt || outcome.sound {
            let source = attacker
                .or(owner)
                .and_then(|id| self.mob_index.get(&self.mobs, id))
                .map(|m| self.mob_entity(m))
                .or_else(|| self.attacking_player_view(causing));
            // `DamageSourcePredicate.matches` tests `getDirectEntity`: the
            // projectile itself, whoever shot it.
            let struck_by = attack.direct_projectile(damage_type);
            // `/damage ... by` a projectile alone makes it the causing entity too.
            // `AbstractArrow.onHitEntity`: so is an arrow or a trident whose owner is
            // none or gone (`getOwner() != null ? owner : this`).
            let ownerless = source.is_none() && (attacker.or(owner).is_some() || causing == 0);
            let own_cause = struck_by.is_some()
                && (attack.projectile == Some(causing)
                    || (attack.projectile_is_arrow && attack.direct.is_none() && ownerless));
            let source = source.or_else(|| struck_by.clone().filter(|_| own_cause));
            self.combat.criterion_views.push((
                horizon_client::advancements::DamageView {
                    kind: damage_type.to_owned(),
                    is_direct: own_cause || (!projectile && struck_by.is_none()),
                    direct: struck_by.or_else(|| source.clone().filter(|_| !projectile)),
                    source,
                    original: amount,
                    actual: outcome.dealt,
                    blocked: outcome.blocked > 0.0,
                },
                // The player's effects at the hurt, before any the hit
                // applies afterwards (a shulker bullet's levitation): the
                // trigger reads these, not the drain-time effects.
                self.player_effect_views(),
            ));
        }
        if raised {
            let source = HurtSource {
                damage_type,
                causing,
                direct: attack.projectile_direct(damage_type),
                position: None,
            };
            self.after_block(outcome, (attacker, projectile), source, &attack);
        }
        // `LivingEntity.dealDefaultKnockback`: after the item's block push, so
        // a half-blocked hit pushes the defender back the way vanilla does.
        if let Some(([xd, zd], source)) = default_push {
            self.knock_back_player(f64::from(0.4_f32), xd, zd, source, &attack, amount);
            if let Some(p) = self.player.as_mut()
                && let Some(r) = p.hurt_log.last_mut()
            {
                r.knockback = Some([p.velocity.x, p.velocity.y, p.velocity.z]);
            }
        }
        outcome.hurt
    }
    /// A status effect from a mob, arrow or splash potion (`addEffect`).
    pub(in crate::game) fn give_player_effect(
        &mut self,
        effect: &'static str,
        ticks: i32,
        amplifier: i32,
    ) {
        self.give_mob_effect(effect, ticks, amplifier, false);
    }
    /// An `entity_inside` part's `EntityWrite::AddEffect` for the player:
    /// `LivingEntity.addEffect` (a mod block's `entityInside` calls
    /// `entity.addEffect` itself), through `add_player_effect_by`, so the
    /// `mob_effect_applicable` hook, the effect's status, sound and absorption
    /// and the added-effect hooks run as for any other add. Unlike
    /// [`Self::give_player_effect`], creative players get it too (a spectator
    /// never reaches here: `isAffectedByBlocks`); only the wither rose's own
    /// contact skips them.
    pub(in crate::game) fn give_inside_effect(
        &mut self,
        effect: &'static str,
        ticks: i32,
        amplifier: i32,
    ) {
        if let Some(instance) = mob_effect_instance(effect, ticks, amplifier, false, false) {
            // Paper's `EntityPotionEffectEvent.Cause.UNKNOWN`: a mod block has no
            // cause of its own.
            self.add_player_effect_by(instance, "unknown");
        }
    }
    /// A mob's effect on the player. Creative and spectator players shrug off
    /// the damaging effects here, but the nautilus's ambient Breath is plain
    /// `addEffect` and lands in every game mode.
    fn give_mob_effect(&mut self, effect: &'static str, ticks: i32, amplifier: i32, ambient: bool) {
        let immune = self.creative || self.spectator();
        if let Some(instance) = mob_effect_instance(effect, ticks, amplifier, ambient, immune) {
            self.potions.effects.add(instance);
        }
    }
    /// `WitherRoseBlock.entityInside` for the player: on a server level that
    /// isn't peaceful, `getBeeInteractionEffect` (Wither, 40 ticks) unless the
    /// player is invulnerable to wither damage (creative, spectator). A
    /// server's player gets it from the server.
    pub(super) fn wither_rose_contact(&mut self) {
        if self.remote.is_some() || self.ui.difficulty == 0 {
            return;
        }
        self.give_player_effect("minecraft:wither", 40, 0);
    }
    pub(in crate::game) fn hurt_player_by(&mut self, damage_type: &str, amount: f32) {
        let attack = self.current_attack();
        let events_before = self.player.as_ref().map_or(0, |p| p.events.len());
        let source = self.health_resources.damage.id(damage_type);
        if self.player.is_some()
            && let Some(id) = source
        {
            let _ = self.hurt_player_equipment(id, amount, None, false, 0, false, &attack, None);
        }
        let recorded = self
            .player
            .as_ref()
            .is_some_and(|p| super::combat::hit_recorded(p.events.get(events_before..), source));
        self.combat.finish_hit(damage_type, recorded);
    }
    /// `Player.aiStep` touching arrows in its box grown by (1, 0.5, 1):
    /// `AbstractArrow.playerTouch`, then `Player.take`'s pickup sound at the
    /// arrow (`ClientPacketListener.handleTakeItemEntity`).
    pub(super) fn touch_arrows(&mut self) {
        use horizon_client::arrows::Touch;
        let Some(p) = self.player.as_ref() else {
            return;
        };
        if p.health.dead_or_dying() || self.spectator() {
            return;
        }
        let w = f64::from(p.dimensions.width) / 2.0;
        let reach = Aabb::new(
            Vec3::new(p.position.x - w, p.position.y, p.position.z - w),
            Vec3::new(
                p.position.x + w,
                p.position.y + f64::from(p.dimensions.height),
                p.position.z + w,
            ),
        )
        .inflate(Vec3::new(1.0, 0.5, 1.0));
        // Player.hasInfiniteMaterials.
        let creative = self.creative;
        let mut projectiles = self.creatures.projectiles.lift();
        #[cfg(test)]
        super::entity::taken_pass_tests::after_take(self);
        let mut picked = Vec::new();
        projectiles.retain(|shot| {
            let Some(a) = shot.arrow.as_ref().filter(|a| !a.removed) else {
                return true;
            };
            let at = shot.position;
            let bounds = Aabb::new(
                Vec3::new(at.x - 0.25, at.y, at.z - 0.25),
                Vec3::new(at.x + 0.25, at.y + 0.5, at.z + 0.25),
            );
            if !bounds.intersects(reach) {
                return true;
            }
            let taken = match a.player_touch(creative) {
                Touch::Ignore => false,
                Touch::Take => true,
                // Inventory.add: a creative player takes what does not fit.
                Touch::Give(stack) => self.add_stack_to_inventory(stack).is_none() || creative,
            };
            if taken {
                let r = &mut self.world.random;
                let pitch = (r.next_float() - r.next_float()) * 1.4 + 2.0;
                self.audio.play(
                    "minecraft:entity.item.pickup",
                    Some([at.x, at.y, at.z]),
                    0.2,
                    pitch,
                );
                picked.push(shot.clone());
            }
            !taken
        });
        self.creatures.projectiles.restore(
            projectiles,
            horizon_client::join_seq::RestoreOrder::SurvivorsFirst,
        );
        for shot in picked {
            self.add_pickup(
                super::pickups::Taken::Arrow(Box::new(shot)),
                super::pickups::Collector::Player,
            );
        }
    }

    #[cfg(test)]
    pub(in crate::game) fn tick_projectiles_now(&mut self) -> Result<()> {
        self.tick_projectiles_until(
            horizon_client::join_seq::JoinSeq::UNJOINED,
            horizon_client::join_seq::JoinSeq::MAX,
            true,
        )
    }

    /// Ticks the projectiles whose join is in `lo..hi`, leaving the others for
    /// another pass (a waiting armor stand splits the batch at its join).
    pub(in crate::game) fn tick_projectiles_until(
        &mut self,
        lo: horizon_client::join_seq::JoinSeq,
        hi: horizon_client::join_seq::JoinSeq,
        sizes: bool,
    ) -> Result<()> {
        if self.creatures.projectiles.is_empty() {
            self.flush_lan_explosions();
            return self.flush_wind_bursts();
        }
        if sizes {
            self.native_projectile_sizes();
        }
        let ticking = self.entity_ticking_area();
        // `EntityTickList.forEach`: a projectile that joined during this
        // tick's entity pass (a mob's shot) first ticks on the next one; a
        // player's or a dispenser's, which join before the pass, tick now.
        let (mut round, has_each) = self.native_projectile_pre_batch(&ticking, lo, hi);
        // `ShulkerBullet.tick`: the bullet resolves its `EntityReference`
        // (`Target`) at the top of its tick, and a lookup that answers
        // nothing latches — `finalTarget` stays null for good, the bullet
        // falls, and its save writes no `Target`. Only a bullet that ticks
        // this pass resolves (past the joined-after-the-cutoff and
        // no-ticking-ticket skips the loop below makes): one that has not
        // ticked yet keeps its UUID, so a bullet saved before its first
        // tick — loaded with its target away, say — still saves its
        // `Target`, and only bullets carrying a retained UUID take part (a
        // summoned or remote one keeps the `Who` it was spawned with).
        // Runs after the native pre-batch, so the indices below still
        // match the list as the pre-batch left it (it can mutate it).
        let mut bullet_targets: Vec<(usize, Option<Who>)> = Vec::new();
        for (i, p) in self.creatures.projectiles.iter().enumerate() {
            let Some(uuid) = p.target_uuid else {
                continue;
            };
            if !matches!(p.kind, ProjectileKind::ShulkerBullet { .. })
                || p.join < lo
                || p.join >= hi
                || self.entity_joined_this_pass(p.id)
                || !ticking(p.position.x.floor() as i32, p.position.z.floor() as i32)
            {
                continue;
            }
            bullet_targets.push((i, self.bullet_target_who(uuid)));
        }
        if !bullet_targets.is_empty() {
            let mut bullet_targets = bullet_targets.into_iter().peekable();
            let mut i = 0;
            self.creatures.projectiles.for_each_mut(|p| {
                if bullet_targets.peek().is_some_and(|(at, _)| *at == i)
                    && let Some((_, who)) = bullet_targets.next()
                    && let ProjectileKind::ShulkerBullet { target, .. } = &mut p.kind
                {
                    *target = who;
                    if who.is_none() {
                        // Latched: the reference is gone, as vanilla's is.
                        p.target_uuid = None;
                    }
                }
                i += 1;
            });
        }
        let mut projectiles = self.creatures.projectiles.lift();
        // A mod may keep a projectile from a portal: it is asked with the projectile where its
        // flight ended, which then ticks again from before that flight, by the answer.
        let travel_asked = self.native_hears_travel();
        let mut answered: Option<(u32, bool)> = None;
        let mut proj_ids: Vec<u32> = if has_each || travel_asked {
            projectiles.iter().map(|p| p.id).collect()
        } else {
            Vec::new()
        };
        // Resolve online owners only if a surviving pearl needs a ticket.
        let mut online_player_uuids: Option<horizon_client::fast_hash::FxHashSet<[i32; 4]>> = None;
        let mut hits = Vec::new();
        // Shulker bullets a fire hurt destroyed in their tick.
        let mut burned = Vec::new();
        // The breezes that deflected a projectile, and where.
        let mut deflections: Vec<(u32, [f64; 3])> = Vec::new();
        let mut arrow_events = Vec::new();
        let mut shoot_events = Vec::new();
        let mut trails = Vec::new();
        let mut bubble_tops = Vec::new();
        let mut snow_contacts = Vec::new();
        let mut section_steps = section_steps::begin(self);
        let mut keep_flags = vec![true; projectiles.len()];
        let mut winds = std::mem::take(&mut self.creatures.pickable_projectile_targets);
        // The impacts the mods may cancel (`native_projectile_impact`), on a server.
        let hear = self.native_hears_impacts();
        let mut impacts: Vec<Impact> = Vec::new();
        let mut vehicle_winds = self.vehicle_winds();
        let mut cache = self.projectile_target_cache();
        let mut near: Vec<(Who, Aabb)> = Vec::new();
        let border = Some(self.border.bounds());
        // ThrownEnderpearl.tick: a dead player's pearl is discarded in
        // place of its tick while ender_pearls_vanish_on_death is on.
        let vanish = self
            .ui
            .rules
            .bool_at(horizon_client::gamerules::vanilla::ENDER_PEARLS_VANISH_ON_DEATH);
        // `#minecraft:redirectable_projectile`'s members this tick: what a
        // pearl, arrow or trident may strike (`Projectile.isPickable`).
        let redirectable_types = self.redirectable_types();
        // The projectiles of those types, listed once for the whole pass
        // (recomputed below if a per-entity hook changes the list), so each
        // projectile's search goes over these alone.
        let mut redirectable_candidates =
            redirectable_projectile_indices(&projectiles, &redirectable_types);
        // `Projectile.tick` handles a portal the projectile moved through before it handles
        // what it hit there. Few levels have a portal, and only those are asked.
        let mut portal_sections = std::mem::take(&mut self.portals.level.sections);
        let has_portals = self.remote.is_none() && self.level_may_hold_portal(&mut portal_sections);
        let portal_sections = std::cell::RefCell::new(portal_sections);
        let mut i = 0;
        while i < projectiles.len() {
            if projectiles[i].join < lo || projectiles[i].join >= hi {
                i += 1;
                continue;
            }
            if self.entity_joined_this_pass(projectiles[i].id) {
                i += 1;
                continue;
            }
            // ServerLevel.tick: losing an entity-ticking ticket must not
            // advance projectile flags or motion while its chunk unloads.
            let mut at = projectiles[i].position;
            // `AbstractHurtingProjectile.tick`'s discard, applied here
            // because a projectile outside the ticking area never reaches
            // its tick: on the server a hurting projectile in a chunk that
            // is gone is discarded, not frozen until the chunk returns.
            if self.remote.is_none()
                && projectiles[i].is_hurting()
                && !self.world.loaded(at.x.floor() as i32, at.z.floor() as i32)
            {
                keep_flags[i] = false;
                i += 1;
                continue;
            }
            if !ticking(at.x.floor() as i32, at.z.floor() as i32) {
                projectiles.update(i, |p| p.previous = at);
                i += 1;
                continue;
            }
            let current_id = projectiles[i].id;
            if round.canceled(current_id) {
                i += 1;
                continue;
            }
            let answer = answered.take().filter(|a| a.0 == current_id).map(|a| a.1);
            let mut current_join = projectiles[i].join;
            let current_kind = projectiles[i].entity_type();
            let each_here = has_each && round.each(current_kind);
            if each_here && answer.is_none() {
                let mut canceled = false;
                let proj_changed = self.projectile_yield_each(
                    &mut projectiles,
                    &mut proj_ids,
                    &mut keep_flags,
                    &mut impacts,
                    &mut cache,
                    |game| {
                        game.native_entity_tick_pre(
                            game.dim.id(),
                            current_id,
                            current_kind,
                            &mut canceled,
                        );
                    },
                );
                if proj_changed {
                    redirectable_candidates =
                        redirectable_projectile_indices(&projectiles, &redirectable_types);
                }
                if canceled {
                    round.cancel(current_id);
                    i = if proj_changed {
                        projectiles
                            .iter()
                            .position(|p| {
                                !self.entity_joined_this_pass(p.id) && p.join > current_join
                            })
                            .unwrap_or(projectiles.len())
                    } else {
                        i + 1
                    };
                    continue;
                }
                if proj_changed {
                    let Some(new_i) = projectiles.iter().position(|p| p.id == current_id) else {
                        i = projectiles
                            .iter()
                            .position(|p| {
                                !self.entity_joined_this_pass(p.id) && p.join > current_join
                            })
                            .unwrap_or(projectiles.len());
                        continue;
                    };
                    i = new_i;
                    current_join = projectiles[i].join;
                }
                at = projectiles[i].position;
            }
            #[cfg(feature = "state-digest")]
            if answer.is_none() {
                self.trace_dispatch(&projectiles[i], false);
            }
            horizon_threads::work::set_chunk(
                horizon_core::jmath::floor_i32(at.x) >> 4,
                horizon_core::jmath::floor_i32(at.z) >> 4,
            );
            horizon_threads::work::set_entity(horizon_threads::work::entity_id(current_kind));
            // A ghast's fireball or a wind charge is pickable, so a pearl, an
            // arrow or a trident can strike it (`Projectile.isPickable`,
            // `Projectile.onHit`).
            winds.clear();
            // A stuck arrow reads no box this tick (`arrows::reads_targets`).
            if matches!(projectiles[i].kind, ProjectileKind::EnderPearl)
                || projectiles[i].arrow.is_some()
                    && horizon_client::arrows::reads_targets(&projectiles[i])
            {
                pickable_projectile_hitboxes_with_tags_into(
                    &projectiles,
                    &redirectable_candidates,
                    &keep_flags,
                    i,
                    &redirectable_types,
                    &mut winds,
                );
            }
            let pearl_chunk_before = matches!(projectiles[i].kind, ProjectileKind::EnderPearl)
                .then(|| Self::chunk_of(at));
            let mut redirect = None;
            let met = std::cell::Cell::new(None);
            let to_ask = has_portals && travel_asked && answer.is_none();
            let unflown = to_ask.then(|| projectiles[i].clone());
            {
                // A projectile's tick reads blocks, fluids and boxes, never the teams: their pass over
                // every entity ran once per projectile (`mob_teams`).
                let w = self.mob_world_base_without_teams(&[]);
                let rain = self.arrow_rain();
                let leaves = |p: &Projectile, from: Vec3| {
                    let owner = super::nether_portal::pearl_owner(p);
                    let sections = &mut portal_sections.borrow_mut();
                    if answer != Some(false) {
                        met.set(self.portal_in_flight(p, from, p.position, owner, sections));
                    }
                    met.get().is_some()
                };
                let mut scene = self.arrow_scene(&rain);
                if has_portals {
                    scene.portals = Some(&leaves);
                }
                projectiles.update(i, |p| {
                    if vanish
                        && matches!(p.kind, ProjectileKind::EnderPearl)
                        && (p.owner == Some(Who::Player)
                            && p.guest
                                .map_or(cache.host_dead, |c| cache.dead_guests.contains(&c))
                            || p.owner_uuid
                                .is_some_and(|u| cache.dead_guest_uuids.contains(&u)))
                    {
                        keep_flags[i] = false;
                        return;
                    }
                    // The projectile as it was, to fly on if a mod cancels its impact.
                    let before = (hear && !p.stuck).then(|| p.clone());
                    let wind_before = vehicle_winds.before(p, &self.crystals);
                    let mob_shot = !matches!(p.owner, Some(Who::Player));
                    // A player's arrows, snowballs and eggs meet every player; a
                    // guest's flies from that guest (Projectile.getOwner), not
                    // from the host, until it has left them.
                    let pvp = !mob_shot && super::lan_pvp::meets_players(&p.kind);
                    let shooter = p
                        .guest
                        .filter(|_| pvp)
                        .and_then(|c| cache.guest_entities.iter().find(|(g, _)| *g == c))
                        .map(|&(_, id)| Who::Mob(id));
                    if shooter.is_some() {
                        p.owner = shooter;
                    }
                    let use_guests = (mob_shot || pvp) && cache.has_guests;
                    if p.arrow.is_some() && !horizon_client::arrows::reads_targets(p) {
                        // A stuck arrow's tick asks no box: none is gathered for it (thousands of
                        // arrows lie in the ground after a battle).
                        near.clear();
                    } else {
                        let reach = horizon_client::projectile_reach::TargetCells::reach(
                            p.position,
                            p.velocity,
                            p.acceleration_power().unwrap_or(0.0),
                        );
                        let shulker_target = match p.kind {
                            ProjectileKind::ShulkerBullet { target, .. } => target,
                            _ => None,
                        };
                        let mut named = [Who::Player; 2];
                        let mut n = 0;
                        for who in p.collision_owner().into_iter().chain(shulker_target) {
                            named[n] = who;
                            n += 1;
                        }
                        if use_guests {
                            if std::mem::take(&mut cache.guests_due) {
                                (cache.targets_guests, cache.cells_guests) =
                                    self.lan_projectile_guest_cells(&cache.targets);
                            }
                            cache.cells_guests.select(
                                &cache.targets_guests,
                                reach,
                                &named[..n],
                                &mut near,
                            );
                        } else {
                            cache
                                .cells
                                .select(&cache.targets, reach, &named[..n], &mut near);
                        }
                        // The pickable projectiles come after the entities.
                        near.extend_from_slice(&winds);
                    }
                    let (mut keep, mut hit) = if p.arrow.is_some() {
                        // The owner's root-vehicle tree: until the arrow has
                        // left it none of it can be hit, and the tree is only
                        // gathered while that is still to decide.
                        if p.left_owner || !horizon_client::arrows::reads_targets(p) {
                            horizon_client::arrows::tick_tree(p, &scene, &near, &[], &[])
                        } else {
                            let (who, boxes) = self.thrown_ridden(p.collision_owner(), &near);
                            horizon_client::arrows::tick_tree(p, &scene, &near, &who, &boxes)
                        }
                    } else {
                        if cache.free_stands {
                            self.drop_no_physics_stands(&p.kind, &mut near);
                        }
                        p.tick(&ProjWorld {
                            w: &w,
                            targets: &near,
                            border,
                        })
                    };
                    if has_portals && p.arrow.is_none() && hit != Hit::None {
                        let hit_at = p.position;
                        if matches!(p.kind, ProjectileKind::ShulkerBullet { .. }) {
                            // `ShulkerBullet.tick` goes the whole way of its motion.
                            p.position = p.previous.add_vector(p.velocity);
                        }
                        if leaves(p, p.previous) {
                            (keep, hit) = (true, Hit::None);
                        } else {
                            p.position = hit_at;
                        }
                    }
                    if shooter.is_some() {
                        p.owner = Some(Who::Player);
                    }
                    if to_ask && met.get().is_some() {
                        return;
                    }
                    // A contact of a projectile without horizontal motion makes nothing (`powder_snow_particle`:
                    // `particle_velocity` refuses it before any draw), so its sweep is skipped: every arrow stuck in
                    // the ground swept its cells each tick.
                    let snow_moot = p.velocity.x == 0.0 && p.velocity.z == 0.0;
                    if !snow_moot
                        && ((p.is_thrown() && !matches!(p.kind, ProjectileKind::LlamaSpit))
                            || p.is_arrow() && p.arrow.as_ref().is_none_or(|a| !a.no_physics))
                    {
                        for block in horizon_client::powder_snow::contacts(
                            p.previous,
                            p.position,
                            p.bounds(),
                            false,
                            |at| w.block_name(at.x, at.y, at.z) == "minecraft:powder_snow",
                        ) {
                            snow_contacts.push((block, p.position, p.velocity));
                        }
                    }
                    if let Some(at) = p.take_shoot_event() {
                        shoot_events.push((p.owner, p.guest, [at.x, at.y, at.z]));
                    }
                    if p.take_fire_destroyed() {
                        burned.push(p.clone());
                    }
                    use horizon_client::arrows::{ArrowEvent, ArrowSound, BlockReaction};
                    let (pitch, blocks) = p.take_put_out();
                    let owner = (p.owner, p.guest, p.owner_uuid);
                    for pos in blocks {
                        let event = self.projectile_reaction(owner, pos, BlockReaction::PutOut);
                        arrow_events.extend(event.map(|event| (p.position, event)));
                    }
                    arrow_events.extend(pitch.map(|pitch| {
                        let (sound, volume) = (ArrowSound::Extinguish, 0.7);
                        let event = ArrowEvent::Sound {
                            sound,
                            volume,
                            pitch,
                        };
                        (p.position, event)
                    }));
                    // AbstractHurtingProjectile.tick ends with createParticleTrail.
                    if super::remote_projectiles::has_smoke_trail(&p.kind) {
                        trails.push(p.position);
                    }
                    collect_pearl_bubble_tops(&w, p, keep, hit, &mut bubble_tops);
                    let events_from = arrow_events.len();
                    if let Some(a) = p.arrow.as_mut() {
                        arrow_events.extend(a.events.drain(..).map(|e| {
                            if e == horizon_client::arrows::ArrowEvent::ShootEvent {
                                shoot_events.push((p.owner, p.guest, p.position.components()));
                            }
                            (p.position, e)
                        }));
                    }
                    let wind = matches!(
                        p.kind,
                        ProjectileKind::WindCharge | ProjectileKind::BreezeWindCharge
                    );
                    // Entity.deflection: a breeze turns every projectile but wind charges away.
                    if let Hit::Entity {
                        who: Who::Mob(id),
                        at,
                    } = hit
                        && !wind
                        && cache.breezes.contains(&id)
                    {
                        // `Projectile.hitTargetOrDeflectSelf`: the same
                        // deflector again neither deflects (no draw, no
                        // sound) nor runs `onHit`; it only turns back once.
                        let first = p.last_deflected_by != Some(id);
                        if first {
                            super::wind::reverse(p);
                            p.last_deflected_by = Some(id);
                        }
                        if p.arrow.is_some() {
                            horizon_client::arrows::finish_entity_hit(
                                p,
                                &scene,
                                EntityHit::Deflected,
                            );
                            let a = p.arrow.as_mut().expect("an arrow");
                            arrow_events.extend(a.events.drain(..).map(|e| {
                                if e == horizon_client::arrows::ArrowEvent::ShootEvent {
                                    shoot_events.push((p.owner, p.guest, p.position.components()));
                                }
                                (p.position, e)
                            }));
                        }
                        if first {
                            deflections.push((id, [at.x, at.y, at.z]));
                        }
                        return;
                    }
                    // AbstractWindCharge.tick: out of the world's top it bursts.
                    if wind && keep && super::wind::above_the_top(self.world.shape, p.position.y) {
                        hits.push((
                            p.clone(),
                            Hit::Block {
                                pos: [0; 3],
                                at: p.position,
                                face: [0; 3],
                            },
                        ));
                        keep_flags[i] = false;
                        return;
                    }
                    vehicle_winds.met(p.id, wind_before, hit, &self.crystals);
                    if hit != Hit::None {
                        if let Some(before) = before {
                            impacts.push(Impact {
                                index: i,
                                before,
                                hit,
                                hit_slot: hits.len(),
                                events: events_from..arrow_events.len(),
                            });
                        }
                        hits.push((p.clone(), hit));
                    }
                    keep_flags[i] = keep;
                    // Projectile.onHit: the redirectable projectile it hit (a ghast's
                    // fireball or a wind charge) turns before its own tick.
                    if let Hit::Entity {
                        who: Who::Mob(id), ..
                    } = hit
                        && let Some(j) = pickable_projectile_hit(id)
                    {
                        redirect = Some((j, (p.owner, p.owner_uuid, p.guest)));
                    }
                });
            }
            if let Some(way) = met.get().filter(|_| answer.is_none()) {
                if let Some(unflown) = unflown {
                    let flown = (projectiles[i].position, projectiles[i].velocity);
                    let mut may = false;
                    let proj_changed = self.projectile_yield_each(
                        &mut projectiles,
                        &mut proj_ids,
                        &mut keep_flags,
                        &mut impacts,
                        &mut cache,
                        |game| may = game.may_leave_by(current_id, way),
                    );
                    if proj_changed {
                        redirectable_candidates =
                            redirectable_projectile_indices(&projectiles, &redirectable_types);
                    }
                    // One the mod moved, turned or discarded is done for this tick.
                    let target = super::commands::Target::Projectile(current_id);
                    let here = projectiles.iter().position(|p| {
                        p.id == current_id
                            && (p.position, p.velocity) == flown
                            && !self.persist.removals.contains(&target)
                    });
                    if let Some(here) = here {
                        projectiles.store_back(here, unflown);
                        answered = Some((current_id, may));
                    }
                    i = here
                        .or_else(|| {
                            projectiles.iter().position(|p| {
                                !self.entity_joined_this_pass(p.id) && p.join > current_join
                            })
                        })
                        .unwrap_or(projectiles.len());
                    continue;
                }
                self.may_leave_by(current_id, way);
            }
            // `AbstractHurtingProjectile.tick` ignites a fireball every tick, and
            // `Entity.igniteForTicks` clears its freeze.
            if projectiles[i].kind.is_item_fireball()
                && let Some(horizon_core::nbt::Tag::Compound(raw)) =
                    self.persist.raw.get_mut(&current_id)
            {
                raw.remove(&"TicksFrozen".into());
            }
            if let Some((j, (owner, owner_uuid, guest))) = redirect {
                let look = self.owner_look(owner, guest);
                projectiles.update(j, |wind| {
                    super::deflect::aim_deflect(wind, look, owner, owner_uuid, guest);
                });
            }
            keep_flags[i] = keep_flags[i]
                && section_steps::record(
                    self,
                    &mut section_steps,
                    projectiles.get(i),
                    at,
                    keep_flags[i],
                );
            // `ThrownEnderpearl.tick`: decrement the per-pearl ticket timer
            // after a surviving tick, and refresh the radius-2 ticket only
            // when the timer runs out or the pearl crossed a chunk border.
            let pearl_ticket_refresh = if keep_flags[i]
                && !self.options.execution_role.is_client()
                && matches!(projectiles[i].kind, ProjectileKind::EnderPearl)
            {
                let chunk = Self::chunk_of(projectiles[i].position);
                let chunk_before = pearl_chunk_before.unwrap_or(chunk);
                let timer = projectiles.update(i, |pearl| {
                    pearl.ender_pearl_ticket_timer = pearl.ender_pearl_ticket_timer.wrapping_sub(1);
                    pearl.ender_pearl_ticket_timer
                });
                (timer <= 0 || chunk_before != chunk).then_some(chunk)
            } else {
                None
            };
            let pearl_ticket_chunk = if let Some(chunk) = pearl_ticket_refresh
                && let Some(owner) = projectiles[i].owner_uuid
            {
                let online =
                    online_player_uuids.get_or_insert_with(|| {
                        let mut owners = horizon_client::fast_hash::FxHashSet::default();
                        // A local host has a player body but no guest connection.
                        // Do not use the saved world owner's UUID when no host is present.
                        if self.player.is_some()
                            && self.lan_acting.is_none()
                            && let Some(uuid) = self.level.player_uuid
                        {
                            owners.insert(uuid);
                        }
                        if let Some(host) = self.lan.as_ref() {
                            owners.extend(
                                host.hub
                                    .guests
                                    .iter()
                                    .filter(|guest| guest.participates_online())
                                    .map(|guest| {
                                        horizon_client::lan::playerdata::uuid_ints(guest.uuid)
                                    }),
                            );
                            // Other region games own their guests, but this level
                            // still ticks pearls that entered its chunks.
                            owners.extend(host.hub.roster_others_list().into_iter().map(|entry| {
                                horizon_client::lan::playerdata::uuid_ints(entry.uuid)
                            }));
                        }
                        owners
                    });
                if online.contains(&owner) {
                    projectiles.update(i, |pearl| {
                        pearl.ender_pearl_ticket_timer =
                            horizon_client::ticket_levels::ENDER_PEARL_TICKET_REFRESH;
                    });
                    Some(chunk)
                } else {
                    None
                }
            } else {
                None
            };
            if let Some(chunk) = pearl_ticket_chunk {
                self.tickets.add_ender_pearl(chunk);
            }
            if each_here {
                let proj_changed = self.projectile_yield_each(
                    &mut projectiles,
                    &mut proj_ids,
                    &mut keep_flags,
                    &mut impacts,
                    &mut cache,
                    |game| {
                        game.native_entity_tick_post(game.dim.id(), current_id, current_kind);
                    },
                );
                if proj_changed {
                    redirectable_candidates =
                        redirectable_projectile_indices(&projectiles, &redirectable_types);
                }
                i = if proj_changed {
                    projectiles
                        .iter()
                        .position(|p| !self.entity_joined_this_pass(p.id) && p.join > current_join)
                        .unwrap_or(projectiles.len())
                } else {
                    i + 1
                };
            } else {
                i += 1;
            }
        }
        horizon_threads::work::clear_work();
        self.portals.level.sections = portal_sections.into_inner();
        self.creatures.pickable_projectile_targets = winds;
        for (block, position, movement) in snow_contacts {
            self.powder_snow_particle(block, position, movement);
        }
        let last_ticked_join = projectiles
            .iter()
            .filter(|p| p.join >= lo && p.join < hi)
            .map(|p| p.join)
            .max();
        let listed = keep_flags.clone();
        let mut idx = 0;
        if impacts.is_empty() {
            projectiles.retain(|_| {
                let keep = keep_flags[idx];
                idx += 1;
                keep
            });
        } else {
            // Keep the owners of impacts that may replay alive until the verdict.
            let mut removed = projectiles
                .extract_if(|_| {
                    let take = !keep_flags[idx];
                    idx += 1;
                    take
                })
                .collect();
            self.native_settle_impacts(
                &mut projectiles,
                &mut removed,
                &listed,
                impacts,
                &mut hits,
                &mut arrow_events,
            );
        }
        for (owner, guest, at) in shoot_events {
            self.with_projectile_dispatch(&mut projectiles, |game| {
                game.projectile_shoot_event(owner, guest, at);
            });
        }
        self.smoke_trails(trails);
        self.dragon_breath_trails();
        for pos in bubble_tops {
            self.bubble_column_particles(pos);
        }
        // Breeze.onProjectileDeflect: level.playSound(null, breeze,
        // BREEZE_DEFLECT, HOSTILE, 1, 1).
        for (breeze, at) in deflections {
            let sound = LevelSound::new("minecraft:entity.breeze.deflect", at, 1.0, 1.0)
                .in_source(SoundSource::Hostile);
            self.play_bound_sound(sound, breeze, None);
        }
        for (at, event) in arrow_events {
            self.arrow_event(at, event);
        }
        // `Entity.applyEffectsFromBlocks` sweeps the original cohort by join identity:
        // settlement can remove rows or append hook spawns. Contacts need the lent
        // level here, after the read-only borrow, each still in this batch's tick.
        for i in 0..projectiles.len() {
            if projectiles[i].join < lo
                || last_ticked_join.is_none_or(|last| projectiles[i].join > last)
            {
                continue;
            }
            // A canceled tick skips the flight and its block contacts alike:
            // `applyEffectsFromBlocks` is part of the tick that did not run.
            if round.canceled(projectiles[i].id) {
                continue;
            }
            projectiles.update(i, |p| self.sweep_projectile_inside(p));
        }
        self.creatures.projectiles.restore(
            projectiles,
            horizon_client::join_seq::RestoreOrder::SpawnsFirst,
        );
        section_steps::finish(self, section_steps);
        for mut p in burned {
            // `ShulkerBullet.hurtServer`: the hurt sound and crit burst, then
            // `destroy` (its entity_damage game event) as the bullet goes.
            let at = [p.position.x, p.position.y, p.position.z];
            self.audio
                .play("minecraft:entity.shulker_bullet.hurt", Some(at), 1.0, 1.0);
            if let Some(ty) = horizon_client::particles::ParticleType::from_name("crit") {
                let options = horizon_client::particles::ParticleOptions::simple(ty);
                self.particles
                    .send_particles(&options, at, [0.2, 0.2, 0.2], 0.0, 15);
                self.lan_level_particles(&options, at, [0.2, 0.2, 0.2], 0.0, 15, None);
            }
            self.shulker_bullet_destroyed(&p);
            if p.take_lava_destroyed() {
                // `Entity.lavaHurt` after the hurt took: the generic burn,
                // pitched off the bullet's own random — one draw from a
                // bullet nothing draws from again.
                let pitch = 2.0 + p.entity_random().next_float() * 0.4;
                self.audio
                    .play("minecraft:entity.generic.burn", Some(at), 0.4, pitch);
            }
        }
        self.native_tick_post_batch(round);
        for (p, hit) in hits {
            let Some((mut p, hit)) = self.broken_vehicle_retick(p, hit, &mut vehicle_winds) else {
                continue;
            };
            // A player's arrow on another player lands as the victim's hurt.
            if let Some(victim) = self.projectile_pvp_victim(&p, hit) {
                self.projectile_hits_player(&p, hit, victim)?;
                continue;
            }
            // A guest's projectile lands as theirs: a pearl takes them, what
            // it hurts answers to them. One hitting the host (`Who::Player`
            // here) contacts the host, but a pearl still takes its thrower.
            let hits_host = matches!(
                hit,
                Hit::Entity {
                    who: Who::Player,
                    ..
                }
            );
            // A pearl that loaded before its thrower joined this game, or on a connection they have left since, is
            // theirs: it takes them.
            if let Some(conn) = self.pearl_thrower_here(&p) {
                (p.owner, p.guest) = (Some(Who::Player), Some(conn));
            } else if p.kind == ProjectileKind::EnderPearl
                && p.owner_uuid.is_some()
                && p.guest.take().is_some()
            {
                p.owner = None;
            }
            // One whose thrower another region holds takes them too.
            let far_owner = (p.guest.is_none()
                && p.kind == horizon_client::projectiles::ProjectileKind::EnderPearl)
                .then(|| self.far_pearl_owner_by_uuid(&p))
                .flatten();
            if let Some(uuid) = far_owner {
                self.land_far_pearl(&p, hit, uuid)?;
                continue;
            }
            match p.guest {
                Some(conn) if !hits_host || p.kind == ProjectileKind::EnderPearl => {
                    // Name the host by id across the swap. Who::Player will
                    // refer to the thrower during the teleport hook.
                    let hit = if let Hit::Entity {
                        who: Who::Player,
                        at,
                    } = hit
                    {
                        let attack = self.projectile_attack(&p);
                        let refused = !self.projectile_hit_on_host_allowed(conn);
                        self.with_attack(attack, |g| g.pearl_player_contact(&p, refused));
                        Hit::Entity {
                            who: Who::Mob(self.own_entity_id() as u32),
                            at,
                        }
                    } else {
                        hit
                    };
                    self.guest_projectile_hit(conn, &mut p, hit)?;
                }
                Some(conn)
                    if p.owner == Some(Who::Player)
                        && matches!(
                            p.kind,
                            ProjectileKind::Arrow { .. }
                                | ProjectileKind::IceBall
                                | ProjectileKind::WindCharge
                        )
                        && !self.projectile_hit_on_host_allowed(conn) =>
                {
                    // Refuse damage but still let the projectile bounce, break or burst.
                    let saved = std::mem::replace(&mut self.combat.refuse_player_hit, true);
                    let result = self.projectile_hit(&p, hit);
                    self.combat.refuse_player_hit = saved;
                    result?;
                }
                _ => self.projectile_hit(&p, hit)?,
            }
            // ShulkerBullet.onHit ends with `destroy`, whatever the bullet hit.
            if matches!(p.kind, ProjectileKind::ShulkerBullet { .. }) {
                self.shulker_bullet_destroyed(&p);
            }
        }
        self.flush_lan_explosions();
        self.flush_wind_bursts()
    }

    /// `ServerPlayer.hurtServer` checks the shooter's team before projectile damage.
    fn projectile_hit_on_host_allowed(&mut self, shooter: u32) -> bool {
        let attacker = self
            .lan
            .as_ref()
            .and_then(|host| host.hub.guest(shooter))
            .and_then(|g| self.score.board.players_team(&g.name));
        self.player_may_harm(self.player_team(), attacker)
            && self.secondary_hit_on_host_allowed(shooter)
    }

    /// `LivingEntity.hurtServer`'s `setLastHurtByPlayer` for a projectile a
    /// player owns (a fireball they turned back): the kill is theirs, so a
    /// guest's (the host on its server thread too) reaches their statistics
    /// and `player_killed_entity`, as the arrow's hit does.
    fn player_hurt_mob(&mut self, p: &Projectile, id: u32) {
        if p.owner == Some(Who::Player) {
            self.remember_mob_player_credit(id);
        }
    }
    /// `LivingEntity.hurtServer` for a snowball, egg or pearl (`kind`) that hurt the mob `id`,
    /// 0 damage included: the hit is its owner's, and a player's fires PLAYER_HURT_ENTITY.
    fn thrown_hurt_mob(&mut self, p: &Projectile, id: u32, kind: &str, amount: f32) {
        self.player_hurt_mob(p, id);
        if p.owner == Some(Who::Player)
            && let Some(m) = self.mobs.iter().find(|m| m.id == id)
            && m.hurt_tail_ran
        {
            let victim = self.mob_entity(m);
            let direct = self.projectile_view(kind, p.position, |g| g.projectile_nbt(p));
            self.player_hit(&victim, "minecraft:thrown", Some(direct), amount);
        }
    }
    /// `ThrowableBallProjectile.onHitEntity` for a snowball, an ice ball or a mod's
    /// copy of the snowball (`kind`): `amount` of thrown damage, and a mob it hurt
    /// for more than 0 runs its post-attack effects. A boat or minecart is shaken
    /// even by 0 (`VehicleEntity.hurtServer`).
    fn ball_hit_entity(
        &mut self,
        p: &Projectile,
        hit: Hit,
        kind: &str,
        amount: f32,
        source: Damage,
        aim: Option<horizon_client::mobs::Aim>,
    ) {
        match hit {
            Hit::Entity {
                who: Who::Mob(id), ..
            } => {
                if !self.mobs.iter().any(|m| m.id == id) {
                    self.hurt_vehicle(p, id, amount);
                } else if self.damage_projectile_with_weapon(p, id, amount, source, aim) {
                    self.thrown_hurt_mob(p, id, kind, amount);
                    if amount > 0.0 {
                        self.shot_post_attack(p, Who::Mob(id), kind, "minecraft:thrown");
                    }
                }
            }
            // Player.hurtServer observes invulnerability before refusing 0 damage.
            Hit::Entity {
                who: Who::Player, ..
            } => {
                let from = [p.previous.x, p.previous.y, p.previous.z];
                self.mob_hits_player(amount, from, "minecraft:thrown");
            }
            Hit::None | Hit::Block { .. } => {}
        }
    }
    /// `ThrownEnderpearl.onHitEntity` asks the struck player to take
    /// zero damage. The teleport belongs to the thrower independently.
    fn pearl_player_contact(&mut self, p: &Projectile, refused: bool) {
        // A host or guest contact can run outside projectile_hit_landed.
        self.combat.projectile_owner = match p.owner {
            Some(Who::Mob(id)) => Some(id),
            _ => None,
        };
        self.combat.projectile_direct =
            Some(self.target_name(super::commands::Target::Projectile(p.id)));
        // A pearl that comes back to its thrower still checks PvP and
        // friendly fire before the zero-damage contact.
        let refused = refused
            || (p.owner == Some(Who::Player)
                && p.guest == self.lan_acting
                && !self.player_may_harm(self.player_team(), self.player_team()));
        let saved = std::mem::replace(&mut self.combat.refuse_player_hit, refused);
        self.mob_hits_player(
            0.0,
            [p.previous.x, p.previous.y, p.previous.z],
            "minecraft:thrown",
        );
        self.combat.refuse_player_hit = saved;
    }

    /// A pearl that lands here whose thrower, the player `uuid`, another region holds: it lands here, and takes
    /// them there (region_entities.rs).
    fn land_far_pearl(&mut self, p: &Projectile, hit: Hit, uuid: u128) -> Result<()> {
        let mut here = p.clone();
        here.owner = None;
        here.guest = None;
        // A crystal's hit slot is invalid once the impact destroys it.
        let impact = mod_api::__private::listened(mod_api::HookId::EnderPearlTeleport)
            .then(|| self.pearl_impact(p.id, hit));
        self.projectile_hit(&here, hit)?;
        let cooldown = self.pearl_portal_cooldown(p.id) > 0;
        if let Some(impact) = impact {
            self.send_far_pearl_hit(uuid, p.previous, cooldown, impact);
        } else {
            self.send_far_pearl(uuid, p.previous, cooldown);
        }
        Ok(())
    }
    /// `projectile_hit` for a projectile the guest `conn` shot, run as them;
    /// without a live owner when they have left.
    pub(super) fn guest_projectile_hit(
        &mut self,
        conn: u32,
        p: &mut Projectile,
        hit: Hit,
    ) -> Result<()> {
        // A pearl whose thrower another region holds now: it lands here, and takes them there
        // (region_entities.rs).
        if p.kind == horizon_client::projectiles::ProjectileKind::EnderPearl
            && let Some(uuid) = self.far_pearl_owner(conn)
        {
            return self.land_far_pearl(p, hit, uuid);
        }
        // A pearl takes its owner from their own level (ThrownEnderpearl.onHit).
        let pearl = matches!(p.kind, ProjectileKind::EnderPearl);
        let level = self
            .lan
            .as_ref()
            .and_then(|host| host.hub.guest(conn))
            .filter(|_| pearl)
            .map(|g| super::Dim::from_id(&g.dimension));
        let result = super::server_travel::pearl_owner::with_owner_level(level, || {
            self.as_guest(conn, |g| g.projectile_hit(p, hit))
        });
        // The mob hit now answers to the guest (LivingEntity.lastHurtByPlayer).
        if result.is_some()
            && self
                .lan
                .as_ref()
                .and_then(|host| host.hub.guest(conn))
                .is_some_and(|guest| guest.participates_online())
            && let Hit::Entity {
                who: Who::Mob(id), ..
            } = hit
            && self.mobs.iter().any(|m| m.id == id)
        {
            self.bind_mob_attacker(id, Some(conn));
        }
        match result {
            Some(r) => r,
            None => {
                // Keep the saved UUID, but do not transfer the hit (or a
                // reflected fireball's blast) to the host.
                p.owner = None;
                p.guest = None;
                self.projectile_hit(p, hit)
            }
        }
    }
    /// `EnchantmentHelper.doPostAttackEffectsWithItemSource` after the shot
    /// `p` (its `direct` entity, a hit of `damage_type`) hurt `who`: the
    /// victim's own post-attack enchantments answer the shooter (Thorns),
    /// then the firing weapon's attacker effects land on the victim.
    pub(super) fn shot_post_attack(
        &mut self,
        p: &Projectile,
        who: Who,
        direct: &str,
        damage_type: &str,
    ) {
        if let Who::Mob(id) = who {
            self.mob_post_attack(id, p.owner, Some(direct), Some(damage_type));
        }
        // `AbstractArrow.getWeaponStack`: the bow or crossbow an arrow was
        // shot from, a thrown trident's own stack. A projectile with no
        // weapon stack (a fireball, a spit) has no attacker loop. A generic
        // trident on a mob is the exception: its caller runs the trident
        // item's own loop (`item_post_attack`, with ownerless/gone-owner
        // and burst handling this loop lacks), so running it here too
        // would apply the weapon loop twice; on a player victim that
        // caller loop returns without running, so it runs here instead.
        let weapon = match p.kind {
            ProjectileKind::Trident { .. } if matches!(who, Who::Mob(_)) => None,
            ProjectileKind::Trident { .. } => p.arrow.as_ref().map(|a| a.pickup_item.clone()),
            _ => p.arrow.as_ref().and_then(|a| a.fired_from_weapon.clone()),
        };
        if let Some(weapon) = weapon {
            self.projectile_weapon_post_attack(p.owner, &weapon, who, direct, damage_type);
        }
    }
    /// A projectile's hurt of `amount` on the boat or minecart `id`
    /// (`VehicleEntity.hurtServer`): even 0 shakes it (`Snowball`, `ThrownEgg`,
    /// `ThrownEnderpearl` `.onHitEntity`), 5 from a small fireball destroys it.
    pub(super) fn hurt_vehicle(&mut self, p: &Projectile, id: u32, amount: f32) {
        let (cause, creative) = self.projectile_source(p.owner, p.guest);
        let damage_kind = self.projectile_damage_kind(p);
        let damage_type = source_damage_type(Damage {
            kind: damage_kind,
            attacker: p.owner,
            from: None,
            attacker_species: None,
            direct: false,
            direct_on_fire: false,
        });
        if let Some(i) = self.boats.iter().position(|b| b.id == id) {
            let kind = self.boats[i].entity_type();
            if !self.vehicle_refuses_projectile(p, id, &kind, damage_type) {
                self.hurt_boat_by(i, amount, creative, cause);
            }
        } else if let Some(i) = self.carts.iter().position(|c| c.id == id) {
            let kind = self.carts[i].kind.id();
            if !self.vehicle_refuses_projectile(p, id, kind, damage_type) {
                self.hurt_cart(
                    i,
                    amount,
                    creative,
                    false,
                    super::minecarts::CartHit::projectile(p.owner, p.guest),
                );
            }
        }
    }
    /// Whether the per-source invulnerability hook rejects a projectile hit on a vehicle.
    fn vehicle_refuses_projectile(
        &mut self,
        p: &Projectile,
        id: u32,
        kind: &str,
        damage_type: &str,
    ) -> bool {
        let causing = match p.owner {
            Some(Who::Player) => match p.guest {
                Some(conn) => self.command_guest(conn).map_or(0, |g| g.entity_id),
                None => self.own_entity_id(),
            },
            Some(Who::Mob(id)) => id as i32,
            None => 0,
        };
        let source = horizon_client::health::HurtSource {
            damage_type,
            causing,
            direct: p.id as i32,
            position: Some([p.position.x, p.position.y, p.position.z]),
        };
        let creative = match p.owner {
            Some(Who::Player) => match p.guest {
                Some(conn) => self.command_guest(conn).is_some_and(|g| g.creative()),
                None => self.creative,
            },
            _ => false,
        };
        let vanilla = self.saved_refuses_damage(id, damage_type, creative);
        crate::game::entity::damage_level_of!(self, scoped).invulnerability_check(
            horizon_client::health::Hurting::Entity(id as i32, kind, source),
            vanilla,
        )
    }
    /// `BellBlock.onProjectileHit`: a projectile that strikes the bell proper
    /// rings it, and a player's shot counts as the player's ring.
    pub(super) fn bell_projectile_hit(
        &mut self,
        p: &ProjectileHitter,
        pos: [i32; 3],
        at: Vec3,
        face: [i32; 3],
    ) {
        let Some(face) = Direction::ALL.into_iter().find(|d| d.normal() == face) else {
            return;
        };
        let block = BlockPos::new(pos[0], pos[1], pos[2]);
        // The level is built only for a bell.
        let rang = self.with_level_at_class(
            pos,
            horizon_world::level::classes::Class::Bell,
            |b, level, ticks| b.bell_projectile_hit(level, ticks, block, face, at.y),
        );
        if rang {
            let _ = self.process_level_events();
            if p.owner == Some(Who::Player) {
                self.award_custom_stat("bell_ring", 1);
            }
        }
    }
    /// `onProjectileHit` of `AmethystBlock` (budding amethyst inherits it) and
    /// `AmethystClusterBlock` (the cluster and the buds): a projectile that
    /// strikes one rings the chime there.
    pub(super) fn amethyst_projectile_hit(&mut self, pos: [i32; 3]) {
        let state = self.world.block(pos[0], pos[1], pos[2]);
        let facts = self.res.facts().get(state);
        if !facts.has_class("AmethystBlock") && !facts.has_class("AmethystClusterBlock") {
            return;
        }
        let pitch = 0.5 + self.world.random.next_float() * 1.2;
        self.level_events
            .push(horizon_world::level::LevelEvent::Sound {
                pos: BlockPos::new(pos[0], pos[1], pos[2]),
                sound: "minecraft:block.amethyst_block.chime".into(),
                volume: 1.0,
                pitch,
            });
        let _ = self.process_level_events();
    }
    /// `onProjectileHit` of chorus flowers, decorated pots and speleothems
    /// (pointed dripstone, sulfur spikes): an impact projectile
    /// (`#impact_projectiles`) breaks the block when `Projectile.mayInteract`
    /// and `Projectile.mayBreak` allow it, which takes the
    /// `projectiles_can_break_blocks` rule and a shooter that may break blocks
    /// (`Projectile.ownerCanBreakBlock`): a mob needs mob_griefing, a player
    /// in adventure mode the projectile's own `can_break` predicate matching,
    /// and so does one without an owner where new players start in it. A pot
    /// is cracked first (flags 260).
    pub(in crate::game) fn projectile_breaks_block(&mut self, p: &Projectile, pos: [i32; 3]) {
        let impact = matches!(
            p.kind,
            ProjectileKind::Arrow { .. }
                | ProjectileKind::Trident { .. }
                | ProjectileKind::Snowball
                | ProjectileKind::IceBall
                | ProjectileKind::Thrown(_)
                | ProjectileKind::Egg
                | ProjectileKind::SmallFireball
                | ProjectileKind::LargeFireball { .. }
                | ProjectileKind::WitherSkull { .. }
                | ProjectileKind::WindCharge
                | ProjectileKind::BreezeWindCharge
        );
        if !impact {
            return;
        }
        let trident_speed = match p.kind {
            ProjectileKind::Trident { .. } => p.arrow.as_ref().map(|a| a.hit_speed),
            _ => None,
        };
        let hitter = ProjectileHitter::of(p);
        self.impact_breaks_block(
            &hitter,
            p.owner_uuid,
            p.can_break.as_ref(),
            trident_speed,
            pos,
        );
    }
    /// The game mode of the player who shot a projectile, by `owner` or by its
    /// saved `Owner`; survival without one.
    pub(in crate::game) fn shooter_mode(
        &self,
        owner: Option<Who>,
        owner_uuid: Option<[i32; 4]>,
    ) -> horizon_client::command::args::GameMode {
        // A present shooter's hit runs as them; another level or region holds the rest.
        if owner == Some(Who::Player) {
            return self.mode;
        }
        let uuid = owner_uuid.map(horizon_client::lan::playerdata::ints_uuid);
        (uuid.filter(|_| owner.is_none()))
            .and_then(|u| self.online_player_mode(u))
            .map_or(
                horizon_client::command::args::GameMode::Survival,
                super::game_mode::mode_from_id,
            )
    }
    /// The entity a projectile's saved `Owner` names, unless that is a player.
    pub(in crate::game) fn non_player_owner(&self, owner_uuid: Option<[i32; 4]>) -> Option<u32> {
        let uuid = horizon_client::lan::playerdata::ints_uuid(owner_uuid?);
        super::native_entities::target_id(self.target_by_uuid(uuid)?)
    }
    /// [`Self::projectile_breaks_block`] for a projectile known to be one of
    /// `#impact_projectiles`; `trident_speed` is a thrown trident's.
    pub(in crate::game) fn impact_breaks_block(
        &mut self,
        p: &ProjectileHitter,
        owner_uuid: Option<[i32; 4]>,
        can_break: Option<&horizon_core::nbt::Tag>,
        trident_speed: Option<f64>,
        pos: [i32; 3],
    ) {
        use horizon_client::command::args::GameMode;
        // `Projectile.ownerCanBreakBlock`'s predicate arm: the
        // projectile's own decoded `can_break`, whichever kind carries it.
        // List entries are alternatives, so each supported entry may match
        // independently; an unsupported entry never matches, and a list
        // with no supported matching entry is denied.
        let predicate_allows = |this: &Self| {
            let Some(predicate) = can_break else {
                return false;
            };
            use horizon_core::nbt::Tag;
            let entry_allows = |entry: &Tag| {
                matches!(entry, Tag::Compound(_))
                    && super::game_mode::projectile_predicate_supported(entry)
                    && this.adventure_predicate_at(entry, pos)
            };
            match predicate {
                Tag::List(entries) => entries.iter().any(entry_allows),
                single => entry_allows(single),
            }
        };
        let shooter_may_break = match p.owner {
            Some(Who::Mob(id)) => self.can_entity_grief(Some(id)),
            owner => {
                let at = BlockPos::new(pos[0], pos[1], pos[2]);
                match self.player_shot_may_interact(owner, p.guest, owner_uuid, at) {
                    // ServerPlayer.mayInteract, then Player.mayBreak's adventure-mode refusal,
                    // which the projectile's own predicate can still answer.
                    Some(may_interact) => {
                        let mode = self.shooter_mode(owner, owner_uuid);
                        may_interact && (mode != GameMode::Adventure || predicate_allows(self))
                    }
                    None => match self.non_player_owner(owner_uuid) {
                        Some(id) => self.can_entity_grief(Some(id)),
                        None => {
                            let mode = (self.lan.as_ref()).map(|h| h.hub.config.default_game_mode);
                            mode.map(super::game_mode::mode_from_id) != Some(GameMode::Adventure)
                                || predicate_allows(self)
                        }
                    },
                }
            }
        };
        if !shooter_may_break
            || !self
                .ui
                .rules
                .bool_at(horizon_client::gamerules::vanilla::PROJECTILES_CAN_BREAK_BLOCKS)
        {
            return;
        }
        let state = self.world.block(pos[0], pos[1], pos[2]);
        let at = BlockPos::new(pos[0], pos[1], pos[2]);
        // `destroyBlock(pos, true, projectile)`; a speleothem's names no entity.
        let mut entity = Some(p.id);
        match &*self.res.facts().get(state).name {
            // `ChorusFlowerBlock.onProjectileHit` supplies the projectile,
            // even when it has no owner, as the direct block's loot entity.
            "minecraft:chorus_flower" => {}
            // SpeleothemBlock.onProjectileHit (pointed dripstone, sulfur spikes and icicles):
            // a thrown trident faster than 0.6 breaks it.
            _ if (self.res.behaviours().data(state))
                .is(horizon_world::level::classes::Class::Speleothem)
                && trident_speed.is_some_and(|speed| speed > 0.6) =>
            {
                entity = None;
            }
            "minecraft:decorated_pot" => {
                let registry = &self.pack.assets.registry;
                let Some(mut pot) = registry.state(state).cloned() else {
                    return;
                };
                pot.properties.insert("cracked".into(), "true".into());
                let Ok(cracked) = registry.resolve(&pot) else {
                    return;
                };
                self.with_level(|b, level, ticks| b.set_block(level, ticks, at, cracked, 260));
            }
            _ => return,
        }
        let _ = self.destroy_block_by(pos, entity);
    }
    /// What an arrow's tick asked for: its particles and sounds.
    pub(in crate::game) fn arrow_event(
        &mut self,
        at: Vec3,
        event: horizon_client::arrows::ArrowEvent,
    ) {
        use horizon_client::arrows::{ArrowEvent, ArrowParticle, ArrowSound, BlockReaction};
        let kind = |k| match k {
            ArrowParticle::Bubble => ParticleType::Bubble,
            ArrowParticle::Crit => ParticleType::Crit,
            ArrowParticle::Splash => ParticleType::Splash,
        };
        match event {
            ArrowEvent::Particle {
                kind: k,
                position,
                velocity,
            } => self.particles.add(
                &ParticleOptions::simple(kind(k)),
                [position.x, position.y, position.z],
                [velocity.x, velocity.y, velocity.z],
            ),
            // Arrow.tick: `broadcastEntityEvent(this, 0)`. The window and the
            // guests burst the particles themselves (`remote_arrow_puff`).
            ArrowEvent::PotionPuff { id, .. } => {
                self.lan_entity_event(id as i32, 0, [at.x, at.y, at.z]);
            }
            ArrowEvent::Sound {
                sound,
                volume,
                pitch,
            } => {
                let name = match sound {
                    ArrowSound::Splash => "minecraft:entity.generic.splash",
                    ArrowSound::HitGround => "minecraft:entity.arrow.hit",
                    ArrowSound::CrossbowHit => "minecraft:item.crossbow.hit",
                    ArrowSound::Extinguish => "minecraft:entity.generic.extinguish_fire",
                    ArrowSound::TridentHitGround => "minecraft:item.trident.hit_ground",
                    ArrowSound::TridentHit => "minecraft:item.trident.hit",
                };
                // Each one is the projectile's own `Entity.playSound`, on `getSoundSource()`:
                // NEUTRAL, which neither AbstractArrow nor ThrownTrident overrides. The
                // name-based guess would put `entity.arrow.*` and `item.*` on PLAYERS.
                self.audio
                    .play_on(6, name, Some([at.x, at.y, at.z]), volume, pitch);
            }
            ArrowEvent::BubbleColumnParticles { pos } => self.bubble_column_particles(pos),
            // `Projectile.mayInteract` of a player's shot (a mob's was asked in the tick).
            ArrowEvent::Block {
                pos,
                reaction,
                owner,
                guest,
                owner_uuid,
            } if !matches!(reaction, BlockReaction::LightCandle(_))
                && self.player_shot_may_interact(owner, guest, owner_uuid, pos) == Some(false) => {}
            ArrowEvent::Block {
                pos,
                reaction,
                owner,
                guest,
                ..
            } => match reaction {
                BlockReaction::PrimeTnt => {
                    // `TntBlock.onProjectileHit`: the arrow's owner lights it.
                    if self.tnt_prime_allowed(pos) {
                        let owner = guest.map(|_| Who::Player).or(owner);
                        self.spawn_primed_tnt(pos, false, owner, guest);
                        self.with_level(|b, level, ticks| b.remove_block(level, ticks, pos, false));
                        let _ = self.process_level_events();
                    }
                }
                BlockReaction::Light(lit) | BlockReaction::LightCandle(lit) => {
                    let _ = self.level_set([pos.x, pos.y, pos.z], lit);
                }
                BlockReaction::PutOut => self.put_out_by_block(pos),
            },
            // `AbstractArrow.hitBlockEnchantmentEffects`: the weapon's
            // datapack hit-block effects where the arrow stuck.
            ArrowEvent::HitBlock {
                pos,
                location,
                weapon,
                projectile,
                owner,
                guest,
            } => {
                self.hit_block_enchantment_effects(
                    &weapon, pos, location, projectile, owner, guest,
                );
            }
            ArrowEvent::SplashEvent => {
                self.projectile_event("minecraft:splash", None, [at.x, at.y, at.z]);
            }
            // finish_arrow_hit drops the pickup, which it holds.
            ArrowEvent::ShootEvent | ArrowEvent::Drop => {}
        }
    }
    /// `Level.isRainingAt` for arrows.
    /// What a projectile can hit: the mobs, the player, the dragon's parts and
    /// the End crystals (under reserved ids, game/mobs/dragon.rs).
    /// The boats and minecarts a projectile can strike.
    pub(super) fn vehicle_targets(&self) -> Vec<(Who, Aabb)> {
        let mut targets: Vec<(Who, Aabb)> = self
            .boats
            .iter()
            .map(|b| (Who::Mob(b.id), b.bounds()))
            .collect();
        targets.extend(self.carts.iter().map(|c| (Who::Mob(c.id), c.bounds())));
        targets
    }

    pub(super) fn arrow_rain(&self) -> impl Fn(BlockPos) -> bool + '_ {
        move |p: BlockPos| self.raining_at(p)
    }
    /// The level as arrows see it.
    pub(super) fn arrow_scene<'s>(
        &'s self,
        rain: &'s dyn Fn(BlockPos) -> bool,
    ) -> horizon_client::arrows::ArrowScene<'s> {
        horizon_client::arrows::ArrowScene {
            world: &self.world,
            registry: self.pack.assets.registry,
            facts: self.res.facts(),
            collision: self.collision,
            fluids: &self.motion.fluids,
            loop_context: &self.loop_context,
            raining: rain,
            mob_griefing: self
                .ui
                .rules
                .bool_at(horizon_client::gamerules::vanilla::MOB_GRIEFING),
            tnt_explodes: self
                .ui
                .rules
                .bool_at(horizon_client::gamerules::vanilla::TNT_EXPLODES),
            mob_hooks: self
                .grief_hooked()
                .then_some(self as &dyn horizon_client::mobs::MobHooks),
            owners: self,
            can_harm_player: self,
            border: Some(self.border.bounds()),
            portals: None,
        }
    }
    /// Dispatch with the projectile's actual owner context, including a guest shooter.
    pub(super) fn projectile_shoot_event(
        &mut self,
        owner: Option<Who>,
        guest: Option<u32>,
        at: [f64; 3],
    ) {
        if let Some(conn) = guest.filter(|conn| self.lan_acting != Some(*conn)) {
            let dispatched = self
                .as_guest(conn, |g| {
                    g.projectile_event("minecraft:projectile_shoot", owner, at);
                })
                .is_some();
            // An owner who left cannot resolve to the host. The event
            // still occurs, with no resolved owner (Projectile.getOwner).
            if !dispatched {
                self.projectile_event("minecraft:projectile_shoot", None, at);
            }
        } else {
            self.projectile_event("minecraft:projectile_shoot", owner, at);
        }
    }
    /// The rest of the tick of an arrow that hit an entity
    /// (`arrows::finish_entity_hit`): its sounds and drop, and back among the
    /// projectiles if it flies on.
    fn finish_arrow_hit(&mut self, mut arrow: Projectile, outcome: EntityHit) {
        let keep = {
            let rain = self.arrow_rain();
            horizon_client::arrows::finish_entity_hit(&mut arrow, &self.arrow_scene(&rain), outcome)
        };
        let Some(a) = arrow.arrow.as_mut() else {
            return;
        };
        let (events, item) = (std::mem::take(&mut a.events), a.pickup_item.clone());
        for event in events {
            if event == horizon_client::arrows::ArrowEvent::Drop {
                self.spawn_at_location(arrow.position, f64::from(0.1f32), item.clone());
            } else if event == horizon_client::arrows::ArrowEvent::ShootEvent {
                self.projectile_shoot_event(arrow.owner, arrow.guest, arrow.position.components());
            } else {
                self.arrow_event(arrow.position, event);
            }
        }
        if keep {
            self.return_projectile(arrow);
        }
    }
    /// Puts a projectile that never left the level (such as a bounced or dodged arrow) back at its
    /// original join-order slot without firing `projectile_launch` again.
    fn return_projectile(&mut self, p: Projectile) {
        self.insert_projectile(p);
    }

    fn insert_projectile(&mut self, p: Projectile) {
        // A projectile that already has a join number (a bounced arrow put back
        // after its hit) keeps its place in the tick order; a new one goes last.
        if p.join.is_joined() {
            let join = p.join;
            let at = self
                .creatures
                .projectiles
                .partition_point(|q| q.join < join);
            self.creatures.projectiles.insert(at, p);
        } else {
            self.creatures.projectiles.push(p);
        }
    }
    /// `ThrownEnderpearl.onHit` for a living non-player owner: the same hook,
    /// then the normal entity teleport, without a player's endermite roll or damage.
    fn mob_pearl_teleport(
        &mut self,
        pearl: &Projectile,
        id: u32,
        hit: Hit,
        impact: Option<super::native_projectiles::PearlImpact>,
    ) {
        let Some(owner) = self.entity(id) else { return };
        let Some(from) = self
            .mobs
            .iter()
            .find(|m| {
                m.id == id
                    && m.alive()
                    && !m.removed
                    && !horizon_client::mobs::villager::sleeping(m)
            })
            .map(|m| m.position)
        else {
            return;
        };
        let dimension = self.dim;
        let _: std::result::Result<(), ()> = mod_api::run_transaction(self, |game, _| {
            let (mut target, _, cancel) = if let Some(impact) = impact {
                game.pearl_teleport_event(owner, impact, from, pearl.previous, 0.0)
            } else {
                game.native_pearl_teleport(owner, pearl.id, from, pearl.previous, 0.0, hit)
            };
            // Listener writes stay in the transaction; never overwrite a changed,
            // dead, sleeping or removed owner using the old decision.
            if cancel
                || game.dim != dimension
                || game.entity(id) != Some(owner)
                || !game.mobs.iter().any(|m| {
                    m.id == id
                        && m.alive()
                        && !m.removed
                        && m.position == from
                        && !horizon_client::mobs::villager::sleeping(m)
                })
            {
                return Ok(());
            }
            if !target.iter().all(|v| v.is_finite()) {
                target = [pearl.previous.x, pearl.previous.y, pearl.previous.z];
            }
            if !super::native_entity_moves::in_bounds(target) {
                return Ok(());
            }
            let _ = game.place_teleport_filed(
                super::commands::Target::Mob(id),
                target,
                None,
                [false; 3],
                true,
                false,
            );
            if let Some(m) = game.mobs.iter_mut().find(|m| m.id == id) {
                m.fall_distance = 0.0;
                // Entity.teleport's setOldRot: keep the owner's angles without
                // interpolating from the pre-teleport rotation on the client.
                m.previous_yaw = m.yaw;
                m.previous_head_pitch = m.head_pitch;
            }
            game.audio
                .play("minecraft:entity.player.teleport", Some(target), 1.0, 1.0);
            Ok(())
        });
    }

    /// `LivingEntity.setLastHurtMob` for a mob's own attack or projectile.
    fn set_mob_hurt_target(&mut self, attacker: u32, target: Option<u32>) {
        if let Some(m) = self
            .mobs
            .iter_mut()
            .find(|m| m.id == attacker && !m.removed)
        {
            m.last_hurt_mob = target.map(|id| (id, m.age as i32));
        }
    }

    /// `LivingEntity.setLastHurtMob` for a projectile's living owner.
    /// The player in place on impact may be the victim, not the shooter.
    pub(super) fn remember_projectile_target(&mut self, p: &Projectile, target: Option<u32>) {
        match p.owner {
            Some(Who::Mob(id)) => self.set_mob_hurt_target(id, target),
            Some(Who::Player) if p.guest == self.lan_acting => self.set_player_hurt_target(target),
            Some(Who::Player) => {
                if let Some(conn) = p.guest
                    && let Some(shooter) = self.lan.as_ref().and_then(|h| h.hub.guest(conn))
                    && let Some(body) = shooter.motion.as_ref()
                {
                    self.guest_combat.entry(conn).or_default().last_hurt_mob =
                        target.map(|id| (id, body.health.tick_count));
                }
            }
            None => {}
        }
    }

    /// A projectile's hit, landed in the attack of its owner.
    pub(super) fn projectile_hit(&mut self, p: &Projectile, hit: Hit) -> Result<()> {
        let mut attack = self.projectile_attack(p);
        if matches!(hit, Hit::Entity { .. }) {
            attack.direct_nbt = self.projectile_attack_nbt(p);
        }
        // A direct hit must not collect another attack's pending credit, even
        // on the same mob. Settle outside the attack, including on effect errors.
        let area = matches!(
            p.kind,
            ProjectileKind::LargeFireball { .. }
                | ProjectileKind::WitherSkull { .. }
                | ProjectileKind::Potion(..)
        ) || matches!(hit, Hit::Entity { who: Who::Mob(id), .. } if id >= super::dragon::CRYSTAL_IDS);
        // A blast or splash can have several victims. Save only outstanding
        // counters, and restore by identity if the impact moves the rows.
        let mut pending = Vec::new();
        let direct = if area {
            for (index, mob) in self.mobs.iter_mut().enumerate() {
                if mob.dealt_resisted != 0 || mob.dealt_absorbed != 0 {
                    pending.push((index, mob.id, super::mace::swap_dealt_stats(mob, (0, 0))));
                }
            }
            None
        } else if let Hit::Entity {
            who: Who::Mob(id), ..
        } = hit
            && let Some(mob) = self.mobs.iter_mut().find(|m| m.id == id)
        {
            Some((id, super::mace::swap_dealt_stats(mob, (0, 0))))
        } else {
            None
        };
        let result = self.with_attack(attack, |g| g.projectile_hit_landed(p, hit));
        if area {
            if p.owner == Some(Who::Player) {
                self.settle_dealt_stats_of(p.guest);
            } else {
                self.settle_dealt_stats(false);
            }
            for (index, id, stats) in pending {
                if let Some(mob) = self.mobs.get_mut(index).filter(|m| m.id == id) {
                    super::mace::swap_dealt_stats(mob, stats);
                } else if let Some(mob) = self.mobs.iter_mut().find(|m| m.id == id) {
                    super::mace::swap_dealt_stats(mob, stats);
                }
            }
        } else if let Some((id, stats)) = direct
            && let Some(mob) = self.mobs.iter_mut().find(|m| m.id == id)
        {
            let dealt = super::mace::swap_dealt_stats(mob, stats);
            if p.owner == Some(Who::Player) {
                self.award_shot_stats(p.guest, dealt);
            }
        }
        result?;
        // The hit's hurt teleports an enderman or a shulker now (`hurtServer`).
        self.settle_hurt_teleports()
    }
    fn projectile_hit_landed(&mut self, p: &Projectile, hit: Hit) -> Result<()> {
        // A crystal's hit slot is invalid once the impact destroys it. The
        // far-owner path already captures its own impact before landing here.
        let mut pearl_impact = (p.kind == ProjectileKind::EnderPearl
            && p.owner.is_some()
            && matches!(hit, Hit::Entity { who: Who::Mob(id), .. } if id >= super::dragon::CRYSTAL_IDS)
            && mod_api::__private::listened(mod_api::HookId::EnderPearlTeleport))
        .then(|| self.pearl_impact(p.id, hit));
        // Projectile.onHitBlock: BlockState.onProjectileHit, for every
        // projectile (a wind charge out of the world's top has no face).
        if let Hit::Block { pos, at, face } = hit
            && face != [0; 3]
        {
            self.projectile_block_impact(&ProjectileHitter::of(p), pos, at, face)?;
            self.projectile_breaks_block(p, pos);
            // An arrow's own tick lights what it hits (`ArrowEvent::Block`).
            if p.arrow.is_none() && p.on_fire() && p.fire_ticks > 0 {
                self.burning_projectile_hit(&ProjectileHitter::of(p), p.owner_uuid, pos);
            }
        }
        self.combat.projectile_owner = match p.owner {
            Some(Who::Mob(id)) => Some(id),
            _ => None,
        };
        self.combat.projectile_direct = match hit {
            Hit::Entity {
                who: Who::Player, ..
            } => Some(self.target_name(super::commands::Target::Projectile(p.id))),
            _ => None,
        };
        let at = match hit {
            Hit::Entity { at, .. } | Hit::Block { at, .. } => at,
            Hit::None => return Ok(()),
        };
        // Projectile.onHitBlock: BlockState.onProjectileHit, for every
        // projectile (a wind charge out of the world's top has no face).
        if let Hit::Block { pos, face, .. } = hit
            && face != [0; 3]
        {
            // AbstractArrow.onHitBlock sticks the arrow only after the block saw it.
            let struck = horizon_client::arrows::before_block_hit(p);
            let hitter = ProjectileHitter::of(&struck);
            self.target_block_hit(&hitter, |g| g.projectile_nbt(&struck), pos, at, face);
        }
        if let Hit::Entity {
            who: Who::Mob(id),
            at,
        } = hit
            && p.kind != ProjectileKind::EnderPearl
            && self.lan_projectile_hit(p, id, at)
        {
            return Ok(());
        }
        // AbstractArrow.onHitEntity and AbstractWindCharge.onHitEntity
        // record contact before asking the victim to take damage. A trident
        // overrides the former, even though it also carries arrow state.
        if let Hit::Entity { who, .. } = hit
            && p.owner.is_some()
            && matches!(
                p.kind,
                ProjectileKind::Arrow { .. }
                    | ProjectileKind::WindCharge
                    | ProjectileKind::BreezeWindCharge
            )
        {
            let target = match who {
                Who::Player => Some(self.own_entity_id() as u32),
                Who::Mob(id) => matches!(
                    self.level_entity(id as i32),
                    Some(super::commands::Target::Mob(_) | super::commands::Target::Stand(_))
                )
                .then_some(id),
            };
            self.remember_projectile_target(p, target);
        }
        // An armor stand or an item frame (`projectile_targets.rs`).
        if let Hit::Entity {
            who: Who::Mob(id), ..
        } = hit
            && (self.projectile_hits_stand(p, id) || self.arrow_hits_frame(p, id))
        {
            return Ok(());
        }
        if matches!(
            p.kind,
            ProjectileKind::WindCharge | ProjectileKind::BreezeWindCharge
        ) {
            return self.wind_charge_hit(p, hit);
        }
        // A wither skull's hit on a part or crystal goes through
        // `wither_skull_hit` below, as on any entity, and then explodes.
        if let Hit::Entity {
            who: Who::Mob(id), ..
        } = hit
            && (self.hit_dragon_part(id).is_some() || id >= super::dragon::CRYSTAL_IDS)
            && !matches!(
                p.kind,
                ProjectileKind::WitherSkull { .. } | ProjectileKind::DragonFireball
            )
        {
            let by_player = p.owner == Some(Who::Player);
            if p.arrow.is_some() {
                // AbstractArrow.onHitEntity: spent if the part or crystal took
                // it, else turned back (a perched dragon sets it alight first).
                let mut arrow = p.clone();
                let amount = self.shot_damage(
                    &mut arrow,
                    Some(if id >= super::dragon::CRYSTAL_IDS {
                        "minecraft:end_crystal"
                    } else {
                        "minecraft:ender_dragon"
                    }),
                    Who::Mob(id),
                );
                let outcome = match self.hit_special(
                    id,
                    amount,
                    by_player,
                    self.projectile_damage_kind(p),
                    Some(p),
                ) {
                    super::dragon::Hurt::Landed { .. } => EntityHit::Hurt,
                    super::dragon::Hurt::Refused => EntityHit::Refused,
                    super::dragon::Hurt::Shrugged => {
                        if let Some(a) = arrow.arrow.as_mut() {
                            a.ignite_for_seconds(1.0);
                        }
                        EntityHit::Refused
                    }
                };
                self.finish_arrow_hit(arrow, outcome);
                return Ok(());
            }
            let amount = match p.kind {
                ProjectileKind::SmallFireball => 5.0,
                ProjectileKind::LargeFireball { .. } => 6.0,
                ProjectileKind::IceBall => p.ice_ball_damage(),
                ProjectileKind::Thrown(t) => t.damage,
                _ => 0.0,
            };
            let kind = match p.kind {
                ProjectileKind::SmallFireball | ProjectileKind::LargeFireball { .. } => {
                    horizon_client::mobs::DamageKind::Fireball
                }
                _ => horizon_client::mobs::DamageKind::Thrown,
            };
            self.hit_special(id, amount, by_player, kind, Some(p));
            // ThrowableProjectile.onHit goes on after onHitEntity: a pearl
            // still takes its owner to where it broke (into the crystal's
            // blast), an egg still hatches, a snowball still breaks. A large
            // fireball still explodes (LargeFireball.onHit), whatever the
            // part or crystal made of its hit (both refuse fire), and the
            // blast takes the crystal.
            if !matches!(
                p.kind,
                ProjectileKind::EnderPearl
                    | ProjectileKind::Egg
                    | ProjectileKind::Snowball
                    | ProjectileKind::IceBall
                    | ProjectileKind::Thrown(_)
                    | ProjectileKind::LargeFireball { .. }
            ) {
                return Ok(());
            }
        }
        if p.arrow.is_some()
            && let Hit::Entity {
                who: Who::Mob(id), ..
            } = hit
            && self.item_frames.iter().any(|f| f.id == id)
        {
            // AbstractArrow.onHitEntity on an item frame: spent when the
            // frame took the hit, turned back when a fixed one refused it.
            let (cause, creative) = self.projectile_source(p.owner, p.guest);
            let damage_type = horizon_client::health::damage_type(
                self.projectile_damage_kind(p),
                cause.is_some(),
            );
            let hurt = self.projectile_hurts_frame_from(id, cause, creative, damage_type);
            let outcome = if hurt {
                EntityHit::Hurt
            } else {
                EntityHit::Refused
            };
            self.finish_arrow_hit(p.clone(), outcome);
            return Ok(());
        }
        if p.arrow.is_some()
            && let Hit::Entity {
                who: Who::Mob(id), ..
            } = hit
            && let Some(i) = self.carts.iter().position(|c| c.id == id)
        {
            // AbstractArrow.onHitEntity on a minecart.
            let mut arrow = p.clone();
            let victim_type = self.carts[i].kind.id().to_owned();
            let amount = self.shot_damage(&mut arrow, Some(&victim_type), Who::Mob(id));
            let burning = p.arrow.as_ref().is_some_and(|a| a.on_fire());
            let creative = p.owner == Some(Who::Player) && self.creative;
            let kind = self.carts[i].kind.id();
            let damage_type = horizon_client::health::damage_type(
                self.projectile_damage_kind(p),
                p.owner.is_some(),
            );
            let refused = self.vehicle_refuses_projectile(p, id, kind, damage_type);
            if !refused {
                self.arrow_hits_cart(
                    i, amount, p.velocity, burning, creative, p.owner, p.guest, p.id,
                );
            }
            self.finish_arrow_hit(
                arrow,
                if refused {
                    EntityHit::Refused
                } else {
                    EntityHit::Hurt
                },
            );
            return Ok(());
        }
        if p.arrow.is_some()
            && let Hit::Entity {
                who: Who::Mob(id), ..
            } = hit
            && let Some(i) = self.boats.iter().position(|b| b.id == id)
        {
            // AbstractArrow.onHitEntity on a boat: VehicleEntity.hurtServer
            // takes the arrow's damage, and the arrow is spent.
            let mut arrow = p.clone();
            let victim_type = self.boats[i].entity_type();
            let amount = self.shot_damage(&mut arrow, Some(&victim_type), Who::Mob(id));
            let cause = super::nonliving_hurt::projectile_by(p);
            let creative = self.causing_abilities(cause).0;
            let kind = self.boats[i].entity_type();
            let damage_type = horizon_client::health::damage_type(
                self.projectile_damage_kind(p),
                p.owner.is_some(),
            );
            let refused = self.vehicle_refuses_projectile(p, id, &kind, damage_type);
            if !refused {
                self.hurt_boat_by(i, amount, creative, cause);
            }
            self.finish_arrow_hit(
                arrow,
                if refused {
                    EntityHit::Refused
                } else {
                    EntityHit::Hurt
                },
            );
            return Ok(());
        }
        let atp = [at.x, at.y, at.z];
        // Projectile.onHit: the landing is heard, as the shooter's, even in
        // the turn of the player it hit.
        self.projectile_landed_by(p.id, p.owner, p.guest, atp);
        // Both fireballs keep the `fireball` damage kind. The scoped
        // projectile attack carries their actual class.
        let source_kind = self.projectile_damage_kind(p);
        let attacker_species = match p.owner {
            Some(Who::Mob(id)) => self.mobs.iter().find(|m| m.id == id).map(|m| m.species()),
            _ => None,
        };
        // `SulfurCube.hurtServer`: a direct hit by a burning `AbstractArrow`
        // (an arrow or a thrown trident on fire) lights an explosive cube
        // inside the hurt, without making the damage type fire. The flag
        // reads the projectile's own on-fire state and its arrow state.
        let direct_on_fire = matches!(
            p.kind,
            ProjectileKind::Arrow { .. } | ProjectileKind::Trident { .. }
        ) && (p.on_fire() || p.arrow.as_ref().is_some_and(|a| a.on_fire()));
        let source = Damage {
            kind: source_kind,
            attacker: p
                .owner
                .filter(|who| *who == Who::Player || attacker_species.is_some()),
            from: Some([p.previous.x, p.previous.y, p.previous.z]),
            attacker_species,
            direct: true,
            direct_on_fire,
        };
        let aim = self.attacker_aim(source.attacker);
        match (&p.kind, hit) {
            // ThrownTrident.onHitEntity: 8 damage (Impaling on aquatic mobs),
            // dealt whether or not the hurt lands, then it bounces off.
            (ProjectileKind::Trident { .. }, Hit::Entity { who, .. }) => {
                let mut trident = p.clone();
                let victim = match who {
                    Who::Mob(id) => self
                        .mobs
                        .iter()
                        .find(|m| m.id == id)
                        .map(|m| m.kind.id.clone()),
                    Who::Player => Some("minecraft:player".to_owned()),
                };
                let amount = self.shot_damage(&mut trident, victim.as_deref(), who);
                let hurt = match who {
                    Who::Player => self.attack_hits_player(
                        amount,
                        [p.previous.x, p.previous.y, p.previous.z],
                        "minecraft:trident",
                    ),
                    Who::Mob(id) => self.damage_projectile_with_weapon(p, id, amount, source, aim),
                };
                let outcome = if hurt {
                    self.shot_post_attack(p, who, "minecraft:trident", "minecraft:trident");
                    // `ThrownTrident.onHitEntity`'s attacker loop on the
                    // trident item, thrower a mob or gone or not. Stock
                    // Fire Aspect refuses for an owned trident (it needs
                    // a direct source); a datapack effect without that
                    // requirement applies, and an ownerless trident's
                    // source is direct (the trident is its own causing
                    // entity), so Fire Aspect applies there too.
                    if let Some(stack) = p.arrow.as_ref().map(|a| a.pickup_item.clone()) {
                        self.item_post_attack(
                            &stack,
                            who,
                            p.owner,
                            "minecraft:trident",
                            "minecraft:trident",
                            p.owner == Some(Who::Player) && p.guest.is_none(),
                        );
                    }
                    EntityHit::Hurt
                } else {
                    EntityHit::Refused
                };
                self.finish_arrow_hit(trident, outcome);
            }
            // AbstractArrow.onHitBlock plays its sound itself (ArrowEvent).
            (ProjectileKind::Trident { .. }, Hit::Block { .. }) => {}
            // AbstractArrow.onHitEntity on a ghast's fireball or a wind charge:
            // `hurtOrSimulate` fails (`AbstractHurtingProjectile.hurtServer` is
            // false; the projectile turned in `Projectile.onHit`, which already
            // ran), so the arrow takes `deflect(REVERSE, 0.2)` instead of vanishing.
            (
                ProjectileKind::Arrow { .. },
                Hit::Entity {
                    who: Who::Mob(id), ..
                },
            ) if pickable_projectile_hit(id).is_some() => {
                let mut arrow = p.clone();
                arrow.arrow_damage();
                self.finish_arrow_hit(arrow, EntityHit::Refused);
            }
            (ProjectileKind::Arrow { .. }, Hit::Entity { who, .. }) => {
                let mut arrow = p.clone();
                let victim = match who {
                    Who::Player => Some("minecraft:player".to_owned()),
                    Who::Mob(id) => self
                        .mobs
                        .iter()
                        .find(|m| m.id == id)
                        .map(|m| m.kind.id.clone()),
                };
                let amount = self.shot_damage(&mut arrow, victim.as_deref(), who);
                let player_fire = self.player.as_ref().map(|pl| pl.fire_ticks);
                // AbstractArrow.onHitEntity saves the fire, ignites, then puts
                // it back when hurtOrSimulate fails and the target still takes
                // a projectile's side effects.
                let mob_fire = match who {
                    Who::Mob(id) => self.mobs.iter().find(|m| m.id == id).map(|m| m.fire_ticks),
                    Who::Player => None,
                };
                let mut dodged = false;
                // AbstractArrow.onHitEntity: a burning arrow sets its target alight.
                if p.arrow.as_ref().is_some_and(|a| a.on_fire()) {
                    self.handle_mob_events(vec![MobEvent::Ignite(who, 5)])?;
                }
                let hurt = match who {
                    Who::Player => {
                        let hurt = self.arrow_hits_player(amount, p);
                        // AbstractArrow.onHitEntity: a hit that hurt leaves a
                        // non-piercing arrow stuck in the body.
                        if hurt && p.arrow.as_ref().is_some_and(|a| (a.pierce as i8) <= 0) {
                            self.combat.stuck.add_arrow();
                        }
                        hurt
                    }
                    Who::Mob(id) => {
                        let hurt = self.damage_projectile_with_weapon(p, id, amount, source, aim);
                        // AbstractArrow.onHitEntity: a hit that hurt leaves a
                        // non-piercing arrow stuck in the body, as it does a
                        // player's.
                        if hurt
                            && p.arrow.as_ref().is_some_and(|a| (a.pierce as i8) <= 0)
                            && let Some(m) = self.mobs.iter_mut().find(|m| m.id == id)
                        {
                            m.extra.stuck.add_arrow();
                        }
                        dodged = !hurt
                            && self.mobs.iter().find(|m| m.id == id).is_some_and(|m| {
                                m.species() == Species::Enderman
                                    && horizon_client::mobs::enderman::dodges(m, &source)
                            });
                        if p.owner == Some(Who::Player) {
                            self.remember_mob_player_credit(id);
                            if hurt
                                && let Some(m) = self.mobs.iter().find(|m| m.id == id)
                                && m.hurt_tail_ran
                            {
                                // LivingEntity.hurtServer: PLAYER_HURT_ENTITY.
                                let victim = self.mob_entity(m);
                                let spectral = p.arrow.as_ref().is_some_and(|a| {
                                    &*a.pickup_item.item == "minecraft:spectral_arrow"
                                });
                                let kind = if spectral {
                                    "minecraft:spectral_arrow"
                                } else {
                                    "minecraft:arrow"
                                };
                                let direct =
                                    self.projectile_view(kind, p.position, |g| g.projectile_nbt(p));
                                self.player_hit(&victim, "minecraft:arrow", Some(direct), amount);
                            }
                            // AbstractArrow.onHitEntity: a piercing arrow adds what it
                            // killed to its list and passes the whole list on every
                            // hurt; any other arrow passes its victim on a kill.
                            if hurt && let Some(m) = self.mobs.iter().find(|m| m.id == id) {
                                let killed = !m.alive();
                                let victim = self.mob_entity(m);
                                let weapon =
                                    p.arrow.as_ref().and_then(|a| a.fired_from_weapon.as_ref());
                                match arrow
                                    .arrow
                                    .as_mut()
                                    .and_then(|a| a.pierced_and_killed.as_mut())
                                {
                                    Some(list) => {
                                        if killed {
                                            list.push(victim);
                                        }
                                        let victims = list.clone();
                                        self.trigger_killed_by_arrow(&victims, weapon);
                                    }
                                    None if killed => {
                                        self.trigger_killed_by_arrow(&[victim], weapon)
                                    }
                                    None => {}
                                }
                            }
                        }
                        hurt
                    }
                };
                // doKnockback: Punch pushes along the flight, less the target's
                // knockback resistance.
                let flight = (p.velocity.x * p.velocity.x + p.velocity.z * p.velocity.z).sqrt();
                let resistance = match who {
                    Who::Player => self
                        .player
                        .as_mut()
                        .and_then(|pl| pl.attribute("minecraft:knockback_resistance").ok())
                        .unwrap_or(0.0),
                    Who::Mob(id) => self
                        .mobs
                        .iter()
                        .find(|m| m.id == id)
                        .map_or(0.0, |m| m.knockback_resistance()),
                };
                let knockback = if !hurt {
                    0.0
                } else if let Some(weapon) =
                    p.arrow.as_ref().and_then(|a| a.fired_from_weapon.as_ref())
                {
                    let victim = match who {
                        Who::Player => Some("minecraft:player"),
                        Who::Mob(id) => self
                            .mobs
                            .iter()
                            .find(|m| m.id == id)
                            .map(|m| m.kind.id.as_str()),
                    };
                    let owner = match p.owner {
                        Some(Who::Player) => Some("minecraft:player"),
                        Some(Who::Mob(id)) => self
                            .mobs
                            .iter()
                            .find(|m| m.id == id)
                            .map(|m| m.kind.id.as_str()),
                        None => None,
                    };
                    let arrow_type = if p
                        .arrow
                        .as_ref()
                        .is_some_and(|a| &*a.pickup_item.item == "minecraft:spectral_arrow")
                    {
                        "minecraft:spectral_arrow"
                    } else {
                        "minecraft:arrow"
                    };
                    // `Enchantment.damageContext`: ORIGIN is the victim's position.
                    let origin = match who {
                        Who::Player => self
                            .player
                            .as_ref()
                            .map(|p| [p.position.x, p.position.y, p.position.z]),
                        Who::Mob(id) => self
                            .mobs
                            .iter()
                            .find(|m| m.id == id)
                            .map(|m| [m.position.x, m.position.y, m.position.z]),
                    };
                    let ctx = horizon_client::enchant::EffectContext {
                        this: victim,
                        origin,
                        attacker: owner,
                        direct_attacker: Some(arrow_type),
                        damage_type: Some("minecraft:arrow"),
                        items: Some(self.res.items()),
                        ..Default::default()
                    };
                    self.res.stations().enchantments.modify_value(
                        Some(weapon),
                        "minecraft:knockback",
                        &ctx,
                        &mut self.world.random,
                        0.0,
                    )
                } else {
                    p.bonus.punch as f32
                };
                let push = f64::from(knockback) * 0.6 * (1.0 - resistance).max(0.0);
                if hurt && push > 0.0 && flight > 1e-6 {
                    let k = push / flight;
                    self.handle_mob_events(vec![MobEvent::Push {
                        target: who,
                        velocity: [p.velocity.x * k, 0.1, p.velocity.z * k],
                    }])?;
                }
                if hurt {
                    let spectral = p
                        .arrow
                        .as_ref()
                        .is_some_and(|a| &*a.pickup_item.item == "minecraft:spectral_arrow");
                    let direct = if spectral {
                        "minecraft:spectral_arrow"
                    } else {
                        "minecraft:arrow"
                    };
                    self.shot_post_attack(p, who, direct, "minecraft:arrow");
                    self.arrow_post_hurt_effects(p, who);
                }
                match (hurt, who) {
                    (true, _) => self.finish_arrow_hit(arrow, EntityHit::Hurt),
                    // What the player took no damage from (a raised shield)
                    // keeps its fire as it was and turns the arrow back.
                    (false, Who::Player) => {
                        if let (Some(pl), Some(ticks)) = (self.player.as_mut(), player_fire) {
                            pl.set_remaining_fire_ticks(ticks);
                        }
                        self.finish_arrow_hit(arrow, EntityHit::Refused);
                    }
                    // EnderMan.hurtServer teleported away: the arrow flies on.
                    (false, Who::Mob(_)) if dodged => {
                        self.finish_arrow_hit(arrow, arrow_miss(true));
                    }
                    // hurtOrSimulate returned false and
                    // projectileReceivesSideEffectsOnHit(false) is the default
                    // (Shulker.hurtServer on a closed shell, invulnerability).
                    // The fire the arrow just set goes back, then
                    // deflect(REVERSE, entity, owner, false, 0.2). The hit
                    // sound plays only when the hurt lands.
                    (false, Who::Mob(id)) => {
                        if let (Some(m), Some(ticks)) =
                            (self.mobs.iter_mut().find(|m| m.id == id), mob_fire)
                        {
                            m.fire_ticks = ticks;
                        }
                        self.finish_arrow_hit(arrow, arrow_miss(false));
                    }
                }
            }
            // AbstractArrow.onHitBlock plays its sound itself (ArrowEvent).
            (ProjectileKind::Arrow { .. }, Hit::Block { .. }) => {}
            (ProjectileKind::Snowball, hit) => {
                // Snowball.getDamage: 3 to blazes, 0 otherwise.
                let blaze = matches!(hit, Hit::Entity { who: Who::Mob(id), .. }
                    if self.mobs.iter().any(|m| m.id == id && m.species() == Species::Blaze));
                let amount = if blaze { 3.0 } else { 0.0 };
                self.ball_hit_entity(p, hit, "minecraft:snowball", amount, source, aim);
                self.thrown_break_event(p.id, atp);
                self.item_burst(atp, p);
            }
            // IceBall.getDamage: ceil(speed * 1.3).
            (ProjectileKind::IceBall, hit) => {
                let amount = p.ice_ball_damage();
                self.ball_hit_entity(p, hit, "minecraft:ice_ball", amount, source, aim);
                self.thrown_break_event(p.id, atp);
                self.item_burst(atp, p);
                // ThrowableBallProjectile.onHit after onHitEntity: the break sound.
                let pitch = 0.4 / (self.world.random.next_float() * 0.4 + 0.8);
                self.audio
                    .play("minecraft:entity.ice_ball.break", Some(atp), 0.5, pitch);
            }
            // a mod's copy of Snowball: its damage to anything it hits.
            (ProjectileKind::Thrown(t), hit) => {
                self.ball_hit_entity(p, hit, t.id, t.damage, source, aim);
                self.thrown_break_event(p.id, atp);
                self.item_burst(atp, p);
            }
            (ProjectileKind::Egg, hit) => {
                if let Hit::Entity {
                    who: Who::Player, ..
                } = hit
                {
                    self.mob_hits_player(
                        0.0,
                        [p.previous.x, p.previous.y, p.previous.z],
                        "minecraft:thrown",
                    );
                } else if let Hit::Entity {
                    who: Who::Mob(id), ..
                } = hit
                    && let Some(m) = self.mobs.iter_mut().find(|m| m.id == id)
                {
                    let hurt = m.damage_projectile(
                        crate::game::entity::damage_level_of!(self, scoped),
                        0.0,
                        source,
                        aim,
                        [p.velocity.x, p.velocity.z],
                    );
                    self.settle_creaking_hurt(id);
                    if hurt {
                        self.thrown_hurt_mob(p, id, "minecraft:egg", 0.0);
                    }
                } else if let Hit::Entity {
                    who: Who::Mob(id), ..
                } = hit
                {
                    // ThrownEgg.onHitEntity: the same 0 damage.
                    self.hurt_vehicle(p, id, 0.0);
                }
                // ThrownEgg.onHit: 1/8 chance of a chick, 1/32 of four, both
                // rolls on the egg's own random (`this.random`), not the level's.
                let mut egg_random = p.random.0.clone();
                if egg_random.next_int_bound(8).unwrap_or(1) == 0 {
                    let n = if egg_random.next_int_bound(32).unwrap_or(1) == 0 {
                        4
                    } else {
                        1
                    };
                    for _ in 0..n {
                        // EntityType.create(TRIGGERED): never persistent.
                        // ThrownEgg.onHit snaps the chick to the egg's own
                        // yaw (`snapTo(pos, getYRot(), 0)`), so it faces the
                        // way the egg flew, with no level-random yaw draw.
                        let Some(mut c) = self.create_mob_reason(
                            "minecraft:chicken",
                            atp,
                            false,
                            SpawnSite::Raw,
                            Some(p.yaw),
                        ) else {
                            continue;
                        };
                        (c.extra.age, c.extra.variant) = (-24000, p.egg_variant.unwrap_or(0));
                        // fudgePositionAfterSizeChange(ZERO_SIZED_DIMENSIONS): the
                        // chick's centre moves to free space within a chick-sized
                        // box around the hit; with none, this chick and the rest
                        // are not added.
                        let world = self.mob_world_base(&[]);
                        let fits = c.fudge_position_after_size_change(&world, 0.0, 0.0);
                        if !fits {
                            self.discard_unjoined_mob::<()>(c.id);
                            break;
                        }
                        self.insert_spawned_mob(c);
                    }
                }
                self.thrown_break_event(p.id, atp);
                self.item_burst(atp, p);
            }
            (ProjectileKind::EnderPearl, hit) => {
                // ThrownEnderpearl.onHit: 32 PORTAL particles at the impact,
                // drawn from the pearl's own random before the teleport. The
                // server's addParticle sends nothing: each client draws its own
                // burst where the pearl lands there (`remote_projectile_tick`).
                let mut random = p.random.0.clone();
                let portal = horizon_client::particles::ParticleOptions::simple(
                    horizon_client::particles::ParticleType::Portal,
                );
                let sparks = super::remote_projectiles::ender_pearl_sparks(p.position, &mut random);
                for (at, v) in sparks {
                    self.particles.add(&portal, at, v);
                }
                if let Hit::Entity {
                    who: Who::Player, ..
                } = hit
                {
                    self.pearl_player_contact(p, false);
                } else if let Hit::Entity {
                    who: Who::Mob(id), ..
                } = hit
                    && let Some(conn) = self
                        .lan
                        .as_ref()
                        .and_then(|host| host.hub.guests.find_entity(id as i32, |_| true))
                        .map(|g| g.conn)
                {
                    if self.lan_acting == Some(conn) {
                        self.pearl_player_contact(p, false);
                    } else {
                        let attack = self.current_attack();
                        let team = self.player_team().cloned();
                        self.guest_hit_by(conn, |g| {
                            let refused = p.owner == Some(Who::Player)
                                && !g.player_may_harm(g.player_team(), team.as_ref());
                            g.with_attack(attack, |g| g.pearl_player_contact(p, refused))
                        });
                    }
                } else if let Hit::Entity {
                    who: Who::Mob(id), ..
                } = hit
                    && let Some(m) = self.mobs.iter_mut().find(|m| m.id == id)
                {
                    let hurt = m.damage_projectile(
                        crate::game::entity::damage_level_of!(self, scoped),
                        0.0,
                        source,
                        aim,
                        [p.velocity.x, p.velocity.z],
                    );
                    self.settle_creaking_hurt(id);
                    if hurt {
                        self.thrown_hurt_mob(p, id, "minecraft:ender_pearl", 0.0);
                    }
                } else if let Hit::Entity {
                    who: Who::Mob(id), ..
                } = hit
                {
                    // ThrownEnderpearl.onHitEntity: the same 0 damage.
                    self.hurt_vehicle(p, id, 0.0);
                }
                // To where the pearl started its last tick (oldPosition).
                let mut to = p.previous;
                let mut damage = 5.0;
                let mut cancel = false;
                // EntityTeleportEvent.EnderPearl: a server player's pearl.
                if p.owner == Some(Who::Player)
                    && let Some(from) = self.player.as_ref().map(|pl| pl.position)
                    && let Some(owner) = self.native_acting_player().map(|player| player.entity())
                {
                    let dimension = self.dim;
                    let target;
                    (target, damage, cancel) = if let Some(impact) = pearl_impact.take() {
                        self.pearl_teleport_event(owner, impact, from, to, damage)
                    } else {
                        self.native_pearl_teleport(owner, p.id, from, to, damage, hit)
                    };
                    cancel |= self.dim != dimension
                        || self.player.as_ref().is_none_or(|pl| pl.position != from)
                        || self.native_acting_player().map(|player| player.entity()) != Some(owner);
                    // A target that is not a number keeps the pearl's.
                    if target.iter().all(|v| v.is_finite()) {
                        to = Vec3::new(target[0], target[1], target[2]);
                    }
                }
                // ThrownEnderpearl.isAllowedToTeleportOwner: an owner who is
                // dead or asleep cannot take the pearl, so it is discarded
                // where it lands (no teleport and no 5 damage).
                let taken = self.player.as_ref().is_some_and(|pl| {
                    horizon_client::projectiles::owner_can_take_pearl(
                        !pl.health.dead_or_dying(),
                        self.sleeping.is_some(),
                    )
                });
                if p.owner == Some(Who::Player) && taken && !cancel {
                    // ThrownEnderpearl: 5% endermite where the player was
                    // (when monsters spawn), teleport, 5 damage. The roll is
                    // the pearl's own random after the particle burst above
                    // (`this.random.nextFloat()`), not the level's.
                    if random.next_float() < 0.05
                        && self
                            .ui
                            .rules
                            .bool_at(horizon_client::gamerules::vanilla::SPAWN_MONSTERS)
                        && self.ui.difficulty != 0
                        && let Some(pl) = self.player.as_ref()
                    {
                        let from = pl.position;
                        // ThrownEnderpearl snaps the mite to its owner:
                        // `snapTo(owner pos, owner yRot, owner xRot)`.
                        if let Some(mut mite) = self.create_mob_reason(
                            "minecraft:endermite",
                            [from.x, from.y, from.z],
                            false,
                            SpawnSite::Raw,
                            Some(self.yaw),
                        ) {
                            mite.head_pitch = self.pitch.clamp(-90.0, 90.0);
                            mite.previous_head_pitch = mite.head_pitch;
                            self.insert_spawned_mob(mite);
                        }
                    }
                    // ThrownEnderpearl: a pearl still on its own portal
                    // cooldown leaves it on its owner
                    // (`owner.setPortalCooldown()`, the player's delay).
                    let pearl_on_cooldown = self.pearl_portal_cooldown(p.id) > 0;
                    if pearl_on_cooldown {
                        // A pearl lands in the level tick, outside any guest
                        // turn, where `portals.player` is only the transit
                        // copy guest turns swap in and out: write the
                        // owner's stored slot (the one the server travel
                        // pass reads) and the transit copy too, so the
                        // cooldown is there whichever side reads it next.
                        // The paired turn swaps restore the transit copy,
                        // so no other guest keeps it. Without a hosted
                        // owner (a dedicated or local game) the transit
                        // copy is the player's own.
                        let own_id = self.own_entity_id();
                        if let Some(host) = self.lan.as_mut()
                            && let Some(conn) = host
                                .hub
                                .guests
                                .iter()
                                .find(|g| {
                                    (own_id != 0 && g.entity_id == own_id)
                                        || host.hub.singleplayer_owner.is_some_and(|o| o == g.uuid)
                                })
                                .map(|g| g.conn)
                        {
                            host.play.entry(conn).or_default().portal.cooldown = 10;
                        }
                        self.portals.player.cooldown = 10;
                    }
                    self.pearl_takes_owner(to, damage);
                }
                if let Some(Who::Mob(id)) = p.owner {
                    self.mob_pearl_teleport(p, id, hit, pearl_impact);
                }
            }
            (ProjectileKind::SmallFireball, hit) => match hit {
                Hit::Entity { who, .. } => match who {
                    Who::Player => {
                        // SmallFireball.onHitEntity: remember the fire, ignite,
                        // and restore it when the hurt is refused (a raised shield).
                        let remaining = self.player.as_ref().map(|p| p.fire_ticks);
                        if let Some(p) = self.player.as_mut() {
                            p.ignite_for_ticks(100)?;
                        }
                        let hurt = self.attack_hits_player(
                            5.0,
                            [p.previous.x, p.previous.y, p.previous.z],
                            // `DamageSources.fireball`: unattributed without an owner.
                            damage_type(DamageKind::Fireball, p.owner.is_some()),
                        );
                        if !hurt
                            && let Some(remaining) = remaining
                            && let Some(pl) = self.player.as_mut()
                        {
                            pl.set_remaining_fire_ticks(remaining);
                        }
                    }
                    Who::Mob(id) => {
                        let hurt = self.mobs.iter_mut().find(|m| m.id == id).is_some_and(|m| {
                            let remaining = m.fire_ticks;
                            if !m.kind.flags.fire_immune {
                                m.ignite_for_ticks(100);
                            }
                            let hurt = m.damage_projectile(
                                crate::game::entity::damage_level_of!(self, scoped),
                                5.0,
                                source,
                                aim,
                                [p.velocity.x, p.velocity.z],
                            );
                            if !hurt {
                                m.fire_ticks = remaining;
                            }
                            hurt
                        });
                        self.settle_creaking_hurt(id);
                        if hurt {
                            self.player_hurt_mob(p, id);
                            self.shot_post_attack(
                                p,
                                who,
                                "minecraft:small_fireball",
                                damage_type(DamageKind::Fireball, p.owner.is_some()),
                            );
                        } else if !self.mobs.iter().any(|m| m.id == id) {
                            // SmallFireball.onHitEntity: 5 damage to a boat or minecart.
                            self.hurt_vehicle(p, id, 5.0);
                        }
                    }
                },
                Hit::Block { pos, face, .. } => {
                    // SmallFireball.onHitBlock: a mob's only with mobGriefing
                    // (NeoForge: `canEntityGrief` for the owner);
                    // BaseFireBlock.getState placed with updates (the fire
                    // ticks, ages and goes out where it can't stay).
                    let fire = [pos[0] + face[0], pos[1] + face[1], pos[2] + face[2]];
                    let may = match p.owner {
                        Some(Who::Mob(owner)) => self.can_entity_grief(Some(owner)),
                        _ => true,
                    };
                    if may
                        && self
                            .res
                            .facts()
                            .is_air(self.world.block(fire[0], fire[1], fire[2]))
                    {
                        let at = BlockPos::new(fire[0], fire[1], fire[2]);
                        let state =
                            self.with_level(|b, level, ticks| b.fire_state_for(level, ticks, at));
                        self.level_set(fire, state)?;
                    }
                }
                Hit::None => {}
            },
            (ProjectileKind::LargeFireball { power }, hit) => {
                // Fireball explosions are caused by the shooter. A direct hit
                // on the player takes `projectile_owner`, so read the owner
                // from the fireball.
                let owner = match p.owner {
                    Some(Who::Mob(id)) => Some(id),
                    _ => None,
                };
                if let Hit::Entity { who, .. } = hit {
                    match who {
                        Who::Player => {
                            self.attack_hits_player(
                                6.0,
                                [p.previous.x, p.previous.y, p.previous.z],
                                // `DamageSources.fireball`: unattributed without an owner.
                                damage_type(DamageKind::Fireball, p.owner.is_some()),
                            );
                        }
                        Who::Mob(id) => {
                            let hurt = self.mobs.iter_mut().find(|m| m.id == id).is_some_and(|m| {
                                m.damage_projectile(
                                    crate::game::entity::damage_level_of!(self, scoped),
                                    6.0,
                                    source,
                                    aim,
                                    [p.velocity.x, p.velocity.z],
                                )
                            });
                            self.settle_creaking_hurt(id);
                            if hurt {
                                self.player_hurt_mob(p, id);
                            }
                            self.shot_post_attack(
                                p,
                                who,
                                "minecraft:fireball",
                                damage_type(DamageKind::Fireball, p.owner.is_some()),
                            );
                        }
                    }
                }
                self.combat.explosion_owner = owner;
                self.combat.explosion_in_water = p.touching_water;
                // The blast's source names the owner, so a dragon it kills
                // remembers the player who shot it.
                self.set_blast_by_player(p.owner == Some(Who::Player));
                // LargeFireball.onHit: the fire follows
                // `EventHooks.canEntityGrief(level, getOwner())`, so a mod's
                // answer for whoever owns the fireball decides: the ghast that
                // shot it, or the player who sent it back.
                let fire = self.large_fireball_fire(p.owner, p.guest);
                self.combat.explosion_direct = Some(p.id);
                // The ghast that shot it, or the player who sent it back,
                // hears from the blast's vibration (`VibrationInfo`).
                let event = self.projectile_blast_event(p.id, p.owner, p.guest);
                let result = self.explode_mob(
                    atp,
                    *power as f32,
                    fire,
                    super::explosion::ExplosionSource::default()
                        .with_silence(self.entity_silent(p.id))
                        .with_entity(p.id, "minecraft:fireball")
                        .with_event(event),
                );
                self.combat.explosion_direct = None;
                self.set_blast_by_player(false);
                self.combat.explosion_owner = None;
                self.combat.explosion_in_water = false;
                result?;
            }
            // AbstractThrownPotion.onHit, then onHitAsPotion from the stack it
            // flies as: the splash happens where the hit was, a lingering
            // potion's cloud sits at the mob it hit (ThrownLingeringPotion),
            // and the potion that lands names the hurt it deals.
            (kind @ (ProjectileKind::Potion(..) | ProjectileKind::ExperienceBottle), hit) => {
                // A bottle flies as the bottle item (`getDefaultItem`).
                let bottle;
                let stack = match kind {
                    ProjectileKind::Potion(stack, _) => stack,
                    _ => {
                        bottle = Box::new(ItemStack::new("minecraft:experience_bottle", 1));
                        &bottle
                    }
                };
                let block = match hit {
                    Hit::Block { pos, face, .. } => Some((
                        pos,
                        Direction::approximate_nearest(Vec3::new(
                            f64::from(face[0]),
                            f64::from(face[1]),
                            f64::from(face[2]),
                        )),
                    )),
                    _ => None,
                };
                let mob = match hit {
                    Hit::Entity {
                        who: Who::Player, ..
                    } => self.player.as_ref().map(|pv| pv.position),
                    Hit::Entity {
                        who: Who::Mob(id), ..
                    } => self.mobs.iter().find(|m| m.id == id).map(|m| m.position),
                    _ => None,
                };
                let owner = self.potion_owner(p.owner, p.guest);
                let item = stack.item.to_string();
                self.splash(
                    stack,
                    at,
                    mob,
                    block,
                    p.age,
                    &owner,
                    self.entity_silent(p.id),
                    p.velocity,
                );
                if stack.item.as_ref() != "minecraft:experience_bottle" {
                    self.native_potion_splash(&item, [at.x, at.y, at.z]);
                }
            }
            // LlamaSpit.onHitEntity hurts only when the owner is a LivingEntity.
            (ProjectileKind::LlamaSpit, Hit::Entity { .. }) if p.owner.is_none() => {}
            (ProjectileKind::LlamaSpit, Hit::Entity { who, .. }) => match who {
                Who::Player => {
                    self.attack_hits_player(
                        1.0,
                        [p.previous.x, p.previous.y, p.previous.z],
                        "minecraft:spit",
                    );
                }
                Who::Mob(id) => {
                    if let Some(m) = self.mobs.iter_mut().find(|m| m.id == id) {
                        let hurt = m.damage_projectile(
                            crate::game::entity::damage_level_of!(self, scoped),
                            1.0,
                            source,
                            aim,
                            [p.velocity.x, p.velocity.z],
                        );
                        self.settle_creaking_hurt(id);
                        if hurt {
                            self.shot_post_attack(p, who, "minecraft:llama_spit", "minecraft:spit");
                        }
                    }
                }
            },
            // ShulkerBullet.onHitEntity: 4 damage, then levitation for 10 s.
            (ProjectileKind::ShulkerBullet { .. }, Hit::Entity { who, .. }) => match who {
                Who::Player => {
                    // Only a hit that hurt (`wasHurt`) brings the levitation.
                    if self.attack_hits_player(
                        4.0,
                        [p.previous.x, p.previous.y, p.previous.z],
                        "minecraft:mob_projectile",
                    ) {
                        self.give_player_effect("minecraft:levitation", 200, 0);
                    }
                }
                Who::Mob(id) => {
                    let hurt = if let Some(m) = self.mobs.iter_mut().find(|m| m.id == id) {
                        let hurt = m.damage_projectile(
                            crate::game::entity::damage_level_of!(self, scoped),
                            4.0,
                            source,
                            aim,
                            [p.velocity.x, p.velocity.z],
                        );
                        if hurt {
                            // Shulker.hurtServer: a shulker hit by a bullet.
                            horizon_client::mobs::shulker::hit_by_bullet(m);
                        }
                        hurt
                    } else {
                        false
                    };
                    self.settle_creaking_hurt(id);
                    if hurt {
                        // The hurt's teleport (`teleportSomewhere`,
                        // `hitByShulkerBullet`) comes before the levitation.
                        self.settle_hurt_teleports()?;
                        self.shot_post_attack(
                            p,
                            who,
                            "minecraft:shulker_bullet",
                            "minecraft:mob_projectile",
                        );
                        if let Some(m) = self.mobs.iter_mut().find(|m| m.id == id) {
                            m.add_effect("minecraft:levitation", 200, 0);
                        }
                    }
                }
            },
            // DragonFireball.onHit (its own owner's hit never gets here): the
            // dragon's breath where it burst.
            (ProjectileKind::DragonFireball, _) => self.dragon_fireball_on_hit(at),
            (ProjectileKind::WitherSkull { .. }, hit) => {
                let who = match hit {
                    Hit::Entity { who, .. } => Some(who),
                    _ => None,
                };
                self.wither_skull_hit(p, who, atp)?;
            }
            // ShulkerBullet.onHitBlock: `ServerLevel.sendParticles(EXPLOSION, x, y, z,
            // 2, 0.2, 0.2, 0.2, 0)` reaches the players, then the hit sound.
            (ProjectileKind::ShulkerBullet { .. }, Hit::Block { .. }) => {
                let options = horizon_client::particles::ParticleOptions::simple(
                    horizon_client::particles::ParticleType::Explosion,
                );
                self.particles
                    .send_particles(&options, atp, [0.2; 3], 0.0, 2);
                self.lan_send_particles(super::lan_particles::QueuedParticle {
                    dimension: self.dim.id(),
                    options: options.into(),
                    state: None,
                    at: atp,
                    spread: [0.2; 3],
                    speed: [0.0; 3],
                    count: 2,
                    randomization: 0,
                    force: false,
                });
                self.audio
                    .play("minecraft:entity.shulker_bullet.hit", Some(atp), 1.0, 1.0);
            }
            _ => {}
        }
        Ok(())
    }
    /// `Snowball`/`ThrownEgg.onHit`: entity event 3 for the guests, before the
    /// projectile is discarded (the clients lose it when the tracker next runs).
    fn thrown_break_event(&mut self, id: u32, at: [f64; 3]) {
        if id != 0 {
            self.lan_entity_event(id as i32, 3, at);
        }
    }
    /// `Snowball`/`ThrownEgg.handleEntityEvent(3)`: eight crumbs of the
    /// projectile's own item (`getItem`, so a blue egg breaks blue and a
    /// stack with another `item_model` into that model) where it broke, at
    /// rest for a snowball, scattered by the client entity's random (the
    /// particle engine's here) for an egg. A kind with no thrown item draws
    /// nothing.
    pub(super) fn item_burst(&mut self, at: [f64; 3], p: &Projectile) {
        let Some(stack) = p.thrown_stack() else {
            return;
        };
        let options = self.item_particle(&stack);
        let egg = p.kind == ProjectileKind::Egg;
        for _ in 0..8 {
            let v = if egg {
                let r = self.particles.random();
                [
                    (f64::from(r.next_float()) - 0.5) * 0.08,
                    (f64::from(r.next_float()) - 0.5) * 0.08,
                    (f64::from(r.next_float()) - 0.5) * 0.08,
                ]
            } else {
                [0.0; 3]
            };
            self.particles.add(&options, at, v);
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
    /// Right click on a mob (Mob.interact / mobInteract), on the mob under the
    /// crosshair or on the one a guest's interact packet named: returns true
    /// when consumed.
    pub(super) fn interact_mob(&mut self, target: Option<InteractTarget>) -> Result<bool> {
        let Some(mut index) = self.mob_interaction_target(target) else {
            return Ok(false);
        };
        // CamelHusk.interact: any click on it keeps it (`setPersistenceRequired`).
        horizon_client::mobs::camel::keep_on_interact(&mut self.mobs[index]);
        // PlayerInteractTrigger: the name tag as it was before it named the mob.
        let used = self.held().cloned();
        if self.name_mob(index) {
            if let Some(stack) = &used {
                let target = self.mob_entity(&self.mobs[index]);
                self.trigger_item_entity("minecraft:player_interacted_with_entity", stack, &target);
            }
            return Ok(true);
        }
        // Shears ask the mob's entity parts first, then fire `player_shear_entity`.
        if self.held_shears(super::item_abilities::ability::SHEARS_HARVEST)
            && let Some(consumed) = self.player_shear(&mut index)
        {
            return Ok(consumed);
        }
        if self.spawn_egg_offspring(index) {
            self.swing_arm();
            return Ok(true);
        }
        {
            let item = self.held().map(|h| h.item.to_string()).unwrap_or_default();
            let used = self.held().cloned();
            if let Some(context) = self.interact_leash_with_item_context(index, &item) {
                let used = match context {
                    super::leads::LeashInteraction::WithItem => used,
                    super::leads::LeashInteraction::WithoutItem => {
                        Some(ItemStack::new("minecraft:air", 0))
                    }
                };
                if let Some(stack) = &used {
                    let target = self.mob_entity(&self.mobs[index]);
                    self.trigger_item_entity(
                        "minecraft:player_interacted_with_entity",
                        stack,
                        &target,
                    );
                }
                self.swing_arm();
                return Ok(true);
            }
        }
        let held = self.held().cloned();
        let item = held
            .as_ref()
            .map(|h| h.item.to_string())
            .unwrap_or_default();
        let shears = self.held_shears(super::item_abilities::ability::SHEARS_HARVEST);
        let remove_armor = self.held_shears(super::item_abilities::ability::SHEARS_REMOVE_ARMOR);
        // Bucketable.bucketMobPickup: a water bucket scoops up a fish, a
        // tadpole or an axolotl, with the data its bucket carries.
        if item == "minecraft:water_bucket"
            && self.mobs[index].alive()
            && let Some((bucket, sound)) = bucketable(self.mobs[index].species())
        {
            let mut filled = ItemStack::new(bucket, 1);
            filled.extra = Some(std::sync::Arc::new(
                horizon_client::entity_nbt::bucket_components(&self.mobs[index]),
            ));
            // `pickupEntity.playSound(getPickupSound(), 1, 1)`: the mob's own
            // `Entity.playSound`, at its feet on its own source, and nothing
            // from a silent one.
            let m = &self.mobs[index];
            if !m.silent {
                let at = [m.position.x, m.position.y, m.position.z];
                self.audio
                    .play_on(m.sound_source().index(), sound, Some(at), 1.0, 1.0);
            }
            self.trigger_item("minecraft:filled_bucket", &filled);
            // PlayerInteractTrigger: the water bucket as it was, and the mob picked up.
            if let Some(stack) = &held {
                let target = self.mob_entity(&self.mobs[index]);
                self.trigger_item_entity("minecraft:player_interacted_with_entity", stack, &target);
            }
            let species = bucket.trim_end_matches("_bucket").to_owned();
            let id = self.mobs[index].id as i32;
            // Leashable.dropLeash, then discard.
            self.break_leash(id as u32, true, false);
            self.mobs[index].removed = true;
            self.filled_result_in(self.held_slot(), filled, false);
            if let (Some(player), Some(name)) = (self.lan_acting_uuid, self.lan_acting_name.clone())
            {
                self.native_player_bucket_entity(player, &name, id, &species);
            }
            self.swing_arm();
            return Ok(true);
        }
        // AgeableMob.mobInteract: a golden dandelion on a baby freezes its
        // growth, or lets it grow again.
        if self.mobs[index].alive() && self.age_lock_takes(&self.mobs[index], &item) {
            let entity_id = self.mobs[index].id;
            self.set_age_locked(index);
            if let (Some(player), Some(name)) = (self.lan_acting_uuid, self.lan_acting_name.clone())
            {
                self.native_player_toggle_entity_age_lock(
                    player,
                    &name,
                    entity_id,
                    self.mobs[index].extra.age_locked,
                );
            }
            if let Some(stack) = &held {
                let target = self.mob_entity(&self.mobs[index]);
                self.trigger_item_entity("minecraft:player_interacted_with_entity", stack, &target);
            }
            self.swing_arm();
            return Ok(true);
        }
        let creative = self.creative;
        // The hand's slot (Player.interactOn passes the hand).
        let selected = self.held_slot();
        // Panda.mobInteract: bamboo, or a click on a panda lying on its back.
        if self.mobs[index].species() == Species::Panda && self.mobs[index].alive() {
            let taken = self.interact_panda(index, &item);
            if taken {
                self.swing_arm();
            }
            return Ok(taken);
        }
        if self.interact_zombie_villager(index, &item) {
            return Ok(true);
        }
        if self.interact_trader(index, &item)? {
            self.swing_arm();
            return Ok(true);
        }
        let sheep = self.interact_sheep_dye(index);
        if sheep != Answer::Passed {
            // For the trigger below: a mod's event hook may take the mob away before it.
            let target = self.mob_entity(&self.mobs[index]);
            // `Mob.interact`: any taken click, also one that changed nothing.
            let at = self.mobs[index].position;
            let ctx = self.who_context(Some(Who::Player), None);
            self.post_game_event("minecraft:entity_interact", [at.x, at.y, at.z], ctx);
            // PlayerInteractTrigger: the dye as it was before it coloured the sheep.
            if let Some(stack) = &held {
                self.trigger_item_entity("minecraft:player_interacted_with_entity", stack, &target);
            }
            // CONSUME ends the click without a swing.
            if sheep != Answer::Consumed {
                self.swing_arm();
            }
            return Ok(true);
        }
        if self.interact_allay(index, held.as_ref()) {
            self.swing_arm();
            return Ok(true);
        }
        if self.interact_sulfur_cube(index, &item)? {
            if let Some(stack) = &held {
                let target = self.mob_entity(&self.mobs[index]);
                self.trigger_item_entity("minecraft:player_interacted_with_entity", stack, &target);
            }
            self.swing_arm();
            return Ok(true);
        }
        if self.interact_armadillo(index, &item) {
            if let Some(stack) = &held {
                let target = self.mob_entity(&self.mobs[index]);
                self.trigger_item_entity("minecraft:player_interacted_with_entity", stack, &target);
            }
            self.swing_arm();
            return Ok(true);
        }
        if self.interact_copper_golem(index, &item) {
            self.swing_arm();
            return Ok(true);
        }
        if self.interact_shear_mob(index, shears) {
            self.swing_arm();
            return Ok(true);
        }
        if let Some(sheared) = self.shear_saddle(index) {
            if sheared {
                self.swing_arm();
            }
            return Ok(sheared);
        }
        // AbstractHorse.mobInteract: feed, equip or ride.
        if self.interact_mount(index, &item) {
            self.swing_arm();
            return Ok(true);
        }
        // Horse, AbstractChestedHorse and ZombieHorse.mobInteract return
        // `fedFood`'s result: offered its food, the click ends there whether
        // the mount ate or not.
        if self.food_offered_to_mount(index, &item) {
            return Ok(true);
        }
        // PiglinAi.mobInteract: hand over barter currency to admire.
        if self.mobs[index].alive() && held.as_ref().is_some_and(|h| self.give_piglin(index, h)) {
            self.swing_arm();
            if !creative && let Some(stack) = self.stack_in_mut(selected).as_mut() {
                stack.count -= 1;
                if stack.count == 0 {
                    *self.stack_in_mut(selected) = None;
                }
            }
            return Ok(true);
        }
        // Creeper.mobInteract: any item in #creeper_igniters, damaged when it
        // is damageable and used up otherwise.
        let creeper_igniter = self
            .res
            .items()
            .item_tags
            .get("minecraft:creeper_igniters")
            .is_some_and(|t| t.contains(&*item));
        let fish = self
            .res
            .items()
            .item_tags
            .get("minecraft:fishes")
            .is_some_and(|t| t.contains(&*item));
        let damageable = self
            .res
            .items()
            .get(&item)
            .is_some_and(|i| i.max_damage > 0);
        // Wolf/Cat.mobInteract: an owner's #wolf_collar_dyes /
        // #cat_collar_dyes item dyes the collar; one of the colour the collar
        // already has (or with no dye component) makes the pet sit or stand.
        let wolf_collar_dye = world_items!(self)
            .item_tags
            .get("minecraft:wolf_collar_dyes")
            .is_some_and(|t| t.contains(&*item));
        let cat_collar_dye = world_items!(self)
            .item_tags
            .get("minecraft:cat_collar_dyes")
            .is_some_and(|t| t.contains(&*item));
        // The colour comes from the held stack's effective `minecraft:dye`
        // component, not from the item id: a patch wins, a removal means none.
        let collar_dye_color = held.as_ref().and_then(|h| {
            horizon_client::mobs::sheep_dye::dye_color(
                h,
                self.res.items().get(&item).and_then(|i| i.dye.as_deref()),
            )
        });
        let parrot_poisonous = self
            .res
            .items()
            .item_tags
            .get("minecraft:parrot_poisonous_food")
            .is_some_and(|t| t.contains(&*item));
        let player_at = self.eye_position();
        let player_feet = self
            .player
            .as_ref()
            .map(|p| [p.position.x, p.position.y, p.position.z]);
        let acting = self.acting_player_uuid();
        let (acting_id, acting_entity_id) = (self.native_acting_id(), self.own_entity_id());
        let sneaking =
            self.keys.held(Action::Sneak) || self.keys.raw(&winit::keyboard::KeyCode::ShiftRight);
        let held_damage = held.as_ref().map_or(0, |h| h.damage as i32);
        let held_extra = held.as_ref().and_then(|h| h.extra.clone());
        let shear_place = (shears && self.mobs[index].species() == Species::Sheep).then(|| {
            let at = self.mobs[index].position;
            self.loot_place_at([at.x, at.y, at.z], None)
        });
        let m = &mut self.mobs[index];
        if !m.alive() {
            return Ok(false);
        }
        let species = m.species();
        let center = m.center();
        // Wolf armor the owner takes off with shears or leaves a dropped stack of.
        let mut armor_drop: Option<ItemStack> = None;
        let mut equip_event: Option<bool> = None;
        let mut consume = false;
        // `Mob.usePlayerItem`, which gives the item's container back, not `ItemStack.consume`.
        let mut fed = false;
        let mut give: Option<&str> = None;
        let mut sound: Option<(&str, f32, f32)> = None;
        // Sounds played as vanilla plays them: (event, volume, pitch) at the feet.
        let mut eat: Option<(&'static str, f32, f32)> = None;
        let mut fed_mob_left = false;
        let feet = [m.position.x, m.position.y, m.position.z];
        // Its `getSoundSource()`, read now: a love-mode hook may remove the mob.
        let mob_source = m.sound_source();
        let mut handled = true;
        // The answer is `SUCCESS.withoutItem()`.
        let mut without_item = false;
        let mut ignited_creeper = false;
        let mut clear_wolf_target = false;
        let mut drops: Vec<(String, u32)> = Vec::new();
        // The shearing table rolled, for the mods.
        let mut drops_table = String::new();
        let mob = (m.id, super::native_hooks::mob_kind(m));
        // `Sheep.shear` adds a spread on top of the ItemEntity's own motion.
        let mut wool = false;
        // A cat collar-dye item of the collar's own colour (or with no dye
        // component) skips the heal branch below (vanilla's `else if`) but
        // still falls through to sitting; the wolf's skips armour and repair
        // (heal comes first) and sits too. A different colour dyes on both.
        let collar_dye_blocked = cat_collar_dye
            && m.extra.tame
            && m.extra.owner == Some(acting)
            && collar_dye_color.is_none_or(|c| c == m.extra.color);
        let is_food = m.kind.food.contains(&item);
        let baby_turtle = species == Species::Turtle && m.is_baby();
        // MushroomCow.getEffectsFromItemStack: the item's block supplies them.
        let flower = if species == Species::Mooshroom {
            world_items!(self).stew_effects(&item).map(<[_]>::to_vec)
        } else {
            None
        };
        let mut give_stew: Option<Vec<(Arc<str>, i32)>> = None;
        // `Some(true)` for the four spell particles, `Some(false)` for the two
        // smoke puffs of a cow that already holds effects.
        let mut stew_particles: Option<bool> = None;
        // `Ocelot.mobInteract`: whether the fish won its trust.
        let mut ocelot_trust: Option<bool> = None;
        match species {
            Species::Cow | Species::Mooshroom if item == "minecraft:bucket" && !m.is_baby() => {
                give = Some("minecraft:milk_bucket");
                consume = true;
                sound = Some(("entity.cow.milk", 1.0, 1.0));
            }
            // Goat.mobInteract: a bucket on an adult gives milk.
            Species::Goat if item == "minecraft:bucket" && !m.is_baby() => {
                give = Some("minecraft:milk_bucket");
                consume = true;
                let milk = if m.extra.screaming {
                    "entity.goat.screaming.milk"
                } else {
                    "entity.goat.milk"
                };
                sound = Some((milk, 1.0, 1.0));
            }
            // MushroomCow.mobInteract: a bowl gives back what a flower left as
            // a suspicious stew, or plain stew when it holds no effects.
            Species::Mooshroom if item == "minecraft:bowl" && !m.is_baby() => {
                consume = true;
                match m.extra.stew_effects.take() {
                    Some(effects) => {
                        give = Some("minecraft:suspicious_stew");
                        give_stew = Some(effects);
                        // `playSound(.., 1.0F, 1.0F)` at the feet.
                        eat = Some(("entity.mooshroom.suspicious_milk", 1.0, 1.0));
                    }
                    None => {
                        give = Some("minecraft:mushroom_stew");
                        sound = Some(("entity.mooshroom.milk", 1.0, 1.0));
                    }
                }
            }
            Species::Mooshroom if shears && !m.is_baby() => {
                let player = Some(self.native_acting_id());
                self.shear_mooshroom(index, player, held.as_ref().expect("held shears"));
                let ctx = self.who_context(Some(horizon_client::mobs::Who::Player), None);
                self.post_game_event("minecraft:shear", feet, ctx);
                self.damage_held_tool();
            }
            // MushroomCow.mobInteract: a brown adult takes the flower's effects
            // unless it holds some already, when it only puffs smoke.
            Species::Mooshroom if m.extra.variant == 1 && !m.is_baby() && flower.is_some() => {
                if m.extra.stew_effects.is_some() {
                    stew_particles = Some(false);
                } else {
                    m.extra.stew_effects = Some(flower.expect("the guard checked"));
                    consume = true;
                    eat = Some(("entity.mooshroom.eat", 2.0, 1.0));
                    stew_particles = Some(true);
                }
            }
            // `interact_sheep_dye` answered for a shorn one and a lamb.
            Species::Sheep if shears => {
                self.audio.play_bound(
                    "minecraft:entity.sheep.shear",
                    7,
                    1.0,
                    1.0,
                    horizon_client::sound_engine::SoundEntity::new(m.id, feet, m.silent),
                    None,
                );
                m.extra.sheared = true;
                let color = horizon_client::mobs::render::DYE_NAMES[m.extra.color as usize & 15];
                drops_table = format!("minecraft:shearing/sheep/{color}");
                let place = shear_place.unwrap_or_default();
                let stacks = horizon_world::loot::with_native_loot_place(place, || {
                    world_items!(self).loot_table(&drops_table, false, None, &mut self.world.random)
                });
                drops.extend(stacks.into_iter().map(|s| (s.item.to_string(), s.count)));
                wool = true;
                let ctx = self.who_context(Some(horizon_client::mobs::Who::Player), None);
                self.post_game_event("minecraft:shear", feet, ctx);
                self.damage_held_tool();
            }
            // Entity.interact: shears take a tamed wolf's armor off for its owner.
            Species::Wolf
                if remove_armor
                    && m.extra.tame
                    && m.extra.owner == Some(acting)
                    && m.extra.body_id().is_some()
                    && !sneaking =>
            {
                armor_drop = m.equipment_stacks()[6].clone();
                m.extra.set_body_stack(None);
                eat = Some(("item.armor.unequip_wolf", 1.0, 1.0));
                equip_event = Some(false);
                self.damage_held_tool();
            }
            // Wolf.mobInteract: heal, dye the collar or sit/stand when tame;
            // a bone tames a wild one a third of the time.
            Species::Wolf if m.extra.tame && is_food && m.health < m.attrs.max_health => {
                let heal = self
                    .res
                    .items()
                    .get(&item)
                    .and_then(|i| i.food.as_ref())
                    .map_or(2.0, |f| f.0 as f32 * 2.0);
                // TamableAnimal.feed(.., 2.0F, 2.0F): heals twice the nutrition,
                // then playEatingSound, which wolves leave empty.
                m.heal(&self.loop_context, heal);
                fed = true;
            }
            // Wolf.mobInteract: the owner puts wolf armor on a tamed adult.
            Species::Wolf
                if item == "minecraft:wolf_armor"
                    && m.extra.tame
                    && m.extra.owner == Some(acting)
                    && m.extra.body_id().is_none()
                    && !m.is_baby()
                    && !wolf_collar_dye =>
            {
                let mut body = ItemStack::new(item.as_str(), 1);
                body.damage = held_damage.max(0) as u32;
                body.extra = held_extra;
                m.extra.set_body_stack(Some(body));
                horizon_client::mobs::finalize::guarantee_equipped_drop(
                    m,
                    horizon_items::equipment::BODY,
                );
                consume = true;
                eat = Some(("item.armor.equip_wolf", 1.0, 1.0));
                equip_event = Some(true);
            }
            // Wolf.mobInteract: an armadillo scute repairs a sitting wolf's
            // armor by an eighth of its durability.
            Species::Wolf
                if item == "minecraft:armadillo_scute"
                    && m.extra.tame
                    && m.extra.owner == Some(acting)
                    && m.extra.sitting
                    && m.extra.body_id().is_some()
                    && m.extra.body_damage() > 0
                    && !wolf_collar_dye =>
            {
                m.extra.set_body_damage(
                    m.extra.body_damage()
                        - (horizon_client::mobs::WOLF_ARMOR_DURABILITY as f32 * 0.125) as i32,
                );
                consume = true;
                eat = Some(("item.wolf_armor.repair", 1.0, 1.0));
            }
            Species::Wolf
                if m.extra.tame
                    && m.extra.owner == Some(acting)
                    && wolf_collar_dye
                    && collar_dye_color.is_some_and(|c| c != m.extra.color) =>
            {
                m.extra.color = collar_dye_color.expect("the guard checked");
                consume = true;
                // Level.playSound(player, this, DYE_USE, PLAYERS): the player's
                // own client plays it (`remote_mob_answers`).
                self.play_mob_bound_sound(index, "minecraft:item.dye.use", 7, 1.0, 1.0, true);
            }
            // Wolf.mobInteract: Animal.mobInteract first breeds an adult or
            // grows a baby with the food; only when it did not does the owner
            // make the pet sit or stand.
            Species::Wolf
                if m.extra.tame && m.extra.owner == Some(acting) && !(is_food && takes_food(m)) =>
            {
                without_item = true;
                m.extra.sitting = !m.extra.sitting;
                // The goal's stop normally clears the pose, but a goal that
                // never started (a loaded pose) has no stop to run.
                if !m.extra.sitting {
                    m.extra.sitting_pose = false;
                }
                m.ai.jumping = false;
                m.nav_stop();
                clear_wolf_target = true;
                self.world.mark_dirty((
                    m.position.x.floor() as i32 >> 4,
                    m.position.z.floor() as i32 >> 4,
                ));
            }
            Species::Wolf
                if !m.extra.tame
                    && item == "minecraft:bone"
                    && !horizon_client::mobs::tame::angry(m) =>
            {
                consume = true;
                let rolled = m.random.next_int_bound(3).unwrap_or(1) == 0;
                let tamed =
                    rolled && !self.animal_tame_cancelled(index, acting_id, acting_entity_id);
                let m = &mut self.mobs[index];
                if tamed {
                    horizon_client::mobs::tame::set_tame(m, true);
                    m.extra.owner = Some(acting);
                    m.persistent = true;
                    m.nav_stop();
                    clear_wolf_target = true;
                    m.extra.sitting = true;
                }
                // TamableAnimal.spawnTamingParticles (entity event 7 or 6).
                self.mob_event_particles(self.mobs[index].id, if tamed { 7 } else { 6 });
                if tamed {
                    let view = self.mob_entity(&self.mobs[index]);
                    self.trigger_entity("minecraft:tame_animal", "entity", &view);
                    self.pet_tamed(index);
                }
                let m = &self.mobs[index];
                self.world.mark_dirty((
                    m.position.x.floor() as i32 >> 4,
                    m.position.z.floor() as i32 >> 4,
                ));
            }
            // Cat.mobInteract: dye, heal or sit when tame; fish may tame a wild one.
            Species::Cat
                if m.extra.tame
                    && m.extra.owner == Some(acting)
                    && cat_collar_dye
                    && collar_dye_color.is_some_and(|c| c != m.extra.color) =>
            {
                m.extra.color = collar_dye_color.expect("the guard checked");
                m.persistent = true;
                consume = true;
                // Level.playSound(null, this, DYE_USE, PLAYERS), on the server only.
                self.play_mob_bound_sound(index, "minecraft:item.dye.use", 7, 1.0, 1.0, false);
            }
            Species::Cat
                if m.extra.tame
                    && m.extra.owner == Some(acting)
                    && is_food
                    && m.health < m.attrs.max_health
                    && !collar_dye_blocked =>
            {
                let heal = self
                    .res
                    .items()
                    .get(&item)
                    .and_then(|i| i.food.as_ref())
                    .map_or(1.0, |f| f.0 as f32);
                // TamableAnimal.feed.
                m.heal(&self.loop_context, heal);
                fed = true;
                eat = eating_sound(m, &mut self.world.random);
            }
            // Cat.mobInteract: Animal.mobInteract first breeds an adult or
            // grows a baby with the food; only when it did not does the owner
            // make the pet sit or stand.
            Species::Cat
                if m.extra.tame && m.extra.owner == Some(acting) && !(is_food && takes_food(m)) =>
            {
                m.extra.sitting = !m.extra.sitting;
                // A loaded pose has no goal stop to clear it.
                if !m.extra.sitting {
                    m.extra.sitting_pose = false;
                }
                self.world.mark_dirty((
                    m.position.x.floor() as i32 >> 4,
                    m.position.z.floor() as i32 >> 4,
                ));
            }
            // Parrot.mobInteract: the owner makes a tame parrot on the ground
            // sit or stand (poisonous food is handled apart).
            Species::Parrot
                if m.extra.tame
                    && m.extra.owner == Some(acting)
                    && m.on_ground
                    && !parrot_poisonous =>
            {
                m.extra.sitting = !m.extra.sitting;
                // A loaded pose has no goal stop to clear it.
                if !m.extra.sitting {
                    m.extra.sitting_pose = false;
                }
                self.world.mark_dirty((
                    m.position.x.floor() as i32 >> 4,
                    m.position.z.floor() as i32 >> 4,
                ));
            }
            Species::Cat if !m.extra.tame && is_food => {
                fed = true;
                m.persistent = true;
                let rolled = m.random.next_int_bound(3).unwrap_or(1) == 0;
                let tamed =
                    rolled && !self.animal_tame_cancelled(index, acting_id, acting_entity_id);
                let m = &mut self.mobs[index];
                if tamed {
                    m.extra.tame = true;
                    m.extra.owner = Some(acting);
                    m.extra.sitting = true;
                }
                eat = eating_sound(m, &mut self.world.random);
                // TamableAnimal.spawnTamingParticles (entity event 7 or 6).
                self.mob_event_particles(self.mobs[index].id, if tamed { 7 } else { 6 });
                if tamed {
                    let view = self.mob_entity(&self.mobs[index]);
                    self.trigger_entity("minecraft:tame_animal", "entity", &view);
                    self.pet_tamed(index);
                }
                let m = &self.mobs[index];
                self.world.mark_dirty((
                    m.position.x.floor() as i32 >> 4,
                    m.position.z.floor() as i32 >> 4,
                ));
            }
            // IronGolem.mobInteract: an iron ingot repairs 25 health.
            Species::IronGolem
                if item == "minecraft:iron_ingot" && m.health < m.attrs.max_health =>
            {
                m.heal(&self.loop_context, 25.0);
                consume = true;
                eat = Some(("entity.iron_golem.repair", 1.0, m.golem_repair_pitch()));
            }
            Species::Creeper if creeper_igniter => {
                m.extra.flag = true;
                ignited_creeper = true;
                // FIRECHARGE_USE for a fire charge, else FLINTANDSTEEL_USE,
                // at the creeper's feet with a pitch from its own random.
                let event = if item == "minecraft:fire_charge" {
                    "item.firecharge.use"
                } else {
                    "item.flintandsteel.use"
                };
                eat = Some((event, 1.0, m.random.next_float() * 0.4 + 0.8));
                if damageable {
                    self.damage_held_tool();
                } else {
                    consume = true;
                }
            }
            // Parrot.mobInteract: #parrot_poisonous_food (a cookie) poisons the
            // parrot for 45 s and then hurts it with a player attack of
            // Float.MAX_VALUE, which an invulnerable one shrugs off.
            Species::Parrot
                if self
                    .res
                    .items()
                    .item_tags
                    .get("minecraft:parrot_poisonous_food")
                    .is_some_and(|t| t.contains(&*item)) =>
            {
                fed = true;
                m.add_effect("minecraft:poison", 900, 0);
                let id = m.id;
                let hurt = m.damage(
                    crate::game::entity::damage_level_of!(self),
                    f32::MAX,
                    horizon_client::mobs::Damage::player(player_at.unwrap_or(center)),
                );
                // The feeder gets the kill, as for a normal player attack.
                if hurt {
                    self.remember_mob_player_credit(id);
                }
            }
            // Parrot.mobInteract: parrot food may tame a wild one (one time in
            // ten); a parrot never takes it as Animal food (isFood is false).
            Species::Parrot if !m.extra.tame && is_food => {
                fed = true;
                if !m.silent {
                    let pitch = 1.0 + (m.random.next_float() - m.random.next_float()) * 0.2;
                    eat = Some(("entity.parrot.eat", 1.0, pitch));
                }
                let rolled = m.random.next_int_bound(10).unwrap_or(1) == 0;
                let tamed =
                    rolled && !self.animal_tame_cancelled(index, acting_id, acting_entity_id);
                let m = &mut self.mobs[index];
                if tamed {
                    m.extra.tame = true;
                    m.extra.owner = Some(acting);
                }
                // TamableAnimal.spawnTamingParticles (entity event 7 or 6).
                self.mob_event_particles(self.mobs[index].id, if tamed { 7 } else { 6 });
                if tamed {
                    let view = self.mob_entity(&self.mobs[index]);
                    self.trigger_entity("minecraft:tame_animal", "entity", &view);
                    self.pet_tamed(index);
                }
            }
            // Dolphin.mobInteract: a fish makes a baby grow by a tenth and an
            // adult remember it (`gotFish`), to swim to a treasure.
            Species::Dolphin if fish => {
                eat = Some(("entity.dolphin.eat", 1.0, 1.0));
                if horizon_client::mobs::ai::can_age_up(m) {
                    let secs = ((-m.extra.age / 20) as f32 * 0.1) as i32;
                    horizon_client::mobs::ai::age_up(m, secs, true);
                } else {
                    m.extra.flag = true;
                }
                consume = true;
            }
            // Tadpole.feed: frog food ages it by a tenth of the time left to
            // grow into a frog (it grows on its next tick once past 24000).
            Species::Tadpole if is_food && !m.extra.age_locked => {
                consume = true;
                let left = 24_000 - m.extra.age;
                m.extra.age += ((left / 20) as f32 * 0.1) as i32 * 20;
                // One happy villager particle at rest about the body.
                self.particles_around_mob(
                    self.mobs[index].id,
                    "happy_villager",
                    horizon_client::particles::Burst::HORSE_EATING,
                );
            }
            // Bee.mobInteract: a wither rose or an open eyeblossom is eaten for
            // its `getBeeInteractionEffect` instead of breeding the bee.
            Species::Bee
                if is_food
                    && matches!(
                        &*item,
                        "minecraft:wither_rose" | "minecraft:open_eyeblossom"
                    ) =>
            {
                if &*item == "minecraft:wither_rose" {
                    m.add_effect("minecraft:wither", 40, 0);
                } else {
                    m.add_effect("minecraft:poison", 25, 0);
                }
                fed = true;
            }
            // Ocelot.mobInteract: raw fish from a hand within 3 blocks, while it comes for the
            // food (`temptGoal.isRunning`), is used up; one time in three it trusts the player
            // (entity event 41, hearts), otherwise smoke (event 40). Anything else is
            // `Animal.mobInteract`.
            Species::Ocelot
                if is_food
                    && !m.extra.trusting
                    && m.ai.goals.is_running("OcelotTemptGoal")
                    && player_feet.is_some_and(|p| {
                        let d = [
                            p[0] - m.position.x,
                            p[1] - m.position.y,
                            p[2] - m.position.z,
                        ];
                        d[0] * d[0] + d[1] * d[1] + d[2] * d[2] < 9.0
                    }) =>
            {
                fed = true;
                let trusts = m.random.next_int_bound(3).unwrap_or(1) == 0;
                if trusts {
                    m.extra.trusting = true;
                }
                ocelot_trust = Some(trusts);
            }
            // HappyGhast.canFallInLove: never, so only a ghastling takes food.
            _ if is_food
                && m.kind.flags.animal
                && species != Species::Parrot
                && (species != Species::HappyGhast || m.is_baby()) =>
            {
                // Animal.mobInteract: breed adults, speed up babies, then
                // playEatingSound (silent unless the species overrides it).
                let eligible = m.extra.age == 0 && takes_food(m);
                let Some((current_index, loved)) = self.animal_love_decision(index, eligible)
                else {
                    return Ok(true);
                };
                index = current_index;
                match feed_animal_with_love_decision(
                    &mut self.mobs[index],
                    &mut self.world.random,
                    Some(acting),
                    loved,
                ) {
                    Some(sound) => {
                        fed = true;
                        eat = sound;
                        // Hoglin.mobInteract: setPersistenceRequired once it took the food.
                        if species == Species::Hoglin {
                            self.mobs[index].persistent = true;
                        }
                        // Axolotl.usePlayerItem: a tropical fish bucket is
                        // emptied into a water bucket in its place.
                        if species == Species::Axolotl && &*item == "minecraft:tropical_fish_bucket"
                        {
                            give = Some("minecraft:water_bucket");
                        }
                        // Animal.setInLove: entity event 18 (a baby that
                        // only grew is not in love).
                        if loved && self.mobs[index].extra.in_love > 0 {
                            let id = self.mobs[index].id;
                            self.love_cause.insert(id, self.lan_acting);
                            let kind = self.mobs[index].kind.id.clone();
                            self.native_entity_enter_love_mode(id, &kind, self.lan_acting_uuid);
                            if let Some(current_index) = self.feeding_animal_index(index, id) {
                                index = current_index;
                                self.mob_event_particles(id, 18);
                            } else {
                                fed_mob_left = true;
                            }
                        }
                    }
                    // Animal.mobInteract still consumes the client click when
                    // an adult cannot breed, without swinging or taking food.
                    None => return Ok(true),
                }
            }
            _ => handled = false,
        }
        if !handled {
            return Ok(false);
        }
        if clear_wolf_target {
            self.set_event_ai_target(mob.0, None, self.lan_acting);
        }
        if ignited_creeper {
            self.native_creeper_ignite(
                self.mobs[index].id,
                horizon_client::lan::playerdata::ints_uuid(acting),
                &item,
            );
        }
        if let Some(trusts) = ocelot_trust {
            // `spawnTrustingParticles` on the clients: entity event 41 (hearts) or 40 (smoke).
            self.mob_event_particles(self.mobs[index].id, if trusts { 41 } else { 40 });
        }
        if let Some(fresh) = stew_particles {
            // `SpellParticleOption.create(EFFECT, -1, 1)` is the plain white
            // effect particle; the smoke is the already-fed answer.
            let ty = if fresh {
                ParticleType::Effect
            } else {
                ParticleType::Smoke
            };
            let options = ParticleOptions::simple(ty);
            let at = [feet[0], feet[1] + 0.5, feet[2]];
            let (spread, count) = ([0.5, 0.0, 0.5], if fresh { 4 } else { 2 });
            // shortcut: scalar speed models DEFAULT randomization; 26.3 sends
            // ALTERNATIVE_WITH_SPEED with a per-axis maximum speed.
            self.particles
                .send_particles(&options, at, spread, 0.2, count);
            self.lan_send_particles(super::lan_particles::QueuedParticle {
                dimension: self.dim.id(),
                options: options.into(),
                state: None,
                at,
                spread,
                speed: [0.2; 3],
                count: count as i32,
                randomization: 0,
                force: false,
            });
        }
        // For PlayerInteractTrigger below: a mod's drops hook may take the mob away before it.
        let used = if without_item {
            Some(ItemStack::new("minecraft:air", 0))
        } else {
            held.clone()
        };
        let target = (!fed_mob_left && used.is_some()).then(|| self.mob_entity(&self.mobs[index]));
        // Turtle.ageBoundaryReached: food that finishes a baby's growth.
        if baby_turtle && !self.mobs[index].is_baby() {
            self.handle_mob_events(vec![MobEvent::GiftLoot {
                mob: self.mobs[index].id,
                table: "minecraft:gameplay/turtle_grow",
                at: feet,
            }])?;
        }
        match sound {
            // Sheep.shear: level.playSound(null, this, SHEEP_SHEAR, PLAYERS, 1, 1).
            // DyeItem.interactLivingEntity: level.playSound(player, sheep,
            // DYE_USE, PLAYERS, 1, 1), whose player is left out because their
            // client played it; Horizon's own client plays it from the packet,
            // so every player gets it.
            Some((s @ ("entity.sheep.shear" | "item.dye.use"), volume, pitch)) => {
                let name = full_id(s);
                let id = self.mobs[index].id;
                let sound =
                    LevelSound::new(&name, feet, volume, pitch).in_source(SoundSource::Players);
                self.play_bound_sound(sound, id, None);
            }
            Some((s, volume, pitch)) => {
                self.audio.play(&full_id(s), Some(feet), volume, pitch);
            }
            None => {}
        }
        if let Some((s, volume, pitch)) = eat {
            let name = full_id(s);
            if eating_sound_is_bound(species) {
                let sound =
                    LevelSound::new(&name, feet, volume, pitch).in_source(SoundSource::Neutral);
                self.play_bound_sound(sound, mob.0, None);
            } else {
                // The mob's own `playSound` or `onEquipItem` (wolf armor put on,
                // sheared off or repaired, a creeper lit): its `getSoundSource()`,
                // which an `item.*` name alone would put on PLAYERS.
                self.audio
                    .play_on(mob_source.index(), &name, Some(feet), volume, pitch);
            }
        }
        // `give` uses the item up itself.
        if (consume || fed)
            && give.is_none()
            && !creative
            && let Some(stack) = self.stack_in_mut(selected).as_mut()
        {
            stack.count -= 1;
            if stack.count == 0 {
                *self.stack_in_mut(selected) = None;
            }
        }
        // An axolotl's fish bucket gives a water bucket instead.
        if fed
            && give.is_none()
            && let Some(stack) = &held
        {
            self.give_use_remainder(stack);
        }
        if let Some(g) = give {
            let mut stack = ItemStack::new(g, 1);
            if let Some(effects) = give_stew {
                stack.data_mut().stew_effects = effects;
            }
            // MushroomCow.mobInteract gives a creative player every stew.
            let limit_creative = g == "minecraft:milk_bucket" || g == "minecraft:water_bucket";
            self.filled_result_in(selected, stack, limit_creative);
            // The milk bucket is given: a cow, mooshroom or goat was milked.
            if g == "minecraft:milk_bucket"
                && let (Some(player), Some(name)) =
                    (self.lan_acting_uuid, self.lan_acting_name.clone())
            {
                self.native_player_milk_entity(player, &name, mob.0 as i32, &mob.1);
            }
        }
        // After the drops above, whose own swing it replaces (`SwingState.startIfAble`).
        self.swing_arm();
        if let Some(stack) = armor_drop {
            // Mob.shearItem: PLAYER_SHEARED_EQUIPMENT with the armor and the wolf.
            let target = self.mob_entity(&self.mobs[index]);
            self.trigger_item_entity("minecraft:player_sheared_equipment", &stack, &target);
            // It leaves at the wolf's average passenger attachment, unturned.
            let offset = horizon_client::mobs::riders::average_attachment(&self.mobs[index]);
            self.spawn_item_own(stack, std::array::from_fn(|k| feet[k] + offset[k]), 10);
        }
        if let Some(equip) = equip_event {
            let id = self.mobs[index].id;
            let pos = self.mobs[index].position;
            self.mob_equip_event(id, [pos.x, pos.y, pos.z], equip);
        }
        let mut drops: Vec<ItemStack> = drops
            .into_iter()
            .map(|(item, count)| ItemStack::new(&item, count))
            .collect();
        if !drops.is_empty() {
            let player = Some(self.native_acting_id());
            self.native_use_drops(
                &drops_table,
                feet,
                None,
                Some((mob.0, &mob.1)),
                player,
                held.as_ref(),
                &mut drops,
            );
        }
        for stack in drops {
            for _ in 0..stack.count {
                // `spawnAtLocation(stack, 1.0)`: an ItemEntity a block above
                // the feet that starts with the constructor's own motion, and
                // `setDefaultPickUpDelay`. Sheep.shear adds its spread on top;
                // MushroomCow.shear builds the entity by hand instead, so its
                // mushrooms keep the constructor's motion and no pickup delay.
                let mut spread = [0.0; 3];
                if wool {
                    spread[0] = (self.world.random.next_float() - self.world.random.next_float())
                        as f64
                        * 0.1;
                    spread[1] = self.world.random.next_float() as f64 * 0.05;
                    spread[2] = (self.world.random.next_float() - self.world.random.next_float())
                        as f64
                        * 0.1;
                }
                if let Some((id, _)) = self.spawn_item_own(
                    ItemStack {
                        count: 1,
                        ..stack.clone()
                    },
                    [feet[0], feet[1] + 1.0, feet[2]],
                    if wool { 10 } else { 0 },
                ) && let Some(e) = self.dropped_item_mut(id)
                {
                    e.velocity = e
                        .velocity
                        .add_vector(Vec3::new(spread[0], spread[1], spread[2]));
                }
            }
        }
        // PlayerInteractTrigger: the item used on the mob, once the interaction took.
        if let (Some(stack), Some(target)) = (&used, &target) {
            self.trigger_item_entity("minecraft:player_interacted_with_entity", stack, target);
        }
        Ok(true)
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
        let target = self.mob_loot_entity(&self.mobs[index]);
        let interacting = self.killer_loot_entity(None);
        let mut stacks = self.sequence_loot_entity_interact(
            table,
            tool.as_ref(),
            Some(&target),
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
    /// Throwables and spawn eggs (SnowballItem/EggItem/EnderpearlItem/SpawnEggItem.use).
    pub(super) fn throw_item(&mut self, stack: &ItemStack) -> Result<bool> {
        let item = &*stack.item;
        let kind = match item {
            "minecraft:snowball" => ProjectileKind::Snowball,
            "minecraft:ice_ball" => ProjectileKind::IceBall,
            "minecraft:egg" | "minecraft:blue_egg" | "minecraft:brown_egg" => ProjectileKind::Egg,
            "minecraft:ender_pearl" => ProjectileKind::EnderPearl,
            "minecraft:wind_charge" => {
                let thrown = self.throw_wind_charge(stack)?;
                if thrown {
                    self.apply_use_cooldown(stack);
                }
                return Ok(thrown);
            }
            _ if horizon_client::block_entity_item::is_spawn_egg(
                stack,
                world_items!(self).get(&stack.item),
            ) =>
            {
                return self.use_spawn_egg(stack);
            }
            _ => match horizon_client::projectiles::thrown_by_item(item) {
                Some(t) => ProjectileKind::Thrown(t),
                None => return Ok(false),
            },
        };
        let Some(eye) = self.eye_position() else {
            return Ok(false);
        };
        let Some(p) = self.player.as_ref() else {
            return Ok(false);
        };
        // SnowballItem / EggItem / EnderpearlItem.playSound: the player's
        // feet (getX/getY/getZ), not the eye the projectile starts from.
        let feet = [p.position.x, p.position.y, p.position.z];
        // Projectile.shootFromRotation adds getKnownMovement: what the thrower last moved.
        let on_ground = p.ground.on_ground;
        let velocity = self.known_player_movement();
        // ThrowableItemProjectile(type, owner, level, stack): getEyeY() - 0.1F.
        let start = Vec3::new(eye[0], eye[1] - f64::from(0.1_f32), eye[2]);
        let mut proj = Projectile::new(kind.clone(), start, Some(Who::Player));
        proj.set_thrown_stack(stack);
        proj.shoot_from_rotation(self.pitch, self.yaw, 0.0, 1.5, 1.0, velocity, on_ground);
        self.spawn_projectile(proj, stack);
        // SnowballItem.use / EggItem.use / EnderpearlItem.use: awardStat(ITEM_USED).
        self.award_stat("used", item, 1);
        // ItemStack.use's applyAfterUseComponentSideEffects: the pearl's
        // second is the `use_cooldown` component, as for any thrown item.
        self.apply_use_cooldown(stack);
        let sound = match kind {
            ProjectileKind::Snowball | ProjectileKind::Thrown(_) => {
                "minecraft:entity.snowball.throw"
            }
            ProjectileKind::IceBall => "minecraft:entity.ice_ball.throw",
            ProjectileKind::Egg => "minecraft:entity.egg.throw",
            _ => "minecraft:entity.ender_pearl.throw",
        };
        let pitch = 0.4 / (self.world.random.next_float() * 0.4 + 0.8);
        self.audio.play(sound, Some(feet), 0.5, pitch);
        self.swing_arm();
        if !self.creative
            && let Some(s) = self.held_mut().as_mut()
        {
            s.count -= 1;
            if s.count == 0 {
                *self.held_mut() = None;
            }
        }
        if kind == ProjectileKind::Egg
            && let (Some(player), Some(name)) = (self.lan_acting_uuid, self.lan_acting_name.clone())
        {
            self.native_player_egg_throw(player, &name);
        }
        Ok(true)
    }
    /// `Mob.checkAndHandleImportantInteractions` with a spawn egg of mob
    /// `index`'s own kind (`SpawnEggItem.spawnOffspringFromSpawnEgg`): a baby
    /// at the mob's feet, with the variant, colour, tameness and owner that
    /// `getBreedOffspring` gives it, and one egg used. False (PASS) when the
    /// mob has no baby form.
    fn spawn_egg_offspring(&mut self, index: usize) -> bool {
        let Some(stack) = self.held().cloned() else {
            return false;
        };
        let parent = &self.mobs[index];
        if !parent.alive()
            || self.spawn_egg_type(&stack).as_deref() != Some(parent.kind.id.as_str())
            || (self.ui.difficulty == 0 && !parent.kind.allowed_in_peaceful())
            || !horizon_client::mobs::species::can_be_a_baby(parent.species())
            // WanderingTrader.getBreedOffspring returns null: no offspring, the
            // click carries on to trading.
            || parent.species() == Species::WanderingTrader
        {
            return false;
        }
        let (kind, at) = (
            parent.kind.id.clone(),
            [parent.position.x, parent.position.y, parent.position.z],
        );
        let (species, variant, color, villager_type) = (
            parent.species(),
            parent.extra.variant,
            parent.extra.color,
            parent.extra.villager_type.clone(),
        );
        let (tame, owner) = (parent.extra.tame, parent.extra.owner);
        // `MushroomCow.getBreedOffspring(level, this)`: the egg's mate is the
        // parent itself, so the colour always rolls `nextInt(1024) == 0` to
        // flip, and every other roll spends the coin flip that can only pick
        // that same colour again. Both come from the parent's own random.
        let variant = if species == Species::Mooshroom {
            let random = &mut self.mobs[index].random;
            if random.next_int_bound(1024).unwrap_or(1) == 0 {
                if variant == 1 { 0 } else { 1 }
            } else {
                let _ = random.next_boolean();
                variant
            }
        } else {
            variant
        };
        let target = self.mob_entity(&self.mobs[index]);
        let parent_id = self.mobs[index].id;
        let special = self.local_difficulty(at).special();
        // SpawnEggItem.spawnOffspringFromSpawnEgg: `type.create(level, SPAWN_ITEM_USE)`
        // creates the baby without finalizeSpawn, and `snapTo(pos, 0, 0)` faces
        // it south without a level-random draw.
        let Some(child) = self.create_mob_reason(&kind, at, false, SpawnSite::Raw, Some(0.0))
        else {
            return false;
        };
        let Some(id) = self.insert_spawned_mob(child) else {
            return false;
        };
        if let Some(child) = self.mobs.iter_mut().find(|m| m.id == id) {
            horizon_client::mobs::finalize::spawn_egg_offspring(
                child,
                species,
                variant,
                color,
                villager_type,
            );
        }
        // `getBreedOffspring(level, this)`: the parent is its own partner, so
        // the coat coin is its own first draw (the coat is the same either
        // way, but vanilla takes the draw).
        if horizon_client::mobs::draws_parent_variant(species)
            && let Some(parent) = self.mobs.iter_mut().find(|m| m.id == parent_id)
        {
            let _ = parent.random.next_boolean();
        }
        // `Wolf`/`Cat.getBreedOffspring`: a tame parent's baby is tame and
        // belongs to the same player, before the collar colour mixes.
        if tame
            && matches!(species, Species::Wolf | Species::Cat)
            && let Some(child) = self.mobs.iter_mut().find(|m| m.id == id)
        {
            child.extra.owner = owner;
            if species == Species::Wolf {
                horizon_client::mobs::tame::set_tame(child, true);
            } else {
                child.extra.tame = true;
            }
        }
        // `DyeColor.getMixedColor(level, c, c)` for a lamb's wool or a tame
        // wolf's or cat's collar: a colour mixed with itself, but the level's
        // random still answers the recipe miss.
        if species == Species::Sheep || (tame && matches!(species, Species::Wolf | Species::Cat)) {
            let mixed = dye_mix(
                &self.loop_context,
                world_recipes!(self),
                &mut self.world.random,
                color,
                color,
            );
            if let Some(child) = self.mobs.iter_mut().find(|m| m.id == id) {
                child.extra.color = mixed;
            }
        }
        // `Wolf.getBreedOffspring`'s last draw, a voice for any pup.
        if species == Species::Wolf {
            let voice = self.bred_wolf_voice(parent_id);
            if let Some(child) = self.mobs.iter_mut().find(|m| m.id == id) {
                child.extra.sound_variant = voice;
            }
        }
        // SpawnEggItem.spawnOffspringFromSpawnEgg: applyComponentsFromItemStack
        // (the egg's name, custom data and variants), no entity data.
        if let Some(child) = self.mobs.iter_mut().find(|m| m.id == id) {
            horizon_client::entity_nbt::apply_item_components(child, &stack);
        }
        self.apply_spawn_egg_entity_data(id, &stack, false);
        // `Zombie.onOffspringSpawnedFromEgg` rolls from the parent's random,
        // copied after the breed draws above so the write-back keeps them.
        let mut parent_random = self.mobs[index].random.clone();
        if let Some(child) = self.mobs.iter_mut().find(|m| m.id == id) {
            horizon_client::mobs::finalize::zombie_egg_pick_up_loot(
                child,
                special,
                &mut parent_random,
            );
        }
        if let Some(parent) = self.mobs.iter_mut().find(|m| m.id == parent_id) {
            parent.random = parent_random;
        }
        if species == Species::Piglin {
            self.native_mobs_joined(self.mobs.len() - 1, false);
        }
        // `Mob.checkAndHandleImportantInteractions` then calls
        // `onOffspringSpawnedFromEgg`: `Fox`'s makes the baby trust the player
        // who used the egg (a fox egg used on a block trusts nobody).
        if species == Species::Fox {
            let spawner = self.acting_player_uuid();
            if let Some(child) = self.mobs.iter_mut().find(|m| m.id == id) {
                horizon_client::mobs::fox::add_trusted_entity(child, spawner);
            }
        }
        self.trigger_item_entity("minecraft:player_interacted_with_entity", &stack, &target);
        self.consume_held();
        // `Mob.interact`: the egg's `SUCCESS_SERVER` consumes the click, so the
        // interaction posts `ENTITY_INTERACT` with the player, at the mob.
        let ctx = self.who_context(Some(Who::Player), None);
        self.post_game_event("minecraft:entity_interact", at, ctx);
        true
    }
    /// `SpawnEggItem.use`: the SOURCE_ONLY ray must hit a liquid block.
    pub(super) fn spawn_egg_fluid_hit(&self) -> Option<super::Hit> {
        let hit = self.bucket_hit()?;
        matches!(
            &*self.block_name(hit.pos),
            "minecraft:water" | "minecraft:lava"
        )
        .then_some(hit)
    }
    /// `SpawnEggItem.useOn` / `use`: the egg has a type and may spawn here.
    pub(super) fn spawn_egg_allowed(&self, stack: &ItemStack) -> bool {
        let Some(kind) = self.spawn_egg_type(stack) else {
            return false;
        };
        self.ui.difficulty != 0 || self.entity_allowed_in_peaceful(&kind)
    }
    /// `SpawnEggItem.useOn` for a block, or `use` for a fluid source.
    fn use_spawn_egg(&mut self, stack: &ItemStack) -> Result<bool> {
        let fluid = matches!(self.guest_use, Some(super::GuestUse::Item(_)));
        let Some(hit) = (if fluid {
            self.spawn_egg_fluid_hit()
        } else {
            self.pick()
        }) else {
            return Ok(false);
        };
        // ItemStack.useOn in adventure mode: an egg used on a block without a
        // matching `can_place_on` passes to `use`, whose fluid ray finds none.
        if !fluid && !self.may_use_on(hit.pos) {
            return Ok(false);
        }
        // SpawnEggItem.getType: resolve the effective `entity_data` once; an egg
        // without the component or disallowed in Peaceful fails.
        let info = world_items!(self).get(&stack.item);
        let Some(kind) = horizon_client::block_entity_item::spawn_egg_type_with(stack, info)
            .filter(|k| self.ui.difficulty != 0 || self.entity_allowed_in_peaceful(k))
        else {
            self.use_failed = true;
            return Ok(true);
        };
        // `SpawnEggItem.use` (a fluid source) asks `Player.mayUseItemAt` after
        // `canSpawn`, and answers FAIL instead.
        if fluid
            && !self.may_build()
            && !self.can_place_on_in_adventure([
                hit.pos[0] - hit.face[0],
                hit.pos[1] - hit.face[1],
                hit.pos[2] - hit.face[2],
            ])
        {
            self.use_failed = true;
            return Ok(true);
        }
        // SpawnEggItem.useOn on a spawner sets its mob (and an op's egg data).
        let data = horizon_client::block_entity_item::spawn_egg_on_spawner_with(
            stack,
            info,
            self.acting_player_is_op(),
        )
        .and_then(|(_, data)| data);
        if let Some(done) = self.use_spawn_egg_on_spawner(hit.pos, &kind, data.as_ref()) {
            if done {
                self.swing_arm();
                self.award_stat("used", &stack.item, 1);
                self.consume_held();
            }
            return Ok(true);
        }
        // useOn: a clicked block without a collision shape (vines, grass)
        // takes the mob itself, any other the one on the clicked face.
        let empty = fluid || self.collision_empty(hit.pos);
        let p = if empty {
            hit.pos
        } else {
            [
                hit.pos[0] + hit.face[0],
                hit.pos[1] + hit.face[1],
                hit.pos[2] + hit.face[2],
            ]
        };
        // `EntityType.create(.., tryMoveDown, movedUp)`: a block use moves the
        // mob down onto the surface; a fluid use does not.
        let moved_up = !empty && hit.face == [0, 1, 0];
        let y_off = if fluid {
            0.0
        } else if kind == "minecraft:ender_dragon" {
            // `getYOffset` uses the created entity's box, and the dragon's 16 by
            // 8 one has no `mob_types` entry (`spawn_mob_at` says the same).
            self.drop_offset_from(16.0, 8.0, (p[0], p[1], p[2]), moved_up)
        } else {
            self.res.mob_types().get(&kind).map_or(0.0, |t| {
                self.drop_offset_from(t.width, t.height, (p[0], p[1], p[2]), moved_up)
            })
        };
        let at = [
            f64::from(p[0]) + 0.5,
            f64::from(p[1]) + y_off,
            f64::from(p[2]) + 0.5,
        ];
        let Some(id) =
            self.spawn_mob_spawned(&kind, at, SpawnSite::Finalizing(SpawnReason::SpawnItemUse))
        else {
            return Ok(false);
        };
        // SpawnEggItem.spawnMob: `EntityType.create` finalizes the mob, then
        // `PostSpawnProcessor` puts the egg's components on it.
        if let Some(m) = self.mobs.iter_mut().find(|m| m.id == id) {
            horizon_client::entity_nbt::apply_item_components(m, stack);
        }
        self.apply_spawn_egg_entity_data(id, stack, true);
        // `EntityType.spawn`: the mob is in the level, so it calls out
        // (`Mob.playAmbientSound`), before the egg is used up and the place
        // is announced.
        self.mob_ambient(id)?;
        self.consume_held();
        self.post_block_game_event("minecraft:entity_place", p, Some(Who::Player), None);
        self.award_stat("used", &stack.item, 1);
        self.swing_arm();
        Ok(true)
    }
    /// `MobBucketItem.spawn`: the bucket's components, then
    /// `EntityType.createDefaultStackConfig`.
    pub(in crate::game) fn apply_bucket_stack_config(&mut self, id: u32, stack: &ItemStack) {
        if let Some(m) = self.mobs.iter_mut().find(|m| m.id == id) {
            horizon_client::entity_nbt::apply_item_components(m, stack);
        }
        self.apply_spawn_egg_entity_data(id, stack, true);
    }
    /// `EntityType.createDefaultStackConfig` on the mob an egg or a bucket
    /// spawned: the item's custom name (the whole text, style included) and
    /// custom data (`Entity.applyImplicitComponent`, saved as `CustomName` and
    /// `data`), then, with `entity_data`, `EntityType.updateCustomEntityTag`:
    /// its `minecraft:entity_data`, once the guards let it through, merged
    /// over the mob's own compound as `TypedEntityData.loadInto` does and
    /// loaded back into the same mob (`/data merge entity`'s loader). An egg's
    /// baby (`spawnOffspringFromSpawnEgg`) takes the components only.
    pub(in crate::game) fn apply_spawn_egg_entity_data(
        &mut self,
        id: u32,
        stack: &ItemStack,
        entity_data: bool,
    ) {
        use horizon_core::nbt::Tag;
        let Some(i) = self.mobs.iter().position(|m| m.id == id) else {
            return;
        };
        let kind = self.mobs[i].kind.id.clone();
        let op = self.acting_player_is_op();
        let name = stack.data().and_then(|d| d.custom_name.clone());
        let custom = stack
            .data()
            .and_then(|d| d.other("minecraft:custom_data"))
            .cloned();
        let info = world_items!(self).get(&stack.item);
        let data =
            horizon_client::block_entity_item::spawn_egg_entity_data_with(stack, info, &kind, op)
                .filter(|_| entity_data)
                .cloned();
        if name.is_none() && custom.is_none() && data.is_none() {
            return;
        }
        let mut own = self.mob_tree_nbt(i);
        if let Tag::Compound(map) = &mut own {
            if let Some(name) = name {
                map.insert("CustomName".into(), name);
            }
            if let Some(custom) = custom {
                map.insert("data".into(), custom);
            }
        }
        let tag = match &data {
            Some(data) => horizon_client::data_cmd::merged(&own, data),
            None => own,
        };
        // Nothing to report: the mob's own compound always loads back.
        let _ = self.apply_entity_nbt(super::commands::Target::Mob(id), tag);
    }
    /// A beam target's centre (half its height), interpolated.
    fn beam_target(&self, who: Option<Who>, alpha: f64) -> Option<glam::DVec3> {
        match who? {
            Who::Player => {
                let p = self.player.as_ref()?;
                let (a, b) = (self.previous_position, p.position);
                Some(glam::DVec3::new(
                    a.x + (b.x - a.x) * alpha,
                    a.y + (b.y - a.y) * alpha + f64::from(p.dimensions.height) * 0.5,
                    a.z + (b.z - a.z) * alpha,
                ))
            }
            Who::Mob(id) => {
                let m = self.mobs.iter().find(|m| m.id == id)?;
                let mut target = m.presentation_pose().feet(alpha as f32);
                target.y += f64::from(m.height()) * 0.5;
                Some(target)
            }
        }
    }
    /// `Guardian.aiStep` on a client: two bubbles a tick trailing a guardian
    /// that swims along, and bubbles up the beam to its target. The server
    /// never draws them, so the mob's own random stays untouched.
    pub(super) fn guardian_bubbles(&mut self) {
        use horizon_client::mobs::guardian;
        let mut swimming = Vec::new();
        let mut beams = Vec::new();
        for m in &self.mobs {
            if !m.alive() || !matches!(m.species(), Species::Guardian | Species::ElderGuardian) {
                continue;
            }
            let at = [m.position.x, m.position.y, m.position.z];
            if m.extra.flag2 && m.fluids.in_water {
                let (width, height, _) = m.dims();
                swimming.push((at, width, height, m.view_vector()));
            }
            if let Some((_, scale)) = guardian::beam(m, 0.0)
                && let Some(t) = self.beam_target(m.ai.target, 1.0)
            {
                beams.push(([at[0], m.eye_y(), at[2]], [t.x, t.y, t.z], f64::from(scale)));
            }
        }
        let bubble = ParticleOptions::simple(ParticleType::Bubble);
        for (at, width, height, view) in swimming {
            for _ in 0..2 {
                let (x, y, z) = {
                    let r = self.particles.random();
                    (r.next_double(), r.next_double(), r.next_double())
                };
                let p = [
                    at[0] + width * (2.0 * x - 1.0) * 0.5 - view[0] * 1.5,
                    at[1] + height * y - view[1] * 1.5,
                    at[2] + width * (2.0 * z - 1.0) * 0.5 - view[2] * 1.5,
                ];
                self.particles.add(&bubble, p, [0.0; 3]);
            }
        }
        for (eye, target, scale) in beams {
            let d = [target[0] - eye[0], target[1] - eye[1], target[2] - eye[2]];
            let length = (d[0] * d[0] + d[1] * d[1] + d[2] * d[2]).sqrt();
            if length <= 0.0 {
                continue;
            }
            let mut dist = self.particles.random().next_double();
            while dist < length {
                let r = self.particles.random();
                dist += 1.8 - scale + r.next_double() * (1.7 - scale);
                let f = dist / length;
                let p = [eye[0] + d[0] * f, eye[1] + d[1] * f, eye[2] + d[2] * f];
                self.particles.add(&bubble, p, [0.0; 3]);
            }
        }
    }
    /// Mob models and projectiles for the entity pass.
    /// The renderer's models for the GPU path (`mobs::skin`) this frame, if it
    /// poses entities: a new frame of draws, the store restarted when the
    /// renderer's no longer matches. Once per frame, before any entity draws.
    pub(super) fn begin_skinning(&self) {
        self.prune_stand_draws();
        let renderer = self.renderer.as_ref().filter(|r| r.skins_entities());
        match renderer.and_then(|r| r.skinned_models()) {
            Some(stored) => {
                let mut models = self.skin_models.borrow_mut();
                // Reuse helps CPU-bound crowds, but regressed TAA frame tails in
                // windowed measurements. Keep the original arithmetic with TAA on.
                models.set_rotation_cache_enabled(!self.settings.horizon.taa);
                models.begin(&mut self.skin_frame.borrow_mut(), stored);
                models.tagged = renderer.is_some_and(|r| r.skins_tagged());
                models.creeper_poses = false;
            }
            None => self.skin_frame.borrow_mut().clear_draws(),
        }
    }

    /// Whether this frame's models can be posed on the GPU (`begin_skinning`).
    pub(super) fn skinning(&self) -> bool {
        self.renderer
            .as_ref()
            .is_some_and(|r| r.skins_entities() && r.skinned_models().is_some())
    }

    /// Culls one entity's vertices from `entity_start`, counting what it drew
    /// on the GPU path by the corners of `skinned`'s bounds; a culled entity's
    /// posed draws since `skinned`'s mark are taken back.
    pub(super) fn cull_skinned(
        &self,
        out: &mut Vec<Vertex>,
        entity_start: usize,
        skinned: Skinned,
    ) {
        if !self.needs_skinned_bounds() {
            if skinned.is_some() && out.len() > entity_start {
                self.clamp_entity_spans(out.len());
            }
            return;
        }
        let corners = skinned.and_then(|(_, bounds)| bounds);
        if out.len() == entity_start {
            if let Some((lo, hi)) = corners
                && self.cull_entity_camera_bounds(lo, hi)
                && let Some((mark, _)) = skinned
            {
                if self.occlusion.shadow_casters.0 {
                    let mut frame = self.skin_frame.borrow_mut();
                    let end = frame.vertices as usize;
                    horizon_client::gfx::pack_draw::EntitySpan::hide(
                        &mut frame.spans,
                        mark.2 as usize,
                        end,
                    );
                } else {
                    self.skin_frame.borrow_mut().truncate(mark);
                }
            }
            return;
        }
        if let Some((lo, hi)) = corners {
            out.extend([lo, hi].map(|pos| Vertex {
                pos: pos.to_array(),
                ..bytemuck::Zeroable::zeroed()
            }));
        }
        let len = out.len();
        let hidden = self.cull_entity_vertices(out, entity_start);
        if out.len() < len {
            if let Some((mark, _)) = skinned {
                self.skin_frame.borrow_mut().truncate(mark);
            }
        } else if corners.is_some() {
            if let Some((mark, _)) = skinned {
                // Previous GPU-only entities can leave zero-length CPU spans at
                // this same offset. Use this query's result, not their metadata.
                if hidden {
                    let mut skin = self.skin_frame.borrow_mut();
                    let end = skin.vertices as usize;
                    EntitySpan::hide(&mut skin.spans, mark.2 as usize, end);
                }
            }
            out.truncate(len - 2);
            // The temporary bounds are not real geometry. Keep the culling end marker
            // at the true CPU end before the next entity appends a span there.
            self.clamp_entity_spans(out.len());
        }
    }

    fn clamp_entity_spans(&self, end: usize) {
        for span in self.entity_spans.borrow_mut().iter_mut().rev() {
            if span.start as usize <= end {
                break;
            }
            span.start = end as u32;
        }
    }

    pub(in crate::game) fn mob_geometry(
        &self,
        camera: glam::DVec3,
        alpha: f64,
    ) -> impl FnMut(&Mob, &mut Vec<Vertex>) + '_ {
        // The coarse mob bounds pay off only in dense async scenes; otherwise,
        // keep the existing exact mesh-culling path.
        let precheck = self.entity_culling_mode() == EntityCullingMode::Asynchronous
            && self
                .occlusion
                .asynchronous()
                .is_some_and(|culler| culler.camera_is_stationary())
            && self.settings.horizon.entity_culling_precheck != 0
            && self.mobs.len() >= self.settings.horizon.entity_culling_precheck as usize
            && !self.occlusion.shadow_casters.0
            && mod_api::__private::mods().is_empty();
        self.mob_geometry_inner(camera, alpha, precheck)
    }

    fn mob_geometry_inner(
        &self,
        camera: glam::DVec3,
        alpha: f64,
        precheck: bool,
    ) -> impl FnMut(&Mob, &mut Vec<Vertex>) + '_ {
        let atlas = &self.gui.atlas;
        let lookup = move |name: &str| atlas.sprites.get(name).map(|r| [r.u0, r.v0, r.u1, r.v1]);
        let scale = self.view_scale();
        // Who watches (`Entity.isInvisibleTo`): the local player's team.
        let viewer = self.player_team();
        self.rendered_mobs.set(0);
        self.distant_mobs
            .borrow_mut()
            .begin(self.skin_models.borrow().generation());
        let (skinning, hooks) = (self.skinning(), self.mob_render_listened());
        let needs_bounds = self.needs_skinned_bounds();
        let separate_skins = skinning
            && self.pack_ids.is_none()
            && self.native_shaders.picked.is_empty()
            && self.renderer.as_ref().is_some_and(|r| r.skins_cutouts());
        let mob_data = self.res.mob_data();
        // Mobs the cave-culling graph proves out of sight are left out before their model is
        // built, as those out of the view frustum are: they get no render hooks either.
        let section_precheck = !self.occlusion.shadow_casters.0
            && self.entity_culling_mode() != EntityCullingMode::Off;
        let mob_packs = horizon_client::mobs::render::packs(mob_data);
        // Retained poses translate each part independently. Leave them,
        // mod hooks and packs on the ordinary matrix walk.
        self.skin_models.borrow_mut().creeper_poses = skinning
            && self.settings.horizon.simple_distant_mobs == 0
            && self.pack_ids.is_none()
            && self.native_shaders.picked.is_empty()
            && !atlas.core_models().entity
            && !mob_packs.has_cem()
            && mod_api::__private::mods().is_empty();
        // What custom entity model animations read of the frame (only when CEM packs are loaded).
        if mob_packs.has_cem() {
            horizon_client::mobs::cem_anim::set_frame(horizon_client::mobs::cem_anim::Frame {
                time: self.world.game_time as f64 + alpha,
                day_time: self.world.day_time as f64 + alpha,
                dimension: match self.dim {
                    Dim::Overworld | Dim::Extra(_) => 0.0,
                    Dim::Nether => -1.0,
                    Dim::End => 1.0,
                },
                player: self.player.as_ref().map_or(camera.to_array(), |p| {
                    [p.position.x, p.position.y, p.position.z]
                }),
                player_rot: [self.pitch, self.yaw],
                paused: self.pause,
                first_person: self.camera_type.is_first_person(),
                third_person_reversed: self.camera_type
                    == horizon_client::camera::CameraType::ThirdPersonFront,
                ..Default::default()
            });
        }
        let view = mob_bodies::View {
            camera,
            alpha,
            scale,
            viewer,
            precheck,
            section_precheck,
        };
        // An ordinary scene's bodies are posed ahead on the frame pool.
        let mut ahead = (skinning && !mob_packs.has_cem() && mod_api::__private::mods().is_empty())
            .then(|| {
                horizon_client::spans::time("eg_mob_pose", || {
                    self.pose_mob_bodies(&view, &mob_packs, needs_bounds)
                })
            })
            .flatten();
        move |mob, out| {
            let (visit, posed) = match ahead.as_mut().and_then(|ahead| ahead.take(mob.id)) {
                Some(taken) => taken,
                None => (self.mob_visit(mob, &view), None),
            };
            let Some(visit) = visit else {
                return;
            };
            let mob_bodies::Visit {
                is_player,
                beam,
                outline,
                invisible,
                seen_invisible,
                pass,
                culling,
                distant,
            } = visit;
            let layers_only = pass.layers_only;
            let illusioner_mirrors = pass.illusioner_mirrors;
            let (entity_start, posed_start) = (out.len(), self.posed_vertices());
            self.mark_motion(entity_start, (1 << 32) | u64::from(mob.id));
            self.mark_entity(entity_start, &mob.kind.id);
            if !culling.rays_only() {
                self.rendered_mobs.set(self.rendered_mobs.get() + 1);
            }
            let packed =
                posed.map_or_else(|| self.mob_packed_light(mob, alpha), |(_, light)| light);
            // The mods' pre hooks (a player's `render_player_pre`, then `render_living_pre`),
            // before any of the vanilla model's parts (a sulfur cube's swallowed block) are
            // drawn. A cancel skips the rest of the entity's drawing and its post hooks; the
            // frame's later passes (flames, name tag, shadow, leash) leave it out too.
            let who = is_player
                .then(|| self.remote_player_name(mob.id))
                .flatten()
                .map(|name| PlayerRender { name, local: false });
            let pre = self.mod_render_pre(
                mob,
                who,
                hooks,
                alpha as f32,
                camera,
                packed,
                Default::default(),
                out,
            );
            let Some(hidden) = pre else {
                // What the mods drew in its place is culled as the entity's own would be.
                if culling.rays_only() {
                    self.ray_only(out, entity_start);
                } else {
                    self.culled_for_rays(|| self.cull_entity_vertices(out, entity_start));
                }
                self.lit_posed_entity(entity_start..out.len(), posed_start);
                return;
            };
            // What it wears and holds as a mod's `render_worn_equipment` lets it be drawn, until
            // the next entity: its armour and body layers, wings, held and head items read it.
            let _equipment = self.mod_render_equipment(mob, false, alpha as f32);
            let _appearance = self.mod_render_appearance(mob, false, alpha as f32);
            // The colour of its own model as a mod's `render_living_tint` gave it.
            let _tint = self.mod_render_tint(mob, false, alpha as f32);
            let _model_posed = self.mod_model_posed_scope(false);
            let layer_plan = self.entity_layer_plan(mob);
            let _stock_layers = (!layer_plan.hidden.is_empty()).then(|| {
                horizon_client::mobs::stock_layer_mask::StockLayerScope::enter(layer_plan.hidden)
            });
            // A mod's renderer for the type (`register_entity_renderers`) draws in place of its
            // model and vanilla layers; the mods' layers and post hooks still follow.
            let modded = self.mod_living_renderer_geometry(mob, alpha as f32, camera, packed, out);
            let drew_sulfur_block = mob.species() == Species::SulfurCube
                && !modded
                && self.sulfur_cube_body_geometry(
                    mob,
                    alpha as f32,
                    horizon_client::mobs::render::base_transform(mob, alpha as f32, camera),
                    packed,
                    out,
                );
            // The sulfur cube's CustomHeadLayer (the skull it swallowed, or a head item) sits
            // inside its translucent shell, which writes depth: drawn before the body, as the
            // opaque core is.
            let worn_first = mob.species() == Species::SulfurCube
                && !modded
                && horizon_client::mobs::render::layers_shown(mob);
            if worn_first {
                self.mob_block_geometry(mob, camera, alpha, packed, !distant, None, out);
            }
            // Other players and mannequins on a server: AvatarRenderer's HumanoidArmorLayer.
            let armor = if horizon_client::mobs::render::avatar(mob) && !distant {
                self.worn_armor_layers(mob)
            } else {
                Vec::new()
            };
            // `HumanoidArmorLayer` for the mob's own equipment: each worn
            // stack's `equippable` asset in the equipment table.
            let mut worn = self.mob_armor_layers(mob);
            if distant {
                worn.armor = Default::default();
            }
            let body = out.len();
            // The GPU path: an ordinary mob (or unarmored player when improved transparency is
            // off and `SkinModels::tagged` permits `OIT_ENTITY`), no layers the CPU path changes
            // after drawing them (the HDR tiers below, the sulfur cube's shell). A glowing mob's
            // silhouette is posed too (`SkinFrame::outline_since`), unless it is invisible:
            // then only the outline draws.
            let silhouette_on_gpu = outline.is_none() || !invisible;
            let posable = skinning
                && !modded
                && !layers_only
                && !seen_invisible
                && !illusioner_mirrors
                && silhouette_on_gpu
                && armor.is_empty()
                && !matches!(
                    mob.species(),
                    Species::Blaze | Species::MagmaCube | Species::GlowSquid | Species::SulfurCube
                );
            let (mut skinned, mut parts, added) = (None, None, layer_plan.layers);
            let want_parts = hooks.any_post_for(is_player) || added.is_some();
            let mut hands = horizon_client::mobs::render::HeldTransforms::default();
            // A far mob's hands are left empty.
            let mut held_drawn = distant && horizon_client::mobs::held::only_hands(mob);
            // Between the frames a far mob is posed in, its last pose again.
            let dynamic = mob
                .skin
                .as_deref()
                .and_then(|s| self.dynamic_textures.player_skin(s));
            let dynamic_skin = dynamic.map(|(handle, _)| handle);
            // Sort faces on the GPU only for a nearest-filtered cutout.
            let posable = posable
                && dynamic.is_none_or(|(_, cutout)| cutout && outline.is_none() && separate_skins);
            let mut reuses = distant && posable && !want_parts && !mob_packs.has_cem();
            if distant && horizon_client::mobs::render::avatar(mob) {
                use distant_mobs::{Avatar, Texture};
                let texture = dynamic_skin.map(Texture::Standalone).or_else(|| {
                    let name = mob.skin.as_deref().unwrap_or(&mob.kind.texture);
                    if mob_packs.has_sprite_variants(name) {
                        return None;
                    }
                    lookup(name).map(|uv| Texture::Atlas(uv.map(f32::to_bits)))
                });
                reuses &= mob.death_time == 0
                    && !horizon_client::mobs::render::red_overlay(mob)
                    && texture.is_some()
                    && self.skin_models.borrow().tagged
                    && mob.skin_3d.is_none()
                    && mob.emote.is_none()
                    && !mob.extra.spectator
                    && hidden.is_empty()
                    && !hooks.any_pre()
                    && _stock_layers.is_none()
                    && !mod_api::__private::listened(mod_api::HookId::RenderLivingTint)
                    && !mod_api::__private::listened(mod_api::HookId::LivingModelPosed);
                let mut far = self.distant_mobs.borrow_mut();
                far.appearance(
                    mob.id,
                    texture.map(|texture| Avatar {
                        texture,
                        slim: mob.slim,
                        hidden: mob.extra.hidden_model_parts,
                        light: packed,
                    }),
                );
                if !reuses {
                    far.forget(mob.id);
                }
            } else if distant {
                // The server may reuse a despawned player's entity id.
                self.distant_mobs.borrow_mut().appearance(mob.id, None);
                reuses = reuses && mob_bodies::reuses_pose(mob);
            }
            horizon_client::mobs::render::with_dynamic_skin(dynamic_skin, || {
                if posable {
                    let mut models = self.skin_models.borrow_mut();
                    let mut frame = self.skin_frame.borrow_mut();
                    let mark = frame.mark();
                    let mut distant_mobs = self.distant_mobs.borrow_mut();
                    let base = reuses.then(|| {
                        horizon_client::mobs::render::base_transform(mob, alpha as f32, camera)
                    });
                    if let Some((draws, base)) = distant_mobs.kept(mob.id).zip(base) {
                        frame.has_cutouts |= dynamic_skin.is_some();
                        skinned =
                            Some((mark, draws.push_with_bounds(&mut frame, base, needs_bounds)));
                        return;
                    }
                    let from = out.len();
                    // Keeps a far mob's pose, when the GPU draws all of it.
                    let mut keep = |frame: &horizon_client::gfx::entity_skin::SkinFrame,
                                    out: &Vec<Vertex>,
                                    bounds| match base {
                        Some(base) if out.len() == from => {
                            distant_mobs.keep(mob.id, frame, mark, bounds, base);
                        }
                        _ => distant_mobs.forget(mob.id),
                    };
                    if let Some(body) = ahead
                        .as_mut()
                        .zip(posed)
                        .and_then(|(ahead, (i, _))| ahead.bodies.append(i, &mut frame, out))
                    {
                        hands = body.hands;
                        held_drawn |= body.held;
                        keep(&frame, out, body.bounds);
                        skinned = Some((mark, body.bounds));
                        return;
                    }
                    // A kept pose needs its bounds even if this frame does not.
                    let mut skin = horizon_client::mobs::skin::Skin::new(&mut models, &mut frame)
                        .with_bounds(needs_bounds || base.is_some());
                    horizon_client::mobs::render::render_skinned_with_packs(
                        mob,
                        alpha as f32,
                        camera,
                        &lookup,
                        packed,
                        mob_data,
                        &mob_packs,
                        &worn,
                        hidden,
                        want_parts.then_some(&mut parts),
                        out,
                        &mut skin,
                        Some(&mut hands),
                    );
                    let bounds = skin.bounds;
                    keep(&frame, out, bounds);
                    skinned = Some((mark, bounds));
                } else if !modded {
                    if seen_invisible {
                        horizon_client::mobs::render::render_seen_invisible(
                            mob,
                            alpha as f32,
                            camera,
                            &lookup,
                            packed,
                            self.res.mob_data(),
                            &worn,
                            &armor,
                            hidden,
                            want_parts.then_some(&mut parts),
                            out,
                        );
                    } else if layers_only {
                        // `RenderTypes.outline(texture)`: a glowing body's outline, never its picture.
                        if let Some(rgb) = outline {
                            let mut silhouette = Vec::new();
                            horizon_client::mobs::render::render_outline_body(
                                mob,
                                alpha as f32,
                                camera,
                                &lookup,
                                packed,
                                self.res.mob_data(),
                                hidden,
                                &mut silhouette,
                            );
                            self.mark_outline(&silhouette, rgb);
                        }
                        horizon_client::mobs::render::render_layers_with_hidden(
                            mob,
                            alpha as f32,
                            camera,
                            &lookup,
                            packed,
                            self.res.mob_data(),
                            &worn,
                            &armor,
                            hidden,
                            want_parts.then_some(&mut parts),
                            out,
                        );
                    } else {
                        horizon_client::mobs::render::render_with_hidden(
                            mob,
                            alpha as f32,
                            camera,
                            &lookup,
                            packed,
                            self.res.mob_data(),
                            &worn,
                            &armor,
                            hidden,
                            want_parts.then_some(&mut parts),
                            out,
                        );
                    }
                }
            });
            horizon_client::mobs::render::mark_glow(mob, &mut out[body..]);
            // AvatarRenderer.shouldRenderLayers: a spectator draws no layers.
            let layers = horizon_client::mobs::render::layers_shown(mob);
            if is_player && layers {
                // PlayerRenderer's CapeLayer, WingsLayer, ParrotOnShoulderLayer
                // and SpinAttackEffectLayer. Only the cape hides with the body;
                // the others have no `isInvisible` check.
                let chest = mob.extra.slot_id(horizon_items::equipment::CHEST);
                // `CapeLayer` and `Deadmau5EarsLayer`: `!state.isInvisible`, whoever sees the body;
                // the cape also not when a mod's `render_player_pre` hid it.
                if !invisible && !horizon_client::mobs::render::hides_cape(mob, &hidden) {
                    self.player_cape_geometry(mob, chest, camera, alpha as f32, packed, out);
                }
                if !invisible
                    && !distant
                    && let Some(name) = self.remote_player_name(mob.id)
                {
                    self.player_ears_geometry(mob, name, camera, alpha as f32, packed, out);
                }
                self.player_elytra_geometry(mob, chest, camera, alpha as f32, packed, out);
                if !distant {
                    self.shoulder_parrots_geometry(mob, camera, alpha as f32, packed, out);
                }
                self.spin_attack_geometry(mob, camera, alpha as f32, packed, out);
                if !distant {
                    let seed = mob.id as i32;
                    self.stuck_in_body_geometry(mob, seed, camera, alpha as f32, packed, out);
                }
            } else if layers && !modded {
                // HumanoidMobRenderer's WingsLayer: no `isInvisible` check either. A mod's
                // renderer for the type replaces the vanilla layers, wings included.
                self.humanoid_mob_wings_geometry(mob, camera, alpha as f32, packed, out);
            }
            // Cosmetics (game/cosmetics.rs), posed on the GPU with the mob's own jobs: culled
            // with it.
            if !(layers_only || modded)
                && horizon_hooks::engine::any()
                && (is_player || &*mob.kind.id == "minecraft:mannequin")
            {
                let mark = self.skin_frame.borrow().mark();
                let base = horizon_client::mobs::render::base_transform(mob, alpha as f32, camera);
                let gpu = skinning;
                let bounds =
                    self.player_layers_geometry(mob, base, camera, alpha as f32, packed, gpu, out);
                // GPU cosmetics still need their draw mark for outlines without bounds.
                if bounds.is_some()
                    || (!needs_bounds && gpu && self.skin_frame.borrow().jobs.len() > mark.0)
                {
                    skinned = Some(match skinned {
                        Some((first, before)) => (
                            first,
                            match (before, bounds) {
                                (Some((a, b)), Some((c, d))) => Some((a.min(c), b.max(d))),
                                (one, other) => one.or(other),
                            },
                        ),
                        None => (mark, bounds),
                    });
                }
            }
            // CustomHeadLayer (a pumpkin, skull or head item) included.
            if layers {
                if !modded && !worn_first && !held_drawn {
                    // Held items join the GPU path's draws, their silhouette too.
                    let skin = (skinning && silhouette_on_gpu).then_some((&mut skinned, &hands));
                    self.mob_block_geometry(mob, camera, alpha, packed, !distant, skin, out);
                }
                let stock_context = crate::game::native_entity_layers::StockLayerContext {
                    hidden: layer_plan.hidden,
                    modded_renderer: modded,
                    in_world: true,
                    invisible,
                    hidden_parts: hidden,
                    first_person: None,
                    player_name: who.as_ref().map(|w| w.name),
                    local_player: false,
                    in_gui: false,
                };
                self.mod_layer_geometry(
                    mob,
                    who,
                    parts,
                    added,
                    stock_context,
                    alpha as f32,
                    camera,
                    packed,
                    out,
                );
            }
            self.mod_render_post(mob, who, parts, alpha as f32, camera, packed, out);
            if let Some(rgb) = outline {
                self.mark_outline(&out[entity_start..], rgb);
                if let Some(((first, _, _), _)) = skinned {
                    let color = horizon_client::mobs::render::abgr(rgb);
                    self.skin_frame.borrow_mut().outline_since(first, color);
                }
                // The outline of an invisible mob the loop draws whole (a mod's
                // renderer), without its picture.
                if pass.truncate_after_outline && !drew_sulfur_block {
                    out.truncate(entity_start);
                    return;
                }
            }
            // Glowing outlines and a guardian's beam remain visible independently
            // of whether the body is hidden behind terrain.
            if culling.rays_only() {
                self.ray_only(out, entity_start);
                return;
            }
            if outline.is_none() && culling.checks_vertices() && beam.is_none() {
                // What the GPU draws of the mob counts by its bounds' corners.
                self.culled_for_rays(|| self.cull_skinned(out, entity_start, skinned));
            }
            // The mob with what it holds and wears, once nothing more can drop it. Its beam,
            // next, is no surface of it: Horizon's to draw.
            self.lit_posed_entity(entity_start..out.len(), posed_start);
            // GuardianRenderer: the laser to the locked target.
            if let Some((time, scale)) = beam
                && !modded
                && let Some(target) = self.beam_target(mob.ai.target, alpha)
                && let Some(uv) = lookup("entity/guardian/guardian_beam")
            {
                let mut eye = mob.presentation_pose().feet(alpha as f32);
                eye.y += mob.eye_height();
                let eye = eye - camera;
                self.mark_motion(out.len(), 0);
                self.mark_entity(out.len(), "minecraft:guardian_beam");
                horizon_client::mobs::guardian::beam_geometry(
                    eye.as_vec3(),
                    (target - camera).as_vec3(),
                    time,
                    scale,
                    uv,
                    out,
                );
            }
        }
    }

    pub(in crate::game) fn projectile_drawer(
        &self,
        camera: glam::DVec3,
        alpha: f64,
    ) -> impl FnMut(&Projectile, &mut Vec<Vertex>) + '_ {
        let draw = self.projectile_geometry(camera, alpha);
        move |a, out| {
            let at = [
                a.previous.x + (a.position.x - a.previous.x) * alpha,
                a.previous.y + (a.position.y - a.previous.y) * alpha,
                a.previous.z + (a.position.z - a.previous.z) * alpha,
            ];
            self.mark_object_motion(out.len(), a.id);
            if !self.mod_entity_pre(camera, out, || {
                super::native_thing_draw::Thing::new(
                    a.id,
                    a.entity_type(),
                    alpha as f32,
                    super::entity_culling::at(a.previous),
                    super::entity_culling::at(a.position),
                )
                .turned(Some([a.previous_yaw, a.previous_pitch]), [a.yaw, a.pitch])
                .aged(a.age as f32)
                .lit(self.projectile_light(a, at, alpha).1)
                .outlined(
                    (a.id != 0)
                        .then(|| self.thing_outline(a.id, a.entity_type()))
                        .flatten(),
                )
            }) {
                return;
            }
            self.mark_entity(out.len(), a.entity_type());
            draw(a, at, out);
        }
    }

    pub(super) fn pickup_arrow_geometry(
        &self,
        camera: glam::DVec3,
        alpha: f64,
        out: &mut Vec<Vertex>,
    ) {
        // ItemPickupParticle: a picked-up arrow flying to its collector.
        let taken = self.pickups.live.iter().filter_map(|p| match &p.taken {
            super::pickups::Taken::Arrow(a) => Some((&**a, super::pickups::position(p, alpha))),
            _ => None,
        });
        let draw = self.projectile_geometry(camera, alpha);
        for (arrow, at) in taken {
            draw(arrow, at, out);
        }
    }

    /// The light a projectile is drawn in: the level's at its light probe, and that packed with
    /// its type's own block light.
    fn projectile_light(&self, a: &Projectile, at: [f64; 3], alpha: f64) -> (u8, u32) {
        // EntityRenderer.getPackedLightCoords: the block its light probe
        // (the eye) is in, at the position this frame draws rather than
        // this tick's, and not the one under its feet.
        let light = self.world.light(
            at[0].floor() as i32,
            a.light_probe_y(alpha).floor() as i32,
            at[2].floor() as i32,
        );
        let mut packed = (u32::from(light >> 4) * 16) | ((u32::from(light & 15) * 16) << 8);
        // EntityRenderer.getBlockLightLevel: a shulker bullet and anything
        // on fire are drawn at 15 block light (the fireball renderers'
        // own override); the sky light stays the level's.
        if let Some(block) = a.block_light_override() {
            packed = (packed & 0xFF) | (u32::from(block) * 16) << 8;
        }
        (light, packed)
    }

    fn projectile_geometry(
        &self,
        camera: glam::DVec3,
        alpha: f64,
    ) -> impl Fn(&Projectile, [f64; 3], &mut Vec<Vertex>) + '_ {
        let atlas = &self.gui.atlas;
        let (right, up) = thrown_item_axes(self.camera_type, self.yaw, self.pitch);
        let fireball = self.dragon_fireball_geometry();
        let draw = move |a: &Projectile, at: [f64; 3], out: &mut Vec<Vertex>| {
            let p = glam::DVec3::from_array(at) - camera;
            let c = p.as_vec3();
            // A projectile with a model is the `[entity]` stage's (`lit_entity`); one drawn as
            // an item, and the fire on any, is Horizon's.
            let start = out.len();
            if a.kind == ProjectileKind::DragonFireball {
                fireball(p, out);
                self.lit_entity(start..out.len());
                return;
            }
            let (light, packed) = self.projectile_light(a, at, alpha);
            if a.is_arrow() {
                let Some(model) = self.arrow_model.as_ref() else {
                    return;
                };
                // SpectralArrowRenderer, and TippableArrowRenderer's `getColor() > 0`.
                let texture = if a.is_spectral_arrow() {
                    "entity/projectiles/arrow_spectral"
                } else if a.arrow.as_ref().is_some_and(|s| s.effect_color > 0) {
                    "entity/projectiles/arrow_tipped"
                } else {
                    "entity/projectiles/arrow"
                };
                let Some(r) = atlas.sprites.get(texture).copied() else {
                    return;
                };
                // ArrowRenderer: `Mth.lerp(partialTick, state.yRotO, state.yRot)`
                // and the same for the pitch, so a turning arrow is drawn
                // between the two ticks it turned over.
                let alpha32 = alpha as f32;
                let yaw = a.previous_yaw + alpha32 * (a.yaw - a.previous_yaw);
                let pitch = a.previous_pitch + alpha32 * (a.pitch - a.previous_pitch);
                let m = glam::Mat4::from_translation(c)
                    * glam::Mat4::from_rotation_y((yaw - 90.0).to_radians())
                    * glam::Mat4::from_rotation_z(pitch.to_radians());
                // ArrowRenderer: `state.shake = shakeTime - partialTicks`; ArrowModel.setupAnim
                // rolls the root while the shake timer runs.
                let shake = a
                    .arrow
                    .as_ref()
                    .map_or(0.0, |s| s.shake as f32 - alpha as f32);
                let roll = if shake > 0.0 {
                    -(shake * 3.0).msin() * shake * (std::f32::consts::PI / 180.0)
                } else {
                    0.0
                };
                let pose_for = |part: &horizon_client::mobs::Part| {
                    let mut pose = part.pose;
                    if std::ptr::eq(part, model) {
                        pose[5] += roll;
                    }
                    pose
                };
                horizon_client::mobs::render_model(
                    model,
                    m,
                    &pose_for,
                    [r.u0, r.v0, r.u1, r.v1],
                    packed,
                    0,
                    out,
                );
                self.lit_entity(start..out.len());
                if a.arrow.as_ref().is_some_and(|s| s.on_fire())
                    && !self.entity_flames_hidden(a.id, a.entity_type())
                {
                    flame_geometry(atlas, c, 0.5, 0.5, self.yaw, light, out);
                }
                return;
            }
            // ThrownTridentRenderer.
            if matches!(a.kind, ProjectileKind::Trident { .. }) {
                let Some(model) = self.trident_model.as_ref() else {
                    return;
                };
                let Some(r) = atlas.sprites.get("entity/trident/trident").copied() else {
                    return;
                };
                let m = glam::Mat4::from_translation(c)
                    * glam::Mat4::from_rotation_y((a.yaw - 90.0).to_radians())
                    * glam::Mat4::from_rotation_z((a.pitch + 90.0).to_radians());
                let mut poses = horizon_client::mobs::anim::Poses::pooled();
                poses.reset(model);
                horizon_client::mobs::render::draw(
                    model,
                    m,
                    &poses,
                    [r.u0, r.v0, r.u1, r.v1],
                    0xFFFF_FFFF,
                    packed,
                    0,
                    out,
                );
                self.lit_entity(start..out.len());
                return;
            }
            // WindChargeRenderer.
            if matches!(
                a.kind,
                ProjectileKind::WindCharge | ProjectileKind::BreezeWindCharge
            ) {
                self.wind_charge_geometry(a, c, packed, alpha as f32, out);
                self.lit_entity(start..out.len());
                return;
            }
            // ShulkerBulletRenderer: the tumbling bullet model, then a larger
            // translucent copy of it (colour 0x26FFFFFF); always 15 block light.
            if matches!(a.kind, ProjectileKind::ShulkerBullet { .. }) {
                let model = &self.entity_models.shulker_bullet;
                if let (Some(model), Some(r)) =
                    (model, atlas.sprites.get("entity/shulker/spark").copied())
                {
                    use horizon_core::geometry::trig;
                    let tc = a.age as f32 + alpha as f32;
                    let mut poses = horizon_client::mobs::anim::Poses::pooled();
                    poses.reset(model);
                    poses.yrot("main", a.yaw.to_radians());
                    poses.xrot("main", a.pitch.to_radians());
                    let light = (packed & 0xFF) | ((15 * 16) << 8);
                    let base = glam::Mat4::from_translation(c)
                        * glam::Mat4::from_translation(glam::Vec3::new(0.0, 0.15, 0.0))
                        * glam::Mat4::from_rotation_y(
                            (trig::sin(f64::from(tc * 0.1)) * 180.0).to_radians(),
                        )
                        * glam::Mat4::from_rotation_x(
                            (trig::cos(f64::from(tc * 0.1)) * 180.0).to_radians(),
                        )
                        * glam::Mat4::from_rotation_z(
                            (trig::sin(f64::from(tc * 0.15)) * 360.0).to_radians(),
                        )
                        * glam::Mat4::from_scale(glam::Vec3::new(-0.5, -0.5, 0.5));
                    let uv = [r.u0, r.v0, r.u1, r.v1];
                    horizon_client::mobs::render::draw(
                        model,
                        base,
                        &poses,
                        uv,
                        0xFFFF_FFFF,
                        light,
                        0,
                        out,
                    );
                    // The translucent shell blends over the opaque core
                    // (`RenderTypes.entityTranslucent`).
                    let shell = out.len();
                    horizon_client::mobs::render::draw(
                        model,
                        base * glam::Mat4::from_scale(glam::Vec3::splat(1.5)),
                        &poses,
                        uv,
                        0x26FF_FFFF,
                        light,
                        0,
                        out,
                    );
                    horizon_client::gfx::mark_oit(&mut out[shell..]);
                }
                self.lit_entity(start..out.len());
                return;
            }
            // WitherSkullRenderer: the skull model facing its flight.
            if let Some(dangerous) = super::wither::skull_kind(a) {
                let model = &self.entity_models.wither_skull;
                let tex = if dangerous {
                    "entity/wither/wither_invulnerable"
                } else {
                    "entity/wither/wither"
                };
                if let (Some(model), Some(r)) = (model, atlas.sprites.get(tex).copied()) {
                    let mut poses = horizon_client::mobs::anim::Poses::pooled();
                    poses.reset(model);
                    poses.yrot("head", a.yaw.to_radians());
                    poses.xrot("head", a.pitch.to_radians());
                    let base = glam::Mat4::from_translation(c)
                        * glam::Mat4::from_scale(glam::Vec3::new(-1.0, -1.0, 1.0));
                    horizon_client::mobs::render::draw(
                        model,
                        base,
                        &poses,
                        [r.u0, r.v0, r.u1, r.v1],
                        0xFFFF_FFFF,
                        packed,
                        0,
                        out,
                    );
                }
                self.lit_entity(start..out.len());
                return;
            }
            if self.thrown_item_geometry(a, alpha, at, c, packed, out) {
                return;
            }
            // `Entity.displayFireAnimation`: a thrown item that flew through a
            // fire block burns (`ThrowableProjectile.tick`'s
            // `applyEffectsFromBlocks`), and ThrownItemRenderer draws the flame
            // over its box as any other entity renderer does.
            if a.on_fire() && !self.entity_flames_hidden(a.id, a.entity_type()) {
                let size = a.kind.size() as f32;
                flame_geometry(atlas, c, size, size, self.yaw, light, out);
            }
            // `ThrownItemRenderer` for a fireball: the item `Fireball.getItem`
            // returns (a fire charge until `setItem` gave it another), its model
            // at the renderer's scale for the kind. `packed` is already 15, the
            // renderer's full bright. A snowball or an egg whose stack the
            // server sent (`ThrowableItemProjectile.getItem`: a blue egg,
            // another `item_model`) is drawn as that stack's model the same
            // way; without one, as its kind's sprite below.
            if let Some(stack) = a.item.as_ref().filter(|_| {
                a.kind.is_item_fireball()
                    || matches!(a.kind, ProjectileKind::Snowball | ProjectileKind::Egg)
            }) {
                let owner = super::item_draw::owner_at(at, 0.0, a.kind.id());
                let state = self.resolve_item(stack, DisplayContext::Ground, Some(&owner), 0);
                let pose = glam::Mat4::from_translation(c)
                    * glam::Mat4::from_quat(self.camera_orientation())
                    * glam::Mat4::from_scale(glam::Vec3::splat(a.sprite_scale()));
                self.submit_item_world(&state, pose, packed, out);
                return;
            }
            let Some(name) = a.item_sprite() else {
                return;
            };
            let Some(r) = atlas.sprites.get(name).copied() else {
                return;
            };
            let lift = is_item_billboard(&a.kind);
            let quad = thrown_item_quad(c, right, up, a.sprite_scale(), lift);
            for (v, uv) in quad
                .iter()
                .zip([[r.u0, r.v1], [r.u1, r.v1], [r.u1, r.v0], [r.u0, r.v0]])
            {
                out.push(Vertex {
                    normal: [0; 4],
                    pos: v.to_array(),
                    uv,
                    layer: 0,
                    color: 0xFFFF_FFFF,
                    light: packed,

                    glint_uv: [0.0, 0.0],
                });
            }
        };
        move |a, at, out| {
            let start = out.len();
            let outline = (a.id != 0)
                .then(|| self.thing_outline(a.id, a.kind.id()))
                .flatten();
            draw(a, at, out);
            if let Some(rgb) = outline {
                self.mark_outline(&out[start..], rgb);
            }
        }
    }
}
/// `ThrownItemRenderer.submit` turns the item by `CameraRenderState.orientation`
/// (`Camera.setRotation`): the billboard's right and up axes are the camera's.
/// They stay continuous at pitch ±90, and in third-person front view they are
/// the turned-round camera's, not the player's.
fn thrown_item_axes(
    camera_type: horizon_client::camera::CameraType,
    yaw: f32,
    pitch: f32,
) -> (glam::Vec3, glam::Vec3) {
    let orientation = super::camera_rotation(camera_type, yaw, pitch);
    (orientation * glam::Vec3::X, orientation * glam::Vec3::Y)
}
/// The four corners of the item billboard, in the order its UVs are laid out.
/// `ThrownItemRenderer` only scales and billboards it; the lift is
/// `item/generated`'s ground display transform, `translation [0, 2, 0]` of 16
/// units = 0.125 blocks, which is `0.125 * scale` == `0.5 * s`.
fn thrown_item_quad(
    at: glam::Vec3,
    right: glam::Vec3,
    up: glam::Vec3,
    scale: f32,
    lift: bool,
) -> [glam::Vec3; 4] {
    let s = 0.25 * scale;
    let rise = if lift { 0.5 * s } else { 0.0 };
    let centre = at + up * rise;
    [(-1.0, -1.0), (1.0, -1.0), (1.0, 1.0), (-1.0, 1.0)]
        .map(|k| centre + right * k.0 * s + up * k.1 * s)
}
/// Whether vanilla draws the kind as `ThrownItemRenderer`'s item billboard; the
/// kinds are those of `ProjectileKind::is_item_billboard`.
fn is_item_billboard(kind: &ProjectileKind) -> bool {
    kind.is_item_billboard()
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
/// The instance a mob effect gives the player; `None` for a creative or
/// spectator player (`immune`) unless it is ambient (the nautilus's Breath).
fn mob_effect_instance(
    effect: &'static str,
    ticks: i32,
    amplifier: i32,
    ambient: bool,
    immune: bool,
) -> Option<horizon_client::effects::EffectInstance> {
    if immune && !ambient {
        return None;
    }
    let id = effect.strip_prefix("minecraft:").unwrap_or(effect);
    let mut instance = horizon_client::effects::EffectInstance::new(id, ticks, amplifier);
    instance.ambient = ambient;
    Some(instance)
}

include!("mob_query_hooks.rs");

impl Game<'_> {
    /// `EventHooks.canEntityGrief(level, entity)`: the `mob_griefing` rule,
    /// which a mod may change for `entity` (`EntityMobGriefingEvent`). No
    /// entity: the rule alone, as NeoForge.
    pub(super) fn can_entity_grief(&self, entity: Option<u32>) -> bool {
        let rule = self
            .ui
            .rules
            .bool_at(horizon_client::gamerules::vanilla::MOB_GRIEFING);
        entity.map_or(rule, |entity| self.entity_grief(entity, rule))
    }
    /// Whether a large fireball's blast lights fire (`LargeFireball.onHit`):
    /// [`Self::can_entity_grief`] for its owner, as `getOwner()` gives it. That
    /// is the mob that shot it, or the player who owns it (the guest on `guest`,
    /// else the player in place). An owner that is gone, or none, reads the rule.
    pub(in crate::game) fn large_fireball_fire(
        &self,
        owner: Option<Who>,
        guest: Option<u32>,
    ) -> bool {
        self.can_entity_grief(match owner {
            Some(Who::Mob(id)) => Some(id),
            Some(Who::Player) => self
                .player_entity_id_by_connection(guest)
                .map(|id| id as u32),
            None => None,
        })
    }
    /// Whether a mod may answer `can_entity_grief` differently from the rule:
    /// the sites that skip their whole work while griefing is off skip it only
    /// when no mod listens.
    pub(super) fn grief_hooked(&self) -> bool {
        self.native_authoritative()
            && mod_api::__private::listened(mod_api::HookId::EntityMobGriefing)
    }
    /// [`Self::can_entity_grief`] for `entity`, with the rule already read.
    pub(super) fn entity_grief(&self, entity: u32, rule: bool) -> bool {
        if !self.grief_hooked() {
            return rule;
        }
        let Some(epoch) = self.native_lifecycle.epoch() else {
            return rule;
        };
        let mut can_grief = rule;
        self.native_entity_mob_griefing(mod_api::EntityRef::new(epoch, entity), &mut can_grief);
        can_grief
    }
}

#[cfg(test)]
#[path = "mob_griefing_tests.rs"]
mod mob_griefing_tests;

#[cfg(test)]
mod living_visibility_tests {
    use super::super::native_entity_refs::tests::with_game;
    use super::super::native_item_places::tests::{guest, open_to_lan};
    use std::sync::{Arc, Mutex};

    /// Halves the player's visibility, and logs what it was asked.
    struct Halve(Arc<Mutex<Vec<(u32, Option<u32>, f64)>>>);
    #[mod_api::__subscriptions]
    impl mod_api::Hooks for Halve {
        fn living_visibility(
            &self,
            _: &dyn mod_api::Host,
            event: &mut mod_api::LivingVisibilityEvent,
        ) {
            let looking = event.looking.map(|e| e.id());
            self.0
                .lock()
                .unwrap()
                .push((event.entity.entity().id(), looking, event.visibility));
            event.visibility *= 0.5;
        }
    }

    /// `LivingVisibilityEvent` for a guest a mob targets: the mod gets the
    /// guest, the mob and vanilla's percent, and its answer is the percent.
    #[test]
    #[ignore = "daily"]
    fn a_mod_halves_a_guests_visibility() {
        let heard = Arc::default();
        let mods = vec![mod_api::ModEntry::new(
            "halve",
            Box::new(Halve(Arc::clone(&heard))),
        )]
        .into();
        mod_platform::testing::with_mods(mods, || {
            with_game(|game| {
                open_to_lan(game);
                let mut seen = guest(5);
                seen.loaded = true;
                game.lan.as_mut().unwrap().hub.guests.push(seen);
                let view = game.lan_guest_views()[0].1.clone();
                let world = game.mob_world_base(&[]);
                assert!(world.mob_hooks.is_some(), "asked only while a mod listens");
                assert_eq!(world.player_visibility(&view, 900, 0.8), 0.4);
                assert_eq!(*heard.lock().unwrap(), [(24, Some(900), 0.8)]);
            });
        });
    }

    /// Logs `event.entity.player(host)` (as its UUID) under the read-only host.
    struct Identify(Arc<Mutex<Vec<Option<u128>>>>);
    #[mod_api::__subscriptions]
    impl mod_api::Hooks for Identify {
        fn living_visibility(
            &self,
            host: &dyn mod_api::Host,
            event: &mut mod_api::LivingVisibilityEvent,
        ) {
            self.0
                .lock()
                .unwrap()
                .push(event.entity.player(host).map(|player| player.uuid()));
        }
    }

    /// `LivingRef::player(host)` works under a read-only `&dyn Host`: a
    /// `living_visibility` listener gets the guest's UUID when a mob looks at
    /// them and `None` for a non-player living entity. Direct read-only calls
    /// also resolve the host player, an acting guest, and return `None` for a
    /// fake player (both parked and acting), a mob, and a stale handle.
    #[test]
    #[ignore = "daily"]
    fn a_mod_names_the_player_whose_visibility_it_is_asked() {
        let heard = Arc::default();
        let mods = vec![mod_api::ModEntry::new(
            "identify",
            Box::new(Identify(Arc::clone(&heard))),
        )]
        .into();
        mod_platform::testing::with_mods(mods, || {
            with_game(|game| {
                open_to_lan(game);
                crate::game::native_entity_refs::tests::bind_local_player(game, 1, 11);
                let host_uuid = horizon_client::lan::playerdata::ints_uuid(
                    game.level.player_uuid.expect("host player uuid"),
                );
                let host_id = game.player.as_ref().expect("host player").entity_id as u32;
                let mut seen = guest(5);
                seen.loaded = true;
                let guest_id = seen.entity_id as u32;
                let guest_uuid = seen.uuid;
                game.lan.as_mut().unwrap().hub.guests.push(seen);

                let kind = game
                    .res
                    .mob_types()
                    .get("minecraft:zombie")
                    .unwrap()
                    .clone();
                game.mobs.push(horizon_client::mobs::Mob::new(
                    900,
                    kind,
                    horizon_core::geometry::Vec3::new(0.0, 64.0, 0.0),
                    0.0,
                ));

                let level = game.level("minecraft:overworld").expect("overworld level");
                let fake = game.fake_player(level, 999, "bot").expect("fake player");
                let fake_living = game
                    .living(fake.entity())
                    .expect("fake player is a living entity");
                let fake_conn = game
                    .lan
                    .as_ref()
                    .unwrap()
                    .hub
                    .guests
                    .iter()
                    .find(|g| g.uuid == 999)
                    .expect("fake guest record")
                    .conn;

                let view = game.lan_guest_views()[0].1.clone();
                let world = game.mob_world_base(&[]);
                let _ = world.player_visibility(&view, 900, 0.8);
                let _ = world
                    .mob_hooks
                    .as_ref()
                    .unwrap()
                    .living_visibility_mob(900, 900, 0.8);
                assert_eq!(*heard.lock().unwrap(), [Some(guest_uuid), None]);

                let host_living = game
                    .living(game.entity(host_id).unwrap())
                    .expect("host living");
                let guest_living = game
                    .living(game.entity(guest_id).unwrap())
                    .expect("guest living");
                let mob_living = game.living(game.entity(900).unwrap()).expect("mob living");
                let stale_living = mod_api::LivingRef::new(mod_api::EntityRef::new(
                    mod_api::WorldEpoch::new(0),
                    host_id,
                ));

                {
                    let host: &dyn mod_api::Host = &*game;
                    let resolved_host = host_living.player(host).expect("host player");
                    assert_eq!(resolved_host.uuid(), host_uuid);
                    assert_eq!(resolved_host.entity(), host_living.entity());

                    let resolved_guest = guest_living.player(host).expect("guest player");
                    assert_eq!(resolved_guest.uuid(), guest_uuid);
                    assert_eq!(resolved_guest.entity(), guest_living.entity());

                    assert_eq!(fake_living.player(host), None);
                    assert_eq!(mob_living.player(host), None);
                    assert_eq!(stale_living.player(host), None);
                }

                game.as_guest(5, |game| {
                    let host: &dyn mod_api::Host = &*game;
                    let acting = guest_living.player(host).expect("acting guest player");
                    assert_eq!(acting.uuid(), guest_uuid);
                    assert_eq!(acting.entity(), guest_living.entity());
                })
                .unwrap();

                game.as_guest(fake_conn, |game| {
                    let host: &dyn mod_api::Host = &*game;
                    assert_eq!(fake_living.player(host), None);
                })
                .unwrap();
            });
        });
    }
}

#[cfg(test)]
mod enchanted_entity_loot_tests;

#[cfg(test)]
mod enderman_anger_tests {
    use super::super::native_entity_refs::tests::with_game;
    use super::super::native_item_places::tests::{guest, open_to_lan};
    use horizon_client::chunk::Chunk;
    use horizon_client::mobs::{Mob, enderman::stared_at};
    use horizon_core::geometry::Vec3;
    use std::sync::{Arc, Mutex};

    /// Keeps enderman `self.0` calm, and logs who stared at whom.
    struct Calm(u32, Arc<Mutex<Vec<(u32, u128)>>>);
    #[mod_api::__subscriptions]
    impl mod_api::Hooks for Calm {
        fn enderman_anger(
            &self,
            _: &dyn mod_api::Host,
            event: &mut mod_api::EndermanAngerEvent,
        ) -> mod_api::Flow {
            let asked = (event.enderman.id(), event.player.uuid());
            self.1.lock().unwrap().push(asked);
            if event.enderman.id() == self.0 {
                mod_api::Flow::Cancel
            } else {
                mod_api::Flow::Continue
            }
        }
    }

    /// `EnderManAngerEvent`: a guest stares straight at two endermen; the
    /// mod keeps one calm, the other still counts the stare.
    #[test]
    #[ignore = "daily"]
    fn a_mod_keeps_one_stared_at_enderman_calm() {
        let heard = Arc::default();
        let (calm, angry) = (900, 901);
        let mods = vec![mod_api::ModEntry::new(
            "calm",
            Box::new(Calm(calm, Arc::clone(&heard))),
        )]
        .into();
        mod_platform::testing::with_mods(mods, || {
            with_game(|game| {
                open_to_lan(game);
                game.world
                    .chunks
                    .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
                let mut staring = guest(5);
                staring.loaded = true;
                staring.position = [8.0, 64.0, 2.0];
                game.lan.as_mut().unwrap().hub.guests.push(staring);
                let views = game.lan_guest_views();
                let mut view = views[0].1.clone();
                let kind = game
                    .res
                    .mob_types()
                    .get("minecraft:enderman")
                    .unwrap()
                    .clone();
                let endermen = [calm, angry]
                    .map(|id| Mob::new(id, kind.clone(), Vec3::new(8.0, 64.0, 10.0), 0.0));
                let eye = endermen[0].eye_y();
                view.position = Vec3::new(8.0, 64.0, 2.0);
                view.eye = [8.0, eye, 2.0];
                view.look = [0.0, 0.0, 1.0];
                view.head = None;
                let mut world = game.mob_world_base(&[]);
                assert!(world.mob_hooks.is_some(), "asked only while a mod listens");
                world.player = Some(view);
                assert!(!stared_at(&endermen[0], &world), "the mod keeps it calm");
                assert!(stared_at(&endermen[1], &world));
                assert_eq!(*heard.lock().unwrap(), [(calm, 127), (angry, 127)]);
            });
        });
    }
}

#[cfg(test)]
mod local_sound_event_tests {
    use crate::game::{Audio, Game, Options, Progress, Settings, load_resources};
    use horizon_client::mobs::MobEvent;

    #[test]
    #[ignore = "daily"]
    fn local_mob_events_play_without_entering_the_shared_capture() {
        let root = std::path::PathBuf::from(std::env::var_os("HORIZON_TEST_RESOURCES").unwrap());
        let settings = Settings::default();
        let loaded = load_resources(
            horizon_assets::resource_source::ResourceRoot::directory(root.clone()),
            Vec::new(),
            None,
            &root,
            &settings,
            std::time::Instant::now(),
            false,
            crate::game::execution_role::ExecutionRole::IntegratedServer,
            &Progress::new(),
            &mut |_, _| unreachable!(),
        )
        .unwrap();
        let mut options = Options::parse(std::iter::empty()).unwrap().unwrap();
        options.resources = root.clone();
        options.game_dir =
            Some(std::env::temp_dir().join(format!("horizon-h069-unit-{}", std::process::id())));
        options.execution_role = crate::game::execution_role::ExecutionRole::IntegratedServer;
        let mut game = Game::new(
            &loaded.resources,
            loaded.pack,
            loaded.gui.unwrap(),
            options,
            settings,
            Audio::silent(&horizon_assets::resource_source::ResourceSource::directory(
                root.clone(),
            )),
            None,
        )
        .unwrap();
        game.audio.capture = Some(Vec::new());
        game.handle_mob_events(vec![
            MobEvent::Sound("entity.cow.hurt", [1.0, 100.0, 2.0], 0.5, 1.0),
            MobEvent::LocalSound("entity.breeze.whirl", [3.0, 100.0, 4.0], 0.8, 0.7),
            MobEvent::Sound("entity.zombie.hurt", [5.0, 100.0, 6.0], 1.0, 0.9),
            MobEvent::SourcedSound(
                "block.amethyst_block.chime",
                mod_api::SoundSource::Neutral,
                [7.0, 100.0, 8.0],
                0.5,
                1.2,
            ),
        ])
        .unwrap();
        // A positive LocalSound must still take the playback path. An absent
        // producer cannot satisfy this actual Game adapter regression.
        assert_eq!(
            game.audio.heard.get("minecraft:entity.breeze.whirl"),
            Some(&1)
        );
        assert_eq!(game.audio.heard.get("minecraft:entity.cow.hurt"), Some(&1));
        assert_eq!(
            game.audio.heard.get("minecraft:entity.zombie.hurt"),
            Some(&1)
        );
        assert_eq!(
            game.audio.heard.get("minecraft:block.amethyst_block.chime"),
            Some(&1)
        );
        let shared = game.audio.capture.as_ref().unwrap();
        assert_eq!(shared.len(), 3, "LocalSound must not become a shared sound");
        assert_eq!(shared[0].event, "minecraft:entity.cow.hurt");
        assert_eq!(shared[1].event, "minecraft:entity.zombie.hurt");
        assert_eq!(
            (
                shared[0].position,
                shared[0].volume,
                shared[0].pitch,
                shared[0].source
            ),
            ([1.0, 100.0, 2.0], 0.5, 1.0, 6)
        );
        assert_eq!(
            (
                shared[1].position,
                shared[1].volume,
                shared[1].pitch,
                shared[1].source
            ),
            ([5.0, 100.0, 6.0], 1.0, 0.9, 5)
        );
        assert_eq!(shared[2].event, "minecraft:block.amethyst_block.chime");
        assert_eq!(
            (
                shared[2].position,
                shared[2].volume,
                shared[2].pitch,
                shared[2].source
            ),
            ([7.0, 100.0, 8.0], 0.5, 1.2, 6)
        );
    }
}

#[cfg(test)]
mod tests {
    use super::mob_effect_instance;
    use super::thrown_item_axes;
    use super::thrown_item_quad;
    use super::{ProjectileKind, is_item_billboard};
    use horizon_client::camera::CameraType;
    use horizon_client::{mobs::Mob, save::uuid_text};

    #[test]
    #[ignore = "daily"]
    fn mob_geometry_renders_live_projectiles_when_mobs_is_empty() {
        use horizon_client::projectiles::Projectile;
        use horizon_core::geometry::Vec3;

        super::super::native_entity_refs::tests::with_client_game(|game| {
            assert!(game.mobs.is_empty());
            game.rendered_mobs.set(7);
            let mut projectile =
                Projectile::new(ProjectileKind::Snowball, Vec3::new(0.5, 64.5, 0.5), None);
            projectile.id = 1;
            game.creatures.projectiles.push(projectile);

            let mut out = Vec::new();
            game.joined_geometry(
                glam::DVec3::new(0.5, 64.5, -4.5),
                0.0,
                None,
                &mut out,
                &mut Vec::new(),
            );

            assert_eq!(game.rendered_mobs.get(), 0);
            assert!(
                !out.is_empty(),
                "live projectiles must still produce vertices when self.mobs is empty"
            );
        });
    }

    #[test]
    #[ignore = "daily"]
    fn conversion_transfers_tags_and_team() {
        use super::super::commands::Target;
        use horizon_client::mobs::conversion::Params;
        use horizon_core::geometry::Vec3;

        super::super::native_entity_refs::tests::with_game(|game| {
            let kind = game
                .res
                .mob_types()
                .get("minecraft:villager")
                .unwrap()
                .clone();
            let from = Mob::new(100, kind, Vec3::ZERO, 0.0);
            game.mobs.push(from.clone());
            game.next_entity = 100;
            game.set_entity_tags(Target::Mob(100), &["tracked".into()]);
            let old = uuid_text(game.uuid_for(100));
            game.load_scoreboard();
            game.score.board.add_team("test");
            game.score.board.add_to_team(&old, "test");
            let id = game
                .convert_to(
                    &from,
                    "minecraft:zombie_villager",
                    Params {
                        keep_equipment: false,
                        preserve_can_pick_up_loot: true,
                    },
                    false,
                    |_, _| {},
                )
                .unwrap();
            assert_eq!(game.tags_of(Target::Mob(id)), ["tracked"]);
            let new = uuid_text(game.uuid_for(id));
            assert_eq!(game.score.board.players_team(&new).unwrap().name, "test");
            assert!(game.score.board.players_team(&old).is_none());
        });
    }

    /// Both of `Zombie`'s trackers end in `handleAttributes` on the mob the
    /// conversion made, whichever kind converted: a drowned freezing into a
    /// zombie gets the spawn rolls of a zombie (`KnockbackResistance`'s
    /// `random_spawn_bonus`).
    #[test]
    #[ignore = "daily"]
    fn a_drowned_freezing_into_a_zombie_gets_the_zombie_spawn_rolls() {
        use horizon_client::mobs::conversion::Params;
        use horizon_client::mobs::finalize::{Attr, value};
        use horizon_core::geometry::Vec3;

        super::super::native_entity_refs::tests::with_game(|game| {
            let kind = game
                .res
                .mob_types()
                .get("minecraft:drowned")
                .unwrap()
                .clone();
            let from = Mob::new(100, kind, Vec3::ZERO, 0.0);
            game.mobs.push(from.clone());
            game.next_entity = 100;
            let id = game
                .convert_to(
                    &from,
                    "minecraft:zombie",
                    Params {
                        keep_equipment: false,
                        preserve_can_pick_up_loot: true,
                    },
                    false,
                    |_, _| {},
                )
                .unwrap();
            let zombie = game.mobs.iter().find(|m| m.id == id).unwrap();
            assert!(value(zombie, Attr::KnockbackResistance) > 0.0);
        });
    }

    /// `AbstractCubeMob.remove` + `ConversionType.convertCommon`: a dead
    /// cube's split children join the parent's scoreboard team, and the
    /// parent leaves it.
    #[test]
    #[ignore = "daily"]
    fn split_cube_children_inherit_the_parents_team() {
        use horizon_core::geometry::Vec3;

        super::super::native_entity_refs::tests::with_game(|game| {
            let kind = game.res.mob_types().get("minecraft:slime").unwrap().clone();
            let mut parent = Mob::new(100, kind, Vec3::ZERO, 0.0);
            horizon_client::mobs::cube::set_size(&mut parent, 4);
            game.mobs.push(parent.clone());
            game.next_entity = 100;
            let old = uuid_text(game.uuid_for(100));
            game.load_scoreboard();
            game.score.board.add_team("test");
            game.score.board.add_to_team(&old, "test");
            game.split_dead_cube(parent);
            let children: Vec<u32> = game
                .mobs
                .iter()
                .filter(|m| m.id != 100)
                .map(|m| m.id)
                .collect();
            assert!(children.len() >= 2, "a size-4 slime splits: {children:?}");
            for id in &children {
                let name = uuid_text(game.uuid_for(*id));
                assert_eq!(
                    game.score.board.players_team(&name).unwrap().name,
                    "test",
                    "split child {id} keeps the parent's team"
                );
            }
            assert!(
                game.score.board.players_team(&old).is_none(),
                "the dead parent leaves the team"
            );
        });
    }

    /// `EvokerSummonSpellGoal.performSpellCasting`: a summoned vex joins its
    /// summoner's scoreboard team (`addPlayerToTeam` when the summoner's
    /// team is non-null), and a teamless summoner's vex joins none.
    #[test]
    #[ignore = "daily"]
    fn a_summoned_vex_joins_its_summoners_team() {
        use horizon_client::mobs::{MobEvent, SpawnSetup, Species};
        use horizon_core::geometry::Vec3;

        for teamed in [true, false] {
            super::super::native_entity_refs::tests::with_game(|game| {
                let kind = game
                    .res
                    .mob_types()
                    .get("minecraft:evoker")
                    .unwrap()
                    .clone();
                game.mobs
                    .push(Mob::new(100, kind, Vec3::new(0.5, 64.0, 0.5), 0.0));
                game.next_entity = 100;
                game.load_scoreboard();
                if teamed {
                    game.score.board.add_team("red");
                    let evoker_name = uuid_text(game.uuid_for(100));
                    game.score.board.add_to_team(&evoker_name, "red");
                }
                game.handle_mob_events(vec![MobEvent::SpawnKind {
                    kind: "minecraft:vex".into(),
                    at: [0.5, 65.0, 0.5],
                    setup: SpawnSetup {
                        owner_mob: Some(100),
                        home: Some([0, 65, 0]),
                        life: Some(600),
                        ..Default::default()
                    },
                }])
                .unwrap();
                let vex = game
                    .mobs
                    .iter()
                    .find(|m| m.species() == Species::Vex)
                    .expect("the summon spawned a vex");
                assert_eq!(vex.extra.counter2, 100, "the summoner owns the vex");
                let vex_name = uuid_text(game.uuid_for(vex.id));
                assert_eq!(
                    game.score
                        .board
                        .players_team(&vex_name)
                        .map(|t| t.name.as_str()),
                    teamed.then_some("red"),
                    "a teamed summoner's vex shares its team; a teamless one's has none"
                );
            });
        }
    }

    #[test]
    #[ignore = "daily"]
    fn wolf_owner_rejoining_receives_the_kill_statistic() {
        use horizon_client::advancements::{Advancement, Criterion, Rewards, Tree};
        use horizon_client::mobs::{Damage, Who};
        use horizon_core::{geometry::Vec3, position::BlockPos};
        use std::sync::Arc;

        for dedicated in [false, true] {
            super::super::native_guest_turn_tests::with_guests(|game| {
                if dedicated {
                    game.options.dedicated = Some(Vec::new());
                }
                let mut tree = Tree::default();
                tree.list.push(Advancement {
                    id: "test:catalyst".into(),
                    parent: None,
                    display: None,
                    criteria: vec![Criterion {
                        name: "kill".into(),
                        trigger: "minecraft:kill_mob_near_sculk_catalyst".into(),
                        conditions: serde_json::json!({}).into(),
                    }],
                    requirements: vec![vec!["kill".into()]],
                    rewards: Rewards::default(),
                });
                tree.by_id.insert("test:catalyst".into(), 0);
                tree.by_trigger.insert(
                    "minecraft:kill_mob_near_sculk_catalyst".into(),
                    vec![(0, 0)],
                );
                game.adv.tree = Arc::new(tree);
                game.adv.loaded = true;
                game.world
                    .chunks
                    .insert((0, 0), Arc::new(horizon_client::chunk::Chunk::empty(0, 0)));
                let catalyst = game
                    .pack
                    .assets
                    .registry
                    .default_state("minecraft:sculk_catalyst")
                    .unwrap();
                game.with_level(|b, level, ticks| {
                    b.set_block(level, ticks, BlockPos::new(1, 0, 0), catalyst, 2 | 16);
                });
                game.sculk_prepare();
                game.sculk_sync_index();
                assert!(game.world.block_entities.contains_key(&(1, 0, 0)));
                let wolf_type = game.res.mob_types().get("minecraft:wolf").unwrap().clone();
                let pig_type = game.res.mob_types().get("minecraft:pig").unwrap().clone();
                let mut wolf = Mob::new(100, wolf_type, Vec3::ZERO, 0.0);
                wolf.extra.tame = true;
                wolf.extra.owner = Some(horizon_client::lan::playerdata::uuid_ints(12));
                game.mobs.push(wolf);
                game.mobs.push(Mob::new(101, pig_type, Vec3::ZERO, 0.0));
                {
                    let value = false;
                    game.lan
                        .as_mut()
                        .unwrap()
                        .hub
                        .guests
                        .update(0, |guest| guest.placed = value);
                }
                game.resolve_player_responsible(101, Damage::mob(100, [0.0; 3]));
                let credit = *game.last_hurt_by_player.get(&101).unwrap();
                assert!(game.resolve_player_credit(credit).is_none());
                {
                    let value = true;
                    game.lan
                        .as_mut()
                        .unwrap()
                        .hub
                        .guests
                        .update(0, |guest| guest.placed = value);
                }
                assert_eq!(game.resolve_player_credit(credit), Some(Some(12)));
                let mut victim = game.mobs[1].clone();
                // The wolf's bite names it as `lastHurtByMob`: the owner takes
                // the kill but not It Spreads (`tryAwardItSpreadsAdvancement`).
                victim.ai.hurt_by(Who::Mob(100), victim.age as i32);
                game.mob_died(&victim);
                let stats = &game.lan.as_ref().unwrap().play.get(&12).unwrap().stats;
                assert_eq!(stats.get("custom", "minecraft:mob_kills"), 1);
                game.lan.as_mut().unwrap().hub.guests.update(0, |guest| {
                    assert!(!guest.advancements.has("test:catalyst", "kill"));
                });
                // The guest's own last hit grants it.
                let mut second = victim.clone();
                second.id = 102;
                second.ai.hurt_by(Who::Player, second.age as i32);
                game.last_hurt_by_player
                    .insert(102, super::super::combat::PlayerCredit(12));
                game.as_guest(12, |game| game.mob_died(&second)).unwrap();
                let host = game.lan.as_ref().unwrap();
                assert_eq!(host.play[&12].stats.get("custom", "minecraft:mob_kills"), 2);
                assert!(host.hub.guests[0].advancements.has("test:catalyst", "kill"));
                {
                    let value = "minecraft:the_nether".into();
                    game.lan
                        .as_mut()
                        .unwrap()
                        .hub
                        .guests
                        .update(0, |guest| guest.dimension = value);
                }
                let mut third = victim.clone();
                third.id = 103;
                game.resolve_player_responsible(101, Damage::mob(100, [0.0; 3]));
                let credit = game.last_hurt_by_player.remove(&101).unwrap();
                game.last_hurt_by_player.insert(103, credit);
                game.mob_died(&third);
                let host = game.lan.as_ref().unwrap();
                assert_eq!(host.play[&12].stats.get("custom", "minecraft:mob_kills"), 3);
                game.mobs[0].extra.owner = None;
                game.resolve_player_responsible(101, Damage::mob(100, [0.0; 3]));
                assert!(!game.last_hurt_by_player.contains_key(&101));
            });
        }
    }

    #[test]
    #[ignore = "daily"]
    fn dead_mob_keeps_player_kill_credit_until_memory_expires_or_body_leaves() {
        use horizon_client::mobs::Damage;
        use horizon_client::motion::PlayerMotion;
        use horizon_core::geometry::Vec3;
        use std::sync::Arc;

        super::super::native_entity_refs::tests::with_game(|game| {
            game.world
                .chunks
                .insert((0, 0), Arc::new(horizon_client::chunk::Chunk::empty(0, 0)));
            game.player = Some(PlayerMotion::new(game.motion, Vec3::ZERO).unwrap());
            game.player.as_mut().unwrap().entity_id = 20;
            crate::game::native_entity_refs::tests::bind_local_player(game, 20, 123);

            let pig_type = game.res.mob_types().get("minecraft:pig").unwrap().clone();

            // Case 1: hurt by a player, then killed by a non-player source.
            // Credit remains after death until the hurt-by-player timer expires.
            let mut expiring = Mob::new(100, pig_type.clone(), Vec3::ZERO, 0.0);
            expiring.no_gravity = true;
            expiring.on_ground = true;
            expiring.ai.last_hurt_by_player = 5;
            expiring.health = 0.0;
            expiring.last_damage = Some((Damage::fall(), 0));
            game.mobs.push(expiring);
            // `setLastHurtByPlayer(player, 100)`: this hit's memory has five ticks left.
            game.remember_mob_player_credit(100);
            game.mobs.last_mut().unwrap().ai.last_hurt_by_player = 5;

            let living_expiring = game.living(game.entity(100).unwrap()).unwrap();
            game.tick_creature_entities().unwrap();
            assert!(game.died.contains(&100));
            assert_eq!(
                living_expiring.kill_credit(game).map(|e| e.id()),
                Some(20),
                "dead mob keeps player kill credit after mob_died"
            );

            for _ in 0..4 {
                game.tick_creature_entities().unwrap();
            }
            assert!(
                game.mobs.iter().any(|m| m.id == 100),
                "body is still present before 20 death ticks"
            );
            assert_eq!(
                living_expiring.kill_credit(game),
                None,
                "credit clears once hurt-by-player memory expires"
            );
            assert!(!game.last_hurt_by_player.contains_key(&100));

            // Case 2: dead body leaves the world before its 100-tick memory expires.
            let mut departing = Mob::new(101, pig_type, Vec3::ZERO, 0.0);
            departing.no_gravity = true;
            departing.on_ground = true;
            departing.ai.last_hurt_by_player = 100;
            departing.health = 0.0;
            departing.last_damage = Some((Damage::fall(), 0));
            game.mobs.push(departing);
            game.remember_mob_player_credit(101);

            let living_departing = game.living(game.entity(101).unwrap()).unwrap();
            game.tick_creature_entities().unwrap();
            assert_eq!(living_departing.kill_credit(game).map(|e| e.id()), Some(20));

            for _ in 0..20 {
                game.tick_creature_entities().unwrap();
            }
            assert!(
                !game.mobs.iter().any(|m| m.id == 101),
                "dead body is removed after 20 ticks"
            );
            assert!(
                !game.last_hurt_by_player.contains_key(&101),
                "departed body drops its player kill credit"
            );

            // Case 3: forced removal / dimension travel drops the entry too.
            game.remember_mob_player_credit(102);
            game.forget_entity(102);
            assert!(!game.last_hurt_by_player.contains_key(&102));

            game.remember_mob_player_credit(103);
            game.detach_entity(103);
            assert!(!game.last_hurt_by_player.contains_key(&103));
        });
    }

    /// The component-wise lowest and highest corner of the quad.
    fn bounds(corners: &[glam::Vec3; 4]) -> (glam::Vec3, glam::Vec3) {
        (
            corners.iter().copied().reduce(glam::Vec3::min).unwrap(),
            corners.iter().copied().reduce(glam::Vec3::max).unwrap(),
        )
    }

    #[test]
    #[ignore = "daily"]
    fn ender_pearl_clears_impulse_before_next_fall() {
        use super::{Hit, Projectile, Vec3, Who};
        use horizon_client::motion::{MotionWorld, PlayerMotion};

        let root = std::path::PathBuf::from(std::env::var_os("HORIZON_TEST_RESOURCES").unwrap());
        let mut resources = None;
        let mut game = crate::game::game_tests::tests::loaded_game(
            &mut resources,
            root,
            crate::game::execution_role::ExecutionRole::IntegratedServer,
        );
        let mut player = PlayerMotion::new(game.motion, Vec3::new(0.0, 64.0, 0.0)).unwrap();
        player
            .impulse
            .set_ignore_fall_damage(true, Some(player.position));
        player.fall_distance = 4.0;
        game.player = Some(player);
        let destination = Vec3::new(0.0, 80.0, 0.0);
        let mut pearl = Projectile::new(ProjectileKind::EnderPearl, destination, Some(Who::Player));
        pearl.previous = destination;
        game.projectile_hit(
            &pearl,
            Hit::Block {
                pos: [0, 80, 0],
                at: destination,
                face: [0; 3],
            },
        )
        .unwrap();
        let player = game.player.as_mut().unwrap();
        assert_eq!(player.position, destination);
        assert_eq!(player.fall_distance, 0.0);
        let damaged = MotionWorld {
            entities: &[],
            player,
            scene: &mut game.world,
            assets: &game.pack.assets,
            collision_binding: game.collision,
            resources: game.motion,
            health: &game.health_resources,
            tag_items: Some(game.res.items()),
            loop_context: &game.loop_context,
            damage_hooks: &horizon_client::health::DamageHooks::NONE,
            block_registries: Some(&game.ui.registries),
        }
        .cause_mount_fall(10.0, 1.0, horizon_world::block_landing::LandingDamage::Fall)
        .unwrap();
        assert!(
            damaged,
            "a ten-block fall after the teleport must cause damage"
        );
    }

    #[test]
    fn nautilus_breath_lands_in_creative_as_ambient() {
        // AbstractNautilus.applyEffects: MobEffectInstance(BREATH_OF_THE_NAUTILUS,
        // 60, 0, ambient true, visible true, showIcon true), no game-mode gate.
        let e = mob_effect_instance("minecraft:breath_of_the_nautilus", 60, 0, true, true)
            .expect("applies to a creative player");
        assert_eq!(
            (e.id, e.duration, e.amplifier),
            ("breath_of_the_nautilus", 60, 0)
        );
        assert!(e.ambient && e.visible);
        // Survival gets the same ambient instance.
        let e =
            mob_effect_instance("minecraft:breath_of_the_nautilus", 60, 0, true, false).unwrap();
        assert!(e.ambient);
    }

    #[test]
    fn other_mob_effects_stay_blocked_in_creative() {
        assert!(mob_effect_instance("minecraft:poison", 140, 0, false, true).is_none());
        let e = mob_effect_instance("minecraft:poison", 140, 0, false, false).unwrap();
        assert!(!e.ambient);
    }

    #[test]
    fn thrown_item_billboard_lifts_by_the_generated_ground_transform() {
        // The kinds vanilla draws with `ThrownItemRenderer` as a billboard: the
        // only lifted ones. A fireball hands `getItem` to the item renderer
        // instead, which carries the ground transform itself.
        assert!(is_item_billboard(&ProjectileKind::Snowball));
        assert!(is_item_billboard(&ProjectileKind::Egg));
        assert!(is_item_billboard(&ProjectileKind::EnderPearl));
        assert!(!is_item_billboard(&ProjectileKind::SmallFireball));
        let large = ProjectileKind::LargeFireball { power: 1 };
        assert!(!is_item_billboard(&large));
        // A projectile at y = 100 with right = +X, up = +Y: the sprite sits
        // 0.125 blocks above the entity (2 of `item/generated`'s 16 units) and
        // stays 0.5 blocks wide, so the quad's y runs 99.875 .. 100.375.
        let at = glam::Vec3::Y * 100.0;
        let (right, up) = (glam::Vec3::X, glam::Vec3::Y);
        let lifted = is_item_billboard(&ProjectileKind::Snowball);
        let (lo, hi) = bounds(&thrown_item_quad(at, right, up, 1.0, lifted));
        assert_eq!((lo.y, hi.y), (99.875, 100.375));
        assert_eq!((lo.x, hi.x), (-0.25, 0.25));
        // Llama spit shares the quad here but is a model in vanilla
        // (`LlamaSpitRenderer`): no lift at all.
        let lifted = is_item_billboard(&ProjectileKind::LlamaSpit);
        assert!(!lifted);
        let (lo, hi) = bounds(&thrown_item_quad(at, right, up, 1.0, lifted));
        assert_eq!((lo.y, hi.y), (99.75, 100.25));
        // The rise follows the billboard's own up axis, not world up.
        let (right, up) = (glam::Vec3::Z, glam::Vec3::X);
        let lifted = is_item_billboard(&ProjectileKind::Egg);
        let (lo, hi) = bounds(&thrown_item_quad(at, right, up, 1.0, lifted));
        assert_eq!((lo.x, hi.x), (-0.125, 0.375));
        assert_eq!((lo.y, hi.y), (100.0, 100.0));
    }

    /// `EntityRenderers` registers an ice ball as a snowball's `ThrownItemRenderer`,
    /// so `item/generated`'s ground transform lifts it 0.125 blocks too.
    #[test]
    fn a_flying_ice_ball_is_drawn_as_high_as_a_snowball() {
        let lifted = is_item_billboard(&ProjectileKind::IceBall);
        assert!(lifted, "an ice ball takes the thrown item billboard's lift");
        let at = glam::Vec3::Y * 100.0;
        let (lo, hi) = bounds(&thrown_item_quad(
            at,
            glam::Vec3::X,
            glam::Vec3::Y,
            1.0,
            lifted,
        ));
        assert_eq!((lo.y, hi.y), (99.875, 100.375));
    }

    #[test]
    fn thrown_item_billboard_does_not_flip_at_straight_up_or_down() {
        for yaw in [0.0f32, 37.5, 90.0, 180.0, -135.0] {
            for (edge, near) in [(-90.0f32, -89.9f32), (90.0, 89.9)] {
                let (right_edge, up_edge) = thrown_item_axes(CameraType::FirstPerson, yaw, edge);
                let (right_near, up_near) = thrown_item_axes(CameraType::FirstPerson, yaw, near);
                assert!(
                    right_edge.dot(right_near) > 0.99 && up_edge.dot(up_near) > 0.99,
                    "yaw {yaw}, pitch {edge}: {right_edge}/{up_edge} vs {right_near}/{up_near} at {near}"
                );
            }
        }
    }

    #[test]
    fn thrown_item_billboard_faces_the_front_camera() {
        // Camera.setup turns the front camera round (yaw + 180, -pitch): its
        // right is the player's left.
        let (right, up) = thrown_item_axes(CameraType::FirstPerson, 0.0, 0.0);
        assert!(right.abs_diff_eq(glam::Vec3::NEG_X, 1e-5), "{right}");
        assert!(up.abs_diff_eq(glam::Vec3::Y, 1e-5), "{up}");
        let (right, up) = thrown_item_axes(CameraType::ThirdPersonFront, 0.0, 0.0);
        assert!(right.abs_diff_eq(glam::Vec3::X, 1e-5), "{right}");
        assert!(up.abs_diff_eq(glam::Vec3::Y, 1e-5), "{up}");
        let (right, _) = thrown_item_axes(CameraType::ThirdPersonBack, 0.0, 0.0);
        assert!(right.abs_diff_eq(glam::Vec3::NEG_X, 1e-5), "{right}");
    }
}

/// Whether the killing blow's causing entity (`DamageSource.getEntity`) was a
/// mob, such as a tame wolf whose owner gets the kill credit.
fn killed_by_mob(m: &Mob) -> bool {
    m.last_damage
        .is_some_and(|(d, _)| matches!(d.attacker, Some(Who::Mob(_))))
}

/// `Animal.finalizeSpawnChildFromBreeding`'s player: the one who fed the
/// parent, or else the one who fed the partner (`getLoveCause`). `Some(None)`
/// is the host, `Some(Some(conn))` a guest. Both animals are spent.
/// `DyeColor.getMixedColor`: the colour of the crafting recipe that mixes
/// the two dyes, else one of the two picked at random.
fn dye_mix(
    context: &horizon_world::native_load_context::LoopContext,
    recipes: &Recipes,
    random: &mut impl RandomSource,
    a: u8,
    b: u8,
) -> u8 {
    if let Some(mixed) = dye_color_mix_in_recipes(context, recipes, a, b) {
        return mixed;
    }
    if random.next_boolean() { a } else { b }
}

/// `DyeColor.findColorMixInRecipes`: the dye colour a two-dye crafting recipe
/// makes, when its result carries a `minecraft:dye` component.
fn dye_color_mix_in_recipes(
    context: &horizon_world::native_load_context::LoopContext,
    recipes: &Recipes,
    a: u8,
    b: u8,
) -> Option<u8> {
    recipes.dye_color_mix(context, a, b)
}

fn breeding_credit(
    love_cause: &mut std::collections::HashMap<u32, Option<u32>>,
    parent: u32,
    partner: u32,
) -> Option<Option<u32>> {
    let from_parent = love_cause.remove(&parent);
    let from_partner = love_cause.remove(&partner);
    from_parent.or(from_partner)
}

#[cfg(test)]
mod mob_subscription_tests {
    #[test]
    #[ignore = "daily"]
    fn empty_mod_never_defers_taming_or_block_destruction() {
        use mod_api::{self, Hooks};
        struct Empty;
        #[mod_api::__subscriptions]
        impl Hooks for Empty {}
        let mods: mod_api::Mods = vec![mod_api::ModEntry::new("empty", Box::new(Empty))].into();
        mod_platform::testing::with_mods(mods, || {
            super::super::native_entity_refs::tests::with_game(|game| {
                let world = game.mob_world_base(&[]);
                assert!(!world.asks_animal_tame && !world.asks_living_destroy_block);
                let mut cancel = false;
                game.native_animal_tame(1, 1, 2, "minecraft:horse", &mut cancel);
                game.native_living_destroy_block(
                    2,
                    "minecraft:ravager",
                    [0; 3],
                    game.world.air,
                    &mut cancel,
                );
                let world = game.mob_world_base(&[]);
                assert!(!world.asks_animal_tame && !world.asks_living_destroy_block);
                assert!(!cancel);
            });
        });
    }
}

#[cfg(test)]
mod shulker_arrow_tests {
    use super::*;
    use horizon_client::arrows::{ArrowEvent, deflect_reverse};
    use horizon_core::random::{EntityRandom, LegacyRandom};

    /// `AbstractArrow.onHitEntity` after `hurtOrSimulate` fails and the target
    /// still takes a projectile's side effects: `deflect(REVERSE, …, 0.2)`,
    /// and no hit sound. A closed shulker's refusal is that miss
    /// (`shulker::tests`). An enderman's teleport is `Dodged`, not this.
    #[test]
    fn a_refused_arrow_reverses_without_a_hit_sound() {
        assert_eq!(arrow_miss(false), EntityHit::Refused);
        assert_eq!(arrow_miss(true), EntityHit::Dodged);

        let mut arrow = Projectile::new(
            ProjectileKind::Arrow {
                base_damage: 2.0,
                critical: false,
                effect: None,
            },
            Vec3::new(0.0, 1.0, 0.0),
            Some(Who::Player),
        )
        .with_entity_random(EntityRandom::own(LegacyRandom::new(7)));
        arrow.velocity = Vec3::new(3.0, -1.0, 2.0);
        arrow.yaw = 15.0;
        let mut oracle = LegacyRandom::new(7);
        let expect_yaw = 15.0 + 170.0 + oracle.next_float() * 20.0;
        let mut state = arrow.arrow.take().expect("an arrow");
        deflect_reverse(
            &mut arrow.velocity,
            &mut arrow.yaw,
            &mut state,
            &mut arrow.random.0,
        );
        // power 0.2, and REVERSE multiplies by -power * 0.5.
        assert!((arrow.velocity.x - -0.3).abs() < 1e-6);
        assert!((arrow.velocity.y - 0.1).abs() < 1e-6);
        assert!((arrow.velocity.z - -0.2).abs() < 1e-6);
        assert!((arrow.yaw - expect_yaw).abs() < 1e-4);
        assert!(!state.removed, "the reversed arrow stays in the world");
        assert!(
            state
                .events
                .iter()
                .all(|e| !matches!(e, ArrowEvent::Sound { .. })),
            "the deflect branch plays no hit sound"
        );
    }
}

#[cfg(test)]
mod armadillo_brush_tests;
#[cfg(test)]
mod breeding_tests;
#[cfg(test)]
mod entity_sound_source_tests;
#[cfg(test)]
mod love_mode_tests;
#[cfg(test)]
mod vehicle_cramming_tests;

#[cfg(test)]
mod projectile_batch_tests;

#[cfg(test)]
mod projectile_reach_tests;

#[cfg(test)]
mod breeze_random_tests {
    use super::*;

    #[test]
    #[ignore = "daily"]
    fn projectile_handle_pierce_level_changes_real_hits() {
        super::super::native_entity_refs::tests::with_game(|game| {
            game.options.dedicated = Some(Vec::new());
            let zombie = game
                .res
                .mob_types()
                .get("minecraft:zombie")
                .unwrap()
                .clone();
            for (id, x) in [(11, 1.0), (12, 2.0), (13, 3.0)] {
                game.mobs
                    .push(Mob::new(id, zombie.clone(), Vec3::new(x, 64.0, 0.0), 0.0));
            }
            let mut shot = Projectile::new(
                ProjectileKind::Arrow {
                    base_damage: 2.0,
                    critical: false,
                    effect: None,
                },
                Vec3::new(0.0, 64.5, 0.0),
                None,
            );
            shot.velocity = Vec3::new(4.0, 0.0, 0.0);
            game.add_projectile(shot);
            let id = game.creatures.projectiles[0].id;
            let handle = game.projectile(game.entity(id).unwrap()).unwrap();
            assert_eq!(handle.pierce_level(game), Ok(0));
            assert_eq!(handle.set_pierce_level(game, 1), Ok(()));
            let health: Vec<_> = game.mobs.iter().map(|m| m.health).collect();
            game.tick_projectiles().unwrap();
            assert!(game.mobs[0].health < health[0]);
            game.tick_projectiles().unwrap();
            assert!(game.mobs[1].health < health[1]);
            assert_eq!(game.mobs[2].health, health[2]);
        });
    }

    #[test]
    #[ignore = "daily"]
    fn breeze_deflection_does_not_draw_from_level_random() {
        super::super::native_entity_refs::tests::with_game(|game| {
            let breeze = game
                .res
                .mob_types()
                .get("minecraft:breeze")
                .unwrap()
                .clone();
            game.mobs
                .push(Mob::new(1, breeze, Vec3::new(0.0, 64.0, 0.0), 0.0));
            let mut projectile =
                Projectile::new(ProjectileKind::Snowball, Vec3::new(-2.0, 64.5, 0.0), None);
            projectile.velocity = Vec3::new(3.0, 0.0, 0.0);
            game.creatures.projectiles.push(projectile);
            let before = game.world.random.state();
            game.tick_projectiles().unwrap();
            assert!(game.creatures.projectiles[0].velocity.x < 0.0);
            assert_eq!(game.world.random.state(), before);
        });
    }

    #[test]
    #[ignore = "daily"]
    fn a_second_hit_on_the_same_breeze_neither_deflects_nor_hits() {
        super::super::native_entity_refs::tests::with_game(|game| {
            let breeze = game
                .res
                .mob_types()
                .get("minecraft:breeze")
                .unwrap()
                .clone();
            game.mobs
                .push(Mob::new(1, breeze, Vec3::new(0.0, 64.0, 0.0), 0.0));
            let mut projectile =
                Projectile::new(ProjectileKind::Snowball, Vec3::new(-2.0, 64.5, 0.0), None);
            projectile.velocity = Vec3::new(3.0, 0.0, 0.0);
            game.creatures.projectiles.push(projectile);
            game.tick_projectiles().unwrap();
            assert!(game.creatures.projectiles[0].velocity.x < 0.0);
            let health = game.mobs[0].health;
            // `Projectile.lastDeflectedBy` is that breeze: thrown at it
            // again, the snowball keeps its motion and does not break on it.
            game.creatures.projectiles.update(0, |p| {
                p.position = Vec3::new(-2.0, 64.5, 0.0);
                p.velocity = Vec3::new(3.0, 0.0, 0.0);
            });
            game.tick_projectiles().unwrap();
            assert_eq!(game.creatures.projectiles.len(), 1, "no onHit discard");
            assert!(
                game.creatures.projectiles[0].velocity.x > 0.0,
                "not deflected a second time"
            );
            assert_eq!(game.mobs[0].health, health);
        });
    }
}

#[cfg(test)]
mod damage_type_tests {
    use super::*;

    #[test]
    fn named_damage_keeps_its_registry_id_with_or_without_an_attacker() {
        let named = horizon_client::mobs::NamedDamage::new(
            "example:fan_fire",
            horizon_client::mobs::NamedDamage::IS_FIRE,
        );
        for attacker in [None, Some(Who::Mob(7)), Some(Who::Player)] {
            assert_eq!(
                source_damage_type(Damage {
                    kind: DamageKind::Named(named),
                    attacker,
                    from: None,
                    attacker_species: None,
                    direct: false,
                    direct_on_fire: false,
                }),
                "example:fan_fire"
            );
        }
    }

    /// `/damage <target> <amount> <type>`: the source's type is the one asked
    /// for, so `DamageSource.getMsgId` gives the type's own message key.
    #[test]
    fn the_damage_command_keeps_the_types_registry_id() {
        for ty in [
            "minecraft:arrow",
            "minecraft:trident",
            "minecraft:magic",
            "minecraft:dragon_breath",
        ] {
            assert_eq!(
                source_damage_type(Damage {
                    kind: Game::damage_kind(&catalog(), ty),
                    attacker: None,
                    from: None,
                    attacker_species: None,
                    direct: false,
                    direct_on_fire: false,
                }),
                ty
            );
        }
    }

    /// `DamageCommand.damage` uses `#no_knockback` for `dragon_breath`;
    /// `LivingEntity.hurtServer` still takes health without changing motion.
    #[test]
    fn dragon_breath_from_the_damage_command_leaves_motion_unchanged() {
        use crate::health::TestLevel;

        let catalog = catalog();
        let kind = cow_type();
        let mut level = TestLevel::new(0);
        let velocity = Vec3::new(0.6, 0.2, -0.4);
        for ty in ["dragon_breath", "minecraft:dragon_breath"] {
            for from in [None, Some([2.0, 0.0, 1.0])] {
                let mut mob = Mob::new(1, kind.clone(), Vec3::ZERO, 0.0);
                mob.velocity = velocity;
                assert!(mob.damage(
                    &mut level.level(),
                    2.0,
                    Damage {
                        kind: Game::damage_kind(&catalog, ty),
                        attacker: None,
                        from,
                        attacker_species: None,
                        direct: false,
                        direct_on_fire: false,
                    },
                ));
                assert_eq!(mob.health, 8.0, "the source still bypasses armor");
                assert_eq!(mob.velocity, velocity, "{ty}, from={from:?}");
            }
        }
        let mut control = Mob::new(2, kind, Vec3::ZERO, 0.0);
        control.velocity = velocity;
        assert!(control.damage(
            &mut level.level(),
            2.0,
            Damage::of(Game::damage_kind(&catalog, "minecraft:trident")),
        ));
        assert_ne!(control.velocity, velocity, "ordinary hits still knock back");
    }

    /// A cow's type with only what a hurt and a push read: armor enough to
    /// show a source that bypasses it.
    fn cow_type() -> std::sync::Arc<horizon_client::mobs::MobType> {
        use horizon_client::mobs::{Anim, Brain, MobType, Part};
        std::sync::Arc::new(MobType {
            shadow: None,
            id: "minecraft:cow".into(),
            species: Species::Cow,
            width: 0.9,
            height: 1.4,
            eye_height: 1.3,
            category: "creature".into(),
            max_health: 10.0,
            speed: 0.2,
            flying_speed: 0.02,
            attack_damage: 0.0,
            attack_knockback: 0.0,
            follow_range: 16.0,
            step_height: 0.6,
            armor: 20.0,
            armor_toughness: 0.0,
            knockback_resistance: 0.0,
            jump_strength: 0.42,
            spawn_reinforcements: 0.0,
            attributes: Default::default(),
            item_stack_limits: Default::default(),
            attribute_bounds: Default::default(),
            gravity: 0.08,
            safe_fall_distance: 3.0,
            fall_damage_multiplier: 1.0,
            water_efficiency: 0.0,
            water_slowdown: 0.8,
            air_speed: 0.02,
            baby_scale: 0.5,
            always_baby: false,
            experience_multiplier: 1.0,
            head_rot_speed: 10.0,
            max_head_x_rot: 40.0,
            max_head_y_rot: 75.0,
            ambient_interval: 80,
            flags: Default::default(),
            model: std::sync::Arc::new(Part {
                name: "root".into(),
                pose: [0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 1.0, 1.0, 1.0],
                polygons: Vec::new(),
                children: Vec::new(),
            }),
            layers: Default::default(),
            texture: String::new(),
            brain: Brain::Passive,
            anim: Anim::Humanoid { zombie_arms: false },
            sounds: [""; 3],
            sound_overrides: Default::default(),
            food: Default::default(),
            tempt: Default::default(),
            passenger_attachments: Vec::new(),
        })
    }

    /// A catalog with no damage types of its own: `/damage`'s native kinds
    /// need no registry entry.
    fn catalog() -> horizon_world::damage_source::Catalog {
        horizon_world::damage_source::Catalog::from_json(
            &serde_json::json!({"data_version": horizon_world::DATA_VERSION, "types": []}),
            &serde_json::json!({}),
        )
        .unwrap()
    }

    /// `DamageSources.explosion`: a blast with a causing entity is
    /// `player_explosion` whoever caused it, so an exploding creeper's too.
    #[test]
    fn a_creeper_blast_is_a_player_explosion() {
        let blast = |attacker| Damage {
            kind: DamageKind::Explosion,
            attacker,
            from: Some([0.0; 3]),
            attacker_species: None,
            direct: false,
            direct_on_fire: false,
        };
        let creeper = blast(Some(Who::Mob(7)));
        assert_eq!(source_damage_type(creeper), "minecraft:player_explosion");
        // No causing entity.
        assert_eq!(source_damage_type(blast(None)), "minecraft:explosion");
        // The other kinds do not ask.
        let bite = Damage {
            kind: DamageKind::MobAttack,
            ..creeper
        };
        assert_eq!(source_damage_type(bite), "minecraft:mob_attack");
    }
}

#[cfg(test)]
mod pearl_tests;

#[cfg(test)]
mod knockback_tests {
    use super::*;
    use horizon_client::health::{DamageHooks, DamageLevel};

    /// What the hook of these tests saw: the player, its source (as damage
    /// type, causing, direct) and the push.
    type Pushes = std::sync::Mutex<Vec<(i32, (String, i32, i32), Knock)>>;
    static PUSHES: Pushes = std::sync::Mutex::new(Vec::new());

    /// Sets the native knockback hook of these tests for players 9201 to 9203: it records the push, cancels
    /// 9201's and doubles 9202's strength and turns its direction around.
    fn hook(_: DamageLevel<'_>, pushed: Hurting<'_>, knock: &mut Knock) -> bool {
        let Hurting::Player(entity @ 9201..=9203, s) = pushed else {
            return false;
        };
        let source = (s.damage_type.to_owned(), s.causing, s.direct);
        PUSHES.lock().unwrap().push((entity, source, *knock));
        match entity {
            9201 => return true,
            9202 => {
                knock.strength *= 2.0;
                knock.z = -knock.z;
            }
            _ => {}
        }
        false
    }

    /// `LivingEntity.knockback` on a player: the hook runs before the
    /// knockback resistance and the motion changes; a mod's strength or
    /// direction pushes, a cancel pushes nothing, and without a mod in the way
    /// the push is vanilla's. Needs the prepared data in
    /// `.local/horizon-client/26.3`; skipped without it.
    #[test]
    fn the_native_knockback_hook_changes_or_cancels_a_players_push() {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../.local/horizon-client")
            .join(horizon_core::VANILLA_VERSION);
        if !root.join("movement-properties.nbt").exists() {
            return;
        }
        let assets = horizon_client::assets::Assets::load(&root).unwrap();
        let resources = horizon_client::motion::MotionResources::load(&root, &assets).unwrap();
        let hooks = DamageHooks {
            knockback: Some(hook),
            ..DamageHooks::NONE
        };
        let mut test_level = horizon_client::health::TestLevel::with_hooks(1, hooks);
        let hit = HurtSource {
            damage_type: "minecraft:player_attack",
            causing: 5,
            direct: 5,
            position: None,
        };
        let mut push = |entity, resistance: f64| {
            let mut p = horizon_client::motion::PlayerMotion::new(&resources, Vec3::ZERO).unwrap();
            p.entity_id = entity;
            p.ground.on_ground = true;
            if resistance != 0.0 {
                let attribute = "minecraft:knockback_resistance";
                let set = p.set_modifier(attribute, "horizon:test", resistance, "add_value", true);
                set.unwrap();
            }
            knockback::apply_player_knockback(
                &mut p,
                &mut test_level.level(),
                0.4,
                (0.0, 3.0),
                hit,
                false,
            );
            (p.velocity.x, p.velocity.y, p.velocity.z)
        };
        // No mod in the way: vanilla's push, away from z = 3.
        assert_eq!(push(9200, 0.0), (0.0, 0.4, -0.4));
        // Canceled: no motion. The hook saw the push and the hit.
        assert_eq!(push(9201, 0.0), (0.0, 0.0, 0.0));
        let made = Knock {
            strength: 0.4,
            x: 0.0,
            z: 3.0,
        };
        let named = ("minecraft:player_attack".to_owned(), 5, 5);
        let seen = |entity| -> Vec<_> {
            let seen = PUSHES.lock().unwrap();
            seen.iter().filter(|p| p.0 == entity).cloned().collect()
        };
        assert_eq!(seen(9201), [(9201, named, made)]);
        // Twice the strength, direction turned around.
        assert_eq!(push(9202, 0.0), (0.0, 0.4, 0.8));
        // Before the resistance (`LivingKnockBackEvent`): a 0.5 resistance still hands the hook
        // the raw strength, and the push that follows is halved.
        assert_eq!(push(9203, 0.5), (0.0, 0.2, -0.2));
        assert_eq!(seen(9203)[0].2.strength, 0.4);
    }
}

#[cfg(test)]
mod dye_mix_tests {
    use super::*;

    /// `DyeColor.getMixedColor` for the offspring a sheep, wolf or cat breed
    /// gets: the colour of the crafting recipe that mixes its parents' two
    /// dyes (vanilla's `crafting_shapeless` rows: red + yellow makes orange,
    /// blue + green cyan, blue + red purple), and a pair no recipe mixes
    /// keeps one of the two.
    #[test]
    fn two_dyes_mix_by_their_crafting_recipe() {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../.local/horizon-client")
            .join(horizon_core::VANILLA_VERSION);
        if !root.join("data/minecraft/recipe").is_dir() {
            return;
        }
        let registry = horizon_world::level::data::load_registry(&root).unwrap();
        let facts = crate::blocks::BlockFacts::load(&root, &registry).unwrap();
        let overlay = horizon_world::loot::PackOverlay::NONE;
        let defaults = horizon_world::item_defaults::read(&root).unwrap();
        let items =
            crate::items::Items::load(&root, &registry, &facts, &overlay, &defaults).unwrap();
        let recipes =
            Recipes::load(&root, &items, &overlay, &crate::game::test_server_load()).unwrap();
        let dye = |name: &str| {
            u8::try_from(
                horizon_client::mobs::render::DYE_NAMES
                    .iter()
                    .position(|n| *n == name)
                    .unwrap_or_else(|| panic!("{name} is not a dye colour")),
            )
            .unwrap()
        };
        let lc = crate::game::test_server_load()
            .loop_context(horizon_world::native_load_context::LoopSide::Server, []);
        let mut random = horizon_core::random::LegacyRandom::new(1);
        for (first, second, mixed) in [
            ("red", "yellow", "orange"),
            ("blue", "green", "cyan"),
            ("blue", "red", "purple"),
            ("green", "white", "lime"),
        ] {
            let (a, b, made) = (dye(first), dye(second), dye(mixed));
            assert_eq!(
                dye_color_mix_in_recipes(&lc, &recipes, a, b),
                Some(made),
                "{first} + {second} makes {mixed}"
            );
            // The recipe answers, so the coin never has to.
            assert_eq!(dye_mix(&lc, &recipes, &mut random, a, b), made);
        }
        // Two dyes that no recipe mixes keep one of the two colours.
        let (orange, cyan) = (dye("orange"), dye("cyan"));
        assert_eq!(dye_color_mix_in_recipes(&lc, &recipes, orange, cyan), None);
        let kept = dye_mix(&lc, &recipes, &mut random, orange, cyan);
        assert!(kept == orange || kept == cyan, "kept {kept}");
    }
}

impl horizon_client::arrows::OwnerLookup for Game<'_> {
    fn non_player_entity(&self, uuid: [i32; 4]) -> bool {
        self.non_player_owner(Some(uuid)).is_some()
    }
}

#[cfg(test)]
mod conversion_subscriber_tests {
    use super::*;
    use mod_api::{self, Hooks, LivingConversionPostEvent, ModEntry, ServerHost};
    use std::sync::Mutex;

    #[test]
    #[ignore = "daily"]
    fn post_only_listener_is_subscribed_without_a_pre_listener() {
        struct DefaultMod;
        #[mod_api::__subscriptions]
        impl Hooks for DefaultMod {}
        struct PostOnly(Arc<Mutex<Vec<(u32, u32)>>>);
        #[mod_api::__subscriptions]
        impl Hooks for PostOnly {
            fn living_conversion_post(
                &self,
                _: &mut dyn ServerHost,
                event: &mut LivingConversionPostEvent<'_>,
            ) {
                assert_eq!(event.kind, "minecraft:zombie");
                assert_eq!(event.converted_kind, "minecraft:drowned");
                self.0.lock().unwrap().push((event.entity, event.converted));
            }
        }
        let seen = Arc::new(Mutex::new(Vec::new()));
        let mods = vec![
            ModEntry::new("default", Box::new(DefaultMod)),
            ModEntry::new("post", Box::new(PostOnly(seen.clone()))),
        ]
        .into();
        mod_platform::testing::with_mods(mods, || {
            super::super::native_entity_refs::tests::with_game(|game| {
                let zombie = game
                    .res
                    .mob_types()
                    .get("minecraft:zombie")
                    .unwrap()
                    .clone();
                for _ in 0..2 {
                    game.next_entity += 1;
                    let from = Mob::new(
                        game.next_entity,
                        zombie.clone(),
                        Vec3::new(0.5, 64.0, 0.5),
                        0.0,
                    );
                    let converted = game
                        .convert_to(
                            &from,
                            "minecraft:drowned",
                            horizon_client::mobs::conversion::Params::KEEP_ALL,
                            false,
                            |_, _| {},
                        )
                        .unwrap();
                    let events = seen.lock().unwrap();
                    assert_eq!(events.last(), Some(&(from.id, converted)));
                }
                assert!(!mod_api::__private::listened(
                    mod_api::HookId::LivingConversionPre
                ));
                assert_eq!(seen.lock().unwrap().len(), 2);
            });
        });
    }
}

#[cfg(test)]
mod living_drops_tests {
    use super::*;
    use mod_api::ServerHost;

    #[test]
    fn a_projectile_blow_has_no_known_direct_entity_and_a_melee_one_is_its_causer() {
        let arrow = death_hurt_source("minecraft:arrow", 7);
        assert_eq!((arrow.causing, arrow.direct), (7, 0));
        let melee = death_hurt_source("minecraft:mob_attack", 7);
        assert_eq!((melee.causing, melee.direct), (7, 7));
        let none = death_hurt_source("minecraft:generic", 0);
        assert_eq!((none.causing, none.direct), (0, 0));
    }

    /// `LivingDropsEvent` hears a copper golem's preserved equipment with the
    /// rest of its drops and can cancel it, and an armor stand's break
    /// fires it with an empty list.
    #[test]
    #[ignore = "daily"]
    fn the_golems_preserved_equipment_and_a_broken_stand_reach_living_drops() {
        use mod_api::{self, Flow, Hooks, LivingDropsEvent};
        use std::sync::{
            Mutex,
            atomic::{AtomicBool, Ordering},
        };
        struct Observer(Arc<Mutex<Vec<String>>>, Arc<AtomicBool>);
        #[mod_api::__subscriptions]
        impl Hooks for Observer {
            fn living_drops(
                &self,
                _: &mut dyn ServerHost,
                event: &mut LivingDropsEvent<'_>,
            ) -> Flow {
                let items: Vec<_> = event
                    .drops
                    .iter()
                    .map(|d| {
                        mod_api::__private::item_key_id(d.stack.item())
                            .unwrap()
                            .to_string()
                    })
                    .collect();
                self.0.lock().unwrap().push(format!(
                    "{} {:?} {} {}",
                    event.kind, items, event.source.damage_type, event.recently_hit
                ));
                if self.1.load(Ordering::SeqCst) {
                    Flow::Cancel
                } else {
                    Flow::Continue
                }
            }
        }
        let seen = Arc::new(Mutex::new(Vec::new()));
        let cancel = Arc::new(AtomicBool::new(false));
        let mods: mod_api::Mods = Arc::from(vec![mod_api::ModEntry::new(
            "living-drops-observer",
            Box::new(Observer(seen.clone(), cancel.clone())),
        )]);
        mod_platform::testing::with_mods(mods, || {
            super::super::native_entity_refs::tests::with_game(|game| {
                game.load_server_loot();
                let golem_type = game
                    .res
                    .mob_types()
                    .get("minecraft:copper_golem")
                    .unwrap()
                    .clone();
                let spawn_golem = |game: &mut Game<'_>| {
                    game.next_entity += 1;
                    let mut golem = Mob::new(
                        game.next_entity,
                        golem_type.clone(),
                        Vec3::new(0.5, 64.0, 0.5),
                        0.0,
                    );
                    horizon_client::mobs::transport_items::set_held(
                        &mut golem,
                        Some(ItemStack::new("minecraft:diamond", 1)),
                    );
                    // `TransportItemsBetweenContainers.pickUpItems`:
                    // `setGuaranteedDrop(MAINHAND)`, so the held stack is preserved.
                    horizon_client::mobs::finalize::set_drop_chance(
                        &mut golem,
                        horizon_items::equipment::MAINHAND,
                        2.0,
                    );
                    golem.health = 0.0;
                    golem
                };
                let golem = spawn_golem(game);
                game.mobs.push(golem.clone());
                game.mob_died(&golem);
                // The preserved stack comes last in the list the mods hear.
                assert!(
                    seen.lock().unwrap()[0].starts_with("minecraft:copper_golem [")
                        && seen.lock().unwrap()[0]
                            .ends_with("\"minecraft:diamond\"] minecraft:generic false")
                );
                let dropped = game.dropped.len();
                assert!(dropped >= 1);
                // A canceled list drops nothing, the preserved stack included.
                cancel.store(true, Ordering::SeqCst);
                let golem = spawn_golem(game);
                game.mob_died(&golem);
                assert_eq!(game.dropped.len(), dropped);
                // An armor stand that breaks fires it with nothing in the list.
                game.armor_stands
                    .push(horizon_client::entities::ArmorStand::new(
                        9000,
                        Vec3::new(4.5, 64.0, 4.5),
                        0.0,
                    ));
                game.break_armor_stand_by_anything(0, "minecraft:player_explosion", 12);
                let seen = seen.lock().unwrap();
                assert_eq!(
                    seen.last().unwrap(),
                    "minecraft:armor_stand [] minecraft:player_explosion false"
                );
            });
        });
    }
}

#[cfg(test)]
mod cat_gift_loot_tests {
    use super::*;

    /// `CatRelaxOnOwnerGoal.giveMorningGift` drops through
    /// `LivingEntity.dropFromGiftLootTable`: the gift is rolled from the
    /// `cat_morning_gift` table's declared random sequence (the level random
    /// is not drawn from, and the sequence stream advances to hold the roll).
    #[test]
    #[ignore = "daily"]
    fn a_cats_morning_gift_is_rolled_from_the_tables_random_sequence() {
        use horizon_world::loot::EntityLootParams;
        super::super::native_entity_refs::tests::with_game(|game| {
            game.load_server_loot();
            let loot = game.server_loot.get().unwrap().clone();
            let table = "minecraft:gameplay/cat_morning_gift";
            let sequence = loot
                .random_sequence(table)
                .expect("the vanilla table declares its random sequence")
                .to_owned();
            assert!(loot.has_table(table));
            let cat_type = game.res.mob_types().get("minecraft:cat").unwrap().clone();
            game.next_entity += 1;
            let cat_id = game.next_entity;
            let cat = Mob::new(cat_id, cat_type, Vec3::new(0.5, 64.0, 0.5), 0.0);
            let params = EntityLootParams {
                this: game.mob_loot_entity(&cat),
                ..EntityLootParams::default()
            };
            game.mobs.push(cat);
            game.level.seed = 2077;
            game.world.random.set_seed(2077);
            game.rand_sequences = Default::default();
            // The gift the sequence stream gives from its start.
            let mut fresh = crate::random_sequences::RandomSequences::default();
            let expected: Vec<String> = loot
                .roll_entity(table, fresh.get(&sequence, 2077), &params)
                .iter()
                .filter(|s| !s.is_empty())
                .map(|s| s.item.clone())
                .collect();
            assert!(!expected.is_empty(), "the gift table rolls an item");
            let mut level_random = game.world.random.clone();
            let dropped_before = game.dropped.len();
            game.handle_mob_events(vec![MobEvent::DropGift {
                mob: cat_id,
                table,
                at: [0.5, 64.0, 0.5],
            }])
            .unwrap();
            assert_eq!(
                game.world.random.next_long(),
                level_random.next_long(),
                "the gift roll does not draw from the level random"
            );
            assert!(
                game.rand_sequences.ids().iter().any(|id| id == &sequence),
                "the table's sequence stream was drawn from"
            );
            let dropped: Vec<String> = game.dropped[dropped_before..]
                .iter()
                .map(|d| d.stack.item.to_string())
                .collect();
            assert_eq!(dropped, expected);
        });
    }
}

#[cfg(test)]
mod armor_destroy_tests;

#[cfg(test)]
mod mob_break_tests;

#[cfg(test)]
mod conversion_tag_tests {
    use crate::game::commands::Target;
    use horizon_core::nbt::Tag;

    #[test]
    #[ignore = "daily"]
    fn converted_mobs_keep_command_tags_at_the_new_id_and_on_save() {
        let root = std::path::PathBuf::from(std::env::var_os("HORIZON_TEST_RESOURCES").unwrap());
        let mut resources = None;
        let mut game = crate::game::game_tests::tests::loaded_game(
            &mut resources,
            root,
            crate::game::execution_role::ExecutionRole::IntegratedServer,
        );
        game.build_registries();
        for (number, (from, to)) in [
            ("husk", "zombie"),
            ("zombie", "drowned"),
            ("skeleton", "stray"),
        ]
        .into_iter()
        .enumerate()
        {
            let uuid = [10374, 1, 0, number as i32];
            // `Entity.tags` is a HashSet: they come back in its order.
            let order = horizon_client::fastutil_order::hash_set_order(["subject", from], |s| {
                horizon_client::fastutil_order::java_hash(s)
            });
            let tags = Tag::List(order.iter().map(|&t| Tag::String(t.into())).collect());
            let raw = Tag::compound([
                (
                    "id",
                    Tag::String(format!("minecraft:{from}").as_str().into()),
                ),
                ("UUID", Tag::IntArray(uuid.to_vec())),
                (
                    "Pos",
                    Tag::List(vec![
                        Tag::Double(0.5_f64.to_bits()),
                        Tag::Double(70.0_f64.to_bits()),
                        Tag::Double(0.5_f64.to_bits()),
                    ]),
                ),
                ("NoAI", Tag::Byte(1)),
                ("NoGravity", Tag::Byte(1)),
                ("Tags", tags.clone()),
                ("horizon:old_entity_only", Tag::Byte(1)),
            ]);
            let old_id = game.load_mob(raw, None).unwrap();
            assert_eq!(game.tags_of(Target::Mob(old_id)), order);
            let source = game.mobs.iter().find(|m| m.id == old_id).unwrap().clone();
            let new_id = game
                .convert_to(
                    &source,
                    &format!("minecraft:{to}"),
                    horizon_client::mobs::conversion::Params::KEEP_ALL,
                    false,
                    |_, _| {},
                )
                .unwrap();
            assert_ne!(old_id, new_id);
            assert_eq!(
                game.tags_of(Target::Mob(new_id)),
                order,
                "converted ID must keep tags"
            );
            let index = game.mobs.iter().position(|m| m.id == new_id).unwrap();
            let saved = game.mob_tree_nbt(index);
            assert_eq!(saved.get("Tags"), Some(&tags));
            assert_eq!(
                horizon_client::entity_nbt::kind(&saved).as_deref(),
                Some(format!("minecraft:{to}").as_str())
            );
            assert_ne!(horizon_client::entity_nbt::uuid(&saved), Some(uuid));
            assert!(saved.get("horizon:old_entity_only").is_none());
            game.mobs.remove(index);
            let reloaded = game.load_mob(saved, None).unwrap();
            assert_eq!(game.tags_of(Target::Mob(reloaded)), order);
        }
    }
}

#[cfg(test)]
mod pickable_projectile_tests {
    use super::{pickable_projectile_hit, pickable_projectile_hitboxes};
    use horizon_client::mobs::Who;
    use horizon_client::projectiles::{Hit, Projectile, ProjectileKind, ProjectileWorld};
    use horizon_core::geometry::{Aabb, Vec3};

    /// Open air with nothing in it but `.0`.
    struct Open(Vec<(Who, Aabb)>);
    impl ProjectileWorld for Open {
        fn clip(&self, _: Vec3, _: Vec3) -> Option<(Vec3, [i32; 3], [i32; 3])> {
            None
        }
        fn in_water(&self, _: Aabb) -> bool {
            false
        }
        fn targets(&self) -> &[(Who, Aabb)] {
            &self.0
        }
    }

    fn members(names: &[&str]) -> std::collections::HashSet<String> {
        names.iter().map(|n| (*n).to_owned()).collect()
    }

    /// Which of `list` another projectile (the one at 0) can strike.
    fn struck(list: &[Projectile], redirectable: &std::collections::HashSet<String>) -> Vec<usize> {
        let alive = vec![true; list.len()];
        pickable_projectile_hitboxes(list, &alive, 0, redirectable)
            .iter()
            .map(|(who, _)| match who {
                Who::Mob(id) => pickable_projectile_hit(*id).expect("a pickable projectile id"),
                Who::Player => panic!("not a projectile"),
            })
            .collect()
    }

    /// `Projectile.isPickable` is `#minecraft:redirectable_projectile`: a ghast's
    /// fireball is in it, as both wind charges are, so another projectile's hit
    /// test can strike it. A blaze's small fireball is not, and a projectile
    /// that is stuck is no target.
    #[test]
    fn a_ghast_fireball_is_pickable_like_a_wind_charge() {
        let at = Vec3::new(0.0, 100.0, 0.0);
        let fired = |kind| Projectile::fireball(kind, at, None, [1.0, 0.0, 0.0]);
        let mut stuck = fired(ProjectileKind::LargeFireball { power: 1 });
        stuck.stuck = true;
        let list = vec![
            Projectile::new(ProjectileKind::EnderPearl, at, Some(Who::Player)),
            fired(ProjectileKind::LargeFireball { power: 1 }),
            fired(ProjectileKind::WindCharge),
            fired(ProjectileKind::BreezeWindCharge),
            fired(ProjectileKind::SmallFireball),
            stuck,
        ];
        let vanilla = members(&[
            "minecraft:fireball",
            "minecraft:wind_charge",
            "minecraft:breeze_wind_charge",
        ]);
        assert_eq!(struck(&list, &vanilla), vec![1, 2, 3]);
        // A pack's tag decides: with the wind charges dropped and an arrow
        // added, only the fireball and the arrow are struck.
        let mut list = list;
        list.push(Projectile::new(
            ProjectileKind::Arrow {
                base_damage: 2.0,
                critical: false,
                effect: None,
            },
            at,
            None,
        ));
        let packed = members(&["minecraft:arrow", "minecraft:fireball"]);
        assert_eq!(struck(&list, &packed), vec![1, 6]);
    }

    /// `Ghast.hurtServer`: only a direct `LargeFireball` hit from a player
    /// reflects (1000 damage); a player's small fireball deals ordinary
    /// fire damage, which the ghast's fire immunity refuses.
    #[test]
    #[ignore = "daily"]
    fn a_player_small_fireball_does_not_insta_kill_a_ghast() {
        use horizon_client::mobs::Mob;

        crate::game::native_entity_refs::tests::with_game(|game| {
            let kind = game.res.mob_types().get("minecraft:ghast").unwrap().clone();
            let at = Vec3::new(0.5, 64.0, 0.5);
            game.mobs.push(Mob::new(9001, kind, at, 0.0));
            let health = game.mobs[0].health;
            let ball = Projectile::fireball(
                ProjectileKind::SmallFireball,
                Vec3::new(0.5, 64.0, 3.5),
                Some(Who::Player),
                [0.0, 0.0, -1.0],
            );
            game.projectile_hit(
                &ball,
                Hit::Entity {
                    who: Who::Mob(9001),
                    at,
                },
            )
            .unwrap();
            let ghast = &game.mobs[0];
            assert!(ghast.alive(), "the ghast still lives");
            assert_eq!(ghast.health, health, "the small fireball was refused");
        });
    }

    /// A pearl thrown through a ghast's fireball strikes it (`Projectile.onHit`
    /// then turns the fireball), where it used to fly on through.
    #[test]
    fn a_pearl_thrown_through_a_ghast_fireball_strikes_it() {
        let mut pearl = Projectile::new(
            ProjectileKind::EnderPearl,
            Vec3::new(0.0, 100.0, 0.0),
            Some(Who::Player),
        );
        pearl.velocity = Vec3::new(1.5, 0.0, 0.0);
        let fireball = Projectile::fireball(
            ProjectileKind::LargeFireball { power: 1 },
            Vec3::new(1.0, 99.5, 0.0),
            None,
            [0.0, 0.0, 1.0],
        );
        let list = vec![pearl, fireball];
        let alive = vec![true; list.len()];
        let vanilla = members(&["minecraft:fireball"]);
        let world = Open(pickable_projectile_hitboxes(&list, &alive, 0, &vanilla));
        let mut pearl = list[0].clone();
        let (keep, hit) = pearl.tick(&world);
        assert!(!keep, "the pearl is spent on the hit");
        match hit {
            Hit::Entity {
                who: Who::Mob(id), ..
            } => assert_eq!(
                pickable_projectile_hit(id),
                Some(1),
                "it struck the fireball"
            ),
            other => panic!("the pearl flew through the fireball: {other:?}"),
        }
    }
}

#[cfg(test)]
mod mob_milk_hook_tests;
#[cfg(test)]
mod mob_pearl_hook_tests;

#[cfg(test)]
mod projectile_spawn_rotation_tests;

#[cfg(test)]
mod breeding_orb_tests;

#[cfg(test)]
mod shooter_border_tests;

#[cfg(test)]
mod enchanted_block_loot_breaker_tests {
    use super::super::native_entity_refs::tests::with_game;
    use super::{MobEvent, Projectile, ProjectileKind};
    use horizon_core::geometry::Vec3;
    use mod_api::{EnchantedBlockLootEvent, Hooks, LevelHost, ModEntry};
    use mod_platform::testing::with_mods;
    use std::sync::{Arc, Mutex};

    const POS: [i32; 3] = [1, 64, 1];

    /// Records the entity of every read.
    struct Heard(Arc<Mutex<Vec<Option<u32>>>>);
    #[mod_api::__subscriptions]
    impl Hooks for Heard {
        fn enchanted_block_loot(&self, _: &dyn LevelHost, event: &mut EnchantedBlockLootEvent<'_>) {
            self.0.lock().unwrap().push(event.entity.map(|e| e.id()));
        }
    }

    fn place(game: &mut super::Game<'_>, block: &str) {
        let state = game.pack.assets.registry.default_state(block).unwrap();
        game.world.set(POS[0], POS[1], POS[2], state).unwrap();
    }
    fn projectile(kind: ProjectileKind, id: u32) -> Projectile {
        let mut projectile = Projectile::new(kind, Vec3::ZERO, None);
        projectile.id = id;
        projectile
    }

    /// `destroyBlock(pos, true, entity)` reaches the listener as `getEntity`:
    /// the projectile on a chorus flower or a decorated pot, the villager or
    /// ravager on a crop. A speleothem's `destroyBlock(pos, true)` names
    /// nobody. Vanilla's tables for those three read no level, so a data pack
    /// makes them read one.
    #[test]
    #[ignore = "daily"]
    fn the_entity_destroy_block_names_reaches_the_listener() {
        let root = std::env::temp_dir().join(format!("block-loot-{}", std::process::id()));
        let dir = root.join("data/minecraft/loot_table/blocks");
        std::fs::create_dir_all(&dir).unwrap();
        let table = r#"{"pools":[{"rolls":1,"conditions":[{"type":"minecraft:table_bonus",
            "enchantment":"minecraft:fortune","chances":[1.0]}],
            "entries":[{"type":"minecraft:item","name":"minecraft:stick"}]}]}"#;
        for block in [
            "chorus_flower",
            "decorated_pot",
            "pointed_dripstone",
            "wheat",
        ] {
            std::fs::write(dir.join(format!("{block}.json")), table).unwrap();
        }
        let tables =
            horizon_world::loot::shared_tables(&root, &horizon_world::loot::PackOverlay::NONE)
                .unwrap();
        let _ = std::fs::remove_dir_all(&root);
        with_game(|game| {
            game.options.dedicated = Some(Vec::new());
            game.world
                .chunks
                .insert((0, 0), Arc::new(horizon_client::chunk::Chunk::empty(0, 0)));
            let mut items = game.items().clone();
            items.set_loot_tables(tables);
            game.server_items = Some(Arc::new(items));
            let heard = Arc::new(Mutex::new(Vec::new()));
            let mods = vec![ModEntry::new("breaker", Box::new(Heard(heard.clone())))].into();
            with_mods(mods, || {
                let take = || std::mem::take(&mut *heard.lock().unwrap());

                place(game, "minecraft:chorus_flower");
                game.projectile_breaks_block(&projectile(ProjectileKind::Snowball, 77), POS);
                assert_eq!(take(), [Some(77)]);

                place(game, "minecraft:decorated_pot");
                game.projectile_breaks_block(&projectile(ProjectileKind::Egg, 78), POS);
                assert_eq!(take(), [Some(78)]);

                place(game, "minecraft:pointed_dripstone");
                let mut trident = projectile(ProjectileKind::Trident { critical: false }, 79);
                trident.arrow.as_mut().unwrap().hit_speed = 1.0;
                game.projectile_breaks_block(&trident, POS);
                assert_eq!(take(), [None]);

                place(game, "minecraft:wheat");
                let harvest = MobEvent::BreakBlock {
                    pos: POS,
                    drop: true,
                    by: None,
                    breaker: Some(80),
                };
                game.handle_mob_events(vec![harvest]).unwrap();
                assert_eq!(take(), [Some(80)]);
            });
        });
    }
}

#[cfg(test)]
#[path = "rabbit_colour_tests.rs"]
mod rabbit_colour_tests;

#[cfg(test)]
mod chorus_projectile_drop_tests;

#[cfg(test)]
mod projectile_hit_effect_tests;

#[cfg(test)]
mod hurting_projectile_discard_tests;

#[cfg(test)]
mod shulker_bullet_impact_tests;

#[cfg(test)]
mod loaded_arrow_shot_tests;

#[cfg(test)]
mod projectile_nbt_predicate_tests;

#[cfg(test)]
mod loaded_mob_arrow_permission_tests {
    use super::*;
    use crate::game::native_entity_refs::tests::with_game;
    use horizon_client::{entity_nbt, save};
    use horizon_core::nbt::Tag;

    fn parse(text: &str) -> Tag {
        let (tag, used) = horizon_core::nbt::parse_snbt(text).unwrap();
        assert_eq!(used, text.len());
        tag
    }

    #[test]
    #[ignore = "daily"]
    fn loaded_mob_arrow_predicate_survives_model_and_controls_actual_block_hit() {
        with_game(|game| {
            game.build_registries();
            game.set_allow_commands(true);
            game.block_ticks
                .add_empty_chunk(BlockPos::new(0, 0, 0).chunk())
                .unwrap();
            // Supply the synthetic chunk before forceload's synchronous load barrier.
            game.world.chunks.insert(
                (0, 0),
                std::sync::Arc::new(horizon_client::chunk::Chunk::empty(0, 0)),
            );
            assert!(game.run_command("forceload add 0 0"));
            assert!(game.run_command("fill 0 199 0 15 199 15 stone"));
            assert!(game.world.loaded(3, 1));
            assert!(
                game.ui
                    .rules
                    .bool_at(horizon_client::gamerules::vanilla::PROJECTILES_CAN_BREAK_BLOCKS)
            );
            assert!(
                game.ui
                    .rules
                    .bool_at(horizon_client::gamerules::vanilla::BLOCK_DROPS)
            );
            assert!(game.run_command(
                "summon pig 14.5 200 14.5 {UUID:[I;197,0,0,1],NoAI:1b,NoGravity:1b,Health:10f}"
            ));
            let owner = game
                .mobs
                .iter()
                .find(|m| game.persist.uuid_of(m.id) == Some([197, 0, 0, 1]))
                .unwrap()
                .id;
            assert_eq!(
                game.mobs.iter().find(|m| m.id == owner).unwrap().health,
                10.0
            );
            let clock = game.world.game_time;
            let expected = parse("{blocks:\"minecraft:chorus_flower\"}");
            let stale = parse("{can_break:{blocks:\"minecraft:stone\"},marker:37}");
            let mut missing = Vec::new();
            for (n, predicate, griefing, breaks) in [
                (1, Some("chorus_flower"), true, true),
                (2, Some("stone"), true, true),
                (3, None, true, true),
                (4, Some("chorus_flower"), false, false),
                (5, Some("stone"), false, false),
                (6, None, false, false),
            ] {
                let x = if n <= 3 { 3 } else { 11 };
                let z = 1 + 4 * ((n - 1) % 3);
                if game
                    .ui
                    .rules
                    .bool_at(horizon_client::gamerules::vanilla::MOB_GRIEFING)
                    != griefing
                {
                    assert!(game.run_command(&format!("gamerule mob_griefing {griefing}")));
                }
                assert_eq!(
                    game.ui
                        .rules
                        .bool_at(horizon_client::gamerules::vanilla::MOB_GRIEFING),
                    griefing
                );
                assert!(game.run_command(&format!("setblock {x} 199 {z} end_stone")));
                assert!(game.run_command(&format!("setblock {x} 200 {z} chorus_flower[age=0]")));
                let field = predicate.map_or(String::new(), |p| {
                    format!(",can_break:{{blocks:\"minecraft:{p}\"}}")
                });
                assert!(game.run_command(&format!("summon arrow {} 200.5 {} {{UUID:[I;197,0,{n},2],NoGravity:1b,HasBeenShot:1b,Motion:[2d,0d,0d],Owner:[I;197,0,0,1],item:{{id:\"minecraft:arrow\",count:1}}{field}}}", f64::from(x)-1.5, f64::from(z)+0.5)));
                let p = game
                    .creatures
                    .projectiles
                    .iter()
                    .find(|p| game.persist.uuid_of(p.id) == Some([197, 0, n, 2]))
                    .unwrap()
                    .clone();
                assert_eq!(p.owner_uuid, Some([197, 0, 0, 1]));
                assert_eq!(
                    p.owner,
                    Some(Who::Mob(owner)),
                    "actual resolved loaded Mob, not raw Owner alone"
                );
                assert!(matches!(p.kind, ProjectileKind::Arrow { .. }));
                assert!(p.no_gravity);
                assert_eq!(p.velocity, Vec3::new(2.0, 0.0, 0.0));
                assert!(!p.arrow.as_ref().unwrap().in_ground);
                game.persist.raw.remove(&p.id);
                for (route, raw) in [("no-raw", None), ("stale-raw", Some(&stale))] {
                    let saved =
                        entity_nbt::arrow_to_nbt(&p, [197, 0, n, 2], p.owner_uuid, None, raw)
                            .unwrap();
                    let want = predicate.map(|id| parse(&format!("{{blocks:\"minecraft:{id}\"}}")));
                    if saved.get("can_break") != want.as_ref() {
                        missing.push(format!(
                            "{n} cloned loaded model {route}: {:?} != {want:?}",
                            saved.get("can_break")
                        ));
                    }
                    if raw.is_some() {
                        assert_eq!(save::number(saved.get("marker")), Some(37));
                    }
                }
                if n == 1 {
                    assert_eq!(game.persist.uuid_of(p.id), Some([197, 0, n, 2]));
                    // The expected value is the actual admitted input, never an injected model field.
                    assert_eq!(expected, parse("{blocks:\"minecraft:chorus_flower\"}"));
                }
                let drops_before = game.dropped.len();
                game.tick_projectiles().unwrap();
                let after = game
                    .creatures
                    .projectiles
                    .iter()
                    .find(|a| a.id == p.id)
                    .unwrap();
                assert!(
                    after.arrow.as_ref().unwrap().in_ground,
                    "actual air-to-ground block collision"
                );
                let block = &*game.res.facts().get(game.world.block(x, 200, z)).name;
                let want = if breaks {
                    "minecraft:air"
                } else {
                    "minecraft:chorus_flower"
                };
                if block != want {
                    missing.push(format!("{n} actual hit block {block} != {want}"));
                }
                let dropped: Vec<_> = game
                    .dropped
                    .iter()
                    .skip(drops_before)
                    .map(|e| (&*e.stack.item, e.stack.count, e.position, e.velocity))
                    .collect();
                println!("actual collision {n}: block={block}, unfiltered new drops={dropped:?}");
                if !breaks {
                    assert!(dropped.is_empty(), "denied hits cannot create drops");
                }
            }
            assert!(game.run_command("setblock 13 200 12 dirt"));
            let before = game.dropped.len();
            game.destroy_block_dropping([13, 200, 12]).unwrap();
            assert_eq!(
                &*game.res.facts().get(game.world.block(13, 200, 12)).name,
                "minecraft:air"
            );
            let direct: Vec<_> = game.dropped.iter().skip(before).collect();
            assert_eq!(
                direct.len(),
                1,
                "independent actual destruction/drop callback"
            );
            assert_eq!(&*direct[0].stack.item, "minecraft:dirt");
            assert_eq!(direct[0].stack.count, 1);
            assert_eq!(
                game.world.game_time, clock,
                "one projectile step per scene; no fabricated world ticks"
            );
            assert!(
                missing.is_empty(),
                "actual loaded Mob arrow model/permission mismatches: {missing:?}"
            );
        });
    }

    /// `Projectile.ownerCanBreakBlock` is the base class's, not an arrow's: a
    /// mob's snowball breaks the chorus flower under `mob_griefing`, whatever
    /// its `can_break`, and a matching one doesn't help with griefing off.
    #[test]
    #[ignore = "daily"]
    fn loaded_mob_snowball_predicate_controls_actual_block_hit() {
        let parse = |text: &str| horizon_core::nbt::parse_snbt(text).unwrap().0;
        with_game(|game| {
            game.build_registries();
            game.set_allow_commands(true);
            game.block_ticks
                .add_empty_chunk(BlockPos::new(0, 0, 0).chunk())
                .unwrap();
            game.world.chunks.insert(
                (0, 0),
                std::sync::Arc::new(horizon_client::chunk::Chunk::empty(0, 0)),
            );
            assert!(game.run_command("forceload add 0 0"));
            assert!(game.run_command("fill 0 199 0 15 199 15 stone"));
            assert!(game.world.loaded(3, 1));
            assert!(
                game.ui
                    .rules
                    .bool_at(horizon_client::gamerules::vanilla::PROJECTILES_CAN_BREAK_BLOCKS)
            );
            assert!(game.run_command(
                "summon pig 14.5 200 14.5 {UUID:[I;197,0,0,1],NoAI:1b,NoGravity:1b,Health:10f}"
            ));
            let owner = game
                .mobs
                .iter()
                .find(|m| game.persist.uuid_of(m.id) == Some([197, 0, 0, 1]))
                .unwrap()
                .id;
            for (n, predicate, griefing, breaks) in [
                (1, "chorus_flower", true, true),
                (2, "stone", true, true),
                (3, "chorus_flower", false, false),
            ] {
                let x = if n <= 2 { 3 } else { 11 };
                let z = 1 + 4 * ((n - 1) % 3);
                if game
                    .ui
                    .rules
                    .bool_at(horizon_client::gamerules::vanilla::MOB_GRIEFING)
                    != griefing
                {
                    assert!(game.run_command(&format!("gamerule mob_griefing {griefing}")));
                }
                assert!(game.run_command(&format!("setblock {x} 199 {z} end_stone")));
                assert!(game.run_command(&format!("setblock {x} 200 {z} chorus_flower[age=0]")));
                assert!(game.run_command(&format!(
                    "summon snowball {} 200.5 {} {{UUID:[I;197,0,{n},2],NoGravity:1b,Motion:[2d,0d,0d],Owner:[I;197,0,0,1],can_break:{{blocks:\"minecraft:{predicate}\"}}}}",
                    f64::from(x) - 1.5,
                    f64::from(z) + 0.5
                )));
                let p = game
                    .creatures
                    .projectiles
                    .iter()
                    .find(|p| game.persist.uuid_of(p.id) == Some([197, 0, n, 2]))
                    .unwrap()
                    .clone();
                assert_eq!(
                    p.owner,
                    Some(Who::Mob(owner)),
                    "snowball {n} resolved Mob owner"
                );
                assert_eq!(
                    p.can_break,
                    Some(parse(&format!("{{blocks:\"minecraft:{predicate}\"}}"))),
                    "snowball {n} loaded predicate"
                );
                game.tick_projectiles().unwrap();
                let block = &*game.res.facts().get(game.world.block(x, 200, z)).name;
                assert_eq!(
                    block,
                    if breaks {
                        "minecraft:air"
                    } else {
                        "minecraft:chorus_flower"
                    },
                    "snowball {n} predicate={predicate} griefing={griefing}"
                );
            }
            // The same base-class predicate arm for an Adventure player
            // owner: `Player.mayBreak` refuses adventure mode unless the
            // projectile's own `can_break` matches the block. Summoned
            // first (commands run as the survival host), then the mode
            // switches for the one tick that strikes all three flowers.
            assert!(game.run_command("gamerule mob_griefing true"));
            let player = game.acting_player_uuid();
            let mut adventure_cases = Vec::new();
            for (n, predicate, breaks) in [
                (11, Some("chorus_flower"), true),
                (12, Some("stone"), false),
                (13, None, false),
            ] {
                // Fresh columns: the mob cases above already set (and, for
                // (11, 9), left) their supports, and a no-change `setblock`
                // reports failure.
                let x = 7;
                let z = 1 + 4 * ((n - 11) % 3);
                assert!(game.run_command(&format!("setblock {x} 199 {z} end_stone")));
                assert!(game.run_command(&format!("setblock {x} 200 {z} chorus_flower[age=0]")));
                let field = predicate.map_or(String::new(), |p| {
                    format!(",can_break:{{blocks:\"minecraft:{p}\"}}")
                });
                assert!(game.run_command(&format!(
                    "summon snowball {} 200.5 {} {{UUID:[I;197,0,{n},2],NoGravity:1b,Motion:[2d,0d,0d],Owner:[I;{},{},{},{}]{field}}}",
                    f64::from(x) - 1.5,
                    f64::from(z) + 0.5,
                    player[0],
                    player[1],
                    player[2],
                    player[3]
                )));
                let p = game
                    .creatures
                    .projectiles
                    .iter()
                    .find(|p| game.persist.uuid_of(p.id) == Some([197, 0, n, 2]))
                    .unwrap()
                    .clone();
                assert_eq!(p.owner, Some(Who::Player), "snowball {n} player owner");
                assert_eq!(
                    p.can_break,
                    predicate.map(|id| parse(&format!("{{blocks:\"minecraft:{id}\"}}"))),
                    "snowball {n} loaded predicate"
                );
                adventure_cases.push((n, predicate, breaks, x, z));
            }
            game.set_mode(horizon_client::command::args::GameMode::Adventure);
            game.tick_projectiles().unwrap();
            for (n, predicate, breaks, x, z) in adventure_cases {
                let block = &*game.res.facts().get(game.world.block(x, 200, z)).name;
                assert_eq!(
                    block,
                    if breaks {
                        "minecraft:air"
                    } else {
                        "minecraft:chorus_flower"
                    },
                    "adventure snowball {n} predicate={predicate:?}"
                );
            }
        });
    }
}

#[cfg(test)]
mod projectile_can_break_tests {
    use super::super::native_entity_refs::tests::with_game;
    use super::{Game, Projectile, ProjectileKind};
    use horizon_client::command::args::GameMode;
    use horizon_client::mobs::Who;
    use horizon_core::geometry::Vec3;

    const POS: [i32; 3] = [1, 64, 1];

    fn place(game: &mut Game<'_>, block: &str) {
        let state = game.pack.assets.registry.default_state(block).unwrap();
        game.world.set(POS[0], POS[1], POS[2], state).unwrap();
    }
    fn block(game: &Game<'_>) -> String {
        (*game
            .res
            .facts()
            .get(game.world.block(POS[0], POS[1], POS[2]))
            .name)
            .to_owned()
    }
    fn predicate(block: &str) -> horizon_core::nbt::Tag {
        horizon_core::nbt::parse_snbt(&format!("{{blocks:\"minecraft:{block}\"}}"))
            .unwrap()
            .0
    }
    fn shot(kind: ProjectileKind, owner: Who, id: u32) -> Projectile {
        let mut p = Projectile::new(kind, Vec3::ZERO, Some(owner));
        p.id = id;
        p
    }

    /// `Projectile.mayBreak`/`ownerCanBreakBlock`: a mob's snowball breaks by
    /// mob_griefing alone, an adventure player's only where its `can_break`
    /// matches, and a survival player's arrow anywhere.
    #[test]
    #[ignore = "daily"]
    fn stored_can_break_gates_mob_and_adventure_projectiles() {
        with_game(|game| {
            assert!(
                game.ui
                    .rules
                    .bool_at(horizon_client::gamerules::vanilla::MOB_GRIEFING),
                "mob_griefing defaults on, as vanilla's"
            );
            game.world.chunks.insert(
                (0, 0),
                std::sync::Arc::new(horizon_client::chunk::Chunk::empty(0, 0)),
            );
            // A mob's snowball: mob_griefing decides, whatever its predicate.
            let mut thrown = shot(ProjectileKind::Snowball, Who::Mob(77), 3);
            for allowed in [
                Some(predicate("chorus_flower")),
                Some(predicate("stone")),
                None,
            ] {
                thrown.can_break = allowed;
                for (griefing, left) in [
                    ("false", "minecraft:chorus_flower"),
                    ("true", "minecraft:air"),
                ] {
                    assert!(game.ui.rules.set_string("mob_griefing", griefing));
                    place(game, "minecraft:chorus_flower");
                    game.projectile_breaks_block(&thrown, POS);
                    assert_eq!(block(game), left);
                }
            }
            // An adventure player's: matching predicate breaks, otherwise not.
            game.set_mode(GameMode::Adventure);
            place(game, "minecraft:chorus_flower");
            let mut snowball = shot(ProjectileKind::Snowball, Who::Player, 1);
            snowball.can_break = Some(predicate("chorus_flower"));
            game.projectile_breaks_block(&snowball, POS);
            assert_eq!(block(game), "minecraft:air");
            for wrong in [Some(predicate("stone")), None] {
                place(game, "minecraft:chorus_flower");
                snowball.can_break = wrong;
                game.projectile_breaks_block(&snowball, POS);
                assert_eq!(block(game), "minecraft:chorus_flower");
            }
            // A supported list entry matches independently of an unsupported
            // sibling; an unsupported entry never matches on its own.
            let unsupported_stone =
                horizon_core::nbt::parse_snbt("{blocks:\"minecraft:stone\",nbt:{x:1}}")
                    .unwrap()
                    .0;
            let unsupported_chorus =
                horizon_core::nbt::parse_snbt("{blocks:\"minecraft:chorus_flower\",nbt:{x:1}}")
                    .unwrap()
                    .0;
            snowball.can_break = Some(horizon_core::nbt::Tag::List(vec![
                predicate("chorus_flower"),
                unsupported_stone,
            ]));
            place(game, "minecraft:chorus_flower");
            game.projectile_breaks_block(&snowball, POS);
            assert_eq!(block(game), "minecraft:air");
            for denied in [
                horizon_core::nbt::Tag::List(vec![unsupported_chorus.clone()]),
                horizon_core::nbt::Tag::List(vec![predicate("stone"), unsupported_chorus]),
            ] {
                place(game, "minecraft:chorus_flower");
                snowball.can_break = Some(denied);
                game.projectile_breaks_block(&snowball, POS);
                assert_eq!(block(game), "minecraft:chorus_flower");
            }
            // Their arrow: the same gate.
            let mut arrow = shot(
                ProjectileKind::Arrow {
                    base_damage: 2.0,
                    critical: false,
                    effect: None,
                },
                Who::Player,
                2,
            );
            arrow.can_break = Some(predicate("chorus_flower"));
            place(game, "minecraft:chorus_flower");
            game.projectile_breaks_block(&arrow, POS);
            assert_eq!(block(game), "minecraft:air");
            arrow.can_break = None;
            place(game, "minecraft:chorus_flower");
            game.projectile_breaks_block(&arrow, POS);
            assert_eq!(block(game), "minecraft:chorus_flower");
            // A survival player's arrow needs no predicate, as before.
            game.set_mode(GameMode::Survival);
            game.projectile_breaks_block(&arrow, POS);
            assert_eq!(block(game), "minecraft:air");
        });
    }

    /// Chunk save (`Game::save_projectile`): when the live projectile carries
    /// no predicate (a saved one rejected on load), the loaded compound's
    /// raw overlay must not resurrect it; vanilla writes `can_break` only
    /// when non-null.
    #[test]
    #[ignore = "daily"]
    fn chunk_save_does_not_resurrect_a_dropped_can_break() {
        with_game(|game| {
            game.world.chunks.insert(
                (0, 0),
                std::sync::Arc::new(horizon_client::chunk::Chunk::empty(0, 0)),
            );
            let mut arrow = shot(
                ProjectileKind::Arrow {
                    base_damage: 2.0,
                    critical: false,
                    effect: None,
                },
                Who::Mob(77),
                42,
            );
            arrow.position = Vec3::new(1.0, 200.0, 1.0);
            game.creatures.projectiles.push(arrow);
            let raw = horizon_core::nbt::parse_snbt(
                "{id:\"minecraft:arrow\",Pos:[1d,200d,1d],can_break:{blocks:\"minecraft:chorus_flower\"}}",
            )
            .unwrap()
            .0;
            game.persist.raw.insert(42, raw);
            let keys = std::collections::HashSet::from([(0, 0)]);
            let (_, saved) = game.save_projectile(0, &keys).unwrap();
            assert!(
                saved.get("can_break").is_none(),
                "a dropped can_break must not be resurrected by the raw overlay: {saved:?}"
            );
        });
    }
}

#[cfg(test)]
mod h169_glide_travel_tests;

/// `ServerLevel.getCurrentDifficultyAt` in `world`: the difficulty, the
/// overworld clock's `clock_total` (`Level.getOverworldClockTime`, shared by
/// every level as in vanilla, not this level's own `day_time`), and the
/// inhabited time and moon of the chunk at `at` (both 0 when it isn't
/// loaded). `moon` is the sampled `visual/moon_phase` brightness
/// (`ServerLevel.getMoonBrightness`) where the caller could sample it; a lane
/// without the game passes None and the dimension's moon timeline at the
/// overworld clock answers instead.
pub(in crate::game) fn local_difficulty_in(
    world: &horizon_client::world::World,
    dimension: &horizon_world::dimension_type::DimensionFacts,
    at: [f64; 3],
    clock_total: i64,
    moon: Option<f32>,
) -> spawning::LocalDifficulty {
    use horizon_world::food::Difficulty;
    let base = match world.health_rules.difficulty {
        Difficulty::Peaceful => 0,
        Difficulty::Easy => 1,
        Difficulty::Normal => 2,
        Difficulty::Hard => 3,
    };
    let key = ((at[0].floor() as i32) >> 4, (at[2].floor() as i32) >> 4);
    let (inhabited, moon) = if world.chunks.contains_key(&key) {
        (
            world.inhabited.get(&key).copied().unwrap_or(0),
            moon.unwrap_or_else(|| dimension.moon_brightness(clock_total)),
        )
    } else {
        (0, 0.0)
    };
    spawning::LocalDifficulty::new(base, clock_total, inhabited, moon)
}
#[cfg(test)]
#[path = "../../entities/tests/leash_without_item_criterion_tests.rs"]
mod leash_without_item_criterion_tests;

#[cfg(test)]
#[path = "../../entities/tests/leash_without_item_postbaseline_controls.rs"]
mod leash_without_item_postbaseline_controls;

#[cfg(test)]
#[path = "../tests/revenge_home_tests.rs"]
mod revenge_home_tests;

mod knockback;

#[cfg(test)]
mod death_loot_context_tests;

#[cfg(test)]
mod breeding_heart_tests;

#[cfg(feature = "upstream-parallel-mobs")]
#[path = "../../creatures/mob_group.rs"]
mod mob_group;

#[cfg(feature = "upstream-parallel-mobs")]
#[path = "../../creatures/mob_islands.rs"]
mod mob_islands;

#[cfg(feature = "upstream-parallel-mobs")]
#[path = "../../creatures/prep.rs"]
pub(in crate::game) mod prep;

#[cfg(test)]
#[path = "frame_projectile_tests.rs"]
mod frame_projectile_tests;
