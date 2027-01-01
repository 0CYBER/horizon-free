//! The window file's bytes: little-endian numbers, floats by their bits (a replay must land on the
//! same bits), and the replay's state written field by field. Each `put_` has its `get_`.
//!
//! The body is written by destructuring it whole: a field added to `PlayerMotion`, `Replay` or
//! `Record` stops the build here until it is written or skipped on purpose.

use super::super::launch::stock_strength;
use super::super::record::{Change, ClientTick, Record, Restart, Worn};
use super::super::{Over, Played, Replay};
use crate::effects::StatusFlags;
use crate::motion::PlayerMotion;
use horizon_core::geometry::Vec3;
use horizon_core::position::BlockPos;
use horizon_world::attributes::live::{Identities, LiveAttributes};
use horizon_world::attributes::{Modifier, Operation};
use std::collections::VecDeque;

pub type Result<T> = std::result::Result<T, String>;

/// Bytes being written.
#[derive(Default)]
pub struct W(pub Vec<u8>);

impl W {
    pub fn u8(&mut self, v: u8) {
        self.0.push(v);
    }
    pub fn bool(&mut self, v: bool) {
        self.u8(u8::from(v));
    }
    pub fn u32(&mut self, v: u32) {
        self.0.extend_from_slice(&v.to_le_bytes());
    }
    pub fn i32(&mut self, v: i32) {
        self.0.extend_from_slice(&v.to_le_bytes());
    }
    pub fn u64(&mut self, v: u64) {
        self.0.extend_from_slice(&v.to_le_bytes());
    }
    pub fn i64(&mut self, v: i64) {
        self.0.extend_from_slice(&v.to_le_bytes());
    }
    pub fn f32(&mut self, v: f32) {
        self.u32(v.to_bits());
    }
    pub fn f64(&mut self, v: f64) {
        self.u64(v.to_bits());
    }
    pub fn len(&mut self, n: usize) {
        self.u32(u32::try_from(n).unwrap_or(u32::MAX));
    }
    pub fn str(&mut self, s: &str) {
        self.len(s.len());
        self.0.extend_from_slice(s.as_bytes());
    }
    pub fn bytes(&mut self, b: &[u8]) {
        self.len(b.len());
        self.0.extend_from_slice(b);
    }
    pub fn three(&mut self, v: [f64; 3]) {
        v.into_iter().for_each(|v| self.f64(v));
    }
    pub fn vec3(&mut self, v: Vec3) {
        self.three([v.x, v.y, v.z]);
    }
    pub fn pos(&mut self, p: [i32; 3]) {
        p.into_iter().for_each(|v| self.i32(v));
    }
    pub fn block_pos(&mut self, p: BlockPos) {
        self.pos([p.x, p.y, p.z]);
    }
    pub fn opt<T>(&mut self, v: Option<T>, put: impl FnOnce(&mut Self, T)) {
        self.bool(v.is_some());
        if let Some(v) = v {
            put(self, v);
        }
    }
}

/// Bytes being read.
pub struct R<'a> {
    bytes: &'a [u8],
    at: usize,
    /// Whether a status carries its active effects (format 9 on).
    effects: bool,
    /// Whether a launch carries its strength as `f64` (format 10 on); earlier formats carry a
    /// stock Riptide level as `u8`.
    launch_strength: bool,
}

