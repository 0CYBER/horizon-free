/// `native_living_use_totem` for the damage code: whether it
/// canceled the totem. The entity and the source are named as the damage hook names them.
pub(super) fn use_totem(level: DamageLevel<'_>, hurting: Hurting<'_>, off_hand: bool) -> bool {
    if !mod_api::__private::listened(mod_api::HookId::LivingUseTotem) {
        return false;
    }
    let (entity, kind, source) = hurt_server_args(hurting, level.attack());
    let hand = if off_hand { Hand::Off } else { Hand::Main };
    let mut cancel = false;
    HitLevel::new(level).native_living_use_totem(
        entity,
        kind,
        &source,
        hand,
        "minecraft:totem_of_undying",
        &mut cancel,
    );
    cancel
}

/// `native_living_death_protection` for the damage code: a non-hand protective item stack
/// supplied after neither hand carried one, or `None` when no listener supplies a non-empty stack
/// or any listener cancels.
pub(super) fn death_protection(level: DamageLevel<'_>, hurting: Hurting<'_>) -> Option<ItemStack> {
    if !mod_api::__private::listened(mod_api::HookId::LivingDeathProtection) {
        return None;
    }
    let (entity, kind, source) = hurt_server_args(hurting, level.attack());
    let mut stack = None;
    let mut cancel = false;
    HitLevel::new(level).native_living_death_protection(
        entity,
        kind,
        &source,
        &mut stack,
        &mut cancel,
    );
    if cancel {
        return None;
    }
    stack.filter(|s| s.count > 0 && !s.item.is_empty())
}

/// The level a hit or a landing happens in, as its hooks' level host: its blocks, its random and its
/// own attachments. Not `GameLevel`, which a hit can't build: a mob's hit lands in the mob
/// tick, where the world is read by every mob and its random is lent out, and building one
/// per hit would allocate its entity boxes.
pub(super) struct HitLevel<'a>(
    pub(super) DamageLevel<'a>,
    pub(super) Option<&'a mod_api::SweptEntity>,
    pub(super) Option<horizon_client::health::LivingBody<'a>>,
    pub(super) Option<horizon_client::health::LivingBody<'a>>,
);

impl<'a> HitLevel<'a> {
    pub(in crate::game) fn new(level: DamageLevel<'a>) -> Self {
        Self(level, None, None, None)
    }
    pub(super) fn for_hit(
        level: DamageLevel<'a>,
        mob: Option<&'a horizon_client::mobs::Mob>,
        causing_id: i32,
    ) -> Self {
        let victim = mob
            .map(horizon_client::health::LivingBody::Mob)
            .or_else(|| level.victim_body());
        let causing = if causing_id != 0 {
            victim
                .filter(|body| body.entity_id() == causing_id)
                .or_else(|| {
                    level
                        .causing_body()
                        .filter(|body| body.entity_id() == causing_id)
                })
        } else {
            None
        };
        Self(level, None, victim, causing)
    }
    pub(in crate::game) fn living_party(
        &self,
        party: mod_api::LivingParty,
    ) -> Option<horizon_client::health::LivingBody<'a>> {
        match party {
            mod_api::LivingParty::Victim => self.2,
            mod_api::LivingParty::Causing => self.3,
        }
    }
}

/// Let listeners override the vanilla invulnerability decision for this hit.
pub(super) fn invulnerability_check(
    level: DamageLevel<'_>,
    hurting: Hurting<'_>,
    vanilla: bool,
) -> bool {
    if !mod_api::__private::listened(mod_api::HookId::EntityInvulnerabilityCheck) {
        return vanilla;
    }
    let (entity, kind, source) = hurt_server_args(hurting, level.attack());
    let mut invulnerable = vanilla;
    HitLevel::new(level).native_entity_invulnerability_check(
        entity,
        kind,
        &source,
        vanilla,
        &mut invulnerable,
    );
    invulnerable
}

/// `native_living_incoming_damage` for the damage code: whether it
/// canceled the hit.
pub(super) fn incoming_damage(
    mut level: DamageLevel<'_>,
    hurting: Hurting<'_>,
    victim: Victim,
    container: &mut DamageContainer,
) -> bool {
    if !mod_api::__private::listened(mod_api::HookId::LivingIncomingDamage) {
        return false;
    }
    let mob = match hurting {
        Hurting::Mob(mob, _) => Some(mob),
        _ => None,
    };
    let (entity, kind, source) = hurt_server_args(hurting, level.attack());
    let mut canceled = false;
    let attack = level.attack();
    let Ok(weapon) = attack.weapon_of(source.direct).try_into_api() else {
        return false;
    };
    let mut snapshot = (*container).try_into_api().expect("scalar damage snapshot");
    let snapshot_hit = level.hit_entity();
    let mut hit_level = HitLevel::for_hit(level.reborrow(), mob, source.causing);
    if let Some(hit) = snapshot_hit {
        hit_level.0.set_hit_entity(hit);
    }
    hit_level.native_living_incoming_damage(mod_api::__private::LivingIncomingDamageCall {
        entity,
        kind,
        source: &source,
        victim: &victim,
        weapon: weapon.as_ref(),
        container: &mut snapshot,
        canceled: &mut canceled,
    });
    *container = snapshot
        .try_into_engine(&())
        .expect("scalar damage snapshot");
    canceled
}

/// `native_living_damage_pre` for the damage code.
pub(super) fn damage_pre(
    mut level: DamageLevel<'_>,
    hurting: Hurting<'_>,
    container: &mut DamageContainer,
) {
    if !mod_api::__private::listened(mod_api::HookId::LivingDamagePre) {
        return;
    }
    let mob = match hurting {
        Hurting::Mob(mob, _) => Some(mob),
        _ => None,
    };
    let (entity, kind, source) = hurt_server_args(hurting, level.attack());
    let mut snapshot = (*container).try_into_api().expect("scalar damage snapshot");
    HitLevel::for_hit(level.reborrow(), mob, source.causing).native_living_damage_pre(
        entity,
        kind,
        &source,
        &mut snapshot,
    );
    *container = snapshot
        .try_into_engine(&())
        .expect("scalar damage snapshot");
}

