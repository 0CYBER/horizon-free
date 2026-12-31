//! Fishing: `FishingRodItem.use` (cast / reel in), the `FishingHook` (flight,
//! bobbing, lure and bite timers, open water, hooking mobs, retrieving the
//! `gameplay/fishing` loot) and `FishingHookRenderer` (bobber and line).

pub mod remote;
pub mod render;
pub mod server;

use crate::boats::Boat;
use crate::dim::Dim;
use crate::entity_base::EntityBaseState;
use crate::minecarts::Minecart;
use crate::tnt::PrimedTnt;
use horizon_client::advancements::EntityView;
use horizon_client::blocks::BlockFacts;
use horizon_client::chunk::Chunk;
use horizon_client::entities::{ArmorStand, ItemEntity};
use horizon_client::items::{ItemStack, Items};
use horizon_client::lan::entity::States;
use horizon_client::mobs::{Mob, Who};
use horizon_client::motion::PlayerMotion;
use horizon_client::particles::ParticleType;
use horizon_client::projectiles::Hit;
use horizon_client::random_source;
use horizon_client::world::World;
use horizon_core::{
    geometry::{Aabb, Vec3, trig},
    nbt::Tag,
    position::BlockPos,
    random::{EntityRandom, LegacyRandom, LevelRandom, RandomSource},
};
use horizon_protocol::entity_data::{Value, serializer};
use horizon_world::{
    block_collision::BlockCollisionRegistry,
    loot::{LootData, LootPlace},
    native_load_context::LoopContext,
    registry::BlockRegistry,
};
use std::sync::Arc;

pub use remote::{
    clear_remote_hooks, client_hook_step, fishing_bobbing_reference, fishing_fallback_reference,
    fishing_tick_reference, hook_block_hit, hook_border_stop, lan_hook_states, remote_hook_data,
    remote_hook_event, remote_hook_motion, remove_remote_hook, spawn_remote_hook, step_npc_hook,
    tick_remote_hooks, unload_fishing_hooks,
};
pub use render::{
    bobber_quad_vertices, first_person_rod_hand, fishing_line_segments, remote_hook_hand,
    rod_hand_offset,
};
pub use server::{
    calculate_open_water, can_cast_rod, cast_rod, catching_fish, fishing_owner, holds_rod,
    hook_nbt, hook_root_vehicle, hook_status, hook_tree_near, hooks_status, is_rod,
    local_fishing_hook, main_hand_rod, open_water_type, retrieve_hook_extracted,
    tick_fishing_extracted, use_fishing_rod, water_block, water_height,
};

/// The slot follows the angler through guest turns. Its resident owner stays
/// in the level where the hook was cast, until the slot is emptied.
pub fn hook_in(slot: &horizon_client::join_seq::ResidentSlot<Hook>, dim: Dim) -> Option<&Hook> {
    let hook = slot.as_ref()?;
    slot.resident_location()
        .is_none_or(|at| at.owner.dimension == dim.key())
        .then_some(hook)
}

/// The table a catch rolls where no mod's fishing medium names one.
pub const FISHING_TABLE: &str = "minecraft:gameplay/fishing";

/// Resolve the loot table a catch rolls against the currently loaded loot data:
/// the medium's table if it still exists, otherwise the vanilla fishing table.
pub fn catch_loot_table<'a>(loot: &LootData, medium: Option<&'a HookMedium>) -> &'a str {
    medium
        .and_then(|m| m.loot_table.as_deref())
        .filter(|table| loot.has_table(table))
        .unwrap_or(FISHING_TABLE)
}

