// Armor stand per-tick simulation, fluids, powder snow, minecarts, and effect modifiers.

/// Velocity `AbstractMinecart.push` adds: the cart, and a quarter on the stand.
#[derive(Clone, Copy, Debug, PartialEq)]
struct CartShove {
    cart_x: f64,
    cart_z: f64,
    stand_x: f64,
    stand_z: f64,
}
/// `ArmorStand.pushEntities` for one cart. `None` when the cart is not the
/// plain rideable kind, the boxes miss, `distanceToSqr` is past 0.2, the
/// stand is a passenger of the cart, or the horizontal gap is under
/// `1.0E-4F` (where `AbstractMinecart.push` does nothing).
fn armor_stand_cart_shove(
    stand_pos: Vec3,
    stand_box: Aabb,
    cart_pos: Vec3,
    cart_box: Aabb,
    kind: super::minecarts::CartKind,
    cart_carries_stand: bool,
) -> Option<CartShove> {
    if kind != super::minecarts::CartKind::Rideable
        || cart_carries_stand
        || !stand_box.intersects(cart_box)
    {
        return None;
    }
    let (dx, dy, dz) = (
        stand_pos.x - cart_pos.x,
        stand_pos.y - cart_pos.y,
        stand_pos.z - cart_pos.z,
    );
    if dx * dx + dy * dy + dz * dz > 0.2 {
        return None;
    }
    let (xa, za) = super::minecarts::cart_push_from(stand_pos, cart_pos)?;
    Some(CartShove {
        cart_x: -xa,
        cart_z: -za,
        stand_x: xa / 4.0,
        stand_z: za / 4.0,
    })
}