/// `native_living_damage_post` for the damage code.
pub(super) fn damage_post(
    mut level: DamageLevel<'_>,
    hurting: Hurting<'_>,
    container: &DamageContainer,
) {
    if !mod_api::__private::listened(mod_api::HookId::LivingDamagePost) {
        return;
    }
    let mob = match hurting {
        Hurting::Mob(mob, _) => Some(mob),
        _ => None,
    };
    let (entity, kind, source) = hurt_server_args(hurting, level.attack());
    let snapshot = (*container).try_into_api().expect("scalar damage snapshot");
    HitLevel::for_hit(level.reborrow(), mob, source.causing)
        .native_living_damage_post(entity, kind, &source, &snapshot);
}

/// `native_living_shield_block` for the damage code. Its one
/// caller. The hurt entity and the source are named as the damage hook names them.
pub(super) fn shield_block(
    level: DamageLevel<'_>,
    hurting: Hurting<'_>,
    damage: f32,
    original_blocked: bool,
    block: &mut ShieldBlock,
) {
    let (entity, kind, source) = hurt_server_args(hurting, level.attack());
    HitLevel::new(level).native_living_shield_block(
        entity,
        kind,
        &source,
        damage,
        original_blocked,
        block,
    );
}

impl Game<'_> {
    /// The [`Attack`] of `attacker` (an entity id, 0 for none) for the level a hit lands in
    /// ([`DamageLevel::attacked_by`]). While a native mod listens it also records what the
    /// attacker holds (the player's selected and off-hand stacks, a mob's main hand) for
    /// `living_knockback` and the weapon of `living_incoming_damage`; without one it is the
    /// id alone, two `None`s and no allocation. Taken before the level's borrows of the game.
    pub(super) fn attack_of(&self, attacker: i32) -> Attack {
        let held = if mod_api::__private::mods().is_empty() {
            [None, None]
        } else if self
            .player
            .as_ref()
            .is_some_and(|p| p.entity_id == attacker)
        {
            [self.stack_in(self.selected).cloned(), self.offhand.clone()]
        } else if let Some(mob) = self.mobs.iter().find(|m| m.id as i32 == attacker) {
            [mob.extra.main_hand_stack().cloned(), None]
        } else if let Some(guest) = self
            .lan
            .as_ref()
            .and_then(|host| host.hub.guests.iter().find(|g| g.entity_id == attacker))
        {
            [
                guest.inventory.get(guest.selected).cloned().flatten(),
                guest.offhand.clone(),
            ]
        } else {
            [None, None]
        };
        let player_uuid = if self
            .player
            .as_ref()
            .is_some_and(|p| p.entity_id == attacker)
        {
            self.acting_damage_uuid()
        } else {
            self.lan
                .as_ref()
                .and_then(|host| host.hub.guests.iter().find(|g| g.entity_id == attacker))
                .map(|g| horizon_client::lan::playerdata::uuid_ints(g.uuid))
        };
        Attack {
            attacker,
            creative_player: self.creative_damage_source_id(attacker),
            held,
            player_uuid,
            ..Default::default()
        }
    }
    /// [`Self::attack_of`] for the attacker a damage source names: the player, a mob, or (none)
    /// the attack the enclosing [`Self::with_attack`] lends.
    pub(super) fn attack_of_who(&self, attacker: Option<Who>) -> Attack {
        match attacker {
            Some(Who::Player) => {
                let mut attack = self.attack_of(self.player.as_ref().map_or(0, |p| p.entity_id));
                attack.creative_player = self.creative;
                attack.player_uuid = self.acting_damage_uuid();
                attack
            }
            Some(Who::Mob(id)) => self.attack_of(id as i32),
            None => self.current_attack(),
        }
    }
}

/// `native_living_knockback` for the knockback code: whether it
/// canceled the push. Its one caller. The pushed entity and the source are named as the
/// damage hook names them.
pub(super) fn knockback(level: DamageLevel<'_>, pushed: Hurting<'_>, knock: &mut Knock) -> bool {
    if !mod_api::__private::listened(mod_api::HookId::LivingKnockback) {
        return false;
    }
    let attack = level.attack();
    let attacker = match &pushed {
        Hurting::Mob(mob, damage) => match damage.attacker.or(mob.ai.last_hurt_by) {
            Some(Who::Mob(id)) => id as i32,
            _ => attack.attacker,
        },
        Hurting::Player(_, source)
        | Hurting::Dragon(_, source)
        | Hurting::ArmorStand(_, source)
        | Hurting::Entity(_, _, source) => match source.causing {
            0 => attack.attacker,
            causing => causing,
        },
    };
    let (entity, kind, source) = hurt_server_args(pushed, level.attack());
    let mut canceled = false;
    let [main, off] = &attack.held;
    let (Ok(main), Ok(off)) = (main.try_into_api(), off.try_into_api()) else {
        return false;
    };
    let entry = level.knockback_entry();
    HitLevel::new(level).native_living_knockback(mod_api::__private::LivingKnockbackCall {
        entity,
        kind,
        source: &source,
        attacker,
        attacker_main: main.as_ref(),
        attacker_off: off.as_ref(),
        entry,
        strength: &mut knock.strength,
        x: &mut knock.x,
        z: &mut knock.z,
        canceled: &mut canceled,
    });
    canceled
}