/// `FishingHook.retrieve`: the table's named random sequence, or the level
/// random when a datapack table does not name one.
pub fn fishing_loot(
    loot: &LootData,
    table: &str,
    sequences: &mut horizon_client::random_sequences::RandomSequences,
    level_random: &mut LevelRandom,
    world_seed: i64,
    luck: f32,
    biome: Option<&str>,
    open_water: bool,
) -> Vec<horizon_world::loot::LootStack> {
    match loot.random_sequence(table) {
        Some(sequence) => loot.roll(
            table,
            sequences.get(sequence, world_seed),
            luck,
            biome,
            Some(open_water),
        ),
        None => loot.roll(table, level_random, luck, biome, Some(open_water)),
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum State {
    Flying,
    Bobbing,
    Hooked(u32),
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum EntityCollision {
    Hooked,
    Deflected { first: bool },
}

pub struct Hook {
    pub uuid: [i32; 4],
    pub attachment_lifetime: horizon_mod_runtime::attachments::AttachmentLifetime,
    pub join: horizon_client::join_seq::JoinSeq,
    pub caster: Option<u32>,
    pub caster_generation: horizon_client::join_seq::JoinSeq,
    /// Its entity id, which a server's players track it under.
    pub id: u32,
    pub position: Vec3,
    pub previous: Vec3,
    pub velocity: Vec3,
    pub state: State,
    /// `Projectile.leftOwner`: set once the bobber has cleared the angler's
    /// vehicle tree, which it may hit from then on.
    pub left_owner: bool,
    pub last_deflected_by: Option<u32>,
    pub needs_sync: bool,
    pub tick_count: i32,
    pub life: i32,
    pub on_ground: bool,
    pub nibble: i32,
    pub time_until_lured: i32,
    pub time_until_hooked: i32,
    pub fish_angle: f32,
    pub out_of_water: i32,
    pub open_water: bool,
    pub luck: i32,
    pub lure: i32,
    /// The fishing medium it last floated in outside water (`native_fishing_medium`): the
    /// table its catch rolls and the wait it draws. None in water.
    pub medium: Option<HookMedium>,
    /// The position a server's update put it heading for.
    pub lerp: HookLerp,
    pub base: EntityBaseState,
    pub random: EntityRandom,
}

/// What a hook keeps of the mod's fishing medium it floats in.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct HookMedium {
    pub loot_table: Option<String>,
    pub lure_ticks: Option<(i32, i32)>,
}

/// The medium a mod answered, when the hook is in it: in the block of its
/// surface or below, as a hook is in water anywhere in a water block.
pub fn inside_medium(
    position: Vec3,
    medium: Option<mod_api::FishingMedium>,
) -> Option<mod_api::FishingMedium> {
    medium.filter(|m| m.surface.is_finite() && position.y < m.surface.floor() + 1.0)
}

/// How high a medium's surface lifts a hook in block `block_y`: the top of that block at
/// most, as a water block does, so a hook far below rises a block at a time.
pub fn lifting_surface(medium: &mod_api::FishingMedium, block_y: i32) -> f64 {
    medium.surface.min(f64::from(block_y) + 1.0)
}

/// `catchingFish`'s wait for a fish: vanilla's 100 to 600 ticks, or a medium's
/// own range, less the rod's Lure.
pub fn lure_wait(random: &mut EntityRandom, range: Option<(i32, i32)>, lure: i32) -> i32 {
    match range {
        None => 100 + random.next_int_bound(501).unwrap_or(0) - lure,
        Some((min, max)) => {
            let min = min.max(1);
            let max = max.max(min);
            min + random.next_int_bound(max - min + 1).unwrap_or(0) - lure
        }
    }
}

/// A player a hook can catch (`canHitEntity`): their entity id, which
/// guest they are (none: the host) and their box.
pub struct HookTarget {
    pub id: u32,
    pub conn: Option<u32>,
    pub bounds: Aabb,
}

pub const SIZE: f64 = 0.25;

pub fn bounds(p: Vec3) -> Aabb {
    let h = SIZE / 2.0;
    Aabb::new(
        Vec3::new(p.x - h, p.y, p.z - h),
        Vec3::new(p.x + h, p.y + SIZE, p.z + h),
    )
}

pub fn segment_entry(start: Vec3, end: Vec3, bounds: Aabb) -> Option<f64> {
    let min = bounds.min_position();
    let max = bounds.max_position();
    let start = [start.x, start.y, start.z];
    let min = [min.x, min.y, min.z];
    let max = [max.x, max.y, max.z];
    if (0..3).all(|axis| start[axis] >= min[axis] && start[axis] < max[axis]) {
        return None;
    }
    let delta = [end.x - start[0], end.y - start[1], end.z - start[2]];
    let mut entry: f64 = 0.0;
    let mut exit: f64 = 1.0;
    for axis in 0..3 {
        if delta[axis] == 0.0 {
            if start[axis] < min[axis] || start[axis] > max[axis] {
                return None;
            }
            continue;
        }
        let a = (min[axis] - start[axis]) / delta[axis];
        let b = (max[axis] - start[axis]) / delta[axis];
        entry = entry.max(a.min(b));
        exit = exit.min(a.max(b));
        if entry > exit {
            return None;
        }
    }
    (entry <= 1.0 && exit >= 0.0).then_some(entry)
}

/// `ProjectileUtil.computeMargin`: the fishing hook's target-box margin grows
/// to 0.3 blocks over its first eight ticks.
pub fn entity_hit_margin(tick_count: i32) -> f64 {
    f64::from((tick_count - 2).clamp(0, 6)) / 20.0
}

pub fn first_entity_hit(
    start: Vec3,
    end: Vec3,
    margin: f64,
    targets: impl IntoIterator<Item = (u32, Aabb)>,
) -> Option<(u32, Vec3)> {
    let mut hit = None;
    let mut hit_at = f64::INFINITY;
    for (id, target_bounds) in targets {
        if let Some(at) = segment_entry(
            start,
            end,
            target_bounds.inflate(Vec3::new(margin, margin, margin)),
        ) && at < hit_at
        {
            hit = Some((
                id,
                Vec3::new(
                    start.x + (end.x - start.x) * at,
                    start.y + (end.y - start.y) * at,
                    start.z + (end.z - start.z) * at,
                ),
            ));
            hit_at = at;
        }
    }
    hit
}

pub fn pull_item(item: &mut ItemEntity, delta: Vec3) {
    item.velocity = item.velocity.add_vector(delta);
    // The change is made outside ItemEntity::tick, so its velocity comparison
    // cannot request the immediate motion update for tracking clients.
    item.needs_sync = true;
}

/// `FishingHook.pullEntity`: add a tenth of the vector from the hook to its owner.
/// The entity event `FishingHook.retrieve` broadcasts when it pulls what the
/// hook holds (`handleEntityEvent` runs `pullEntity` on the client).
pub const HOOK_PULL_EVENT: i8 = 31;

pub fn pull_hooked(velocity: Vec3, hook: Vec3, owner: Vec3) -> Vec3 {
    Vec3::new(
        velocity.x + (owner.x - hook.x) * 0.1,
        velocity.y + (owner.y - hook.y) * 0.1,
        velocity.z + (owner.z - hook.z) * 0.1,
    )
}

/// Minecarts a hook can catch.
pub fn minecart_hook_targets<'a>(
    carts: impl Iterator<Item = &'a Minecart> + 'a,
    shares_root: impl Fn((u32, Option<u32>)) -> bool + 'a,
) -> impl Iterator<Item = (u32, Aabb)> + 'a {
    carts
        .filter(move |c| !shares_root((c.id, None)))
        .map(|c| (c.id, c.bounds()))
}