impl<'a> R<'a> {
    pub fn new(bytes: &'a [u8]) -> Self {
        Self {
            bytes,
            at: 0,
            effects: true,
            launch_strength: true,
        }
    }
    /// A reader of a format 7 or 8 window, whose statuses carry no effects, when `legacy`.
    pub fn of(bytes: &'a [u8], legacy: bool) -> Self {
        Self {
            effects: !legacy,
            ..Self::new(bytes)
        }
    }
    /// Reads launches from a format 7..9 window, whose launches carry a stock Riptide level.
    pub fn with_legacy_launch(mut self, legacy_launch: bool) -> Self {
        self.launch_strength = !legacy_launch;
        self
    }
    pub fn launch_strength(&self) -> bool {
        self.launch_strength
    }
    pub fn done(&self) -> bool {
        self.at == self.bytes.len()
    }
    fn take(&mut self, n: usize) -> Result<&'a [u8]> {
        let end = self.at.checked_add(n).filter(|&e| e <= self.bytes.len());
        let end = end.ok_or_else(|| format!("the window ends early (byte {})", self.at))?;
        let b = &self.bytes[self.at..end];
        self.at = end;
        Ok(b)
    }
    fn array<const N: usize>(&mut self) -> Result<[u8; N]> {
        Ok(self.take(N)?.try_into().expect("N bytes"))
    }
    pub fn u8(&mut self) -> Result<u8> {
        Ok(self.take(1)?[0])
    }
    pub fn bool(&mut self) -> Result<bool> {
        match self.u8()? {
            0 => Ok(false),
            1 => Ok(true),
            b => Err(format!("{b} is no boolean (byte {})", self.at - 1)),
        }
    }
    pub fn u32(&mut self) -> Result<u32> {
        Ok(u32::from_le_bytes(self.array()?))
    }
    pub fn i32(&mut self) -> Result<i32> {
        Ok(i32::from_le_bytes(self.array()?))
    }
    pub fn u64(&mut self) -> Result<u64> {
        Ok(u64::from_le_bytes(self.array()?))
    }
    pub fn i64(&mut self) -> Result<i64> {
        Ok(i64::from_le_bytes(self.array()?))
    }
    pub fn f32(&mut self) -> Result<f32> {
        Ok(f32::from_bits(self.u32()?))
    }
    pub fn f64(&mut self) -> Result<f64> {
        Ok(f64::from_bits(self.u64()?))
    }
    pub fn count(&mut self) -> Result<usize> {
        let n = self.u32()? as usize;
        // No count is larger than the bytes left: a broken file can't ask for gigabytes.
        if n > self.bytes.len() - self.at {
            return Err(format!("a count of {n} past the window's end"));
        }
        Ok(n)
    }
    pub fn str(&mut self) -> Result<String> {
        let n = self.count()?;
        String::from_utf8(self.take(n)?.to_vec()).map_err(|e| e.to_string())
    }
    pub fn bytes(&mut self) -> Result<&'a [u8]> {
        let n = self.count()?;
        self.take(n)
    }
    pub fn three(&mut self) -> Result<[f64; 3]> {
        Ok([self.f64()?, self.f64()?, self.f64()?])
    }
    pub fn vec3(&mut self) -> Result<Vec3> {
        let [x, y, z] = self.three()?;
        Ok(Vec3::new(x, y, z))
    }
    pub fn pos(&mut self) -> Result<[i32; 3]> {
        Ok([self.i32()?, self.i32()?, self.i32()?])
    }
    pub fn block_pos(&mut self) -> Result<BlockPos> {
        let [x, y, z] = self.pos()?;
        Ok(BlockPos { x, y, z })
    }
    pub fn opt<T>(&mut self, get: impl FnOnce(&mut Self) -> Result<T>) -> Result<Option<T>> {
        if self.bool()? {
            get(self).map(Some)
        } else {
            Ok(None)
        }
    }
}

pub type Attributes = LiveAttributes<Box<dyn Identities>>;

/// Each attribute the body has: its base and its modifiers, permanent or not.
pub fn put_attributes(w: &mut W, attributes: &Attributes) {
    let instances: Vec<_> = attributes.instances().collect();
    w.len(instances.len());
    for (_, key, instance) in instances {
        w.str(key.name());
        w.f64(instance.base_value());
        let permanent = instance.permanent_modifiers();
        w.len(instance.modifiers().len());
        for m in instance.modifiers() {
            w.str(m.id());
            w.f64(m.amount());
            w.u8(m.operation() as u8);
            w.bool(permanent.iter().any(|p| p.id() == m.id()));
        }
    }
}

/// [`put_attributes`] read onto `attributes` (a new body's), whose instances it replaces.
pub fn get_attributes(r: &mut R, attributes: &mut Attributes) -> Result<()> {
    for _ in 0..r.count()? {
        let name = r.str()?;
        let base = r.f64()?;
        let mut modifiers = Vec::new();
        for _ in 0..r.count()? {
            let id = r.str()?;
            let amount = r.f64()?;
            let operation = match r.u8()? {
                0 => Operation::AddValue,
                1 => Operation::AddMultipliedBase,
                2 => Operation::AddMultipliedTotal,
                o => return Err(format!("no attribute operation {o}")),
            };
            let permanent = r.bool()?;
            let m = Modifier::new(&id, amount, operation).map_err(|e| e.to_string())?;
            modifiers.push((m, permanent));
        }
        let key = attributes
            .key(&name)
            .ok_or_else(|| format!("no attribute {name} in this build"))?;
        let handle = attributes
            .get_instance(Some(key))
            .map_err(|e| format!("{name}: {e:?}"))?
            .ok_or_else(|| format!("no instance of {name}"))?;
        attributes
            .edit(&handle, |instance, dirty| {
                let ids: Vec<String> = instance
                    .modifiers()
                    .iter()
                    .map(|m| m.id().to_owned())
                    .collect();
                for id in ids {
                    instance.remove(&id, dirty)?;
                }
                instance.set_base_value(base, dirty)?;
                for (m, permanent) in modifiers {
                    if permanent {
                        instance.add_permanent(m, dirty)?;
                    } else {
                        instance.add_transient(m, dirty)?;
                    }
                }
                Ok(())
            })
            .map_err(|e| format!("{name}: {e:?}"))?;
    }
    Ok(())
}