/// The damage hooks every level of the game lends to its hits (`Game.damage_hooks`).
pub(super) const DAMAGE_HOOKS: DamageHooks = DamageHooks {
    invulnerable: Some(invulnerability_check),
    incoming: Some(incoming_damage),
    pre: Some(damage_pre),
    post: Some(damage_post),
    knockback: Some(knockback),
    totem: Some(use_totem),
    death_protection: Some(death_protection),
    shield: Some(shield_block),
    accepted: Some(living_death::capture_hit),
};
/// The contacts of a simulating entity with a block, as the simulation's own code (client-lib)
/// reports them.
pub(super) const BLOCK_CONTACT_HOOKS: horizon_client::block_contact::Hooks =
    horizon_client::block_contact::Hooks {
        step_on: |dimension, c| {
            Game::native_block_step_on(
                dimension,
                c.entity,
                c.kind,
                c.state,
                [c.position.x, c.position.y, c.position.z],
            );
        },
        step_listens: |state| {
            crate::game::api_values::block_state::block_listens(mod_api::HookId::StepOn, state)
        },
        step_parts: |dimension, client_side, contact, epoch, body, stuck| {
            use horizon_core::geometry::Vec3;
            let mut velocity = body.velocity;
            let mut stuck = [stuck.x, stuck.y, stuck.z];
            let mut damage = 0.0;
            Game::native_step_on(fire::StepOnCall {
                dimension,
                client_side,
                entity: EntityRef::new(epoch, contact.entity as u32),
                kind: contact.kind,
                state: contact.state,
                pos: contact.position,
                body,
                velocity: &mut velocity,
                stuck: &mut stuck,
                damage: &mut damage,
            });
            horizon_client::block_contact::StepEffects {
                velocity: Vec3::new(velocity[0], velocity[1], velocity[2]),
                stuck: Vec3::new(stuck[0], stuck[1], stuck[2]),
                damage,
            }
        },
        any_inside: || mod_api::__private::has_scoped_hook(mod_api::HookId::EntityInside),
        inside_listens: |state| {
            crate::game::api_values::block_state::block_listens(
                mod_api::HookId::EntityInside,
                state,
            )
        },
        pass_listens: |state| {
            crate::game::api_values::block_state::block_listens(
                mod_api::HookId::MinecartPass,
                state,
            )
        },
        fall_listens: |state| {
            crate::game::api_values::block_state::block_listens(mod_api::HookId::FallOn, state)
        },
        bounce_listens: |state| {
            crate::game::api_values::block_state::block_listens(mod_api::HookId::BounceOn, state)
        },
        inside_fire: |level, dimension, contact, precise, swept, staged, writes| {
            // The whole callback is staged: a panic is contained and the walk
            // keeps the caller's collector and write list as they were (arismoko/horizon#2247's
            // rule: a mod's panic never breaks the model).
            let fired = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                HitLevel(level.reborrow(), Some(swept), None, None).native_entity_inside(
                    crate::game::native_hooks::fire::EntityInsideCall {
                        dimension,
                        entity: contact.entity,
                        kind: contact.kind,
                        state: contact.state,
                        pos: contact.position,
                        precise,
                        effects: staged,
                        writes,
                    },
                );
            }));
            if let Err(payload) = fired {
                if let Some(text) = payload.downcast_ref::<&str>() {
                    eprintln!("an entity_inside part panicked at {text:?}");
                } else if let Some(text) = payload.downcast_ref::<String>() {
                    eprintln!("an entity_inside part panicked at {text:?}");
                }
            }
        },
        fall_on: |dimension, level, c, distance, damage, writes| {
            HitLevel::new(level.reborrow()).native_fall_on(
                crate::game::native_hooks::fire::FallOnCall {
                    dimension,
                    entity: c.entity,
                    kind: c.kind,
                    state: c.state,
                    pos: c.position,
                    distance,
                    damage,
                    writes,
                },
            );
        },
        bounce_on: |dimension, level, c, fall_distance, movement| {
            let mut answer = [movement.x, movement.y, movement.z];
            HitLevel::new(level.reborrow()).native_bounce_on(
                crate::game::native_hooks::fire::BounceOnCall {
                    dimension,
                    entity: c.entity,
                    kind: c.kind,
                    state: c.state,
                    pos: c.position,
                    fall_distance,
                    movement: &mut answer,
                },
            );
            *movement = horizon_core::geometry::Vec3::new(answer[0], answer[1], answer[2]);
        },
    };
pub(super) use horizon_client::health::mob_source;
pub(super) use living_death::hurt_server_args;

/// Whether `id` is a sound event's id, `namespace:path` as `Identifier`
/// allows: the namespace of `[a-z0-9_.-]`, the path also with `/`.
/// Whether a native mod's sound can be sent: a namespaced event, a sound
/// source, a position inside the world's range and a finite, non-negative
/// volume and pitch.
pub(super) fn mod_sound_ok(
    sound: &str,
    at: [f64; 3],
    source: usize,
    volume: f32,
    pitch: f32,
) -> bool {
    sound_id(sound)
        && source < horizon_client::settings::SOUND_SOURCES.len()
        && level_sound_playable(at, volume, pitch)
}

/// Whether a sound can be sent: a position inside the world's range and a
/// finite, non-negative volume and pitch.
pub(super) fn level_sound_playable(at: [f64; 3], volume: f32, pitch: f32) -> bool {
    let position_ok = at
        .into_iter()
        .all(|v| v.is_finite() && v.abs() <= f64::from(i32::MAX) / 8.0);
    let gain_ok = volume.is_finite() && volume >= 0.0 && pitch.is_finite() && pitch >= 0.0;
    position_ok && gain_ok
}

/// Whether a native mod's particles can be sent. Block particle types need
/// a known state (`state_ok`); item, trail and vibration particles need the
/// option fields the network dispatch encodes (a stack, a target, a
/// destination). A mod's own type must be namespaced.
pub(super) fn mod_particles_ok(
    options: &ParticleOptions,
    state: Option<BlockStateId>,
    state_ok: impl Fn(BlockStateId) -> bool,
    at: [f64; 3],
    spread: [f64; 3],
    speed: f64,
) -> bool {
    use ParticleType as T;
    // A native mod's own type: the name has to be namespaced, and a client
    // draws it only when its pack has the sprite set.
    if let Some(name) = &options.mod_particle {
        let namespaced = name
            .split_once(':')
            .is_some_and(|(ns, path)| !ns.is_empty() && !path.is_empty());
        if !namespaced {
            return false;
        }
    }
    let supported = match options.ty {
        T::Block | T::BlockMarker | T::FallingDust | T::DustPillar | T::BlockCrumble => {
            state.is_some_and(state_ok)
        }
        T::Item | T::Trail | T::Vibration => crate::game::item_particle_send::supported(options),
        T::Geyser | T::GeyserPlume | T::GeyserBase | T::GeyserPoof => options
            .geyser
            .is_some_and(|(_, impulse)| impulse.is_finite()),
        _ => true,
    };
    supported
        && at.into_iter().all(f64::is_finite)
        && spread
            .into_iter()
            .all(|v| v.is_finite() && v.abs() <= f32::MAX as f64)
        && speed.is_finite()
        && speed.abs() <= f32::MAX as f64
        && options.color.into_iter().all(f32::is_finite)
        && options.to_color.into_iter().all(f32::is_finite)
        && options.scale.is_finite()
}