horizon_mod_runtime::impl_attachment_lifetime!(Hook);

impl horizon_client::join_seq::Joined for Hook {
    fn join_seq(&self) -> horizon_client::join_seq::JoinSeq {
        self.join
    }
    fn set_join_seq(&mut self, join: horizon_client::join_seq::JoinSeq) {
        self.join = join;
    }
}

impl Hook {
    /// Construct the hook with the rod's effect bonuses and the
    /// angler's aim.
    pub fn cast(
        id: u32,
        eye: Vec3,
        place: &LootPlace,
        rotation: (f32, f32),
        enchantments: &horizon_items::enchant::Enchantments,
        rod: &ItemStack,
        level_random: &mut LevelRandom,
        entity_random: &mut EntityRandom,
    ) -> Self {
        let ctx = horizon_items::enchant::EffectContext {
            this: Some("minecraft:player"),
            origin: place.origin,
            place: Some(place),
            ..Default::default()
        };
        let lure = (enchantments
            .modify_entity_value(
                rod,
                "minecraft:fishing_time_reduction",
                &ctx,
                level_random,
                entity_random,
                0.0,
            )
            .max(0.0)
            * 20.0) as i32;
        let luck = (enchantments.modify_entity_value(
            rod,
            "minecraft:fishing_luck_bonus",
            &ctx,
            level_random,
            entity_random,
            0.0,
        ) as i32)
            .max(0);
        let (y_sin, y_cos, dir_y) = cast_direction(rotation.0, rotation.1);
        let start = Vec3::new(
            eye.x - f64::from(y_sin) * 0.3,
            eye.y,
            eye.z - f64::from(y_cos) * 0.3,
        );
        let mut random = EntityRandom::own(random_source::entity());
        let uuid = horizon_client::save::insecure_uuid(&mut random);
        let _synchronized = random_source::create();
        let v = cast_velocity(y_sin, y_cos, dir_y, &mut random);
        Self {
            uuid,
            attachment_lifetime: Default::default(),
            join: horizon_client::join_seq::JoinSeq::UNJOINED,
            caster: None,
            caster_generation: horizon_client::join_seq::JoinSeq::UNJOINED,
            id,
            position: start,
            previous: start,
            velocity: v,
            state: State::Flying,
            left_owner: false,
            last_deflected_by: None,
            needs_sync: false,
            tick_count: 0,
            life: 0,
            on_ground: false,
            nibble: 0,
            time_until_lured: 0,
            time_until_hooked: 0,
            fish_angle: 0.0,
            out_of_water: 0,
            open_water: true,
            luck,
            lure,
            medium: None,
            lerp: HookLerp::default(),
            base: Default::default(),
            random,
        }
    }

