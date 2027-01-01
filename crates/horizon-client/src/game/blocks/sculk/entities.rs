// Entity, projectile, player, mob, vehicle, and redstone-ore sculk event tracking.

impl Game<'_> {
    // ---- ticking ----

    /// The entity phase of a tick for sculk: the game's own player's warden
    /// spawn tracker (`ServerPlayer.tick`; served players tick theirs in
    /// `tick_guests`), and the events of entities standing on and moving over
    /// blocks.
    pub(super) fn tick_sculk_entities(&mut self) {
        self.sculk.ticks = self.sculk.ticks.wrapping_add(1);
        // Its steps as spans for `horizon-report` (nothing is read while spans are off).
        let mut laps = horizon_client::spans::laps();
        self.sculk_prepare();
        laps.lap("sculk_prepare");
        self.tick_warden_tracker();
        self.tick_darkness_blend();
        laps.lap("sculk_wardens");
        // Idle fast path (#14221): with no sculk block listener loaded, no
        // warden or allay to hear a vibration and no mod subscribed to
        // game events, the step/entity-event passes over every mob can
        // only track counters nobody observes. The tracker and darkness
        // above still tick (they are the player's own state, and a saved
        // warning must decay on schedule). Becoming active again primes
        // the trackers from the entities' own movement counters, so
        // nothing from the idle stretch replays.
        if self.sculk_no_listeners() {
            self.sculk_idle_entity_tick();
            laps.lap("sculk_step_on");
            laps.lap("sculk_entity_events");
            return;
        }
        // Fallback for a listener that appeared during the entity tick
        // itself (after the start-of-tick priming in `tick_world`): the
        // baselines are post-move, so that one tick's steps/hits for
        // already-ticked entities are folded into the baseline instead
        // of replayed afterwards. Everything from the next tick on is
        // tracked normally; a listener present at tick start is primed
        // pre-move (see `sculk_prime_if_listening`) and loses nothing.
        if !self.sculk.trackers_primed {
            self.sculk_prime_entity_trackers();
            self.sculk.trackers_primed = true;
        }
        self.sculk_step_on();
        laps.lap("sculk_step_on");
        self.tick_entity_events();
        laps.lap("sculk_entity_events");
    }
    /// Prime the entity trackers at tick start when a listener is present
    /// (called from `tick_world` before any entity moves): baselines taken
    /// here are start-of-tick state, so the end-of-tick scan still sees —
    /// and posts — this tick's genuine steps, landings, splashes, mounts
    /// and hits. Priming only in `tick_sculk_entities` (after movement)
    /// would baseline those away on the very tick a sensor/warden/allay
    /// first appears between ticks. A remote copy keeps its tracking, as
    /// its events are not posted from here.
    pub(super) fn sculk_prime_if_listening(&mut self) {
        if self.remote.is_none() && !self.sculk.trackers_primed && !self.sculk_no_listeners() {
            self.sculk_prime_entity_trackers();
            self.sculk.trackers_primed = true;
        }
    }
    /// Whether nothing in this level can hear a game event this tick: no
    /// sculk sensor, shrieker or catalyst in the index, no warden or allay
    /// among the mobs, and no mod subscribed to `VanillaGameEvent` (which
    /// hears every event before the vanilla listeners). A remote copy
    /// keeps its tracking, as its events are not posted from here.
    fn sculk_no_listeners(&mut self) -> bool {
        if self.remote.is_some()
            || !self.sculk.index.set.is_empty()
            || mod_api::__private::listened(mod_api::HookId::VanillaGameEvent)
        {
            return false;
        }
        !self
            .mobs
            .iter()
            .any(|m| matches!(m.species(), Species::Warden | Species::Allay))
    }
    /// The idle tick: redstone ore still lights under whoever stands on it
    /// (vanilla `stepOn` needs no listener), the player's health baseline
    /// follows, and every tracker is dropped so the maps cannot grow unbounded
    /// and nothing stale (steps crossed, hits taken, mounts changed) replays
    /// when a listener arrives.
    fn sculk_idle_entity_tick(&mut self) {
        let player = self.player.as_ref().map(|p| {
            (
                [p.position.x, p.position.y, p.position.z],
                p.ground.on_ground,
                p.ground.supporting_block,
                p.health.health(),
            )
        });
        if let Some((at, on_ground, support, health)) = player {
            if on_ground && !self.spectator() && !self.current_staff_vanished() {
                let crouch = self.keys.held(Action::Sneak);
                self.step_on_redstone_ore(at, support, crouch, true);
            }
            self.sculk.last_health = Some(health);
        }
        self.sculk.steps.clear();
        self.sculk.damaged.clear();
        self.sculk.mounts.clear();
        self.sculk.vehicle_steps.clear();
        self.sculk.trackers_primed = false;
        let ticking = self.entity_ticking_area();
        for i in 0..self.mobs.len() {
            let (id, at, on_ground, support, alive, carefully) = {
                let m = &self.mobs[i];
                (
                    m.id,
                    [m.position.x, m.position.y, m.position.z],
                    m.on_ground,
                    m.supporting,
                    m.alive(),
                    m.stepping_carefully(),
                )
            };
            if alive
                && on_ground
                && (ticking(at[0].floor() as i32, at[2].floor() as i32)
                    || self.creatures.ticked.contains(&id))
            {
                let support = support.map(|[x, y, z]| BlockPos::new(x, y, z));
                self.step_on_redstone_ore(at, support, carefully, false);
            }
        }
        self.item_redstone_steps();
    }
    /// Prime the trackers for the first tick with a listener, from the
    /// counters the entities keep themselves: a mob's and the player's
    /// `moveDist`/`nextStep` (already advanced by their own movement
    /// emission while idle), the hits each mob already took, and the
    /// rides already in place. Vehicles keep no counters of their own,
    /// and `vehicle_steps` swaps with the level (`swap_level` forces a
    /// re-prime on every swap), so only missing vehicles start where
    /// they stand. Clearing existing entries here would reset every cart
    /// and boat to zero travel each time levels alternate.
    /// The idle tick clears those entries. Nothing is posted.
    fn sculk_prime_entity_trackers(&mut self) {
        self.sculk.steps.clear();
        self.sculk.damaged.clear();
        self.sculk.mounts.clear();
        let player = self.player.as_ref().map(|p| {
            (
                [p.position.x, p.position.y, p.position.z],
                p.ground.on_ground,
                p.health.health(),
                p.steps.movement,
                p.steps.next_step,
            )
        });
        if let Some((at, on_ground, health, move_dist, next_step)) = player {
            let in_water = self.in_water_at(at);
            self.sculk.last_health = Some(health);
            self.sculk.steps.insert(
                Who::Player,
                Steps {
                    move_dist,
                    next_step,
                    last: at,
                    on_ground,
                    in_water,
                },
            );
            if let Some(vehicle) = self.riding
                && let Some(at) = self.vehicle_position(vehicle)
            {
                self.sculk.mounts.insert(Who::Player, (vehicle, at));
            }
        }
        for i in 0..self.mobs.len() {
            let (id, at, on_ground, in_water, move_dist, next_step, damaged, mount, alive) = {
                let m = &self.mobs[i];
                (
                    m.id,
                    [m.position.x, m.position.y, m.position.z],
                    m.on_ground,
                    m.fluids.in_water,
                    m.ai.steps.move_dist,
                    m.ai.steps.next_step,
                    m.combat.damage_count(),
                    m.extra.mount,
                    m.alive(),
                )
            };
            if !alive {
                continue;
            }
            self.sculk.steps.insert(
                Who::Mob(id),
                Steps {
                    move_dist,
                    next_step,
                    last: at,
                    on_ground,
                    in_water,
                },
            );
            self.sculk.damaged.insert(id, damaged);
            if let Some(vehicle) = mount
                && let Some(at) = self.vehicle_position(vehicle)
            {
                self.sculk.mounts.insert(Who::Mob(id), (vehicle, at));
            }
        }
        for i in 0..self.carts.len() {
            let c = &self.carts[i];
            self.sculk.vehicle_steps.entry(c.id).or_insert(Steps {
                move_dist: 0.0,
                next_step: 1.0,
                last: [c.position.x, c.position.y, c.position.z],
                on_ground: c.on_ground,
                in_water: c.in_water,
            });
        }
        for i in 0..self.boats.len() {
            let b = &self.boats[i];
            self.sculk.vehicle_steps.entry(b.id).or_insert(Steps {
                move_dist: 0.0,
                next_step: 1.0,
                last: [b.position.x, b.position.y, b.position.z],
                on_ground: b.on_ground,
                in_water: b.in_liquid(),
            });
        }
    }

    // ---- entity events ----

    /// `Projectile.shoot` / `onHit`: a projectile of `owner` at a position.
    pub(super) fn projectile_event(
        &mut self,
        event: &'static str,
        owner: Option<Who>,
        at: [f64; 3],
    ) {
        let mut ctx = Context::default();
        if event == "minecraft:projectile_shoot" {
            // The shooter is the source of the shot.
            ctx = self.who_context(owner, None);
        } else {
            ctx.owner = owner;
            ctx.player = owner == Some(Who::Player);
        }
        self.post_game_event(event, at, ctx);
    }
    /// Retain the projectile as the landing event source and the
    /// shooter as its owner, even when the projectile is held out for ticking.
    pub(in crate::game) fn projectile_landed_event(
        &mut self,
        id: u32,
        owner: Option<Who>,
        at: [f64; 3],
    ) {
        let player = owner == Some(Who::Player) || self.rides_player(owner);
        // Taken, so an event posted while this one is heard doesn't name them.
        let thrower = self.sculk.thrower.take();
        let ctx = sculk::projectile_land_context(id, owner, thrower, player);
        self.post_game_event("minecraft:projectile_land", at, ctx);
    }
    /// An event of the projectile `id` itself (`Context.of(this)`): the
    /// projectile is its source and the shooter its owner, also once the
    /// projectile has been discarded (`ShulkerBullet.destroy`).
    pub(in crate::game) fn projectile_source_event(
        &mut self,
        event: &'static str,
        id: u32,
        owner: Option<Who>,
        at: [f64; 3],
    ) {
        let ctx = Context {
            source: (id != 0).then_some(EventSource::Entity(id)),
            owner,
            player: owner == Some(Who::Player),
            ..Context::default()
        };
        self.post_game_event(event, at, ctx);
    }
    /// `ServerExplosion.explode`'s `level.gameEvent(source, EXPLODE, center)`:
    /// the entity the blast was set off by is the source, and a projectile's
    /// owner comes with it (`VibrationInfo.getProjectileOwner`), so a shrieker
    /// answers a player's wind charge or sent-back fireball and a warden gets
    /// angry at the shooter. A blast of a guest's posts as theirs, outside
    /// their turn too; once they have left it names no player.
    pub(in crate::game) fn explode_event(&mut self, at: [f64; 3], mut blast: BlastEventSource) {
        if let Some(conn) = blast.guest.take()
            && self.lan_acting != Some(conn)
            && (blast.source == Some(EventSource::Player) || blast.owner == Some(Who::Player))
        {
            if self
                .as_guest(conn, |g| g.explode_event(at, blast))
                .is_some()
            {
                return;
            }
            blast.source = blast.source.filter(|s| *s != EventSource::Player);
            blast.owner = blast.owner.filter(|o| *o != Who::Player);
        }
        let ctx = self.event_source_context(blast.source, None);
        let mut ctx = self.with_projectile_owner(ctx, blast.owner);
        // A creeper out of the list is still a living source a warden may
        // target (`Warden.canTargetEntity` while it explodes), with the
        // source bounds it carried winning the border half of that check
        // (`warden_listen` cannot look the mob up any more).
        if blast.exploding
            && let Some(EventSource::Mob(id)) = blast.source
            && self.mob_slot(id).is_none()
        {
            ctx.targetable = blast
                .source_bounds
                .is_none_or(|b| warden_brain::box_within_border(Some(self.border.geometry()), b));
        }
        self.post_game_event("minecraft:explode", at, ctx);
    }
    /// The explode source of the projectile `id`: its owner while that is
    /// still there (`Projectile.getOwner`), `guest` the player who shot it.
    pub(in crate::game) fn projectile_blast_event(
        &self,
        id: u32,
        owner: Option<Who>,
        guest: Option<u32>,
    ) -> BlastEventSource {
        let owner = owner.filter(|o| match *o {
            Who::Mob(m) => self.mobs.iter().any(|mob| mob.id == m && !mob.removed),
            Who::Player => true,
        });
        BlastEventSource::projectile(id, owner, guest)
    }
    /// [`Self::projectile_landed_event`] for a projectile the served player
    /// `guest` threw, named by their UUID (`VibrationInfo.projectileOwnerUuid`):
    /// a trident lands outside their turn, and a projectile that hits another
    /// player lands in that player's turn, where `Who::Player` is someone
    /// else. A shrieker a sensor's click sets off from it then warns by the
    /// thrower's own tracker.
    pub(in crate::game) fn projectile_landed_by(
        &mut self,
        id: u32,
        owner: Option<Who>,
        guest: Option<u32>,
        at: [f64; 3],
    ) {
        let thrower = guest
            .and_then(|conn| self.lan.as_ref()?.hub.guest(conn))
            .map(|g| horizon_client::lan::playerdata::uuid_ints(g.uuid));
        let outer = std::mem::replace(&mut self.sculk.thrower, thrower);
        self.projectile_landed_event(id, owner, at);
        self.sculk.thrower = outer;
    }
    /// [`Self::projectile_landed_by`] on the block at `pos`: posted at its
    /// centre with the state left there, which no sensor hears on wool
    /// (`Context.of(this, state)`).
    pub(in crate::game) fn projectile_landed_on(
        &mut self,
        id: u32,
        owner: Option<Who>,
        guest: Option<u32>,
        pos: [i32; 3],
    ) {
        let thrower = guest
            .and_then(|conn| self.lan.as_ref()?.hub.guest(conn))
            .map(|g| horizon_client::lan::playerdata::uuid_ints(g.uuid));
        let state = Some(self.world.block(pos[0], pos[1], pos[2]));
        let player = owner == Some(Who::Player) || self.rides_player(owner);
        let ctx = Context {
            affected_state: state,
            dampening_state: self.state_dampens(state),
            ..sculk::projectile_land_context(id, owner, thrower, player)
        };
        let at = pos.map(|v| f64::from(v) + 0.5);
        self.post_game_event("minecraft:projectile_land", at, ctx);
    }
    /// A projectile's own event (`gameEvent(event)`, `Context.of(this, state)`):
    /// its owner as the projectile's owner, `state` the affected state. A
    /// guest's projectile posts as theirs, or with no owner once they have left
    /// (`Projectile.getOwner`), as its shot does.
    pub(super) fn projectile_own_event(
        &mut self,
        event: &'static str,
        owner: Option<Who>,
        guest: Option<u32>,
        at: [f64; 3],
        state: Option<BlockStateId>,
    ) {
        if let Some(conn) = guest.filter(|conn| owner.is_some() && self.lan_acting != Some(*conn)) {
            let posted = self
                .as_guest(conn, |g| {
                    g.projectile_own_event(event, owner, None, at, state);
                })
                .is_some();
            if !posted {
                self.projectile_own_event(event, None, None, at, state);
            }
            return;
        }
        let mut ctx = Context {
            dampening_state: self.state_dampens(state),
            ..Context::default()
        };
        ctx.owner = owner;
        ctx.player = owner == Some(Who::Player);
        self.post_game_event(event, at, ctx);
    }
    /// `Entity.checkFallDamage` for a landing reported by its footprint
    /// (armor stands). Movers that recorded a support use it directly.
    pub(super) fn landing_pos(&self, position: Vec3, bounds: Aabb) -> BlockPos {
        self.supporting_block(position, bounds)
            .unwrap_or_else(|| self.legacy_on_pos(position, None))
    }
    /// `Entity.checkFallDamage` uses the actual support for HIT_GROUND,
    /// which can be different from the legacy cell used by `Block.fallOn`.
    pub(super) fn landing_state(&self, position: Vec3, support: Option<BlockPos>) -> BlockStateId {
        let p = support.unwrap_or_else(|| self.legacy_on_pos(position, None));
        self.world.block(p.x, p.y, p.z)
    }
    /// `Entity.getOnPosLegacy`: keep the supporting column, including the
    /// special heights of fences, walls and gates.
    pub(super) fn legacy_on_pos(&self, position: Vec3, support: Option<BlockPos>) -> BlockPos {
        crate::motion::legacy_block_support_at(
            &self.world,
            self.world_movement(),
            position,
            support,
        )
    }
    /// The player shot or threw something.
    pub(super) fn player_projectile_shot(&mut self) {
        if let Some(p) = self.player.as_ref() {
            let at = [
                p.position.x,
                p.position.y + f64::from(self.eye),
                p.position.z,
            ];
            self.projectile_event("minecraft:projectile_shoot", Some(Who::Player), at);
        }
    }

    /// Events from entities moving, getting hurt and dying, derived from what
    /// changed this tick.
    fn tick_entity_events(&mut self) {
        self.tick_player_sculk_events();
        self.tick_mob_sculk_events();
        self.tick_vehicle_sculk_events();
        self.item_redstone_steps();
    }
    /// `ItemEntity.tick` steps on redstone ore even on a tick with no move.
    fn item_redstone_steps(&mut self) {
        let ticking = self.entity_ticking_area();
        for i in 0..self.dropped.len() {
            let item = &self.dropped[i];
            let p = item.position;
            if item.on_ground && ticking(p.x.floor() as i32, p.z.floor() as i32) {
                let on = self.legacy_on_pos(p, item.support.supporting_block);
                self.redstone_ore_at([on.x, on.y, on.z], false);
            }
        }
    }
    /// `RedStoneOreBlock.stepOn` in the tick of a grounded body at `position`.
    pub(in crate::game) fn body_steps_on_ore(&mut self, position: Vec3, support: Option<BlockPos>) {
        if self.remote.is_some() || self.options.execution_role.is_client() {
            return;
        }
        let on = self.legacy_on_pos(position, support);
        self.redstone_ore_at([on.x, on.y, on.z], false);
    }

    /// `Entity.checkFallDamage` emits HIT_GROUND after the block's fallOn.
    pub(in crate::game) fn post_landing_event(
        &mut self,
        position: Vec3,
        support: Option<BlockPos>,
        living: bool,
    ) {
        if self.remote.is_some() || self.options.execution_role.is_client() {
            return;
        }
        self.sculk_prepare();
        let state = self.landing_state(position, support);
        let mut context = self.who_context(None, Some(state));
        context.living = living;
        self.post_game_event(
            "minecraft:hit_ground",
            [position.x, position.y, position.z],
            context,
        );
    }

    /// `GameEvent.Context.of(entity, state)` includes the landing entity,
    /// even if the falling block places itself and disappears this tick.
    pub(super) fn post_non_living_landing(
        &mut self,
        id: u32,
        position: Vec3,
        support: Option<BlockPos>,
        item: Option<&horizon_client::entities::ItemEntity>,
    ) {
        let state = self.landing_state(position, support);
        self.post_non_living_move_event(
            id,
            item,
            "minecraft:hit_ground",
            [position.x, position.y, position.z],
            Some(state),
        );
    }

    /// `ItemEntity.dampensVibrations` reads the moving stack. The item
    /// list is lifted out of the game during the turn, so use that item
    /// directly for both HIT_GROUND and SPLASH.
    pub(super) fn post_non_living_move_event(
        &mut self,
        id: u32,
        item: Option<&horizon_client::entities::ItemEntity>,
        event: &'static str,
        at: [f64; 3],
        state: Option<BlockStateId>,
    ) {
        if self.remote.is_some() || self.options.execution_role.is_client() {
            return;
        }
        self.sculk_prepare();
        self.post_game_event_with(event, at, |g| {
            let mut ctx = g.non_living_event_context(id, state, item);
            ctx.source_uuid = Some(g.uuid_for(id));
            ctx
        });
    }

    /// Entity.move emits on the authoritative server too, for each ServerPlayer.
    pub(super) fn tick_player_sculk_events(&mut self) {
        // The player.
        let player = self.player.as_ref().map(|p| {
            (
                [p.position.x, p.position.y, p.position.z],
                p.ground.on_ground,
                p.ground.supporting_block,
                p.health.health(),
                p.flying,
            )
        });
        if let Some((at, on_ground, support, health, flying)) = player {
            let crouch = self.keys.held(Action::Sneak);
            if on_ground && !self.spectator() && !self.current_staff_vanished() {
                self.step_on_redstone_ore(at, support, crouch, true);
            }
            self.mount_events(Who::Player, self.riding, true);
            let in_water = self.in_water_at(at);
            self.entity_motion_events(
                Who::Player,
                at,
                on_ground,
                in_water,
                crouch && on_ground,
                flying,
                false,
            );
            if let Some(last) = self.sculk.last_health
                && health < last
                && !self.current_staff_vanished()
            {
                self.post_entity_event("minecraft:entity_damage", Who::Player);
            }
            self.sculk.last_health = Some(health);
        }
    }

    /// `RedStoneOreBlock.spawnParticles`: a red dust puff for each face of the
    /// ore that is not against a solid block. Non-axis coordinates draw from
    /// the level random, x then y then z: the server's `world.random` on the
    /// server (`interact`/`attack`, whose `addParticle` draws still count),
    /// the client level random in remote prediction. It is
    /// `level.addParticle`, so only the local player's own click or step
    /// draws it, not a guest's turn.
    pub(super) fn redstone_ore_particles(&mut self, pos: [i32; 3]) {
        if self.lan_acting.is_some()
            || !matches!(
                &*self.block_name(pos),
                "minecraft:redstone_ore" | "minecraft:deepslate_redstone_ore"
            )
        {
            return;
        }
        // Direction.values(): down, up, north, south, west, east.
        const FACES: [[i32; 3]; 6] = [
            [0, -1, 0],
            [0, 1, 0],
            [0, 0, -1],
            [0, 0, 1],
            [-1, 0, 0],
            [1, 0, 0],
        ];
        for step in FACES {
            let next = [pos[0] + step[0], pos[1] + step[1], pos[2] + step[2]];
            let state = self.world.block(next[0], next[1], next[2]);
            if self.res.facts().get(state).solid_render {
                continue;
            }
            let mut at = [0.0f64; 3];
            for axis in 0..3 {
                at[axis] = if step[axis] != 0 {
                    0.5 + 0.5625 * f64::from(step[axis])
                } else if self.remote.is_none() && !self.options.execution_role.is_client() {
                    f64::from(self.world.random.next_float())
                } else {
                    f64::from(self.particles.level_random().next_float())
                };
            }
            self.particles.add(
                &horizon_client::particles::ParticleOptions::dust([1.0, 0.0, 0.0], 1.0),
                [
                    f64::from(pos[0]) + at[0],
                    f64::from(pos[1]) + at[1],
                    f64::from(pos[2]) + at[2],
                ],
                [0.0; 3],
            );
        }
    }

    /// `RedStoneOreBlock.stepOn` at `getOnPosLegacy`: standing on the ore, or
    /// on its edge, lights it, unless the entity is stepping carefully
    /// (`attack_block` only lights an unlit ore).
    fn step_on_redstone_ore(
        &mut self,
        at: [f64; 3],
        support: Option<BlockPos>,
        carefully: bool,
        burst: bool,
    ) {
        if carefully {
            return;
        }
        let on = self.legacy_on_pos(Vec3::new(at[0], at[1], at[2]), support);
        self.redstone_ore_at([on.x, on.y, on.z], burst);
    }
    fn redstone_ore_at(&mut self, pos: [i32; 3], burst: bool) {
        self.sculk_prepare();
        let state = self.world.block(pos[0], pos[1], pos[2]);
        if self.state_is(&self.sculk.tables.redstone_ore, state) {
            // The dust is the local player's client effect, not a mob's or an item's.
            if burst {
                self.redstone_ore_particles(pos);
            }
            // A lit ore is stepped on every tick and stays as it is.
            if self.state_property(state, "lit") != Some("true") {
                let _ = self.attack_block(pos);
            }
        }
    }

    /// `BlockPlaceContext.canPlace` for a click on the ore at `pos` through
    /// `face`, in the real placement context of the click (clicked face and
    /// point, inside flag, the player's yaw, pitch and sneaking, the held
    /// item): the clicked cell or the cell past the face can be replaced.
    pub(super) fn redstone_ore_can_place(
        &mut self,
        pos: [i32; 3],
        face: [i32; 3],
        point: [f64; 3],
        inside: bool,
        sneaking: bool,
        held: Option<&horizon_client::items::ItemStack>,
    ) -> bool {
        let Some(held) = held.filter(|s| {
            self.res
                .items()
                .get(&s.item)
                .is_some_and(|i| i.block.is_some())
        }) else {
            return false;
        };
        let face = Direction::ALL
            .into_iter()
            .find(|d| d.normal() == face)
            .unwrap_or(Direction::Up);
        let ctx = horizon_world::level::PlaceContext {
            clicked_pos: BlockPos::new(pos[0], pos[1], pos[2]),
            face,
            hit: Vec3::new(point[0], point[1], point[2]),
            inside,
            source: horizon_world::level::PlacementSource::Player {
                yaw: self.yaw,
                pitch: self.pitch,
                sneaking,
            },
            item: held.item.to_string(),
            can_use_game_master_blocks: self.can_use_game_master_blocks(),
        };
        self.with_placed_stack(held, |b, level, ticks| {
            b.block_place_can_place(level, ticks, &ctx)
        })
    }

    /// `RedStoneOreBlock.useItemOn`: the ore's interact runs whatever the
    /// hand holds — dust on the client, lit on the server. PASS (placement
    /// continues) only when the hand holds a block item that can be placed
    /// (`BlockPlaceContext.canPlace`); SUCCESS otherwise.
    pub(super) fn use_redstone_ore(
        &mut self,
        pos: [i32; 3],
        face: [i32; 3],
        point: [f64; 3],
        inside: bool,
        sneaking: bool,
        held: Option<&horizon_client::items::ItemStack>,
    ) -> Result<Option<mod_api::InteractionResult>> {
        use mod_api::InteractionResult as Answer;
        if !matches!(
            &*self.block_name(pos),
            "minecraft:redstone_ore" | "minecraft:deepslate_redstone_ore"
        ) {
            return Ok(None);
        }
        self.redstone_ore_particles(pos);
        self.attack_block(pos)?;
        Ok(Some(
            if self.redstone_ore_can_place(pos, face, point, inside, sneaking, held) {
                Answer::Pass
            } else {
                Answer::Success
            },
        ))
    }

    pub(in crate::game) fn tick_mob_sculk_events(&mut self) {
        let mut snapshot = std::mem::take(&mut self.sculk.mob_snapshot_scratch);
        snapshot.clear();
        snapshot.extend(self.mobs.iter().filter(|m| m.alive()).map(|m| {
            (
                m.id,
                [m.position.x, m.position.y, m.position.z],
                m.on_ground,
                m.fluids.in_water,
                m.species(),
                m.combat.damage_count(),
                m.extra.mount,
                m.age,
                m.species() == Species::Bat && horizon_client::mobs::bat::resting(m),
                m.supporting,
            )
        }));
        let mut slots = self
            .sculk
            .mob_slots_scratch
            .take()
            .unwrap_or_else(|| MobSlots {
                by_id: FxHashMap::default(),
                listeners: Vec::new(),
                next_entity: 0,
            });
        slots.by_id.clear();
        slots.by_id.reserve(self.mobs.len());
        for (i, m) in self.mobs.iter().enumerate() {
            slots.by_id.entry(m.id).or_insert(i);
        }
        slots.listeners.clear();
        slots.listeners.extend(
            self.mobs
                .iter()
                .enumerate()
                .filter(|(_, m)| matches!(m.species(), Species::Warden | Species::Allay))
                .map(|(i, m)| (i, m.id)),
        );
        slots.next_entity = self.next_entity;
        self.sculk.mob_slots = Some(slots);
        self.sculk.teleported.clear();
        // Steps, landings, splashes, flaps and stepping on redstone ore come
        // from the mob's own tick (Entity.move, LivingEntity.aiStep's
        // applyEffectsFromBlocks), which ServerLevel.tick runs only in
        // entity-ticking chunks: for the mobs `tick_creature_entities` ticked,
        // and those standing in that area (the sculk fixture posts before the
        // mobs tick). Damage and mounting are raised by `hurt` and
        // `startRiding`, ticking or not.
        let ticking = self.entity_ticking_area();
        for &(
            id,
            mut at,
            mut on_ground,
            mut in_water,
            species,
            mut damaged,
            mut vehicle,
            age,
            resting,
            mut support,
        ) in &snapshot
        {
            // A mob a hook moved after the snapshot ticks from where it is
            // now: `last` was reset there, so no step is walked. Its mount
            // (a `/tp` dismounts) and damage count are likewise the live ones.
            if self.sculk.teleported.contains(&id)
                && let Some(m) = self.mobs.iter().find(|m| m.id == id)
            {
                at = [m.position.x, m.position.y, m.position.z];
                (on_ground, in_water) = (m.on_ground, m.fluids.in_water);
                support = m.supporting;
                vehicle = m.extra.mount;
                damaged = m.combat.damage_count();
            }
            let ticked = self.creatures.ticked.contains(&id)
                || ticking(at[0].floor() as i32, at[2].floor() as i32);
            if on_ground && ticked {
                let carefully = matches!(species, Species::Cat | Species::Ocelot)
                    && self
                        .mob_slot(id)
                        .is_some_and(|i| self.mobs[i].stepping_carefully());
                let support = support.map(|[x, y, z]| BlockPos::new(x, y, z));
                self.step_on_redstone_ore(at, support, carefully, false);
            }
            // A mob first seen already riding raised its event when it spawned.
            let seen = self.sculk.steps.contains_key(&Who::Mob(id));
            self.mount_events(Who::Mob(id), vehicle, seen);
            let emits = !matches!(species, Species::Shulker);
            if emits && !ticked {
                // Where it is now, without a move: a mob put elsewhere while
                // it did not tick (a command) walked nowhere.
                let entry = self.sculk.steps.entry(Who::Mob(id)).or_insert(Steps {
                    move_dist: 0.0,
                    next_step: 1.0,
                    last: at,
                    on_ground,
                    in_water,
                });
                entry.last = at;
                entry.on_ground = on_ground;
                entry.in_water = in_water;
            } else if emits {
                let warden = species == Species::Warden;
                self.entity_motion_events(
                    Who::Mob(id),
                    at,
                    on_ground,
                    in_water,
                    false,
                    false,
                    warden,
                );
                // Entity.processFlappingMovement: what flaps this move flaps
                // over air only (the mob's own `MobEvent::GameEvent` is not
                // read here).
                if flaps(species, resting, on_ground, age) {
                    let below = self.world.block(
                        at[0].floor() as i32,
                        (at[1] - 1.0e-5).floor() as i32,
                        at[2].floor() as i32,
                    );
                    if self.res.facts().is_air(below) {
                        self.post_entity_event("minecraft:flap", Who::Mob(id));
                    }
                }
            }
            let seen = self.sculk.damaged.get(&id).copied().unwrap_or(0);
            // A fresh tracker under a reused id starts from zero: all of its
            // hits are new.
            let fresh = if damaged >= seen {
                damaged - seen
            } else {
                damaged
            };
            if fresh > 0 {
                self.sculk.damaged.insert(id, damaged);
                for _ in 0..fresh {
                    self.post_entity_event("minecraft:entity_damage", Who::Mob(id));
                }
            }
        }
        snapshot.clear();
        self.sculk.mob_snapshot_scratch = snapshot;
        self.sculk.mob_slots_scratch = self.sculk.mob_slots.take();
        let mut alive = std::mem::take(&mut self.sculk.alive_scratch);
        alive.clear();
        alive.extend(self.mobs.iter().map(|m| m.id));
        self.sculk.damaged.retain(|id, _| alive.contains(id));
        self.sculk.steps.retain(|who, _| match who {
            Who::Player => true,
            Who::Mob(id) => alive.contains(id),
        });
        self.sculk.mounts.retain(|who, _| match who {
            Who::Player => true,
            Who::Mob(id) => alive.contains(id),
        });
        alive.clear();
        self.sculk.alive_scratch = alive;
    }
    /// Where the vehicle `id` stands: a mob, boat, minecart or cushion.
    fn vehicle_position(&mut self, id: u32) -> Option<[f64; 3]> {
        let p = if let Some(i) = self.mob_slot(id) {
            self.mobs[i].position
        } else if let Some(b) = self.boats.iter().find(|b| b.id == id) {
            b.position
        } else if let Some(c) = self.carts.iter().find(|c| c.id == id) {
            c.position
        } else {
            self.cushions.iter().find(|c| c.id == id)?.position
        };
        Some([p.x, p.y, p.z])
    }
    /// `Entity.startRiding` and `removeVehicle`: `entity_mount` at the new
    /// vehicle and `entity_dismount` at the old one, derived from the vehicle
    /// the rider has now and the one it had last tick. `announce` is false
    /// for a rider first seen riding.
    fn mount_events(&mut self, who: Who, vehicle: Option<u32>, announce: bool) {
        let last = self.sculk.mounts.get(&who).copied();
        // Riding nothing, as last tick: nothing to tell or keep.
        if vehicle.is_none() && last.is_none() {
            return;
        }
        let now = vehicle.and_then(|id| self.vehicle_position(id));
        if last.map(|l| l.0) != vehicle {
            if let Some((_, at)) = last {
                let ctx = self.who_context(Some(who), None);
                self.post_game_event("minecraft:entity_dismount", at, ctx);
            }
            if let (true, Some(at)) = (announce, now) {
                let ctx = self.who_context(Some(who), None);
                self.post_game_event("minecraft:entity_mount", at, ctx);
            }
        }
        // A vehicle that is gone keeps the spot it was last seen at.
        let kept = last.filter(|l| Some(l.0) == vehicle).map(|l| l.1);
        match (vehicle, now.or(kept)) {
            (Some(id), Some(at)) => {
                self.sculk.mounts.insert(who, (id, at));
            }
            _ => {
                self.sculk.mounts.remove(&who);
            }
        }
    }
    fn in_water_at(&self, at: [f64; 3]) -> bool {
        let (x, y, z) = (
            at[0].floor() as i32,
            at[1].floor() as i32,
            at[2].floor() as i32,
        );
        self.res.facts().get(self.world.block(x, y, z)).fluid
            == horizon_client::blocks::Fluid::Water
    }
    /// `Entity.checkSupportingBlock`: the block under this box closest to the
    /// entity, for living callers that still query their current footprint.
    pub(in crate::game) fn supporting_block(
        &self,
        position: Vec3,
        bounds: Aabb,
    ) -> Option<BlockPos> {
        let (min, max) = (bounds.min_position(), bounds.max_position());
        let foot = Aabb::new(
            Vec3::new(min.x, min.y - 1.0e-6, min.z),
            Vec3::new(max.x, min.y, max.z),
        );
        let mut scene = horizon_client::collisions::SceneCollisions {
            world: &self.world,
            binding: self.collision,
            subject: None,
        };
        horizon_world::ground_support::find_supporting_block(
            &mut scene,
            horizon_world::collision_context::CollisionContext::position(position.y),
            position,
            foot,
            1_000_000,
        )
        .ok()
        .flatten()
    }
    /// `Entity.mainSupportingBlockPos` of a player or mob on the ground.
    fn main_support(&mut self, who: Who) -> Option<BlockPos> {
        match who {
            Who::Player => self.player.as_ref()?.ground.supporting_block,
            Who::Mob(id) => {
                let slot = self.mob_slot(id)?;
                let mob = &self.mobs[slot];
                self.supporting_block(mob.position, mob.bounds())
            }
        }
    }
    /// `Entity.move`'s emission: footsteps, swimming, landing and splashes.
    fn entity_motion_events(
        &mut self,
        who: Who,
        at: [f64; 3],
        on_ground: bool,
        in_water: bool,
        discrete: bool,
        flying: bool,
        warden: bool,
    ) {
        self.sculk_prepare();
        // Standing as it stood with no step due (a mob outside the simulation
        // distance, or one at rest): nothing below would change or be heard.
        if let Some(e) = self.sculk.steps.get(&who)
            && e.last == at
            && e.on_ground == on_ground
            && e.in_water == in_water
            && e.move_dist <= e.next_step
        {
            return;
        }
        let entry = self.sculk.steps.entry(who).or_insert(Steps {
            move_dist: 0.0,
            next_step: 1.0,
            last: at,
            on_ground,
            in_water,
        });
        let previous = *entry;
        entry.last = at;
        entry.on_ground = on_ground;
        entry.in_water = in_water;
        let (dx, dy, dz) = (
            at[0] - previous.last[0],
            at[1] - previous.last[1],
            at[2] - previous.last[2],
        );
        // Entity.checkFallDamage: touching down after falling, with the state
        // of mainSupportingBlockPos (the block's state at getOnPosLegacy without one).
        if on_ground && (!previous.on_ground || dy < -1.0e-6) && dy < 0.0 && !in_water {
            let state = match self.main_support(who) {
                Some(support) => self.world.block(support.x, support.y, support.z),
                None => self.world.block(
                    at[0].floor() as i32,
                    (at[1] - 0.2).floor() as i32,
                    at[2].floor() as i32,
                ),
            };
            self.post_game_event_with("minecraft:hit_ground", at, |g| {
                g.who_context(Some(who), Some(state))
            });
        }
        // Entity.updateInWaterStateAndDoFluidPushing: entering water splashes.
        if in_water && !previous.in_water {
            self.post_entity_event("minecraft:splash", who);
        }
        // Player.getMovementEmission.
        if flying || discrete {
            return;
        }
        let horizontal = ((dx * dx + dz * dz).sqrt() * f64::from(0.6f32)) as f32;
        // Entity.getOnPos without a supporting block. Finding a mob's support
        // waits for a step that is due: this runs for every mob on every tick.
        let unsupported = self.world.block(
            at[0].floor() as i32,
            (at[1] - 1.0e-5).floor() as i32,
            at[2].floor() as i32,
        );
        let climbable = self.state_is(&self.sculk.tables.climbable, unsupported);
        let travelled = if climbable {
            ((dx * dx + dy * dy + dz * dz).sqrt() * f64::from(0.6f32)) as f32
        } else {
            horizontal
        };
        let Some(entry) = self.sculk.steps.get_mut(&who) else {
            return;
        };
        entry.move_dist += travelled;
        let move_dist = entry.move_dist;
        if move_dist <= entry.next_step {
            return;
        }
        // Entity.applyMovementEmissionAndPlaySound: the state at getOnPos, so a
        // carpet and not the block under it.
        let state = match on_ground.then(|| self.main_support(who)).flatten() {
            Some(support) => self.world.block(support.x, support.y, support.z),
            None => unsupported,
        };
        let air = self.res.facts().is_air(state);
        let Some(entry) = self.sculk.steps.get_mut(&who) else {
            return;
        };
        if !air {
            let steps_on_block = on_ground || climbable;
            if steps_on_block {
                entry.next_step = if warden {
                    // Warden.nextStep
                    move_dist + 0.55
                } else {
                    (move_dist as i32).wrapping_add(1) as f32
                };
                self.post_game_event_with("minecraft:step", at, |g| {
                    g.who_context(Some(who), Some(state))
                });
            } else if in_water {
                entry.next_step = (move_dist as i32).wrapping_add(1) as f32;
                self.post_entity_event("minecraft:swim", who);
            }
        }
    }
    /// `Entity.move`'s emission for minecarts and boats: their
    /// `getMovementEmission` is `EVENTS` (`AbstractMinecart`, `AbstractBoat`),
    /// so a moving one posts `step` and `swim` like a walking mob, without
    /// the sounds. Only those in entity-ticking chunks move (`ServerLevel.tick`);
    /// one standing elsewhere just keeps its spot, so a move made meanwhile
    /// (a command) walks nowhere.
    fn tick_vehicle_sculk_events(&mut self) {
        if self.carts.is_empty() && self.boats.is_empty() {
            self.sculk.vehicle_steps.clear();
            return;
        }
        let carts = self.carts.iter().map(|c| VehicleMotion {
            id: c.id,
            at: c.position,
            bounds: c.bounds(),
            support: c.support.supporting_block,
            on_ground: c.on_ground,
            on_rails: c.on_rails,
            in_water: c.in_water,
        });
        let boats = self.boats.iter().map(|b| VehicleMotion {
            id: b.id,
            at: b.position,
            bounds: b.bounds(),
            support: b.support.supporting_block,
            on_ground: b.on_ground,
            on_rails: false,
            in_water: b.in_liquid(),
        });
        let vehicles: Vec<VehicleMotion> = carts.chain(boats).collect();
        let present: FxHashSet<u32> = vehicles.iter().map(|v| v.id).collect();
        self.sculk
            .vehicle_steps
            .retain(|id, _| present.contains(id));
        let ticking = self.entity_ticking_area();
        for v in vehicles {
            let ticked = ticking(v.at.x.floor() as i32, v.at.z.floor() as i32);
            self.vehicle_motion_events(v, ticked);
        }
    }
    /// `Entity.applyMovementEmissionAndPlaySound` with `EVENTS` for a vehicle
    /// that is no passenger, from where it stood when last seen.
    /// `vibrationAndSoundEffectsFromBlock` steps on the block at `getOnPos`
    /// while it is on the ground, on a climbable block or `isOnRails`, so a
    /// minecart rolling on rails steps with the rail as the affected state.
    fn vehicle_motion_events(&mut self, v: VehicleMotion, ticked: bool) {
        let at = [v.at.x, v.at.y, v.at.z];
        let entry = self.sculk.vehicle_steps.entry(v.id).or_insert(Steps {
            move_dist: 0.0,
            next_step: 1.0,
            last: at,
            on_ground: v.on_ground,
            in_water: v.in_water,
        });
        let last = entry.last;
        entry.last = at;
        entry.on_ground = v.on_ground;
        entry.in_water = v.in_water;
        // Standing still adds nothing, and nothing is due after the last step.
        if !ticked || last == at {
            return;
        }
        let (dx, dy, dz) = (at[0] - last[0], at[1] - last[1], at[2] - last[2]);
        self.sculk_prepare();
        // Entity.getOnPos: mainSupportingBlockPos on the ground, else the
        // block 1.0E-5 below the feet.
        let on_pos = v.support.map(|p| [p.x, p.y, p.z]).unwrap_or_else(|| {
            [
                at[0].floor() as i32,
                (v.bounds.min_position().y - f64::from(1.0e-5_f32)).floor() as i32,
                at[2].floor() as i32,
            ]
        });
        let state = self.world.block(on_pos[0], on_pos[1], on_pos[2]);
        let climbable = self.state_is(&self.sculk.tables.climbable, state);
        let travelled = if climbable {
            ((dx * dx + dy * dy + dz * dz).sqrt() * f64::from(0.6f32)) as f32
        } else {
            ((dx * dx + dz * dz).sqrt() * f64::from(0.6f32)) as f32
        };
        let Some(entry) = self.sculk.vehicle_steps.get_mut(&v.id) else {
            return;
        };
        entry.move_dist += travelled;
        let move_dist = entry.move_dist;
        if move_dist <= entry.next_step || self.res.facts().is_air(state) {
            return;
        }
        // A vehicle never swims (`isSwimming`).
        if v.on_ground || climbable || v.on_rails {
            entry.next_step = (move_dist as i32).wrapping_add(1) as f32;
            self.post_game_event_with("minecraft:step", at, |g| {
                g.entity_event_context(v.id, Some(state))
            });
        } else if v.in_water {
            entry.next_step = (move_dist as i32).wrapping_add(1) as f32;
            self.post_game_event_with("minecraft:swim", at, |g| g.entity_event_context(v.id, None));
        }
    }
    /// `LivingEntity.die` with the catalyst's reach: a death event at the
    /// mob's position.
    pub(super) fn sculk_mob_died(&mut self, m: &Mob) {
        let ctx = self.context_of_mob(Some(m), m.id, None);
        self.post_game_event(
            "minecraft:entity_die",
            [m.position.x, m.position.y, m.position.z],
            ctx,
        );
    }
    /// `Entity.kill` for an entity that is no mob (`BlockAttachedEntity.kill`,
    /// `ArmorStand.kill`, `VehicleEntity.destroy`): removed, then
    /// `gameEvent(ENTITY_DIE, attributedTo != null ? attributedTo : this)` at
    /// the entity's position. `by_player`: the player's hit killed it, so the
    /// player is the source. Nonliving self sources have no Who handle;
    /// their listener facts are represented by the default context.
    pub(super) fn entity_killed_event(&mut self, at: [f64; 3], by_player: bool) {
        self.entity_killed_event_by(at, by_player.then_some(super::commands::Target::Player));
    }
    /// `BlockAttachedEntity.kill` / `ArmorStand.kill` with DamageSource.getEntity.
    pub(super) fn entity_killed_event_by(
        &mut self,
        at: [f64; 3],
        source: Option<super::commands::Target>,
    ) {
        self.entity_event_by("minecraft:entity_die", at, source);
    }
    /// `Entity.gameEvent(event, attributedTo)` at `at`, attributed to `source`
    /// (a LAN guest posts as that player), else to the entity itself.
    pub(super) fn entity_event_by(
        &mut self,
        event: &'static str,
        at: [f64; 3],
        source: Option<super::commands::Target>,
    ) {
        use super::commands::Target;
        if let Some(Target::Guest(conn)) = source {
            if self.lan_acting == Some(conn) {
                let ctx = self.player_context(None);
                self.post_game_event(event, at, ctx);
                return;
            }
            let posted = self
                .as_guest(conn, |g| {
                    let ctx = g.player_context(None);
                    g.post_game_event(event, at, ctx);
                })
                .is_some();
            if posted {
                return;
            }
        }
        let who = match source {
            Some(Target::Player) => Some(Who::Player),
            Some(Target::Mob(id)) => Some(Who::Mob(id)),
            _ => None,
        };
        let mut ctx = self.who_context(who, None);
        // A stand is living, but Warden.canTargetEntity explicitly excludes it.
        ctx.living |= matches!(source, Some(Target::Stand(_)));
        self.post_game_event(event, at, ctx);
    }
}

/// `Bee.isFlapping` (flying, every other tick) and `Bat.isFlapping`
/// (awake, every tenth tick). Bird distance thresholds run in mob movement.
fn flaps(species: Species, resting: bool, on_ground: bool, age: u32) -> bool {
    match species {
        Species::Bee => !on_ground && age.is_multiple_of(2),
        Species::Bat => !resting && age.is_multiple_of(10),
        _ => false,
    }
}

fn event_cause(
    source: Option<EventSource>,
    acting_player: Option<u32>,
    named_player: Option<u32>,
) -> Option<u32> {
    match source {
        // The acting player while a turn runs; else the player the context
        // names by UUID (a guest outside any turn).
        Some(EventSource::Player) => acting_player.or(named_player),
        Some(EventSource::Mob(id) | EventSource::Entity(id)) => Some(id),
        None => None,
    }
}
