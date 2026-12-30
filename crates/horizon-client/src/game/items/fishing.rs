//! Fishing: `FishingRodItem.use` (cast / reel in), the `FishingHook` (flight,
//! bobbing, lure and bite timers, open water, hooking mobs, retrieving the
//! `gameplay/fishing` loot) and `FishingHookRenderer` (bobber and line).
use super::{Game, creatures::ProjectileHitter, lan_mobs::guest_bounds, view_vector};
use horizon_client::advancements::EntityView;
use horizon_client::lan::entity::States;
use horizon_client::{
    blocks::Fluid,
    collisions::SceneCollisions,
    gizmos::Line,
    items::ItemStack,
    mesher::Vertex,
    particles::{ParticleOptions, ParticleType},
    pose::Pose,
    random_source,
};
use horizon_core::{
    geometry::{Aabb, BlockHit, Vec3, traverse_blocks, trig},
    position::BlockPos,
    random::{EntityRandom, LegacyRandom, LevelRandom, RandomSource},
};
use horizon_protocol::entity_data::{Value, serializer};

#[path = "fishing/impact.rs"]
mod impact;

/// The slot follows the angler through guest turns. Its resident owner stays
/// in the level where the hook was cast, until the slot is emptied.
pub(super) fn hook_in(
    slot: &horizon_client::join_seq::ResidentSlot<Hook>,
    dim: super::Dim,
) -> Option<&Hook> {
    let hook = slot.as_ref()?;
    slot.resident_location()
        .is_none_or(|at| at.owner.dimension == dim.key())
        .then_some(hook)
}

/// The table a catch rolls where no mod's fishing medium names one.
const FISHING_TABLE: &str = "minecraft:gameplay/fishing";

/// Resolve the loot table a catch rolls against the currently loaded loot data:
/// the medium's table if it still exists, otherwise the vanilla fishing table.
fn catch_loot_table<'a>(
    loot: &horizon_world::loot::LootData,
    medium: Option<&'a HookMedium>,
) -> &'a str {
    medium
        .and_then(|m| m.loot_table.as_deref())
        .filter(|table| loot.has_table(table))
        .unwrap_or(FISHING_TABLE)
}