    pub fn hit_entity(&mut self, id: u32, deflects: bool) -> EntityCollision {
        if deflects {
            let first = self.last_deflected_by != Some(id);
            if first {
                self.velocity = self.velocity.scale(-0.5);
                self.last_deflected_by = Some(id);
                self.needs_sync = true;
            }
            return EntityCollision::Deflected { first };
        }
        self.state = State::Hooked(id);
        self.velocity = Vec3::ZERO;
        EntityCollision::Hooked
    }

    /// The world border's branch of `Projectile.hitTargetOrDeflectSelf`
    /// (`FishingHook.shouldBounceOnWorldBorder`).
    pub fn border_bounce(&mut self) {
        let (velocity, _) =
            horizon_client::projectiles::border_bounce(self.velocity, &mut self.random);
        self.velocity = velocity;
        self.needs_sync = true;
    }

    pub fn bounds(&self) -> Aabb {
        bounds(self.position)
    }

    /// `FishingHook.tick` returns before `applyEffectsFromBlocks` while it
    /// holds an entity.
    pub fn applies_block_effects(&self) -> bool {
        !matches!(self.state, State::Hooked(_))
    }

    /// `FishingHook.catchingFish`: the nibble timer, and DATA_BITING's plunge
    /// (`onSyncedDataUpdated` runs on the server too).
    pub fn trigger_bite(&mut self, game_time: i64) {
        self.nibble = 20 + self.random.next_int_bound(21).unwrap_or(0);
        self.velocity.y = bite_impulse(&mut synchronized_random(self.uuid, game_time));
    }

    pub fn id(&self) -> u32 {
        self.id
    }

    /// `FishingHook.getHookedIn`, by entity id.
    pub fn hooked_in(&self) -> Option<u32> {
        match self.state {
            State::Hooked(id) => Some(id),
            _ => None,
        }
    }

    /// `FishingHook.isOpenWaterFishing`.
    pub fn open_water(&self) -> bool {
        self.open_water
    }

    pub fn set_hooked_in(&mut self, id: u32) {
        self.state = State::Hooked(id);
    }

    /// A server's update of this client's own hook (`handleMoveEntity` also
    /// sets `onGround`).
    pub fn move_to(&mut self, target: [f64; 3], on_ground: bool) {
        self.on_ground = resting(self.on_ground, self.position, target, on_ground);
        self.lerp.start(target);
    }

