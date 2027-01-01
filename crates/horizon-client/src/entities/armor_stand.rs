//! `ArmorStand` movement, climbing, inside-block contacts, and tick simulation.
use super::*;

impl StandMedium {
    pub fn from_heights(water_height: f64, lava_height: f64) -> Self {
        if water_height > 0.0 {
            Self::Water
        } else if lava_height > 0.0 {
            Self::Lava {
                shallow: lava_height <= 0.4,
            }
        } else {
            Self::Air
        }
    }
}
/// Armor stands share LivingEntity's block/tag and trapdoor climb predicate.
struct StandClimbing<'a> {
    world: &'a World,
    position: BlockPos,
    fall_flying: bool,
}
impl horizon_world::climbing::ClimbingWorld for StandClimbing<'_> {
    type Error = std::convert::Infallible;
    fn is_spectator(&mut self) -> Result<bool, Self::Error> {
        Ok(false)
    }
    fn is_fall_flying(&mut self) -> Result<bool, Self::Error> {
        Ok(self.fall_flying)
    }
    fn block_position(&mut self) -> Result<BlockPos, Self::Error> {
        Ok(self.position)
    }
    fn in_block_state(&mut self) -> Result<horizon_world::registry::BlockStateId, Self::Error> {
        self.block_state(self.position)
    }
    fn block_state(
        &mut self,
        p: BlockPos,
    ) -> Result<horizon_world::registry::BlockStateId, Self::Error> {
        Ok(self.world.block(p.x, p.y, p.z))
    }
    fn set_last_climbable_position(&mut self, _: BlockPos) {}
}