pub fn put_status(w: &mut W, status: &StatusFlags) {
    let StatusFlags {
        jump_boost,
        slow_falling,
        levitation,
        resistance,
        fire_resistance,
        dolphins_grace,
        weaving,
        infested,
        freezing,
        water_breathing,
        breath_of_the_nautilus,
        protection,
        active_effects,
    } = status;
    for v in [jump_boost, levitation, resistance] {
        w.opt(*v, W::i32);
    }
    for v in [
        slow_falling,
        fire_resistance,
        dolphins_grace,
        weaving,
        infested,
        freezing,
        water_breathing,
        breath_of_the_nautilus,
    ] {
        w.bool(*v);
    }
    w.len(protection.len());
    for (name, v) in protection {
        w.str(name);
        w.f32(*v);
    }
    w.len(active_effects.len());
    for e in active_effects {
        w.opt(e.registry_index.map(|i| i as u32), W::u32);
        w.i32(e.duration);
        w.i32(e.amplifier);
        w.bool(e.ambient);
        w.bool(e.visible);
        w.bool(e.show_icon);
    }
}

pub fn get_status(r: &mut R) -> Result<StatusFlags> {
    let jump_boost = r.opt(R::i32)?;
    let levitation = r.opt(R::i32)?;
    let resistance = r.opt(R::i32)?;
    let mut flags = [false; 8];
    for f in &mut flags {
        *f = r.bool()?;
    }
    let [
        slow_falling,
        fire_resistance,
        dolphins_grace,
        weaving,
        infested,
        freezing,
        water_breathing,
        breath_of_the_nautilus,
    ] = flags;
    let mut protection = Vec::new();
    for _ in 0..r.count()? {
        protection.push((r.str()?, r.f32()?));
    }
    let mut active_effects = Vec::new();
    let effects = if r.effects { r.count()? } else { 0 };
    for _ in 0..effects {
        let registry_index = r.opt(R::u32)?;
        let duration = r.i32()?;
        let amplifier = r.i32()?;
        let ambient = r.bool()?;
        let visible = r.bool()?;
        let show_icon = r.bool()?;
        if let Some(def) =
            registry_index.and_then(|i| horizon_client_core::potions::effect_by_index(i as usize))
        {
            let mut effect = crate::effects::EffectInstance::from_def(def, duration, amplifier);
            effect.ambient = ambient;
            effect.visible = visible;
            effect.show_icon = show_icon;
            active_effects.push(effect);
        }
    }
    Ok(StatusFlags {
        jump_boost,
        slow_falling,
        levitation,
        resistance,
        fire_resistance,
        dolphins_grace,
        weaving,
        infested,
        freezing,
        water_breathing,
        breath_of_the_nautilus,
        protection,
        active_effects,
    })
}

fn put_pose(w: &mut W, pose: crate::pose::Pose) {
    use crate::pose::Pose::*;
    w.u8(match pose {
        Standing => 0,
        Crouching => 1,
        Swimming => 2,
        FallFlying => 3,
        SpinAttack => 4,
        Sleeping => 5,
    });
}

fn get_pose(r: &mut R) -> Result<crate::pose::Pose> {
    use crate::pose::Pose::*;
    Ok(match r.u8()? {
        0 => Standing,
        1 => Crouching,
        2 => Swimming,
        3 => FallFlying,
        4 => SpinAttack,
        5 => Sleeping,
        p => return Err(format!("no pose {p}")),
    })
}

