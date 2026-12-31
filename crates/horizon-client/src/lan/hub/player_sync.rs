// Included in lan/hub.rs to preserve its existing module scope.
// Entity/player tracking, metadata/equipment encoding, particles, and per-tick player state synchronization.

/// `LivingEntity.DATA_ARROW_COUNT_ID` (12) and `DATA_STINGER_COUNT_ID` (13):
/// the counts of what is stuck in a player or a mob, 0 by default. `meta`
/// gets the counts that are set and `defaults` both, so one back at zero is
/// sent as the default.
pub fn stuck_meta(
    meta: &mut Vec<(u8, i32, Value)>,
    defaults: &mut Vec<(u8, i32, Value)>,
    (arrows, stingers): (i32, i32),
) {
    for (index, count) in [(12, arrows), (13, stingers)] {
        if count != 0 {
            meta.push((index, serializer::INT, Value::Int(count)));
        }
        defaults.push((index, serializer::INT, Value::Int(0)));
    }
}

pub(super) fn frozen_meta(state: &mut EntityState, ticks: i32) {
    if ticks != 0 {
        state.meta.push((7, serializer::INT, Value::Int(ticks)));
    }
    state.defaults.push((7, serializer::INT, Value::Int(0)));
}

/// The most entity data entries a player's tracked state holds besides its effects'
/// (`player_state`'s 7, then the stuck arrows and stingers, frozen ticks and the two shoulders),
/// and the most defaults (`player_state`'s 4, then those of the same).
pub(super) const PLAYER_META_ENTRIES: usize = 12;

pub(super) const PLAYER_META_DEFAULTS: usize = 9;

/// `Player.DATA_SHOULDER_PARROT_LEFT` (19) and `_RIGHT` (20), an
/// `OptionalInt`: 0 for none, else the parrot variant's id plus one.
pub(super) fn shoulder_meta(state: &mut EntityState, shoulders: [Option<i32>; 2]) {
    for (index, variant) in [(19, shoulders[0]), (20, shoulders[1])] {
        if let Some(v) = variant {
            state.meta.push((
                index,
                serializer::OPTIONAL_UNSIGNED_INT,
                Value::Id(encode_optional_unsigned_int(Some(v))),
            ));
        }
        state
            .defaults
            .push((index, serializer::OPTIONAL_UNSIGNED_INT, Value::Id(0)));
    }
}

/// The shoulder parrot slots that differ from what the player's client was
/// last sent, as entity data: 0 for none, else the variant's id plus one.
pub(super) fn shoulder_changes(
    now: [Option<i32>; 2],
    sent: [Option<i32>; 2],
) -> Vec<(u8, i32, Value)> {
    (19..)
        .zip(now.into_iter().zip(sent))
        .filter(|(_, (now, sent))| now != sent)
        .map(|(index, (now, _))| {
            let id = encode_optional_unsigned_int(now);
            (index, serializer::OPTIONAL_UNSIGNED_INT, Value::Id(id))
        })
        .collect()
}

/// What the others see of a guest's body, from its server-side state.
pub fn guest_body(g: &Guest) -> BodyFlags {
    let m = g.motion.as_deref();
    BodyFlags {
        gliding: g.fall_flying || g.glide_end_unsent,
        swimming: m.is_some_and(|m| m.swimming),
        crawling: m.is_some_and(|m| m.pose == crate::pose::Pose::Swimming && !m.swimming),
        crouching: m.is_some_and(|m| m.pose == crate::pose::Pose::Crouching),
        spin_attack: m.is_some_and(|m| m.auto_spin_attack_ticks > 0),
        held_pose: m.filter(|m| m.held_pose).map(|m| m.pose),
        on_fire: m.is_some_and(|m| m.fire_ticks > 0),
        // ServerPlayer.updateInvisibilityStatus: a spectator is always invisible.
        invisible: g.effects.get("invisibility").is_some() || g.spectator(),
        glowing: g.effects.get("glowing").is_some(),
    }
}

/// Entity.DATA_SHARED_FLAGS_ID of a player: on fire 0x01, crouching 0x02,
/// sprinting 0x08, swimming 0x10, invisible 0x20, glowing 0x40, gliding 0x80.
pub(super) fn shared_flags(sneaking: bool, sprinting: bool, body: &BodyFlags) -> i8 {
    let mut shared = 0i8;
    if body.on_fire {
        shared |= 0x01;
    }
    if sneaking {
        shared |= 0x02;
    }
    if sprinting {
        shared |= 0x08;
    }
    if body.swimming {
        shared |= 0x10;
    }
    if body.invisible {
        shared |= 0x20;
    }
    if body.glowing {
        shared |= 0x40;
    }
    if body.gliding {
        shared |= -128;
    }
    shared
}

/// The source in wire slot order: hands, armor feet..head, body, saddle.
pub(super) fn equipment_source(g: &Guest, index: usize) -> Option<&ItemStack> {
    match index {
        0 => g.inventory.get(g.selected)?.as_ref(),
        1 => g.offhand.as_ref(),
        2..=5 => g.armor[5 - index].as_ref(),
        6 => g.equipment[horizon_items::equipment::BODY].as_ref(),
        7 => g.equipment[horizon_items::equipment::SADDLE].as_ref(),
        _ => None,
    }
}

impl Hub {
    // ---- entities ------------------------------------------------------