/// One armor-stand pass's shared state: the obstacle grid a stand's move
/// collides with (built at the first travelling stand), the scratch for its
/// neighbours, whether anything stops movers at all (asked once, by the first
/// stand that wants it, for the rest key), the stands environment damage
/// killed this pass, broken once the pass ends, and the stands whose
/// `deathTime` ran out this pass, discarded once the pass ends.
struct StandTickPass {
    obstacles: Option<horizon_client::entities::ObstacleGrid>,
    nearby: Vec<Aabb>,
    obstacle_free: Option<bool>,
    dead: Vec<(u32, &'static str)>,
    expired: Vec<u32>,
    /// Stands whose travel moved them this pass, or whose scale changed, by id.
    moved: Vec<u32>,
    /// `EntityTypeTags.POWDER_SNOW_WALKABLE_MOBS` membership for armor stands,
    /// asked once per pass.
    powder_snow_walkable: bool,
}

impl Game<'_> {
    #[allow(dead_code)]
    pub(super) fn tick_armor_stands(&mut self) -> Result<()> {
        self.tick_armor_stands_if(|_| true).map(|_| ())
    }
    /// Ticks, in list order, the stands `take` accepts, sharing one obstacle
    /// grid and rest-key answer across the pass (`StandTickPass`), and
    /// returns the ids of the stands the pass moved. `tick_world` splits the
    /// stands by [`Self::late_armor_stand_joins`]: a stand an earlier shulker
    /// can reach ticks after the mobs, so the shulker's lid push lands before
    /// it travels, as in vanilla's join-order tick; the rest tick before the
    /// mobs, ahead of a later shulker's push.
    pub(super) fn tick_armor_stands_if(
        &mut self,
        mut take: impl FnMut(&ArmorStand) -> bool,
    ) -> Result<Vec<u32>> {
        self.native_armor_stand_sizes();
        // `LivingEntity.getDefaultGravity` reads the gravity attribute: a
        // stand whose saved gravity no map holds yet builds its map before
        // any stand falls, so its first tick already reads it.
        self.build_stand_gravity_maps();
        // ServerLevel.tick: only entities in entity-ticking chunks tick.
        let ticking = self.entity_ticking_area();
        let mut round = self.native_tick_round();
        // `EntityTypeTags.POWDER_SNOW_WALKABLE_MOBS`: a datapack can add the
        // stand's type, and tag reloads apply to stands already placed.
        let powder_snow_walkable = self
            .entity_type_tags()
            .get("minecraft:powder_snow_walkable_mobs")
            .is_some_and(|members| members.contains("minecraft:armor_stand"));
        let mut pass = StandTickPass {
            obstacles: None,
            nearby: Vec::new(),
            obstacle_free: None,
            dead: Vec::new(),
            expired: Vec::new(),
            moved: Vec::new(),
            powder_snow_walkable,
        };
        let ids: Vec<u32> = self.armor_stands.iter().map(|a| a.id).collect();
        let mut hint = 0;
        for id in ids {
            let Some(i) = (if self.armor_stands.get(hint).is_some_and(|a| a.id == id) {
                Some(hint)
            } else {
                self.armor_stands.iter().position(|a| a.id == id)
            }) else {
                continue;
            };
            hint = i + 1;
            if !take(&self.armor_stands[i]) {
                continue;
            }
            self.tick_one_armor_stand(i, &mut pass, &ticking, &mut round)?;
        }
        // By id: a damage listener run for an earlier death may have removed a stand.
        for (id, damage_type) in pass.dead {
            if let Some(i) = self.armor_stands.iter().position(|a| a.id == id) {
                self.break_armor_stand_by_anything(i, damage_type, 0);
            }
        }
        // `LivingEntity.tickDeath` at 20: broadcast 60 (the poof) and
        // discard, no drops.
        for id in pass.expired {
            if let Some(i) = self.armor_stands.iter().position(|a| a.id == id) {
                let a = self.armor_stands.remove(i);
                let (width, height) = stand_box(&a);
                let at = [a.position.x, a.position.y, a.position.z];
                self.lan_entity_event(id as i32, 60, at);
                self.death_poof(at, f64::from(width), f64::from(height));
                let block = [a.position.x.floor() as i32, a.position.z.floor() as i32];
                self.world.mark_dirty((block[0] >> 4, block[1] >> 4));
            }
        }
        Ok(pass.moved)
    }
    /// The joins of the stands `tick_world` ticks after the mobs: a stand an
    /// earlier-joined shulker can reach with its shell or sweeping lid
    /// (`shulker::lid_reach` meets its box), so that shulker's push lands
    /// before it travels, as in vanilla's join-order tick. A stand none of
    /// the earlier shulkers reaches — ones joined after it, or a distant one
    /// that happened to join first — ticks before the mobs, ahead of a later
    /// shulker's push.
    ///
    /// The box tested is the stand's swept box for this tick's travel, not
    /// only its start-of-tick box: `travel` moves it by its velocity
    /// (`tick_move_looking`; gravity settles after the move, in
    /// `tick_settle`, so it moves nothing this tick), and the fluid current
    /// added before travel (`push_by_fluid`) is at most 0.014 a tick on an
    /// axis, which the inflate covers. A marker or `NoGravity` stand does
    /// not travel, so its box alone is tested. A stand starting outside the
    /// reach but travelling into it must still tick late: ticked early, it
    /// would move into the lid's way before the shulker ticks and take the
    /// push that tick, where vanilla ticks the earlier shulker first,
    /// seeing the start box, and pushes nothing.
    pub(super) fn late_armor_stand_joins(&self) -> HashSet<horizon_client::join_seq::JoinSeq> {
        let reaches: Vec<(horizon_client::join_seq::JoinSeq, Aabb)> = self
            .mobs
            .iter()
            .filter(|m| m.species() == Species::Shulker)
            .map(|m| (m.join, horizon_client::mobs::shulker::lid_reach(m)))
            .collect();
        if reaches.is_empty() {
            return HashSet::new();
        }
        self.armor_stands
            .iter()
            .filter(|a| {
                let step = if a.marker || a.no_gravity {
                    Vec3::ZERO
                } else {
                    a.velocity
                };
                let swept = a
                    .bounds()
                    .expand_towards(step)
                    .inflate(Vec3::new(0.014, 0.014, 0.014));
                reaches
                    .iter()
                    .any(|&(join, reach)| join < a.join && reach.intersects(swept))
            })
            .map(|a| a.join)
            .collect()
    }
    /// One stand's tick (`tick_armor_stands_if`'s loop body), over the pass's
    /// shared grid and scratch.
    fn tick_one_armor_stand(
        &mut self,
        i: usize,
        pass: &mut StandTickPass,
        ticking: &impl Fn(i32, i32) -> bool,
        round: &mut crate::game::native_ticks::TickRound,
    ) -> Result<()> {
        // Written only if it changes: a `&mut` is a touch (sync_dirty), and
        // assigning before the skip paths below would rebuild every resting
        // stand's network state each tick.
        if self.armor_stands[i].powder_snow_walkable != pass.powder_snow_walkable {
            self.armor_stands[i].powder_snow_walkable = pass.powder_snow_walkable;
        }
        let at = self.armor_stands[i].position;
        if !ticking(at.x.floor() as i32, at.z.floor() as i32) {
            // Written only if it changes: a `&mut` is a touch, and a stand out of range that
            // rests does not need to be told again.
            if self.armor_stands[i].previous != at
                || self.armor_stands[i].previous_yaw != self.armor_stands[i].yaw
            {
                self.armor_stands[i].previous = at;
                self.armor_stands[i].previous_yaw = self.armor_stands[i].yaw;
            }
            return Ok(());
        }
        // `Entity.rideTick`: a passenger ticks from rest, then its vehicle
        // seats it (`position_riders`). Before the mods hear of the tick: a
        // velocity they set in it counts.
        // A stand whose vehicle is gone rides nothing (`ServerLevel.tick`).
        let id = self.armor_stands[i].id;
        let vehicle = self.armor_stands[i].vehicle;
        let riding = vehicle.is_some_and(|v| self.passenger_object_present(v));
        if riding && self.armor_stands[i].velocity != Vec3::ZERO {
            self.armor_stands[i].velocity = Vec3::ZERO;
        }
        let ticks = self.native_tick_pre_one(round, id, "minecraft:armor_stand");
        // The Pre hook had `&mut self` and may have added or moved an
        // obstacle: the pass's grid and rest answer predate it, so drop
        // both and let this stand rebuild them. No listener, no callback,
        // no drop: the pass keeps sharing its grid.
        if round.listening() {
            pass.obstacles = None;
            pass.obstacle_free = None;
        }
        if !ticks {
            return Ok(());
        }
        // The hook had `&mut self`: find the stand again by id.
        let Some(i) = (if self.armor_stands.get(i).is_some_and(|a| a.id == id) {
            Some(i)
        } else {
            self.armor_stands.iter().position(|a| a.id == id)
        }) else {
            return Ok(());
        };
        // A Pre hook may have discarded this stand: removal is only
        // queued, so it is still listed. A discard promises no loot,
        // so skip its tick body and Post and leave it for the sweep.
        if self
            .persist
            .removals
            .contains(&super::commands::Target::Stand(id))
        {
            return Ok(());
        }
        #[cfg(feature = "state-digest")]
        self.trace_dispatch(&self.armor_stands[i], riding);
        // Advance the phase only for a live, uncanceled stand tick. This
        // counter alone does not change the stand's network state.
        self.armor_stands
            .update_quiet(i, |a| a.age = a.age.wrapping_add(1));
        // ArmorStand.tickHeadTurn: yBodyRotO = yRotO; yBodyRot = getYRot().
        let stand = &self.armor_stands[i];
        if stand.first_tick
            || stand.previous_body_yaw != stand.previous_yaw
            || stand.body_yaw != stand.yaw
            || stand.previous_head_yaw != stand.head_yaw
        {
            let stand = &mut self.armor_stands[i];
            stand.previous_body_yaw = stand.previous_yaw;
            stand.body_yaw = stand.yaw;
            stand.previous_head_yaw = stand.head_yaw;
            stand.first_tick = false;
        }
        // Entity.baseTick: the saved invulnerability window counts down
        // (arismoko/horizon#916).
        self.tick_saved_invulnerable_time(self.armor_stands[i].id);
        self.armor_stand_location_effects(i, false);
        // The living counters, in vanilla's order (`LivingEntity.baseTick`
        // over `Entity.baseTick`): air, then hurt time, then death.
        // (PortalCooldown counts down in the portal pass, which owns it.)
        // Each runs before the rest shortcut below, and `stand_rest_key`
        // refuses a stand any of them is still counting. The `&mut` is
        // taken only when a counter will change: an unconditional one
        // touches the stand every tick, and a resting stand whose network
        // state was already sent would be marked dirty again and again.
        let mut effect_sync_id: Option<u32> = None;
        let freezing_effect = self.armor_stands[i].has_effect("minecraft:freezing");
        let freezing_tick = if freezing_effect {
            let a = &self.armor_stands[i];
            let frozen = self
                .persist
                .raw
                .get(&a.id)
                .map_or(0, crate::game::boats::saved_ticks_frozen);
            frozen < horizon_client::motion::PlayerMotion::TICKS_REQUIRED_TO_FREEZE
                && self.stand_can_freeze(a)
        } else {
            false
        };
        {
            let a = &self.armor_stands[i];
            if (a.health > 0.0 && a.air_supply < 300)
                || a.hurt_time > 0
                || a.health <= 0.0
                || a.effects_will_tick()
                || freezing_tick
            {
                // The max health a healing effect clamps to this tick:
                // `LivingEntity.getMaxHealth()` off the stand's live map
                // (a health boost's permanent modifier included), the type's
                // 20 while the map has no max health instance.
                let max_health = if a.effects.is_empty() {
                    20.0
                } else {
                    a.live
                        .read(
                            &self.motion.attributes,
                            "minecraft:armor_stand",
                            "minecraft:max_health",
                            horizon_world::attribute_map::ValueKind::Computed,
                            Vec::new,
                        )
                        .map(|v| v as f32)
                        .unwrap_or(20.0)
                };
                let had_effects = !a.effects.is_empty();
                // A stand's content-mod effects tick before its own effect
                // tick (the mob path's mod arm): each is asked with the
                // count it enters the tick with (`age` when infinite), its
                // heal/hurt changes land on the stand, and a refused one is
                // marked spent for the tick below to drop.
                let mod_ticks: Vec<(usize, i32, i32, &'static str)> = a
                    .effects
                    .iter()
                    .filter(|e| {
                        horizon_client_core::potions::is_mod_effect(e.id)
                            && (e.duration == -1 || e.duration > 0)
                    })
                    .filter_map(|e| {
                        e.registry_index.map(|index| {
                            (
                                index,
                                if e.duration == -1 { a.age } else { e.duration },
                                e.amplifier,
                                e.id,
                            )
                        })
                    })
                    .collect();
                let stand_id = a.id;
                if !mod_ticks.is_empty() {
                    self.tick_stand_mod_effects(stand_id, &mod_ticks, max_health);
                }
                // A mod effect may have killed (and removed) this stand: find it again, and end its
                // tick when it is gone.
                let i = if self.armor_stands.get(i).is_some_and(|s| s.id == stand_id) {
                    i
                } else if let Some(at) = self.armor_stands.iter().position(|s| s.id == stand_id) {
                    at
                } else {
                    return Ok(());
                };
                // FreezingMobEffect applies before the duration counts down, even on
                // its last tick. Remember that increment for the block walk below.
                let a = &mut self.armor_stands[i];
                // Air below the max refills by 4 a tick (`increaseAirSupply`), in
                // water too: a stand is in `#can_breathe_under_water`, so it never
                // takes the drowning branch, and it holds no Breath of the Nautilus
                // effect, so the water branch's refill check passes either way.
                // Vanilla refills only while alive (`isAlive`); hurt and death
                // counting below run regardless.
                if a.health > 0.0 && a.air_supply < 300 {
                    a.air_supply = (a.air_supply + 4).min(300);
                }
                if a.hurt_time > 0 {
                    a.hurt_time -= 1;
                }
                // `LivingEntity.tickEffects` applies the stands' periodic
                // effects (regeneration and instant health heal it; the
                // hurting periodics are refused by its hurtServer) and
                // counts them down (and drops the spent ones).
                if a.effects_will_tick() {
                    a.tick_effects(max_health);
                }
                // `LivingEntity.baseTick` -> `tickDeath`: a stand at zero health
                // (loaded or merged so; damage breaks a stand at once instead)
                // counts its deathTime up and is discarded at 20, dropping nothing.
                // The removal waits for the pass end (`pass.expired`).
                if a.health <= 0.0 {
                    a.death_time += 1;
                    if a.death_time >= 20 {
                        pass.expired.push(a.id);
                        return Ok(());
                    }
                }
                if had_effects {
                    effect_sync_id = Some(a.id);
                }
            }
        }
        // `LivingEntity.onEffectsRemoved` / `onEffectUpdated` for what the
        // tick spent or promoted: the stand's effect attribute modifiers
        // follow its effects (the tick may have dropped or replaced one).
        if let Some(id) = effect_sync_id {
            self.sync_stand_effect_modifiers(id, None);
        }
        // LivingEntity.tick: detectEquipmentUpdates runs after baseTick and before aiStep, so
        // what a Pre hook put on counts for this move.
        self.collect_stand_equipment(i);
        // ArmorStand.travel: a marker or a NoGravity stand does not move.
        // The pass's grid holds the boxes that stop a stand's move (a
        // living shulker, a boat, a happy ghast held still), gathered at
        // the first stand that travels; mobs can ride it (`/ride`):
        // `isPassengerOfSameVehicle` leaves those riders out.
        let travels = !self.armor_stands[i].marker && !self.armor_stands[i].no_gravity;
        if travels && pass.obstacles.is_none() {
            pass.obstacles = Some(self.stand_entity_collisions());
        }
        // A stand whose last tick changed nothing, and whose surroundings are as they were,
        // changes nothing again: see `StandRestKey`.
        let rest_key = if freezing_effect {
            None
        } else {
            let free = *pass
                .obstacle_free
                .get_or_insert_with(|| !self.stand_obstacles_exist());
            self.stand_rest_key(i, free)
        };
        if !riding && rest_key.is_some() && rest_key == self.armor_stands[i].rest {
            {
                let a = &self.armor_stands[i];
                if a.previous != a.position || a.previous_yaw != a.yaw || !a.speed_instance {
                    let a = &mut self.armor_stands[i];
                    a.previous = a.position;
                    a.previous_yaw = a.yaw;
                    a.previous_pitch = a.pitch;
                    a.speed_instance = true;
                }
            }
            let at = self.armor_stands[i].position;
            let Some(i) = self.stand_steps_on_ore(i) else {
                return Ok(());
            };
            if self.refresh_stand_scale(i) {
                pass.moved.push(id);
            }
            self.entity_section_step(id, [at.x, at.y, at.z], [at.x, at.y, at.z]);
            self.native_tick_post_one(round, id, "minecraft:armor_stand");
            // The Post hook had `&mut self` and may have added or moved an
            // obstacle: the next stand must not reuse the stale grid.
            if round.listening() {
                pass.obstacles = None;
                pass.obstacle_free = None;
            }
            return Ok(());
        }
        let dead_before = pass.dead.len();
        let mut loud = false;
        let a = &mut self.armor_stands[i];
        a.previous = a.position;
        a.previous_yaw = a.yaw;
        a.previous_pitch = a.pitch;
        // aiStep's freezing step (removeFrost) makes the speed instance.
        a.speed_instance = true;
        // LivingEntity.aiStep -> EntityEquipment.tick, before movement.
        let a = &mut self.armor_stands[i];
        super::inventory_tick::equipment_inventory_tick(
            &self.world,
            self.res.facts(),
            self.dim.id(),
            &mut a.equipment,
        );
        let (water_height, lava_height) =
            a.push_by_fluid(&self.world, &self.res.motion().fluids, &self.loop_context);
        let in_water = water_height > 0.0;
        let medium = horizon_client::entities::StandMedium::from_heights(water_height, lava_height);
        // `LivingEntity.aiStep` -> `updateFallFlying`, before travel: a
        // fall-flying stand that cannot glide (on the ground, a passenger,
        // levitating, or wearing no working glider) stops this tick.
        // It runs before the collider query below, so the planned delta
        // the query expands by is the one travel will move by.
        if a.fall_flying {
            let items = self.res.items();
            let glides = !a.on_ground
                && a.vehicle.is_none()
                && !a.effects.iter().any(|e| e.id == "minecraft:levitation")
                && (0..horizon_items::equipment::SLOT_NAMES.len()).any(|s| {
                    a.equipment[s].as_ref().is_some_and(|stack| {
                        horizon_client::item_sync::can_glide_using(
                            stack,
                            horizon_items::equipment::SLOT_NAMES[s],
                            items,
                        )
                    })
                });
            if !glides {
                a.fall_flying = false;
            }
        }
        let (world, registry, facts, collision, climbing, movement) = (
            &self.world,
            &self.pack.assets.registry,
            self.res.facts(),
            self.collision,
            world_climbing!(self),
            world_movement!(self),
        );
        let mut scene = horizon_client::collisions::SceneCollisions {
            world,
            binding: collision,
            subject: None,
        };
        // Entity.collide asks for the entities meeting the box stretched
        // by this tick's movement (the fluid push is already in it): the
        // planned delta, fall-flying shaping included, not the velocity
        // travel starts from.
        pass.nearby.clear();
        if let Some(grid) = pass.obstacles.as_mut().filter(|_| travels) {
            let planned = a.planned_move_velocity(world, climbing, medium);
            let area = a.bounds().expand_towards(planned);
            let area = area.inflate(Vec3::new(1.0e-7, 1.0e-7, 1.0e-7));
            grid.near_except(area, Some(a.id), &mut pass.nearby);
        }
        let mut tops: Vec<BlockPos> = Vec::new();
        // Entity.checkFallDamage: a stand not yet in water looks again after its move
        // (`updateInWaterStateAndDoWaterCurrentPushing`, water alone), so the move that
        // takes it into water resets its fall and adds that water's current, as a mob's.
        let fluids = &self.res.motion().fluids;
        let mut entered = false;
        let mut look = |a: &mut horizon_client::entities::ArmorStand| {
            if !in_water && horizon_client::entity_rules::EntityRules::is_pushed_by_fluid(a) {
                let water = horizon_client::entities::update_entity_water(
                    a.bounds(),
                    a.position,
                    a.fluid_eye_y(),
                    &mut a.velocity,
                    world,
                    fluids,
                    &self.loop_context,
                );
                entered = water > 0.0;
            }
        };
        if let Some(step) = a.tick_move_looking(
            &mut scene,
            facts,
            Some(movement),
            climbing,
            medium,
            Some(self.border.geometry()),
            &pass.nearby,
            &self.loop_context,
            &mut look,
        ) {
            // LivingEntity.aiStep: `travel` first, then the blocks' push.
            a.tick_settle(medium, step);
            a.slime_step_on(world, facts, movement);
            a.push_by_bubble_column_over(world, registry, facts, collision, |pos| tops.push(pos));
        }
        let section_step = (a.id, a.previous, a.position);
        loud |= !tops.is_empty();
        for pos in tops {
            self.bubble_column_particles(pos);
        }
        let in_water = in_water || entered;
        let Some(i) = self.stand_steps_on_ore(i) else {
            return Ok(());
        };
        // Entity.applyEffectsFromBlocks (26.4): the blocks the stand is inside
        // run first -- a honey slide, cobweb or powder snow each forget the
        // fall so far -- and only then does updateFallDistanceAndCheckFallDamage
        // add this tick's summed movement (un-narrowed) to the fall distance.
        self.armor_stands[i].apply_honey_slide(&self.world, self.res.facts());
        self.armor_stands[i].stick_in_blocks(&self.world, self.res.facts());
        let a = &mut self.armor_stands[i];
        // `LivingEntity.rideTick` forgets the fall after the tick.
        if in_water || riding {
            a.enchantment_fall_distance = 0.0;
        } else {
            a.enchantment_fall_distance += (a.previous.y - a.position.y).max(0.0);
        }
        let fall = a.enchantment_fall_distance;
        let landed = a.on_ground && fall > 0.0;
        if a.on_ground {
            a.enchantment_fall_distance = 0.0;
        }
        // LivingEntity.checkFallDamage: onChangedBlock before the block's fallOn.
        loud |= landed;
        if landed {
            self.armor_stand_location_effects(i, true);
        }
        self.armor_stand_turtle_eggs(i, landed)?;
        if landed {
            self.armor_stand_fall_sounds(i, fall);
            let stand = &self.armor_stands[i];
            let (position, bounds) = (stand.position, stand.bounds());
            self.post_landing_event(position, Some(self.landing_pos(position, bounds)), true);
        }
        let a = &self.armor_stands[i];
        if !a.marker && !a.no_gravity {
            // `Entity.getKnownMovement`: the move this tick made. The
            // stand's velocity is zeroed by the stuck move powder snow
            // sets, so it would gate the snowflake away while the stand
            // still travels sideways.
            let known = a.position.subtract(a.previous);
            self.entity_powder_snow_particles(a.previous, a.position, a.bounds(), known, true);
        }
        // LivingEntity.aiStep calls pushEntities after travel. The stand's
        // own doPush is empty; only this shove runs.
        self.push_rideable_minecarts(i);
        let id = self.armor_stands[i].id;
        let saved = ["minecraft:on_fire", "minecraft:in_fire"]
            .map(|damage| self.saved_refuses_damage(id, damage, false));
        let a = &self.armor_stands[i];
        // Burning as the tick's block effects begin (after `baseTick`'s countdown).
        let was_on_fire = a.fire_ticks > 1;
        let near_campfire =
            a.lit_campfires(&self.world, self.res.facts(), &self.pack.assets.registry) > 0;
        // `LivingEntity.isInvulnerableTo`: Frost Walker boots refuse a campfire.
        let refuses_campfire = near_campfire
            && (self.saved_refuses_damage(id, "minecraft:campfire", false)
                || self.stand_immune_to_damage(i, "minecraft:campfire", None));
        let tags = world_items!(self);
        let registry = &self.pack.assets.registry;
        let block_registries = &self.pack.block_registries;
        let hooks = &self.damage_hooks;
        if let Some(damage_type) = self.armor_stands[i].environment_tick_with_hook(
            &mut self.world,
            self.res.facts(),
            registry,
            |world, damage| {
                let vanilla = match damage {
                    "minecraft:on_fire" => saved[0],
                    "minecraft:campfire" => refuses_campfire,
                    _ => saved[1],
                };
                let source = horizon_client::health::HurtSource {
                    damage_type: damage,
                    causing: 0,
                    direct: 0,
                    position: None,
                };
                horizon_client::health::DamageLevel::of(
                    world,
                    registry,
                    Some(tags),
                    Some(block_registries),
                    hooks,
                )
                .invulnerability_check(
                    horizon_client::health::Hurting::ArmorStand(id as i32, source),
                    vanilla,
                )
            },
        ) {
            pass.dead.push((id, damage_type));
        }
        // Thawing and powder snow act on the stand whatever its key: a stand they touched
        // is not at rest.
        loud |= self.armor_stand_powder_snow_tick(i, freezing_tick, was_on_fire);
        // `LivingEntity.tick`, after `aiStep`: the glide count follows the flag.
        {
            let a = &mut self.armor_stands[i];
            a.fall_fly_ticks = if a.fall_flying {
                a.fall_fly_ticks + 1
            } else {
                0
            };
        }
        // This tick started from `rest_key` and, loud or not, may have left the stand at the
        // same key: then every phase above is a fixed point there.
        let after = if !freezing_effect && !loud && pass.dead.len() == dead_before {
            let free = pass.obstacle_free.unwrap_or(false);
            self.stand_rest_key(i, free)
        } else {
            None
        };
        self.armor_stands[i].rest = if rest_key.is_some() && rest_key == after {
            after
        } else {
            None
        };
        let resized = self.refresh_stand_scale(i);
        if resized || self.armor_stands[i].previous != self.armor_stands[i].position {
            pass.moved.push(self.armor_stands[i].id);
        }
        let (id, from, to) = section_step;
        self.entity_section_step(id, [from.x, from.y, from.z], [to.x, to.y, to.z]);
        if pass.dead.len() == dead_before
            && (self.armor_stands.get(i).is_some_and(|a| a.id == id)
                || self.armor_stands.iter().any(|a| a.id == id))
        {
            self.native_tick_post_one(round, id, "minecraft:armor_stand");
            // The Post hook had `&mut self` and may have added or moved an
            // obstacle: the next stand must not reuse the stale grid.
            if round.listening() {
                pass.obstacles = None;
                pass.obstacle_free = None;
            }
        }
        Ok(())
    }
    /// `LivingEntity.onAttributeUpdated(SCALE)`, at the end of the stand's tick: a changed
    /// `minecraft:scale` rebuilds its box. `ArmorStand.refreshDimensions` keeps its position.
    /// Returns whether the box changed.
    fn refresh_stand_scale(&mut self, i: usize) -> bool {
        const SCALE: &str = "minecraft:scale";
        const STAND: &str = "minecraft:armor_stand";
        if self.remote.is_some() || self.options.execution_role.is_client() {
            return false;
        }
        let (catalog, a) = (&self.motion.attributes, &self.armor_stands[i]);
        let scale = if a.live.built().is_some() || a.live.unbuilt_names(SCALE) {
            let kind = horizon_world::attribute_map::ValueKind::Computed;
            a.live.read(catalog, STAND, SCALE, kind, Vec::new)
        } else {
            catalog
                .id(SCALE)
                .and_then(|id| catalog.default_base(STAND, id))
        }
        .unwrap_or(1.0) as f32;
        // Looked at without a `&mut`, which the list counts as a touch.
        if a.scale == scale {
            return false;
        }
        let a = &mut self.armor_stands[i];
        a.scale = scale;
        // The key of a resting stand does not hold its box.
        a.rest = None;
        // `refreshDimensions` asks a mod for the size again.
        self.native_armor_stand_sizes();
        true
    }
    /// The step of `Entity.applyEffectsFromBlocks` on redstone ore for stand `i`. Returns where the
    /// stand is listed afterwards: a mod's hook on the ore's change may have removed it.
    fn stand_steps_on_ore(&mut self, i: usize) -> Option<usize> {
        use crate::game::entity::Entity;
        let a = &self.armor_stands[i];
        // `Entity.isAffectedByBlocks`: a stand without physics steps on nothing.
        if !a.on_ground || Entity::no_physics(a, a.no_physics) {
            return Some(i);
        }
        let (id, position, support) = (a.id, a.position, a.support.supporting_block);
        self.body_steps_on_ore(position, support);
        if self.armor_stands.get(i).is_some_and(|a| a.id == id) {
            return Some(i);
        }
        self.armor_stands.iter().position(|a| a.id == id)
    }
    /// A lid's `Entity.move` for armor stand `i`, one with physics (vanilla's
    /// `!noPhysics`: not a marker, not `NoGravity`), from the game's one lid
    /// push: the stand's own `shove` by `delta`. Against a shulker the stand
    /// ticks in join order (`late_armor_stand_joins` in `tick_world`): one an
    /// earlier shulker can reach has not travelled yet when the push lands,
    /// and one joined before its shulker (or out of its reach) has, as
    /// vanilla's `Entity.move` runs either way. A shulker box's lid moves it
    /// after every entity's tick.
    /// `grid` holds the stands' obstacles, built once per lid at its first stand.
    pub(super) fn lid_shoves_armor_stand(
        &mut self,
        i: usize,
        shulker: Option<u32>,
        delta: Vec3,
        grid: &mut Option<horizon_client::entities::ObstacleGrid>,
    ) {
        let grid = grid.get_or_insert_with(|| self.stand_entity_collisions());
        let mut nearby = Vec::new();
        let a = &mut self.armor_stands[i];
        // Entity.collide: the entities meeting the box stretched by the push.
        let reach = a.bounds().expand_towards(delta);
        let reach = reach.inflate(Vec3::new(1.0e-7, 1.0e-7, 1.0e-7));
        grid.near_except(reach, Some(a.id), &mut nearby);
        let scene = horizon_client::collisions::SceneCollisions {
            world: &self.world,
            binding: self.collision,
            subject: None,
        };
        a.shove(
            scene,
            delta,
            Some(self.border.geometry()),
            &nearby,
            if shulker.is_some() {
                horizon_world::entity_move::MoverType::Shulker
            } else {
                horizon_world::entity_move::MoverType::ShulkerBox
            },
            &self.loop_context,
        );
    }
    /// `Ravager.roar` with `mob_griefing` on: every armor stand in `area` (the
    /// ravager's box grown by 4) takes `strongKnockback` from the ravager at
    /// `from`. Its `mobAttack` leaves the stand whole (`ArmorStand.hurtServer`:
    /// not a damage type that breaks one).
    pub(super) fn roar_pushes_armor_stands(&mut self, area: Aabb, from: [f64; 3]) {
        for a in self.armor_stands.iter_mut() {
            let (width, height) = stand_box(a);
            let half = f64::from(width) / 2.0;
            let p = a.position;
            let bounds = Aabb::new(
                Vec3::new(p.x - half, p.y, p.z - half),
                Vec3::new(p.x + half, p.y + f64::from(height), p.z + half),
            );
            if a.health <= 0.0 || !bounds.intersects(area) {
                continue;
            }
            let (xd, zd) = (p.x - from[0], p.z - from[2]);
            let dd = (xd * xd + zd * zd).max(0.001);
            // Entity.push.
            a.velocity = a
                .velocity
                .add_vector(Vec3::new(xd / dd * 4.0, 0.2, zd / dd * 4.0));
        }
    }
    pub(in crate::game) fn stand_can_freeze(&self, a: &ArmorStand) -> bool {
        // LivingEntity.canFreeze checks both the type's current data pack
        // tags and freeze-immune wearables in any armor slot, including body.
        let immune = self
            .res
            .items()
            .item_tags
            .get("minecraft:freeze_immune_wearables");
        a.fire_ticks <= 0
            && !self.entity_type_is("minecraft:immune_to_freezing", "minecraft:armor_stand")
            && ![
                horizon_items::equipment::HEAD,
                horizon_items::equipment::CHEST,
                horizon_items::equipment::LEGS,
                horizon_items::equipment::FEET,
                horizon_items::equipment::BODY,
            ]
            .into_iter()
            .filter_map(|slot| a.equipment.get(slot))
            .any(|stack| immune.is_some_and(|tag| tag.contains(&*stack.item)))
    }

    /// Powder snow's `PowderSnowBlock.entityInside` for armor stand `i`, then
    /// `LivingEntity.aiStep`'s freezing step. Both run after the stand's
    /// `baseTick` fire and its block ignition (`environment_tick`), as
    /// `applyEffectsFromBlocks` applies FREEZE, the IGNITEs, then EXTINGUISH:
    /// - every snow block the moving box meets counts: the feet check
    ///   (`getInBlockState`) gates only the slowdown and the snowflakes (a
    ///   stand reaching into snow with its head freezes and is put out,
    ///   measured against the server);
    /// - a burning stand melts that snow (`runBefore(EXTINGUISH)`:
    ///   `destroyBlock` under `mobGriefing`, a stand being no player) or takes
    ///   a level out of a cauldron, and EXTINGUISH's `clearFire` puts it out;
    /// - FREEZE adds a tick (up to `getTicksRequiredToFreeze`) while the stand
    ///   can freeze; Freezing also holds off thawing by two. A fire block (`CLEAR_FREEZE`)
    ///   or lava (`igniteForTicks`) clears the freeze first, so it ends at 0.
    ///
    /// A marker or `NoGravity` stand has `noPhysics`, so no block reaches it
    /// (`Entity.isAffectedByBlocks`), but it still thaws. A stand's
    /// `TicksFrozen` is its loaded tag's, as its `Air` is. Freeze damage needs
    /// nothing here: `ArmorStand.hurtServer` ignores it. True when the stand was in snow or
    /// frozen, a tick that is not a fixed point (see `stand_rest_key`).
    ///
    /// Before that, what puts a fire out (`EXTINGUISH`, then `isInRain`) puts out a burning
    /// stand, which hisses if it came into the block effects burning (`was_on_fire`).
    fn armor_stand_powder_snow_tick(
        &mut self,
        i: usize,
        freezing_tick: bool,
        was_on_fire: bool,
    ) -> bool {
        let a = &self.armor_stands[i];
        let (at, bounds) = (a.position, a.bounds());
        let wet = a.fire_ticks > 0
            && !Entity::no_physics(a, a.no_physics)
            && self.in_rain(at, bounds.max_position().y);
        let facts = self.res.facts();
        let a = &self.armor_stands[i];
        let snow = if Entity::no_physics(a, a.no_physics) {
            Vec::new()
        } else {
            horizon_client::powder_snow::contacts(a.previous, a.position, a.bounds(), false, |p| {
                &*facts.get(self.world.block(p.x, p.y, p.z)).name == "minecraft:powder_snow"
            })
        };
        let out = if a.fire_ticks > 0 && !Entity::no_physics(a, a.no_physics) {
            let registry = &self.pack.assets.registry;
            let (world, fluids) = (&self.world, &self.res.motion().fluids);
            let fall = a.enchantment_fall_distance;
            horizon_client::block_contact::put_out_along(
                |at| a.bounds_at(at),
                a.previous,
                a.position,
                // A campfire hurts, and so lights, before any of the move's effects run.
                was_on_fire || a.campfire_lit,
                |p, start, delta| {
                    horizon_client::block_contact::flame_at(
                        world,
                        facts,
                        fluids,
                        Some(registry),
                        fall,
                        p,
                        start,
                        delta,
                    )
                },
            )
        } else {
            Default::default()
        };
        if let Some(fire) = wet.then_some(0).or(out.fire) {
            let id = a.id;
            self.armor_stands[i].fire_ticks = fire;
            for pos in out.blocks {
                self.put_out_by_block(pos);
            }
            if fire == 0 && was_on_fire && !self.entity_silent(id) {
                self.extinguish_sound([at.x, at.y, at.z]);
            }
        }
        let a = &self.armor_stands[i];
        let id = a.id;
        let saved_frozen = self
            .persist
            .raw
            .get(&id)
            .map_or(0, crate::game::boats::saved_ticks_frozen);
        let frozen = if freezing_tick {
            saved_frozen
                .wrapping_add(1)
                .min(horizon_client::motion::PlayerMotion::TICKS_REQUIRED_TO_FREEZE)
        } else {
            saved_frozen
        };
        let in_snow = !snow.is_empty();
        if !in_snow && frozen == 0 && !freezing_tick {
            return false;
        }
        let cleared = a.freeze_cleared_by_blocks(&self.world, self.res.facts());
        let can_freeze = self.stand_can_freeze(a);
        // Java's int arithmetic wraps at the ends.
        let next = if cleared {
            0
        } else if in_snow && can_freeze {
            frozen
                .wrapping_add(1)
                .min(horizon_client::motion::PlayerMotion::TICKS_REQUIRED_TO_FREEZE)
        } else if can_freeze && a.has_effect("minecraft:freezing") {
            frozen
        } else {
            frozen.wrapping_sub(2).max(0)
        };
        if next == saved_frozen {
            return false;
        }
        let horizon_core::nbt::Tag::Compound(map) = self
            .persist
            .raw
            .entry(id)
            .or_insert_with(|| horizon_core::nbt::Tag::Compound(Default::default()))
        else {
            return true;
        };
        crate::game::boats::put_ticks_frozen(map, next);
        true
    }
    /// `ArmorStand.pushEntities`: a plain minecart (`RIDABLE_MINECARTS`,
    /// `AbstractMinecart.isRideable`) whose box meets the stand's is shoved
    /// when `distanceToSqr` is at most 0.2. `AbstractMinecart.push` of a
    /// non-cart adds the push to the cart and a quarter of it to the stand
    /// (`Entity.push(double)` does not consult `isPushable`). A stand with no
    /// physics (`Marker` or `NoGravity`, `ArmorStand.hasPhysics` / `noPhysics`)
    /// or one riding that cart does not shove it.
    fn push_rideable_minecarts(&mut self, i: usize) {
        let stand = &self.armor_stands[i];
        if stand.marker || stand.no_gravity {
            return;
        }
        let stand_pos = stand.position;
        let stand_box = stand.bounds();
        let vehicle = stand.vehicle;
        let mut applied = Vec::new();
        for (j, cart, cart_box) in self.carts_meeting(stand_box) {
            let Some(shove) = armor_stand_cart_shove(
                stand_pos,
                stand_box,
                cart.position,
                cart_box,
                cart.kind,
                vehicle == Some(cart.id),
            ) else {
                continue;
            };
            applied.push((j, shove));
        }
        let mut stand_x = 0.0;
        let mut stand_z = 0.0;
        for (j, shove) in applied {
            self.carts.update(j, |cart| {
                cart.velocity.x += shove.cart_x;
                cart.velocity.z += shove.cart_z;
            });
            stand_x += shove.stand_x;
            stand_z += shove.stand_z;
        }
        if stand_x != 0.0 || stand_z != 0.0 {
            let stand = &mut self.armor_stands[i];
            stand.velocity.x += stand_x;
            stand.velocity.z += stand_z;
        }
    }
    /// `LivingEntity.causeFallDamage` for a stand: a fall that would hurt a living entity
    /// is heard, with the block it lands on, though `ArmorStand.hurtServer` takes none of it.
    fn armor_stand_fall_sounds(&mut self, i: usize, fall: f64) {
        let stand = &self.armor_stands[i];
        let attribute = |name: &str, default: f64| {
            let kind = horizon_world::attribute_map::ValueKind::Computed;
            let catalog = &self.motion.attributes;
            stand
                .live
                .read(catalog, "minecraft:armor_stand", name, kind, Vec::new)
                .unwrap_or(default)
        };
        let safe = attribute("minecraft:safe_fall_distance", 3.0);
        let multiplier = attribute("minecraft:fall_damage_multiplier", 1.0);
        let (id, at, bounds) = (stand.id, stand.position, stand.bounds());
        let support = stand.support.supporting_block;
        // Only the arguments `fallOn` passes on are wanted: the eggs were seen to above, and a
        // stand is too small to trample farmland.
        let Some((fall, modifier, _)) = self.non_living_fall_on(id, at, bounds, support, fall)
        else {
            return;
        };
        let damage = (fall + 1.0e-6 - safe) * f64::from(modifier) * multiplier;
        if damage < 1.0 || self.entity_silent(id) {
            return;
        }
        let source = mod_api::SoundSource::Neutral.index();
        let ears = Some([at.x, at.y, at.z]);
        self.audio
            .play_on(source, "minecraft:entity.armor_stand.fall", ears, 1.0, 1.0);
        // `LivingEntity.playBlockFallSound`.
        let [x, y, z] = [at.x, at.y - f64::from(0.2_f32), at.z].map(|v| v.floor() as i32);
        let state = self.world.block(x, y, z);
        if !self.res.facts().is_air(state) {
            let sound = self.block_sound_type(
                [x, y, z],
                state,
                Some((id, "minecraft:armor_stand")),
                mod_api::BlockSoundCause::Fall,
            );
            self.audio.play_on(
                source,
                &sound.fall,
                ears,
                sound.volume * 0.5,
                sound.pitch * 0.75,
            );
        }
    }
    /// An armor stand is a `LivingEntity`, so the egg under it
    /// (`getOnPosLegacy`) cracks like under a mob: `TurtleEggBlock.fallOn` one
    /// landing in 3 (`Entity.move`'s `checkFallDamage`), then `stepOn` one tick
    /// in 100 while it is on the ground (`LivingEntity.aiStep`'s
    /// `applyEffectsFromBlocks`, after `travel`, so a marker that has landed
    /// still steps). `canDestroyEgg` wants mob griefing before the level's roll.
    fn armor_stand_turtle_eggs(&mut self, i: usize, landed: bool) -> Result<()> {
        let stand = &self.armor_stands[i];
        if !stand.on_ground || self.remote.is_some() || self.options.execution_role.is_client() {
            return Ok(());
        }
        let p = stand.on_pos_legacy(|p| {
            let name = &self.res.facts().get(self.world.block(p.x, p.y, p.z)).name;
            let tags = &self.res.items().block_tags;
            [
                "minecraft:fences",
                "minecraft:walls",
                "minecraft:fence_gates",
            ]
            .iter()
            .any(|t| tags.get(*t).is_some_and(|s| s.contains(&**name)))
        });
        // `BrittleIceBlock.stepOn`: an armor stand is a living entity.
        let brittle = self
            .pack
            .assets
            .registry
            .state(self.world.block(p.x, p.y, p.z))
            .is_some_and(|s| s.name == "minecraft:brittle_ice");
        if brittle
            && !self
                .res
                .items()
                .entity_type_tags
                .get("minecraft:does_not_break_brittle_ice")
                .is_some_and(|kinds| kinds.contains("minecraft:armor_stand"))
            && self
                .ui
                .rules
                .bool_at(horizon_client::gamerules::vanilla::MOB_GRIEFING)
        {
            self.brittle_ice_step(p)?;
        }
        for chance in [landed.then_some(3), Some(100)].into_iter().flatten() {
            let egg = self
                .pack
                .assets
                .registry
                .state(self.world.block(p.x, p.y, p.z))
                .is_some_and(|s| s.name == "minecraft:turtle_egg");
            if egg
                && self
                    .ui
                    .rules
                    .bool_at(horizon_client::gamerules::vanilla::MOB_GRIEFING)
                && self.world.random.next_int_bound(chance).unwrap_or(1) == 0
            {
                self.crack_turtle_egg([p.x, p.y, p.z])?;
            }
        }
        Ok(())
    }
    /// `MobEffectInstance.tickServer` for a stand's content-mod effects, as
    /// `ai::tick_effects` asks `ModEffectTicks` for a mob's: shouldApply and
    /// apply through the same `mod_effect_tick` the mob path uses, its
    /// heal changes landed on the stand and its hurt changes admitted by
    /// `ArmorStand.hurtServer` (`mod_hurt_stand`), and a refused effect
    /// marked spent so the stand tick drops it before counting down.
    /// `ticks` is (registry index, count, amplifier, effect id) per effect.
    fn tick_stand_mod_effects(
        &mut self,
        stand_id: u32,
        ticks: &[(usize, i32, i32, &'static str)],
        max_health: f32,
    ) {
        let Some(epoch) = self.native_lifecycle.epoch() else {
            return;
        };
        for &(index, count, amplifier, effect_id) in ticks {
            let Some(effect) = mod_api::__private::effect_key_by_index(index) else {
                continue;
            };
            let Some(stand) = self.armor_stands.iter().find(|a| a.id == stand_id) else {
                return;
            };
            // An effect an earlier one in this pass ended (duration 0) is no longer active.
            let active_effects: Vec<mod_api::EffectKey> = stand
                .effects
                .iter()
                .filter(|e| e.duration == -1 || e.duration > 0)
                .filter_map(|e| {
                    e.registry_index
                        .and_then(mod_api::__private::effect_key_by_index)
                        .or_else(|| mod_api::__private::effect_key(e.id))
                })
                .collect();
            let holder = mod_api::LivingRef::new(mod_api::EntityRef::new(epoch, stand_id));
            let (keep, changes) = self.mod_effect_tick(
                effect,
                Some(stand_id as i32),
                count,
                amplifier,
                holder,
                stand.health,
                max_health,
                None,
                &active_effects,
            );
            for change in changes {
                match change {
                    mod_api::EffectTickChange::Heal(amount) => {
                        if let Some(at) = self.armor_stands.iter().position(|a| a.id == stand_id)
                            && self.armor_stands[at].health > 0.0
                        {
                            let a = &mut self.armor_stands[at];
                            a.health = (a.health + amount).clamp(0.0, max_health);
                        }
                    }
                    // Through hurtServer admission, as a mob's hurt is:
                    // a refused source deals nothing (see `mod_hurt_stand`).
                    mod_api::EffectTickChange::Hurt(source, amount) => {
                        self.mod_hurt_stand(stand_id, &source, amount);
                    }
                    _ => {}
                }
            }
            if !keep
                && let Some(at) = self.armor_stands.iter().position(|a| a.id == stand_id)
                && let Some(e) = self.armor_stands[at]
                    .effects
                    .iter_mut()
                    .find(|e| e.id == effect_id)
            {
                e.duration = 0;
            }
        }
    }

    /// `LivingEntity.onEffectAdded` / `onEffectUpdated` / `onEffectsRemoved`
    /// for the stand `id`: a mob's effects carry their attribute modifiers
    /// derived (`finalize::effect_modifiers`), but a stand's are permanent
    /// modifiers on its live map (`MobEffect.addAttributeModifier`'s, scaled
    /// by the amplifier plus one), so attribute reads, the attribute sync and
    /// the save's `attributes` list see them while the effect is active and
    /// stop seeing them once it is spent, cleared or replaced at another
    /// amplifier. Only the effect modifiers are reconciled: the transient
    /// modifiers a worn item put on the same attribute stay. The instances
    /// stay made after the last effect modifier goes (vanilla's
    /// `getAttributeInstance` made them), so the save keeps packing their
    /// bases. A mod effect's declared modifier ids are not in the vanilla
    /// table, so what this applied is recorded on the stand
    /// (`effect_modifiers`) and read back here as removal candidates: a
    /// cleared or spent mod effect's modifier leaves with it instead of
    /// leaking into the save. `absorption_grant` is the give path's word
    /// that an absorption effect was just given (its incoming amplifier):
    /// vanilla's `addEffect` calls `onEffectStarted` on every accepted
    /// give — new, replacing, or hidden-weaker alike — topping the amount
    /// up to the incoming grant, clamped to the active maximum; every
    /// other reconcile only clamps, so consumed absorption stays consumed.
    pub(in crate::game) fn sync_stand_effect_modifiers(
        &mut self,
        id: u32,
        absorption_grant: Option<i32>,
    ) {
        const KIND: &str = "minecraft:armor_stand";
        // The effects `effects::effect_modifier` knows a modifier for: their
        // attributes are the ones a spent effect can leave a modifier on.
        const MODIFIER_EFFECTS: [&str; 12] = [
            "speed",
            "slowness",
            "haste",
            "mining_fatigue",
            "strength",
            "weakness",
            "jump_boost",
            "health_boost",
            "absorption",
            "luck",
            "unluck",
            "invisibility",
        ];
        let catalog = self.motion.attributes.clone();
        let Some(a) = self.armor_stands.iter_mut().find(|a| a.id == id) else {
            return;
        };
        let mut desired: Vec<(&'static str, Modifier)> = Vec::new();
        for e in &a.effects {
            let scale = f64::from(e.amplifier + 1);
            for (attribute, modifier_id, amount, operation) in
                horizon_client::effects::effect_modifiers(e.id)
            {
                let operation = match operation {
                    "add_multiplied_base" => Operation::AddMultipliedBase,
                    "add_multiplied_total" => Operation::AddMultipliedTotal,
                    _ => Operation::AddValue,
                };
                if let Ok(modifier) = Modifier::new(modifier_id, amount * scale, operation) {
                    desired.push((attribute, modifier));
                }
            }
        }
        let mut attributes: Vec<&'static str> =
            desired.iter().map(|(attribute, _)| *attribute).collect();
        // Attributes a recorded (mod) effect modifier sits on: its effect
        // may already be gone, and the attribute still needs reconciling.
        for (attribute, _) in &a.effect_modifiers {
            if !attributes.contains(attribute) {
                attributes.push(attribute);
            }
        }
        for name in MODIFIER_EFFECTS {
            if let Some((attribute, _, _, _)) = horizon_client::effects::effect_modifier(name)
                && !attributes.contains(&attribute)
            {
                attributes.push(attribute);
            }
        }
        let mut health_touched = false;
        let mut absorption_touched = false;
        for attribute in attributes {
            // The modifier ids an effect can hold on this attribute: the
            // vanilla ones from the table, and any a mod effect declares.
            let mut candidate_ids: Vec<String> = MODIFIER_EFFECTS
                .iter()
                .filter_map(|name| horizon_client::effects::effect_modifier(name))
                .filter(|(a, _, _, _)| *a == attribute)
                .map(|(_, modifier_id, _, _)| modifier_id.to_owned())
                .collect();
            let want: Vec<Modifier> = desired
                .iter()
                .filter(|(a, _)| *a == attribute)
                .map(|(_, modifier)| modifier.clone())
                .collect();
            for modifier in &want {
                if !candidate_ids.iter().any(|c| c == modifier.id()) {
                    candidate_ids.push(modifier.id().to_owned());
                }
            }
            // What an earlier reconcile applied for a mod effect whose
            // declaration no table here names: recorded when applied, so
            // its removal candidates survive the effect itself.
            for (recorded_attribute, recorded_id) in &a.effect_modifiers {
                if *recorded_attribute == attribute
                    && !candidate_ids.iter().any(|c| c == recorded_id)
                {
                    candidate_ids.push(recorded_id.clone());
                }
            }
            // An attribute no active effect touches and no instance holds
            // yet is skipped without a read: reading it would make the
            // instance (`getAttributeInstance` does, a cached read does
            // not), and the save would pack an entry vanilla never made.
            if want.is_empty()
                && !a.live.unbuilt_names(attribute)
                && !a.live.built().is_some_and(|map| {
                    map.key(attribute)
                        .is_some_and(|key| map.lookup(Some(&key)).is_some())
                })
            {
                continue;
            }
            // None: the type has no such attribute (`getAttributeInstance`
            // is null), so vanilla adds no modifier there.
            let Some(current) = a.live.modifiers(&catalog, KIND, attribute, Vec::new) else {
                continue;
            };
            let held: Vec<&Modifier> = current
                .iter()
                .filter(|m| candidate_ids.iter().any(|c| c == m.id()))
                .collect();
            let same = held.len() == want.len()
                && want.iter().all(|w| {
                    held.iter().any(|h| {
                        h.id() == w.id()
                            && h.amount() == w.amount()
                            && h.operation() == w.operation()
                    })
                });
            // Any effect-owned modifier removed or changed on these attributes (a mod effect's
            // included) moves the maximum the amount is clamped to.
            if attribute == "minecraft:max_health"
                && (held
                    .iter()
                    .any(|m| m.id() == "minecraft:effect.health_boost")
                    || !want.is_empty()
                    || !same)
            {
                health_touched = true;
            }
            if attribute == "minecraft:max_absorption"
                && (held.iter().any(|m| m.id() == "minecraft:effect.absorption")
                    || !want.is_empty()
                    || !same)
            {
                absorption_touched = true;
            }
            if same {
                continue;
            }
            let edits = want.clone();
            let removals: Vec<String> = candidate_ids
                .iter()
                .filter(|cid| !edits.iter().any(|m| m.id() == cid.as_str()))
                .cloned()
                .collect();
            a.live.edit(
                &catalog,
                KIND,
                attribute,
                true,
                Vec::new,
                |instance, observer| {
                    for modifier in &edits {
                        instance.add_or_replace_permanent(modifier.clone(), observer)?;
                    }
                    for modifier_id in &removals {
                        instance.remove(modifier_id, observer)?;
                    }
                    Ok(())
                },
            );
            if attribute == "minecraft:movement_speed" {
                a.speed_instance = true;
            }
        }
        // Record what the active effects hold now, for the next reconcile's
        // removal candidates (a mod effect's own ids included).
        a.effect_modifiers = desired
            .iter()
            .map(|(attribute, modifier)| (*attribute, modifier.id().to_owned()))
            .collect();
        // `LivingEntity.onAttributeUpdated(MAX_HEALTH)` after a Health Boost
        // change: a lowered maximum lowers the health (nothing is healed).
        if health_touched
            && let Some(max) = a.live.read(
                &catalog,
                KIND,
                "minecraft:max_health",
                horizon_world::attribute_map::ValueKind::Computed,
                Vec::new,
            )
        {
            let max = max as f32;
            if a.health > max {
                a.health = max;
            }
        }
        // The absorption amount: only a just-(re)added Absorption effect
        // tops it up (`AbsorptionMobEffect.onEffectStarted`, reached from
        // the give path); every other reconcile — ticks, clears, a hidden
        // promotion — only clamps it to the remaining maximum
        // (`onAttributeUpdated`), so consumed absorption stays consumed
        // until the effect itself drops at zero in the tick.
        if absorption_touched {
            let max_absorption = a
                .live
                .read(
                    &catalog,
                    KIND,
                    "minecraft:max_absorption",
                    horizon_world::attribute_map::ValueKind::Computed,
                    Vec::new,
                )
                .map(|v| v as f32)
                .unwrap_or(0.0)
                .max(0.0);
            if let Some(grant_amplifier) = absorption_grant
                && a.effects.iter().any(|e| e.id == "minecraft:absorption")
            {
                let grant = 4.0 * (grant_amplifier + 1) as f32;
                a.absorption_amount = a.absorption_amount.max(grant).clamp(0.0, max_absorption);
            } else {
                a.absorption_amount = a.absorption_amount.clamp(0.0, max_absorption);
            }
        }
    }
}