/// What of a player's body its next moves depend on. What a tick makes anew before it reads it (the
/// fluids' heights, the nudge, the events) and what only the game's own turn uses (its health and
/// hurts, a riptide's target list, a mod's size answer) is left out: a body read back has the new
/// body's there.
pub fn put_body(w: &mut W, body: &PlayerMotion) {
    let PlayerMotion {
        random: _,
        swimming,
        is_passenger,
        fire_ticks,
        silent: _,
        glowing: _,
        no_gravity,
        air,
        respiration,
        position,
        velocity,
        ground,
        collision,
        history,
        fall_distance,
        block_landing: _,
        stuck_multiplier,
        piston,
        // Only a client joining an older server changes this. LAN prediction uses current math.
        movement_trig: _,
        yaw,
        head_yaw,
        jumping,
        no_jump_delay,
        jump_trigger_time,
        may_fly,
        mobility_restricted,
        invulnerable,
        spectator,
        flying,
        flying_speed,
        was_jumping,
        auto_jump_enabled,
        auto_jump_time,
        was_auto_jump,
        move_vector,
        applied_input,
        glider,
        pitch,
        fall_flying,
        sleeping,
        fall_fly_ticks,
        glide_ending,
        server_owns_glide,
        glider_wear,
        location_effects,
        auto_spin_attack_ticks,
        auto_spin_attack_dmg,
        auto_spin_attack_item: _,
        spin_targets: _,
        spin_hit: _,
        sprinting,
        sprint_input,
        shift_key_down,
        local_crouching,
        pose,
        held_pose: _,
        dimensions,
        size_answer: _,
        scale,
        speed,
        item_use_speed,
        item_use_slows_sprint,
        slippery: _,
        nudge,
        last_climbable,
        on_climbable,
        steps,
        crystal_sound_intensity,
        last_crystal_sound_play_tick,
        needs_sync,
        sync_position,
        teleported,
        teleported_delta,
        events: _,
        shoulder_removal_pending: _,
        wake_pending: _,
        attributes,
        impulse,
        spawn_extra_particles_on_fall,
        health,
        status,
        fluids,
        in_powder_snow,
        was_in_powder_snow,
        // Only a mod listener reads this contact. Offline windows run without installed mods.
        powder_snow_contact: _,
        ticks_frozen,
        leather_boots,
        freeze_immune,
        breathes_under_water: _,
        burn_from_stepping_immune,
        old_position,
        server_copy,
        replaying,
        wall_hit_events: _,
        client_side,
        entity_id,
        client_loaded,
        block_effects,
        hurt_log: _,
        attack_log: _,
        border,
        spawn_protection: _,
        collision_exclusions,
        collision_reads: _,
        inside_quiet: _,
        // Taken before a tick ends.
        lids: _,
    } = body;
    for v in [
        *swimming,
        *is_passenger,
        *jumping,
        *may_fly,
        *mobility_restricted,
        *invulnerable,
        *spectator,
        *flying,
        *was_jumping,
        *auto_jump_enabled,
        *was_auto_jump,
        *glider,
        *fall_flying,
        *sleeping,
        *glide_ending,
        *server_owns_glide,
        *sprinting,
        *shift_key_down,
        *local_crouching,
        *item_use_slows_sprint,
        *on_climbable,
        *needs_sync,
        *sync_position,
        *teleported,
        *spawn_extra_particles_on_fall,
        *in_powder_snow,
        *was_in_powder_snow,
        *leather_boots,
        *freeze_immune,
        *no_gravity,
        *burn_from_stepping_immune,
        *server_copy,
        *replaying,
        *client_side,
        *client_loaded,
        *block_effects,
    ] {
        w.bool(v);
    }
    for v in [
        *fire_ticks,
        *air,
        *respiration,
        *no_jump_delay,
        *jump_trigger_time,
        *auto_jump_time,
        *fall_fly_ticks,
        *auto_spin_attack_ticks,
        *last_crystal_sound_play_tick,
        *ticks_frozen,
        *entity_id,
    ] {
        w.i32(v);
    }
    for v in [
        *yaw,
        *head_yaw,
        *flying_speed,
        *pitch,
        *auto_spin_attack_dmg,
        *scale,
        *speed,
        *crystal_sound_intensity,
    ] {
        w.f32(v);
    }
    for v in [*position, *velocity, *stuck_multiplier, *old_position] {
        w.vec3(v);
    }
    w.f64(*fall_distance);
    for v in [move_vector, applied_input] {
        w.f32(v[0]);
        w.f32(v[1]);
    }
    w.u32(*glider_wear);
    teleported_delta.iter().for_each(|&v| w.bool(v));
    let horizon_world::ground_support::GroundState {
        on_ground,
        horizontal_collision,
        on_ground_no_blocks,
        supporting_block,
    } = *ground;
    w.bool(on_ground);
    w.bool(horizontal_collision);
    w.bool(on_ground_no_blocks);
    w.opt(supporting_block, W::block_pos);
    let horizon_world::entity_move::CollisionFlags {
        horizontal,
        vertical,
        below,
        minor,
    } = *collision;
    [horizontal, vertical, below, minor]
        .into_iter()
        .for_each(|v| w.bool(v));
    w.len(history.records().len());
    for record in history.records() {
        w.vec3(record.from);
        w.vec3(record.to);
        w.opt(record.original, W::vec3);
    }
    w.i64(piston.game_time);
    w.three(piston.deltas);
    let crate::motion::LocationEffects {
        on_soul_speed_block,
        block,
        landed,
        boots_level,
        applied_level,
    } = location_effects;
    w.bool(*on_soul_speed_block);
    w.opt(*block, W::block_pos);
    w.bool(*landed);
    w.u32(*boots_level);
    w.u32(*applied_level);
    let crate::sprint::SprintState {
        trigger_time,
        previous_forward,
        previous_shift,
    } = *sprint_input;
    w.i32(trigger_time);
    w.bool(previous_forward);
    w.bool(previous_shift);
    put_pose(w, *pose);
    w.f32(dimensions.width);
    w.f32(dimensions.height);
    w.f32(dimensions.eye_height);
    w.opt(*item_use_speed, W::f32);
    nudge.iter().for_each(|&v| w.opt(v, W::f64));
    w.opt(*last_climbable, W::block_pos);
    w.f32(steps.movement);
    w.f32(steps.flight);
    w.f32(steps.next_step);
    put_attributes(w, attributes);
    w.i32(impulse.reset_grace_time);
    w.opt(impulse.impact_position, W::vec3);
    w.i32(health.food.food);
    w.f32(health.food.saturation);
    w.f32(health.food.exhaustion);
    w.i32(health.food.timer);
    put_status(w, status);
    w.bool(fluids.was_touching_water);
    w.bool(fluids.was_eye_in_water);
    w.opt(fluids.previous_swimmable_eye, W::bool);
    w.bool(fluids.first_tick);
    w.bool(fluids.fast_lava);
    w.opt(border.as_ref(), |w, b| {
        let [x, z] = b.center();
        w.f64(x);
        w.f64(z);
        w.f64(b.size());
        w.i32(b.absolute_max());
    });
    let boxes = collision_exclusions.boxes();
    w.len(boxes.len());
    for b in boxes {
        w.vec3(b.min_position());
        w.vec3(b.max_position());
    }
}