pub(super) fn sound_id(id: &str) -> bool {
    let Some((namespace, path)) = id.split_once(':') else {
        return false;
    };
    let allowed = |c: char, slash: bool| {
        c.is_ascii_lowercase() || c.is_ascii_digit() || "_.-".contains(c) || (slash && c == '/')
    };
    !namespace.is_empty()
        && !path.is_empty()
        && namespace.chars().all(|c| allowed(c, false))
        && path.chars().all(|c| allowed(c, true))
}

/// The vanilla container game event for a zero crossing of a mod container's
/// opener count (`ContainerOpenersCounter`), if any.
pub(super) fn mod_container_zero_crossing_event(
    previous: u32,
    count: u32,
    block_present: bool,
) -> Option<&'static str> {
    if previous == 0 && count > 0 {
        Some("minecraft:container_open")
    } else {
        (previous > 0 && count == 0 && block_present).then_some("minecraft:container_close")
    }
}

fn dimension_id(dimension: LevelDimension) -> &'static str {
    match dimension {
        LevelDimension::Overworld => "minecraft:overworld",
        LevelDimension::Nether => "minecraft:the_nether",
        LevelDimension::End => "minecraft:the_end",
        LevelDimension::Custom(key) => key.id(),
    }
}

/// Server-level helpers for native mods.
#[allow(dead_code)]
impl GameLevel<'_> {
    /// Play a sound event for nearby players in this server level. The return
    /// value means queued, not heard. A `minecraft:` event must be registered:
    /// an unknown one is dropped at dispatch. Another namespace's event (a
    /// mod's, `mymod:machine_hum`) is sent by name, as vanilla sends a sound
    /// that isn't in its registry (`Holder.direct`, a variable range): players
    /// hear it if their resources define it (`assets/mymod/sounds.json`, a
    /// content mod's).
    pub(super) fn native_play_sound(
        &mut self,
        sound: &str,
        at: [f64; 3],
        source: usize,
        volume: f32,
        pitch: f32,
    ) -> bool {
        if !self.native_authoritative || !mod_sound_ok(sound, at, source, volume, pitch) {
            return false;
        }
        // `Level.playSound` draws `soundSeedGenerator.nextLong` at the call;
        // without a host nothing can be sent.
        let Some(seed) = self.sound_seeds.map(|hub| hub.next_sound_seed()) else {
            return false;
        };
        self.native_sounds.push(super::creatures::NativeSound {
            dimension: dimension_id(self.dimension),
            sound: sound.to_owned(),
            at,
            source: source as i32,
            volume,
            pitch,
            seed,
            except: None,
            entity: None,
        });
        true
    }

    /// Queue particles in this authoritative level. A zero count sends one
    /// directional particle. The return value means accepted, not delivered.
    /// Block particle types require their block state; item, trail and
    /// vibration particles require their option fields (stack, target,
    /// destination).
    /// `ParticleOptions::named("mymod:spark")` sends a mod's own type
    ///: Horizon clients draw it from the sprite
    /// set in the mod's `assets/<namespace>/particles/<path>.json`, a client
    /// without that file draws nothing, and vanilla clients aren't sent it.
    pub(super) fn native_send_particles(
        &mut self,
        options: &ParticleOptions,
        state: Option<BlockStateId>,
        at: [f64; 3],
        spread: [f64; 3],
        speed: f64,
        count: i32,
    ) -> bool {
        let state_ok = |id| self.registry.state(id).is_some();
        if !self.native_authoritative
            || !mod_particles_ok(options, state, state_ok, at, spread, speed)
        {
            return false;
        }
        self.native_particles
            .push(super::lan_particles::QueuedParticle {
                dimension: dimension_id(self.dimension),
                options: options.clone().into(),
                state,
                at,
                spread,
                speed: [speed; 3],
                count,
                randomization: 0,
                force: false,
            });
        true
    }
    /// `EntityBlock.newBlockEntity` of block `name`: a declared mod type
    /// starts with the data `native_block_entity` gives, a mod's sign, else
    /// Horizon's own. The one place both whole-block write paths make it.
    pub(super) fn new_block_entity(&self, name: &str) -> Option<BlockEntity> {
        let mut nbt = None;
        if horizon_client::block_entity_types::type_for(name).is_some() {
            self.native_block_entity(name, self.registry.default_state(name)?, &mut nbt);
        }
        block_entity_for_block(self.registry, self.facts, name, nbt.unwrap_or_default())
    }
    /// Creates a declared state-aware block entity from its actual state. No answer means
    /// no entity, except for the opted-in water cauldron, whose holder always exists.
    pub(super) fn new_block_entity_for_state(&self, state: BlockStateId) -> Option<BlockEntity> {
        let state_info = self.registry.state(state)?;
        let name = &state_info.name;
        if self.world.block_entities.stateful_entity(state.0) {
            let mut nbt = None;
            self.native_block_entity(name, state, &mut nbt);
            let nbt = if name == horizon_client::block_entity_types::WATER_CAULDRON {
                nbt.unwrap_or_default()
            } else {
                nbt?
            };
            return block_entity_for_block(self.registry, self.facts, name, nbt);
        }
        let mut entity = self.new_block_entity(name)?;
        entity.apply_state_mode(state_info.properties.get("mode").map(String::as_str));
        Some(entity)
    }
    /// Replaces the block at `pos` with `state` through `Level.setBlock`, as
    /// `Game::native_set_block` does for the Host, from a hook that gets the
    /// level's `ticks`: the old block's block entity is removed and the new
    /// block's is created in the write (`LevelChunk.setBlockState`), and the
    /// write's level events stay queued for the caller, in order; a mod block
    /// entity starts with the data `native_block_entity` gives. True when the block changed; false off an
    /// authoritative server, for a position that is not loaded or outside the
    /// build height, an invalid state, or an unchanged state. Never loads a
    /// chunk.
    /// `LevelWriteHost::update_neighbors`: the neighbour updates of a block change at `pos`
    /// (`Level.updateNeighborsAt` and its kin), run inside this write. False, with nothing
    /// done, off an authoritative level, unloaded, or for a `source` that is no block state.
    pub(super) fn write_update_neighbors(
        &mut self,
        ticks: &mut Ticks,
        pos: [i32; 3],
        source: BlockStateId,
        update: horizon_core::neighbour_update::NeighbourUpdate,
    ) -> bool {
        if !self.native_authoritative
            || !self.world.is_loaded_at(pos[0], pos[1], pos[2])
            || self.registry.state(source).is_none()
        {
            return false;
        }
        let b = self.behaviours;
        b.neighbour_update(
            self,
            ticks,
            BlockPos::new(pos[0], pos[1], pos[2]),
            b.block(source),
            update,
        );
        true
    }
    /// `LevelWriteHost::neighbor_changed`: `Level.neighborChanged` at `pos` for `source`'s
    /// block beside it, inside this write. False as for `write_update_neighbors`.
    pub(super) fn write_neighbor_changed(
        &mut self,
        ticks: &mut Ticks,
        pos: [i32; 3],
        source: BlockStateId,
    ) -> bool {
        if !self.native_authoritative
            || !self.world.is_loaded_at(pos[0], pos[1], pos[2])
            || self.registry.state(source).is_none()
        {
            return false;
        }
        let b = self.behaviours;
        b.neighbor_changed_at(
            self,
            ticks,
            BlockPos::new(pos[0], pos[1], pos[2]),
            b.block(source),
        );
        true
    }
    pub(super) fn native_set_block(
        &mut self,
        ticks: &mut Ticks,
        pos: [i32; 3],
        state: BlockStateId,
        flags: i32,
    ) -> bool {
        if !self.native_authoritative
            || !self.world.is_loaded_at(pos[0], pos[1], pos[2])
            || self.registry.state(state).is_none()
        {
            return false;
        }
        let at = BlockPos::new(pos[0], pos[1], pos[2]);
        let previous = self.world.block(pos[0], pos[1], pos[2]);
        let b = self.behaviours;
        let changed = b.set_block(self, ticks, at, state, flags);
        let landed = self.world.block(pos[0], pos[1], pos[2]);
        if !self.world.block_entities.stateful_entity(landed.0)
            && block_entity_to_create(self.facts, changed, previous, state, landed).is_some()
            && let Some(entity) = self.new_block_entity_for_state(landed)
        {
            put_block_entity(self.world, pos, entity);
        }
        changed
    }
    /// `Level.removeBlock`: replace a block with its fluid's legacy block.
    pub(super) fn remove_block_write(
        &mut self,
        ticks: &mut Ticks,
        pos: [i32; 3],
        moved: bool,
    ) -> bool {
        if !self.native_authoritative || !self.world.is_loaded_at(pos[0], pos[1], pos[2]) {
            return false;
        }
        self.behaviours
            .remove_block(self, ticks, BlockPos::new(pos[0], pos[1], pos[2]), moved)
    }
    /// Schedules a tick of `block` (a block name) at `pos` in `delay` game
    /// ticks, as a falling block's shape update schedules its fall
    /// (`ScheduledTickAccess.scheduleTick(pos, block, delay)`, normal
    /// priority); false for an unknown block or a position that isn't
    /// loaded. A tick of that block already queued there is kept and counts
    /// as scheduled. `ticks` is the hook's.
    pub(super) fn native_schedule_block_tick(
        &self,
        ticks: &mut Ticks,
        pos: [i32; 3],
        block: BlockKey,
        delay: i32,
    ) -> bool {
        let Some(block) = crate::game::api_values::behavior_block(block, self.behaviours) else {
            return false;
        };
        let at = BlockPos::new(pos[0], pos[1], pos[2]);
        let time = self.game_time();
        ticks.schedule_block(time, at, block, delay, TickPriority::Normal)
            != ScheduleResult::MissingChunk
    }
    /// Schedules a tick of `fluid` (`minecraft:water`, `minecraft:lava`,
    /// `minecraft:flowing_water`...) at `pos` in `delay` game ticks, as a
    /// waterlogged block's shape update schedules its water in 5
    /// (`ScheduledTickAccess.scheduleTick(pos, fluid, delay)`); false for
    /// an unknown fluid or a position that isn't loaded. A tick of that
    /// fluid already queued there is kept and counts as scheduled. `ticks` is
    /// the hook's.
    pub(super) fn native_schedule_fluid_tick(
        &self,
        ticks: &mut Ticks,
        pos: [i32; 3],
        fluid: &str,
        delay: i32,
    ) -> bool {
        let Some(kind) = FluidKind::from_name(fluid) else {
            return false;
        };
        let at = BlockPos::new(pos[0], pos[1], pos[2]);
        let time = self.game_time();
        ticks.schedule_fluid(time, at, kind, delay) != ScheduleResult::MissingChunk
    }
    /// The state `state` with its property `key` set to `value`, as a mod block
    /// builds the state it is placed in: `native_state_with_property(cable,
    /// "facing", "east")` (`BlockState.setValue`). A block's own declared
    /// properties (`state_properties` in its block file) are set the same way.
    /// `state` itself when the property already has that value; None when the
    /// block has no such property, or the property no such value.
    pub(super) fn native_state_with_property(
        &self,
        state: BlockStateId,
        key: &str,
        value: &str,
    ) -> Option<BlockStateId> {
        with_property(self.registry, state, key, value)
    }
    /// The block `state` is a state of (`BlockState.getBlock()`): its name,
    /// `mymod:cable`. `native_state_for_placement` is asked for every block
    /// placed and given the block's default state: compare this with your
    /// block to answer only for it. None for an unknown state.
    pub(super) fn native_state_block(&self, state: BlockStateId) -> Option<&str> {
        self.registry.state(state).map(|s| &*s.name)
    }
    /// Property `key` of block state `state` (a machine's `facing`), if it
    /// has one, as `native_state_with_property`'s partner read. A registry
    /// lookup, no access to the world: cheap even from a hook that only gets
    /// a `LevelHost` (`block_signal`, `is_signal_source`). None for an
    /// unknown state or a property it doesn't have.
    pub(super) fn native_state_property(&self, state: BlockStateId, key: &str) -> Option<&str> {
        state_property(self.registry, state, key)
    }
}

