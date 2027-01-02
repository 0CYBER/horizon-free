// Included in commands/mod.rs to preserve its existing module scope.

impl Game<'_> {
    pub(super) fn kill_target(&mut self, t: Target) {
        // An entity in another level is killed in the level that holds it.
        let _ = self.in_target_level(t, |g| g.kill_target_in_level(t));
    }
    pub(super) fn kill_target_in_level(&mut self, t: Target) {
        // Only the entity that stayed behind dies (`LivingEntity.die` ignores a removed one).
        if self.left_entity(t).is_some() {
            return;
        }
        // Entity.kill (BlockAttachedEntity.kill; ArmorStand's generic_kill hit,
        // which bypasses its invulnerability; a vehicle is no LivingEntity):
        // removed, then ENTITY_DIE by the entity itself. Mobs post theirs as
        // they die, the dragon on its own path, and EndCrystal.kill posts it
        // after onDestroyedBy. The source is captured before the removal: an
        // armor stand is living (wardens can't target it) and its UUID is the source, and a dropped item
        // keeps its stack's ItemEntity.dampensVibrations.
        let died = (!matches!(
            t,
            Target::Player
                | Target::Guest(_)
                | Target::Mob(_)
                | Target::Crystal(_)
                | Target::Dragon(_)
        ))
        .then(|| self.target_position(t))
        .flatten();
        let mut context = self.who_context(None, None);
        context.living = matches!(t, Target::Stand(_));
        if let Target::Stand(id) = t {
            context.source_uuid = Some(self.uuid_for(id));
        }
        if let Target::Item(id) = t {
            context.dampens = self.dropped.iter().find(|i| i.id == id).is_some_and(|i| {
                self.res
                    .items()
                    .item_in_tag("minecraft:dampens_vibrations", &i.stack.item)
            });
        }
        // `Entity.setRemoved` gets the passengers off a killed vehicle at once.
        // A mob keeps them until its death ends, and `kill_vehicle_object`
        // sees to a boat's and a minecart's.
        let vehicle = (!matches!(
            t,
            Target::Player
                | Target::Guest(_)
                | Target::Mob(_)
                | Target::Dragon(_)
                | Target::General(_)
                | Target::Boat(_)
                | Target::Cart(_)
                | Target::Knot(_)
                | Target::DragonPart(_)
        ))
        .then(|| {
            let id = crate::game::native_entities::target_id(t)?;
            Some((id, self.target_position(t)?[1]))
        })
        .flatten();
        match t {
            Target::General(id) => {
                // Use the same removal journal, passenger notifications and
                // deferred row sweep as EntityRef::remove, including in a part.
                let Some(entity) = self.entity(id) else {
                    return;
                };
                if self.level_entity(id as i32) != Some(t)
                    || !self.entity_remove(entity, mod_api::RemovalReason::Killed)
                {
                    return;
                }
            }
            Target::Guest(conn) => {
                self.for_player(t, |g| g.kill_target(Target::Player));
                // `LivingEntity.kill` runs `die` inside the command, so the
                // death message precedes /kill's feedback (#20506).
                if let Some(gi) = self.guest_index(conn) {
                    self.guest_die(gi, conn);
                }
            }
            Target::Player => {
                if let Some(p) = self.player.as_mut() {
                    let _ = p.set_health(0.0, false);
                }
                self.ui.death_cause = Some("death.attack.genericKill".into());
                // As above, on the host's own guest row (the memory
                // guest): the row's health is synced first, as the tick's
                // sync would do, and `guest_die` reads the cause from the
                // row's play state, so it is set there too and the ui copy
                // cleared once the death has consumed it (a mod-cancelled
                // death keeps it for the tick's retry). Inside a guest's
                // own turn the death stays next-tick: `guest_die` would
                // re-enter that guest's turn.
                let dying = match self.lan_acting {
                    Some(_) => None,
                    None => {
                        let own = self
                            .level
                            .player_uuid
                            .map(horizon_client::lan::playerdata::ints_uuid);
                        self.lan.as_ref().and_then(|host| {
                            host.hub
                                .guests
                                .iter()
                                .position(|g| Some(g.uuid) == own)
                                .map(|gi| (gi, host.hub.guests[gi].conn))
                        })
                    }
                };
                if let Some((gi, conn)) = dying {
                    let health = self.player.as_ref().map_or(0.0, |p| p.health.health());
                    if let Some(host) = self.lan.as_mut() {
                        host.play.entry(conn).or_default().death_cause =
                            Some("death.attack.genericKill".into());
                        host.hub.guests.update(gi, |g| g.health = health);
                    }
                    self.guest_die(gi, conn);
                    let dead = self
                        .lan
                        .as_ref()
                        .is_some_and(|host| host.hub.guests[gi].dead);
                    if dead {
                        self.ui.death_cause = None;
                    }
                }
            }
            Target::Mob(id) => {
                // LivingEntity.kill: `hurtServer` with a generic_kill hit of Float.MAX_VALUE, as
                // /damage hurts (hurt time, death message); the type bypasses invulnerability and
                // totems and deals no knockback. The death ticks start on the next tick.
                let alive = self.mobs.iter().any(|m| m.id == id && m.alive());
                if alive {
                    let kill = horizon_client::mobs::DamageKind::GenericKill;
                    self.command_damage_mob(id, f32::MAX, horizon_client::mobs::Damage::of(kill));
                }
                let killed = self
                    .mobs
                    .iter()
                    .find(|m| m.id == id && !m.alive())
                    .filter(|_| alive)
                    .cloned();
                // The hit runs LivingEntity.die before the command returns:
                // its ENTITY_DIE, loot and experience come now, not in the
                // next tick's deaths, which skip it (as a frog's bite does).
                if let Some(m) = killed
                    && !m.removed
                    && self.died.insert(id)
                {
                    self.mob_died(&m);
                }
            }
            Target::Item(id) => {
                if let Some(i) = self.dropped.iter().position(|i| i.id == id) {
                    self.remove_dropped(i);
                }
            }
            Target::Orb(id) => self.orbs.retain(|o| o.id != id),
            Target::Projectile(id) => self.remove_projectile(id),
            Target::Stand(id) => self.armor_stands.retain(|a| a.id != id),
            Target::Frame(id) => {
                // ItemFrame.onKilled.
                if let Some(frame) = self.item_frames.iter().find(|f| f.id == id).cloned() {
                    self.remove_framed_map(&frame);
                }
                self.item_frames.retain(|f| f.id != id);
            }
            Target::Painting(id) => self.paintings.retain(|p| p.id != id),
            Target::Boat(_) | Target::Cart(_) => {
                if !self.kill_vehicle_object(t) {
                    return;
                }
            }
            Target::Other(id) => {
                self.others.retain(|o| o.id != id);
                self.summoned_knot_removed(id);
                self.forget_destroyed_entity(id);
            }
            Target::Fangs(id) => self.fangs.list.retain(|f| f.id != id),
            Target::Crystal(id) => self.kill_crystal(id),
            Target::Dragon(id) => self.kill_dragon(id),
            Target::Tnt(id) => self.tnts.retain(|t| t.id != id),
            Target::Cushion(id) => self.kill_cushion(id),
            Target::Falling(id) => self.falling.retain(|f| f.id != id),
            Target::Rocket(id) => self.rockets.retain(|r| r.id != id),
            Target::Trident(id) => self.tridents.retain(|t| t.id != id),
            Target::Spawner(id) => self.remove_ominous_spawner(id),
            Target::Cloud(id) => self.remove_breath_cloud(id),
            Target::Hook(id) => self.remove_fishing_hook(id),
            Target::Knot(_) => {}
            // No command names a part, and `kill` on one would not stop its dragon.
            Target::DragonPart(_) => {}
        }
        // `ServerLevel.EntityCallbacks.onDestroyed`: their scores and team leave with them, so
        // the next command of the same tick no longer sees those.
        if let Target::Item(id)
        | Target::Orb(id)
        | Target::Stand(id)
        | Target::Frame(id)
        | Target::Painting(id)
        | Target::Boat(id)
        | Target::Cart(id)
        | Target::Fangs(id)
        | Target::Crystal(id)
        | Target::Cushion(id)
        | Target::Dragon(id)
        | Target::Tnt(id)
        | Target::Falling(id)
        | Target::Rocket(id)
        | Target::Trident(id)
        | Target::Hook(id) = t
        {
            self.score_destroyed_vehicle_once(id);
        }
        if let Some((id, y)) = vehicle {
            self.dismount_removed_passengers(id, Some(y));
        }
        if let Some(at) = died {
            self.post_game_event("minecraft:entity_die", at, context);
        }
        self.native_leaves_flush();
    }
    fn cmd_kill(&mut self, ctx: &Context) -> R<i32> {
        let targets = if ctx.get("targets").is_some() {
            without_knots(self.entities(ctx, "targets", false)?)?
        } else {
            vec![self.implied(false)?]
        };
        let mut names: Vec<Text> = Vec::new();
        for &t in &targets {
            // The name of an entity in another level is read there. The message is built after
            // the kill, when all but a dying mob are removed.
            let read = |g: &mut Self| {
                g.removed_display_name(t)
                    .unwrap_or_else(|| g.target_name(t))
            };
            let name = match self.in_target_level(t, read) {
                Some(name) => name,
                None => read(self),
            };
            names.push(name);
        }
        for &t in &targets {
            self.kill_target(t);
        }
        let message = if targets.len() == 1 {
            Text::translate("commands.kill.success.single", &[names[0].clone()])
        } else {
            Text::tr("commands.kill.success.multiple", &[&targets.len()])
        };
        self.feedback(message);
        Ok(targets.len() as i32)
    }
    /// `SummonCommand.createEntity`: Peaceful admission uses the entity-type
    /// policy for both forms, independently of the mob category.
    fn cmd_summon(&mut self, ctx: &Context) -> R<i32> {
        /// The CustomName an NBT argument gives the entity (`Entity.load`
        /// reads it with `ComponentSerialization.CODEC`: a string, a non-empty
        /// list or a compound with one of the content types' fields; anything
        /// else loads no name).
        fn summon_custom_name(nbt: &str) -> Option<Text> {
            use horizon_core::nbt::Tag;
            const CONTENTS: [&str; 9] = [
                "type",
                "text",
                "translate",
                "keybind",
                "score",
                "selector",
                "nbt",
                "sprite",
                "player",
            ];
            let (tag, _) = horizon_core::nbt::parse_snbt(nbt).ok()?;
            let name = horizon_client_core::block_entity_nbt::component(tag.get("CustomName")?)
                .filter(|n| match n {
                    Tag::List(l) => !l.is_empty(),
                    Tag::Compound(c) => CONTENTS.iter().any(|k| c.contains_key(&(*k).into())),
                    _ => true,
                })?;
            Some(horizon_client::scoreboard::comp_text(
                &horizon_client::scoreboard::tag_to_json(&name),
            ))
        }
        let Some(Arg::Resource(kind)) = ctx.get("entity").cloned() else {
            return Ok(0);
        };
        summon::summonable(&kind)?;
        let pos = self
            .position_arg(ctx, "pos")
            .unwrap_or(self.source_position());
        self.summon_checks(&kind, pos)?;
        let short = kind.trim_start_matches("minecraft:").to_owned();
        if let Some(Arg::Str(nbt)) = ctx.get("nbt").cloned() {
            // `SummonCommand.createEntity` loads every summon the same way,
            // and a lightning bolt is no `Mob` for `finalize` to finish and
            // `EntityTypes.LIGHTNING_BOLT` is `.noSave()`: with an NBT
            // argument it is still the transient bolt its factory makes,
            // striking and expiring, never a saved loaded entity. The
            // compound's UUID is read as `Entity.load` reads it: one an
            // entity in the level (a live bolt included) holds refuses the
            // summon at `tryAddFreshEntityWithPassengers`. Passengers the
            // compound names ride a vanilla bolt only until it discards;
            // Horizon's rider rules refuse riders under a no-save vehicle,
            // so none join here either.
            if short == "lightning_bolt" {
                let (tag, _) = horizon_core::nbt::parse_snbt(&nbt)
                    .map_err(|e| err("argument.nbt.invalid", &[&e]))?;
                if !matches!(tag, horizon_core::nbt::Tag::Compound(_)) {
                    return Err(err("argument.nbt.expected.compound", &[]));
                }
                let uuid = horizon_client::entity_nbt::uuid(&tag);
                if uuid.is_some_and(|u| {
                    self.target_with_uuid(u)
                        .is_some_and(|t| t != Target::Player)
                        || self.bolts.iter().any(|b| b.uuid == Some(u))
                }) {
                    return Err(err("commands.summon.failed.uuid", &[]));
                }
                let block = [
                    pos[0].floor() as i32,
                    pos[1].floor() as i32,
                    pos[2].floor() as i32,
                ];
                if !self.lightning_strike_allowed(self.lan_acting_uuid, block, "command") {
                    return Err(err("commands.summon.failed", &[]));
                }
                self.spawn_bolt(pos, false);
                let name = self.summoned_bolt_name(uuid, summon_custom_name(&nbt));
                self.feedback(Text::translate("commands.summon.success", &[name]));
                return Ok(1);
            }
            // With an NBT argument the entity is built from it, unfinalized.
            let before = self.spawned_mark();
            let name = match self.summon_with_nbt(&kind, pos, &nbt)? {
                // Their saved compound keeps a CustomName that `Entity.load` refuses.
                Some(target @ (Target::Fangs(id) | Target::Cloud(id) | Target::Orb(id))) => {
                    let _ = self.uuid_for(id);
                    let name =
                        summon_custom_name(&nbt).unwrap_or_else(|| data::summon_type_name(&kind));
                    self.named_display_name(target, &name)
                }
                Some(target) => self.summoned_name(target),
                // An item with no stack, which never joins the level.
                None if self.spawned_mark() != before => {
                    summon_custom_name(&nbt).unwrap_or_else(|| data::summon_type_name(&kind))
                }
                None => return Err(err("commands.summon.failed", &[])),
            };
            self.feedback(Text::translate("commands.summon.success", &[name]));
            return Ok(1);
        }
        let name;
        if kind == "minecraft:ender_dragon" || self.res.mob_types().contains_key(&kind) {
            let id = self
                .spawn_mob_spawned(
                    &short,
                    pos,
                    super::creatures::SpawnSite::Finalizing(
                        horizon_client::mobs::spawn_rules::Reason::Command,
                    ),
                )
                .ok_or_else(|| err("commands.summon.failed.uuid", &[]))?;
            // `spawn_dragon_spawned` gives the level's dragon id, not a mob's.
            name = self.summoned_name(if kind == "minecraft:ender_dragon" {
                Target::Dragon(id)
            } else {
                Target::Mob(id)
            });
        } else {
            match short.as_str() {
                "experience_orb" => {
                    // `EntityType`'s factory, `new ExperienceOrb(EntityType, Level)`,
                    // which only `snapTo`s: the position is kept, even in a block.
                    self.next_entity += 1;
                    let at = Vec3::new(pos[0], pos[1], pos[2]);
                    let orb = horizon_client::entities::ExperienceOrb::new(
                        self.next_entity,
                        at,
                        Vec3::ZERO,
                        0,
                    );
                    let (_, uuid) = crate::game::item_entities::orb_random();
                    let id = orb.id;
                    self.persist.uuids.insert(id, uuid);
                    self.orbs.push(orb);
                    // tryAddFreshEntityWithPassengers refused: ERROR_DUPLICATE_UUID.
                    if !self.native_joins_flush(false, id) {
                        return Err(err("commands.summon.failed.uuid", &[]));
                    }
                    name = self.summoned_name(Target::Orb(id));
                }
                "lightning_bolt" => {
                    let block = [
                        pos[0].floor() as i32,
                        pos[1].floor() as i32,
                        pos[2].floor() as i32,
                    ];
                    if !self.lightning_strike_allowed(self.lan_acting_uuid, block, "command") {
                        return Err(err("commands.summon.failed", &[]));
                    }
                    self.spawn_bolt(pos, false);
                    name = self.summoned_bolt_name(None, None);
                }
                "end_crystal" => {
                    // EndCrystal's constructor takes an id from the entity
                    // counter, draws `time` from its own random, and shows its base.
                    self.next_entity += 1;
                    let at = Vec3::new(pos[0], pos[1], pos[2]);
                    let time = super::dragon::Crystal::initial_time(at, self.clock.still());
                    let crystal = super::dragon::Crystal::new(self.next_entity, at, true, time);
                    let id = crystal.id;
                    self.crystals.push(crystal);
                    // tryAddFreshEntityWithPassengers refused: ERROR_DUPLICATE_UUID.
                    if !self.native_joins_flush(false, self.next_entity) {
                        return Err(err("commands.summon.failed.uuid", &[]));
                    }
                    name = self.summoned_name(Target::Crystal(id));
                }
                _ if super::minecarts::CartKind::from_id(&kind).is_some() => {
                    let cart_kind = super::minecarts::CartKind::from_id(&kind)
                        .unwrap_or(super::minecarts::CartKind::Rideable);
                    let mut cart = self.new_minecart(cart_kind, Vec3::new(pos[0], pos[1], pos[2]));
                    // SummonCommand.createEntity loads even an empty compound, so a
                    // spawner minecart's BaseSpawner.load runs: SpawnPotentials becomes
                    // WeightedList.of(new SpawnData()).
                    if cart.spawner.is_some() {
                        use horizon_client::mobs::spawner::{Spawner, SpawnerExt};
                        let empty = horizon_core::nbt::Tag::Compound(Default::default());
                        cart.spawner = Some(Box::new(Spawner::load(&empty)));
                    }
                    let id = cart.id;
                    self.carts.push(cart);
                    if !self.native_joins_flush(false, id) {
                        return Err(err("commands.summon.failed.uuid", &[]));
                    }
                    name = self.summoned_name(Target::Cart(id));
                }
                // SummonCommand.createEntity: any other type from an empty compound.
                _ => {
                    let before = self.spawned_mark();
                    name = match self.summon_with_nbt(&kind, pos, "{}")? {
                        Some(target) => self.summoned_name(target),
                        // Spawned as a kind no command target stands for
                        // (primed TNT, falling blocks, projectiles).
                        None if self.spawned_mark() != before => data::summon_type_name(&kind),
                        None => return Err(err("commands.summon.failed", &[])),
                    };
                }
            }
        }
        self.feedback(Text::translate("commands.summon.success", &[name]));
        Ok(1)
    }
    /// `Entity.getDisplayName` of a new entity, with the UUID that `Entity`'s constructor gives it.
    fn summoned_name(&mut self, t: Target) -> Text {
        if let Some(id) = super::native_entities::target_id(t)
            && self.target_known_uuid(t).is_none()
        {
            let _ = self.uuid_for(id);
        }
        self.target_name(t)
    }
    /// `Entity.getDisplayName` of the bolt just spawned, with the UUID and CustomName of its
    /// compound. Without one it gets a UUID now, as `Entity`'s constructor gives it.
    fn summoned_bolt_name(&mut self, uuid: Option<[i32; 4]>, custom: Option<Text>) -> Text {
        let uuid = uuid.unwrap_or_else(horizon_client::save::random_uuid);
        if let Some(bolt) = self.bolts.last_mut() {
            bolt.uuid = Some(uuid);
        }
        let name =
            custom.unwrap_or_else(|| Text::translate("entity.minecraft.lightning_bolt", &[]));
        self.uuid_display_name(&name, "minecraft:lightning_bolt", Some(uuid))
    }
    /// What changes when an entity spawns, kinds that take their id only
    /// when first tracked (primed TNT, falling blocks, projectiles)
    /// included: a summon compares it before and after.
    fn spawned_mark(&self) -> (u32, usize) {
        (
            self.next_entity,
            self.tnts.len()
                + self.falling.len()
                + self.creatures.projectiles.len()
                + self.rockets.len()
                + self.tridents.len(),
        )
    }
}
