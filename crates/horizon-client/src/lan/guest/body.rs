//! Guest body state, movement ticks, pose/dimensions, reach checks, and menu slots.
use super::*;

impl SavedBody {
    /// The body state of `motion`, to save.
    pub fn of(motion: &PlayerMotion) -> Self {
        let v = motion.velocity;
        Self {
            fire_ticks: motion.fire_ticks,
            air: motion.air,
            fall_distance: motion.fall_distance,
            velocity: [v.x, v.y, v.z],
            food_exhaustion: motion.health.food.exhaustion,
            food_tick_timer: motion.health.food.timer,
            hurt_time: motion.health.hurt.hurt_time,
            ticks_frozen: motion.ticks_frozen,
            tick_count: motion.health.tick_count,
            no_gravity: motion.no_gravity,
            invulnerable: motion.health.permanently_invulnerable,
            invulnerable_time: motion.health.invulnerable_time,
            impulse: motion.impulse,
            spawn_extra_particles_on_fall: motion.spawn_extra_particles_on_fall,
        }
    }
    /// Put it on a new body.
    pub fn apply(self, motion: &mut PlayerMotion) {
        motion.fire_ticks = self.fire_ticks;
        motion.air = self.air;
        motion.fall_distance = self.fall_distance;
        let [x, y, z] = self.velocity;
        motion.velocity = Vec3::new(x, y, z);
        motion.health.food.exhaustion = self.food_exhaustion;
        motion.health.food.timer = self.food_tick_timer;
        motion.health.hurt.hurt_time = self.hurt_time;
        motion.ticks_frozen = self.ticks_frozen;
        motion.health.tick_count = self.tick_count;
        motion.no_gravity = self.no_gravity;
        motion.health.permanently_invulnerable = self.invulnerable;
        motion.health.invulnerable_time = self.invulnerable_time;
        motion.impulse = self.impulse;
        motion.spawn_extra_particles_on_fall = self.spawn_extra_particles_on_fall;
    }
}