/// `FishingHook.retrieve`: the table's named random sequence, or the level
/// random when a datapack table does not name one.
fn fishing_loot(
    loot: &horizon_world::loot::LootData,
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
enum State {
    Flying,
    Bobbing,
    Hooked(u32),
}
#[derive(Clone, Copy, Debug, PartialEq)]
enum EntityCollision {
    Hooked,
    Deflected { first: bool },
}
pub(super) struct Hook {
    pub(super) uuid: [i32; 4],
    pub(super) attachment_lifetime: horizon_mod_runtime::attachments::AttachmentLifetime,
    pub(super) join: horizon_client::join_seq::JoinSeq,
    pub(super) caster: Option<u32>,
    pub(super) caster_generation: horizon_client::join_seq::JoinSeq,
    /// Its entity id, which a server's players track it under.
    pub(super) id: u32,
    pub(super) position: Vec3,
    pub(super) previous: Vec3,
    velocity: Vec3,
    state: State,
    /// `Projectile.leftOwner`: set once the bobber has cleared the angler's
    /// vehicle tree, which it may hit from then on.
    left_owner: bool,
    last_deflected_by: Option<u32>,
    needs_sync: bool,
    tick_count: i32,
    life: i32,
    on_ground: bool,
    nibble: i32,
    time_until_lured: i32,
    time_until_hooked: i32,
    fish_angle: f32,
    out_of_water: i32,
    open_water: bool,
    luck: i32,
    lure: i32,
    /// The fishing medium it last floated in outside water (`native_fishing_medium`): the
    /// table its catch rolls and the wait it draws. None in water.
    medium: Option<HookMedium>,
    /// The position a server's update put it heading for.
    lerp: HookLerp,
    pub(in crate::game) base: super::native_entity_base::EntityBaseState,
    pub(super) random: EntityRandom,
}
/// What a hook keeps of the mod's fishing medium it floats in.
#[derive(Clone, Debug, Default, PartialEq)]
struct HookMedium {
    loot_table: Option<String>,
    lure_ticks: Option<(i32, i32)>,
}
/// The medium a mod answered, when the hook is in it: in the block of its
/// surface or below, as a hook is in water anywhere in a water block.
fn inside_medium(
    position: Vec3,
    medium: Option<mod_api::FishingMedium>,
) -> Option<mod_api::FishingMedium> {
    medium.filter(|m| m.surface.is_finite() && position.y < m.surface.floor() + 1.0)
}
/// How high a medium's surface lifts a hook in block `block_y`: the top of that block at
/// most, as a water block does, so a hook far below rises a block at a time.
fn lifting_surface(medium: &mod_api::FishingMedium, block_y: i32) -> f64 {
    medium.surface.min(f64::from(block_y) + 1.0)
}
/// `catchingFish`'s wait for a fish: vanilla's 100 to 600 ticks, or a medium's
/// own range, less the rod's Lure.
fn lure_wait(random: &mut EntityRandom, range: Option<(i32, i32)>, lure: i32) -> i32 {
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
pub(super) struct HookTarget {
    id: u32,
    conn: Option<u32>,
    bounds: Aabb,
}
const SIZE: f64 = 0.25;
fn bounds(p: Vec3) -> Aabb {
    let h = SIZE / 2.0;
    Aabb::new(
        Vec3::new(p.x - h, p.y, p.z - h),
        Vec3::new(p.x + h, p.y + SIZE, p.z + h),
    )
}
fn segment_entry(start: Vec3, end: Vec3, bounds: Aabb) -> Option<f64> {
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
fn entity_hit_margin(tick_count: i32) -> f64 {
    f64::from((tick_count - 2).clamp(0, 6)) / 20.0
}
fn first_entity_hit(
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
fn pull_item(item: &mut horizon_client::entities::ItemEntity, delta: Vec3) {
    item.velocity = item.velocity.add_vector(delta);
    // The change is made outside ItemEntity::tick, so its velocity comparison
    // cannot request the immediate motion update for tracking clients.
    item.needs_sync = true;
}
/// `FishingHook.pullEntity`: add a tenth of the vector from the hook to its owner.
/// The entity event `FishingHook.retrieve` broadcasts when it pulls what the
/// hook holds (`handleEntityEvent` runs `pullEntity` on the client).
pub(super) const HOOK_PULL_EVENT: i8 = 31;

fn pull_hooked(velocity: Vec3, hook: Vec3, owner: Vec3) -> Vec3 {
    Vec3::new(
        velocity.x + (owner.x - hook.x) * 0.1,
        velocity.y + (owner.y - hook.y) * 0.1,
        velocity.z + (owner.z - hook.z) * 0.1,
    )
}
/// Minecarts a hook can catch. `AbstractMinecart.isPickable` is true while the
/// cart exists, and `Projectile.canHitEntity` skips anything sharing the
/// owner's root vehicle (`Entity.isPassengerOfSameVehicle`), which the
/// caller supplies as `shares_root` so a cart slot-linked under the owner's
/// vehicle is skipped too.
fn minecart_hook_targets<'a>(
    carts: impl Iterator<Item = &'a super::minecarts::Minecart> + 'a,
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
    fn cast(
        id: u32,
        eye: Vec3,
        place: &horizon_world::loot::LootPlace,
        rotation: (f32, f32),
        enchantments: &horizon_items::enchant::Enchantments,
        rod: &ItemStack,
        level_random: &mut LevelRandom,
        entity_random: &mut EntityRandom,
    ) -> Self {
        // FishingRodItem.use: the angler is THIS_ENTITY in both effects,
        // with ORIGIN the angler's position (`entityContext`).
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
        // snapTo(x, getEyeY(), z): the hook's feet start at the owner's eye.
        let start = Vec3::new(
            eye.x - f64::from(y_sin) * 0.3,
            eye.y,
            eye.z - f64::from(y_cos) * 0.3,
        );
        // The hook's own random (`Entity.random`).
        let mut random = EntityRandom::own(random_source::entity());
        let uuid = horizon_client::save::insecure_uuid(&mut random);
        // FishingHook's second random is reseeded from UUID/game time on
        // use, but its construction still takes its own unique seed.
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

    fn hit_entity(&mut self, id: u32, deflects: bool) -> EntityCollision {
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
    /// (`FishingHook.shouldBounceOnWorldBorder`): `deflect(REVERSE, 0.2)`,
    /// one draw from its random, and no `onHit`: the cast comes back at a
    /// tenth of its speed and doesn't land outside.
    fn border_bounce(&mut self) {
        let (velocity, _) =
            horizon_client::projectiles::border_bounce(self.velocity, &mut self.random);
        self.velocity = velocity;
        self.needs_sync = true;
    }

    pub(super) fn bounds(&self) -> Aabb {
        bounds(self.position)
    }
    /// `FishingHook.tick` returns before `applyEffectsFromBlocks` while it
    /// holds an entity.
    pub(super) fn applies_block_effects(&self) -> bool {
        !matches!(self.state, State::Hooked(_))
    }
    /// `FishingHook.catchingFish`: the nibble timer, and DATA_BITING's plunge
    /// (`onSyncedDataUpdated` runs on the server too).
    pub(super) fn trigger_bite(&mut self, game_time: i64) {
        self.nibble = 20 + self.random.next_int_bound(21).unwrap_or(0);
        self.velocity.y = bite_impulse(&mut synchronized_random(self.uuid, game_time));
    }
}
/// `FishingHook.syncronizedRandom`, reseeded every tick from the hook's UUID and the game
/// time so the server and its clients draw alike. Kept off the level's random,
/// whose draws must stay in vanilla's order.
fn synchronized_random(uuid: [i32; 4], game_time: i64) -> LegacyRandom {
    let least = (i64::from(uuid[2]) << 32) | i64::from(uuid[3] as u32);
    LegacyRandom::new(least ^ game_time)
}
/// `FishingHook.onSyncedDataUpdated` on DATA_BITING: the downward plunge,
/// `-0.4F * Mth.nextFloat(syncronizedRandom, 0.6F, 1.0F)`, in float as vanilla.
fn bite_impulse(r: &mut impl RandomSource) -> f64 {
    // Mth.nextFloat(random, min, max): `random.nextFloat() * (max - min) + min`.
    f64::from(-0.4f32 * (r.next_float() * (1.0f32 - 0.6f32) + 0.6f32))
}

/// `FishingHook` constructor's three independent triangle draws.
fn cast_velocity(y_sin: f32, y_cos: f32, dir_y: f32, random: &mut EntityRandom) -> Vec3 {
    let v = Vec3::new(f64::from(-y_sin), f64::from(dir_y), f64::from(-y_cos));
    let len = (v.x * v.x + v.y * v.y + v.z * v.z).sqrt();
    Vec3::new(
        v.x * (0.6 / len + random.triangle(0.5, 0.0103365)),
        v.y * (0.6 / len + random.triangle(0.5, 0.0103365)),
        v.z * (0.6 / len + random.triangle(0.5, 0.0103365)),
    )
}
/// `FishingHook.onHitBlock`: `getDeltaMovement().normalize().scale(hit.distanceTo(this))`,
/// where `HitResult.distanceTo` is the *squared* distance to the hook: the bobber
/// springs back a little off a wall instead of stopping dead.
fn rebound(velocity: Vec3, hit: Vec3, at: Vec3) -> Vec3 {
    velocity.normalize().scale(hit.distance_squared(at))
}
impl Game<'_> {
    /// `Entity.saveWithoutId` of the bobber `h`: `FishingHook.addAdditionalSaveData`
    /// adds nothing, so its compound is the common entity fields alone. The
    /// rotation and fall distance it isn't tracked with here are left out.
    fn hook_nbt(&self, h: &Hook) -> horizon_core::nbt::Tag {
        use horizon_core::nbt::Tag;
        let raw = self.persist.raw.get(&h.id);
        let mut tag = horizon_client::entity_nbt::entity_base_tag(
            "minecraft:fishing_bobber",
            h.position,
            h.velocity,
            [0.0; 2],
            h.uuid,
            raw,
        );
        if let Tag::Compound(map) = &mut tag {
            map.remove(&"Rotation".into());
            map.remove(&"fall_distance".into());
            // `(short) remainingFireTicks`: the cast wraps, as for the other projectiles.
            map.insert("Fire".into(), Tag::Short(h.base.fire_ticks as i16));
            map.insert("OnGround".into(), Tag::Byte(i8::from(h.on_ground)));
            map.insert(
                "Invulnerable".into(),
                Tag::Byte(i8::from(h.base.invulnerable)),
            );
            for (key, flag) in [
                ("Silent", h.base.silent),
                ("Glowing", h.base.glowing),
                ("NoGravity", h.base.no_gravity),
            ] {
                if flag {
                    map.insert(key.into(), Tag::Byte(1));
                } else {
                    map.remove(&key.into());
                }
            }
        }
        tag
    }
    /// Run real `catchingFish` states for the vanilla differential harness.
    pub(super) fn fishing_tick_reference(&mut self) -> Vec<serde_json::Value> {
        self.world.weather.raining = false;
        let mut rows = Vec::new();
        for seed in [0_i64, 1, 42, 123456789, -1] {
            for phase in 0..5 {
                let mut hook = Hook::remote(1, Vec3::new(0.5, 400.0, 0.5), [0, 0, 0, 1]);
                hook.random.set_seed(seed);
                hook.nibble = if phase == 4 { 2 } else { 0 };
                hook.time_until_lured = if phase == 1 { 2 } else { 0 };
                hook.time_until_hooked = match phase {
                    2 => 3,
                    3 => 1,
                    _ => 0,
                };
                hook.fish_angle = 12.5;
                self.catching_fish(&mut hook, [0, 400, 0]);
                rows.push(serde_json::json!({
                    "seed": seed, "phase": phase, "nibble": hook.nibble,
                    "lured": hook.time_until_lured, "hooked": hook.time_until_hooked,
                    "angle_bits": hook.fish_angle.to_bits() as i32, "next": hook.random.next_long(),
                }));
            }
        }
        rows
    }
    /// Exercise the actual rod-use path with a table without a named sequence.
    pub(super) fn fishing_fallback_reference(&mut self) -> Vec<serde_json::Value> {
        let rod = ItemStack::new("minecraft:fishing_rod", 1);
        let mut rows = Vec::new();
        for seed in [0_i64, 1, 42, 123456789, -1] {
            let position = self.player.as_ref().expect("harness player").position;
            let Some(id) = self.next_entity.checked_add(1) else {
                break;
            };
            self.next_entity = id;
            let mut hook = Hook::remote(id, position, [0, 0, 0, 1]);
            hook.nibble = 10;
            hook.random.set_seed(seed);
            self.install_fishing_hook(hook);
            let item_start = self.dropped.len();
            let orb_start = self.orbs.len();
            self.world.random.set_seed(seed);
            self.use_fishing_rod(&rod);
            let items: Vec<_> = self
                .dropped
                .iter()
                .skip(item_start)
                .map(|item| item.stack.item.to_string())
                .collect();
            let xp: Vec<_> = self
                .orbs
                .iter()
                .skip(orb_start)
                .map(|orb| orb.value)
                .collect();
            rows.push(serde_json::json!({
                "seed": seed, "level_next": self.world.random.next_long(), "items": items, "xp": xp,
            }));
        }
        rows
    }
    /// Exercise server `FishingHook.tick` in still water and client prediction on stone.
    /// Each sampled hook is retired between seeds; only the player's original hook is restored.
    pub(super) fn fishing_bobbing_reference(&mut self) -> Vec<serde_json::Value> {
        let old_position = self.player.as_ref().unwrap().position;
        let block = [
            old_position.x.floor() as i32,
            300,
            old_position.z.floor() as i32,
        ];
        let old_block = self.world.block(block[0], block[1], block[2]);
        let water = self
            .pack
            .assets
            .registry
            .default_state("minecraft:water")
            .unwrap();
        self.level_set(block, water).unwrap();
        assert_eq!(
            self.world.block(block[0], block[1], block[2]),
            water,
            "bobbing fixture water not placed"
        );
        let x = f64::from(block[0]) + 0.5;
        let z = f64::from(block[2]) + 0.5;
        self.player.as_mut().unwrap().position = Vec3::new(x, 300.0, z - 2.0);
        let old_offhand = self
            .offhand
            .replace(ItemStack::new("minecraft:fishing_rod", 1));
        let old_hook = self.hook.extract();
        self.world.weather.raining = false;
        let mut rows = Vec::new();
        for seed in [0_i64, 1, 42, 123456789, -1] {
            let Some(id) = self.next_entity.checked_add(1) else {
                break;
            };
            self.next_entity = id;
            let mut hook = Hook::remote(id, Vec3::new(x, 300.5, z), [0, 0, 0, 1]);
            hook.state = State::Bobbing;
            hook.velocity = Vec3::new(0.1, 0.03, -0.2);
            hook.nibble = 0;
            hook.random.set_seed(seed);
            self.install_fishing_hook(hook);
            self.tick_fishing();
            let hook = self.hook.as_mut().expect("bobbing hook removed");
            rows.push(serde_json::json!({
                "seed": seed,
                "vx": hook.velocity.x.to_bits() as i64, "vy": hook.velocity.y.to_bits() as i64,
                "vz": hook.velocity.z.to_bits() as i64, "nibble": hook.nibble, "next": hook.random.next_long(),
            }));
            self.hook.discard();
        }
        // The client must take the same block hit before moving as the server;
        // otherwise it lands farther away and slides back on the next update.
        let stone = self
            .pack
            .assets
            .registry
            .default_state("minecraft:stone")
            .unwrap();
        self.level_set(block, stone).unwrap();
        for (case, motion) in [
            Vec3::new(0.2, -0.4, 0.1),
            Vec3::new(-0.2, -0.4, 0.1),
            Vec3::new(0.0, -0.6, -0.2),
        ]
        .into_iter()
        .enumerate()
        {
            let mut state = (Vec3::new(x, 301.1, z), motion, State::Flying, false);
            let mut random = EntityRandom::own(LegacyRandom::new(0));
            for tick in 0..5 {
                state = self.client_hook_step(1, None, state, &mut random);
                rows.push(serde_json::json!({
                    "case": case, "tick": tick,
                    "position": [state.0.x - f64::from(block[0]), state.0.y, state.0.z - f64::from(block[2])],
                    "motion": [state.1.x, state.1.y, state.1.z],
                }));
            }
        }
        if let Some(hook) = old_hook {
            self.hook.put_back(hook);
        }
        self.offhand = old_offhand;
        self.player.as_mut().unwrap().position = old_position;
        self.level_set(block, old_block).unwrap();
        rows
    }
    /// `instanceof FishingRodItem`: vanilla's rod, or a content mod's item
    /// copied from it, which casts, floats and reels in as vanilla's does.
    pub(super) fn is_rod(&self, stack: &ItemStack) -> bool {
        self.items()
            .get(&stack.item)
            .is_some_and(|i| i.is("minecraft:fishing_rod"))
    }
    /// Whether `stack` acts as a cast fishing rod (`fishing_rod_cast`).
    pub(super) fn can_cast_rod(&self, stack: &ItemStack) -> bool {
        self.stack_can_perform(
            stack,
            super::item_abilities::ability::FISHING_ROD_CAST,
            self.is_rod(stack),
        )
    }
    fn holds_rod(&self) -> bool {
        self.held().is_some_and(|s| self.can_cast_rod(s))
            || self.offhand.as_ref().is_some_and(|s| self.can_cast_rod(s))
    }
    /// `FishingRodItem.use`.
    pub(super) fn use_fishing_rod(&mut self, stack: &ItemStack) -> bool {
        if !self.is_rod(stack) {
            return false;
        }
        // The mods hear a server player's cast or reel-in first.
        if self.player.is_some()
            && let (Some(uuid), Some(name)) = (self.lan_acting_uuid, self.lan_acting_name.clone())
        {
            let state = match self.hook.as_ref() {
                None => 0,
                Some(h) if matches!(h.state, State::Hooked(_)) => 4,
                Some(h) if h.nibble > 0 => 2,
                Some(_) => 3,
            };
            let mut cancel = false;
            self.native_player_fish(uuid, &name, state, &mut cancel);
            if cancel {
                return true;
            }
        }
        let Some(p) = self.player.as_ref() else {
            return false;
        };
        let at = [p.position.x, p.position.y, p.position.z];
        if self.hook.is_some() {
            let damage = self.retrieve_hook(stack);
            // FishingRodItem.hurtAndBreak(..., hand.asEquipmentSlot()): the
            // rod in the acting hand breaks, not necessarily the main hand.
            self.damage_held_in_slot(damage, self.acting_hand_slot());
            let pitch = 0.4 / (self.world.random.next_float() * 0.4 + 0.8);
            self.audio.play(
                "minecraft:entity.fishing_bobber.retrieve",
                Some(at),
                1.0,
                pitch,
            );
            // A rod that broke during retrieval is now an empty ItemStack,
            // whose use-effects component is absent.
            if let Some(rod) = self.held().cloned() {
                self.use_vibration(&rod, "minecraft:item_interact_finish");
            }
        } else {
            let pitch = 0.4 / (self.world.random.next_float() * 0.4 + 0.8);
            self.audio.play(
                "minecraft:entity.fishing_bobber.throw",
                Some(at),
                0.5,
                pitch,
            );
            self.next_entity += 1;
            let eye = Vec3::new(
                p.position.x,
                p.position.y + f64::from(p.dimensions.eye_height),
                p.position.z,
            );
            let hook = Hook::cast(
                self.next_entity,
                eye,
                &self.hit_place(Some(at)),
                (self.yaw, self.pitch),
                &world_stations!(self).enchantments,
                stack,
                &mut self.world.random,
                &mut self.player.as_mut().unwrap().random,
            );
            self.install_fishing_hook(hook);
            // FishingRodItem.use counts a cast, not a reel-in.
            self.award_stat("used", &stack.item, 1);
            self.use_vibration(stack, "minecraft:item_interact_start");
        }
        self.swing_arm();
        true
    }
    /// The hook's owner and the vehicle it rides, for
    /// `Projectile.canHitEntity`'s root-vehicle comparison
    /// (`Entity.isPassengerOfSameVehicle`): the acting guest when a guest's
    /// hook is flying, else this player.
    fn hook_owner(&self) -> (u32, Option<u32>) {
        let id = match self.lan_acting {
            None => self.own_entity_id() as u32,
            Some(conn) => self
                .lan
                .as_ref()
                .and_then(|h| h.hub.guests.iter().find(|g| g.conn == conn))
                .map_or(0, |g| g.entity_id as u32),
        };
        (id, self.own_vehicle())
    }
    /// The vehicle the hook's owner rides directly.
    fn own_vehicle(&self) -> Option<u32> {
        match self.lan_acting {
            None => self.riding,
            Some(conn) => self.lan.as_ref().and_then(|h| {
                h.hub
                    .guests
                    .iter()
                    .find(|g| g.conn == conn)
                    .and_then(|g| g.vehicle)
            }),
        }
    }
    /// The vehicle `id` rides directly, from every place a hook target or an
    /// intermediate vehicle can keep it: a mob's mount (resident or retained
    /// off-level), an armor stand's vehicle, a player's ride, or the saved
    /// passenger slots linking a boat, minecart or primed TNT under its
    /// vehicle (`link_loaded_passenger`).
    fn hook_direct_vehicle(&self, id: u32) -> Option<u32> {
        if let Some(vehicle) = self.mob_object(id).and_then(|m| m.extra.mount) {
            return Some(vehicle);
        }
        if let Some(vehicle) = self
            .resident_entities
            .general
            .rows
            .iter()
            .find(|r| r.id == id)
            .and_then(|r| r.mount)
        {
            return Some(vehicle);
        }
        if let Some(vehicle) = self
            .armor_stands
            .iter()
            .find(|a| a.id == id)
            .and_then(|a| a.vehicle)
        {
            return Some(vehicle);
        }
        if let Some(host) = self.lan.as_ref()
            && let Some(vehicle) = host
                .hub
                .guests
                .iter()
                .find(|g| g.entity_id as u32 == id)
                .and_then(|g| g.vehicle)
        {
            return Some(vehicle);
        }
        if id != 0
            && u32::try_from(self.own_entity_id()).ok() == Some(id)
            && let Some(vehicle) = self.riding
        {
            return Some(vehicle);
        }
        self.slot_passenger_vehicle(id)
    }
    /// `Entity.getRootVehicle` of the entity `own_id` riding `vehicle`, over
    /// every list above: the bottom of its stack (itself when it rides
    /// nothing), following non-mob intermediates instead of stopping at
    /// them. The bound only guards a broken loop: an acyclic stack is at
    /// most as deep as the entities and vehicles there are.
    fn hook_root_vehicle(&self, own_id: u32, vehicle: Option<u32>) -> u32 {
        let bound = self.mobs.len()
            + self.armor_stands.len()
            + self.boats.len()
            + self.carts.len()
            + self.tnts.len()
            + self.creatures.hook_targets.len()
            + self.persist.off_level.len()
            + self.persist.passenger_slots.len()
            + 2;
        let (mut root, mut next) = (own_id, vehicle.or_else(|| self.hook_direct_vehicle(own_id)));
        for _ in 0..=bound {
            let Some(v) = next else { break };
            root = v;
            next = self.hook_direct_vehicle(v);
        }
        root
    }
    /// Whether `reach` touches the angler or a pickable entity `in_tree`
    /// (`ItemEntity` is not pickable).
    fn hook_tree_near(&self, reach: Aabb, in_tree: &impl Fn((u32, Option<u32>)) -> bool) -> bool {
        let acting = self.lan_acting;
        self.player_view()
            .is_some_and(|p| p.bounds.intersects(reach))
            || self.mobs.iter().any(|m| {
                m.alive() && m.bounds().intersects(reach) && in_tree((m.id, m.extra.mount))
            })
            || self
                .creatures
                .hook_targets
                .iter()
                .any(|t| t.conn != acting && t.bounds.intersects(reach) && in_tree((t.id, None)))
            || self.armor_stands.iter().any(|a| {
                a.health > 0.0
                    && !a.marker
                    && a.bounds().intersects(reach)
                    && in_tree((a.id, a.vehicle))
            })
            || self
                .boats
                .iter()
                .any(|b| b.bounds().intersects(reach) && in_tree((b.id, None)))
            || self
                .carts
                .iter()
                .any(|c| c.bounds().intersects(reach) && in_tree((c.id, None)))
            || self
                .tnts
                .iter()
                .any(|t| t.id != 0 && t.bounds().intersects(reach) && in_tree((t.id, None)))
    }
    /// `FishingHook.retrieve`: the rod damage it costs.
    fn retrieve_hook(&mut self, rod: &ItemStack) -> u32 {
        let level = self.hook.resident_location().map(|at| at.owner.dimension);
        let Some(mut hook) = self.hook.extract() else {
            return 0;
        };
        let (id, join) = (hook.id, hook.join);
        // A frozen hook can be reeled in from anywhere. shouldStopFishing
        // still discards an out-of-range catch without loot or rod damage.
        let damage = if self.fishing_owner(&hook).is_none() {
            0
        } else if let Some(key) = level.filter(|&key| key != self.dim.key()) {
            let origin = self
                .levels
                .parked
                .keys()
                .copied()
                .find(|dim| dim.key() == key);
            origin
                .and_then(|dim| {
                    self.in_guest_level(dim.id().into(), |game, home| {
                        // The list holds the players of the owner's level.
                        let targets = std::mem::take(&mut game.creatures.hook_targets);
                        game.refresh_hook_targets();
                        let damage = game.retrieve_hook_extracted(rod, &mut hook, home);
                        game.creatures.hook_targets = targets;
                        Some(damage)
                    })
                })
                .unwrap_or(0)
        } else {
            self.retrieve_hook_extracted(rod, &mut hook, self.dim)
        };
        self.hook.retire_extracted(id, join);
        damage
    }
    /// Runs in the hook's level. `home` is the owner's.
    fn retrieve_hook_extracted(
        &mut self,
        rod: &ItemStack,
        hook: &mut Hook,
        home: super::Dim,
    ) -> u32 {
        let Some(p) = self.player.as_ref() else {
            return 0;
        };
        let owner = p.position;
        let mut damage = 0;
        if let State::Hooked(id) = hook.state {
            // pullEntity: 0.1 of the way to the owner.
            let d = Vec3::new(
                owner.x - hook.position.x,
                owner.y - hook.position.y,
                owner.z - hook.position.z,
            );
            let pulled = |v: Vec3| pull_hooked(v, hook.position, owner);
            let mut hooked_item = false;
            if let Some(m) = self.mobs.iter_mut().find(|m| m.id == id) {
                m.velocity = pulled(m.velocity);
            } else if let Some(item) = self.dropped.iter_mut().find(|i| i.id == id) {
                pull_item(item, Vec3::new(d.x * 0.1, d.y * 0.1, d.z * 0.1));
                hooked_item = true;
            } else if let Some(t) = self.tnts.iter_mut().find(|t| t.id != 0 && t.id == id) {
                t.velocity = pulled(t.velocity);
            } else if let Some(a) = self.armor_stands.iter_mut().find(|a| a.id == id) {
                a.velocity = pulled(a.velocity);
            } else if let Some(i) = self.boats.iter().position(|b| b.id == id) {
                self.boats.update(i, |b| {
                    b.velocity = pulled(b.velocity);
                });
            } else if let Some(i) = self.carts.iter().position(|c| c.id == id) {
                // `AbstractMinecart` is pickable, so `pullEntity` moves it too.
                self.carts.update(i, |c| c.velocity = pulled(c.velocity));
            } else if self.creatures.hook_targets.iter().any(|t| t.id == id) {
                // A player: the hub moves them when the tick ends.
                self.creatures
                    .hook_pulls
                    .push((id, Vec3::new(d.x * 0.1, d.y * 0.1, d.z * 0.1)));
            }
            // CriteriaTriggers.FISHING_ROD_HOOKED with no items, whatever
            // the hook is in.
            if let Some((hooked, stack)) = self.hooked_entity_view(id) {
                self.trigger_fishing_rod_hooked(rod, &hooked, stack.as_ref(), &[]);
            }
            // `hookedIn instanceof ItemEntity ? 3 : 5`.
            damage = if hooked_item { 3 } else { 5 };
        } else if hook.nibble > 0 {
            let biome = self.biome_name_at(hook.position);
            let Some(loot) = self.server_loot.get() else {
                return damage;
            };
            // `withLuck(this.luck + owner.getLuck())`: the rod's Luck of the Sea
            // plus the owner's luck attribute (the Luck and Bad Luck effects).
            let owner_luck = self
                .player
                .as_mut()
                .and_then(|p| p.attribute("minecraft:luck").ok())
                .unwrap_or(0.0) as f32;
            // FishingHook.retrieve calls LootTable.getRandomItems without an
            // explicit random source. LootContext uses the table's sequence,
            // or the level random if the table has no sequence.
            let luck = hook.luck as f32 + owner_luck;
            let table = catch_loot_table(&loot, hook.medium.as_ref());
            let at = hook.position;
            let place = self.loot_place_at([at.x, at.y, at.z], None);
            let items = horizon_world::loot::with_native_loot_place(place, || {
                fishing_loot(
                    &loot,
                    table,
                    &mut self.rand_sequences,
                    &mut self.world.random,
                    self.level.seed,
                    luck,
                    biome.as_deref(),
                    hook.open_water,
                )
            });
            // An empty stack is no item, whatever it was, but still gives its orb.
            let (mut caught, emptied): (Vec<ItemStack>, Vec<ItemStack>) = items
                .into_iter()
                .map(|stack| horizon_client::structure_blocks::loot_item_with_components(&stack))
                .partition(|stack| stack.count > 0);
            // ItemFishedEvent may change the catch, rod damage, or cancel rewards.
            let mut rod_damage = if hook.on_ground { 2 } else { 1 };
            if let Some(player) = self.lan_acting_uuid
                && mod_api::__private::listened(mod_api::HookId::ItemFished)
            {
                let fished = mod_api::ItemFished::from(mod_api::__private::built::ItemFished {
                    hook: hook.id,
                    position: [hook.position.x, hook.position.y, hook.position.z],
                });
                let mut cancel = false;
                let entity_id = self.own_entity_id();
                self.native_item_fished(
                    player,
                    entity_id,
                    &fished,
                    &mut caught,
                    &mut rod_damage,
                    &mut cancel,
                );
                if cancel {
                    return rod_damage.max(0) as u32;
                }
            }
            // CriteriaTriggers.FISHING_ROD_HOOKED: the hook itself is the entity.
            let bobber = EntityView {
                kind: "minecraft:fishing_bobber".into(),
                position: [hook.position.x, hook.position.y, hook.position.z],
                on_ground: hook.on_ground,
                fishing_open_water: Some(hook.open_water),
                ..Default::default()
            };
            self.trigger_fishing_rod_hooked(rod, &bobber, None, &caught);
            if self.provenance_on() {
                let actor = self.provenance_player_actor(self.lan_acting_uuid);
                let at = bobber.position.map(|v| v.floor() as i32);
                self.provenance_minted(
                    &mut caught,
                    horizon_core::provenance::MintSource::Fishing,
                    actor,
                    at,
                );
            }
            for item in caught.iter().map(Some).chain(emptied.iter().map(|_| None)) {
                if let Some(item) = item {
                    let (dx, dy, dz) = (
                        owner.x - hook.position.x,
                        owner.y - hook.position.y,
                        owner.z - hook.position.z,
                    );
                    let v = [
                        dx * 0.1,
                        dy * 0.1 + (dx * dx + dy * dy + dz * dz).sqrt().sqrt() * 0.08,
                        dz * 0.1,
                    ];
                    self.spawn_item(
                        item.clone(),
                        [hook.position.x, hook.position.y, hook.position.z],
                        v,
                        0,
                    );
                }
                let xp = hook.random.next_int_bound(6).unwrap_or(0) as u32 + 1;
                // Vanilla constructs a single orb directly; ExperienceOrb.award
                // would split it and draw a merge id from the level random.
                // The catch spawns by the hook, but the orb is in owner.level().
                let pos = [owner.x, owner.y + 0.5, owner.z + 0.5];
                if home != self.dim {
                    self.in_guest_level(home.id().into(), |game, _| {
                        game.add_orb(pos, xp);
                        Some(())
                    });
                } else {
                    self.add_orb(pos, xp);
                }
                let fishes = self.res.items().item_tags.get("minecraft:fishes");
                if item.is_some_and(|item| fishes.is_some_and(|tag| tag.contains(&*item.item))) {
                    self.award_custom_stat("fish_caught", 1);
                }
            }
            return rod_damage.max(0) as u32;
        }
        if hook.on_ground {
            damage = 2;
        }
        damage
    }
    pub(super) fn biome_name_at(&self, p: Vec3) -> Option<String> {
        let (x, y, z) = (p.x.floor() as i32, p.y.floor() as i32, p.z.floor() as i32);
        let c = self.world.chunks.get(&(x >> 4, z >> 4))?;
        Some(world_biomes!(self).name(c.biome(x, y, z)).to_owned())
    }
    fn water_height(&self, x: i32, y: i32, z: i32) -> Option<(f32, bool)> {
        let f = self.res.facts().get(self.world.block(x, y, z));
        if f.fluid != Fluid::Water {
            return None;
        }
        let above = self.res.facts().get(self.world.block(x, y + 1, z));
        let h = if above.fluid == Fluid::Water {
            1.0
        } else {
            f32::from(f.fluid_level) / 9.0
        };
        Some((h, f.fluid_level == 8 && !f.fluid_falling))
    }
    /// getOpenWaterTypeForBlock: 0 above water, 1 inside water, 2 invalid.
    fn open_water_type(&self, x: i32, y: i32, z: i32) -> u8 {
        let state = self.world.block(x, y, z);
        let f = self.res.facts().get(state);
        // `!state.isAir()`: cave_air and void_air are air too.
        if self.res.facts().is_air(state) || &*f.name == "minecraft:lily_pad" {
            return 0;
        }
        if f.fluid == Fluid::Water
            && f.fluid_level == 8
            && !f.fluid_falling
            && !f.full_collision
            && !f.legacy_solid
        {
            1
        } else {
            2
        }
    }
    /// calculateOpenWater over the 5x4x5 area around the hook.
    fn calculate_open_water(&self, b: [i32; 3]) -> bool {
        let mut previous = 2u8;
        for dy in -1..=2 {
            let mut layer = None;
            for dx in -2..=2 {
                for dz in -2..=2 {
                    let t = self.open_water_type(b[0] + dx, b[1] + dy, b[2] + dz);
                    layer = Some(match layer {
                        None => t,
                        Some(l) if l == t => l,
                        Some(_) => 2,
                    });
                }
            }
            let layer = layer.unwrap_or(2);
            match layer {
                0 if previous == 2 => return false,
                1 if previous == 0 => return false,
                2 => return false,
                _ => {}
            }
            previous = layer;
        }
        true
    }
    /// `FishingHook.catchingFish`.
    fn catching_fish(&mut self, h: &mut Hook, b: [i32; 3]) {
        let mut speed = 1;
        let above = [b[0], b[1] + 1, b[2]];
        let sky = self.world.light(above[0], above[1], above[2]) >> 4 == 15;
        // Level.isRainingAt: rain (not snow) reaches the position.
        if h.random.next_float() < 0.25
            && self.with_level(|b, level, _| {
                b.is_raining_at(level, BlockPos::new(above[0], above[1], above[2]))
            })
        {
            speed += 1;
        }
        if h.random.next_float() < 0.5 && !sky {
            speed -= 1;
        }
        let at = [h.position.x, h.position.y, h.position.z];
        if h.nibble > 0 {
            h.nibble -= 1;
            if h.nibble <= 0 {
                h.time_until_lured = 0;
                h.time_until_hooked = 0;
            }
        } else if h.time_until_hooked > 0 {
            h.time_until_hooked -= speed;
            if h.time_until_hooked > 0 {
                // The fish swimming up: a bubble now and then, and a fishing
                // particle to each side of its path.
                h.fish_angle += h.random.triangle(0.0, 9.188) as f32;
                let angle = h.fish_angle * (std::f64::consts::PI / 180.0) as f32;
                let (sin, cos) = (trig::sin(f64::from(angle)), trig::cos(f64::from(angle)));
                let distance = h.time_until_hooked as f32 * 0.1;
                let fish = [
                    h.position.x + f64::from(sin * distance),
                    f64::from(h.position.y.floor() as f32 + 1.0),
                    h.position.z + f64::from(cos * distance),
                ];
                if self.water_block(fish) {
                    if h.random.next_float() < 0.15 {
                        let spread = [f64::from(sin), 0.1, f64::from(cos)];
                        let at = [fish[0], fish[1] - f64::from(0.1f32), fish[2]];
                        self.send_particles(ParticleType::Bubble, at, spread, 0.0, 1);
                    }
                    let (x, z) = (sin * 0.04, cos * 0.04);
                    for side in [1.0f32, -1.0] {
                        let spread = [f64::from(z * side), 0.01, f64::from(-x * side)];
                        self.send_particles(ParticleType::Fishing, fish, spread, 1.0, 0);
                    }
                }
            } else {
                // The mods hear a server player's fish bite, and may call it
                // off: the wait starts over.
                if let (Some(uuid), Some(name)) =
                    (self.lan_acting_uuid, self.lan_acting_name.clone())
                {
                    let mut cancel = false;
                    self.native_player_fish(uuid, &name, 1, &mut cancel);
                    if cancel {
                        h.time_until_lured = 0;
                        h.time_until_hooked = 0;
                        return;
                    }
                }
                let pitch = 1.0 + (h.random.next_float() - h.random.next_float()) * 0.4;
                self.audio.play(
                    "minecraft:entity.fishing_bobber.splash",
                    Some(at),
                    0.25,
                    pitch,
                );
                // The bite: bubbles and fishing particles around the bobber.
                let at = [h.position.x, h.position.y + 0.5, h.position.z];
                let count = (1.0 + SIZE as f32 * 20.0) as u32;
                let spread = [SIZE, 0.0, SIZE];
                for kind in [ParticleType::Bubble, ParticleType::Fishing] {
                    self.send_particles(kind, at, spread, f64::from(0.2f32), count);
                }
                h.trigger_bite(self.world.game_time);
            }
        } else if h.time_until_lured > 0 {
            h.time_until_lured -= speed;
            let mut tease = 0.15f32;
            if h.time_until_lured < 20 {
                tease += (20 - h.time_until_lured) as f32 * 0.05;
            } else if h.time_until_lured < 40 {
                tease += (40 - h.time_until_lured) as f32 * 0.02;
            } else if h.time_until_lured < 60 {
                tease += (60 - h.time_until_lured) as f32 * 0.01;
            }
            if h.random.next_float() < tease {
                // A splash where a fish is teasing the bait.
                let angle = (h.random.next_float() * 360.0) * (std::f64::consts::PI / 180.0) as f32;
                let distance = h.random.next_float() * 35.0 + 25.0;
                let fish = [
                    h.position.x + f64::from(trig::sin(f64::from(angle)) * distance) * 0.1,
                    f64::from(h.position.y.floor() as f32 + 1.0),
                    h.position.z + f64::from(trig::cos(f64::from(angle)) * distance) * 0.1,
                ];
                if self.water_block(fish) {
                    let count = 2 + h.random.next_int_bound(2).unwrap_or(0) as u32;
                    let spread = [f64::from(0.1f32), 0.0, f64::from(0.1f32)];
                    self.send_particles(ParticleType::Splash, fish, spread, 0.0, count);
                }
            }
            if h.time_until_lured <= 0 {
                h.fish_angle = h.random.next_float() * 360.0;
                h.time_until_hooked = 20 + h.random.next_int_bound(61).unwrap_or(0);
            }
        } else {
            let range = h.medium.as_ref().and_then(|m| m.lure_ticks);
            h.time_until_lured = lure_wait(&mut h.random, range, h.lure);
        }
    }
    /// `catchingFish`'s check below a fish: the block under it is water.
    fn water_block(&self, fish: [f64; 3]) -> bool {
        let state = self.world.block(
            fish[0].floor() as i32,
            (fish[1] - 1.0).floor() as i32,
            fish[2].floor() as i32,
        );
        &*self.res.facts().get(state).name == "minecraft:water"
    }
    /// `ServerLevel.sendParticles` of a simple particle.
    fn send_particles(
        &mut self,
        kind: ParticleType,
        at: [f64; 3],
        spread: [f64; 3],
        speed: f64,
        count: u32,
    ) {
        let options = ParticleOptions::simple(kind);
        self.particles
            .send_particles(&options, at, spread, speed, count);
        // The players a server serves are sent them too.
        self.lan_send_particles(super::lan_particles::QueuedParticle {
            dimension: self.dim.id(),
            options: options.into(),
            state: None,
            at,
            spread,
            speed: [speed; 3],
            count: count as i32,
            randomization: 0,
            force: false,
        });
    }
    fn fishing_owner(&self, hook: &Hook) -> Option<Vec3> {
        let player = self.player.as_ref()?;
        (!player.health.dead_or_dying()
            && !self.spectator()
            && hook.position.distance_squared(player.position) <= 1024.0)
            .then_some(player.position)
    }

    /// The guest turn handles a hook in its owner's level. A cast left
    /// behind gets its turn with the original level's entities instead.
    pub(super) fn tick_fishing(&mut self) {
        if self.lan_acting.is_none()
            && let Some(host) = &self.lan
        {
            let away: Vec<_> = host
                .hub
                .guests
                .iter()
                .filter(|g| g.dimension != self.dim.id())
                .filter_map(|g| {
                    let hook = hook_in(&host.play.get(&g.conn)?.hook, self.dim)?;
                    self.hook_ticks(hook).then_some(g.conn)
                })
                .collect();
            if !away.is_empty() {
                self.refresh_hook_targets();
            }
            for conn in away {
                self.as_guest(conn, |game| game.tick_owned_hook());
            }
        }
        self.tick_owned_hook();
    }

    fn hook_ticks(&self, hook: &Hook) -> bool {
        self.tickets.levels().entity_ticking_at(
            hook.position.x.floor() as i32,
            hook.position.z.floor() as i32,
        )
    }

    /// `FishingHook.tick`. Even the owner checks wait for entity ticks.
    fn tick_owned_hook(&mut self) {
        if !hook_in(&self.hook, self.dim).is_some_and(|h| self.hook_ticks(h)) {
            return;
        }
        let Some(hook) = self.hook.extract() else {
            return;
        };
        let (id, join) = (hook.id, hook.join);
        let from = hook.position;
        match self.tick_fishing_extracted(hook) {
            Some(hook) => {
                let to = hook.position;
                self.hook.put_back(hook);
                self.entity_section_step(id, [from.x, from.y, from.z], [to.x, to.y, to.z]);
            }
            None => self.hook.retire_extracted(id, join),
        }
    }
    fn tick_fishing_extracted(&mut self, mut h: Hook) -> Option<Hook> {
        h.needs_sync = false;
        let owner = self.fishing_owner(&h)?;
        if !self.holds_rod() {
            return None;
        }
        h.tick_count += 1;
        // The players it can catch, as they stand now (the host's own hook;
        // guests' hooks use the ones taken as their turns start).
        if self.lan_acting.is_none() && matches!(h.state, State::Flying | State::Hooked(_)) {
            self.refresh_hook_targets();
        }
        h.previous = h.position;
        if h.on_ground {
            h.life += 1;
            if h.life >= 1200 {
                return None;
            }
        } else {
            h.life = 0;
        }
        let b = [
            h.position.x.floor() as i32,
            h.position.y.floor() as i32,
            h.position.z.floor() as i32,
        ];
        let liquid = self.water_height(b[0], b[1], b[2]).map_or(0.0, |w| w.0);
        // Out of water, a mod may say the bobber floats here all the same.
        let medium = if liquid > 0.0 || matches!(h.state, State::Hooked(_)) {
            None
        } else {
            // Back in its slot while asked, so the mod can read it through `event.entity`.
            let (id, position) = (h.id, h.position);
            self.hook.put_back(h);
            let medium = self.hook_medium(id, position, Some(owner));
            h = self.hook.extract()?;
            medium
        };
        match &medium {
            Some(m) => {
                h.medium = Some(HookMedium {
                    loot_table: m.loot_table.as_ref().map(ToString::to_string),
                    lure_ticks: m.lure_ticks,
                })
            }
            None if liquid > 0.0 => h.medium = None,
            None => {}
        }
        let in_water = liquid > 0.0 || medium.is_some();
        match h.state {
            State::Flying => {
                if in_water {
                    h.velocity =
                        Vec3::new(h.velocity.x * 0.3, h.velocity.y * 0.2, h.velocity.z * 0.3);
                    h.state = State::Bobbing;
                    return Some(h);
                }
                // checkCollision: find the first block and entity on the movement
                // segment so a fast hook cannot tunnel or catch through a wall.
                let to = h.position.add_vector(h.velocity);
                let block_hit = self.hook_block_hit(h.position, to);
                // `clipIncludingBorder`: a cast that would leave the world
                // border stops on it, and entities past it are out of reach.
                let block_end = block_hit.map_or(to, |hit| hit.location);
                let border = self.hook_border_stop(h.position, block_end);
                let entity_end = border.map_or(block_end, |b| b.at);
                let block_hit = block_hit.filter(|_| border.is_none());
                let owner = self.lan_acting;
                let hook_owner = self.hook_owner();
                // `Projectile.canHitEntity`: nothing sharing the owner's
                // root vehicle is hit — not the vehicle itself, nor a fellow
                // passenger on it, nor the owner. A target's own vehicle is
                // its direct one where it has one (a stand's, a guest's), and
                // the root walk follows non-mob intermediates (a stand, a
                // slot-linked boat/cart/TNT) instead of stopping at them.
                let owner_root = self.hook_root_vehicle(hook_owner.0, hook_owner.1);
                let in_tree = |target: (u32, Option<u32>)| {
                    self.hook_root_vehicle(target.0, target.1) == owner_root
                };
                // `Projectile.checkLeftOwner`, before the move: the rule above
                // holds only until the bobber's box, grown by its motion and by
                // 1, touches nothing pickable in the angler's vehicle tree.
                if !h.left_owner {
                    let reach = h
                        .bounds()
                        .expand_towards(h.velocity)
                        .inflate(Vec3::new(1.0, 1.0, 1.0));
                    h.left_owner = !self.hook_tree_near(reach, &in_tree);
                }
                let left_owner = h.left_owner;
                let shares_root = |target: (u32, Option<u32>)| !left_owner && in_tree(target);
                let guest_vehicle = |conn: Option<u32>| {
                    conn.and_then(|c| {
                        self.lan
                            .as_ref()
                            .and_then(|h| h.hub.guests.iter().find(|g| g.conn == c))
                            .and_then(|g| g.vehicle)
                    })
                };
                let hit = first_entity_hit(
                    h.position,
                    entity_end,
                    entity_hit_margin(h.tick_count),
                    self.mobs
                        .iter()
                        .filter(|m| m.alive() && !shares_root((m.id, m.extra.mount)))
                        .map(|m| (m.id, m.bounds()))
                        .chain(
                            self.creatures
                                .hook_targets
                                .iter()
                                .filter(|t| {
                                    t.conn != owner && !shares_root((t.id, guest_vehicle(t.conn)))
                                })
                                .map(|t| (t.id, t.bounds)),
                        )
                        .chain(
                            self.armor_stands
                                .iter()
                                .filter(|a| {
                                    a.health > 0.0 && !a.marker && !shares_root((a.id, a.vehicle))
                                })
                                .map(|a| (a.id, a.bounds())),
                        )
                        .chain(
                            self.boats
                                .iter()
                                .filter(|b| !shares_root((b.id, None)))
                                .map(|b| (b.id, b.bounds())),
                        )
                        .chain(minecart_hook_targets(self.carts.iter(), &shares_root))
                        // `FishingHook.canHitEntity` exempts a live ItemEntity
                        // from the root-vehicle rule: a dropped item is hooked
                        // even where it shares the owner's root vehicle.
                        .chain(self.dropped.iter().map(|i| (i.id, i.bounds())))
                        .chain(
                            self.tnts
                                .iter()
                                .filter(|t| t.id != 0 && !shares_root((t.id, None)))
                                .map(|t| (t.id, t.bounds())),
                        ),
                );
                let impact = match (hit, block_hit) {
                    (Some((id, at)), _) => horizon_client::projectiles::Hit::Entity {
                        who: horizon_client::mobs::Who::Mob(id),
                        at,
                    },
                    (None, Some(hit)) => horizon_client::projectiles::Hit::Block {
                        pos: [hit.block.x, hit.block.y, hit.block.z],
                        face: hit.direction.normal(),
                        at: hit.location,
                    },
                    (None, None) => horizon_client::projectiles::Hit::None,
                };
                let (hook, canceled) = self.fishing_impact(h, impact)?;
                h = hook;
                // A veto skips only hit handling; Entity.move below still
                // stops a flying bobber against solid collision shapes.
                if let Some((id, _)) = hit.filter(|_| !canceled) {
                    let breeze = self
                        .mobs
                        .iter()
                        .find(|m| {
                            m.id == id && m.species() == horizon_client::mobs::Species::Breeze
                        })
                        .map(|m| [m.position.x, m.position.y, m.position.z]);
                    match h.hit_entity(id, breeze.is_some()) {
                        EntityCollision::Deflected { first } => {
                            if first {
                                self.audio.play(
                                    "minecraft:entity.breeze.deflect",
                                    breeze,
                                    1.0,
                                    1.0,
                                );
                            }
                        }
                        EntityCollision::Hooked => {
                            // Projectile.onHit on an entity: PROJECTILE_LAND.
                            self.projectile_landed_event(
                                h.id,
                                Some(horizon_client::mobs::Who::Player),
                                [h.position.x, h.position.y, h.position.z],
                            );
                            return Some(h);
                        }
                    }
                } else if let Some(hit) = block_hit.filter(|_| !canceled && hit.is_none()) {
                    let projectile = ProjectileHitter {
                        id: h.id,
                        owner: Some(horizon_client::mobs::Who::Player),
                        guest: self.lan_acting,
                        arrow: false,
                        kind: "minecraft:fishing_bobber",
                        position: h.position,
                    };
                    let pos = [hit.block.x, hit.block.y, hit.block.z];
                    let face = hit.direction.normal();
                    if let Err(error) =
                        self.projectile_block_impact(&projectile, pos, hit.location, face)
                    {
                        log::error!("fishing block impact: {error}");
                    }
                    self.target_block_hit(
                        &projectile,
                        |g| Some(g.hook_nbt(&h)),
                        pos,
                        hit.location,
                        face,
                    );
                    // Projectile.onHit on a block: PROJECTILE_LAND.
                    self.projectile_landed_event(
                        h.id,
                        Some(horizon_client::mobs::Who::Player),
                        [hit.location.x, hit.location.y, hit.location.z],
                    );
                    h.velocity = rebound(h.velocity, hit.location, h.position);
                } else if border.is_some() && hit.is_none() {
                    h.border_bounce();
                }
            }
            State::Hooked(id) => {
                // updateHookedEntity: ride the hooked mob, player or item at 0.8 of its height.
                let hooked = self
                    .mobs
                    .iter()
                    .find(|m| m.id == id && m.alive())
                    .map(|m| (m.position, f64::from(m.height())))
                    .or_else(|| {
                        self.creatures
                            .hook_targets
                            .iter()
                            .find(|t| t.id == id)
                            .map(|t| {
                                let (lo, hi) = (t.bounds.min_position(), t.bounds.max_position());
                                (
                                    Vec3::new((lo.x + hi.x) / 2.0, lo.y, (lo.z + hi.z) / 2.0),
                                    hi.y - lo.y,
                                )
                            })
                    })
                    .or_else(|| {
                        self.armor_stands.iter().find(|a| a.id == id).map(|a| {
                            let b = a.bounds();
                            (a.position, b.max_position().y - b.min_position().y)
                        })
                    })
                    .or_else(|| {
                        self.boats
                            .iter()
                            .find(|b| b.id == id)
                            .map(|b| (b.position, super::boats::HEIGHT))
                    })
                    .or_else(|| {
                        self.carts
                            .iter()
                            .find(|c| c.id == id)
                            .map(|c| (c.position, super::minecarts::HEIGHT))
                    })
                    .or_else(|| {
                        self.dropped
                            .iter()
                            .find(|i| i.id == id)
                            .map(|i| (i.position, horizon_client::entities::ItemEntity::WIDTH))
                    })
                    .or_else(|| {
                        self.tnts
                            .iter()
                            .find(|t| t.id != 0 && t.id == id)
                            .map(|t| (t.position, super::tnt::PrimedTnt::SIZE))
                    });
                match hooked {
                    Some((at, height)) => h.position = Vec3::new(at.x, at.y + height * 0.8, at.z),
                    None => h.state = State::Flying,
                }
                return Some(h);
            }
            State::Bobbing => {
                let v = h.velocity;
                let mut force = match &medium {
                    Some(m) => h.position.y + v.y - lifting_surface(m, b[1]),
                    None => h.position.y + v.y - f64::from(b[1]) - f64::from(liquid),
                };
                if force.abs() < 0.01 {
                    force += force.signum() * 0.1;
                }
                let r = f64::from(h.random.next_float());
                h.velocity = Vec3::new(v.x * 0.9, v.y - force * r * 0.2, v.z * 0.9);
                if h.nibble <= 0 && h.time_until_hooked <= 0 {
                    h.open_water = true;
                } else {
                    // A medium has no water around it to be open: it counts as open.
                    h.open_water = h.open_water
                        && h.out_of_water < 10
                        && (medium.is_some() || self.calculate_open_water(b));
                }
                if in_water {
                    h.out_of_water = (h.out_of_water - 1).max(0);
                    if h.nibble > 0 {
                        let mut sync_random = synchronized_random(h.uuid, self.world.game_time);
                        let dip = -0.1
                            * f64::from(sync_random.next_float())
                            * f64::from(sync_random.next_float());
                        h.velocity.y += dip;
                    }
                    self.catching_fish(&mut h, b);
                } else {
                    h.out_of_water = (h.out_of_water + 1).min(10);
                }
            }
        }
        if !in_water && !h.on_ground {
            h.velocity.y -= f64::from(0.03_f32);
        }
        let mut scene = SceneCollisions {
            world: &self.world,
            binding: self.collision,
            subject: None,
        };
        // The bobber's Entity.move goes through the move gate (arismoko/horizon#2414); PR 1a
        // records the movement unchanged.
        let mut gate = horizon_client::move_gate::armed(
            &self.loop_context,
            h.id,
            "minecraft:fishing_bobber",
            horizon_world::entity_move::MoverType::SelfMovement,
            h.velocity,
        );
        let wanted = gate.delta();
        if let Ok(moved) = horizon_client::move_gate::scene_resolve(
            &mut gate,
            &mut scene,
            bounds(h.position),
            wanted,
            0.0,
            h.on_ground,
        ) {
            let horizontal =
                (moved.x - wanted.x).abs() > 1.0e-7 || (moved.z - wanted.z).abs() > 1.0e-7;
            h.on_ground = wanted.y < 0.0 && moved.y > wanted.y;
            h.position = Vec3::new(
                h.position.x + moved.x,
                h.position.y + moved.y,
                h.position.z + moved.z,
            );
            if h.state == State::Flying && (h.on_ground || horizontal) {
                h.velocity = Vec3::ZERO;
            }
        }
        self.entity_powder_snow_particles(h.previous, h.position, h.bounds(), h.velocity, false);
        h.velocity = Vec3::new(
            h.velocity.x * 0.92,
            h.velocity.y * 0.92,
            h.velocity.z * 0.92,
        );
        Some(h)
    }
    /// `FishingRodHookedTrigger.trigger`'s `entity`: `hook.getHookedIn()` as
    /// the predicates see it (a mob, a dropped item, TNT, an armor stand, a
    /// boat, a minecart or a player), and the stack of a hooked `ItemEntity`.
    fn hooked_entity_view(&self, id: u32) -> Option<(EntityView, Option<ItemStack>)> {
        use super::commands::Target;
        if let Some(m) = self.mobs.iter().find(|m| m.id == id) {
            return Some((self.mob_entity(m), None));
        }
        if let Some(item) = self.dropped.iter().find(|i| i.id == id) {
            return Some((self.item_entity_view(item), Some(item.stack.clone())));
        }
        if let Some(b) = self.boats.iter().find(|b| b.id == id) {
            return Some((self.boat_entity(b), None));
        }
        let target = if self.tnts.iter().any(|t| t.id != 0 && t.id == id) {
            Target::Tnt(id)
        } else if self.armor_stands.iter().any(|a| a.id == id) {
            Target::Stand(id)
        } else if self.carts.iter().any(|c| c.id == id) {
            Target::Cart(id)
        } else {
            let t = self.creatures.hook_targets.iter().find(|t| t.id == id)?;
            Target::Guest(t.conn?)
        };
        Some((self.entity_view_of(target), None))
    }
    /// The players a hook can catch: everyone but spectators and the dead
    /// (`Projectile.canHitEntity`), the host and the guests in the level.
    pub(super) fn refresh_hook_targets(&mut self) {
        let Some(host) = self.lan.as_ref() else {
            return;
        };
        let mut targets = Vec::new();
        for g in &host.hub.guests {
            if host.hub.here(g) && g.loaded && !g.dead && !g.spectator() {
                targets.push(HookTarget {
                    id: g.entity_id as u32,
                    conn: Some(g.conn),
                    bounds: guest_bounds(g),
                });
            }
        }
        self.creatures.hook_targets = targets;
    }
    /// `FishingHook.pullEntity` on the players the hooks reeled in this tick
    /// pulled: their velocity moves, and a guest's reaches their client.
    pub(super) fn flush_hook_pulls(&mut self) {
        let pulls = std::mem::take(&mut self.creatures.hook_pulls);
        for (id, delta) in pulls {
            let push = |g: &mut Self| {
                if let Some(p) = g.player.as_mut() {
                    p.velocity = p.velocity.add_vector(delta);
                }
            };
            let conn = self.lan.as_ref().and_then(|host| {
                host.hub
                    .guests
                    .find_entity(id as i32, |_| true)
                    .map(|g| g.conn)
            });
            if let Some(conn) = conn {
                self.guest_hit_by(conn, push);
            }
        }
    }
    /// `FishingRodCast`: the stack in the arm holding the rod
    /// (`FishingHookRenderer.getHoldingArm`) while the hook is out.
    pub(super) fn cast_rod(&self) -> Option<&ItemStack> {
        self.hook.as_ref()?;
        if self.main_hand_rod() {
            self.held()
        } else {
            self.offhand.as_ref()
        }
    }
    pub(super) fn main_hand_rod(&self) -> bool {
        self.held().is_some_and(|s| self.can_cast_rod(s))
    }
    /// The hook's position this frame.
    fn hook_position(&self, alpha: f64) -> Option<glam::DVec3> {
        let h = self.hook.as_ref()?;
        let lerp = |a: f64, b: f64| a + (b - a) * alpha;
        Some(glam::DVec3::new(
            lerp(h.previous.x, h.position.x),
            lerp(h.previous.y, h.position.y),
            lerp(h.previous.z, h.position.z),
        ))
    }
    /// FishingHookRenderer: the bobbers (this player's and the others' a
    /// server tracks), camera-facing half-block quads centred on the hooks.
    pub(super) fn fishing_geometry(
        &self,
        camera: glam::DVec3,
        alpha: f64,
    ) -> impl Fn(Option<&RemoteHook>, &mut Vec<Vertex>) + '_ {
        let sprite = self
            .gui
            .atlas
            .sprites
            .get("entity/fishing/fishing_hook")
            .copied();
        let forward = glam::DVec3::from_array(view_vector(self.yaw, self.pitch));
        let right = forward.cross(glam::DVec3::Y).normalize_or_zero();
        let up = right.cross(forward).normalize_or_zero();
        let s = 0.25;
        move |hook, out| {
            let Some(r) = sprite else { return };
            let p = if let Some(h) = hook {
                if !self.mobs.iter().any(|m| m.id == h.owner) {
                    return;
                }
                let p = h.previous.lerp(h.position, alpha);
                glam::DVec3::new(p.x, p.y, p.z)
            } else {
                let Some(p) = self.hook_position(alpha) else {
                    return;
                };
                p
            };
            if !self.mod_entity_pre(camera, out, || {
                let (id, previous, position) = match hook {
                    Some(h) => (h.id, h.previous, h.position),
                    None => self.hook.as_ref().map_or((0, Vec3::ZERO, Vec3::ZERO), |h| {
                        (h.id, h.previous, h.position)
                    }),
                };
                super::native_thing_draw::Thing::new(
                    id,
                    "minecraft:fishing_bobber",
                    alpha as f32,
                    super::entity_culling::at(previous),
                    super::entity_culling::at(position),
                )
                .in_run()
            }) {
                return;
            }
            let uv = [[r.u0, r.v1], [r.u1, r.v1], [r.u1, r.v0], [r.u0, r.v0]];
            let light =
                self.world
                    .light(p.x.floor() as i32, p.y.floor() as i32, p.z.floor() as i32);
            let packed = (u32::from(light >> 4) * 16) | ((u32::from(light & 15) * 16) << 8);
            let corners = [
                p - right * s - up * s,
                p + right * s - up * s,
                p + right * s + up * s,
                p - right * s + up * s,
            ];
            for (v, uv) in corners.iter().zip(uv) {
                out.push(Vertex {
                    normal: [0; 4],
                    pos: (*v - camera).as_vec3().to_array(),
                    uv,
                    layer: 0,
                    color: 0xFFFF_FFFF,
                    light: packed,

                    glint_uv: [0.0, 0.0],
                });
            }
        }
    }
    /// FishingHookRenderer: each line, 16 black `lines` segments sagging
    /// from a quarter block above the hook to the rod in its owner's hand,
    /// `width` pixels wide (`Window.getAppropriateLineWidth`).
    pub(super) fn fishing_line(&self, alpha: f64, size: [u32; 2]) -> Vec<Line> {
        let own = self
            .hook_position(alpha)
            .filter(|_| {
                self.hook
                    .as_ref()
                    .is_some_and(|h| !self.render_canceled(h.id))
            })
            .zip(self.rod_hand_position(alpha, size));
        let width = horizon_client::gfx::outline_width(size[0]);
        let mut lines = Vec::new();
        for (hook, hand) in own.into_iter().chain(self.remote_hook_ends(alpha)) {
            let offset = (hand - (hook + glam::DVec3::new(0.0, 0.25, 0.0))).as_vec3();
            let point = |a: f32| {
                let y = offset.y * (a * a + a) * 0.5 + 0.25;
                hook + glam::Vec3::new(offset.x * a, y, offset.z * a).as_dvec3()
            };
            lines.extend((0..16).map(|i| Line {
                start: point(i as f32 / 16.0).to_array(),
                end: point((i + 1) as f32 / 16.0).to_array(),
                color: 0xFF00_0000,
                width,
            }));
        }
        lines
    }
    /// `FishingHookRenderer.getPlayerHandPos`: on the near plane in first
    /// person, beside the body otherwise.
    fn rod_hand_position(&self, alpha: f64, size: [u32; 2]) -> Option<glam::DVec3> {
        let p = self.player.as_ref()?;
        let right_arm = self.main_hand_rod() != self.settings.main_hand_left;
        let invert: f32 = if right_arm { 1.0 } else { -1.0 };
        let swing = trig::sin(f64::from(
            // In first person the line leaves the hand as it is drawn.
            if self.camera_type.is_first_person() {
                self.first_person_swing().animation(alpha as f32)
            } else {
                self.swing.animation(alpha as f32)
            }
            .sqrt()
                * std::f32::consts::PI,
        ));
        let feet = self.previous_position.lerp(p.position, alpha);
        let eye = glam::DVec3::new(feet.x, feet.y + f64::from(p.dimensions.eye_height), feet.z);
        if self.camera_type.is_first_person() {
            let fov = self.settings.fov as i32 as f32;
            // Camera.getNearPlane(fov).getPointOnPlane(invert * 0.525, -0.1).
            let aspect = f64::from(size[0]) / f64::from(size[1].max(1));
            let height =
                (f64::from(fov * (std::f64::consts::PI / 180.0) as f32) / 2.0).tan() * 0.05;
            let forward = glam::DVec3::from_array(view_vector(self.yaw, self.pitch));
            let left = -forward.cross(glam::DVec3::Y).normalize_or_zero();
            let up = forward.cross(left).normalize_or_zero();
            let point = forward * 0.05 + up * (height * -0.1)
                - left * (height * aspect * f64::from(invert * 0.525));
            let point = point * (960.0 / f64::from(fov));
            // Vec3.yRot(swing * 0.5), then xRot(-swing * 0.7).
            let (s, c) = (
                f64::from(trig::sin(f64::from(swing * 0.5))),
                f64::from(trig::cos(f64::from(swing * 0.5))),
            );
            let point = glam::DVec3::new(
                point.x * c + point.z * s,
                point.y,
                point.z * c - point.x * s,
            );
            let (s, c) = (
                f64::from(trig::sin(f64::from(-swing * 0.7))),
                f64::from(trig::cos(f64::from(-swing * 0.7))),
            );
            let point = glam::DVec3::new(
                point.x,
                point.y * c + point.z * s,
                point.z * c - point.y * s,
            );
            Some(eye + point)
        } else {
            let model = self.player_model.as_ref()?;
            let body = mod_api::client::camera::lerp(
                alpha as f32,
                model.previous_body_yaw,
                model.body_yaw,
            );
            // `LivingEntity.getScale` is a float in vanilla.
            let scale = p.attribute_value("minecraft:scale").unwrap_or(1.0) as f32;
            Some(eye + rod_hand_offset(invert, body, p.pose == Pose::Crouching, scale))
        }
    }
}

/// `FishingHookRenderer.getPlayerHandPos` outside first person: beside the
/// body, turned by the body yaw. The hand offsets (`0.35`, `0.8`, `0.45`)
/// scale with the player's `minecraft:scale` (`LivingEntity.getScale`);
/// the crouch dip does not.
fn rod_hand_offset(invert: f32, body_yaw: f32, crouching: bool, scale: f32) -> glam::DVec3 {
    let scale = f64::from(scale);
    let angle = f64::from(body_yaw * (std::f64::consts::PI / 180.0) as f32);
    let (sin, cos) = (f64::from(trig::sin(angle)), f64::from(trig::cos(angle)));
    let right = f64::from(invert) * 0.35 * scale;
    // The dip approximates vanilla's arms sinking 3.2 model pixels; 1.8.9's crouch
    // pose leaves them where they are, so no dip applies.
    let crouch = if crouching && !horizon_client::mobs::anim::legacy_crouch_pose() {
        -0.1875
    } else {
        0.0
    };
    glam::DVec3::new(
        -cos * right - sin * (0.8 * scale),
        crouch - 0.45 * scale,
        -sin * right + cos * (0.8 * scale),
    )
}
impl Game<'_> {
    /// FishingRodItem.use's inputs after the real cast, for command parity.
    pub(super) fn fishing_cast_settings(&self) -> Option<(i32, i32)> {
        self.hook.as_ref().map(|hook| (hook.lure, hook.luck))
    }

    /// The hooks drawn here, with their owners' ids (0 for this player's own).
    pub(super) fn hooks_status(&self) -> Vec<serde_json::Value> {
        let at = |p: Vec3| [p.x, p.y, p.z];
        let own = self.hook.iter().map(|h| (h.id, 0, h.position));
        let others = self
            .remote_hooks
            .iter()
            .map(|h| (h.id, h.owner, h.position));
        own.chain(others)
            .map(|(id, owner, p)| {
                serde_json::json!({"id": id, "kind": "minecraft:fishing_bobber", "owner": owner, "position": at(p)})
            })
            .collect()
    }
    /// The local player's fishing hook: its position, whether a fish is biting
    /// (`nibble > 0` -- the server's DATA_BITING on a server, the local bite timer in a
    /// single-player world), and whether its block is in open water right now
    /// (`FishingHook.calculateOpenWater`, live at read time, not the loot-time tracked
    /// flag the bobbing tick forces back to true during the lure wait). None when no
    /// hook is out.
    pub(in crate::game) fn local_fishing_hook(&self) -> Option<(Vec3, bool, bool)> {
        let hook = self.hook.as_ref()?;
        let block = [
            hook.position.x.floor() as i32,
            hook.position.y.floor() as i32,
            hook.position.z.floor() as i32,
        ];
        Some((
            hook.position,
            hook.nibble > 0,
            self.calculate_open_water(block),
        ))
    }
    /// The cast hooks of the level in place and who cast each: the player in
    /// place, then the guests here. A guest displaced by a nested swap holds
    /// someone else's hook for the moment, so theirs is left out.
    pub(in crate::game) fn fishing_hooks_here(
        &self,
    ) -> impl Iterator<Item = (&Hook, super::commands::Target)> {
        use super::commands::Target;
        let own = hook_in(&self.hook, self.dim)
            .into_iter()
            .map(|hook| (hook, Target::Player));
        let guests = self.lan.iter().flat_map(|host| {
            host.hub
                .guests
                .iter()
                .filter(|g| {
                    self.lan_acting != Some(g.conn) && !self.lan_guest_swaps.contains(&g.conn)
                })
                .filter_map(|g| Some((hook_in(&host.play.get(&g.conn)?.hook, self.dim)?, g.conn)))
                .map(|(hook, conn)| (hook, Target::Guest(conn)))
        });
        own.chain(guests)
    }
    /// The cast hook with an entity id, and who cast it.
    pub(in crate::game) fn fishing_hook_by_id(
        &self,
        id: u32,
    ) -> Option<(&Hook, super::commands::Target)> {
        use horizon_client::join_seq::residency::{
            Kind, Source,
            table::{EntityLookup, SourceEntity},
        };
        let found = self
            .resident_entities
            .table
            .borrow_mut()
            .server_entity_lookup(id, |at| {
                if at.owner.kind != Kind::Hook {
                    return None;
                }
                let source = self.specialized_resident_source(at)?;
                let super::player_residency::SpecializedSource::Hook(hook) = source.value.0 else {
                    return None;
                };
                let Source::Hook { caster } = at.source else {
                    return None;
                };
                Some(SourceEntity {
                    id: hook.id(),
                    value: (
                        hook,
                        caster.map_or(
                            super::commands::Target::Player,
                            super::commands::Target::Guest,
                        ),
                    ),
                })
            });
        match found {
            EntityLookup::Found { value, .. } => Some(value),
            EntityLookup::Taken | EntityLookup::Missing => None,
        }
    }
    /// Mutable access to the cast hook with an entity id.
    pub(in crate::game) fn fishing_hook_by_id_mut(&mut self, id: u32) -> Option<&mut Hook> {
        use horizon_client::join_seq::residency::{Kind, Source, table::EntityLookup};
        let found = self
            .resident_entities
            .table
            .borrow_mut()
            .server_entity_lookup(id, |at| self.locate_server_resident_owner(at));
        let EntityLookup::Found { location, .. } = found else {
            return None;
        };
        if location.owner.kind != Kind::Hook {
            return None;
        }
        let Source::Hook { caster } = location.source else {
            return None;
        };
        if caster == self.lan_acting {
            self.hook.as_mut().filter(|h| h.id == id)
        } else {
            caster
                .and_then(|conn| self.lan.as_mut()?.play.get_mut(&conn))
                .and_then(|play| play.hook.as_mut())
                .filter(|h| h.id == id)
        }
    }
    /// Takes a cast hook out of the level (`Entity.discard`).
    pub(in crate::game) fn remove_fishing_hook(&mut self, id: u32) {
        use horizon_client::join_seq::residency::{Kind, Source, table::EntityLookup};
        let found = self
            .resident_entities
            .table
            .borrow_mut()
            .server_entity_lookup(id, |at| self.locate_server_resident_owner(at));
        let EntityLookup::Found { location, .. } = found else {
            return;
        };
        if location.owner.kind != Kind::Hook {
            return;
        }
        let Source::Hook { caster } = location.source else {
            return;
        };
        if caster == self.lan_acting {
            self.hook.discard();
        } else if let Some(play) = caster.and_then(|conn| self.lan.as_mut()?.play.get_mut(&conn)) {
            play.hook.discard();
        }
    }
    /// The hook for `horizon-ctl status`.
    pub(super) fn hook_status(&self) -> Option<serde_json::Value> {
        let h = self.hook.as_ref()?;
        Some(serde_json::json!({
            "state": format!("{:?}", h.state),
            "nibble": h.nibble,
            "lured_in": h.time_until_lured,
            "hooked_in": h.time_until_hooked,
            "open_water": h.open_water,
            "loot_table": h.medium.as_ref().and_then(|m| m.loot_table.clone()),
        }))
    }
}

/// A bobber a mod cast for an entity that is not a player (`entity_launch_fishing_hook`): flown
/// by the step a client takes for another player's hook, tracked with its owner so the clients
/// draw the line, and catching nothing. It lives in no level list and is not saved.
pub(in crate::game) struct NpcHook {
    id: u32,
    owner: u32,
    dim: &'static str,
    position: Vec3,
    velocity: Vec3,
    state: State,
    on_ground: bool,
    random: EntityRandom,
}

impl NpcHook {
    /// A bobber of entity `owner` starting at `at` in level `dim`, flying with `velocity`.
    pub(in crate::game) fn new(
        id: u32,
        owner: u32,
        dim: &'static str,
        at: Vec3,
        velocity: Vec3,
    ) -> Self {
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
    pub(in crate::game) fn owner(&self) -> u32 {
        self.owner
    }
    /// The level it flies in.
    pub(in crate::game) fn dim(&self) -> &'static str {
        self.dim
    }
    pub(in crate::game) fn position(&self) -> Vec3 {
        self.position
    }
    /// `FishingHook`'s entity for the players tracking it, as `Hook::track` sends a player's.
    pub(in crate::game) fn track(&self, out: &mut States) {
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

impl Game<'_> {
    /// One tick of an NPC bobber: the movement of `FishingHook.tick` without the fishing.
    pub(in crate::game) fn step_npc_hook(&mut self, hook: &mut NpcHook, owner: Vec3) {
        (hook.position, hook.velocity, hook.state, hook.on_ground) = self.client_hook_step(
            hook.id,
            Some(owner),
            (hook.position, hook.velocity, hook.state, hook.on_ground),
            &mut hook.random,
        );
    }
}

/// A hook a server tracks to this client (`FishingHook.recreateFromPacket`)
/// that another player cast: drawn where the server puts it, its line
/// running to that player's hand.
pub(super) struct RemoteHook {
    join: horizon_client::join_seq::JoinSeq,
    pub(super) id: u32,
    uuid: [i32; 4],
    pub(super) owner: u32,
    pub(super) owner_fishing: bool,
    pub(super) position: Vec3,
    pub(super) previous: Vec3,
    velocity: Vec3,
    state: State,
    on_ground: bool,
    lerp: HookLerp,
    pub(super) random: EntityRandom,
}

horizon_client::impl_joined!(RemoteHook);

fn push_remote_hook(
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

fn remove_remote_hook_from(hooks: &mut Vec<RemoteHook>, id: u32) {
    let owner = hooks.iter().find(|h| h.id == id).map(|h| h.owner);
    hooks.retain(|h| h.id != id);
    if let Some(owner) = owner {
        for h in hooks.iter_mut().filter(|h| h.owner == owner) {
            h.owner_fishing = false;
        }
    }
}

/// The `onGround` of a server's update (`handleMoveEntity`), except that a
/// hook resting on the ground stays so while the update does not lift it: the
/// server's tracker can send the flag a tick behind the landing.
fn resting(was: bool, at: Vec3, target: [f64; 3], sent: bool) -> bool {
    sent || (was && target[1] <= at.y + 1.0e-3)
}

/// `LinearInterpolationHandler`: where a server's update has a hook heading
/// and the steps left (`DEFAULT_INTERPOLATION_STEPS` 3).
#[derive(Default)]
pub(super) struct HookLerp {
    target: Vec3,
    steps: u32,
}
impl HookLerp {
    /// `interpolateTo`: a new target restarts the steps, the same one does not.
    fn start(&mut self, target: [f64; 3]) {
        let target = Vec3::new(target[0], target[1], target[2]);
        if self.steps == 0 || self.target != target {
            self.target = target;
            self.steps = 3;
        }
    }
    /// `doInterpolate`: a step of the way there.
    fn step(&mut self, at: Vec3) -> Vec3 {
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
    fn moved(&mut self, by: Vec3) {
        if self.steps > 0 {
            self.target = Vec3::new(
                self.target.x + by.x,
                self.target.y + by.y,
                self.target.z + by.z,
            );
        }
    }
}

impl Hook {
    pub(super) fn id(&self) -> u32 {
        self.id
    }
    /// `FishingHook.getHookedIn`, by entity id.
    pub(in crate::game) fn hooked_in(&self) -> Option<u32> {
        match self.state {
            State::Hooked(id) => Some(id),
            _ => None,
        }
    }
    /// `FishingHook.isOpenWaterFishing`.
    pub(in crate::game) fn open_water(&self) -> bool {
        self.open_water
    }
    #[cfg(test)]
    pub(in crate::game) fn set_hooked_in(&mut self, id: u32) {
        self.state = State::Hooked(id);
    }
    /// A server's update of this client's own hook (`handleMoveEntity` also
    /// sets `onGround`).
    pub(super) fn move_to(&mut self, target: [f64; 3], on_ground: bool) {
        self.on_ground = resting(self.on_ground, self.position, target, on_ground);
        self.lerp.start(target);
    }
}
impl RemoteHook {
    pub(super) fn bounds(&self) -> Aabb {
        bounds(self.position)
    }
    pub(super) fn id(&self) -> u32 {
        self.id
    }
    /// A server's update of another player's hook.
    pub(super) fn move_to(&mut self, target: [f64; 3], on_ground: bool) {
        self.on_ground = resting(self.on_ground, self.position, target, on_ground);
        self.lerp.start(target);
    }
}

impl Hook {
    /// This client's own hook as its server tracks it: drawn, never ticked here.
    pub(in crate::game) fn remote(id: u32, at: Vec3, uuid: [i32; 4]) -> Self {
        let mut random = random_source::entity();
        // Entity initializes a local UUID before recreateFromPacket replaces it.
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
    /// `FishingHook`'s entity for the players tracking it: the owner's id in
    /// its add packet, DATA_HOOKED_ENTITY (the hooked id plus one) and
    /// DATA_BITING when they differ from their defaults.
    fn track(&self, owner: i32, out: &mut States) {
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

impl Game<'_> {
    /// Fishing hooks are never saved. Unloading the chunk clears the
    /// owner's line even if the owner is playing in a different level.
    pub(super) fn unload_fishing_hooks(
        &mut self,
        chunks: &[std::sync::Arc<horizon_client::chunk::Chunk>],
    ) {
        if chunks.is_empty() {
            return;
        }
        let discard = |slot: &mut horizon_client::join_seq::ResidentSlot<Hook>| {
            if let Some(hook) = hook_in(slot, self.dim) {
                let x = hook.position.x.floor() as i32 >> 4;
                let z = hook.position.z.floor() as i32 >> 4;
                if chunks.iter().any(|c| c.x == x && c.z == z) {
                    slot.discard();
                }
            }
        };
        discard(&mut self.hook);
        if let Some(host) = &mut self.lan {
            for play in host.play.values_mut() {
                discard(&mut play.hook);
            }
        }
    }

    /// The hooks guests track: each player's in the level.
    pub(super) fn lan_hook_states(&self, out: &mut States) {
        let Some(host) = self.lan.as_ref() else {
            return;
        };
        for g in &host.hub.guests {
            if let Some(h) = host
                .play
                .get(&g.conn)
                .and_then(|p| hook_in(&p.hook, self.dim))
            {
                h.track(g.entity_id, out);
            }
        }
        let level = self.dim.id();
        for hook in self.npc_hooks.iter().filter(|h| h.dim() == level) {
            hook.track(out);
        }
    }

    /// `handleAddEntity` for a fishing bobber: this player's own becomes its
    /// hook (`Player.fishing`), another player's is drawn on its line to them.
    pub(super) fn spawn_remote_hook(
        &mut self,
        id: u32,
        uuid: [i32; 4],
        at: Vec3,
        velocity: Vec3,
        owner: i32,
    ) {
        let own = self.remote.as_ref().map(|r| r.entity_id);
        if own == Some(owner) {
            let mut hook = Hook::remote(id, at, uuid);
            hook.velocity = velocity;
            self.install_fishing_hook(hook);
        } else {
            push_remote_hook(&mut self.remote_hooks, id, owner as u32, at, velocity, uuid);
        }
    }

    /// `FishingHook.onSyncedDataUpdated`: this player's hook is biting
    /// (DATA_BITING), which `status` shows as a nibble.
    pub(super) fn remote_hook_data(&mut self, id: u32, values: &[(u8, i32, Value)]) {
        // DATA_HOOKED_ENTITY (the hooked id plus one, 0 for none): a hook on a
        // client follows what it hooked (`FishingHook.onSyncedDataUpdated`).
        let time = self.world.game_time;
        let hooked = |value: &Value| match value {
            Value::Int(v) if *v > 0 => State::Hooked(*v as u32 - 1),
            _ => State::Flying,
        };
        if let Some(h) = self
            .hook
            .as_mut()
            .filter(|h| h.id == id && self.remote.is_some())
        {
            for (index, _, value) in values {
                match (index, value) {
                    (9, Value::Bool(biting)) => {
                        h.nibble = i32::from(*biting);
                        if *biting {
                            h.velocity.y = bite_impulse(&mut synchronized_random(h.uuid, time));
                        }
                    }
                    (8, value) => h.state = hooked(value),
                    _ => {}
                }
            }
        } else if let Some(h) = self.remote_hooks.iter_mut().find(|h| h.id == id) {
            for (index, _, value) in values {
                match (index, value) {
                    (9, Value::Bool(biting)) => {
                        if *biting {
                            h.velocity.y = bite_impulse(&mut synchronized_random(h.uuid, time));
                        }
                    }
                    (8, value) => h.state = hooked(value),
                    _ => {}
                }
            }
        }
    }

    /// `FishingHook.handleEntityEvent(31)`: the server reeled in another
    /// player's hook (`FishingHook.retrieve`), and `pullEntity` moves what it
    /// hooked where that entity is simulated. On a client that is this player
    /// and the vehicle it controls (`Entity.canSimulateMovement`): a server
    /// leaves a player's own movement to its client, so without this a rod
    /// never pulls the player on a vanilla server.
    pub(super) fn remote_hook_event(&mut self, id: i32, event: i8) {
        if event != HOOK_PULL_EVENT {
            return;
        }
        let Some(own) = self.remote.as_ref().map(|r| r.entity_id as u32) else {
            return;
        };
        let Some(h) = self.remote_hooks.iter().find(|h| h.id == id as u32) else {
            return;
        };
        let State::Hooked(hooked) = h.state else {
            return;
        };
        // `getOwner() != null`: the angler must be in this client's level.
        let Some(owner) = self
            .mobs
            .iter()
            .find(|m| m.id == h.owner)
            .map(|m| m.position)
        else {
            return;
        };
        let hook = h.position;
        let pulled = |v: Vec3| pull_hooked(v, hook, owner);
        if hooked == own {
            if let Some(p) = self.player.as_mut() {
                p.velocity = pulled(p.velocity);
            }
        } else if self.controls_boat(hooked)
            && let Some(i) = self.boats.iter().position(|b| b.id == hooked)
        {
            // `controls_boat` holds for any vehicle it steers first: a mount falls through.
            self.boats.update(i, |b| b.velocity = pulled(b.velocity));
        } else if self.driven_mount().is_some_and(|m| m.id == hooked)
            && let Some(m) = self.mob_index.get_mut(&mut self.mobs, hooked)
        {
            m.velocity = pulled(m.velocity);
        }
    }

    /// `Entity.lerpMotion` for a hook a server tracks: the motion its own tick
    /// moves it on with between the tracker's updates.
    pub(super) fn remote_hook_motion(&mut self, id: u32, v: Vec3) -> bool {
        if self.remote.is_none() {
            return false;
        }
        if let Some(h) = self.hook.as_mut().filter(|h| h.id == id) {
            h.velocity = v;
        } else if let Some(h) = self.remote_hooks.iter_mut().find(|h| h.id == id) {
            h.velocity = v;
        } else {
            return false;
        }
        true
    }

    /// `FishingHook.tick` on a client: the interpolation step towards the
    /// server's last update, then its own movement between the tracker's
    /// updates (every five ticks), floating in water and riding what it
    /// hooked, as the server's does.
    pub(super) fn tick_remote_hooks(&mut self) {
        if self.remote.is_none() {
            return;
        }
        if let Some(mut h) = self.hook.extract() {
            h.previous = h.position;
            h.position = h.lerp.step(h.position);
            let before = h.position;
            let owner = self.player.as_ref().map(|p| p.position);
            (h.position, h.velocity, h.state, h.on_ground) = self.client_hook_step(
                h.id,
                owner,
                (h.position, h.velocity, h.state, h.on_ground),
                &mut h.random,
            );
            h.lerp.moved(h.position.subtract(before));
            self.hook.put_back(h);
        }
        let mut hooks = std::mem::take(&mut self.remote_hooks);
        for h in &mut hooks {
            h.previous = h.position;
            h.position = h.lerp.step(h.position);
            let before = h.position;
            let owner = self
                .mobs
                .iter()
                .find(|m| m.id == h.owner)
                .map(|m| m.position);
            (h.position, h.velocity, h.state, h.on_ground) = self.client_hook_step(
                h.id,
                owner,
                (h.position, h.velocity, h.state, h.on_ground),
                &mut h.random,
            );
            h.lerp.moved(h.position.subtract(before));
        }
        self.remote_hooks = hooks;
    }

    /// The fishing medium a mod says the hook at `position` floats in
    /// (`native_fishing_medium`), when it is in it.
    fn hook_medium(
        &mut self,
        id: u32,
        position: Vec3,
        owner: Option<Vec3>,
    ) -> Option<mod_api::FishingMedium> {
        let entity = mod_api::EntityRef::new(self.native_lifecycle.epoch()?, id);
        let api = |v: Vec3| mod_api::Vec3::new(v.x, v.y, v.z);
        let mut medium = None;
        let dimension = self.dim.id();
        self.native_fishing_medium(mod_api::__private::FishingMediumCall {
            entity,
            dimension,
            position: api(position),
            owner: owner.map(api),
            medium: &mut medium,
        });
        inside_medium(position, medium)
    }
    /// `FishingHook.checkCollision` clips blocks on both sides of the connection.
    fn hook_block_hit(&self, from: Vec3, to: Vec3) -> Option<BlockHit> {
        let mut scene = SceneCollisions {
            world: &self.world,
            binding: self.collision,
            subject: None,
        };
        traverse_blocks(from, to, 1024, |p: BlockPos| {
            let state = self.world.block(p.x, p.y, p.z);
            if self.res.facts().is_air(state) {
                return None;
            }
            self.collision
                .collision_shape(&mut scene, state, [p.x, p.y, p.z])
                .ok()?
                .clip(from, to, p)
        })
        .ok()
        .flatten()
    }

    /// The stop on this level's world border of a hook's clip from `from`
    /// that ended at `end` (`CollisionGetter.clipIncludingBorder`).
    fn hook_border_stop(
        &self,
        from: Vec3,
        end: Vec3,
    ) -> Option<horizon_client::projectiles::BorderStop> {
        horizon_client::projectiles::border_stop(from, end, self.border.bounds())
    }

    /// `FishingHook.tick`: one tick of movement without the fishing (the
    /// server's): position, motion, state and whether it rests on the ground.
    fn client_hook_step(
        &mut self,
        id: u32,
        owner: Option<Vec3>,
        (mut position, mut velocity, state, mut on_ground): (Vec3, Vec3, State, bool),
        random: &mut EntityRandom,
    ) -> (Vec3, Vec3, State, bool) {
        let b = [
            position.x.floor() as i32,
            position.y.floor() as i32,
            position.z.floor() as i32,
        ];
        let liquid = self.water_height(b[0], b[1], b[2]).map_or(0.0, |w| w.0);
        // The same fishing medium the server's hook floats in, so it is drawn floating too.
        let medium = if liquid > 0.0 || matches!(state, State::Hooked(_)) {
            None
        } else {
            self.hook_medium(id, position, owner)
        };
        let in_water = liquid > 0.0 || medium.is_some();
        match state {
            State::Flying if in_water => {
                velocity = Vec3::new(velocity.x * 0.3, velocity.y * 0.2, velocity.z * 0.3);
                return (position, velocity, State::Bobbing, on_ground);
            }
            // A landed hook: the server stopped it dead (zero motion) and sends no
            // more than the odd update; it does not fall on from here.
            State::Flying if velocity == Vec3::ZERO && on_ground => {
                return (position, velocity, state, on_ground);
            }
            State::Flying => {
                let to = position.add_vector(velocity);
                let hit = self.hook_block_hit(position, to);
                // A border hit's `deflect` turns nothing on a client, and
                // `onHit` does not run there either.
                let end = hit.map_or(to, |hit| hit.location);
                if let Some(hit) = hit.filter(|_| self.hook_border_stop(position, end).is_none()) {
                    velocity = rebound(velocity, hit.location, position);
                }
            }
            State::Hooked(id) => {
                // updateHookedEntity: at 0.8 of the hooked entity's height.
                let hooked = if self
                    .remote
                    .as_ref()
                    .is_some_and(|r| r.entity_id as u32 == id)
                {
                    self.player
                        .as_ref()
                        .map(|p| (p.position, f64::from(p.dimensions.height)))
                } else {
                    self.mobs
                        .iter()
                        .find(|m| m.id == id && m.alive())
                        .map(|m| (m.position, f64::from(m.height())))
                        .or_else(|| {
                            self.carts
                                .iter()
                                .find(|c| c.id == id)
                                .map(|c| (c.position, super::minecarts::HEIGHT))
                        })
                        .or_else(|| {
                            self.dropped
                                .iter()
                                .find(|i| i.id == id)
                                .map(|i| (i.position, horizon_client::entities::ItemEntity::WIDTH))
                        })
                };
                return match hooked {
                    Some((at, height)) => (
                        Vec3::new(at.x, at.y + height * 0.8, at.z),
                        Vec3::ZERO,
                        state,
                        on_ground,
                    ),
                    None => (position, velocity, State::Flying, on_ground),
                };
            }
            State::Bobbing => {
                let mut force = match &medium {
                    Some(m) => position.y + velocity.y - lifting_surface(m, b[1]),
                    None => position.y + velocity.y - f64::from(b[1]) - f64::from(liquid),
                };
                if force.abs() < 0.01 {
                    force += force.signum() * 0.1;
                }
                let r = f64::from(random.next_float());
                velocity = Vec3::new(
                    velocity.x * 0.9,
                    velocity.y - force * r * 0.2,
                    velocity.z * 0.9,
                );
            }
        }
        if !in_water && !on_ground {
            velocity.y -= f64::from(0.03_f32);
        }
        let mut scene = SceneCollisions {
            world: &self.world,
            binding: self.collision,
            subject: None,
        };
        // The bobber's Entity.move goes through the move gate (arismoko/horizon#2414); PR 1a
        // records the movement unchanged.
        let mut gate = horizon_client::move_gate::armed(
            &self.loop_context,
            id,
            "minecraft:fishing_bobber",
            horizon_world::entity_move::MoverType::SelfMovement,
            velocity,
        );
        let wanted = gate.delta();
        if let Ok(moved) = horizon_client::move_gate::scene_resolve(
            &mut gate,
            &mut scene,
            bounds(position),
            wanted,
            0.0,
            on_ground,
        ) {
            let horizontal =
                (moved.x - wanted.x).abs() > 1.0e-7 || (moved.z - wanted.z).abs() > 1.0e-7;
            on_ground = wanted.y < 0.0 && moved.y > wanted.y;
            position = Vec3::new(
                position.x + moved.x,
                position.y + moved.y,
                position.z + moved.z,
            );
            if state == State::Flying && (on_ground || horizontal) {
                velocity = Vec3::ZERO;
            }
        }
        velocity = Vec3::new(velocity.x * 0.92, velocity.y * 0.92, velocity.z * 0.92);
        (position, velocity, state, on_ground)
    }

    pub(super) fn remove_remote_hook(&mut self, id: u32) {
        if self.remote.is_some() && self.hook.as_ref().is_some_and(|h| h.id == id) {
            self.hook.discard();
        }
        remove_remote_hook_from(&mut self.remote_hooks, id);
    }

    pub(super) fn clear_remote_hooks(&mut self) {
        if self.remote.is_some() {
            self.hook.discard();
        }
        self.remote_hooks.clear();
    }

    /// Other players' hooks: the bobber and its line to the owner's hand
    /// (`FishingHookRenderer.getPlayerHandPos` in third person), as
    /// (hook, hand) this frame.
    fn remote_hook_ends(
        &self,
        alpha: f64,
    ) -> impl Iterator<Item = (glam::DVec3, glam::DVec3)> + '_ {
        let lerp = move |a: Vec3, b: Vec3| {
            glam::DVec3::new(
                a.x + (b.x - a.x) * alpha,
                a.y + (b.y - a.y) * alpha,
                a.z + (b.z - a.z) * alpha,
            )
        };
        let hooks = self.remote_hooks.iter();
        let hooks = hooks.filter(|h| !self.render_canceled(h.id));
        hooks.filter_map(move |h| {
            let owner = self.mobs.iter().find(|m| m.id == h.owner)?;
            let feet = lerp(owner.previous, owner.position);
            let body = mod_api::client::camera::lerp(
                alpha as f32,
                owner.previous_body_yaw,
                owner.body_yaw,
            );
            // `getPlayerHandPos` for any owner: the right arm, scaled
            // by the owner's `minecraft:scale`, from its eye height
            // (lower crouching, as `eye_y` already is).
            let offset = rod_hand_offset(
                1.0,
                body,
                owner.pose() == mod_api::Pose::Crouching,
                owner.model_scale(),
            );
            let eye = owner.eye_y() - owner.position.y;
            let hand = feet + glam::DVec3::new(offset.x, eye + offset.y, offset.z);
            Some((lerp(h.previous, h.position), hand))
        })
    }
}

/// `FishingHook(Player, Level, int, int)`: `(ySin, yCos, y)` of the cast direction, using
/// `Mth.sin`/`Mth.cos` (the 65536-entry table), so straight down gives `xCos == -0.0`, y `-5`.
fn cast_direction(yaw: f32, pitch: f32) -> (f32, f32, f32) {
    let ya = f64::from(-yaw * trig::DEG_TO_RAD - std::f32::consts::PI);
    let pa = f64::from(-pitch * trig::DEG_TO_RAD);
    let (y_sin, y_cos) = (trig::sin(ya), trig::cos(ya));
    let (x_cos, x_sin) = (-trig::cos(pa), trig::sin(pa));
    (y_sin, y_cos, (-(x_sin / x_cos)).clamp(-5.0, 5.0))
}

#[cfg(test)]
mod tests {
    use super::{EntityCollision, State};
    use super::{
        Hook, cast_direction, entity_hit_margin, first_entity_hit, pull_item, rebound,
        rod_hand_offset,
    };

    /// `FishingHookRenderer.getPlayerHandPos`: the 0.35/0.8/0.45 hand
    /// offsets grow with the player's scale; at scale 1 they are vanilla's
    /// bare constants, and the crouch dip stays unscaled.
    #[test]
    fn rod_hand_offsets_scale_with_the_player() {
        // Body yaw 0: sin 0, cos 1, so the offset is (-invert*0.35,
        // crouch - 0.45, 0.8), each hand offset times the scale.
        let one = rod_hand_offset(1.0, 0.0, false, 1.0);
        assert!((one.x + 0.35).abs() < 1e-12, "{one}");
        assert!((one.y + 0.45).abs() < 1e-12, "{one}");
        assert!((one.z - 0.8).abs() < 1e-12, "{one}");
        let two = rod_hand_offset(1.0, 0.0, false, 2.0);
        assert!((two.x + 0.7).abs() < 1e-12, "{two}");
        assert!((two.y + 0.9).abs() < 1e-12, "{two}");
        assert!((two.z - 1.6).abs() < 1e-12, "{two}");
        // The left hand flips the side offset; the -0.1875 crouch dip is
        // added unscaled on top of the scaled -0.45.
        let crouched = rod_hand_offset(-1.0, 0.0, true, 2.0);
        assert!((crouched.x - 0.7).abs() < 1e-12, "{crouched}");
        assert!((crouched.y - (-0.1875 - 0.9)).abs() < 1e-12, "{crouched}");
        assert!((crouched.z - 1.6).abs() < 1e-12, "{crouched}");
        // The scale enters as vanilla's float `getScale`, not the f64
        // attribute value: 0.1f32 widened, times the bare constants.
        let tenth = rod_hand_offset(1.0, 0.0, false, 0.1f32);
        let s = f64::from(0.1f32);
        assert!((tenth.x + 0.35 * s).abs() < 1e-12, "{tenth}");
        assert!((tenth.y + 0.45 * s).abs() < 1e-12, "{tenth}");
        assert!((tenth.z - 0.8 * s).abs() < 1e-12, "{tenth}");
    }

    #[test]
    fn fishing_cast_reads_bonuses_from_a_custom_rod_enchantment() {
        use super::{EntityRandom, ItemStack, LegacyRandom, LevelRandom, Vec3};
        use horizon_items::enchant::Enchantments;
        use serde_json::json;

        let definition = json!({"effects": {
            "minecraft:fishing_time_reduction": [
                {"effect": {"type": "minecraft:add", "value": 2.625}}
            ],
            "minecraft:fishing_luck_bonus": [
                {"effect": {"type": "minecraft:set", "value": 4.75}}
            ]
        }});
        let id = "test:angler";
        let enchantments = Enchantments::default()
            .with_entries([(id, &definition)])
            .unwrap()
            .unwrap();
        let mut rod = ItemStack::new("minecraft:fishing_rod", 1);
        rod.data_mut().enchantments.push((id.into(), 1));
        let mut level = LevelRandom::for_level(LegacyRandom::new(42));
        let mut entity = EntityRandom::own(LegacyRandom::new(17));

        let hook = Hook::cast(
            1,
            Vec3::ZERO,
            &Default::default(),
            (0.0, 0.0),
            &enchantments,
            &rod,
            &mut level,
            &mut entity,
        );
        assert_eq!((hook.lure, hook.luck), (52, 4));
    }

    /// Compare the production loot selector to a real FishingHook.retrieve oracle.
    #[test]
    #[ignore = "requires prepared resources and the vanilla fishing reference"]
    fn fishing_retrieve_reference() {
        use horizon_core::random::{EntityRandom, LegacyRandom, LevelRandom, RandomSource};
        use horizon_world::loot::{LootData, PackOverlay};
        let resources = std::env::var_os("HORIZON_FISHING_RESOURCES").unwrap();
        let path = std::env::var_os("HORIZON_FISHING_REFERENCE").unwrap();
        let rows: Vec<serde_json::Value> =
            serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap();
        assert_eq!(rows.len(), 5, "missing vanilla retrieval cases");
        let root = std::path::Path::new(&resources);
        let defaults = horizon_world::item_defaults::read(root).unwrap();
        let loot = LootData::load(root, &PackOverlay::NONE, &defaults).unwrap();
        for row in rows {
            let seed = row["sequence_seed"].as_i64().unwrap();
            let mut sequences = horizon_client::random_sequences::RandomSequences::default();
            let mut level_random = LevelRandom::for_level(LegacyRandom::new(1));
            let items = super::fishing_loot(
                &loot,
                super::FISHING_TABLE,
                &mut sequences,
                &mut level_random,
                seed,
                0.0,
                None,
                true,
            );
            let drops = row["drops"].as_array().unwrap();
            let expected_items: Vec<_> = drops.iter().filter(|d| d.get("item").is_some()).collect();
            assert_eq!(row["damage"].as_i64(), Some(1), "seed {seed}");
            assert!(
                !expected_items.is_empty(),
                "missing vanilla catch for seed {seed}"
            );
            assert_eq!(items.len(), expected_items.len(), "seed {seed}");
            let mut hook_random = LegacyRandom::new(row["hook_seed"].as_i64().unwrap());
            for (item, expected) in items.iter().zip(expected_items) {
                assert_eq!(item.item, expected["item"].as_str().unwrap(), "seed {seed}");
                assert_eq!(i64::from(item.count), expected["count"].as_i64().unwrap());
                let xp = hook_random.next_int_bound(6).unwrap() + 1;
                assert!(
                    drops
                        .iter()
                        .any(|d| d["xp"].as_i64() == Some(i64::from(xp)))
                );
            }
            assert_eq!(
                hook_random.next_long(),
                row["hook_next"].as_i64().unwrap(),
                "seed {seed}"
            );
            assert_eq!(
                sequences
                    .get("minecraft:gameplay/fishing", seed)
                    .next_long(),
                row["sequence_next"].as_i64().unwrap(),
                "seed {seed}"
            );
        }
        let casts: Vec<serde_json::Value> = serde_json::from_slice(
            &std::fs::read(std::env::var_os("HORIZON_FISHING_CAST_REFERENCE").unwrap()).unwrap(),
        )
        .unwrap();
        assert_eq!(casts.len(), 5, "missing vanilla cast cases");
        for row in casts {
            let mut random = EntityRandom::own(LegacyRandom::new(row["seed"].as_i64().unwrap()));
            let (sin, cos, vertical) = super::cast_direction(
                row["yaw"].as_f64().unwrap() as f32,
                row["pitch"].as_f64().unwrap() as f32,
            );
            let velocity = super::cast_velocity(sin, cos, vertical, &mut random);
            for (name, value) in [
                ("x_bits", velocity.x),
                ("y_bits", velocity.y),
                ("z_bits", velocity.z),
            ] {
                assert_eq!(value.to_bits() as i64, row[name].as_i64().unwrap(), "{row}");
            }
            assert_eq!(random.next_long(), row["next"].as_i64().unwrap(), "{row}");
        }
    }
    #[test]
    fn a_breeze_deflects_the_hook_without_attaching_it() {
        let mut hook = Hook::remote(1, Vec3::ZERO, [0, 0, 0, 1]);
        hook.velocity = Vec3::new(2.0, -0.4, 1.0);
        assert_eq!(
            hook.hit_entity(10, true),
            EntityCollision::Deflected { first: true }
        );
        assert_eq!(hook.state, State::Flying);
        assert!(hook.needs_sync);
        assert_eq!(hook.velocity, Vec3::new(-1.0, 0.2, -0.5));
        assert_eq!(
            hook.hit_entity(10, true),
            EntityCollision::Deflected { first: false }
        );
        assert_eq!(hook.velocity, Vec3::new(-1.0, 0.2, -0.5));
        assert_eq!(
            hook.hit_entity(11, true),
            EntityCollision::Deflected { first: true }
        );
        assert_eq!(hook.velocity, Vec3::new(0.5, -0.1, 0.25));
    }

    #[test]
    fn ordinary_targets_still_hook_and_a_deflection_is_tracked_immediately() {
        let mut hook = Hook::remote(1, Vec3::ZERO, [0, 0, 0, 1]);
        hook.velocity = Vec3::new(2.0, 0.0, 0.0);
        hook.hit_entity(10, true);
        let mut states = horizon_client::lan::entity::States::default();
        hook.track(99, &mut states);
        let state = &states.as_slice()[0];
        assert!(state.needs_sync);
        assert_eq!(state.velocity, [-1.0, -0.0, -0.0]);
        assert!(!state.meta.iter().any(|entry| entry.0 == 8));
        assert_eq!(hook.hit_entity(20, false), EntityCollision::Hooked);
        assert_eq!(hook.state, State::Hooked(20));
        assert_eq!(hook.velocity, Vec3::ZERO);
    }

    #[test]
    #[ignore = "run by tools/test_breeze_hook_parity.py"]
    fn breeze_hook_parity_fixture() {
        use std::io::Write;
        let input =
            std::fs::read_to_string(std::env::var("HORIZON_BREEZE_HOOK_INPUT").unwrap()).unwrap();
        let mut out =
            std::fs::File::create(std::env::var("HORIZON_BREEZE_HOOK_OUTPUT").unwrap()).unwrap();
        for line in input.lines() {
            let parts: Vec<_> = line.split_whitespace().collect();
            let mut hook = Hook::remote(1, Vec3::ZERO, [0, 0, 0, 1]);
            hook.velocity = Vec3::new(
                parts[1].parse().unwrap(),
                parts[2].parse().unwrap(),
                parts[3].parse().unwrap(),
            );
            let mut trace = Vec::new();
            for target in &parts[4..] {
                hook.needs_sync = false;
                let response = hook.hit_entity(target.parse::<u32>().unwrap() + 10, true);
                let sounds = i32::from(matches!(
                    response,
                    EntityCollision::Deflected { first: true }
                ));
                let landed = i32::from(matches!(response, EntityCollision::Hooked));
                trace.push(format!(
                    "{:016x},{:016x},{:016x}:{sounds}:{landed}:{}:{}",
                    hook.velocity.x.to_bits(),
                    hook.velocity.y.to_bits(),
                    hook.velocity.z.to_bits(),
                    i32::from(hook.needs_sync),
                    i32::from(matches!(hook.state, State::Hooked(_)))
                ));
            }
            writeln!(out, "{}", trace.join(" ")).unwrap();
        }
    }

    use horizon_client::{entities::ItemEntity, items::ItemStack};
    use horizon_core::geometry::{Aabb, Vec3};

    #[test]
    fn casting_straight_down_aims_down_and_straight_up_aims_up() {
        assert_eq!(cast_direction(0.0, 90.0).2, -5.0);
        assert_eq!(cast_direction(123.0, 89.9).2, -5.0);
        assert_eq!(cast_direction(0.0, -90.0).2, 5.0);
        assert_eq!(cast_direction(0.0, 0.0).2, 0.0);
    }

    #[test]
    fn cast_direction_uses_the_vanilla_sine_table() {
        // pitch 45: y = -(sin(-a) / -cos(-a)) with table entries built independently.
        let a = f64::from(-45.0_f32 * std::f32::consts::PI / 180.0);
        let table = |i: i64| ((i & 65535) as f64 / 10430.378350470453).sin() as f32;
        let (s, c) = (
            table((a * 10430.378350470453) as i64),
            -table((a * 10430.378350470453 + 16384.0) as i64),
        );
        let (_, _, y) = cast_direction(0.0, 45.0);
        assert!((y - (-(s / c))).abs() < 1e-3, "{y}");
    }

    /// `HitResult.distanceTo` is squared: a hit 0.5 away rebounds at 0.25.
    #[test]
    fn a_block_hit_rebounds_by_the_squared_distance() {
        let v = Vec3::new(0.0, 0.0, -2.0);
        let hit = Vec3::new(0.0, 0.0, -0.5);
        assert_eq!(rebound(v, hit, Vec3::ZERO), Vec3::new(0.0, 0.0, -0.25));
    }

    #[test]
    fn reeling_an_item_requests_an_immediate_motion_update() {
        let mut item = ItemEntity {
            random: horizon_core::random::EntityRandom::own(
                horizon_core::random::LegacyRandom::new(0),
            ),
            attachment_lifetime: Default::default(),
            fall_distance: 0.0,
            rotation: [0.0, 0.0],
            join: Default::default(),
            section_order: 0,
            no_gravity: false,
            health: 5,
            destroyed: false,
            fire_ticks: 0,
            id: 1,
            stack: ItemStack::new("minecraft:stone", 1),
            thrower: None,
            target: None,
            position: Vec3::ZERO,
            previous: Vec3::ZERO,
            velocity: Vec3::new(0.2, 0.0, -0.1),
            on_ground: true,
            support: Default::default(),
            vertical_collision: false,
            horizontal_collision: false,
            age: 0,
            pickup_delay: 0,
            bob_offset: 0.0,
            ticks: 0,
            needs_sync: false,
            stuck: Vec3::ZERO,
            was_touching_water: false,
            size_answer: None,
        };

        pull_item(&mut item, Vec3::new(0.5, 0.1, -0.2));

        assert!((item.velocity.x - 0.7).abs() < 1.0e-12);
        assert!((item.velocity.y - 0.1).abs() < 1.0e-12);
        assert!((item.velocity.z + 0.3).abs() < 1.0e-12);
        assert!(item.needs_sync);
    }

    #[test]
    fn a_flying_hook_hits_a_small_target_between_ticks() {
        let target = Aabb::new(Vec3::new(0.45, -0.1, -0.1), Vec3::new(0.7, 0.15, 0.1));

        assert!(super::segment_entry(Vec3::ZERO, Vec3::new(0.8, 0.0, 0.0), target).is_some());
        assert!(super::segment_entry(Vec3::ZERO, Vec3::new(0.4, 0.0, 0.0), target).is_none());
    }

    #[test]
    fn a_flying_hook_uses_vanillas_growing_entity_hit_margin() {
        let start = Vec3::ZERO;
        let end = Vec3::new(1.0, 0.0, 0.0);
        let target = Aabb::new(Vec3::new(0.5, 0.31, -0.1), Vec3::new(0.7, 0.5, 0.1));

        assert_eq!(entity_hit_margin(2), 0.0);
        assert_eq!(entity_hit_margin(8), 0.3);
        assert_eq!(
            first_entity_hit(start, end, entity_hit_margin(8), [(1, target)]).map(|(id, _)| id),
            None
        );
        let within_margin = Aabb::new(Vec3::new(0.5, 0.29, -0.1), Vec3::new(0.7, 0.5, 0.1));
        assert_eq!(
            first_entity_hit(start, end, entity_hit_margin(8), [(1, within_margin)])
                .map(|(id, _)| id),
            Some(1)
        );
    }

    #[test]
    fn a_flying_hook_does_not_hit_a_target_it_starts_inside() {
        let target = Aabb::new(Vec3::new(-0.1, -0.1, -0.1), Vec3::new(0.7, 0.15, 0.1));

        assert_eq!(
            first_entity_hit(Vec3::ZERO, Vec3::new(1.0, 0.0, 0.0), 0.0, [(1, target)])
                .map(|(id, _)| id),
            None
        );
    }

    #[test]
    fn a_flying_hook_uses_the_first_target_along_its_path() {
        let start = Vec3::ZERO;
        let end = Vec3::new(1.0, 0.0, 0.0);
        let near = Aabb::new(Vec3::new(0.45, -0.1, -0.1), Vec3::new(0.7, 0.15, 0.1));
        let far = Aabb::new(Vec3::new(0.8, -0.1, -0.1), Vec3::new(0.95, 0.15, 0.1));

        assert_eq!(
            first_entity_hit(start, end, 0.0, [(2, far), (1, near)]).map(|(id, _)| id),
            Some(1)
        );
    }

    #[test]
    fn bite_triggers_initial_downward_plunge_impulse() {
        for _ in 0..100 {
            let mut hook = Hook::remote(1, Vec3::ZERO, [0, 0, 0, 1]);
            assert_eq!(hook.velocity.y, 0.0);
            hook.trigger_bite(0);
            assert!(
                hook.velocity.y < 0.0,
                "vertical velocity should be negative on bite, got {}",
                hook.velocity.y
            );
            assert!(
                hook.velocity.y <= -0.24 && hook.velocity.y >= -0.40,
                "vertical velocity {} not between -0.24 and -0.40",
                hook.velocity.y
            );
            assert!(
                hook.nibble >= 20 && hook.nibble <= 40,
                "nibble {} not in 20..=40",
                hook.nibble
            );
        }
    }

    /// A minecart is pickable (`AbstractMinecart.isPickable`), so the hook
    /// meets it. The cart the owner rides is the same vehicle and is skipped.
    #[test]
    fn a_fishing_hook_meets_a_minecart_but_not_the_one_it_rides() {
        use super::super::minecarts::{CartKind, Minecart};
        let cart = Minecart::new(7, CartKind::Rideable, Vec3::new(0.6, 0.0, 0.0));
        let ridden = Minecart::new(3, CartKind::Chest, Vec3::new(0.2, 0.0, 0.0));
        let boxes = super::minecart_hook_targets([&cart, &ridden].into_iter(), |target| {
            super::super::spear::shares_root_vehicle(&[], (1, Some(3)), target)
        });
        assert_eq!(
            first_entity_hit(Vec3::ZERO, Vec3::new(1.0, 0.0, 0.0), 0.0, boxes).map(|(id, _)| id),
            Some(7)
        );
    }

    /// `FishingHook.pullEntity` scales the hook-to-owner vector by 0.1.
    #[test]
    fn reeling_pulls_a_hooked_minecart_a_tenth_of_the_way() {
        // Still cart at the origin, owner 10 east and 2 up: +1 x and +0.2 y,
        // on top of the cart's own 0.5.
        let pulled = super::pull_hooked(
            Vec3::new(0.5, 0.0, 0.0),
            Vec3::ZERO,
            Vec3::new(10.0, 2.0, 0.0),
        );
        assert_eq!(pulled, Vec3::new(1.5, 0.2, 0.0));
    }

    #[test]
    fn removing_one_of_two_remote_hooks_clears_owner_fishing() {
        let mut hooks = Vec::new();
        super::push_remote_hook(&mut hooks, 10, 7, Vec3::ZERO, Vec3::ZERO, [0; 4]);
        super::push_remote_hook(&mut hooks, 11, 7, Vec3::ZERO, Vec3::ZERO, [0; 4]);
        super::push_remote_hook(&mut hooks, 20, 12, Vec3::ZERO, Vec3::ZERO, [0; 4]);
        assert!(!hooks[0].owner_fishing);
        assert!(hooks[1].owner_fishing);
        assert!(hooks[2].owner_fishing);
        super::remove_remote_hook_from(&mut hooks, 10);
        assert_eq!(hooks.len(), 2);
        assert!(!hooks.iter().any(|h| h.owner == 7 && h.owner_fishing));
        assert!(hooks.iter().any(|h| h.owner == 12 && h.owner_fishing));
    }

    #[test]
    fn catch_rolls_present_medium_table_and_falls_back_after_reload_removes_it() {
        let root = tempfile::tempdir().unwrap();
        let vanilla_table = root
            .path()
            .join("data/minecraft/loot_table/gameplay/fishing.json");
        std::fs::create_dir_all(vanilla_table.parent().unwrap()).unwrap();
        std::fs::write(
            &vanilla_table,
            r#"{"pools":[{"rolls":1,"entries":[{"type":"minecraft:item","name":"minecraft:cod"}]}]}"#,
        )
        .unwrap();

        std::fs::write(root.path().join("items.json"), "{}").unwrap();
        let defaults = horizon_world::item_defaults::read(root.path()).unwrap();
        let custom_files = [(
            "loot_table/test:custom_fishing".to_owned(),
            vec![
                br#"{"pools":[{"rolls":1,"entries":[{"type":"minecraft:item","name":"minecraft:emerald"}]}]}"#
                    .to_vec(),
            ],
        )];
        let medium = Some(super::HookMedium {
            loot_table: Some("test:custom_fishing".into()),
            lure_ticks: None,
        });

        let roll_with = |loot: &horizon_world::loot::LootData| {
            let table = super::catch_loot_table(loot, medium.as_ref());
            let mut sequences = horizon_client::random_sequences::RandomSequences::default();
            let mut level_random = horizon_core::random::LevelRandom::for_level(
                horizon_core::random::LegacyRandom::new(12345),
            );
            super::fishing_loot(
                loot,
                table,
                &mut sequences,
                &mut level_random,
                12345,
                0.0,
                None,
                true,
            )
            .into_iter()
            .map(|stack| (stack.item, stack.count))
            .collect::<Vec<_>>()
        };

        let with_custom = horizon_world::loot::LootData::load(
            root.path(),
            &horizon_world::loot::PackOverlay::new(&custom_files),
            &defaults,
        )
        .unwrap();
        assert!(with_custom.has_table("test:custom_fishing"));
        assert_eq!(
            roll_with(&with_custom),
            vec![("minecraft:emerald".into(), 1)]
        );

        // Reloading without the pack removes the cached medium's table; catching
        // falls back to the vanilla fishing table.
        let reloaded = horizon_world::loot::LootData::load(
            root.path(),
            &horizon_world::loot::PackOverlay::NONE,
            &defaults,
        )
        .unwrap();
        assert!(!reloaded.has_table("test:custom_fishing"));
        assert_eq!(roll_with(&reloaded), vec![("minecraft:cod".into(), 1)]);
    }
}

#[cfg(test)]
#[path = "fishing_tests/block_hit.rs"]
mod incoming_block_hit_tests;

#[cfg(test)]
#[path = "fishing_tests/fishing_air_tests.rs"]
mod fishing_air_tests;

#[cfg(test)]
#[path = "fishing_tests/fishing_medium_tests.rs"]
mod fishing_medium_tests;

#[cfg(test)]
#[path = "fishing_tests/fishing_catch_tests.rs"]
mod fishing_catch_tests;

#[cfg(test)]
#[path = "fishing_tests/remote_pull_tests.rs"]
mod remote_pull_tests;

#[cfg(test)]
#[path = "fishing_tests/root_vehicle_tests.rs"]
mod root_vehicle_tests;