/// `EntityBlock.newBlockEntity` of block `name`: a declared mod type starting
/// with `initial` data, a mod's sign, else Horizon's own. Shared by the
/// Host's and a level hook's whole-block writes.
fn block_entity_for_block(
    registry: &BlockRegistry,
    facts: &horizon_client::blocks::BlockFacts,
    name: &str,
    initial: Compound,
) -> Option<BlockEntity> {
    if let Some(kind) = horizon_client::block_entity_types::type_for(name) {
        return Some(BlockEntity::Mod(Box::new(EngineBlockEntity::new(
            kind.to_owned(),
            ModBlockEntityFields {
                nbt: initial,
                ..Default::default()
            },
        ))));
    }
    // Undeclared content blocks retain their template's vanilla behaviour.
    // `SignBlock.newBlockEntity`: a mod's sign is one by its template's class.
    if !name.starts_with("minecraft:")
        && let Some(state) = registry.default_state(name)
        && let Some(form) = facts.get(state).sign_form()
    {
        let text = facts.sign_text(name).map_or_else(Default::default, |d| {
            horizon_client::signs::SignText {
                color: d.color,
                glowing: d.glowing,
                ..Default::default()
            }
        });
        return Some(BlockEntity::Sign(horizon_client::signs::SignData {
            hanging: form.hanging,
            front: text.clone(),
            back: text,
            ..Default::default()
        }));
    }
    BlockEntity::for_block(name)
}