impl Guest {
    /// `Entity.stopRiding`: out of the vehicle it rode.
    pub fn stop_riding(&mut self) {
        (self.vehicle, self.vehicle_good, self.vehicle_first_good) = (None, None, None);
    }
    /// The body remains paired while alive, or until its twentieth death tick.
    pub fn body_present(&self) -> bool {
        self.health > 0.0 || self.death_time < 20
    }
    /// Whether this player's body blocks placing blocks (`EntityGetter.isUnobstructed`):
    /// placed, loaded, participating in simulation, not a spectator, and not yet removed
    /// (a dead player stays in the level until `LivingEntity.tickDeath` removes it at tick 20).
    pub fn blocks_building(&self) -> bool {
        self.participates_in_player_simulation()
            && self.placed
            && self.loaded
            && self.body_present()
            && !self.spectator()
    }
    /// `LivingEntity.tickDeath` for a dead player: true once its body is
    /// removed, 20 ticks after it died (`remove(KILLED)`, whose
    /// `Entity.setRemoved` stops its riding). The body sits in its vehicle
    /// until then.
    pub fn tick_death(&mut self) -> bool {
        self.death_time += 1;
        let removed = self.death_time >= 20;
        if removed {
            self.stop_riding();
        }
        removed
    }
    /// A new player at `at` (`ChunkMap.addEntity`; the tickets start there).
    pub fn place(&mut self, at: [f64; 3]) {
        self.movement.boundary = None;
        (
            self.position,
            self.previous_position,
            self.held_ticket_chunk,
        ) = (at, at, None);
    }
    /// `ServerChunkCache.move` after an accepted move: the tickets follow.
    pub fn accept_move(&mut self, to: [f64; 3]) {
        self.previous_position = self.position;
        (self.position, self.held_ticket_chunk) = (to, None);
    }
    /// `handlePlayerKnownMovement`: a move of its own or of its vehicle was taken, or
    /// (not `received`) taken back.
    pub fn set_known_movement(&mut self, moved: [f64; 3], received: bool) {
        self.known_movement = moved;
        self.movement_this_tick = received;
        self.movement.revision = self.movement.revision.wrapping_add(1);
    }
    /// A client tick ends (`handleClientTickEnd`): what it leaves as the known movement, none
    /// without a move in that tick.
    pub fn end_movement_tick(&mut self) -> TickMovement {
        let received = std::mem::take(&mut self.movement_this_tick);
        TickMovement {
            known: if received {
                self.known_movement
            } else {
                [0.0; 3]
            },
            movements: self.movement.revision,
        }
    }
    /// The known movement of a client tick that `end`ed, unless a move came since.
    pub fn leave_movement_tick(&mut self, end: TickMovement) {
        if end.movements == self.movement.revision {
            self.known_movement = end.known;
        }
    }
    /// The chunk the player's `DistanceManager` tickets are at. Teleporting
    /// does not move them: `ServerChunkCache.move` does, and its callers are an
    /// accepted move or the ack of a teleport (`handlePlayerPositionChange`),
    /// a vehicle or passenger move (`handleMoveVehicle`) and a camera
    /// (`ServerPlayer.setCamera` and its tick), whose chunk is `position`'s.
    pub fn ticket_chunk(&self) -> (i32, i32) {
        self.held_ticket_chunk
            .filter(|_| !self.watching)
            .unwrap_or_else(|| self.chunk())
    }
    /// A camera change or a passenger's move: the tickets follow `position`.
    pub fn release_tickets(&mut self) {
        self.held_ticket_chunk = None;
    }
    pub fn chunk(&self) -> (i32, i32) {
        (
            (self.position[0].floor() as i32) >> 4,
            (self.position[2].floor() as i32) >> 4,
        )
    }
    /// The chunk this player's chunk tracking is centred on (`ChunkMap.move`'s section): a mod's
    /// view centre, else their own chunk.
    pub fn view_chunk(&self) -> (i32, i32) {
        self.view_center.unwrap_or_else(|| self.chunk())
    }
    pub fn creative(&self) -> bool {
        self.game_mode == CREATIVE
    }
    /// ServerGamePacketListenerImpl.hasClientLoaded: not dead (waitingForRespawn) and
    /// loaded, or waited for long enough. Until then the player's actions are ignored.
    pub fn client_loaded(&self) -> bool {
        !self.dead && !self.credits_pending && self.load_timeout == 0
    }
    /// `ServerPlayerGameMode.changeGameModeForPlayer`: the mode left becomes
    /// the previous one; the mode already in use changes nothing.
    pub fn change_game_mode(&mut self, mode: i32) {
        if mode != self.game_mode {
            self.previous_game_mode = Some(self.game_mode);
            self.game_mode = mode;
            // Guest menu validity runs before the next player attribute tick.
            if let Some(body) = self.motion.as_mut() {
                body.update_creative_reach(mode == CREATIVE);
            }
        }
    }
    pub fn spectator(&self) -> bool {
        self.game_mode == SPECTATOR
    }
    /// Whether handlePlayerPositionChange's moved-wrongly check applies (the
    /// spectators and sleepers aside): not in creative, and not in the
    /// server body's `LivingEntity.isInPostImpulseGraceTime` (the 40 ticks
    /// after a wind charge's push, `ServerPlayer.onExplosionHit`, or a mace's
    /// smash).
    pub fn checks_wrong_moves(&self) -> bool {
        !self.creative()
            && !self
                .motion
                .as_ref()
                .is_some_and(|m| m.impulse.is_in_grace_time())
    }
    /// Its client's `minecraft:brand` is Horizon's: it reads the protocol's
    /// extensions, such as a native mod's particle (`Particle::horizon_only`).
    pub fn is_horizon(&self) -> bool {
        self.brand == "horizon"
    }
    /// `updateFallFlying` ends the glide (`glide_end_unsent`: its end reaches the client a tick later).
    pub fn end_glide(&mut self) {
        self.fall_flying = false;
        self.glide_end_unsent = true;
        self.glide_landing = if std::mem::take(&mut self.glide_support) {
            GLIDE_LANDING
        } else {
            0
        };
    }
    /// The pose this player's own data tells its client, where this sender owns it (standing,
    /// crouching, gliding): a glide's pose goes too (vanilla's updatePlayerPose), and one ended this
    /// tick still shows until the next tick's data, which this takes (`glide_end_unsent`). A mod-held
    /// pose (`EntityRef::set_pose` with `hold`) outranks that delay: the marker is consumed, but the
    /// held pose is what the owner and the watchers are both told.
    pub fn own_pose(&mut self) -> Option<Pose> {
        let glide_ended = std::mem::take(&mut self.glide_end_unsent);
        if let Some(m) = &self.motion
            && m.held_pose
        {
            return Some(m.pose);
        }
        let pose = if glide_ended {
            Pose::FallFlying
        } else {
            self.pose()
        };
        matches!(pose, Pose::Standing | Pose::Crouching | Pose::FallFlying).then_some(pose)
    }
    /// `Player.getDesiredPose`: a held pose first, then sleeping, gliding, then
    /// the body's own pose (swimming, crawling, crouching) once its server tick has run.
    pub fn pose(&self) -> Pose {
        if let Some(m) = &self.motion
            && m.held_pose
        {
            return m.pose;
        }
        if self.sleeping {
            Pose::Sleeping
        } else if self.fall_flying {
            Pose::FallFlying
        } else if let Some(m) = &self.motion {
            m.pose
        } else if self.sneaking && !self.abilities.flying {
            Pose::Crouching
        } else {
            Pose::Standing
        }
    }
    /// `Avatar.POSES` for the guest's pose, with its scale attribute: also for
    /// a pose the client has announced (gliding) before the body's own tick
    /// has taken it.
    pub fn dimensions(&self) -> Dimensions {
        let pose = self.pose();
        match &self.motion {
            Some(m) if m.pose == pose => m.dimensions,
            Some(m) => pose.dimensions(m.scale),
            None => pose.dimensions(1.0),
        }
    }
    /// `LivingEntity.tickHeadTurn` for a `ServerPlayer` (`ServerPlayer.doTick`).
    /// `ServerGamePacketListenerImpl.tickPlayer` sets `xo/yo/zo` to the player's
    /// current position right before `doTick`, and `ServerPlayer.canSimulateMovement`
    /// is false, so `xd`/`zd` are zero in `LivingEntity.tick()` and `yBodyRotT`
    /// stays `body_yaw`. The head-relative clamp still runs every tick: body yaw
    /// trails `yaw` within 50 degrees (`15` while blocking,
    /// `Player.getMaxHeadRotationRelativeToBody`).
    pub fn tick_head_turn(&mut self, blocking: bool) {
        let mut head_diff = (self.yaw - self.body_yaw) % 360.0;
        if head_diff >= 180.0 {
            head_diff -= 360.0;
        }
        if head_diff < -180.0 {
            head_diff += 360.0;
        }
        let max_head_rot = if blocking { 15.0 } else { 50.0 };
        if head_diff.abs() > max_head_rot {
            self.body_yaw += head_diff - head_diff.signum() * max_head_rot;
        }
    }