/// [`put_body`] read onto `body` (a new one, for what wasn't written).
pub fn get_body(r: &mut R, body: &mut PlayerMotion) -> Result<()> {
    let mut bools = [false; 36];
    for b in &mut bools {
        *b = r.bool()?;
    }
    [
        body.swimming,
        body.is_passenger,
        body.jumping,
        body.may_fly,
        body.mobility_restricted,
        body.invulnerable,
        body.spectator,
        body.flying,
        body.was_jumping,
        body.auto_jump_enabled,
        body.was_auto_jump,
        body.glider,
        body.fall_flying,
        body.sleeping,
        body.glide_ending,
        body.server_owns_glide,
        body.sprinting,
        body.shift_key_down,
        body.local_crouching,
        body.item_use_slows_sprint,
        body.on_climbable,
        body.needs_sync,
        body.sync_position,
        body.teleported,
        body.spawn_extra_particles_on_fall,
        body.in_powder_snow,
        body.was_in_powder_snow,
        body.leather_boots,
        body.freeze_immune,
        body.no_gravity,
        body.burn_from_stepping_immune,
        body.server_copy,
        body.replaying,
        body.client_side,
        body.client_loaded,
        body.block_effects,
    ] = bools;
    let mut ints = [0; 11];
    for v in &mut ints {
        *v = r.i32()?;
    }
    [
        body.fire_ticks,
        body.air,
        body.respiration,
        body.no_jump_delay,
        body.jump_trigger_time,
        body.auto_jump_time,
        body.fall_fly_ticks,
        body.auto_spin_attack_ticks,
        body.last_crystal_sound_play_tick,
        body.ticks_frozen,
        body.entity_id,
    ] = ints;
    let mut floats = [0.0; 8];
    for v in &mut floats {
        *v = r.f32()?;
    }
    [
        body.yaw,
        body.head_yaw,
        body.flying_speed,
        body.pitch,
        body.auto_spin_attack_dmg,
        body.scale,
        body.speed,
        body.crystal_sound_intensity,
    ] = floats;
    body.position = r.vec3()?;
    body.velocity = r.vec3()?;
    body.stuck_multiplier = r.vec3()?;
    body.old_position = r.vec3()?;
    body.fall_distance = r.f64()?;
    body.move_vector = [r.f32()?, r.f32()?];
    body.applied_input = [r.f32()?, r.f32()?];
    body.glider_wear = r.u32()?;
    body.teleported_delta = [r.bool()?, r.bool()?, r.bool()?];
    body.ground.on_ground = r.bool()?;
    body.ground.horizontal_collision = r.bool()?;
    body.ground.on_ground_no_blocks = r.bool()?;
    body.ground.supporting_block = r.opt(R::block_pos)?;
    body.collision.horizontal = r.bool()?;
    body.collision.vertical = r.bool()?;
    body.collision.below = r.bool()?;
    body.collision.minor = r.bool()?;
    body.history.clear();
    for _ in 0..r.count()? {
        let from = r.vec3()?;
        let to = r.vec3()?;
        let original = r.opt(R::vec3)?;
        body.history
            .add(horizon_world::entity_move::MovementRecord { from, to, original });
    }
    body.piston.game_time = r.i64()?;
    body.piston.deltas = r.three()?;
    body.location_effects.on_soul_speed_block = r.bool()?;
    body.location_effects.block = r.opt(R::block_pos)?;
    body.location_effects.landed = r.bool()?;
    body.location_effects.boots_level = r.u32()?;
    body.location_effects.applied_level = r.u32()?;
    body.sprint_input.trigger_time = r.i32()?;
    body.sprint_input.previous_forward = r.bool()?;
    body.sprint_input.previous_shift = r.bool()?;
    body.pose = get_pose(r)?;
    body.dimensions.width = r.f32()?;
    body.dimensions.height = r.f32()?;
    body.dimensions.eye_height = r.f32()?;
    body.item_use_speed = r.opt(R::f32)?;
    body.nudge = [r.opt(R::f64)?, r.opt(R::f64)?];
    body.last_climbable = r.opt(R::block_pos)?;
    body.steps.movement = r.f32()?;
    body.steps.flight = r.f32()?;
    body.steps.next_step = r.f32()?;
    get_attributes(r, &mut body.attributes)?;
    body.impulse.reset_grace_time = r.i32()?;
    body.impulse.impact_position = r.opt(R::vec3)?;
    body.health.food.food = r.i32()?;
    body.health.food.saturation = r.f32()?;
    body.health.food.exhaustion = r.f32()?;
    body.health.food.timer = r.i32()?;
    body.status = get_status(r)?;
    body.fluids.was_touching_water = r.bool()?;
    body.fluids.was_eye_in_water = r.bool()?;
    body.fluids.previous_swimmable_eye = r.opt(R::bool)?;
    body.fluids.first_tick = r.bool()?;
    body.fluids.fast_lava = r.bool()?;
    body.border = r.opt(|r| {
        let center = [r.f64()?, r.f64()?];
        let (size, max) = (r.f64()?, r.i32()?);
        horizon_core::geometry::border::BorderGeometry::new(center, size, max)
            .map_err(|e| format!("border: {e:?}"))
    })?;
    let mut boxes = Vec::new();
    for _ in 0..r.count()? {
        let (lo, hi) = (r.vec3()?, r.vec3()?);
        boxes.push([lo.x, lo.y, lo.z, hi.x, hi.y, hi.z]);
    }
    body.collision_exclusions.clear();
    if !boxes.is_empty() {
        body.collision_exclusions
            .set(&boxes)
            .map_err(|e| format!("collision exclusions: {e:?}"))?;
    }
    body.events.clear();
    Ok(())
}