#[cfg(test)]
impl ArmorStand {
    /// A whole travel for the unit tests, with no bubble column.
    pub(crate) fn tick(
        &mut self,
        scene: &mut crate::collisions::SceneCollisions,
        facts: &BlockFacts,
        climbing: &horizon_world::climbing::ClimbingRegistry,
        in_water: bool,
        border: Option<&BorderGeometry>,
    ) {
        let context = crate::test_resources::server_loop_context();
        let medium = if in_water {
            StandMedium::Water
        } else {
            StandMedium::Air
        };
        if let Some(step) = self.tick_move(scene, facts, climbing, medium, border, &[], context) {
            let medium = if in_water {
                StandMedium::Water
            } else {
                StandMedium::Air
            };
            self.tick_settle(medium, step);
        }
        self.apply_honey_slide(scene.world, facts);
    }
}
impl ArmorStand {
    pub const SLOTS: [&'static str; 6] = ["mainhand", "offhand", "feet", "legs", "chest", "head"];
    /// The `Pose` compound's keys.
    pub const POSE_KEYS: [&'static str; 6] =
        ["Head", "Body", "LeftArm", "RightArm", "LeftLeg", "RightLeg"];
    /// `ArmorStand.DEFAULT_*_POSE`.
    pub const DEFAULT_POSE: [[f32; 3]; 6] = [
        [0.0, 0.0, 0.0],
        [0.0, 0.0, 0.0],
        [-10.0, 0.0, -10.0],
        [-15.0, 0.0, 10.0],
        [-1.0, 0.0, -1.0],
        [1.0, 0.0, 1.0],
    ];
    /// Where the renderer draws the stand `alpha` of the way through the tick
    /// (`EntityRenderer`'s `Mth.lerp(partialTick, xo, x)` and so on).
    pub fn render_position(&self, alpha: f64) -> Vec3 {
        self.previous.lerp(self.position, alpha)
    }
    /// `ArmorStand.getDimensionsMarker(false)`: the width, height and eye
    /// height of the box a stand has without the marker flag, which is the box
    /// a marker's light probe walks (`MARKER_DIMENSIONS` itself is empty, and
    /// `isBaby()` is `isSmall()`).
    pub fn probe_dimensions(&self) -> (f64, f64, f64) {
        if self.small {
            (0.25, 0.9875, 0.9875)
        } else {
            (0.5, 1.975, 1.7775)
        }
    }
    /// `ArmorStand.getLightProbePosition` as the cell the renderer reads
    /// (`BlockPos.containing` of the position it returns): a marker walks
    /// `BlockPos.betweenClosed` of its non-marker box at `position()` - it
    /// takes no partial tick - and returns the first cell whose brightness
    /// `max(block, sky)` is 15, else the brightest, ties going to the first
    /// cell walked; every other stand is lit from its eye
    /// (`Entity.getLightProbePosition` is `getEyePosition(partialTick)`).
    /// `light` is the level's packed light.
    pub fn light_probe(
        &self,
        partial: f64,
        mut light: impl FnMut(i32, i32, i32) -> u8,
    ) -> [i32; 3] {
        let (width, height, eye) = self.probe_dimensions();
        if !self.marker {
            let at = self.render_position(partial);
            return [at.x.floor_i32(), (at.y + eye).floor_i32(), at.z.floor_i32()];
        }
        let half = width / 2.0;
        let (lo_x, hi_x) = (
            (self.position.x - half).floor_i32(),
            (self.position.x + half).floor_i32(),
        );
        let (lo_z, hi_z) = (
            (self.position.z - half).floor_i32(),
            (self.position.z + half).floor_i32(),
        );
        let (lo_y, hi_y) = (
            self.position.y.floor_i32(),
            (self.position.y + height).floor_i32(),
        );
        // `BlockPos.betweenClosed` walks x fastest, then y, then z; the stand's
        // own cell is what it falls back to when the box is empty.
        let mut best = [
            self.position.x.floor_i32(),
            self.position.y.floor_i32(),
            self.position.z.floor_i32(),
        ];
        let mut brightest = i32::MIN;
        for cell_z in lo_z..=hi_z {
            for cell_y in lo_y..=hi_y {
                for cell_x in lo_x..=hi_x {
                    let level = light(cell_x, cell_y, cell_z);
                    let brightness = i32::from((level & 15).max(level >> 4));
                    if brightness == 15 {
                        return [cell_x, cell_y, cell_z];
                    }
                    if brightness > brightest {
                        brightest = brightness;
                        best = [cell_x, cell_y, cell_z];
                    }
                }
            }
        }
        best
    }
    /// `EntityRenderer.getPackedLightCoords` for the cell `light_probe` chose:
    /// the level's sky light over the cell's block light, at 15 block light
    /// while the stand `isOnFire`. `light` is the level's packed light.
    pub fn render_light(&self, light: u8) -> u32 {
        let block = if self.fire_ticks > 0 { 15 } else { light & 15 };
        (u32::from(light >> 4) * 16) | ((u32::from(block) * 16) << 8)
    }
    /// The body's yaw `alpha` of the way through the tick
    /// (`LivingEntityRenderer.solveBodyRot`: `Mth.rotLerp(partialTick,
    /// yBodyRotO, yBodyRot)`).
    pub fn render_yaw(&self, alpha: f32) -> f32 {
        self.previous_yaw + alpha * crate::camera::wrap_degrees(self.yaw - self.previous_yaw)
    }
    /// Whether `effect` (namespaced) is active on the stand.
    pub fn has_effect(&self, effect: &str) -> bool {
        self.effects.iter().any(|e| e.id == effect)
    }
    /// `LivingEntity.addEffect` for a stand, as `Mob::add_effect_with` stores
    /// it: `MobEffectInstance.update`'s rules for one already there, hidden
    /// weaker instances included. Returns whether the active instance or its
    /// flags changed. A stand's `canBeAffected` is the tag check the caller
    /// asks before this.
    pub fn add_effect_with(
        &mut self,
        effect: &'static str,
        ticks: i32,
        amplifier: i32,
        ambient: bool,
        visible: bool,
    ) -> bool {
        let effect = horizon_client_core::potions::namespaced(effect);
        let incoming = crate::effects::EffectInstance::new(effect, ticks, amplifier)
            .with_flags(ambient, visible);
        self.add_effect_instance(effect, incoming)
    }
    /// [`ArmorStand::add_effect_with`] of an already resolved instance.
    pub fn add_effect_instance(
        &mut self,
        effect: &'static str,
        mut incoming: crate::effects::EffectInstance,
    ) -> bool {
        incoming.id = effect;
        let index = self.effects.iter().position(|e| e.id == effect);
        let (stored, changed) = crate::mobs::StoredEffect::merge(
            index.map(|i| &self.effects[i]),
            incoming,
            &mut self.ambient_effects,
            &mut self.hidden_effects,
            &mut self.effect_chains,
        );
        match index {
            Some(i) => self.effects[i] = stored,
            None => self.effects.push(stored),
        }
        changed
    }
    /// Drops the effects `keep` refuses, with their hidden chains and flags:
    /// `LivingEntity.removeEffect` / `removeAllEffects` as the mob store does.
    pub fn retain_effects(
        &mut self,
        mut keep: impl FnMut(&crate::mobs::StoredEffect) -> bool,
    ) -> bool {
        let before = self.effects.len();
        self.effects.retain(|e| keep(e));
        let changed = self.effects.len() != before;
        if changed {
            let effects = &self.effects;
            self.effect_chains
                .retain(|e| effects.iter().any(|x| x.id == e.id));
            self.hidden_effects
                .retain(|e| effects.iter().any(|x| x.id == *e));
            self.ambient_effects
                .retain(|e| effects.iter().any(|x| x.id == *e));
        }
        changed
    }
    /// Whether `tick_effects` would change anything this tick: a finite
    /// effect counts down, a spent one (0, or a loaded negative other than
    /// -1) drops, and an infinite one still counts its hidden chain down.
    /// An infinite effect only wakes the stand for periodic work or a
    /// hidden chain that has time left to count down.
    pub fn effects_will_tick(&self) -> bool {
        fn chain_will_tick(effect: &crate::effects::EffectInstance) -> bool {
            (effect.duration != -1 && effect.duration != 0 && effect.duration != i32::MIN)
                || effect.hidden.as_deref().is_some_and(chain_will_tick)
        }
        self.effects.iter().any(|e| {
            e.duration != -1
                || match e.id {
                    "minecraft:regeneration" => {
                        self.health > 0.0
                            && self.age % 50i32.wrapping_shr(e.amplifier as u32).max(1) == 0
                    }
                    "minecraft:instant_health" => self.health > 0.0 && self.age >= 1,
                    "minecraft:absorption" => self.absorption_amount <= 0.0,
                    _ => {
                        e.registry_index.is_some()
                            && horizon_client_core::potions::is_mod_effect(e.id)
                    }
                }
                || self
                    .effect_chains
                    .iter()
                    .find(|h| h.id == e.id)
                    .is_some_and(chain_will_tick)
        })
    }
    /// `LivingEntity.tickEffects` for a stand, as `mobs::ai::tick_effects`
    /// runs it for a mob: each effect's periodic application first (with the
    /// duration it entered the tick with as the count, `age` for an infinite
    /// one), then the counting down with its hidden chain, a spent one
    /// promoting its hidden instance or dropping. `max_health` is the
    /// stand's `getMaxHealth()` for this tick (its live map's max health).
    ///
    /// Of the damaging periodic effects only the healing ones land on a
    /// stand: regeneration heals 1 and instant health heals `4 << amplifier`
    /// (a stand is not undead, so `HealOrHarmMobEffect` heals it). Poison,
    /// wither and instant damage ask `hurtServer` with magic or wither
    /// damage, which `ArmorStand.hurtServer` refuses — neither type is in
    /// `CAN_BREAK_ARMOR_STAND` or `ALWAYS_KILLS_ARMOR_STANDS` (nor the
    /// explosion, ignites or burns tags) — so they tick no damage here.
    pub fn tick_effects(&mut self, max_health: f32) {
        let max_health = max_health.max(0.0);
        for slot in 0..self.effects.len() {
            let effect = self.effects[slot].id;
            let amplifier = self.effects[slot].amplifier;
            // `hasRemainingDuration`: infinite (-1) or positive. Anything
            // else (0, or a loaded negative such as i32::MIN) ticks nothing
            // (not even the hidden chain) and the retain below drops it;
            // decrementing it would wrap MIN to MAX.
            let duration = self.effects[slot].duration;
            if duration != -1 && duration <= 0 {
                continue;
            }
            let infinite = duration == -1;
            let count = if infinite {
                self.age
            } else {
                self.effects[slot].duration
            };
            let interval = |base: i32| base.wrapping_shr(amplifier as u32).max(1);
            // AbsorptionMobEffect.applyEffectTick (asked on every tick):
            // false once the absorption is used up, so tickServer drops the
            // effect before it counts down (its hidden chain goes with it).
            let mut expired = false;
            match effect {
                // RegenerationMobEffect.applyEffectTick: heals 1.
                "minecraft:regeneration" if count % interval(50) == 0 && self.health > 0.0 => {
                    self.health = (self.health + 1.0).clamp(0.0, max_health);
                }
                // InstantenousMobEffect: a healing instant applies on every
                // tick it has time left, as the mob tick applies it.
                "minecraft:instant_health" if count >= 1 && self.health > 0.0 => {
                    let heal = 4i32.wrapping_shl(amplifier as u32).max(0) as f32;
                    self.health = (self.health + heal).clamp(0.0, max_health);
                }
                "minecraft:absorption" if self.absorption_amount <= 0.0 => {
                    expired = true;
                }
                _ => {}
            }
            if expired {
                self.effects[slot].duration = 0;
                continue;
            }
            if let Some(hidden) = self.effect_chains.iter_mut().find(|e| e.id == effect) {
                hidden.tick_down();
            }
            if duration > 0 {
                self.effects[slot].duration -= 1;
            }
            if self.effects[slot].duration == 0
                && let Some(chain) = self.effect_chains.iter().position(|e| e.id == effect)
            {
                let hidden = self.effect_chains.remove(chain);
                self.effects[slot] = crate::mobs::StoredEffect::from_instance(effect, &hidden);
                crate::mobs::store_effect_details(
                    effect,
                    hidden,
                    &mut self.ambient_effects,
                    &mut self.hidden_effects,
                    &mut self.effect_chains,
                );
            }
        }
        self.retain_effects(|e| e.duration > 0 || e.duration == -1);
    }
    /// A server's stand on its client, each tick:
    /// `setOldPosAndRot` (`ClientLevel.tickNonPassenger`), then the step of
    /// its `SteppedInterpolationHandler` (`step`: the position and yaw it is
    /// put at, when one is due). The yaw
    /// turns the short way and stays continuous, so a frame between ticks
    /// never spins it.
    pub fn interpolate(&mut self, step: Option<(Vec3, f32)>) {
        self.previous = self.position;
        self.previous_yaw = self.yaw;
        self.previous_pitch = self.pitch;
        if let Some((at, yaw)) = step {
            self.position = at;
            self.yaw += crate::camera::wrap_degrees(yaw - self.yaw);
        }
    }
    /// Put there at once, with nothing to blend from
    /// (`Entity.snapTo`).
    pub fn snap(&mut self, at: Vec3, yaw: f32) {
        self.position = at;
        self.previous = at;
        self.yaw = yaw;
        self.previous_yaw = yaw;
        self.previous_pitch = self.pitch;
    }
    pub fn new(id: u32, position: Vec3, yaw: f32) -> Self {
        Self {
            attachment_lifetime: Default::default(),
            pitch: 0.0,
            join: Default::default(),
            fire_ticks: 0,
            health: 20.0,
            death_time: 0,
            hurt_time: 0,
            absorption_amount: 0.0,
            effects: Vec::new(),
            effect_chains: Vec::new(),
            hidden_effects: Vec::new(),
            ambient_effects: Vec::new(),
            air_supply: 300,
            fall_flying: false,
            fall_fly_ticks: 0,
            age: 0,
            effect_modifiers: Vec::new(),
            id,
            position,
            previous: position,
            velocity: Vec3::ZERO,
            on_ground: false,
            yaw,
            previous_yaw: yaw,
            body_yaw: yaw,
            previous_body_yaw: yaw,
            head_yaw: yaw,
            previous_head_yaw: yaw,
            previous_pitch: 0.0,
            equipment: Default::default(),
            small: false,
            show_arms: false,
            no_base_plate: false,
            invisible: false,
            marker: false,
            scale: 1.0,
            camera_distance: 4.0,
            no_gravity: false,
            no_physics: None,
            custom_name: None,
            name_visible: false,
            last_hit: i64::MIN / 2,
            pose: Self::DEFAULT_POSE,
            vehicle: None,
            disabled_slots: 0,
            enchantment_block: None,
            enchantment_fall_distance: 0.0,
            stuck: Vec3::ZERO,
            campfire_lit: false,
            enchantment_equipment: Default::default(),
            soul_speed: [None; 8],
            live: Default::default(),
            first_tick: true,
            support: Default::default(),
            speed_instance: false,
            rest: None,
            sync_dirty: true,
            nameplate: Default::default(),
            powder_snow_walkable: false,
            size_answer: None,
        }
    }
    /// `ArmorStand.setYBodyRot` (26.4 `snapToYRot`): writes `yBodyRot`, `yBodyRotO`,
    /// `yHeadRot`, and `yHeadRotO` to `yaw`, leaving `yRot` itself untouched.
    pub fn set_body_yaw(&mut self, yaw: f32) {
        self.body_yaw = yaw;
        self.previous_body_yaw = yaw;
        self.head_yaw = yaw;
        self.previous_head_yaw = yaw;
    }
    /// `LivingEntity.addEffect` for a stand: the incoming instance updates
    /// the active one by vanilla's comparison, as in
    /// [`Self::add_effect_instance`].
    pub fn add_effect(
        &mut self,
        effect: &'static str,
        incoming: crate::effects::EffectInstance,
    ) -> bool {
        let effect = horizon_client_core::potions::namespaced(effect);
        self.add_effect_instance(effect, incoming)
    }
    /// The cells [`Self::on_pos_legacy`] answers one of, whatever `tall` says: the supporting
    /// block and the cell 0.2 below the feet in its column, or the cell the feet are in.
    pub fn on_pos_candidates(&self) -> ([BlockPos; 2], usize) {
        let y = (self.position.y - f64::from(0.2_f32)).floor_i32();
        match self.support.supporting_block {
            Some(p) => ([p, BlockPos::new(p.x, y, p.z)], 2),
            None => (
                [
                    BlockPos::new(self.position.x.floor_i32(), y, self.position.z.floor_i32()),
                    BlockPos::new(0, 0, 0),
                ],
                1,
            ),
        }
    }
    /// `Entity.getOnPos(0.2)` (`getOnPosLegacy`): the supporting block's
    /// column 0.2 below the feet, the supporting block itself when `tall`
    /// says it is a fence, wall or fence gate, else the cell 0.2 below.
    pub fn on_pos_legacy(&self, tall: impl Fn(BlockPos) -> bool) -> BlockPos {
        let y = (self.position.y - f64::from(0.2_f32)).floor_i32();
        match self.support.supporting_block {
            Some(p) if tall(p) => p,
            Some(p) => BlockPos::new(p.x, y, p.z),
            None => BlockPos::new(self.position.x.floor_i32(), y, self.position.z.floor_i32()),
        }
    }
    /// `EquipmentSlot.getFilterBit` of an `equipment` index (main hand, off
    /// hand, feet, legs, chest, head).
    fn filter_flag(slot: usize) -> u32 {
        [0, 5, 1, 2, 3, 4][slot]
    }
    /// `ArmorStand.isDisabled`: the slot is locked, or it is a hand and the
    /// stand has no arms.
    pub fn is_disabled(&self, slot: usize) -> bool {
        self.disabled_slots & (1 << Self::filter_flag(slot)) != 0 || (slot < 2 && !self.show_arms)
    }
    /// The `swapItem` locks: taking from a filled slot or putting into an
    /// empty one can each be disabled.
    pub fn swap_locked(&self, slot: usize) -> bool {
        let offset = if self.equipment[slot].is_some() {
            8
        } else {
            16
        };
        self.disabled_slots & (1 << (Self::filter_flag(slot) + offset)) != 0
    }
    pub fn environment_tick(
        &mut self,
        mut world: &World,
        facts: &BlockFacts,
        registry: &horizon_world::registry::BlockRegistry,
    ) -> Option<&'static str> {
        self.environment_tick_inner(&mut world, facts, registry, |_, _| false)
    }
    /// As `environment_tick`, allowing the caller to decide each actual damage attempt.
    /// Whether a block clears the stand's freeze this tick through
    /// `applyEffectsFromBlocks`: a fire block applies `CLEAR_FREEZE` itself
    /// (`BaseFireBlock.entityInside`), whatever the stand's `Fire`, and lava's
    /// `LAVA_IGNITE` (`Entity.lavaIgnite`) reaches `igniteForTicks`, which calls
    /// `clearFreeze`, as a campfire that lights the stand does. A lava cauldron applies both.
    /// A marker or `NoGravity` stand has `noPhysics`, so no
    /// block reaches it.
    pub fn freeze_cleared_by_blocks(&self, world: &World, facts: &BlockFacts) -> bool {
        if self.no_physics.unwrap_or(self.marker || self.no_gravity) {
            return false;
        }
        let (lo, hi) = (self.bounds().min_position(), self.bounds().max_position());
        let lava = (lo.x.floor_i32()..=hi.x.floor_i32()).any(|x| {
            (lo.y.floor_i32()..hi.y.ceil() as i32).any(|y| {
                (lo.z.floor_i32()..=hi.z.floor_i32())
                    .any(|z| facts.get(world.block(x, y, z)).fluid == Fluid::Lava)
            })
        });
        let near = crate::block_contact::contacts_around(world, facts, self.bounds());
        lava || self.campfire_lit
            || crate::motion::environment::fire_contact_gated(world, facts, self.bounds(), near)
                > 0.0
            || self.in_lava_cauldron(world, facts)
    }
    /// Whether this tick's move met the inside shape of a lava cauldron.
    fn in_lava_cauldron(&self, world: &World, facts: &BlockFacts) -> bool {
        use horizon_items::blocks::contact::LAVA_CAULDRON;
        let bounds = |at| self.bounds_at(at);
        let (from, to) = (self.previous, self.position);
        let near = crate::block_contact::contacts_moving(world, facts, bounds(from), bounds(to));
        let legs = Some(to.subtract(from));
        near & LAVA_CAULDRON != 0 && swept_lava_cauldrons(world, facts, bounds, from, to, legs) > 0
    }
    /// The lit campfires and soul campfires this tick's move met (`CampfireBlock.entityInside`).
    pub fn lit_campfires(
        &self,
        world: &World,
        facts: &BlockFacts,
        registry: &horizon_world::registry::BlockRegistry,
    ) -> usize {
        use horizon_items::blocks::contact::CAMPFIRE;
        if self.no_physics.unwrap_or(self.marker || self.no_gravity) {
            return 0;
        }
        let bounds = |at| self.bounds_at(at);
        let (from, to) = (self.previous, self.position);
        let near = crate::block_contact::contacts_moving(world, facts, bounds(from), bounds(to));
        if near & CAMPFIRE == 0 {
            return 0;
        }
        let mut lit = 0;
        let legs = Some(to.subtract(from));
        crate::falling_block::inside_blocks(bounds, from, to, legs, |p, _, _, _| {
            let state = world.block(p.x, p.y, p.z);
            let hit = facts.contact(state) == CAMPFIRE
                && registry
                    .state(state)
                    .and_then(|s| s.properties.get("lit"))
                    .is_some_and(|lit| lit == "true");
            lit += usize::from(hit);
            hit
        });
        lit
    }
    pub fn environment_tick_with_hook(
        &mut self,
        mut world: &mut World,
        facts: &BlockFacts,
        registry: &horizon_world::registry::BlockRegistry,
        mut invulnerable: impl FnMut(&mut World, &str) -> bool,
    ) -> Option<&'static str> {
        self.environment_tick_inner(&mut world, facts, registry, |world, damage| {
            invulnerable(world, damage)
        })
    }
    fn environment_tick_inner<W: std::ops::Deref<Target = World>>(
        &mut self,
        world: &mut W,
        facts: &BlockFacts,
        registry: &horizon_world::registry::BlockRegistry,
        mut invulnerable: impl FnMut(&mut W, &str) -> bool,
    ) -> Option<&'static str> {
        let (lo, hi) = (self.bounds().min_position(), self.bounds().max_position());
        // The damage type of the last hit that lowered its health.
        let mut hit_by = None;
        let (mut lava, mut lava_ignites) = (false, false);
        // `Entity.checkInsideBlocks` walks the cells of the box less 1e-5 and asks each for the
        // lava's height, so lava that only borders the stand or ends below it lights nothing.
        let walked = self.bounds().deflate(Vec3::new(1e-5, 1e-5, 1e-5));
        for x in lo.x.floor_i32()..=hi.x.floor_i32() {
            for y in lo.y.floor_i32()..hi.y.ceil() as i32 {
                for z in lo.z.floor_i32()..=hi.z.floor_i32() {
                    if facts.get(world.block(x, y, z)).fluid != Fluid::Lava {
                        continue;
                    }
                    let p = BlockPos::new(x, y, z);
                    lava = true;
                    lava_ignites |= crate::block_contact::fluid_box_at(world, facts, p)
                        .is_some_and(|fluid| walked.intersects(fluid));
                }
            }
        }
        if self.fire_ticks > 0 {
            if self.fire_ticks % 20 == 0
                && !lava
                && !self.invisible
                && !self.marker
                && self.health > 0.5
                && !invulnerable(world, "minecraft:on_fire")
            {
                self.health -= 4.0;
                hit_by = Some("minecraft:on_fire");
            }
            self.fire_ticks -= 1;
        }
        // `applyEffectsFromBlocks` reaches a stand with physics only (a marker or
        // NoGravity stand has `noPhysics`), and none that `baseTick`'s burn just
        // broke (`isAffectedByBlocks` wants it not removed). Broken *this tick*
        // is the gate, not the standing health: a stand that entered the tick
        // already low (0.1, or dying at 0) is still affected, and fire contact
        // below can break it.
        let affected = !self.no_physics.unwrap_or(self.marker || self.no_gravity)
            && !(hit_by.is_some() && self.health <= 0.5);
        // `CampfireBlock.entityInside` hurts during the walk, before FIRE_IGNITE.
        self.campfire_lit = false;
        let campfires = if affected {
            self.lit_campfires(world, facts, registry)
        } else {
            0
        };
        for _ in 0..campfires {
            self.campfire_lit |=
                self.ignite_hurt(world, "minecraft:campfire", &mut hit_by, &mut invulnerable);
        }
        // The fire blocks the box (less 1e-5) is in, each visited once by
        // `Entity.checkInsideBlocks`.
        let fires = if affected {
            let b = self.bounds().deflate(Vec3::new(1e-5, 1e-5, 1e-5));
            let (lo, hi) = (b.min_position(), b.max_position());
            let mut n = 0;
            for x in lo.x.floor_i32()..=hi.x.floor_i32() {
                for y in lo.y.floor_i32()..=hi.y.floor_i32() {
                    for z in lo.z.floor_i32()..=hi.z.floor_i32() {
                        let name = registry
                            .state(world.block(x, y, z))
                            .map(|s| s.name.as_str());
                        if matches!(name, Some("minecraft:fire" | "minecraft:soul_fire")) {
                            n += 1;
                        }
                    }
                }
            }
            n
        } else {
            0
        };
        if fires > 0 {
            // FIRE_IGNITE, `BaseFireBlock.fireIgnite`, once a tick however many
            // fire blocks: a negative `Fire` counts up by one; from 0 the stand
            // is lit for 8 seconds, every tick it stays in the fire, against
            // `baseTick`'s countdown.
            if self.fire_ticks < 0 {
                self.fire_ticks += 1;
            }
            if self.fire_ticks >= 0 {
                self.fire_ticks = self.fire_ticks.max(160);
            }
            // Then each fire block's `runAfter` `hurt(inFire)`.
            for _ in 0..fires {
                self.ignite_hurt(world, "minecraft:in_fire", &mut hit_by, &mut invulnerable);
            }
        }
        // LAVA_IGNITE after FIRE_IGNITE (`InsideBlockEffectType` order). `hurtServer` takes no
        // `lava` damage.
        if lava_ignites || (affected && self.in_lava_cauldron(world, facts)) {
            self.fire_ticks = self.fire_ticks.max(300);
        }
        // Broken only by damage taken this tick (`ArmorStand.causeDamage`
        // at 0.5 or below): a stand already at low health when the tick
        // starts is not broken by merely existing at that health. The
        // damage type that ran its health out is what vanilla's
        // `brokenByAnything` receives as the `DamageSource`.
        hit_by.filter(|_| self.health <= 0.5)
    }
    /// `ArmorStand.hurtServer` for a `damage` in IGNITES_ARMOR_STANDS: refused by an
    /// invulnerable, invisible or marker stand and by one this tick's damage broke (a stand that
    /// entered the tick low is not), it takes 0.15 off a burning stand and lights one that is not
    /// for 5 seconds (`igniteForSeconds(5)`). True when it lit the stand.
    fn ignite_hurt<W>(
        &mut self,
        world: &mut W,
        damage: &'static str,
        hit_by: &mut Option<&'static str>,
        invulnerable: &mut impl FnMut(&mut W, &str) -> bool,
    ) -> bool {
        if (hit_by.is_some() && self.health <= 0.5)
            || self.invisible
            || self.marker
            || invulnerable(world, damage)
        {
            return false;
        }
        if self.fire_ticks > 0 {
            self.health -= 0.15;
            *hit_by = Some(damage);
            return false;
        }
        self.fire_ticks = 100;
        true
    }
    /// `ArmorStand.canBeSeenByAnyone`: neither invisible nor a marker (dead or not, as vanilla
    /// asks nothing else), so targeting conditions such as a pufferfish's find it.
    pub fn can_be_seen_by_anyone(&self) -> bool {
        !self.invisible && !self.marker
    }
    /// Vanilla `[width, height, eye_height]` (`ArmorStand.getDefaultDimensions` scaled by `scale`).
    pub fn vanilla_dims(&self) -> [f32; 3] {
        if self.marker {
            return [0.0, 0.0, 0.0];
        }
        if self.small {
            [
                0.25_f32 * self.scale,
                0.9875_f32 * self.scale,
                0.9875_f32 * self.scale,
            ]
        } else {
            [
                0.5_f32 * self.scale,
                1.975_f32 * self.scale,
                1.7775_f32 * self.scale,
            ]
        }
    }
    /// Effective `[width, height, eye_height]`, applying a holding `entity_size` answer.
    pub fn dims(&self) -> [f32; 3] {
        let vanilla = self.vanilla_dims();
        self.size_answer
            .and_then(|answer| answer.holds(mod_api::Pose::Standing, vanilla))
            .unwrap_or(vanilla)
    }
    pub fn eye_height(&self) -> f64 {
        f64::from(self.dims()[2])
    }
    /// How far above its feet a passenger sits: the top of its box (a marker has none), but
    /// scaled in double (`EntityAttachments.scale`) where the box is in float.
    pub fn seat_height(&self) -> f64 {
        let dims = self.dims();
        if self.marker || dims != self.vanilla_dims() {
            return f64::from(dims[1]);
        }
        let height = if self.small { 0.9875_f32 } else { 1.975_f32 };
        f64::from(height) * f64::from(self.scale)
    }
    /// EntityType.ARMOR_STAND dimensions (0.5 x 1.975F, half for small), times its scale
    /// (`LivingEntity.getDimensions`: `getDefaultDimensions(pose).scale(getScale())`); a
    /// marker's are empty (`ArmorStand.MARKER_DIMENSIONS`), its box a point.
    pub fn bounds(&self) -> Aabb {
        self.bounds_at(self.position)
    }
    /// [`ArmorStand::bounds`] with the stand at `p` (`makeBoundingBox(p)`).
    pub fn bounds_at(&self, p: Vec3) -> Aabb {
        if let Some([width, height, _]) = self
            .size_answer
            .and_then(|answer| answer.holds(mod_api::Pose::Standing, self.vanilla_dims()))
        {
            let w = f64::from(width) / 2.0;
            return Aabb::new(
                Vec3::new(p.x - w, p.y, p.z - w),
                Vec3::new(p.x + w, p.y + f64::from(height), p.z + w),
            );
        }
        if self.marker {
            return Aabb::new(p, p);
        }
        let s = if self.small { 0.5 } else { 1.0 } * f64::from(self.scale);
        // EntityDimensions.makeBoundingBox adds the float height, widened
        // (halving it for the small stand is exact).
        let (w, h) = (0.25 * s, f64::from(1.975_f32) * s);
        Aabb::new(
            Vec3::new(p.x - w, p.y, p.z - w),
            Vec3::new(p.x + w, p.y + h, p.z + w),
        )
    }
    /// `getBbWidth` and `getBbHeight`: none for a marker, half for a small stand, times its
    /// `minecraft:scale` as `bounds` (a server's scaled stand draws, culls and tags at that size).
    pub fn box_size(&self) -> (f32, f32) {
        let [w, h, _] = self.dims();
        (w, h)
    }
    /// Leather boots on its feet: it walks on powder snow (`PowderSnowBlock.canEntityWalkOnPowderSnow`).
    fn feet_are_leather_boots(&self) -> bool {
        self.equipment[2]
            .as_ref()
            .is_some_and(|s| s.count > 0 && &*s.item == "minecraft:leather_boots")
    }
    /// What powder snow asks of the stand (`PowderSnowBlock.getCollisionShape`): its fall,
    /// which over 2.5 blocks lands it on the falling shape, leather boots, which walk on it,
    /// and the `powder_snow_walkable_mobs` tag membership a datapack can grant it.
    /// Without boots the stand keeps the position context's class for content shapes declared
    /// per entity class, as it collided before powder snow read its fall.
    pub fn powder_snow_subject<'a>(
        &self,
        context: &'a horizon_world::native_load_context::LoopContext,
    ) -> crate::collisions::PowderSnowSubject<'a> {
        let leather_boots = self.feet_are_leather_boots();
        crate::collisions::PowderSnowSubject {
            fall_distance: self.enchantment_fall_distance,
            leather_boots,
            walkable_type: self.powder_snow_walkable,
            position_class: !leather_boots,
            ..Default::default()
        }
        .with_walkable(context, self.id, crate::motion::powder_snow_walkable)
    }
    /// `LivingEntity.travel`'s dispatch for one tick, without moving: the
    /// clamped velocity shaped by the medium — fluid first (water and lava
    /// travel in fluid, never gliding), then fall-flying (a climbable
    /// travels as in air instead), then air. Pure: the caller gathers the
    /// entity colliders for [`ArmorStand::planned_move_velocity`] with the
    /// same shaping [`ArmorStand::tick_move_looking`] then moves by, so
    /// the glide is shaped once, never twice.
    fn shape_move(
        &self,
        world: &World,
        climbing: &horizon_world::climbing::ClimbingRegistry,
        medium: StandMedium,
    ) -> StandMove {
        let v = self.velocity;
        let clamped = Vec3::new(
            if v.x.abs() < 0.003 { 0.0 } else { v.x },
            if v.y.abs() < 0.003 { 0.0 } else { v.y },
            if v.z.abs() < 0.003 { 0.0 } else { v.z },
        );
        let mut wanted = clamped;
        let fall_flying = self.fall_flying;
        // LivingEntity.travelFallFlying: on a climbable the glide travels
        // as in air and stops (the flag clears after the move); off one,
        // the glide's own movement is this tick's move. In a fluid
        // `travelInFluid` has already taken the tick, climbable or not.
        let climbable = medium == StandMedium::Air
            && horizon_world::climbing::on_climbable(
                &mut StandClimbing {
                    world,
                    position: BlockPos::containing(self.position),
                    fall_flying,
                },
                climbing,
            )
            .unwrap_or(false);
        let gliding = fall_flying && medium == StandMedium::Air && !climbable;
        if gliding {
            wanted = crate::motion::fall_flying_movement(
                Default::default(),
                wanted,
                self.pitch,
                self.yaw,
                self.effective_gravity(clamped.y <= 0.0),
            );
        } else if climbable {
            // LivingEntity.handleOnClimbable; suppressing slide is Player-only.
            let limit = f64::from(0.15f32);
            wanted.x = wanted.x.clamp(-limit, limit);
            wanted.z = wanted.z.clamp(-limit, limit);
            if !wanted.y.is_nan() {
                wanted.y = wanted.y.max(-limit);
            }
        }
        StandMove {
            clamped,
            wanted,
            gliding,
            climbable,
        }
    }
    /// The delta this tick's travel moves by, before the move gate's mods
    /// and after a stuck block's scale — what `Entity.collide` expands the
    /// stand's box by to gather its colliders. A marker or NoGravity stand
    /// does not travel, so its planned move is nothing.
    pub fn planned_move_velocity(
        &self,
        world: &World,
        climbing: &horizon_world::climbing::ClimbingRegistry,
        medium: StandMedium,
    ) -> Vec3 {
        if self.marker || self.is_no_gravity() {
            return Vec3::ZERO;
        }
        let move_ = self.shape_move(world, climbing, medium);
        if self.stuck.length_squared() > 1.0e-7 {
            move_.wanted.multiply(self.stuck)
        } else {
            move_.wanted
        }
    }
    /// LivingEntity.travel (armor stands have no other movement): clamp tiny
    /// velocity components (`LivingEntity.aiStep`), move by the velocity (a
    /// landing stops the fall, `Block.updateEntityMovementAfterFallOn`, and a
    /// wall collision zeros that horizontal axis), let the blocks it is inside
    /// push it (`push`: a bubble column), then in water the 0.8 slowdown and
    /// `getFluidFallingAdjustedMovement`, in air gravity 0.08, ground/air
    /// horizontal drag (`friction * 0.91`), and the 0.98 vertical drag, so a
    /// stand at rest on the ground keeps -0.0784 as vanilla's.
    ///
    /// The game runs the fluid push first (`Entity::push_by_fluid`), then
    /// this up to the blocks' push, then the bubble column
    /// (`Entity::push_by_bubble_column`), then [`ArmorStand::tick_settle`].
    /// `entities` are the boxes `EntityGetter.getEntityCollisions` gives the
    /// stand (a living shulker, a boat, a happy ghast held still), which stop
    /// its move as blocks do. None: a marker or a stand with `NoGravity` does
    /// not travel.
    pub fn tick_move(
        &mut self,
        scene: &mut crate::collisions::SceneCollisions,
        facts: &BlockFacts,
        climbing: &horizon_world::climbing::ClimbingRegistry,
        medium: StandMedium,
        border: Option<&BorderGeometry>,
        entities: &[Aabb],
        context: &horizon_world::native_load_context::LoopContext,
    ) -> Option<StandStep> {
        self.tick_move_looking(
            scene,
            facts,
            None,
            climbing,
            medium,
            border,
            entities,
            context,
            &mut |_| {},
        )
    }
    /// [`ArmorStand::tick_move`], with `after_move` run where `Entity.move` calls
    /// `checkFallDamage`: after the move, before a collided axis loses its speed (and before
    /// the travel's drag and gravity), so a current it adds is treated as the mob's is.
    /// Without `blocks` (a stand moved on its own) no block bounces or slows it.
    pub fn tick_move_looking(
        &mut self,
        scene: &mut crate::collisions::SceneCollisions,
        facts: &BlockFacts,
        blocks: Option<&horizon_world::movement_properties::BoundMovementProperties>,
        climbing: &horizon_world::climbing::ClimbingRegistry,
        medium: StandMedium,
        border: Option<&BorderGeometry>,
        entities: &[Aabb],
        context: &horizon_world::native_load_context::LoopContext,
        after_move: &mut dyn FnMut(&mut Self),
    ) -> Option<StandStep> {
        self.previous = self.position;
        if self.marker {
            return None;
        }
        // The one shaping `LivingEntity.travel` dispatches on (fluid, then
        // fall-flying, then air): the same movement `planned_move_velocity`
        // gathered this tick's colliders for.
        let move_ = self.shape_move(scene.world, climbing, medium);
        let StandMove {
            clamped,
            wanted,
            gliding,
            climbable,
        } = move_;
        self.velocity = clamped;
        // ArmorStand.travel: no physics with NoGravity, the velocity stays.
        if self.is_no_gravity() {
            return None;
        }
        // `travelInFluid` reads `isFalling` before the move and any push;
        // `travelInAir` reads ground friction before the move.
        let falling = clamped.y <= 0.0;
        let friction = if medium == StandMedium::Air && self.on_ground {
            let below =
                BlockPos::containing(self.position.subtract(Vec3::new(0.0, 0.500_001, 0.0)));
            let kind = "minecraft:armor_stand";
            block_friction(context, self.id, kind, scene.world, facts, below)
        } else {
            1.0
        };
        let fall_flying = self.fall_flying;
        let on_climbable = |position| {
            horizon_world::climbing::on_climbable(
                &mut StandClimbing {
                    world: scene.world,
                    position: BlockPos::containing(position),
                    fall_flying,
                },
                climbing,
            )
            .unwrap_or(false)
        };
        // LivingEntity.aiStep resets it before the travel, and the climb in it.
        if climbable
            || self.has_effect("minecraft:slow_falling")
            || self.has_effect("minecraft:levitation")
        {
            self.enchantment_fall_distance = 0.0;
        }
        // After the climb: powder snow reads the fall `handleOnClimbable` may have forgotten.
        let scene = &mut SceneCollisions {
            world: scene.world,
            binding: scene.binding,
            subject: Some(self.powder_snow_subject(context)),
        };
        let mut velocity = wanted;
        let mut horizontal_collision = false;
        // The stand's Entity.move goes through the move gate (arismoko/horizon#2414); PR 1a
        // records the movement unchanged.
        let mut gate = crate::move_gate::armed(
            context,
            self.id,
            "minecraft:armor_stand",
            horizon_world::entity_move::MoverType::SelfMovement,
            wanted,
        );
        // Entity.move: a block the stand is stuck in (cobweb, powder snow) scales this move
        // once and stops it.
        let stuck = self.stuck.length_squared() > 1.0e-7;
        let wanted = self.unstick(
            gate.delta(),
            horizon_world::entity_move::MoverType::SelfMovement,
        );
        if stuck {
            velocity = Vec3::ZERO;
        }
        // Entity.collide: the world border's walls and the entities that
        // `canBeCollidedWith` the stand stop it too.
        let moved = crate::move_gate::scene_resolve_in_border_with(
            &mut gate,
            SceneCollisions {
                world: scene.world,
                binding: scene.binding,
                subject: scene.subject,
            },
            self.bounds(),
            wanted,
            0.0,
            self.on_ground,
            border.map(|b| (b, [self.position.x, self.position.z])),
            entities,
        );
        if let Ok(moved) = moved {
            self.position = Vec3::new(
                self.position.x + moved.x,
                self.position.y + moved.y,
                self.position.z + moved.z,
            );
            self.on_ground = wanted.y < 0.0 && moved.y > wanted.y;
            // Entity.setOnGroundWithMovement: the block under the feet.
            self.ground_support(scene, moved);
            self.velocity = velocity;
            after_move(self);
            velocity = self.velocity;
            let blocked = horizon_world::entity_move::horizontal_axis_blocked;
            let (hit_x, hit_z) = (blocked(wanted.x, moved.x), blocked(wanted.z, moved.z));
            horizontal_collision = hit_x || hit_z;
            if let Some(blocks) = blocks {
                velocity = self.on_blocks(scene.world, facts, blocks).restitute(
                    self.bounce_rules(),
                    velocity,
                    wanted,
                    moved,
                );
                // Entity.move's last step: soul sand and honey slow the stand.
                let factor = self.block_speed_factor(scene.world, blocks, context);
                velocity = horizon_world::entity_move::scale_by_block_speed(velocity, factor);
            } else {
                if hit_x {
                    velocity.x = 0.0;
                }
                if moved.y != wanted.y {
                    velocity.y = 0.0;
                }
                if hit_z {
                    velocity.z = 0.0;
                }
            }
        }
        if !gliding
            && medium == StandMedium::Air
            && horizontal_collision
            && on_climbable(self.position)
        {
            velocity.y = 0.2;
        }
        self.velocity = velocity;
        if fall_flying && climbable {
            self.fall_flying = false;
        }
        Some(StandStep {
            falling,
            friction,
            gliding,
        })
    }
    /// `Entity.move(MoverType.SHULKER, delta)`: an opening shulker lid
    /// shoves the stand (one with physics) by `delta`. Blocks, the world
    /// border and `entities` (the boxes `getEntityCollisions` gives the stand)
    /// cut the move short, a move cut to almost nothing is not made, and an
    /// axis that hits something loses its speed
    /// (`restituteMovementAfterCollisions` without the bounce of the block or
    /// of the stand's own `bounciness`: the speed becomes `-speed * 0`). The move sets `on_ground` and the block
    /// under the feet itself, as `Entity.move` does after any move: the
    /// stand's own travel this tick runs before the push when it joined
    /// before the shulker and after it when it joined after (the game's
    /// join-order split in `tick_world`), and either way the travel that
    /// follows a push starts from the ground state this move left. Left
    /// out: the block speed factor on the horizontal speed, the fall
    /// distance a push down through the air adds, and a slime or bed bounce.
    pub fn shove(
        &mut self,
        scene: SceneCollisions,
        delta: Vec3,
        border: Option<&BorderGeometry>,
        entities: &[Aabb],
        mover: horizon_world::entity_move::MoverType,
        context: &horizon_world::native_load_context::LoopContext,
    ) {
        let mut scene = SceneCollisions {
            subject: Some(self.powder_snow_subject(context)),
            ..scene
        };
        // The lid's `Entity.move(mover, delta)` goes through the
        // move gate (arismoko/horizon#2414); PR 1a records the movement unchanged.
        let mut gate =
            crate::move_gate::armed(context, self.id, "minecraft:armor_stand", mover, delta);
        let delta = self.unstick(gate.delta(), mover);
        let Ok(moved) = crate::move_gate::scene_resolve_in_border_with(
            &mut gate,
            SceneCollisions {
                world: scene.world,
                binding: scene.binding,
                subject: scene.subject,
            },
            self.bounds(),
            delta,
            0.0,
            self.on_ground,
            border.map(|b| (b, [self.position.x, self.position.z])),
            entities,
        ) else {
            return;
        };
        let length = moved.length_squared();
        if length > 1.0e-7 || delta.length_squared() - length < 1.0e-7 {
            self.position = self.position.add_vector(moved);
        }
        // Mth.equal on x and z; y only when the push had a vertical part.
        if (delta.x - moved.x).abs() >= f64::from(1.0e-5_f32) {
            self.velocity.x = -self.velocity.x * 0.0;
        }
        if (delta.z - moved.z).abs() >= f64::from(1.0e-5_f32) {
            self.velocity.z = -self.velocity.z * 0.0;
        }
        let vertical = moved.y != delta.y;
        if vertical && delta.y != 0.0 {
            self.velocity.y = -self.velocity.y * 0.0;
        }
        self.on_ground = vertical && delta.y < 0.0;
        self.ground_support(&mut scene, moved);
    }
    /// `Entity.checkSupportingBlock` after a move by `movement`: the block
    /// under the feet while `on_ground`, none otherwise.
    fn ground_support(&mut self, scene: &mut SceneCollisions, movement: Vec3) {
        let context = horizon_world::collision_context::CollisionContext::for_entity(
            horizon_world::collision_context::CollisionEntity {
                identity: horizon_world::entity_obstruction::EntityIdentity(u64::from(self.id)),
                kind: horizon_world::collision_context::EntityContextKind::Living,
                y: self.position.y,
                descending: false,
                main_hand: Some(horizon_world::collision_context::CollisionItem::EMPTY),
            },
            false,
        );
        let (position, bounds) = (self.position, self.bounds());
        let _ = self
            .support
            .check_support(self.on_ground, bounds, Some(movement), |area| {
                horizon_world::ground_support::find_supporting_block(
                    scene, context, position, area, 1_000_000,
                )
            });
    }
    /// `WebBlock` and `PowderSnowBlock.entityInside` -> `makeStuckInBlock` for the stand, a
    /// living entity, over `Entity.applyEffectsFromBlocks`' sweep of the tick's move (from
    /// `previous` to `position`, on the shared inside walk): a cobweb the move passes, or
    /// powder snow while the block at its feet is powder snow, sets the next move's
    /// [`ArmorStand::stuck`] and forgets the fall. A marker or `NoGravity` stand is not
    /// affected by blocks.
    pub fn stick_in_blocks(&mut self, world: &World, facts: &BlockFacts) {
        if self.marker || self.no_gravity {
            return;
        }
        let feet = BlockPos::containing(self.position);
        let feet_in_snow =
            &*facts.get(world.block(feet.x, feet.y, feet.z)).name == "minecraft:powder_snow";
        let movement = horizon_world::entity_move::MovementRecord {
            from: self.previous,
            to: self.position,
            original: None,
        };
        let mut walk = StandInside {
            stand: self,
            world,
            facts,
            feet_in_snow,
        };
        let mut visited = crate::fast_hash::FxHashSet::default();
        let mut effects = mod_api::InsideEffects::default();
        let _ = crate::block_contact::sweep_movements(
            &mut walk,
            &[movement],
            &mut visited,
            &mut effects,
        );
    }
    /// `Entity.move`: a stuck stand's move, whoever makes it, is scaled by the multiplier (not
    /// a piston's) and clears it, and the stand's speed with it.
    pub fn unstick(&mut self, delta: Vec3, mover: horizon_world::entity_move::MoverType) -> Vec3 {
        if self.stuck.length_squared() <= 1.0e-7 {
            return delta;
        }
        let scaled = if mover == horizon_world::entity_move::MoverType::Piston {
            delta
        } else {
            delta.multiply(self.stuck)
        };
        self.stuck = Vec3::ZERO;
        self.velocity = Vec3::ZERO;
        scaled
    }
    /// `HoneyBlock.entityInside`: side-slide movement after the stand's travel.
    /// `ArmorStand.hasPhysics` / `Entity.isAffectedByBlocks` exclude markers
    /// and NoGravity stands. Slide effects are separate from this movement.
    pub fn apply_honey_slide(&mut self, world: &World, facts: &BlockFacts) {
        let old_delta_y = |dy: f64| dy / f64::from(0.98_f32) + 0.08;
        if self.marker || self.no_gravity || self.on_ground || old_delta_y(self.velocity.y) >= -0.08
        {
            return;
        }
        // Entity.checkInsideBlocks: test the deflated body against block cells,
        // not their inset collision shape (the stand slides beside that shape).
        let bounds = self.bounds().deflate(Vec3::new(1e-5, 1e-5, 1e-5));
        let (lo, hi) = (bounds.min_position(), bounds.max_position());
        let overlap = 0.4375 + if self.small { 0.125 } else { 0.25 };
        for x in lo.x.floor_i32()..=hi.x.floor_i32() {
            for y in lo.y.floor_i32()..=hi.y.floor_i32() {
                for z in lo.z.floor_i32()..=hi.z.floor_i32() {
                    if &*facts.get(world.block(x, y, z)).name != "minecraft:honey_block"
                        || self.position.y > f64::from(y) + 0.9375 - 1.0e-7
                    {
                        continue;
                    }
                    let dx = (f64::from(x) + 0.5 - self.position.x).abs();
                    let dz = (f64::from(z) + 0.5 - self.position.z).abs();
                    if dx + 1.0e-7 <= overlap && dz + 1.0e-7 <= overlap {
                        continue;
                    }
                    // HoneyBlock.doSlideMovement, including its float-widened
                    // getOldDeltaY/getNewDeltaY conversion around air travel.
                    let old = old_delta_y(self.velocity.y);
                    if old < -0.13 {
                        let factor = -0.05 / old;
                        self.velocity.x *= factor;
                        self.velocity.z *= factor;
                    }
                    self.velocity.y = (-0.05 - 0.08) * f64::from(0.98_f32);
                    self.enchantment_fall_distance = 0.0;
                    // The new oldDeltaY is -0.05, so another honey cell cannot slide again.
                    return;
                }
            }
        }
    }
    /// The rest of the stand's travel: the water slowdown, the lava slowdown
    /// and sink, or the air drag and gravity. The blocks' push (a bubble
    /// column) comes after this, as `LivingEntity.aiStep` applies the block
    /// effects after `travel`.
    pub fn tick_settle(&mut self, medium: StandMedium, step: StandStep) {
        let StandStep {
            falling,
            friction,
            gliding,
        } = step;
        let velocity = self.velocity;
        // `travelInFluid` reads it before the move, `travelInAir` after it.
        let gravity = self.effective_gravity(if medium == StandMedium::Air {
            velocity.y <= 0.0
        } else {
            falling
        });
        self.velocity = if let StandMedium::Lava { shallow } = medium {
            // travelInLava: halve it (a shallow lava also slows the fall by
            // 0.8 with `getFluidFallingAdjustedMovement`), then sink by
            // gravity / 4.
            let (x, y, z) = if shallow {
                let y = velocity.y * f64::from(0.8f32);
                let sink = gravity / 16.0;
                let adjusted = if falling && (y - 0.005).abs() >= 0.003 && (y - sink).abs() < 0.003
                {
                    -0.003
                } else {
                    y - sink
                };
                (velocity.x * 0.5, adjusted, velocity.z * 0.5)
            } else {
                (velocity.x * 0.5, velocity.y * 0.5, velocity.z * 0.5)
            };
            Vec3::new(x, y - gravity / 4.0, z)
        } else if medium == StandMedium::Water {
            // travelInWater: slowDown 0.8, then `getFluidFallingAdjustedMovement`
            // with gravity / 16 (the stand is falling while its fall is not
            // already nearly stopped).
            let slow = f64::from(0.8f32);
            let y = velocity.y * slow;
            let sink = gravity / 16.0;
            let adjusted = if falling && (y - 0.005).abs() >= 0.003 && (y - sink).abs() < 0.003 {
                -0.003
            } else {
                y - sink
            };
            Vec3::new(velocity.x * slow, adjusted, velocity.z * slow)
        } else if gliding {
            velocity
        } else {
            let drag = f64::from(friction * self.air_drag(0.91));
            Vec3::new(
                velocity.x * drag,
                (velocity.y - gravity) * f64::from(self.air_drag(0.98)),
                velocity.z * drag,
            )
        };
    }
}