    /// The player's body is replaced (`ServerPlayer.restoreFrom`): the next
    /// one starts from the old one's attributes, all of them when it is the
    /// same player in another level (`restore_all`), only their base values
    /// after a death. The old body, for what else it hands over.
    pub fn new_body(&mut self, restore_all: bool) -> Option<Box<PlayerMotion>> {
        if !restore_all {
            self.body_yaw = 0.0;
            self.carried_hit = None;
            self.carried_ticks = None;
            self.carried_no_gravity = false;
            self.carried_hunger = None;
            self.carried_hurt_time = 0;
            self.death_canceled = false;
            self.death_time = 0;
        }
        self.bursts_after_moves.clear();
        let mut m = self.motion.take()?;
        self.carried_attributes = Some(m.carried_attributes(restore_all));
        if restore_all {
            self.carried_hit = m.health.accepted_hit.take();
            self.carried_ticks = Some(m.health.tick_count);
            self.carried_no_gravity = m.no_gravity;
            self.carried_hunger = Some((m.health.food.exhaustion, m.health.food.timer));
            self.carried_hurt_time = m.health.hurt.hurt_time;
        }
        Some(m)
    }
    /// `ServerPlayer.restoreFrom(old, false)`'s `setHealth(getMaxHealth())`:
    /// the health a player comes back from a death with, the max health of
    /// the base values their next body takes over, before its equipment
    /// modifies it (40 after `/attribute @s minecraft:max_health base set
    /// 40`, not 20).
    pub fn respawn_health(&self, resources: &crate::motion::MotionResources) -> f32 {
        let Ok(mut body) = PlayerMotion::new(resources, Vec3::ZERO) else {
            return 20.0;
        };
        let _ = body.apply_saved_attributes(self.carried_attributes.as_ref());
        body.attribute("minecraft:max_health")
            .map_or(20.0, |max| max as f32)
    }
    /// The largest extent from the feet that the stored body's box (whatever its dimensions: scale, an
    /// `entity_size` listener) or any pose's box at its scale can reach, in blocks: 1.8 for a body of the standing
    /// size, and for a guest without a body.
    pub fn body_extent(&self) -> f64 {
        self.motion.as_ref().map_or(1.8, |m| {
            let d = m.dimensions;
            f64::from(d.height)
                .max(f64::from(d.width) / 2.0)
                .max(1.8 * f64::from(m.scale))
        })
    }
    /// `Entity.getBoundingBox`.
    pub fn bounds(&self) -> Aabb {
        let [x, y, z] = self.position;
        let d = self.dimensions();
        let half = f64::from(d.width) / 2.0;
        Aabb::new(
            Vec3::new(x - half, y, z - half),
            Vec3::new(x + half, y + f64::from(d.height), z + half),
        )
    }
    pub fn eye_height(&self) -> f64 {
        f64::from(self.dimensions().eye_height)
    }
    /// `Player.isWithinBlockInteractionRange(pos, buffer)` for the guest:
    /// reads the live `block_interaction_range` (4.5, 5 in creative, more with `/attribute`).
    pub fn within_block_range(&self, pos: [i32; 3], buffer: f64) -> bool {
        within_block_range(self.eye(), self.block_interaction_range() + buffer, pos)
    }
    /// `Player.isWithinBlockInteractionRange(pos, buffer)`, including any mod
    /// listening to `block_interaction_range`.
    pub fn within_interaction_range(
        &self,
        context: &LoopContext,
        pos: [i32; 3],
        buffer: f64,
    ) -> bool {
        let mut within = self.within_block_range(pos, buffer);
        native_block_interaction_range(
            context,
            self.uuid,
            BlockPos::new(pos[0], pos[1], pos[2]),
            buffer,
            &mut within,
        );
        within
    }
    /// Where the guest's eyes are: its feet raised by its pose's eye height.
    pub fn eye(&self) -> [f64; 3] {
        [
            self.position[0],
            self.position[1] + self.eye_height(),
            self.position[2],
        ]
    }
    /// `Player.isWithinBlockInteractionRange(pos, 1.0)`, which the server
    /// checks a block action against (ServerPlayerGameMode.handleBlockBreakAction,
    /// ServerGamePacketListenerImpl.handleUseItemOn): from the eyes of the
    /// guest's body in its pose (crouching, swimming, gliding), with its
    /// `block_interaction_range` (4.5, 5 in creative, more with `/attribute`),
    /// then any mod listening to `block_interaction_range`.
    pub fn may_reach_block(&self, context: &LoopContext, pos: [i32; 3]) -> bool {
        let eye = self
            .motion
            .as_ref()
            .map_or_else(|| self.eye_height(), |m| f64::from(m.dimensions.eye_height));
        let mut within = within_block_range(
            [self.position[0], self.position[1] + eye, self.position[2]],
            self.block_interaction_range() + 1.0,
            pos,
        );
        native_block_interaction_range(
            context,
            self.uuid,
            BlockPos::new(pos[0], pos[1], pos[2]),
            1.0,
            &mut within,
        );
        within
    }
    /// The inventory menu's 46 slots (ServerPlayer.inventoryMenu): 0 crafting
    /// result, 1..=4 crafting grid, 5..=8 armor, 9..=35 main, 36..=44 hotbar,
    /// 45 off hand. The stack where it lies, for comparing against what the
    /// client was last sent without copying it.
    pub fn menu_slot_ref(&self, slot: usize) -> Option<&ItemStack> {
        match slot {
            0 => self.craft_result.as_ref(),
            1..=4 => self.craft_grid[slot - 1].as_ref(),
            5..=8 => self.armor[slot - 5].as_ref(),
            9..=35 => self.inventory.get(slot).and_then(|s| s.as_ref()),
            36..=44 => self.inventory.get(slot - 36).and_then(|s| s.as_ref()),
            45 => self.offhand.as_ref(),
            _ => None,
        }
    }
    /// [`Self::menu_slot_ref`], copied: the slot's stack as it is now.
    pub fn menu_slot(&self, slot: usize) -> Option<ItemStack> {
        self.menu_slot_ref(slot).cloned()
    }
    /// The open menu's packets told the client every inventory slot: the
    /// inventory menu's own sync has nothing to add. Sent again, it could land
    /// on clicks the client has predicted since.
    pub fn inventory_told(&mut self) {
        for slot in 9..45 {
            self.menu_sent[slot] = self.menu_slot(slot);
        }
    }
    /// The open menu's packets also told the client the armour (5..=8) and
    /// off-hand (45) slots, so the inventory menu's sync has nothing to add.
    pub fn equipment_told(&mut self) {
        for slot in [5, 6, 7, 8, 45] {
            self.menu_sent[slot] = self.menu_slot(slot);
        }
    }
    /// `ServerPlayer.drop(boolean)`: `setRemoteSlot` on the selected hotbar
    /// slot of the open menu (the inventory menu without one) records what the
    /// dropping client already predicted, so the next broadcast sends the slot
    /// again once it changes back (a pickup refilling the stack).
    pub fn told_selected(&mut self) {
        let slot = 36 + self.selected;
        self.menu_sent[slot] = self.menu_slot(slot);
        let told = self.inventory.get(self.selected).cloned().flatten();
        if let Some(m) = self.menu.as_mut() {
            let at = m.size + 27 + self.selected;
            if m.sent.len() <= at {
                m.sent.resize(at + 1, None);
            }
            m.sent[at] = told;
        }
    }
    pub fn set_menu_slot(&mut self, slot: usize, item: Option<ItemStack>) {
        match slot {
            0 => self.craft_result = item,
            1..=4 => self.craft_grid[slot - 1] = item,
            5..=8 => self.armor[slot - 5] = item,
            9..=35 => self.inventory[slot] = item,
            36..=44 => self.inventory[slot - 36] = item,
            45 => self.offhand = item,
            _ => {}
        }
    }
}