    /// `ParticleTypes.STREAM_CODEC`'s value for `options`: the type's
    /// network id and the data it carries (`state` for the block particles).
    /// None for a particle whose data isn't sent from here (items).
    pub fn particle(
        &self,
        options: &crate::particles::ParticleOptions,
        state: Option<horizon_world::registry::BlockStateId>,
    ) -> Option<Particle> {
        use crate::particles::ParticleType as T;
        // A native mod's own type: no registry id, so the sentinel and the name.
        if let Some(name) = &options.mod_particle {
            return Some(Particle {
                id: horizon_protocol::entity_data::MOD_PARTICLE_ID,
                data: Some(ParticleData::Mod(name.to_string())),
            });
        }
        let name = format!("minecraft:{}", options.ty.name());
        let id = self.registry_id("minecraft:particle_type", &name)?;
        // The options' RGB as an RGB colour (`ARGB.colorFromFloat` without alpha).
        let rgb_int = |c: [f32; 3]| {
            let b = |v: f32| ((v.clamp(0.0, 1.0) * 255.0).round() as i32) & 255;
            (b(c[0]) << 16) | (b(c[1]) << 8) | b(c[2])
        };
        let c = options.color;
        let rgb = rgb_int([c[0], c[1], c[2]]);
        let data = match options.ty {
            T::Block | T::BlockMarker | T::FallingDust | T::DustPillar | T::BlockCrumble => {
                Some(ParticleData::State(state?.0 as i32))
            }
            T::Dust => Some(ParticleData::ColorScale(rgb, options.scale)),
            T::DustColorTransition => Some(ParticleData::ColorScale2(
                rgb,
                rgb_int(options.to_color),
                options.scale,
            )),
            T::Effect | T::InstantEffect => Some(ParticleData::ColorPower(rgb, options.scale)),
            T::EntityEffect | T::TintedLeaves | T::Flash => Some(ParticleData::Color(
                (((c[3].clamp(0.0, 1.0) * 255.0).round() as i32) << 24) | rgb,
            )),
            T::DragonBreath | T::SculkCharge | T::BubbleColumnUp | T::CurrentDown => {
                Some(ParticleData::Scalar(options.scale))
            }
            T::Shriek => Some(ParticleData::Delay(options.scale as i32)),
            T::Geyser | T::GeyserPlume => Some(ParticleData::Geyser(options.geyser?.0)),
            T::GeyserBase | T::GeyserPoof => {
                let (water_blocks, burst_impulse_base) = options.geyser?;
                Some(ParticleData::GeyserBase(water_blocks, burst_impulse_base))
            }
            T::Vibration => {
                use horizon_protocol::entity_data::PositionSource as NetworkPositionSource;
                use mod_api::client::particles::PositionSource;
                let (source, _, ticks) = options.vibration.as_ref()?;
                let source = match source {
                    PositionSource::Block(pos) => NetworkPositionSource::Block(*pos),
                    PositionSource::Entity { id, y_offset } => NetworkPositionSource::Entity {
                        id: *id,
                        y_offset: *y_offset,
                    },
                    _ => return None,
                };
                Some(ParticleData::Vibration {
                    source,
                    ticks: *ticks,
                })
            }
            T::Item => return item_particles::encode(self, id, options),
            // `TrailParticleOption(target, color, duration)`.
            T::Trail => {
                let (target, duration) = options.trail?;
                Some(ParticleData::Trail(target, rgb, duration))
            }
            _ => None,
        };
        Some(Particle { id, data })
    }
    /// `LivingEntity.updateSynchronizedMobEffectParticles`: DATA_EFFECT_PARTICLES
    /// (10) and DATA_EFFECT_AMBIENCE_ID (11) for an entity with `effects`.
    /// Nothing for an entity without effects (`removeEffectParticles`).
    pub fn effect_meta(
        &self,
        effects: impl IntoIterator<Item = crate::effects::ShownEffect>,
    ) -> Vec<(u8, i32, Value)> {
        let mut effects = effects.into_iter().peekable();
        if effects.peek().is_none() {
            return Vec::new();
        }
        let (particles, ambient) = crate::effects::effect_particles(effects);
        self.particle_meta(&particles, ambient)
    }
    pub(super) fn effect_meta_into(
        &self,
        effects: impl IntoIterator<Item = crate::effects::ShownEffect>,
        meta: &mut Vec<(u8, i32, Value)>,
    ) {
        let mut effects = effects.into_iter().peekable();
        if effects.peek().is_none() {
            return;
        }
        let (particles, ambient) = crate::effects::effect_particles(effects);
        self.particle_meta_into(&particles, ambient, meta);
    }
    /// The synchronized registry tables, available to helper threads.
    pub fn sync_data(&self) -> &SyncData {
        &self.sync
    }
    /// The stonecutter table `player`'s menu numbers its buttons by
    /// ([`stonecutter_table`]).
    pub fn stonecutter_table(
        &self,
        player: u128,
    ) -> Option<&std::sync::Arc<[crate::stations::Stonecutting]>> {
        stonecutter_table(self.singleplayer_owner, player, &self.sync)
    }
    /// DATA_EFFECT_PARTICLES and DATA_EFFECT_AMBIENCE_ID for `particles` and
    /// `ambient`, each left out at its default.
    pub fn particle_meta(
        &self,
        particles: &[crate::particles::ParticleOptions],
        ambient: bool,
    ) -> Vec<(u8, i32, Value)> {
        let particles: Vec<_> = (particles.iter())
            .filter_map(|p| self.particle(p, None))
            .collect();
        let mut meta = Vec::new();
        if !particles.is_empty() {
            meta.push((10, serializer::PARTICLES, Value::Particles(particles)));
        }
        if ambient {
            meta.push((11, serializer::BOOLEAN, Value::Bool(true)));
        }
        meta
    }
    pub(super) fn particle_meta_into(
        &self,
        particles: &[crate::particles::ParticleOptions],
        ambient: bool,
        meta: &mut Vec<(u8, i32, Value)>,
    ) {
        let particles: Vec<_> = particles
            .iter()
            .filter_map(|p| self.particle(p, None))
            .collect();
        if !particles.is_empty() {
            meta.push((10, serializer::PARTICLES, Value::Particles(particles)));
        }
        if ambient {
            meta.push((11, serializer::BOOLEAN, Value::Bool(true)));
        }
    }
    /// A player's DATA_EFFECT_PARTICLES and DATA_EFFECT_AMBIENCE_ID: vanilla's,
    /// or while a native mod listens to `effect_particle_modification`
    /// (`modified`) what the mods made of them. The game asks the mods when
    /// the effects change; until it has, the last answer goes out (nothing
    /// before the first), as vanilla's synched data keeps its last value.
    pub fn player_effect_meta(&self, g: &Guest, modified: bool) -> Vec<(u8, i32, Value)> {
        if modified {
            (g.modified_effect_particles.as_ref())
                .map(|m| m.meta.clone())
                .unwrap_or_default()
        } else {
            self.effect_meta(g.effects.list.iter().map(EffectInstance::shown))
        }
    }
    pub(super) fn player_effect_meta_append(
        &self,
        g: &Guest,
        modified: bool,
        meta: &mut Vec<(u8, i32, Value)>,
    ) {
        if modified {
            if let Some(m) = g.modified_effect_particles.as_ref() {
                meta.extend(m.meta.iter().cloned());
            }
        } else {
            self.effect_meta_into(g.effects.list.iter().map(EffectInstance::shown), meta);
        }
    }
    #[allow(dead_code)]
    pub(super) fn player_state(
        &self,
        id: i32,
        uuid: u128,
        position: [f64; 3],
        rot: (f32, f32, f32),
        on_ground: bool,
        flags: (bool, bool, bool),
        body: BodyFlags,
        living_flags: i8,
        bed: Option<[i32; 3]>,
        skin: u8,
        main_hand: i32,
        health: f32,
        equipment: Vec<(u8, Option<horizon_protocol::item::Stack>)>,
        attributes: Vec<play::AttributeSnapshot>,
        effect_meta: Vec<(u8, i32, Value)>,
    ) -> EntityState {
        let (sneaking, sprinting, sleeping) = flags;
        let shared = shared_flags(sneaking, sprinting, &body);
        // Player.getDesiredPose (and updatePlayerPose's crawl): held pose first,
        // then sleeping, swimming, gliding, Riptide's spin, crouching.
        let pose = if let Some(held) = body.held_pose {
            held.id()
        } else if sleeping {
            2
        } else if body.swimming || body.crawling {
            3
        } else if body.gliding {
            1
        } else if body.spin_attack {
            4
        } else if sneaking || body.crouching {
            5
        } else {
            0
        };
        // Sized for every entry this and the callers (`stuck_meta`, `frozen_meta`, `shoulder_meta`)
        // add: built for every player every tick, it is not grown on the way.
        let mut meta = Vec::with_capacity(PLAYER_META_ENTRIES + effect_meta.len());
        if shared != 0 {
            meta.push((0, serializer::BYTE, Value::Byte(shared)));
        }
        if pose != 0 {
            meta.push((6, serializer::POSE, Value::Id(pose)));
        }
        // Always there: the trackers send the entries that changed, and an
        // item no longer in use is a change back to 0.
        meta.push((8, serializer::BYTE, Value::Byte(living_flags)));
        // LivingEntity.SLEEPING_POS: the others draw the player lying in it,
        // a player paired later too.
        if let Some(bed) = bed.filter(|_| sleeping) {
            meta.push((14, serializer::OPTIONAL_BLOCK_POS, Value::OptPos(Some(bed))));
        }
        if (health - 1.0).abs() > f32::EPSILON && health != 20.0 {
            meta.push((9, serializer::FLOAT, Value::Float(health)));
        }
        if skin != 0 {
            meta.push((16, serializer::BYTE, Value::Byte(skin as i8)));
        }
        // Avatar.DATA_PLAYER_MAIN_HAND (Avatar.java:38): anything but 1 is LEFT
        // (HumanoidArm.java:17), and RIGHT = 1, its default, is not sent.
        let arm = if main_hand == 1 { 1 } else { 0 };
        if arm != 1 {
            meta.push((15, serializer::HUMANOID_ARM, Value::Id(arm)));
        }
        meta.extend(effect_meta);
        EntityState {
            id,
            uuid,
            kind: "minecraft:player".into(),
            position,
            yaw: rot.0,
            pitch: rot.1,
            head_yaw: rot.2,
            on_ground,
            meta,
            forced_meta: [0; 4],
            // What a client still holds goes back to its default: the effect
            // swirls to none, the hand one holds LEFT back to RIGHT (send_dirty
            // sends defaults, entity.rs), and the skin parts to 0, every outer
            // layer hidden (Avatar.DATA_PLAYER_MODE_CUSTOMISATION).
            defaults: {
                let mut defaults = Vec::with_capacity(PLAYER_META_DEFAULTS);
                defaults.extend([
                    (10, serializer::PARTICLES, Value::Particles(Vec::new())),
                    (11, serializer::BOOLEAN, Value::Bool(false)),
                    (15, serializer::HUMANOID_ARM, Value::Id(1)),
                    (16, serializer::BYTE, Value::Byte(0)),
                ]);
                defaults
            },
            equipment,
            attributes,
            ..EntityState::default()
        }
    }
    /// Fill the fields shared by newly built and reusable player states.
    pub(super) fn fill_player_state(
        state: &mut EntityState,
        position: [f64; 3],
        rot: (f32, f32, f32),
        on_ground: bool,
        flags: (bool, bool, bool),
        body: BodyFlags,
        living_flags: i8,
        bed: Option<[i32; 3]>,
        skin: u8,
        main_hand: i32,
        health: f32,
    ) {
        let (sneaking, sprinting, sleeping) = flags;
        let shared = shared_flags(sneaking, sprinting, &body);
        // Player.getDesiredPose (and updatePlayerPose's crawl): held pose first,
        // then sleeping, swimming, gliding, Riptide's spin, crouching.
        let pose = if let Some(held) = body.held_pose {
            held.id()
        } else if sleeping {
            2
        } else if body.swimming || body.crawling {
            3
        } else if body.gliding {
            1
        } else if body.spin_attack {
            4
        } else if sneaking || body.crouching {
            5
        } else {
            0
        };
        // Reserve the fixed entries this and the callers (`stuck_meta`, `frozen_meta`,
        // `shoulder_meta`) add. Effect metadata is appended separately and has variable size.
        state.meta.reserve(PLAYER_META_ENTRIES);
        if shared != 0 {
            state.meta.push((0, serializer::BYTE, Value::Byte(shared)));
        }
        if pose != 0 {
            state.meta.push((6, serializer::POSE, Value::Id(pose)));
        }
        // Always there: the trackers send the entries that changed, and an
        // item no longer in use is a change back to 0.
        state
            .meta
            .push((8, serializer::BYTE, Value::Byte(living_flags)));
        // LivingEntity.SLEEPING_POS: the others draw the player lying in it,
        // a player paired later too.
        if let Some(bed) = bed.filter(|_| sleeping) {
            state
                .meta
                .push((14, serializer::OPTIONAL_BLOCK_POS, Value::OptPos(Some(bed))));
        }
        if (health - 1.0).abs() > f32::EPSILON && health != 20.0 {
            state
                .meta
                .push((9, serializer::FLOAT, Value::Float(health)));
        }
        if skin != 0 {
            state
                .meta
                .push((16, serializer::BYTE, Value::Byte(skin as i8)));
        }
        // Avatar.DATA_PLAYER_MAIN_HAND (Avatar.java:38): anything but 1 is LEFT
        // (HumanoidArm.java:17), and RIGHT = 1, its default, is not sent.
        let arm = if main_hand == 1 { 1 } else { 0 };
        if arm != 1 {
            state
                .meta
                .push((15, serializer::HUMANOID_ARM, Value::Id(arm)));
        }
        // What a client still holds goes back to its default: the effect
        // swirls to none, the hand one holds LEFT back to RIGHT (send_dirty
        // sends defaults, entity.rs), and the skin parts to 0, every outer
        // layer hidden (Avatar.DATA_PLAYER_MODE_CUSTOMISATION).
        state.defaults.reserve(PLAYER_META_DEFAULTS);
        state.defaults.extend([
            (10, serializer::PARTICLES, Value::Particles(Vec::new())),
            (11, serializer::BOOLEAN, Value::Bool(false)),
            (15, serializer::HUMANOID_ARM, Value::Id(1)),
            (16, serializer::BYTE, Value::Byte(0)),
        ]);
        state.position = position;
        state.yaw = rot.0;
        state.pitch = rot.1;
        state.head_yaw = rot.2;
        state.on_ground = on_ground;
    }
    /// Convert only equipment whose full typed source changed, including body and saddle.
    #[allow(dead_code)]
    pub(super) fn guest_equipment(
        &mut self,
        i: usize,
    ) -> Vec<(u8, Option<horizon_protocol::item::Stack>)> {
        for index in 0..equipment_cache::SLOTS {
            let g = &self.guests[i];
            let source = equipment_source(g, index);
            if !g.equipment_cache.is_stale(index, source) {
                continue;
            }
            let source = source.cloned();
            // A stack that only took damage or changed its count (armour and weapons in a fight, each hit) is not
            // converted again: its conversion is rewritten where the damage and the count sit.
            if let Some(stack) = source.as_ref()
                && self.guests[i].equipment_cache.patchable(index, stack)
            {
                self.guests
                    .update(i, |g| g.equipment_cache.patch(index, stack));
                // The conversion a patch leaves is the one a full conversion gives.
                #[cfg(debug_assertions)]
                {
                    let full = self.stack(&source);
                    debug_assert!(
                        self.guests[i].equipment_cache.converted(index) == full.as_ref(),
                        "a patched equipment conversion is the converted stack"
                    );
                }
                continue;
            }
            let converted = self.stack(&source);
            self.guests
                .update(i, |g| g.equipment_cache.store(index, source, converted));
        }
        self.guests[i].equipment_cache.equipment()
    }
    pub(super) fn guest_equipment_into(
        &mut self,
        i: usize,
        equipment: &mut Vec<(u8, Option<horizon_protocol::item::Stack>)>,
    ) {
        for index in 0..equipment_cache::SLOTS {
            let g = &self.guests[i];
            let source = equipment_source(g, index);
            if !g.equipment_cache.is_stale(index, source) {
                continue;
            }
            let source = source.cloned();
            // A stack that only took damage or changed its count (armour and weapons in a fight, each hit) is not
            // converted again: its conversion is rewritten where the damage and the count sit.
            if let Some(stack) = source.as_ref()
                && self.guests[i].equipment_cache.patchable(index, stack)
            {
                self.guests
                    .update(i, |g| g.equipment_cache.patch(index, stack));
                // The conversion a patch leaves is the one a full conversion gives.
                #[cfg(debug_assertions)]
                {
                    let full = self.stack(&source);
                    debug_assert!(
                        self.guests[i].equipment_cache.converted(index) == full.as_ref(),
                        "a patched equipment conversion is the converted stack"
                    );
                }
                continue;
            }
            let converted = self.stack(&source);
            self.guests
                .update(i, |g| g.equipment_cache.store(index, source, converted));
        }
        self.guests[i].equipment_cache.equipment_into(equipment);
    }
    /// Whether an entity is tracked by the current dimension's level.
    pub fn tracks(&self, id: i32) -> bool {
        self.entities
            .get(&self.config.dimension)
            .is_some_and(|l| l.tracks(id))
    }
    /// A hide takes effect at broadcast, even though the next sweep removes the pair.
    /// Keep the usual allocation-free send for tracked entities nobody has hidden.
    pub fn entity_event_viewers(
        &self,
        id: i32,
        fresh_uuid: impl FnOnce() -> Option<u128>,
    ) -> Option<crate::fast_hash::FxHashSet<u32>> {
        let dimension = &self.config.dimension;
        let tracked = self
            .entities
            .get(dimension)
            .and_then(|level| level.tracked_uuid(id));
        if let Some(uuid) = tracked
            && !self.guests.iter().any(|g| g.tracker.entity_hidden(uuid))
        {
            return None;
        }
        let uuid = tracked
            .or_else(|| self.guests.find_entity(id, |_| true).map(|g| g.uuid))
            .or_else(fresh_uuid);
        Some(
            self.guests
                .iter()
                .filter(|g| self.watches(g) || g.views_level(dimension))
                .filter(|g| !uuid.is_some_and(|uuid| g.tracker.entity_hidden(uuid)))
                .map(|g| g.conn)
                .collect(),
        )
    }
    pub(in crate::lan) fn track_entities(&mut self, ctx: &mut TickCtx) {
        if let Some(level) = self.entities.get_mut(&self.config.dimension) {
            level.unpark();
        }
        let modified_particles =
            mod_api::__private::listened(mod_api::HookId::EffectParticleModification);
        let mut placed = std::mem::take(&mut self.entity_placed_scratch);
        placed.clear();
        placed.extend(
            (0..self.guests.len())
                .filter(|&i| self.here(&self.guests[i]) && self.guests[i].body_present()),
        );
        let mut states = std::mem::take(&mut self.guest_entity_states_scratch);
        let mut state_len = 0;
        for &i in &placed {
            if state_len == states.len() {
                states.push(EntityState::default());
            }
            let state = &mut states[state_len];
            state_len += 1;
            state.reset_reusing_equipment_and_attributes(
                self.guests[i].entity_id,
                self.guests[i].uuid,
                "minecraft:player",
            );
            self.guest_equipment_into(i, &mut state.equipment);
            let g = &self.guests[i];
            Self::fill_player_state(
                state,
                g.position,
                (g.yaw, g.pitch, g.head_yaw),
                g.on_ground,
                (g.sneaking, g.sprinting, g.sleeping),
                guest_body(g),
                g.living_flags,
                g.bed,
                g.info.model_customisation,
                g.info.main_hand,
                g.health,
            );
            if let Some(m) = g.motion.as_ref() {
                super::attributes::syncable_into(&m.attributes, &mut state.attributes);
            } else {
                state.attributes.clear();
            }
            self.player_effect_meta_append(g, modified_particles, &mut state.meta);
            // Leave room for the stuck, frozen and shoulder entries appended below, after
            // this player's effect metadata has added its variable number of entries.
            state.meta.reserve(PLAYER_META_ENTRIES);
            state.spectator = g.spectator();
            state.watching = g.watching;
            state.hidden = self.tracker_hidden(g.uuid);
            stuck_meta(&mut state.meta, &mut state.defaults, g.stuck);
            frozen_meta(state, g.motion.as_ref().map_or(0, |m| m.ticks_frozen));
            // Entity.getDeltaMovement: the server copy's, which a glide sends.
            if let Some(v) = g.motion.as_ref().map(|m| m.velocity) {
                state.velocity = [v.x, v.y, v.z];
            }
            shoulder_meta(state, g.shoulders);
        }
        self.entity_placed_scratch = placed;
        // `entity_set_disguise`: the clients are told the entities as the type a mod chose.
        let base_entities: Vec<&EntityState> =
            states[..state_len].iter().chain(ctx.entities).collect();
        let disguised = self.disguised_states(base_entities.iter().copied());
        let entities: Vec<&EntityState> = if disguised.is_empty() {
            base_entities
        } else {
            let by_id: crate::fast_hash::FxHashMap<i32, &EntityState> =
                disguised.iter().map(|d| (d.id, d)).collect();
            states[..state_len]
                .iter()
                .chain(ctx.entities)
                .map(|e| by_id.get(&e.id).copied().unwrap_or(e))
                .collect()
        };
        let disguise_dirty = std::mem::take(&mut self.disguise_dirty);
        // ChunkMap.tick: the level's entities, once for all its players.
        let mut level = self
            .entities
            .remove(&self.config.dimension)
            .unwrap_or_default();
        let mut joined = noted_last_tick(self.joined.remove(&self.config.dimension), self.ticks);
        if let Some(fresh) = self.fresh_joined.remove(&self.config.dimension) {
            joined.extend(fresh);
        }
        let joined = level.joined_states(&entities, joined);
        level.joined = joined;
        level.deferred_first = self
            .deferred_first
            .remove(&self.config.dimension)
            .unwrap_or_default();

        level.synced.clone_from(&self.synced);
        let mut outs = std::mem::take(&mut self.entity_out);
        let dimension = &self.config.dimension;
        // The viewers include the held players: they are shown the entities around them, but are
        // not among the entities shown; then the clients viewing the level (`viewed_levels`).
        let mut views = self.view_outs();
        let here = |g: &Guest| g.watches_level(dimension);
        // The prediction's replay excuses a client that may still have an entity that left it.
        let recording = self.recording();
        let mut gone = std::mem::take(&mut self.entity_gone);
        // Who has their camera on which entity: the viewers' ends of a repair are matched against it.
        let camera_watch: Vec<(i32, u128)> = self
            .guests
            .iter()
            .filter(|g| here(g))
            .filter_map(|g| Some((g.entity_id, g.camera_target?)))
            .collect();
        let mut viewers = self.guests.tracking_viewers(
            here,
            &mut outs,
            (&mut gone, recording),
            true,
            (dimension, &mut views),
        );
        level.range_percent = Some(self.entity_range_percent);
        level.alias = self.level_alias.clone();
        let mut lost_cameras = Vec::new();
        if !disguise_dirty.is_empty() {
            let uuids: Vec<u128> = disguise_dirty.iter().map(|d| d.0).collect();
            lost_cameras = level.repair(&uuids, &mut viewers);
            lost_cameras.retain(|lost| camera_watch.contains(lost));
            // An entity of another dimension keeps its mark until that dimension's pass.
            self.disguise_dirty
                .extend(disguise::not_in(&disguise_dirty, &entities, self.ticks));
        }
        let (types, sync) = (&mut self.entity_types, &self.sync);
        level.tick(&entities, &self.riding, &mut viewers, |kind| {
            entity_type(types, sync, kind)
        });
        // A client that lost the entity its camera was on (it was shown as another type) is put back on it once
        // it has the entity again.
        for (viewer, uuid) in lost_cameras {
            if let Some(v) = viewers.iter_mut().find(|v| v.entity_id == viewer)
                && let Some(camera_id) = v.tracker.id_of(uuid)
            {
                v.out.push(
                    play::Clientbound::SetCamera(play::SetCamera { camera_id })
                        .encode()
                        .into(),
                );
            }
        }
        drop(viewers);
        const MOB_BACKPRESSURE_LOW_BYTES: usize = 64 << 10;
        const MOB_BACKPRESSURE_HIGH_BYTES: usize = 256 << 10;
        const MOB_BACKPRESSURE_LOW_PINGS: u64 = 15;
        const MOB_BACKPRESSURE_HIGH_PINGS: u64 = 40;
        let any_congested = self.guests.iter().filter(|g| here(g)).any(|g| {
            g.address != super::conn::MEMORY_ADDRESS
                && (g.sender.pending.load(std::sync::atomic::Ordering::Relaxed)
                    >= MOB_BACKPRESSURE_LOW_BYTES
                    || g.record
                        .as_deref()
                        .is_some_and(|r| r.unanswered() >= MOB_BACKPRESSURE_LOW_PINGS))
        });
        let throttlable_mobs: Option<crate::fast_hash::FxHashSet<i32>> = any_congested.then(|| {
            entities
                .iter()
                .filter(|e| e.stepped && e.kind != "minecraft:player")
                .map(|e| e.id)
                .collect()
        });
        for (g, out) in self.guests.iter().filter(|g| here(g)).zip(outs.iter_mut()) {
            self.hold_sound_removals(g.conn, out);
        }
        let ticks = self.ticks;
        let mut rows = outs.iter_mut();
        let mut gone_rows = gone.iter_mut();
        self.guests.update_all(|g| {
            if !here(g) {
                return;
            }
            let out = rows.next().expect("one output per visible guest");
            let pressure = throttlable_mobs.as_ref().and_then(|mobs| {
                let pending = g.sender.pending.load(Ordering::Relaxed);
                let lag = g.record.as_deref().map_or(0, |r| r.unanswered());
                let severe =
                    pending >= MOB_BACKPRESSURE_HIGH_BYTES || lag >= MOB_BACKPRESSURE_HIGH_PINGS;
                (g.address != super::conn::MEMORY_ADDRESS
                    && (pending >= MOB_BACKPRESSURE_LOW_BYTES || lag >= MOB_BACKPRESSURE_LOW_PINGS))
                    .then_some((mobs, severe))
            });
            if let Some((mobs, severe)) = pressure {
                let older = g.sender.client_release();
                mob_flow::pace(&mut g.tracker, out, mobs, ticks, severe, older);
            } else {
                mob_flow::flush(&mut g.tracker, out);
            }
            g.sender.send_many(out.drain(..));
            let gone = gone_rows.next().expect("one output per visible guest");
            let slack = super::prediction::slack(std::array::from_fn(|i| {
                g.position[i] - g.previous_position[i]
            }));
            for at in gone.drain(..) {
                let block = at.map(|v| v.floor() as i32);
                if let Some(record) = g.record.as_deref_mut()
                    && super::prediction::near(g.position, block, slack)
                {
                    record.entity_gone(ticks);
                }
            }
        });
        self.entity_gone = gone;
        self.entity_out = outs;
        self.send_view_entities(views);
        self.entities.insert(self.config.dimension.clone(), level);
        drop(entities);
        self.guest_entity_states_scratch = states;
    }
    /// ServerPlayer.stopSleepInBed: the wake-up animation goes to the player
    /// and those tracking it, the pose is standing again and the sleep
    /// counter starts the wake-up fade (100).
    pub fn wake(&mut self, i: usize, wake_immediately: bool) {
        let Some(id) = self.guests.update(i, |g| {
            let head = g.bed.take();
            if head.is_none() && !g.sleeping {
                return None;
            }
            if let Some(head) = head {
                g.woke_from = Some(head);
            }
            g.sleeping = false;
            g.sleep_timer = if wake_immediately { 0 } else { 100 };
            if g.sent_bed.take().is_some() {
                g.sent_pose = crate::pose::Pose::Standing;
                g.send(&C::SetEntityData(play::SetEntityData {
                    id: g.entity_id,
                    values: vec![
                        (6, serializer::POSE, Value::Id(0)),
                        (14, serializer::OPTIONAL_BLOCK_POS, Value::OptPos(None)),
                    ],
                }));
            }
            Some(g.entity_id)
        }) else {
            return;
        };
        // ClientboundAnimatePacket.WAKE_UP, via
        // ServerChunkCache.sendToTrackingPlayersAndSelf: the trackers and
        // the player itself, at whatever distance the tracking reaches.
        self.send_to_tracking_and_self(id, &C::Animate(play::Animate { id, action: 0 }));
    }
    // ---- per-player state ------------------------------------------------