/// The stand's view of the shared inside walk (`Entity.checkInsideBlocks`): only the blocks
/// that make it stuck act on it here.
struct StandInside<'a> {
    stand: &'a mut ArmorStand,
    world: &'a World,
    facts: &'a BlockFacts,
    feet_in_snow: bool,
}
impl crate::block_contact::InsideWalk for StandInside<'_> {
    type Error = std::convert::Infallible;
    fn bounds_at(&self, at: Vec3) -> Aabb {
        self.stand.bounds_at(at)
    }
    fn is_alive(&self) -> bool {
        true
    }
    fn block(&self, at: BlockPos) -> horizon_world::registry::BlockStateId {
        self.world.block(at.x, at.y, at.z)
    }
    fn is_air(&self, state: horizon_world::registry::BlockStateId) -> bool {
        matches!(
            &*self.facts.get(state).name,
            "minecraft:air" | "minecraft:cave_air" | "minecraft:void_air"
        )
    }
    fn inside_shape(
        &mut self,
        state: horizon_world::registry::BlockStateId,
        at: BlockPos,
    ) -> crate::block_contact::InsideShape {
        // `getEntityInsideCollisionShape` for the stand: what it can meet
        // here is powder snow (its falling shape) and the whole block
        // otherwise; the facts carry no state properties, so the shapes
        // that read one (the cauldron levels, a tripwire's attached flag)
        // fall back to their defaults, which no stand contact reads.
        crate::block_contact::entity_inside_shape(
            &self.facts.get(state).name,
            &horizon_world::block_state_properties::BlockProperties::default(),
            self.stand.enchantment_fall_distance,
            at,
        )
    }
    fn entity_inside(
        &mut self,
        _at: BlockPos,
        state: horizon_world::registry::BlockStateId,
        _step: i32,
        _precise: bool,
        _effects: &mut mod_api::InsideEffects,
    ) -> Result<(), Self::Error> {
        let stuck = match &*self.facts.get(state).name {
            "minecraft:cobweb" => Vec3::new(0.25, f64::from(0.05_f32), 0.25),
            "minecraft:powder_snow" if self.feet_in_snow => {
                Vec3::new(f64::from(0.9_f32), 1.5, f64::from(0.9_f32))
            }
            _ => return Ok(()),
        };
        self.stand.stuck = stuck;
        self.stand.enchantment_fall_distance = 0.0;
        Ok(())
    }
}
