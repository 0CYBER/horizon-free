// Included in creatures/mod.rs to preserve its existing module scope.
// Projectile collision handling, arrow events, pearl teleports, and block/vehicle impacts.

impl Game<'_> {
    /// `ServerPlayer.hurtServer` checks the shooter's team before projectile damage.
    pub(super) fn projectile_hit_on_host_allowed(&mut self, shooter: u32) -> bool {
        let attacker = self
            .lan
            .as_ref()
            .and_then(|host| host.hub.guest(shooter))
            .and_then(|g| self.score.board.players_team(&g.name));
        self.player_may_harm(self.player_team(), attacker)
            && self.secondary_hit_on_host_allowed(shooter)
    }
    /// `LivingEntity.hurtServer`'s `setLastHurtByPlayer` for a projectile a
    /// player owns (a fireball they turned back): the kill is theirs, so a
    /// guest's (the host on its server thread too) reaches their statistics
    /// and `player_killed_entity`, as the arrow's hit does.
    pub(super) fn player_hurt_mob(&mut self, p: &Projectile, id: u32) {
        if p.owner == Some(Who::Player) {
            self.remember_mob_player_credit(id);
        }
    }
    /// `LivingEntity.hurtServer` for a snowball, egg or pearl (`kind`) that hurt the mob `id`,
    /// 0 damage included: the hit is its owner's, and a player's fires PLAYER_HURT_ENTITY.
    pub(super) fn thrown_hurt_mob(&mut self, p: &Projectile, id: u32, kind: &str, amount: f32) {
        self.player_hurt_mob(p, id);
        if p.owner == Some(Who::Player)
            && let Some(m) = self.mobs.iter().find(|m| m.id == id)
            && m.hurt_tail_ran
        {
            let victim = self.mob_entity(m);
            let direct = self.projectile_view(kind, p.position, |g| g.projectile_nbt(p));
            self.player_hit(&victim, "minecraft:thrown", Some(direct), amount);
        }
    }
    /// `ThrowableBallProjectile.onHitEntity` for a snowball, an ice ball or a mod's
    /// copy of the snowball (`kind`): `amount` of thrown damage, and a mob it hurt
    /// for more than 0 runs its post-attack effects. A boat or minecart is shaken
    /// even by 0 (`VehicleEntity.hurtServer`).
    pub(super) fn ball_hit_entity(
        &mut self,
        p: &Projectile,
        hit: Hit,
        kind: &str,
        amount: f32,
        source: Damage,
        aim: Option<horizon_client::mobs::Aim>,
    ) {
        match hit {
            Hit::Entity {
                who: Who::Mob(id), ..
            } => {
                if !self.mobs.iter().any(|m| m.id == id) {
                    self.hurt_vehicle(p, id, amount);
                } else if self.damage_projectile_with_weapon(p, id, amount, source, aim) {
                    self.thrown_hurt_mob(p, id, kind, amount);
                    if amount > 0.0 {
                        self.shot_post_attack(p, Who::Mob(id), kind, "minecraft:thrown");
                    }
                }
            }
            // Player.hurtServer observes invulnerability before refusing 0 damage.
            Hit::Entity {
                who: Who::Player, ..
            } => {
                let from = p.hit_source_position();
                let refused = self.combat.refuse_player_hit || self.own_projectile_refused(p);
                let saved = std::mem::replace(&mut self.combat.refuse_player_hit, refused);
                self.mob_hits_player(amount, from, "minecraft:thrown");
                self.combat.refuse_player_hit = saved;
            }
            Hit::None | Hit::Block { .. } => {}
        }
    }
    /// `ServerPlayer.hurtServer` asks `canHarmPlayer` of the thrower too, when `p` comes back
    /// to them.
    fn own_projectile_refused(&self, p: &Projectile) -> bool {
        p.owner == Some(Who::Player)
            && p.guest == self.lan_acting
            && !self.player_may_harm(self.player_team(), self.player_team())
    }
    /// `ThrownEnderpearl.onHitEntity` asks the struck player to take
    /// zero damage. The teleport belongs to the thrower independently.
    pub(super) fn pearl_player_contact(&mut self, p: &Projectile, refused: bool) {
        // A host or guest contact can run outside projectile_hit_landed.
        self.combat.projectile_owner = match p.owner {
            Some(Who::Mob(id)) => Some(id),
            _ => None,
        };
        self.combat.projectile_direct = Some(self.projectile_display_name(p));
        // A pearl that comes back to its thrower still checks PvP and
        // friendly fire before the zero-damage contact.
        let refused = refused || self.own_projectile_refused(p);
        let saved = std::mem::replace(&mut self.combat.refuse_player_hit, refused);
        self.mob_hits_player(0.0, p.hit_source_position(), "minecraft:thrown");
        self.combat.refuse_player_hit = saved;
    }
    /// A pearl that lands here whose thrower, the player `uuid`, another region holds: it lands here, and takes
    /// them there (region_entities.rs).
    pub(super) fn land_far_pearl(&mut self, p: &Projectile, hit: Hit, uuid: u128) -> Result<()> {
        let mut here = p.clone();
        here.owner = None;
        here.guest = None;
        // A crystal's hit slot is invalid once the impact destroys it.
        let impact = mod_api::__private::listened(mod_api::HookId::EnderPearlTeleport)
            .then(|| self.pearl_impact(p.id, hit));
        self.projectile_hit(&here, hit)?;
        let cooldown = self.pearl_portal_cooldown(p.id) > 0;
        if let Some(impact) = impact {
            self.send_far_pearl_hit(uuid, p.previous, cooldown, impact);
        } else {
            self.send_far_pearl(uuid, p.previous, cooldown);
        }
        Ok(())
    }
    /// `projectile_hit` for a projectile the guest `conn` shot, run as them;
    /// without a live owner when they have left.
    pub(in crate::game) fn guest_projectile_hit(
        &mut self,
        conn: u32,
        p: &mut Projectile,
        hit: Hit,
    ) -> Result<()> {
        // A pearl whose thrower another region holds now: it lands here, and takes them there
        // (region_entities.rs).
        if p.kind == horizon_client::projectiles::ProjectileKind::EnderPearl
            && let Some(uuid) = self.far_pearl_owner(conn)
        {
            return self.land_far_pearl(p, hit, uuid);
        }
        // A pearl takes its owner from their own level (ThrownEnderpearl.onHit).
        let pearl = matches!(p.kind, ProjectileKind::EnderPearl);
        let level = self
            .lan
            .as_ref()
            .and_then(|host| host.hub.guest(conn))
            .filter(|_| pearl)
            .map(|g| super::Dim::from_id(&g.dimension));
        let result = super::server_travel::pearl_owner::with_owner_level(level, || {
            self.as_guest(conn, |g| g.projectile_hit(p, hit))
        });
        // The mob hit now answers to the guest (LivingEntity.lastHurtByPlayer).
        if result.is_some()
            && self
                .lan
                .as_ref()
                .and_then(|host| host.hub.guest(conn))
                .is_some_and(|guest| guest.participates_online())
            && let Hit::Entity {
                who: Who::Mob(id), ..
            } = hit
            && self.mobs.iter().any(|m| m.id == id)
        {
            self.bind_mob_attacker(id, Some(conn));
        }
        match result {
            Some(r) => r,
            None => {
                // Keep the saved UUID, but do not transfer the hit (or a
                // reflected fireball's blast) to the host.
                p.owner = None;
                p.guest = None;
                self.projectile_hit(p, hit)
            }
        }
    }
    /// `EnchantmentHelper.doPostAttackEffectsWithItemSource` after the shot
    /// `p` (its `direct` entity, a hit of `damage_type`) hurt `who`: the
    /// victim's own post-attack enchantments answer the shooter (Thorns),
    /// then the firing weapon's attacker effects land on the victim.
    pub(in crate::game) fn shot_post_attack(
        &mut self,
        p: &Projectile,
        who: Who,
        direct: &str,
        damage_type: &str,
    ) {
        if let Who::Mob(id) = who {
            self.mob_post_attack(id, p.owner, Some(direct), Some(damage_type));
        }
        // `AbstractArrow.getWeaponStack`: the bow or crossbow an arrow was
        // shot from, a thrown trident's own stack. A projectile with no
        // weapon stack (a fireball, a spit) has no attacker loop. A generic
        // trident on a mob is the exception: its caller runs the trident
        // item's own loop (`item_post_attack`, with ownerless/gone-owner
        // and burst handling this loop lacks), so running it here too
        // would apply the weapon loop twice; on a player victim that
        // caller loop returns without running, so it runs here instead.
        let weapon = match p.kind {
            ProjectileKind::Trident { .. } if matches!(who, Who::Mob(_)) => None,
            ProjectileKind::Trident { .. } => p.arrow.as_ref().map(|a| a.pickup_item.clone()),
            _ => p.arrow.as_ref().and_then(|a| a.fired_from_weapon.clone()),
        };
        if let Some(weapon) = weapon {
            self.projectile_weapon_post_attack(p.owner, &weapon, who, direct, damage_type);
        }
    }
    /// `LivingEntity.die` of the mob `id`, if the hit it just took killed it:
    /// vanilla runs it inside `hurtServer`, after the hurt's own sounds and
    /// armour wear. A shot that explodes needs the loot in the level before
    /// `ServerExplosion.hurtEntities` lists what is in reach.
    pub(in crate::game) fn settle_direct_kill(&mut self, id: u32) -> Result<()> {
        let Some(mob) = self
            .mobs
            .iter_mut()
            .find(|m| m.id == id && !m.alive() && !m.removed)
        else {
            return Ok(());
        };
        let hurt = std::mem::take(&mut mob.outbox);
        self.handle_mob_events(hurt)?;
        self.mob_dies_now(id);
        Ok(())
    }
    /// A projectile's hurt of `amount` on the boat or minecart `id`
    /// (`VehicleEntity.hurtServer`): even 0 shakes it (`Snowball`, `ThrownEgg`,
    /// `ThrownEnderpearl` `.onHitEntity`), 5 from a small fireball destroys it.
    pub(in crate::game) fn hurt_vehicle(&mut self, p: &Projectile, id: u32, amount: f32) {
        self.hurt_vehicle_as(p, id, amount, self.projectile_damage_kind(p));
    }
    /// `Projectile.getOwner`: none once the owner is gone.
    pub(in crate::game) fn live_owner(&self, p: &Projectile) -> Option<Who> {
        p.owner.filter(|owner| match owner {
            Who::Mob(id) => self.mobs.iter().any(|m| m.id == *id && !m.removed),
            Who::Player => true,
        })
    }
    /// The direct hit of a shot that then explodes (`LargeFireball.onHitEntity`,
    /// `WitherSkull.onHitEntity`) on the boat, minecart or item frame `id`, whose
    /// drops the explosion then finds in the level. True when the hit broke it.
    pub(in crate::game) fn direct_hit_breaks(
        &mut self,
        p: &Projectile,
        id: u32,
        amount: f32,
        kind: DamageKind,
    ) -> bool {
        let in_level = |g: &Self| {
            g.boats.iter().any(|b| b.id == id)
                || g.carts.iter().any(|c| c.id == id)
                || g.item_frames.iter().any(|f| f.id == id)
        };
        if !in_level(self) {
            return false;
        }
        let mut p = p.clone();
        p.owner = self.live_owner(&p);
        if self.item_frames.iter().any(|f| f.id == id) {
            let (cause, creative) = self.projectile_source(p.owner, p.guest);
            let damage_type = horizon_client::health::damage_type(kind, cause.is_some());
            self.projectile_hurts_frame_from(id, cause, creative, damage_type);
        } else {
            self.hurt_vehicle_as(&p, id, amount, kind);
        }
        !in_level(self)
    }
    /// [`Self::hurt_vehicle`] with the damage source's own kind: a wither skull's
    /// is `wither_skull`, or `magic` without an owner.
    pub(in crate::game) fn hurt_vehicle_as(
        &mut self,
        p: &Projectile,
        id: u32,
        amount: f32,
        damage_kind: DamageKind,
    ) {
        let (cause, creative) = self.projectile_source(p.owner, p.guest);
        let damage_type = source_damage_type(Damage {
            kind: damage_kind,
            attacker: p.owner,
            from: None,
            attacker_species: None,
            direct: false,
            direct_on_fire: false,
        });
        if let Some(i) = self.boats.iter().position(|b| b.id == id) {
            let kind = self.boats[i].entity_type();
            if !self.vehicle_refuses_projectile(p, id, &kind, damage_type) {
                self.hurt_boat_by(i, amount, creative, cause);
            }
        } else if let Some(i) = self.carts.iter().position(|c| c.id == id) {
            let kind = self.carts[i].kind.id();
            if !self.vehicle_refuses_projectile(p, id, kind, damage_type) {
                self.hurt_cart(
                    i,
                    amount,
                    creative,
                    p.on_fire(),
                    super::minecarts::CartHit::projectile(p.owner, p.guest),
                );
            }
        }
    }
    /// Whether the per-source invulnerability hook rejects a projectile hit on a vehicle.
    pub(super) fn vehicle_refuses_projectile(
        &mut self,
        p: &Projectile,
        id: u32,
        kind: &str,
        damage_type: &str,
    ) -> bool {
        let causing = match p.owner {
            Some(Who::Player) => match p.guest {
                Some(conn) => self.command_guest(conn).map_or(0, |g| g.entity_id),
                None => self.own_entity_id(),
            },
            Some(Who::Mob(id)) => id as i32,
            None => 0,
        };
        let source = horizon_client::health::HurtSource {
            damage_type,
            causing,
            direct: p.id as i32,
            position: Some([p.position.x, p.position.y, p.position.z]),
        };
        let creative = match p.owner {
            Some(Who::Player) => match p.guest {
                Some(conn) => self.command_guest(conn).is_some_and(|g| g.creative()),
                None => self.creative,
            },
            _ => false,
        };
        let vanilla = self.saved_refuses_damage(id, damage_type, creative);
        crate::game::entity::damage_level_of!(self, scoped).invulnerability_check(
            horizon_client::health::Hurting::Entity(id as i32, kind, source),
            vanilla,
        )
    }
    /// `BellBlock.onProjectileHit`: a projectile that strikes the bell proper
    /// rings it, and a player's shot counts as the player's ring.
    pub(in crate::game) fn bell_projectile_hit(
        &mut self,
        p: &ProjectileHitter,
        pos: [i32; 3],
        at: Vec3,
        face: [i32; 3],
    ) {
        let Some(face) = Direction::ALL.into_iter().find(|d| d.normal() == face) else {
            return;
        };
        let block = BlockPos::new(pos[0], pos[1], pos[2]);
        // The level is built only for a bell.
        let rang = self.with_level_at_class(
            pos,
            horizon_world::level::classes::Class::Bell,
            |b, level, ticks| b.bell_projectile_hit(level, ticks, block, face, at.y),
        );
        if rang {
            let _ = self.process_level_events();
            if p.owner == Some(Who::Player) {
                self.award_custom_stat("bell_ring", 1);
            }
        }
    }
    /// `onProjectileHit` of `AmethystBlock` (budding amethyst inherits it) and
    /// `AmethystClusterBlock` (the cluster and the buds): a projectile that
    /// strikes one rings the chime there.
    pub(in crate::game) fn amethyst_projectile_hit(&mut self, pos: [i32; 3]) {
        let state = self.world.block(pos[0], pos[1], pos[2]);
        let facts = self.res.facts().get(state);
        if !facts.has_class("AmethystBlock") && !facts.has_class("AmethystClusterBlock") {
            return;
        }
        let pitch = 0.5 + self.world.random.next_float() * 1.2;
        self.level_events
            .push(horizon_world::level::LevelEvent::Sound {
                pos: BlockPos::new(pos[0], pos[1], pos[2]),
                sound: "minecraft:block.amethyst_block.chime".into(),
                volume: 1.0,
                pitch,
            });
        let _ = self.process_level_events();
    }
    /// `onProjectileHit` of chorus flowers, decorated pots and speleothems
    /// (pointed dripstone, sulfur spikes): an impact projectile
    /// (`#impact_projectiles`) breaks the block when `Projectile.mayInteract`
    /// and `Projectile.mayBreak` allow it, which takes the
    /// `projectiles_can_break_blocks` rule and a shooter that may break blocks
    /// (`Projectile.ownerCanBreakBlock`): a mob needs mob_griefing, a player
    /// in adventure mode the projectile's own `can_break` predicate matching,
    /// and so does one without an owner where new players start in it. A pot
    /// is cracked first (flags 260).
    pub(in crate::game) fn projectile_breaks_block(&mut self, p: &Projectile, pos: [i32; 3]) {
        let impact = matches!(
            p.kind,
            ProjectileKind::Arrow { .. }
                | ProjectileKind::Trident { .. }
                | ProjectileKind::Snowball
                | ProjectileKind::IceBall
                | ProjectileKind::Thrown(_)
                | ProjectileKind::Egg
                | ProjectileKind::SmallFireball
                | ProjectileKind::LargeFireball { .. }
                | ProjectileKind::DragonFireball
                | ProjectileKind::WitherSkull { .. }
                | ProjectileKind::WindCharge
                | ProjectileKind::BreezeWindCharge
        );
        if !impact {
            return;
        }
        let trident_speed = match p.kind {
            ProjectileKind::Trident { .. } => p.arrow.as_ref().map(|a| a.hit_speed),
            _ => None,
        };
        let hitter = ProjectileHitter::of(p);
        self.impact_breaks_block(
            &hitter,
            p.owner_uuid,
            p.can_break.as_ref(),
            trident_speed,
            pos,
        );
    }
    /// The game mode of the player who shot a projectile, by `owner` or by its
    /// saved `Owner`; survival without one.
    pub(in crate::game) fn shooter_mode(
        &self,
        owner: Option<Who>,
        owner_uuid: Option<[i32; 4]>,
    ) -> horizon_client::command::args::GameMode {
        // A present shooter's hit runs as them; another level or region holds the rest.
        if owner == Some(Who::Player) {
            return self.mode;
        }
        let uuid = owner_uuid.map(horizon_client::lan::playerdata::ints_uuid);
        (uuid.filter(|_| owner.is_none()))
            .and_then(|u| self.online_player_mode(u))
            .map_or(
                horizon_client::command::args::GameMode::Survival,
                super::game_mode::mode_from_id,
            )
    }
    /// The entity a projectile's saved `Owner` names, unless that is a player.
    pub(in crate::game) fn non_player_owner(&self, owner_uuid: Option<[i32; 4]>) -> Option<u32> {
        let uuid = horizon_client::lan::playerdata::ints_uuid(owner_uuid?);
        super::native_entities::target_id(self.target_by_uuid(uuid)?)
    }
    /// [`Self::projectile_breaks_block`] for a projectile known to be one of
    /// `#impact_projectiles`; `trident_speed` is a thrown trident's.
    pub(in crate::game) fn impact_breaks_block(
        &mut self,
        p: &ProjectileHitter,
        owner_uuid: Option<[i32; 4]>,
        can_break: Option<&horizon_core::nbt::Tag>,
        trident_speed: Option<f64>,
        pos: [i32; 3],
    ) {
        use horizon_client::command::args::GameMode;
        // `Projectile.ownerCanBreakBlock`'s predicate arm: the
        // projectile's own decoded `can_break`, whichever kind carries it.
        // List entries are alternatives, so each supported entry may match
        // independently; an unsupported entry never matches, and a list
        // with no supported matching entry is denied.
        let predicate_allows = |this: &Self| {
            let Some(predicate) = can_break else {
                return false;
            };
            use horizon_core::nbt::Tag;
            let entry_allows = |entry: &Tag| {
                matches!(entry, Tag::Compound(_))
                    && super::game_mode::projectile_predicate_supported(entry)
                    && this.adventure_predicate_at(entry, pos)
            };
            match predicate {
                Tag::List(entries) => entries.iter().any(entry_allows),
                single => entry_allows(single),
            }
        };
        let shooter_may_break = match p.owner {
            Some(Who::Mob(id)) => self.can_entity_grief(Some(id)),
            owner => {
                let at = BlockPos::new(pos[0], pos[1], pos[2]);
                match self.player_shot_may_interact(owner, p.guest, owner_uuid, at) {
                    // ServerPlayer.mayInteract, then Player.mayBreak's adventure-mode refusal,
                    // which the projectile's own predicate can still answer.
                    Some(may_interact) => {
                        let mode = self.shooter_mode(owner, owner_uuid);
                        may_interact && (mode != GameMode::Adventure || predicate_allows(self))
                    }
                    None => match self.non_player_owner(owner_uuid) {
                        Some(id) => self.can_entity_grief(Some(id)),
                        None => {
                            let mode = (self.lan.as_ref()).map(|h| h.hub.config.default_game_mode);
                            mode.map(super::game_mode::mode_from_id) != Some(GameMode::Adventure)
                                || predicate_allows(self)
                        }
                    },
                }
            }
        };
        if !shooter_may_break
            || !self
                .ui
                .rules
                .bool_at(horizon_client::gamerules::vanilla::PROJECTILES_CAN_BREAK_BLOCKS)
        {
            return;
        }
        let state = self.world.block(pos[0], pos[1], pos[2]);
        let at = BlockPos::new(pos[0], pos[1], pos[2]);
        // `destroyBlock(pos, true, projectile)`; a speleothem's names no entity.
        let mut entity = Some(p.id);
        match &*self.res.facts().get(state).name {
            // `ChorusFlowerBlock.onProjectileHit` supplies the projectile,
            // even when it has no owner, as the direct block's loot entity.
            "minecraft:chorus_flower" => {}
            // SpeleothemBlock.onProjectileHit (pointed dripstone, sulfur spikes and icicles):
            // a thrown trident faster than 0.6 breaks it.
            _ if (self.res.behaviours().data(state))
                .is(horizon_world::level::classes::Class::Speleothem)
                && trident_speed.is_some_and(|speed| speed > 0.6) =>
            {
                entity = None;
            }
            "minecraft:decorated_pot" => {
                let registry = &self.pack.assets.registry;
                let Some(mut pot) = registry.state(state).cloned() else {
                    return;
                };
                pot.properties.insert("cracked".into(), "true".into());
                let Ok(cracked) = registry.resolve(&pot) else {
                    return;
                };
                self.with_level(|b, level, ticks| b.set_block(level, ticks, at, cracked, 260));
            }
            _ => return,
        }
        let _ = self.destroy_block_by(pos, entity);
    }
    /// What an arrow's tick asked for: its particles and sounds.
    pub(in crate::game) fn arrow_event(
        &mut self,
        at: Vec3,
        event: horizon_client::arrows::ArrowEvent,
    ) {
        use horizon_client::arrows::{ArrowEvent, ArrowParticle, ArrowSound, BlockReaction};
        let kind = |k| match k {
            ArrowParticle::Bubble => ParticleType::Bubble,
            ArrowParticle::Crit => ParticleType::Crit,
            ArrowParticle::Splash => ParticleType::Splash,
        };
        match event {
            ArrowEvent::Particle {
                kind: k,
                position,
                velocity,
            } => self.particles.add(
                &ParticleOptions::simple(kind(k)),
                [position.x, position.y, position.z],
                [velocity.x, velocity.y, velocity.z],
            ),
            // Arrow.tick: `broadcastEntityEvent(this, 0)`. The window and the
            // guests burst the particles themselves (`remote_arrow_puff`).
            ArrowEvent::PotionPuff { id, .. } => {
                self.lan_entity_event(id as i32, 0, [at.x, at.y, at.z]);
            }
            ArrowEvent::Sound {
                sound,
                volume,
                pitch,
            } => {
                let name = match sound {
                    ArrowSound::Splash => "minecraft:entity.generic.splash",
                    ArrowSound::HitGround => "minecraft:entity.arrow.hit",
                    ArrowSound::CrossbowHit => "minecraft:item.crossbow.hit",
                    ArrowSound::Extinguish => "minecraft:entity.generic.extinguish_fire",
                    ArrowSound::TridentHitGround => "minecraft:item.trident.hit_ground",
                    ArrowSound::TridentHit => "minecraft:item.trident.hit",
                };
                // Each one is the projectile's own `Entity.playSound`, on `getSoundSource()`:
                // NEUTRAL, which neither AbstractArrow nor ThrownTrident overrides. The
                // name-based guess would put `entity.arrow.*` and `item.*` on PLAYERS.
                self.audio
                    .play_on(6, name, Some([at.x, at.y, at.z]), volume, pitch);
            }
            ArrowEvent::BubbleColumnParticles { pos } => self.bubble_column_particles(pos),
            // `Projectile.mayInteract` of a player's shot (a mob's was asked in the tick).
            ArrowEvent::Block {
                pos,
                reaction,
                owner,
                guest,
                owner_uuid,
            } if !matches!(reaction, BlockReaction::LightCandle(_))
                && self.player_shot_may_interact(owner, guest, owner_uuid, pos) == Some(false) => {}
            ArrowEvent::Block {
                pos,
                reaction,
                owner,
                guest,
                ..
            } => match reaction {
                BlockReaction::PrimeTnt => {
                    // `TntBlock.onProjectileHit`: the arrow's owner lights it.
                    if self.tnt_prime_allowed(pos) {
                        let owner = guest.map(|_| Who::Player).or(owner);
                        self.spawn_primed_tnt(pos, false, owner, guest);
                        self.with_level(|b, level, ticks| b.remove_block(level, ticks, pos, false));
                        let _ = self.process_level_events();
                    }
                }
                BlockReaction::Light(lit) | BlockReaction::LightCandle(lit) => {
                    let _ = self.level_set([pos.x, pos.y, pos.z], lit);
                }
                BlockReaction::PutOut => self.put_out_by_block(pos),
            },
            // `AbstractArrow.hitBlockEnchantmentEffects`: the weapon's
            // datapack hit-block effects where the arrow stuck.
            ArrowEvent::HitBlock {
                pos,
                location,
                weapon,
                projectile,
                owner,
                guest,
            } => {
                self.hit_block_enchantment_effects(
                    &weapon, pos, location, projectile, owner, guest,
                );
            }
            ArrowEvent::SplashEvent => {
                self.projectile_event("minecraft:splash", None, [at.x, at.y, at.z]);
            }
            // finish_arrow_hit drops the pickup, which it holds.
            ArrowEvent::ShootEvent | ArrowEvent::Drop => {}
        }
    }
    /// `Level.isRainingAt` for arrows.
    /// What a projectile can hit: the mobs, the player, the dragon's parts and
    /// the End crystals (under reserved ids, game/mobs/dragon.rs).
    /// The boats and minecarts a projectile can strike.
    pub(in crate::game) fn vehicle_targets(&self) -> Vec<(Who, Aabb)> {
        let mut targets: Vec<(Who, Aabb)> = self
            .boats
            .iter()
            .map(|b| (Who::Mob(b.id), b.bounds()))
            .collect();
        targets.extend(self.carts.iter().map(|c| (Who::Mob(c.id), c.bounds())));
        targets
    }
    pub(in crate::game) fn arrow_rain(&self) -> impl Fn(BlockPos) -> bool + '_ {
        move |p: BlockPos| self.raining_at(p)
    }
    /// The level as arrows see it.
    pub(in crate::game) fn arrow_scene<'s>(
        &'s self,
        rain: &'s dyn Fn(BlockPos) -> bool,
    ) -> horizon_client::arrows::ArrowScene<'s> {
        horizon_client::arrows::ArrowScene {
            world: &self.world,
            registry: &self.pack.assets.registry,
            facts: self.res.facts(),
            collision: self.collision,
            fluids: &self.motion.fluids,
            loop_context: &self.loop_context,
            raining: rain,
            mob_griefing: self
                .ui
                .rules
                .bool_at(horizon_client::gamerules::vanilla::MOB_GRIEFING),
            tnt_explodes: self
                .ui
                .rules
                .bool_at(horizon_client::gamerules::vanilla::TNT_EXPLODES),
            mob_hooks: self
                .grief_hooked()
                .then_some(self as &dyn horizon_client::mobs::MobHooks),
            owners: self,
            can_harm_player: self,
            border: Some(self.border.bounds()),
            portals: None,
        }
    }
    /// Dispatch with the projectile's actual owner context, including a guest shooter.
    pub(in crate::game) fn projectile_shoot_event(
        &mut self,
        owner: Option<Who>,
        guest: Option<u32>,
        at: [f64; 3],
    ) {
        if let Some(conn) = guest.filter(|conn| self.lan_acting != Some(*conn)) {
            let dispatched = self
                .as_guest(conn, |g| {
                    g.projectile_event("minecraft:projectile_shoot", owner, at);
                })
                .is_some();
            // An owner who left cannot resolve to the host. The event
            // still occurs, with no resolved owner (Projectile.getOwner).
            if !dispatched {
                self.projectile_event("minecraft:projectile_shoot", None, at);
            }
        } else {
            self.projectile_event("minecraft:projectile_shoot", owner, at);
        }
    }
    /// The rest of the tick of an arrow that hit an entity
    /// (`arrows::finish_entity_hit`): its sounds and drop, and back among the
    /// projectiles if it flies on.
    pub(super) fn finish_arrow_hit(&mut self, mut arrow: Projectile, outcome: EntityHit) {
        let keep = {
            let rain = self.arrow_rain();
            horizon_client::arrows::finish_entity_hit(&mut arrow, &self.arrow_scene(&rain), outcome)
        };
        let Some(a) = arrow.arrow.as_mut() else {
            return;
        };
        let (events, item) = (std::mem::take(&mut a.events), a.pickup_item.clone());
        for event in events {
            if event == horizon_client::arrows::ArrowEvent::Drop {
                self.spawn_at_location(arrow.position, f64::from(0.1f32), item.clone());
            } else if event == horizon_client::arrows::ArrowEvent::ShootEvent {
                self.projectile_shoot_event(arrow.owner, arrow.guest, arrow.position.components());
            } else {
                self.arrow_event(arrow.position, event);
            }
        }
        if keep {
            self.return_projectile(arrow);
        }
    }
    /// Puts a projectile that never left the level (such as a bounced or dodged arrow) back at its
    /// original join-order slot without firing `projectile_launch` again.
    pub(super) fn return_projectile(&mut self, p: Projectile) {
        self.insert_projectile(p);
    }
    pub(super) fn insert_projectile(&mut self, p: Projectile) {
        // A projectile that already has a join number (a bounced arrow put back
        // after its hit) keeps its place in the tick order; a new one goes last.
        if p.join.is_joined() {
            let join = p.join;
            let at = self
                .creatures
                .projectiles
                .partition_point(|q| q.join < join);
            self.creatures.projectiles.insert(at, p);
        } else {
            self.creatures.projectiles.push(p);
        }
    }
    /// `ThrownEnderpearl.onHit` for a living non-player owner: the same hook,
    /// then the normal entity teleport, without a player's endermite roll or damage.
    pub(super) fn mob_pearl_teleport(
        &mut self,
        pearl: &Projectile,
        id: u32,
        hit: Hit,
        impact: Option<super::native_projectiles::PearlImpact>,
    ) {
        let Some(owner) = self.entity(id) else { return };
        let Some(from) = self
            .mobs
            .iter()
            .find(|m| {
                m.id == id
                    && m.alive()
                    && !m.removed
                    && !horizon_client::mobs::villager::sleeping(m)
            })
            .map(|m| m.position)
        else {
            return;
        };
        let dimension = self.dim;
        let _: std::result::Result<(), ()> = mod_api::run_transaction(self, |game, _| {
            let (mut target, _, cancel) = if let Some(impact) = impact {
                game.pearl_teleport_event(owner, impact, from, pearl.previous, 0.0)
            } else {
                game.native_pearl_teleport(owner, pearl.id, from, pearl.previous, 0.0, hit)
            };
            // Listener writes stay in the transaction; never overwrite a changed,
            // dead, sleeping or removed owner using the old decision.
            if cancel
                || game.dim != dimension
                || game.entity(id) != Some(owner)
                || !game.mobs.iter().any(|m| {
                    m.id == id
                        && m.alive()
                        && !m.removed
                        && m.position == from
                        && !horizon_client::mobs::villager::sleeping(m)
                })
            {
                return Ok(());
            }
            if !target.iter().all(|v| v.is_finite()) {
                target = [pearl.previous.x, pearl.previous.y, pearl.previous.z];
            }
            if !super::native_entity_moves::in_bounds(target) {
                return Ok(());
            }
            let _ = game.place_teleport_filed(
                super::commands::Target::Mob(id),
                target,
                None,
                [false; 3],
                true,
                false,
            );
            if let Some(m) = game.mobs.iter_mut().find(|m| m.id == id) {
                m.fall_distance = 0.0;
                // Entity.teleport's setOldRot: keep the owner's angles without
                // interpolating from the pre-teleport rotation on the client.
                m.previous_yaw = m.yaw;
                m.previous_head_pitch = m.head_pitch;
            }
            game.audio
                .play("minecraft:entity.player.teleport", Some(target), 1.0, 1.0);
            Ok(())
        });
    }
    /// `LivingEntity.setLastHurtMob` for a mob's own attack or projectile.
    pub(super) fn set_mob_hurt_target(&mut self, attacker: u32, target: Option<u32>) {
        if let Some(m) = self
            .mobs
            .iter_mut()
            .find(|m| m.id == attacker && !m.removed)
        {
            m.last_hurt_mob = target.map(|id| (id, m.age as i32));
        }
    }
    /// `LivingEntity.setLastHurtMob` for a projectile's living owner.
    /// The player in place on impact may be the victim, not the shooter.
    pub(in crate::game) fn remember_projectile_target(
        &mut self,
        p: &Projectile,
        target: Option<u32>,
    ) {
        match p.owner {
            Some(Who::Mob(id)) => self.set_mob_hurt_target(id, target),
            Some(Who::Player) if p.guest == self.lan_acting => self.set_player_hurt_target(target),
            Some(Who::Player) => {
                if let Some(conn) = p.guest
                    && let Some(shooter) = self.lan.as_ref().and_then(|h| h.hub.guest(conn))
                    && let Some(body) = shooter.motion.as_ref()
                {
                    self.guest_combat.entry(conn).or_default().last_hurt_mob =
                        target.map(|id| (id, body.health.tick_count));
                }
            }
            None => {}
        }
    }
    /// A projectile's hit, landed in the attack of its owner.
    pub(in crate::game) fn projectile_hit(&mut self, p: &Projectile, hit: Hit) -> Result<()> {
        let mut attack = self.projectile_attack(p);
        if matches!(hit, Hit::Entity { .. }) {
            attack.direct_nbt = self.projectile_attack_nbt(p);
        }
        // A direct hit must not collect another attack's pending credit, even
        // on the same mob. Settle outside the attack, including on effect errors.
        let area = matches!(
            p.kind,
            ProjectileKind::LargeFireball { .. }
                | ProjectileKind::WitherSkull { .. }
                | ProjectileKind::Potion(..)
        ) || matches!(hit, Hit::Entity { who: Who::Mob(id), .. } if id >= super::dragon::CRYSTAL_IDS);
        // A blast or splash can have several victims. Save only outstanding
        // counters, and restore by identity if the impact moves the rows.
        let mut pending = Vec::new();
        let direct = if area {
            for (index, mob) in self.mobs.iter_mut().enumerate() {
                if mob.dealt_resisted != 0 || mob.dealt_absorbed != 0 {
                    pending.push((index, mob.id, super::mace::swap_dealt_stats(mob, (0, 0))));
                }
            }
            None
        } else if let Hit::Entity {
            who: Who::Mob(id), ..
        } = hit
            && let Some(mob) = self.mobs.iter_mut().find(|m| m.id == id)
        {
            Some((id, super::mace::swap_dealt_stats(mob, (0, 0))))
        } else {
            None
        };
        let result = self.with_attack(attack, |g| g.projectile_hit_landed(p, hit));
        if area {
            if p.owner == Some(Who::Player) {
                self.settle_dealt_stats_of(p.guest);
            } else {
                self.settle_dealt_stats(false);
            }
            for (index, id, stats) in pending {
                if let Some(mob) = self.mobs.get_mut(index).filter(|m| m.id == id) {
                    super::mace::swap_dealt_stats(mob, stats);
                } else if let Some(mob) = self.mobs.iter_mut().find(|m| m.id == id) {
                    super::mace::swap_dealt_stats(mob, stats);
                }
            }
        } else if let Some((id, stats)) = direct
            && let Some(mob) = self.mobs.iter_mut().find(|m| m.id == id)
        {
            let dealt = super::mace::swap_dealt_stats(mob, stats);
            if p.owner == Some(Who::Player) {
                self.award_shot_stats(p.guest, dealt);
            }
        }
        result?;
        // The hit's hurt teleports an enderman or a shulker now (`hurtServer`).
        self.settle_hurt_teleports()
    }
    pub(super) fn projectile_hit_landed(&mut self, p: &Projectile, hit: Hit) -> Result<()> {
        // A crystal's hit slot is invalid once the impact destroys it. The
        // far-owner path already captures its own impact before landing here.
        let pearl_impact = (p.kind == ProjectileKind::EnderPearl
            && p.owner.is_some()
            && matches!(hit, Hit::Entity { who: Who::Mob(id), .. } if id >= super::dragon::CRYSTAL_IDS)
            && mod_api::__private::listened(mod_api::HookId::EnderPearlTeleport))
        .then(|| self.pearl_impact(p.id, hit));
        self.resolve_projectile_contact(p, hit, pearl_impact)
    }
    /// `Snowball`/`ThrownEgg.onHit`: entity event 3 for the guests, before the
    /// projectile is discarded (the clients lose it when the tracker next runs).
    pub(super) fn thrown_break_event(&mut self, id: u32, at: [f64; 3]) {
        if id != 0 {
            self.lan_entity_event(id as i32, 3, at);
        }
    }
    /// `Snowball`/`ThrownEgg.handleEntityEvent(3)`: eight crumbs of the
    /// projectile's own item (`getItem`, so a blue egg breaks blue and a
    /// stack with another `item_model` into that model) where it broke, at
    /// rest for a snowball, scattered by the client entity's random (the
    /// particle engine's here) for an egg. A kind with no thrown item draws
    /// nothing.
    pub(in crate::game) fn item_burst(&mut self, at: [f64; 3], p: &Projectile) {
        let Some(stack) = p.thrown_stack() else {
            return;
        };
        let options = self.item_particle(&stack);
        let egg = p.kind == ProjectileKind::Egg;
        for _ in 0..8 {
            let v = if egg {
                let r = self.particles.random();
                [
                    (f64::from(r.next_float()) - 0.5) * 0.08,
                    (f64::from(r.next_float()) - 0.5) * 0.08,
                    (f64::from(r.next_float()) - 0.5) * 0.08,
                ]
            } else {
                [0.0; 3]
            };
            self.particles.add(&options, at, v);
        }
    }
}

/// `AbstractArrow.onHitEntity` when `hurtOrSimulate` returned false.
/// An enderman that teleported (`projectileReceivesSideEffectsOnHit` is
/// false) leaves the arrow in flight. Every other refusal, including
/// `Shulker.hurtServer` while `isClosed()`, is
/// `deflect(ProjectileDeflection.REVERSE, entity, owner, false, 0.2)`.
pub(super) fn arrow_miss(dodged: bool) -> EntityHit {
    if dodged {
        EntityHit::Dodged
    } else {
        EntityHit::Refused
    }
}

impl horizon_client::arrows::OwnerLookup for Game<'_> {
    fn non_player_entity(&self, uuid: [i32; 4]) -> bool {
        self.non_player_owner(Some(uuid)).is_some()
    }
    fn player_shot_may_interact(&self, shot: &Projectile, pos: BlockPos) -> bool {
        self.player_shot_may_interact(shot.owner, shot.guest, shot.owner_uuid, pos) != Some(false)
    }
}
