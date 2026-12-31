// Game event contexts and vibration dispatch to sensors, shriekers, wardens, and allays.

impl Game<'_> {
    // ---- contexts ----

    fn state_dampens(&self, state: Option<BlockStateId>) -> bool {
        state.is_some_and(|s| self.state_is(&self.sculk.tables.dampens, s))
    }
    fn current_sculk_player_uuid(&self) -> Option<u128> {
        self.lan_acting_uuid.or_else(|| {
            self.level
                .player_uuid
                .map(horizon_client::lan::playerdata::ints_uuid)
        })
    }

    /// During a guest turn the level still carries the host's UUID.
    pub(super) fn current_staff_vanished(&self) -> bool {
        self.current_sculk_player_uuid()
            .is_some_and(|uuid| self.staff_vanished(uuid))
    }

    /// `GameEvent.Context.of(player, state)`.
    pub(super) fn player_context(&self, state: Option<BlockStateId>) -> Context {
        let (dead, creative) = self
            .player
            .as_ref()
            .map_or((true, true), |p| (p.health.dead_or_dying(), self.creative));
        let hidden = self.lan.as_ref().is_some_and(|host| {
            self.current_sculk_player_uuid()
                .is_some_and(|uuid| host.hub.hidden.contains_key(&uuid))
        });
        Context {
            source: Some(Who::Player.into()),
            owner: None,
            affected_state: state,
            source_uuid: None,
            owner_uuid: None,
            dampening_state: self.state_dampens(state),
            spectator: self.spectator(),
            stepping_carefully: self.keys.held(Action::Sneak),
            dampens: false,
            targetable: !dead && !creative && !self.spectator() && !hidden,
            living: true,
            player: true,
        }
    }
    /// `GameEvent.Context.of(guest, state)`: a server player other than the
    /// window's own, read from its guest record (while it acts, its own turn
    /// swaps it into the player slot and [`Self::player_context`] reads it).
    /// Its UUID is known here, so the context names it as vanilla's does.
    pub(in crate::game) fn guest_player_context(
        &self,
        conn: u32,
        state: Option<BlockStateId>,
    ) -> Option<Context> {
        let g = self.lan.as_ref()?.hub.guest(conn)?;
        let dead = g.dead || g.health <= 0.0;
        let hidden = self
            .lan
            .as_ref()
            .is_some_and(|host| host.hub.hidden.contains_key(&g.uuid));
        Some(Context {
            source: Some(Who::Player.into()),
            owner: None,
            affected_state: state,
            source_uuid: Some(horizon_client::lan::playerdata::uuid_ints(g.uuid)),
            owner_uuid: None,
            dampening_state: self.state_dampens(state),
            spectator: g.spectator(),
            stepping_carefully: g.sneaking,
            dampens: false,
            targetable: !dead && !g.creative() && !g.spectator() && !hidden,
            living: true,
            player: true,
        })
    }
    /// `GameEvent.Context.of(mob, state)`.
    pub(super) fn mob_context(&mut self, id: u32, state: Option<BlockStateId>) -> Context {
        let mob = self.mob_slot(id).map(|i| &self.mobs[i]);
        self.context_of_mob(mob, id, state)
    }
    /// The slot of the first mob with this id, from the slots taken for the
    /// mobs' events while the mob is still there (mobs are only appended
    /// meanwhile), else from the mob index (as a scan finds it).
    fn mob_slot(&mut self, id: u32) -> Option<usize> {
        if let Some(slots) = &self.sculk.mob_slots
            && let Some(&i) = slots.by_id.get(&id)
            && self.mobs.get(i).is_some_and(|m| m.id == id)
        {
            return Some(i);
        }
        self.mob_index.find(&self.mobs, id)
    }
    fn context_of_mob(&self, mob: Option<&Mob>, id: u32, state: Option<BlockStateId>) -> Context {
        Context {
            source: Some(Who::Mob(id).into()),
            owner: None,
            affected_state: state,
            source_uuid: None,
            owner_uuid: None,
            dampening_state: self.state_dampens(state),
            spectator: false,
            stepping_carefully: mob.is_some_and(Mob::stepping_carefully),
            dampens: mob.is_some_and(|m| m.species() == Species::Warden),
            targetable: mob.is_some_and(warden::can_be_targeted),
            living: true,
            // `SculkShriekerBlockEntity.tryGetPlayer`: a player that steers it
            // (`getControllingPassenger`), not any rider.
            player: mob.is_some_and(equine::controlled),
        }
    }
    pub(in crate::game) fn who_context(
        &mut self,
        who: Option<Who>,
        state: Option<BlockStateId>,
    ) -> Context {
        match who {
            Some(Who::Player) => self.player_context(state),
            Some(Who::Mob(id)) => self.mob_context(id, state),
            None => Context {
                affected_state: state,
                dampening_state: self.state_dampens(state),
                ..Context::default()
            },
        }
    }

    /// `Entity.teleport` moves a mob without `Entity.move`: no distance is
    /// walked, so its next step counts from where it landed (#15158,
    /// mob_command_damage_vibration: a `/tp` posted a STEP).
    pub(in crate::game) fn sculk_mob_teleported(&mut self, id: u32, at: Vec3) {
        if let Some(steps) = self.sculk.steps.get_mut(&Who::Mob(id)) {
            steps.last = [at.x, at.y, at.z];
        }
        self.sculk.teleported.insert(id);
    }

    /// `GameEvent.Context.of(entity, state)` for a non-living entity.
    pub(in crate::game) fn entity_event_context(
        &self,
        id: u32,
        state: Option<BlockStateId>,
    ) -> Context {
        let item = self.dropped.iter().find(|item| item.id == id);
        self.non_living_event_context(id, state, item)
    }

    fn non_living_event_context(
        &self,
        id: u32,
        state: Option<BlockStateId>,
        item: Option<&horizon_client::entities::ItemEntity>,
    ) -> Context {
        let dampens = item.is_some_and(|item| {
            world_items!(self)
                .item_tags
                .get("minecraft:dampens_vibrations")
                .is_some_and(|tag| tag.contains(item.stack.item.as_ref()))
        });
        Context {
            source: Some(EventSource::Entity(id)),
            affected_state: state,
            dampening_state: self.state_dampens(state),
            dampens,
            ..Context::default()
        }
    }

    fn event_source_context(
        &mut self,
        source: Option<EventSource>,
        state: Option<BlockStateId>,
    ) -> Context {
        match source {
            Some(EventSource::Entity(id)) => self.entity_event_context(id, state),
            _ => self.who_context(source.and_then(EventSource::actor), state),
        }
    }
    /// `ctx` with `owner` as its projectile's owner (`VibrationInfo`'s
    /// `getProjectileOwner`), which `SculkShriekerBlockEntity.tryGetPlayer`
    /// resolves to the player who shot it.
    fn with_projectile_owner(&self, mut ctx: Context, owner: Option<Who>) -> Context {
        if owner.is_some() {
            ctx.owner = owner;
            ctx.player |= owner == Some(Who::Player) || self.rides_player(owner);
        }
        ctx
    }
    /// `LivingEntity.onEquipItem`'s game event for a mob: EQUIP when the new
    /// stack is equippable in that slot, UNEQUIP when the slot is emptied.
    pub(super) fn mob_equip_event(&mut self, id: u32, at: [f64; 3], equip: bool) {
        let event = if equip {
            "minecraft:equip"
        } else {
            "minecraft:unequip"
        };
        let ctx = self.who_context(Some(Who::Mob(id)), None);
        self.post_game_event(event, at, ctx);
    }

    // ---- posting ----

    /// `Level.gameEvent`: tell the listeners within reach.
    pub(in crate::game) fn post_game_event(
        &mut self,
        event: &'static str,
        pos: [f64; 3],
        ctx: Context,
    ) {
        #[cfg(test)]
        TEST_POSTED_EVENTS.with(|events| {
            if let Some(events) = events.borrow_mut().as_mut() {
                events.push((event, pos, ctx.source.and_then(|source| source.actor())));
            }
        });
        #[cfg(test)]
        super::item_use::interact_vibration_tests::record_event(
            event,
            pos,
            ctx.source.and_then(|source| source.actor()),
        );
        self.post_game_event_with(event, pos, |_| ctx);
    }
    /// [`Self::post_game_event`] with the context worked out only when some
    /// listener may hear the event (`GameEventDispatcher.post` visits only the
    /// listeners registered in the sections around it): most of a server's
    /// mobs are near none. A subscribed mod hook still hears every event first.
    fn post_game_event_with(
        &mut self,
        event: &'static str,
        pos: [f64; 3],
        mut make_ctx: impl FnMut(&mut Self) -> Context,
    ) {
        super::dispense_fixture::record(|| {
            format!(
                "G {},{},{} {event}",
                pos[0].floor() as i32,
                pos[1].floor() as i32,
                pos[2].floor() as i32
            )
        });
        if self.remote.is_some() {
            return;
        }
        let ctx = if mod_api::__private::listened(mod_api::HookId::VanillaGameEvent) {
            let ctx = make_ctx(self);
            // A player source outside any guest's turn (a guest boat
            // driver's splash on the common server tick) names its guest by
            // UUID in the context: the hook's cause is that guest.
            let named_player = match ctx.source {
                Some(EventSource::Player) => ctx
                    .source_uuid
                    .and_then(|uuid| self.guest_entity_by_uuid(uuid)),
                _ => None,
            };
            let cause = event_cause(ctx.source, self.lan_acting_entity, named_player);
            let mut cancel = false;
            self.native_vanilla_game_event(
                self.dim.id(),
                event,
                pos,
                cause,
                ctx.affected_state,
                &mut cancel,
            );
            if cancel {
                return;
            }
            Some(ctx)
        } else {
            None
        };
        if !self.sculk.tables.built {
            return;
        }
        let at = block_of(pos);
        let radius = sculk::notification_radius(event).min(16);
        let near = self.sculk_listeners_near(at, radius);
        // The wardens and allays that may hear it, in the mobs' order, while
        // the slots taken for the mobs' events hold; else every mob is asked.
        let mobs = self.sculk.mob_slots.as_ref().and_then(|s| {
            let mut near = Vec::new();
            for &(i, id) in &s.listeners {
                let mob = self.mobs.get(i)?;
                if mob.id != id {
                    return None;
                }
                // A mod's game-event listener may have moved it since the slots were taken.
                let from = [mob.position.x, mob.position.y, mob.position.z];
                let d = dist_sqr_f(from, pos);
                if d.is_nan() || d <= LISTENING_MOB_REACH * LISTENING_MOB_REACH {
                    near.push(i);
                }
            }
            (s.next_entity == self.next_entity).then_some(near)
        });
        // Outside the mobs' turn the index may already know there are no
        // listeners. Avoid resolving every falling entity's UUID then too.
        // The mod hook above still gets the event before this check.
        if near.is_empty()
            && mobs.as_ref().map_or_else(
                || {
                    self.mobs.is_empty()
                        || self.sculk.listeners_of == Some(self.mobs.stamp())
                            && self.sculk.listeners.is_empty()
                },
                Vec::is_empty,
            )
        {
            return;
        }
        let ctx = ctx.unwrap_or_else(|| make_ctx(self));
        // Keep tracking motion through vanish so revealing a stationary player
        // cannot replay a landing or step from their last visible position.
        if ctx.source == Some(EventSource::Player)
            && matches!(
                event,
                "minecraft:step"
                    | "minecraft:swim"
                    | "minecraft:splash"
                    | "minecraft:hit_ground"
                    | "minecraft:bounce"
                    | "minecraft:elytra_glide"
                    | "minecraft:entity_mount"
                    | "minecraft:entity_dismount"
            )
            && ctx
                .source_uuid
                .map(horizon_client::lan::playerdata::ints_uuid)
                .or_else(|| self.current_sculk_player_uuid())
                .is_some_and(|uuid| self.staff_vanished(uuid))
        {
            return;
        }
        let ctx = self.with_vibration_uuids(ctx);
        for key in near {
            self.sculk_listen(key, event, pos, &ctx);
        }
        match mobs {
            Some(mobs) => {
                for i in mobs {
                    self.mob_listen(i, event, pos, &ctx);
                }
            }
            None => {
                let stamp = self.mobs.stamp();
                let slots = self.listener_slots(stamp);
                for &i in &slots {
                    if (i as usize) < self.mobs.len() {
                        self.mob_listen(i as usize, event, pos, &ctx);
                    }
                }
                self.sculk.listeners = slots;
                self.sculk.listeners_of = Some(stamp);
            }
        }
    }
    /// The slots of the wardens and allays (the mobs that hear game events),
    /// in list order, for an event posted outside the mobs' own events. A walk
    /// over the list misses the cache once per mob, and a busy server posts
    /// hundreds of such events a tick: one walk serves until the list is next
    /// written to ([`ListStamp`]).
    fn listener_slots(&mut self, stamp: ListStamp) -> Vec<u32> {
        let mut slots = std::mem::take(&mut self.sculk.listeners);
        // Taken: an event a listener posts while it hears this one finds none
        // and walks the list itself.
        if self.sculk.listeners_of.take() != Some(stamp) {
            slots.clear();
            slots.extend(
                self.mobs
                    .iter()
                    .enumerate()
                    .filter(|(_, m)| matches!(m.species(), Species::Warden | Species::Allay))
                    .map(|(i, _)| i as u32),
            );
        }
        slots
    }
    /// The context with the saved identities of its source and owner, as
    /// `VibrationInfo`'s constructor takes them from the entities when the
    /// event is heard. Only what the context already names is filled.
    fn with_vibration_uuids(&self, mut ctx: Context) -> Context {
        if ctx.source_uuid.is_none() {
            ctx.source_uuid = self.vibration_uuid(ctx.source.and_then(|source| source.actor()));
        }
        if ctx.owner_uuid.is_none() {
            ctx.owner_uuid = self.vibration_uuid(ctx.owner);
        }
        ctx
    }
    /// The saved UUID of a vibration's mob through the save layer's
    /// `save_who_uuid`, and a served player's own in their turn, which tells
    /// the shrieker whose tracker to warn (`shriek_player`). The game's own
    /// player stays `None`.
    fn vibration_uuid(&self, who: Option<Who>) -> Option<[i32; 4]> {
        match who {
            Some(who @ Who::Mob(_)) => self.save_who_uuid(who),
            Some(Who::Player) => self
                .current_sculk_player_uuid()
                .map(horizon_client::lan::playerdata::uuid_ints),
            None => None,
        }
    }
    /// The mob at `index` hears a game event, if it is a warden or an allay.
    fn mob_listen(&mut self, index: usize, event: &'static str, pos: [f64; 3], ctx: &Context) {
        if self.mobs[index].species() == Species::Warden && self.mobs[index].alive() {
            self.warden_listen(index, event, pos, ctx);
        }
        if self.mobs[index].species() == Species::Allay && self.mobs[index].alive() {
            self.allay_listen(index, event, pos, ctx);
            // Allay.JukeboxListener, its own listener beside the vibrations'.
            let playing = match event {
                "minecraft:jukebox_play" => Some(true),
                "minecraft:jukebox_stop_play" => Some(false),
                _ => None,
            };
            let m = &mut self.mobs[index];
            if let Some(playing) = playing
                && allay::hears_jukebox(m, pos)
            {
                let at = pos.map(|v| v.floor() as i32);
                allay::set_jukebox_playing(m, at, playing);
            }
        }
    }
    /// A game event at a block (`Level.gameEvent(source, event, pos)`).
    pub(super) fn post_block_game_event(
        &mut self,
        event: &'static str,
        pos: [i32; 3],
        who: Option<Who>,
        state: Option<BlockStateId>,
    ) {
        let ctx = self.who_context(who, state);
        self.post_game_event(event, center((pos[0], pos[1], pos[2])), ctx);
    }
    /// `LivingEntity.actuallyHurt`'s damage vibration, heard as the hit lands;
    /// the end-of-tick scan then knows this hit was posted.
    pub(super) fn mob_damage_event(&mut self, id: u32) {
        if let Some(count) = self
            .mob_index
            .get(&self.mobs, id)
            .map(|m| m.combat.damage_count())
        {
            self.sculk.damaged.insert(id, count);
        }
        self.post_entity_event("minecraft:entity_damage", Who::Mob(id));
    }
    /// A game event of an entity at its position.
    pub(super) fn post_entity_event(&mut self, event: &'static str, who: Who) {
        let at = match who {
            Who::Player => self
                .player
                .as_ref()
                .map(|p| [p.position.x, p.position.y, p.position.z]),
            Who::Mob(id) => self.mob_slot(id).map(|i| {
                let p = self.mobs[i].position;
                [p.x, p.y, p.z]
            }),
        };
        if let Some(at) = at {
            self.post_game_event_with(event, at, |g| g.who_context(Some(who), None));
        }
    }
    /// `Entity.gameEvent` of the ender dragon, a living entity kept outside
    /// `mobs`: `GameEvent.Context.of(dragon)` with no block state.
    pub(in crate::game) fn post_dragon_event(
        &mut self,
        event: &'static str,
        id: u32,
        at: [f64; 3],
    ) {
        let ctx = Context {
            source: Some(EventSource::Entity(id)),
            living: true,
            ..Context::default()
        };
        self.post_game_event(event, at, ctx);
    }
    /// `LevelEvent::GameEvent` from the block behaviour library. The acting player is its
    /// source unless vanilla posts it with none: a lever-powered note block's
    /// `NoteBlock.neighborChanged` plays `playNote(null, …)`, so a shrieker doesn't
    /// shriek and a warden gains no anger (#20789).
    pub(super) fn sculk_level_event(
        &mut self,
        pos: BlockPos,
        event: &'static str,
        state: Option<BlockStateId>,
        sourceless: bool,
    ) {
        let source = if sourceless { None } else { self.sculk.actor };
        match source {
            // A non-living cause (an item or projectile a mod named as breaker)
            // keeps its full entity source, as `post_contextual_game_event` posts it.
            Some(EventSource::Entity(id)) => {
                let ctx = self.entity_event_context(id, state);
                self.post_game_event(event, center((pos.x, pos.y, pos.z)), ctx);
            }
            living => self.post_block_game_event(
                event,
                [pos.x, pos.y, pos.z],
                living.and_then(EventSource::actor),
                state,
            ),
        }
    }

    fn occluded(&self, origin: [f64; 3], dest: [f64; 3]) -> bool {
        sculk::is_occluded(origin, dest, |p| {
            self.state_is(&self.sculk.tables.occludes, self.world.block(p.x, p.y, p.z))
        })
    }
    fn vibration_event(
        &self,
        listener: sculk::Listener,
        event: &'static str,
    ) -> sculk::VibrationEvent {
        listener.bind(
            event,
            self.world_tables
                .as_ref()
                .and_then(|tables| tables.pack_tags.get("game_event")),
        )
    }
    /// `VibrationSystem.Listener.handleGameEvent` for a sculk block.
    /// A tag match still has to pass `SculkSensorBlockEntity.VibrationUser.canReceiveVibration`
    /// (own placement, frequency and sensor state).
    fn sculk_listen(
        &mut self,
        key: (i32, i32, i32),
        event: &'static str,
        pos: [f64; 3],
        ctx: &Context,
    ) {
        let Some(entity) = self.sculk_entity(key) else {
            let stored = self.world.block_entities.stored(key);
            self.sculk.index.remove(&stored);
            return;
        };
        let (kind, radius, busy) = (
            entity.kind,
            entity.listener_radius(),
            entity.vibration.current.is_some(),
        );
        if kind == SculkKind::Catalyst || busy {
            return;
        }
        let source_block = block_of(pos);
        if dist_sqr(source_block, key) > i64::from(radius * radius) {
            return;
        }
        let listener = match kind {
            SculkKind::Shrieker => sculk::Listener::Shrieker,
            _ => sculk::Listener::Sensor,
        };
        let vibration = self.vibration_event(listener, event);
        // VibrationSystem.User.isValidVibration: a player sneaking past a
        // sensor, whose step it ignores, is AVOID_VIBRATION (sensors only;
        // a shrieker cannot trigger it).
        if matches!(listener, sculk::Listener::Sensor) && vibration.avoided(ctx) {
            self.trigger_player("minecraft:avoid_vibration");
        }
        if !vibration.valid(ctx) {
            return;
        }
        let state = self.world.block(key.0, key.1, key.2);
        let can_receive = match kind {
            SculkKind::Sensor | SculkKind::Calibrated => {
                // The sensor does not hear its own placement or removal.
                let own = source_block == [key.0, key.1, key.2]
                    && matches!(event, "minecraft:block_destroy" | "minecraft:block_place");
                let frequency = self.mob_maps().vibration_frequency(event);
                let calibrated_out = kind == SculkKind::Calibrated && {
                    let back = self.calibrated_signal(key);
                    back != 0 && frequency != back
                };
                !own && !calibrated_out
                    && frequency != 0
                    && self.res.behaviours().sculk_sensor_can_activate(state)
            }
            SculkKind::Shrieker => !self.shrieker_shrieking(state) && ctx.player,
            SculkKind::Catalyst => false,
        };
        if !can_receive {
            return;
        }
        let dest = center(key);
        if self.occluded(pos, dest) {
            return;
        }
        let distance = {
            let d = [pos[0] - dest[0], pos[1] - dest[1], pos[2] - dest[2]];
            (d[0] * d[0] + d[1] * d[1] + d[2] * d[2]).sqrt() as f32
        };
        let time = self.world.game_time;
        // Kept in the listener's stored frame, where it is received: heard through an alias, the
        // source moves by the same whole chunks the listener does.
        let stored = self.world.block_entities.stored(key);
        let pos = [
            pos[0] + f64::from(stored.0 - key.0),
            pos[1],
            pos[2] + f64::from(stored.2 - key.2),
        ];
        if let Some(entity) = self.sculk_entity(key) {
            entity.vibration.schedule(
                Info {
                    event,
                    distance,
                    pos,
                    source: ctx.source,
                    owner: ctx.owner,
                    source_uuid: ctx.source_uuid,
                    owner_uuid: ctx.owner_uuid,
                },
                time,
            );
        }
    }
    fn calibrated_signal(&mut self, key: (i32, i32, i32)) -> i32 {
        let pos = BlockPos::new(key.0, key.1, key.2);
        let mut value = 0;
        self.with_level(|b, level, ticks| {
            value = b.calibrated_back_signal(level, ticks, pos);
        });
        value
    }
    fn shrieker_shrieking(&self, state: BlockStateId) -> bool {
        self.state_property(state, "shrieking") == Some("true")
    }
    fn state_property(&self, state: BlockStateId, key: &str) -> Option<&str> {
        self.pack
            .assets
            .registry
            .state(state)
            .and_then(|s| s.properties.get(key))
            .map(String::as_str)
    }

    /// `Warden.VibrationUser`: accept a vibration for the warden at `index`.
    fn warden_listen(&mut self, index: usize, event: &'static str, pos: [f64; 3], ctx: &Context) {
        // Warden.VibrationUser.canReceiveVibration: ignore a vibration whose
        // source block is outside the world border.
        let src = [pos[0].floor() as i32, pos[2].floor() as i32];
        if !self
            .border
            .geometry()
            .is_within_bounds(f64::from(src[0]), f64::from(src[1]), 0.0)
        {
            return;
        }
        let now = self.world.game_time;
        // `Warden.canTargetEntity` on the source: its box within the border
        // (an armor stand has no player or mob actor, so it is refused in
        // `heard_by` itself).
        let geometry = self.border.geometry();
        let source_in_border = match ctx.source.and_then(|s| s.actor()) {
            Some(Who::Player) => self
                .player
                .as_ref()
                .is_some_and(|p| warden_brain::box_within_border(Some(geometry), p.bounds())),
            // A mob out of the list (an exploding creeper) has no box to
            // look up here: `explode_event` already applied this border
            // half to the carried bounds, in the `targetable` it restored.
            Some(Who::Mob(id)) => self
                .mobs
                .iter()
                .find(|m| m.id == id)
                .is_none_or(|m| warden_brain::box_within_border(Some(geometry), m.bounds())),
            None => true,
        };
        let ctx = warden_brain::heard_by(
            *ctx,
            &self.mob_teams(),
            self.mobs[index].id,
            source_in_border,
        );
        let (occludes, world) = (&self.sculk.tables.occludes, &self.world);
        let vibration = self.vibration_event(sculk::Listener::Warden, event);
        let avoided = warden::listen(
            &mut self.mobs[index],
            now,
            vibration,
            pos,
            &ctx,
            Some(geometry),
            |a, b| {
                sculk::is_occluded(a, b, |p| {
                    let state = world.block(p.x, p.y, p.z);
                    occludes.get(state.0 as usize).copied().unwrap_or(false)
                })
            },
        );
        if avoided {
            self.trigger_player("minecraft:avoid_vibration");
        }
    }

    /// `VibrationSystem.Listener.handleGameEvent` for the allay at `index`
    /// (`Allay.VibrationUser`).
    fn allay_listen(&mut self, index: usize, event: &'static str, pos: [f64; 3], ctx: &Context) {
        let now = self.world.game_time;
        let (occludes, world) = (&self.sculk.tables.occludes, &self.world);
        let dimension = self.dim.id();
        let vibration = self.vibration_event(sculk::Listener::Allay, event);
        allay::listen(
            &mut self.mobs[index],
            now,
            vibration,
            pos,
            ctx,
            dimension,
            |a, b| {
                sculk::is_occluded(a, b, |p| {
                    let state = world.block(p.x, p.y, p.z);
                    occludes.get(state.0 as usize).copied().unwrap_or(false)
                })
            },
        );
    }
}