    /// ServerPlayer.doTick: health, food, experience and the inventory menu.
    pub(super) fn sync_player_state(&mut self, i: usize) {
        // LivingEntity.startSleeping / stopSleeping: the pose and the bed go
        // to the player too (its client lies down in the bed from them).
        self.guests.update(i, |g| {
            if g.bed != g.sent_bed {
                g.sent_bed = g.bed;
                let pose = if g.bed.is_some() { 2 } else { 0 };
                g.sent_pose = if g.bed.is_some() {
                    crate::pose::Pose::Sleeping
                } else {
                    crate::pose::Pose::Standing
                };
                g.send(&C::SetEntityData(play::SetEntityData {
                    id: g.entity_id,
                    values: vec![
                        (6, serializer::POSE, Value::Id(pose)),
                        (14, serializer::OPTIONAL_BLOCK_POS, Value::OptPos(g.bed)),
                    ],
                }));
            }
        });
        // ServerPlayer.tick's CriteriaTriggers.TICK, then flushDirty, on the
        // player's first tick; ChunkMap.sendEntityChanges (after the entity
        // pass) then sends the dirty entity data, health first.
        let first_tick = self.guests[i].sent_health.is_none();
        if first_tick {
            let g = &self.guests[i];
            // ServerPlayer.tick's CriteriaTriggers.TICK, then flushDirty. A
            // player who has been here has had the tick's criteria already.
            if !g.advancements_loaded {
                let now = std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map_or(0, |d| d.as_millis() as i64);
                let sync = self.sync.clone();
                self.guests.update(i, |g| {
                    if self.mods_loaded {
                        self.native_advancement_grants.push(TickGrants {
                            conn: g.conn,
                            player: g.uuid,
                            entity_id: g.entity_id,
                            name: g.name.clone(),
                            now_millis: now,
                            first_tick: true,
                            grants: sync.advancements.tick_candidates(&g.advancements),
                            sync,
                        });
                    } else {
                        let first = sync.advancements.first_tick(
                            &sync,
                            now,
                            &mut g.advancements,
                            &mut g.recipe_book,
                            &mut g.recipes_unlocked,
                        );
                        if let Some(add) = first.recipe_book_add {
                            g.send(&raw(ids::RECIPE_BOOK_ADD, add));
                        }
                        g.send(&raw(ids::UPDATE_ADVANCEMENTS, first.update_advancements));
                        g.advancements_visible = first.visible;
                        g.advancements_changed.clear();
                        g.quiet_advancements.clear();
                    }
                });
            } else {
                self.flush_advancements(i, true);
            }
            // ServerEntity.sendDirtyEntityData on the player's first tick: the
            // health its creation set is still dirty, and goes to the player too.
            let g = &self.guests[i];
            g.send(&C::SetEntityData(play::SetEntityData {
                id: g.entity_id,
                values: vec![(9, serializer::FLOAT, Value::Float(g.health))],
            }));
        }
        // ServerEntity.sendDirtyEntityData: the player's changed attribute
        // instances go to the player too (its trackers get them from
        // track_entities), in the same sendEntityChanges pass as the health,
        // after the entity tick that created them.
        self.guests.update(i, |g| {
            if let Some(m) = g.motion.as_mut() {
                let values = super::attributes::take_dirty(&mut m.attributes);
                if !values.is_empty() {
                    g.send(&C::UpdateAttributes(play::UpdateAttributes {
                        id: g.entity_id,
                        values,
                    }));
                }
            }
            // ServerEntity.sendDirtyEntityData: the air supply and the absorption
            // amount the server's body changed go to the player, whose HUD draws
            // them (bubbles, golden hearts).
            if let Some(m) = g.motion.as_ref() {
                let now = (m.air, m.health.absorption());
                let frozen = m.ticks_frozen;
                let mut values = Vec::new();
                if now.0 != g.sent_air.0 {
                    values.push((1, serializer::INT, Value::Int(now.0)));
                }
                if frozen != g.sent_frozen {
                    values.push((7, serializer::INT, Value::Int(frozen)));
                }
                if now.1.to_bits() != g.sent_air.1.to_bits() {
                    values.push((17, serializer::FLOAT, Value::Float(now.1)));
                }
                // Entity.DATA_NO_GRAVITY_ID (5): the player's own client stops falling too.
                if m.no_gravity != g.sent_no_gravity {
                    values.push((5, serializer::BOOLEAN, Value::Bool(m.no_gravity)));
                }
                if !values.is_empty() {
                    g.sent_air = now;
                    g.sent_frozen = frozen;
                    g.sent_no_gravity = m.no_gravity;
                    g.send(&C::SetEntityData(play::SetEntityData {
                        id: g.entity_id,
                        values,
                    }));
                }
            }
            // ServerEntity.sendDirtyEntityData: the shared flags go to the player
            // too, so the sprint a hit stops (Player.causeExtraKnockback) stops
            // on its client.
            let shared = shared_flags(g.sneaking, g.sprinting, &guest_body(g));
            if shared != g.sent_shared {
                g.sent_shared = shared;
                g.send(&C::SetEntityData(play::SetEntityData {
                    id: g.entity_id,
                    values: vec![(0, serializer::BYTE, Value::Byte(shared))],
                }));
            }
            if let Some(pose) = g.own_pose().filter(|p| *p != g.sent_pose) {
                g.sent_pose = pose;
                g.send(&C::SetEntityData(play::SetEntityData {
                    id: g.entity_id,
                    values: vec![(6, serializer::POSE, Value::Id(pose.id()))],
                }));
            }
            // ServerEntity.sendDirtyEntityData: the player's own data goes to
            // it too (ChunkMap.java:1352-1356); 1 is RIGHT, the rest LEFT.
            let arm = if g.info.main_hand == 1 { 1 } else { 0 };
            if arm != g.sent_main_hand {
                g.sent_main_hand = arm;
                g.send(&C::SetEntityData(play::SetEntityData {
                    id: g.entity_id,
                    values: vec![(15, serializer::HUMANOID_ARM, Value::Id(arm))],
                }));
            }
            // ServerEntity.sendDirtyEntityData: the parrots on the player's
            // shoulders go to the player too, whose own model draws them.
            if g.shoulders != g.sent_shoulders {
                let values = shoulder_changes(g.shoulders, g.sent_shoulders);
                g.sent_shoulders = g.shoulders;
                g.send(&C::SetEntityData(play::SetEntityData {
                    id: g.entity_id,
                    values,
                }));
            }
            // ServerEntity.sendDirtyEntityData: the skin parts
            // (Avatar.DATA_PLAYER_MODE_CUSTOMISATION) the player's model shows, which
            // ServerPlayer.updateOptions copies from the client's information, go to the
            // player itself too. Its own entity is never tracked to it
            // (ChunkMap.TrackedEntity.updatePlayer skips the entity itself), so this is
            // the only way its client learns them and draws its outer layer (#17123).
            if g.info.model_customisation != g.sent_skin {
                g.sent_skin = g.info.model_customisation;
                g.send(&C::SetEntityData(play::SetEntityData {
                    id: g.entity_id,
                    values: vec![(16, serializer::BYTE, Value::Byte(g.sent_skin as i8))],
                }));
            }
            // ServerEntity.sendDirtyEntityData: the arrows and bee stingers stuck
            // in the player go to the player too, whose own model draws them.
            if g.stuck != g.sent_stuck {
                let values = [
                    (12, g.stuck.0, g.sent_stuck.0),
                    (13, g.stuck.1, g.sent_stuck.1),
                ]
                .into_iter()
                .filter(|(_, now, sent)| now != sent)
                .map(|(index, now, _)| (index, serializer::INT, Value::Int(now)))
                .collect();
                g.sent_stuck = g.stuck;
                g.send(&C::SetEntityData(play::SetEntityData {
                    id: g.entity_id,
                    values,
                }));
            }
            // Sent when the health or the food level changes, or the saturation
            // reaches or leaves zero; a dead player's health of 0 too.
            let health = (g.health, g.food, g.saturation == 0.0);
            if g.sent_health != Some(health) {
                g.send(&C::SetHealth(play::SetHealth {
                    health: g.health,
                    food: g.food,
                    saturation: g.saturation,
                }));
                g.sent_health = Some(health);
            }
            // Exhaustion is omitted from SetHealth. A Horizon client that negotiated
            // the channel is sent it when it crosses a 0.05 step, in the same vitals
            // pass, so a threshold crossing's drop arrives with the saturation change.
            if g.negotiated_exhaustion_sync() {
                let exhaustion = exhaustion_sync::stepped(g.exhaustion());
                if exhaustion_sync::changed(g.sent_exhaustion, exhaustion)
                    && let Ok(data) = exhaustion_sync::encode(exhaustion)
                {
                    g.send(&C::CustomPayload(
                        horizon_protocol::packets::configuration::CustomPayload {
                            channel: exhaustion_sync::CHANNEL.into(),
                            data,
                        },
                    ));
                    g.sent_exhaustion = Some(exhaustion);
                }
            }
        });
        let conn = self.guests[i].conn;
        self.record_guest_vitals(conn);
        let xp = {
            let g = &self.guests[i];
            (g.xp_progress, g.xp_level, g.xp_total)
        };
        if self.guests[i].sent_xp != Some(xp) {
            self.guests.update(i, |g| {
                g.send(&C::SetExperience(play::SetExperience {
                    progress: xp.0,
                    level: xp.1,
                    total: xp.2,
                }));
                g.sent_xp = Some(xp);
            });
        }
        self.guests.update(i, |g| {
            if g.score != g.sent_score {
                g.sent_score = g.score;
                g.send(&C::SetEntityData(play::SetEntityData {
                    id: g.entity_id,
                    values: vec![(18, serializer::INT, Value::Int(g.score))],
                }));
            }
        });
        // AbstractContainerMenu.broadcastChanges for the inventory menu: the
        // slots are compared where they lie and only the changed ones copied.
        let mut changes = Vec::new();
        for slot in 0..46 {
            let now = self.guests[i].menu_slot_ref(slot);
            if now != self.guests[i].menu_sent[slot].as_ref() {
                changes.push(slot);
            }
        }
        for slot in changes {
            let now = self.guests[i].menu_slot(slot);
            let net = self.stack(&now);
            self.guests.update(i, |g| {
                g.menu_state = (g.menu_state + 1) & 0x7FFF;
                g.send(&C::ContainerSetSlot(play::ContainerSetSlot {
                    container: 0,
                    state: g.menu_state,
                    slot: slot as i16,
                    item: net,
                }));
                g.menu_sent[slot] = now;
            });
        }
        // broadcastChanges syncs the carried stack right after the slots
        // (the inventory menu has no data slots after it).
        self.sync_carried(i);
    }
}