    /// This client's own hook as its server tracks it: drawn, never ticked here.
    pub fn remote(id: u32, at: Vec3, uuid: [i32; 4]) -> Self {
        let mut random = random_source::entity();
        let _local_uuid = horizon_client::save::insecure_uuid(&mut random);
        let _synchronized = random_source::create();
        Self {
            uuid,
            attachment_lifetime: Default::default(),
            join: horizon_client::join_seq::JoinSeq::UNJOINED,
            caster: None,
            caster_generation: horizon_client::join_seq::JoinSeq::UNJOINED,
            id,
            position: at,
            previous: at,
            velocity: Vec3::ZERO,
            state: State::Flying,
            left_owner: false,
            last_deflected_by: None,
            needs_sync: false,
            tick_count: 0,
            life: 0,
            on_ground: false,
            nibble: 0,
            time_until_lured: 0,
            time_until_hooked: 0,
            fish_angle: 0.0,
            out_of_water: 0,
            open_water: true,
            luck: 0,
            lure: 0,
            medium: None,
            lerp: HookLerp::default(),
            base: Default::default(),
            random: EntityRandom::own(random),
        }
    }

    /// `FishingHook`'s entity for the players tracking it.
    pub fn track(&self, owner: i32, out: &mut States) {
        let p = self.position;
        let e = out.add(
            self.id as i32,
            horizon_client::lan::playerdata::ints_uuid(self.uuid),
            "minecraft:fishing_bobber",
        );
        e.position = [p.x, p.y, p.z];
        e.velocity = [self.velocity.x, self.velocity.y, self.velocity.z];
        e.on_ground = self.on_ground;
        e.needs_sync = self.needs_sync;
        e.data = owner;
        if let State::Hooked(id) = self.state {
            e.meta.push((8, serializer::INT, Value::Int(id as i32 + 1)));
        }
        if self.nibble > 0 {
            e.meta.push((9, serializer::BOOLEAN, Value::Bool(true)));
        }
    }
}

/// `FishingHook.syncronizedRandom`, reseeded every tick from the hook's UUID and the game
/// time so the server and its clients draw alike.
pub fn synchronized_random(uuid: [i32; 4], game_time: i64) -> LegacyRandom {
    let least = (i64::from(uuid[2]) << 32) | i64::from(uuid[3] as u32);
    LegacyRandom::new(least ^ game_time)
}

/// `FishingHook.onSyncedDataUpdated` on DATA_BITING: the downward plunge,
/// `-0.4F * Mth.nextFloat(syncronizedRandom, 0.6F, 1.0F)`, in float as vanilla.
pub fn bite_impulse(r: &mut impl RandomSource) -> f64 {
    f64::from(-0.4f32 * (r.next_float() * (1.0f32 - 0.6f32) + 0.6f32))
}

/// `FishingHook` constructor's three independent triangle draws.
pub fn cast_velocity(y_sin: f32, y_cos: f32, dir_y: f32, random: &mut EntityRandom) -> Vec3 {
    let v = Vec3::new(f64::from(-y_sin), f64::from(dir_y), f64::from(-y_cos));
    let len = (v.x * v.x + v.y * v.y + v.z * v.z).sqrt();
    Vec3::new(
        v.x * (0.6 / len + random.triangle(0.5, 0.0103365)),
        v.y * (0.6 / len + random.triangle(0.5, 0.0103365)),
        v.z * (0.6 / len + random.triangle(0.5, 0.0103365)),
    )
}

/// `FishingHook.onHitBlock`: `getDeltaMovement().normalize().scale(hit.distanceTo(this))`.
pub fn rebound(velocity: Vec3, hit: Vec3, at: Vec3) -> Vec3 {
    velocity.normalize().scale(hit.distance_squared(at))
}

/// `FishingHook(Player, Level, int, int)`: `(ySin, yCos, y)` of the cast direction, using
/// `Mth.sin`/`Mth.cos` (the 65536-entry table), so straight down gives `xCos == -0.0`, y `-5`.
pub fn cast_direction(yaw: f32, pitch: f32) -> (f32, f32, f32) {
    let ya = f64::from(-yaw * trig::DEG_TO_RAD - std::f32::consts::PI);
    let pa = f64::from(-pitch * trig::DEG_TO_RAD);
    let (y_sin, y_cos) = (trig::sin(ya), trig::cos(ya));
    let (x_cos, x_sin) = (-trig::cos(pa), trig::sin(pa));
    (y_sin, y_cos, (-(x_sin / x_cos)).clamp(-5.0, 5.0))
}

/// A bobber a mod cast for an entity that is not a player (`entity_launch_fishing_hook`).
pub struct NpcHook {
    pub id: u32,
    pub owner: u32,
    pub dim: &'static str,
    pub position: Vec3,
    pub velocity: Vec3,
    pub state: State,
    pub on_ground: bool,
    pub random: EntityRandom,
}