pub fn put_change(w: &mut W, change: Change) {
    match change {
        Change::Velocity(v) => {
            w.u8(0);
            w.three(v);
        }
        Change::Knockback(v) => {
            w.u8(1);
            w.three(v);
        }
        Change::Attributes { sprint } => {
            w.u8(2);
            w.opt(sprint, W::bool);
        }
        Change::Sprinting(v) => {
            w.u8(3);
            w.bool(v);
        }
        Change::Gliding(v) => {
            w.u8(4);
            w.bool(v);
        }
        Change::Effects => w.u8(5),
        Change::Abilities => w.u8(6),
        Change::Teleport => w.u8(7),
        Change::Using(v) => {
            w.u8(8);
            w.bool(v);
        }
    }
}

pub fn get_change(r: &mut R) -> Result<Change> {
    Ok(match r.u8()? {
        0 => Change::Velocity(r.three()?),
        1 => Change::Knockback(r.three()?),
        2 => Change::Attributes {
            sprint: r.opt(R::bool)?,
        },
        3 => Change::Sprinting(r.bool()?),
        4 => Change::Gliding(r.bool()?),
        5 => Change::Effects,
        6 => Change::Abilities,
        7 => Change::Teleport,
        8 => Change::Using(r.bool()?),
        c => return Err(format!("no change {c}")),
    })
}

pub fn put_worn(w: &mut W, worn: &Worn) {
    match worn {
        Worn::Attributes(a) => {
            w.u8(0);
            put_attributes(w, a);
        }
        Worn::Effects(s) => {
            w.u8(1);
            put_status(w, s);
        }
    }
}

/// A worn set of attributes is read onto `template`'s (a new body's).
pub fn get_worn(r: &mut R, template: &Attributes) -> Result<Worn> {
    Ok(match r.u8()? {
        0 => {
            let mut a = template.clone();
            get_attributes(r, &mut a)?;
            Worn::Attributes(Box::new(a))
        }
        1 => Worn::Effects(get_status(r)?),
        k => return Err(format!("no worn kind {k}")),
    })
}

pub fn put_tick(w: &mut W, t: &ClientTick) {
    let ClientTick {
        input,
        sprinting,
        yaw,
        pitch,
        position,
        flags,
        seen,
        launch,
        used,
        slowed,
    } = *t;
    w.u8(input);
    w.bool(sprinting);
    w.f32(yaw);
    w.f32(pitch);
    w.opt(position, W::three);
    w.opt(flags, W::u8);
    w.opt(seen, W::u64);
    w.opt(launch, |w, (strength, lift)| {
        w.f64(strength);
        w.bool(lift);
    });
    w.opt(used, W::bool);
    w.opt(slowed, |w, (speed, slows)| {
        w.f32(speed);
        w.bool(slows);
    });
}

pub fn get_tick(r: &mut R) -> Result<ClientTick> {
    Ok(ClientTick {
        input: r.u8()?,
        sprinting: r.bool()?,
        yaw: r.f32()?,
        pitch: r.f32()?,
        position: r.opt(R::three)?,
        flags: r.opt(R::u8)?,
        seen: r.opt(R::u64)?,
        launch: r.opt(|r| {
            let strength = if r.launch_strength {
                r.f64()?
            } else {
                stock_strength(r.u8()?)
            };
            Ok((strength, r.bool()?))
        })?,
        used: r.opt(R::bool)?,
        slowed: r.opt(|r| Ok((r.f32()?, r.bool()?)))?,
    })
}

pub fn put_restart(w: &mut W, restart: &Restart) {
    let Restart {
        at,
        kept_motion,
        flying,
        ended,
        changed,
    } = *restart;
    w.three(at);
    w.bool(kept_motion);
    w.opt(flying, W::bool);
    w.u64(ended);
    w.u64(changed);
}

pub fn get_restart(r: &mut R) -> Result<Restart> {
    Ok(Restart {
        at: r.three()?,
        kept_motion: r.bool()?,
        flying: r.opt(R::bool)?,
        ended: r.u64()?,
        changed: r.u64()?,
    })
}