/// After a `Level.setBlock` of `state` over `previous`: the block whose block
/// entity the write creates, when the write changed the block's name and the
/// new block landed.
fn block_entity_to_create(
    facts: &horizon_client::blocks::BlockFacts,
    changed: bool,
    previous: BlockStateId,
    state: BlockStateId,
    landed: BlockStateId,
) -> Option<String> {
    let new = &facts.get(state).name;
    (changed && facts.get(previous).name != *new && facts.get(landed).name == *new)
        .then(|| new.to_string())
}

/// Stores a new block entity at `pos`, keeping an existing one of the same kind.
fn put_block_entity(world: &mut horizon_client::world::World, pos: [i32; 3], entity: BlockEntity) {
    let key = (pos[0], pos[1], pos[2]);
    if world
        .block_entities
        .get(&key)
        .is_none_or(|existing| std::mem::discriminant(existing) != std::mem::discriminant(&entity))
    {
        world.block_entities.insert(key, entity);
    }
}

/// Helpers for native mods, kept as stable as the hook points.
// Native mods use these; nothing in Horizon does.
#[allow(dead_code)]
impl Game<'_> {
    /// Sets a block in the current authoritative level through `Level.setBlock`.
    /// Returns false for another dimension, an invalid state, or no change.
    /// `flags` selects vanilla's neighbour, shape and client updates. A block
    /// entity block gets its block entity.
    pub(super) fn native_set_block(
        &mut self,
        dimension: &str,
        pos: [i32; 3],
        state: BlockStateId,
        flags: i32,
    ) -> bool {
        // A mod's write is the mod's (`block_changed_by`).
        horizon_world::level::change_cause::scope(super::block_change_cause::mod_cause, || {
            self.native_set_block_caused(dimension, pos, state, flags)
        })
    }

    fn native_set_block_caused(
        &mut self,
        dimension: &str,
        pos: [i32; 3],
        state: BlockStateId,
        flags: i32,
    ) -> bool {
        if (self.serving.is_none() && self.options.dedicated.is_none())
            || dimension != self.dim.id()
            || self.pack.assets.registry.state(state).is_none()
        {
            return false;
        }
        let before = self.world.block(pos[0], pos[1], pos[2]);
        let changed =
            self.with_level(|_, level, ticks| level.native_set_block(ticks, pos, state, flags));
        if changed {
            self.note_unjournaled_block(pos, before, state);
        }
        let _ = self.process_level_events();
        changed
    }
    /// The item entities of the server level `dimension` whose box meets
    /// the box `min`..`max`, in the level's order: vanilla's
    /// `EntityGetter.getEntitiesOfClass(ItemEntity.class, box, ENTITY_STILL_ALIVE)`, as a
    /// hopper's `getItemsAtAndAbove` asks for its block and the one above
    /// (`[x, y, z]`..`[x + 1, y + 2, z + 1]`). Empty for a level not in place
    /// (as `native_set_block`) and on a client of a server.
    pub(super) fn native_item_entities(
        &self,
        dimension: &str,
        min: [f64; 3],
        max: [f64; 3],
    ) -> Vec<NativeItemEntity> {
        if (self.serving.is_none() && self.options.dedicated.is_none())
            || dimension != self.dim.id()
        {
            return Vec::new();
        }
        self.dropped
            .iter()
            .filter(|e| e.stack.count > 0 && box_meets(&e.bounds(), min, max))
            .map(|e| NativeItemEntity {
                id: e.id,
                position: [e.position.x, e.position.y, e.position.z],
                stack: e.stack.clone(),
                // The helper exposes an unsigned delay; keep its projection.
                pickup_delay: e.pickup_delay.clamp(0, i64::from(u32::MAX)) as u32,
            })
            .collect()
    }
    /// Runs `change` on the mod block entity at `pos` (a generator charging
    /// the machine beside it) and returns what it returns; none for any
    /// other block entity, and for the one ticking now, which is out of the
    /// world. Afterwards, as its `setChanged` would, its chunk is saved next
    /// time and, when its items changed, comparators read it again.
    pub(super) fn native_with_mod_block_entity<R>(
        &mut self,
        pos: [i32; 3],
        change: impl FnOnce(&mut EngineBlockEntity) -> R,
    ) -> Option<R> {
        let key = (pos[0], pos[1], pos[2]);
        let Some(BlockEntity::Mod(m)) = self.world.block_entities.get_mut(&key) else {
            return None;
        };
        if m.id().is_empty() {
            return None;
        }
        let items = m.items.clone();
        let out = change(m);
        let moved = m.items != items;
        self.world.mark_dirty((key.0 >> 4, key.2 >> 4));
        if moved {
            self.container_changed(key);
        }
        Some(out)
    }
    /// This `Game` is the window's, not a server's.
    pub(super) fn native_window(&self) -> bool {
        self.options.execution_role == ExecutionRole::Client
    }
    /// `ParticleEngine.countParticles`: every live group. Horizon keeps vanilla's groups
    /// apart: ordinary particles, firework starters and elder guardians in the engine,
    /// and ITEM_PICKUP in `pickups`.
    pub(super) fn client_particle_count(&self) -> usize {
        self.particles.group_count() + self.pickups.live.len()
    }
    /// `ParticleEngine.clearParticles` over every group Horizon keeps apart: the engine's
    /// particles, starters, queue and emitters, the item pickups and the elder guardian
    /// apparition. Leaving a level and switching levels clear through it too.
    pub(super) fn clear_client_particles(&mut self) {
        self.mod_clear_particles.set(false);
        self.particles.clear();
        self.pickups.clear();
    }
    /// Applies a client mod's `clear_particles` if one is waiting. Called at the start of
    /// each particle tick, after `RenderFrameEvent.Pre`, and at particle extraction, after
    /// HUD, screen and entity callbacks. Extraction also discards its geometry if a model
    /// callback asks to clear while it is being built, even while paused or tick-frozen.
    pub(super) fn apply_mod_particle_clear(&mut self) {
        if self.mod_clear_particles.take() {
            self.clear_client_particles();
        }
    }
    /// Starts the HUD pass for the mods' layers and elements; none draw while the HUD is hidden.
    pub(super) fn begin_hud_layers(&mut self, show_hud: bool) {
        self.hud_layer_next = show_hud.then_some(0);
        self.hud_pass.begin();
    }
    /// Draws the mod layers above the last vanilla layer drawn.
    pub(super) fn end_hud_layers(&mut self, batch: &mut HudBatch) {
        self.draw_mod_gui_layers(None, batch);
        self.hud_layer_next = None;
    }
    /// Takes back what the elements drew whose parent drew nothing this frame
    /// (`register_hud_elements`), once the open screen drew: the chat screen draws the chat layer.
    pub(super) fn settle_hud_elements(&mut self, batch: &mut HudBatch) {
        let order = horizon_client::gui_layers::order();
        for (element, vertices) in self.hud_pass.hidden(order) {
            batch.remove(vertices);
            self.hud_layers_drawn.forget(element);
        }
    }
    /// Draws one vanilla HUD layer between the mods' hooks: first the mods' layers
    /// placed below it (`draw_mod_gui_layers`), then `native_gui_layer_pre` (which
    /// may hide it), the layer, then `native_gui_layer_post`. `None` when a mod hid
    /// the layer. Where the layer itself drew is kept for `hud_layer_bounds`.
    pub(super) fn gui_layer<R>(
        &mut self,
        layer: &str,
        batch: &mut HudBatch,
        draw: impl FnOnce(&mut Self, &mut HudBatch) -> R,
    ) -> Option<R> {
        self.draw_mod_gui_layers(Some(layer), batch);
        let mut canceled = false;
        self.native_gui_layer_pre(layer, batch, &mut canceled);
        let start = batch.vertices.len();
        let drawn = (!canceled).then(|| draw(self, batch));
        let vertices = batch.vertices.get(start..).unwrap_or_default();
        self.hud_layers_drawn.record(layer, vertices);
        let order = horizon_client::gui_layers::order();
        if order.has_elements()
            && !vertices.is_empty()
            && let Some(at) = order.position(layer)
        {
            self.hud_pass.drew(at);
        }
        self.native_gui_layer_post(layer, batch);
        drawn
    }
    /// `GuiLayerManager.renderInner` for the mods' layers (`native_register_gui_layers`,
    /// `native_register_hud_elements`) not drawn yet this frame and placed below vanilla layer `until`, or for all that are left
    /// with `None`, at the HUD's end. Each fires `native_gui_layer_pre` (which may hide it),
    /// `native_gui_layer_draw`, then `native_gui_layer_post`, as a vanilla layer does. So a
    /// vanilla layer that is not drawn this frame keeps its place: the mods' layers around it
    /// draw at the next layer that is. Nothing while the HUD is hidden, and nothing to look up
    /// when no mod registered a layer.
    pub(super) fn draw_mod_gui_layers(&mut self, until: Option<&str>, batch: &mut HudBatch) {
        let order = horizon_client::gui_layers::order();
        let Some(next) = self.hud_layer_next.filter(|_| order.has_mod_layers()) else {
            return;
        };
        let end = match until {
            Some(layer) => match order.position(layer) {
                Some(at) => at,
                None => return,
            },
            None => order.len(),
        };
        for at in next..end {
            let Some(layer) = order.mod_layer(at) else {
                continue;
            };
            let first = batch.vertices.len();
            let mut canceled = false;
            self.native_gui_layer_pre(layer, batch, &mut canceled);
            if !canceled {
                let start = batch.vertices.len();
                self.native_gui_layer_draw(layer, batch);
                let vertices = batch.vertices.get(start..).unwrap_or_default();
                self.hud_layers_drawn.record(layer, vertices);
                if !vertices.is_empty() {
                    self.hud_pass.drew(at);
                }
            }
            self.native_gui_layer_post(layer, batch);
            self.hud_pass.added(order, at, first..batch.vertices.len());
        }
        // Past `until` itself: it is drawn next, by `gui_layer`.
        self.hud_layer_next = Some(next.max(end + usize::from(until.is_some())));
    }
    /// Whether a box in `corner` shows: F3's debug screen takes both top
    /// corners (its left and right columns), and a bottom corner while one
    /// of its charts is drawn there.
    pub(in crate::game) fn native_corner_shown(&self, corner: Corner) -> bool {
        let charts = self.debug_charts.corners(!self.has_singleplayer_server());
        !debug_takes(corner, self.debug, charts)
    }
    /// A mod's own screen closes (Escape, or `mod_screen_close`).
    pub(super) fn close_mod_screen(&mut self) {
        if self.screen == Screen::Mod {
            if self.mod_screen_menu().is_some() {
                self.set_screen(Screen::Inventory);
                if self.screen == Screen::Mod {
                    // `screen_opening` kept it open (or replaced it with another mod screen).
                    return;
                }
                self.pad_clear_focus();
                self.native_mod_screen = None;
                self.native_mod_screen_menu = None;
                self.native_replaced_screen = None;
                self.mod_screen_detached_menu = None;
                return;
            }
            let creative =
                self.native_replaced_screen == Some(ReplacedScreen::Stock(Screen::Creative));
            self.set_screen(Screen::Playing);
            if self.screen == Screen::Mod {
                // `screen_opening` kept it open.
                return;
            }
            if creative {
                // Stock creative Escape clears carried, pad focus and the mod browser.
                self.pad_clear_focus();
                self.mod_browser_closed();
                self.carried = None;
            }
            if self.title.is_none() {
                self.capture(true);
            }
        }
        self.native_mod_screen = None;
        self.native_mod_screen_menu = None;
        self.native_replaced_screen = None;
        // Removed now (or never up): the detached menu drops with the
        // screen. Kept by a veto, the early return above leaves it up
        // until a later close removes the screen.
        self.mod_screen_detached_menu = None;
    }
    /// A data file of the game's resources, content mods' included
    /// (`data/mymod/machines.json`), when there is one: what a mod's content
    /// says, read at runtime. Only relative paths of plain names. API 20.
    pub(super) fn native_data(&self, path: &str) -> Option<Vec<u8>> {
        let plain = |p: &str| !p.is_empty() && p != "." && p != ".." && !p.contains('\\');
        if !path.starts_with("data/") || !path.split('/').all(plain) {
            return None;
        }
        fs::read(self.options.resources.join(path)).ok()
    }
    pub(super) fn native_block_collision_in(
        &self,
        world: &horizon_client::world::World,
        pos: [i32; 3],
    ) -> Vec<[f64; 6]> {
        crate::game::native_block_state_reads::voxel_shape_boxes(
            &self.block_collision_shape_in(world, pos),
        )
    }
    /// The window's width and height in physical pixels, independent of GUI
    /// scale; none on a server or when no window exists.
    pub(super) fn native_physical_window_size(&self) -> Option<[u32; 2]> {
        let size = self.window.as_ref()?.inner_size();
        Some([size.width, size.height])
    }
    /// The areas the game itself draws beside the open screen's window: the
    /// container build's, or the frame's own arithmetic with no build yet.
    fn screen_own_exclusion(&self, batch: &HudBatch) -> Vec<[f32; 4]> {
        if !matches!(self.screen, Screen::Inventory | Screen::Creative) {
            return Vec::new();
        }
        match self.built_container(batch) {
            Some(layout) => layout.exclusion(),
            None => self.container_layout(batch).exclusion(),
        }
    }
    /// The player, in a world.
    pub(super) fn native_player(&self) -> Option<NativePlayer> {
        let p = self.player.as_ref()?;
        Some(NativePlayer {
            x: p.position.x,
            y: p.position.y,
            z: p.position.z,
            yaw: self.yaw,
            pitch: self.pitch,
            dimension: self.dim.id(),
        })
    }
    /// The frame counter: frames in the last second, the slowest frame and
    /// the 1% low of the last 5 seconds, in frames per second.
    pub(super) fn native_frame_rate(&self) -> (u32, u32, u32) {
        self.frame_reading()
    }
    /// Attack and use clicks in the last second.
    pub(super) fn native_clicks(&mut self) -> (u32, u32) {
        self.click_reading()
    }
    /// A line in chat from the client.
    pub(super) fn native_chat(&mut self, text: &str) {
        let focused = self.chat_focused();
        let line = Text::literal(text);
        let ticks = self.visual_ticks();
        let atlas = &self.gui.atlas;
        self.ui
            .chat
            .add(atlas, line, None, ChatSource::Client, ticks, focused);
    }
    /// A native mod's own folder: `horizon-mods/.horizon-mod-data/<id>/`,
    /// where the WebAssembly mod of the same id kept its storage, so a
    /// player's settings carry over. Not created here.
    pub(super) fn native_data_dir(&self, mod_id: &str) -> PathBuf {
        self.mods
            .data_root
            .get_or_init(Self::mod_data_root)
            .join(mod_id)
    }
    pub(super) fn mod_data_root() -> PathBuf {
        Self::game_dir()
            .join(mod_list::DIR)
            .join(".horizon-mod-data")
    }
    /// The game's `config/` folder beside `options.txt`, shared by every mod
    /// as on Fabric and NeoForge. The same folder on the window, its server
    /// thread and a LAN host; a dedicated server's is in its own folder,
    /// beside `server.properties`. Made when missing. Mods reach their own
    /// files in it through `Host::config_files`.
    pub(super) fn native_config_dir() -> std::io::Result<PathBuf> {
        config_dir(&Self::game_dir())
    }
    /// Shows these recipes in the panel instead of its items, as many as
    /// fit a page, under `title` and a back button, with a row of `tabs`
    /// (each an icon; `tab` is the selected one) between them. At most 4096
    /// recipes and 64 tabs; no recipes shows the items again. The same title
    /// and tab again keep the page the player turned to.
    pub(super) fn native_panel_recipes(
        &mut self,
        mod_id: &str,
        title: &str,
        tabs: Vec<mod_api::Stack>,
        tab: u32,
        views: Vec<NativeRecipeView>,
    ) {
        let page = RecipePage::new(title, tabs, tab, views);
        self.panel.show_recipes(mod_id, page);
    }
    /// No world is open: a client without a player (the title screen). A
    /// server's `Game` (the server thread, a dedicated server, a LAN host)
    /// has no player of its own, and is always in its world.
    fn outside_world(&self) -> bool {
        self.player.is_none() && self.options.execution_role.is_client()
    }
    /// Every item and recipe the game knows, made once (the same for every
    /// call); none outside a world. They are the window's own (the content
    /// mods' and vanilla's), with the server's recipes of the types a mod had
    /// it send (`native_datapack_sync`) in their place; made again when those
    /// arrive (`native_recipes_received`).
    pub(super) fn native_recipes(&mut self) -> Option<Arc<NativeRecipes>> {
        self.player.as_ref()?;
        self.made_recipes()
    }
}