impl NpcHook {
    /// A bobber of entity `owner` starting at `at` in level `dim`, flying with `velocity`.
    pub fn new(id: u32, owner: u32, dim: &'static str, at: Vec3, velocity: Vec3) -> Self {
        Self {
            id,
            owner,
            dim,
            position: at,
            velocity,
            state: State::Flying,
            on_ground: false,
            random: EntityRandom::own(random_source::entity()),
        }
    }
    pub fn owner(&self) -> u32 {
        self.owner
    }
    /// The level it flies in.
    pub fn dim(&self) -> &'static str {
        self.dim
    }
    pub fn position(&self) -> Vec3 {
        self.position
    }
    /// `FishingHook`'s entity for the players tracking it, as `Hook::track` sends a player's.
    pub fn track(&self, out: &mut States) {
        let p = self.position;
        let uuid = [0x6e70_6368_u32 as i32, self.owner as i32, 0, self.id as i32];
        let e = out.add(
            self.id as i32,
            horizon_client::lan::playerdata::ints_uuid(uuid),
            "minecraft:fishing_bobber",
        );
        e.position = [p.x, p.y, p.z];
        e.velocity = [self.velocity.x, self.velocity.y, self.velocity.z];
        e.on_ground = self.on_ground;
        e.data = self.owner as i32;
    }
}

/// A hook a server tracks to this client (`FishingHook.recreateFromPacket`)
/// that another player cast: drawn where the server puts it, its line
/// running to that player's hand.
pub struct RemoteHook {
    pub join: horizon_client::join_seq::JoinSeq,
    pub id: u32,
    pub uuid: [i32; 4],
    pub owner: u32,
    pub owner_fishing: bool,
    pub position: Vec3,
    pub previous: Vec3,
    pub velocity: Vec3,
    pub state: State,
    pub on_ground: bool,
    pub lerp: HookLerp,
    pub random: EntityRandom,
}

horizon_client::impl_joined!(RemoteHook);

impl RemoteHook {
    pub fn bounds(&self) -> Aabb {
        bounds(self.position)
    }
    pub fn id(&self) -> u32 {
        self.id
    }
    /// A server's update of another player's hook.
    pub fn move_to(&mut self, target: [f64; 3], on_ground: bool) {
        self.on_ground = resting(self.on_ground, self.position, target, on_ground);
        self.lerp.start(target);
    }
}

pub fn push_remote_hook(
    hooks: &mut Vec<RemoteHook>,
    id: u32,
    owner: u32,
    at: Vec3,
    velocity: Vec3,
    uuid: [i32; 4],
) {
    for h in hooks.iter_mut().filter(|h| h.owner == owner) {
        h.owner_fishing = false;
    }
    hooks.push(RemoteHook {
        join: horizon_client::join_seq::JoinSeq::next(),
        id,
        uuid,
        owner,
        owner_fishing: true,
        position: at,
        previous: at,
        velocity,
        state: State::Flying,
        on_ground: false,
        lerp: HookLerp::default(),
        random: EntityRandom::own(random_source::entity()),
    });
}

pub fn remove_remote_hook_from(hooks: &mut Vec<RemoteHook>, id: u32) {
    let owner = hooks.iter().find(|h| h.id == id).map(|h| h.owner);
    hooks.retain(|h| h.id != id);
    if let Some(owner) = owner {
        for h in hooks.iter_mut().filter(|h| h.owner == owner) {
            h.owner_fishing = false;
        }
    }
}

/// The `onGround` of a server's update (`handleMoveEntity`).
pub fn resting(was: bool, at: Vec3, target: [f64; 3], sent: bool) -> bool {
    sent || (was && target[1] <= at.y + 1.0e-3)
}

/// `LinearInterpolationHandler`: where a server's update has a hook heading
/// and the steps left (`DEFAULT_INTERPOLATION_STEPS` 3).
#[derive(Default)]
pub struct HookLerp {
    pub target: Vec3,
    pub steps: u32,
}