pub fn put_record(w: &mut W, record: &Record) {
    let Record {
        current,
        ticks,
        seen,
        pinged,
        unanswered,
        ended,
        used,
        // The game judges a use in the tick the hub heard it, before the turn: none is left for a
        // keyframe (one it never judged, a dead player's, has no tick to slow).
        judging: _,
        restart,
        changes,
        changed,
        teleport,
        worn,
        had,
        near,
        near_dropped,
        log: _,
        lag,
        // A window keeps no lids and no geysers.
        lids: _,
        geysers: _,
    } = record;
    put_tick(w, current);
    w.len(ticks.len());
    ticks.iter().for_each(|t| put_tick(w, t));
    w.opt(*seen, W::u64);
    w.opt(*pinged, W::u64);
    w.u64(*unanswered);
    w.u64(*ended);
    w.opt(*used, W::u64);
    w.opt(restart.as_ref(), put_restart);
    w.len(changes.len());
    for &(tick, change) in changes {
        w.u64(tick);
        put_change(w, change);
    }
    w.u64(*changed);
    w.opt(*teleport, W::u64);
    w.len(worn.len());
    for (change, sent, worn) in worn {
        w.u64(*change);
        w.u64(*sent);
        put_worn(w, worn);
    }
    for had in had {
        w.opt(had.as_ref(), put_worn);
    }
    w.len(near.len());
    for &(tick, pos) in near {
        w.u64(tick);
        w.opt(pos, W::pos);
    }
    w.opt(*near_dropped, W::u64);
    w.opt(lag.left, W::u32);
    w.opt(lag.topped_up, W::u64);
}

pub fn get_record(r: &mut R, template: &Attributes) -> Result<Record> {
    let current = get_tick(r)?;
    let mut ticks = VecDeque::new();
    for _ in 0..r.count()? {
        ticks.push_back(get_tick(r)?);
    }
    let seen = r.opt(R::u64)?;
    let pinged = r.opt(R::u64)?;
    let unanswered = r.u64()?;
    let ended = r.u64()?;
    let used = r.opt(R::u64)?;
    let restart = r.opt(get_restart)?;
    let mut changes = VecDeque::new();
    for _ in 0..r.count()? {
        changes.push_back((r.u64()?, get_change(r)?));
    }
    let changed = r.u64()?;
    let teleport = r.opt(R::u64)?;
    let mut worn = VecDeque::new();
    for _ in 0..r.count()? {
        worn.push_back((r.u64()?, r.u64()?, get_worn(r, template)?));
    }
    let had = [
        r.opt(|r| get_worn(r, template))?,
        r.opt(|r| get_worn(r, template))?,
    ];
    let mut near = VecDeque::new();
    for _ in 0..r.count()? {
        near.push_back((r.u64()?, r.opt(R::pos)?));
    }
    let near_dropped = r.opt(R::u64)?;
    let lag = crate::lan::prediction::LagCredit {
        left: r.opt(R::u32)?,
        topped_up: r.opt(R::u64)?,
    };
    Ok(Record {
        current,
        ticks,
        seen,
        pinged,
        unanswered,
        ended,
        used,
        judging: VecDeque::new(),
        restart,
        changes,
        changed,
        teleport,
        worn,
        had,
        near,
        near_dropped,
        log: None,
        lag,
        lids: None,
        geysers: Vec::new(),
    })
}

pub fn put_played(w: &mut W, p: &Played) {
    let Played {
        offset,
        candidate,
        ground,
        off,
        moved,
        client,
        state,
        input,
        at,
        velocity,
    } = *p;
    w.f64(offset);
    w.u8(candidate);
    w.bool(ground);
    w.three(off);
    w.f64(moved);
    w.three(client);
    w.u8(state);
    w.u8(input);
    w.three(at);
    w.three(velocity);
}

pub fn get_played(r: &mut R) -> Result<Played> {
    Ok(Played {
        offset: r.f64()?,
        candidate: r.u8()?,
        ground: r.bool()?,
        off: r.three()?,
        moved: r.f64()?,
        client: r.three()?,
        state: r.u8()?,
        input: r.u8()?,
        at: r.three()?,
        velocity: r.three()?,
    })
}

pub fn put_over(w: &mut W, o: &Over) {
    let Over {
        ticks,
        worst,
        weight,
        at_worst,
        moved,
        gross,
        gross_weight,
        gross_air,
        gross_from,
        gross_worst,
    } = o;
    w.u32(*ticks);
    w.f64(*worst);
    w.f32(*weight);
    w.opt(at_worst.as_ref(), put_played);
    w.bool(*moved);
    w.u32(*gross);
    w.f32(*gross_weight);
    w.bool(*gross_air);
    w.opt(*gross_from, W::three);
    w.opt(gross_worst.as_ref(), put_played);
}