impl HookLerp {
    /// `interpolateTo`: a new target restarts the steps, the same one does not.
    pub fn start(&mut self, target: [f64; 3]) {
        let target = Vec3::new(target[0], target[1], target[2]);
        if self.steps == 0 || self.target != target {
            self.target = target;
            self.steps = 3;
        }
    }
    /// `doInterpolate`: a step of the way there.
    pub fn step(&mut self, at: Vec3) -> Vec3 {
        if self.steps == 0 {
            return at;
        }
        let n = f64::from(self.steps);
        self.steps -= 1;
        Vec3::new(
            at.x + (self.target.x - at.x) / n,
            at.y + (self.target.y - at.y) / n,
            at.z + (self.target.z - at.z) / n,
        )
    }
    /// `applyPredictedMovement`: what the hook moved by itself carries the
    /// target along while it is heading there.
    pub fn moved(&mut self, by: Vec3) {
        if self.steps > 0 {
            self.target = Vec3::new(
                self.target.x + by.x,
                self.target.y + by.y,
                self.target.z + by.z,
            );
        }
    }
}

/// Host surface required by fishing gameplay and remote hook prediction.
pub trait FishingHost {
    fn world(&self) -> &World;
    fn world_mut(&mut self) -> &mut World;
    fn collision_binding(&self) -> &BlockCollisionRegistry;
    fn loop_context(&self) -> &LoopContext;
    fn border_bounds(&self) -> [f64; 4];
    fn facts(&self) -> &BlockFacts;
    fn items(&self) -> &Items;
    fn res_items(&self) -> &Items;
    fn block_registry(&self) -> &BlockRegistry;
    fn world_enchantments(&self) -> &horizon_items::enchant::Enchantments;
    fn dim(&self) -> Dim;
    fn player(&self) -> Option<&PlayerMotion>;
    fn player_mut(&mut self) -> Option<&mut PlayerMotion>;
    fn player_bounds(&self) -> Option<Aabb>;
    fn is_spectator(&self) -> bool;
    fn held(&self) -> Option<&ItemStack>;
    fn offhand(&self) -> Option<&ItemStack>;
    fn offhand_replace(&mut self, stack: Option<ItemStack>) -> Option<ItemStack>;
    fn yaw_pitch(&self) -> (f32, f32);
    fn hook_slot(&self) -> &horizon_client::join_seq::ResidentSlot<Hook>;
    fn hook_slot_mut(&mut self) -> &mut horizon_client::join_seq::ResidentSlot<Hook>;
    fn install_fishing_hook(&mut self, hook: Hook);
    fn remote_hooks(&self) -> &[RemoteHook];
    fn remote_hooks_mut(&mut self) -> &mut Vec<RemoteHook>;
    fn take_remote_hooks(&mut self) -> Vec<RemoteHook>;
    fn set_remote_hooks(&mut self, hooks: Vec<RemoteHook>);
    fn npc_hooks(&self) -> &[NpcHook];
    fn mobs(&self) -> &[Mob];
    fn mob_mut_find(&mut self, id: u32) -> Option<&mut Mob>;
    fn mob_mut_by_id(&mut self, id: u32) -> Option<&mut Mob>;
    fn dropped(&self) -> &[ItemEntity];
    fn dropped_mut_find(&mut self, id: u32) -> Option<&mut ItemEntity>;
    fn orbs_len(&self) -> usize;
    fn orb_values_from(&self, start: usize) -> Vec<i32>;
    fn armor_stands(&self) -> &[ArmorStand];
    fn armor_stand_mut_find(&mut self, id: u32) -> Option<&mut ArmorStand>;
    fn boats(&self) -> &[Boat];
    fn update_boat(&mut self, index: usize, f: impl FnOnce(&mut Boat));
    fn carts(&self) -> &[Minecart];
    fn update_cart(&mut self, index: usize, f: impl FnOnce(&mut Minecart));
    fn tnts(&self) -> &[PrimedTnt];
    fn tnt_mut_find(&mut self, id: u32) -> Option<&mut PrimedTnt>;
    fn hook_targets(&self) -> &[HookTarget];
    fn push_hook_pull(&mut self, id: u32, delta: Vec3);
    fn persist_raw(&self, id: u32) -> Option<&Tag>;
    fn next_entity_checked_inc(&mut self) -> Option<u32>;
    fn next_entity_inc(&mut self) -> u32;
    fn lan_acting(&self) -> Option<u32>;
    fn lan_acting_identity(&self) -> Option<(u128, String)>;
    fn lan_acting_uuid(&self) -> Option<u128>;
    fn remote_entity_id(&self) -> Option<i32>;
    fn is_remote(&self) -> bool;
    fn own_entity_id(&self) -> i32;
    fn root_vehicle_bound(&self) -> usize;
    fn hook_owner(&self) -> (u32, Option<u32>);
    fn hook_direct_vehicle(&self, id: u32) -> Option<u32>;
    fn guest_vehicle(&self, conn: u32) -> Option<u32>;
    fn stack_can_cast_rod(&self, stack: &ItemStack, default: bool) -> bool;
    fn native_player_fish(&mut self, uuid: u128, name: &str, state: i32, cancel: &mut bool);
    fn retrieve_hook(&mut self, rod: &ItemStack) -> u32;
    fn damage_held_in_acting_slot(&mut self, damage: u32);
    fn play_audio(&mut self, sound: &str, at: Option<[f64; 3]>, volume: f32, pitch: f32);
    fn use_vibration(&mut self, stack: &ItemStack, event: &'static str);
    fn hit_place(&self, origin: Option<[f64; 3]>) -> LootPlace;
    fn award_used_stat(&mut self, item: &str, count: i32);
    fn award_fish_caught_stat(&mut self, count: i32);
    fn swing_arm(&mut self);
    fn hooked_entity_view(&self, id: u32) -> Option<(EntityView, Option<ItemStack>)>;
    fn trigger_fishing_rod_hooked(
        &mut self,
        rod: &ItemStack,
        entity: &EntityView,
        hooked_stack: Option<&ItemStack>,
        caught: &[ItemStack],
    );
    fn biome_name_at(&self, p: Vec3) -> Option<String>;
    fn roll_fishing_catch(
        &mut self,
        at: Vec3,
        luck: f32,
        biome: Option<&str>,
        open_water: bool,
        medium: Option<&HookMedium>,
    ) -> Option<Vec<horizon_world::loot::LootStack>>;
    fn native_item_fished(
        &mut self,
        player: u128,
        entity_id: i32,
        fished: &mod_api::ItemFished,
        caught: &mut Vec<ItemStack>,
        rod_damage: &mut i32,
        cancel: &mut bool,
    );
    fn apply_fishing_provenance(&mut self, caught: &mut [ItemStack], at: [i32; 3]);
    fn spawn_item(&mut self, stack: ItemStack, at: [f64; 3], vel: [f64; 3], delay: u32);
    fn add_orb_in_dim(&mut self, home: Dim, pos: [f64; 3], xp: u32);
    fn is_raining_at(&mut self, pos: BlockPos) -> bool;
    fn send_particles(
        &mut self,
        kind: ParticleType,
        at: [f64; 3],
        spread: [f64; 3],
        speed: f64,
        count: u32,
    );
    fn refresh_hook_targets(&mut self);
    fn hook_medium(
        &mut self,
        id: u32,
        position: Vec3,
        owner: Option<Vec3>,
    ) -> Option<mod_api::FishingMedium>;
    fn fishing_impact(&mut self, h: Hook, hit: Hit) -> Option<(Hook, bool)>;
    fn projectile_landed_event(&mut self, id: u32, owner: Option<Who>, at: [f64; 3]);
    fn handle_fishing_block_impact(&mut self, hook: &Hook, pos: [i32; 3], at: Vec3, face: [i32; 3]);
    fn entity_powder_snow_particles(
        &mut self,
        previous: Vec3,
        position: Vec3,
        bounds: Aabb,
        velocity: Vec3,
        burning: bool,
    );
    fn discard_guest_hooks_in_chunks(&mut self, chunks: &[Arc<Chunk>]);
    fn track_guest_hooks(&self, dim: Dim, out: &mut States);
    fn controls_boat(&self, id: u32) -> bool;
    fn driven_mount_id(&self) -> Option<u32>;
    fn level_set_block(&mut self, pos: [i32; 3], state: horizon_world::registry::BlockStateId);
    fn tick_fishing_now(&mut self);
}

#[cfg(test)]
#[path = "fishing/tests.rs"]
mod tests;