pub fn get_over(r: &mut R) -> Result<Over> {
    Ok(Over {
        ticks: r.u32()?,
        worst: r.f64()?,
        weight: r.f32()?,
        at_worst: r.opt(get_played)?,
        moved: r.bool()?,
        gross: r.u32()?,
        gross_weight: r.f32()?,
        gross_air: r.bool()?,
        gross_from: r.opt(R::three)?,
        gross_worst: r.opt(get_played)?,
    })
}

pub fn put_replay(w: &mut W, replay: &Replay) {
    let Replay {
        body,
        said,
        agreed,
        drift,
        played,
        applied,
        fresh,
        kept,
        using,
        used,
        use_window,
        jump_unsure,
        claimed,
        forward,
        steady,
        missed,
        meeting,
        fell,
        slid,
        gross_from,
        gross_quiet,
        air_hover_ticks,
        lag_credit,
        lag_drift,
        paid: _,
        shoved: _,
        launch,
        held,
        seen_use,
        told,
        ticks,
        ..
    } = replay;
    put_body(w, body);
    w.vec3(*said);
    w.vec3(*agreed);
    w.u8(*drift);
    w.u64(*played);
    w.u64(*applied);
    w.bool(*fresh);
    w.bool(*kept);
    w.opt(*using, W::f32);
    w.opt(*used, W::f32);
    w.u8(*use_window);
    w.u8(*jump_unsure);
    w.bool(*claimed);
    w.bool(*forward);
    w.u8(*steady);
    w.vec3(*missed);
    w.opt(*meeting, W::vec3);
    w.f64(*fell);
    w.f64(*slid);
    w.opt(*gross_from, W::vec3);
    w.u8(*gross_quiet);
    w.u8(*air_hover_ticks);
    w.u32(*lag_credit);
    w.bool(*lag_drift);
    w.opt(*launch, |w, l| {
        w.three(l.look);
        w.f64(l.strength);
        w.bool(l.lift);
        w.u8(l.ticks);
        w.f64(l.pushed);
    });
    w.opt(*held, W::bool);
    w.opt(*seen_use, |w, (speed, slows)| {
        w.f32(speed);
        w.bool(slows);
    });
    w.len(ticks.len());
    ticks.iter().for_each(|p| put_played(w, p));
    w.opt(*told, |w, told| {
        w.bool(told.using);
        w.u64(told.sent);
        w.u64(told.ticks);
        w.u64(told.gap);
        w.opt(told.began, W::u64);
        w.bool(told.clicked);
    });
}

/// A replay read back, its body onto `template` (a new body).
pub fn get_replay(r: &mut R, mut template: PlayerMotion) -> Result<Replay> {
    get_body(r, &mut template)?;
    let body = Box::new(template);
    let said = r.vec3()?;
    let agreed = r.vec3()?;
    let drift = r.u8()?;
    let played = r.u64()?;
    let applied = r.u64()?;
    let fresh = r.bool()?;
    let kept = r.bool()?;
    let using = r.opt(R::f32)?;
    let used = r.opt(R::f32)?;
    let use_window = r.u8()?;
    let jump_unsure = r.u8()?;
    let claimed = r.bool()?;
    let forward = r.bool()?;
    let steady = r.u8()?;
    let missed = r.vec3()?;
    let meeting = r.opt(R::vec3)?;
    let fell = r.f64()?;
    let slid = r.f64()?;
    let gross_from = r.opt(R::vec3)?;
    let gross_quiet = r.u8()?;
    let air_hover_ticks = r.u8()?;
    let lag_credit = r.u32()?;
    let lag_drift = r.bool()?;
    let launch = r.opt(|r| {
        Ok(super::super::launch::Launch {
            look: r.three()?,
            strength: r.f64()?,
            lift: r.bool()?,
            ticks: r.u8()?,
            pushed: r.f64()?,
        })
    })?;
    let held = r.opt(R::bool)?;
    let seen_use = r.opt(|r| Ok((r.f32()?, r.bool()?)))?;
    let mut ticks = VecDeque::new();
    for _ in 0..r.count()? {
        ticks.push_back(get_played(r)?);
    }
    // Windows before v12 end here.
    let told = if r.done() {
        None
    } else {
        r.opt(|r| {
            Ok(super::super::ToldUse {
                using: r.bool()?,
                sent: r.u64()?,
                ticks: r.u64()?,
                gap: r.u64()?,
                began: r.opt(R::u64)?,
                clicked: r.bool()?,
            })
        })?
    };
    Ok(Replay {
        paid: None,
        shoved: 0,
        body,
        said,
        agreed,
        drift,
        played,
        applied,
        fresh,
        kept,
        using,
        used,
        use_window,
        jump_unsure,
        claimed,
        forward,
        steady,
        missed,
        meeting,
        fell,
        slid,
        gross_from,
        gross_quiet,
        air_hover_ticks,
        lag_credit,
        lag_drift,
        launch,
        held,
        seen_use,
        told,
        ticks,
        boundaries: Default::default(),
        lids: None,
        lid_met: 0,
        heard: None,
        blown: Vec::new(),
    })
}
