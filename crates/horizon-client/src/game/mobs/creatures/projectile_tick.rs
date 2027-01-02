// Included in creatures/mod.rs to preserve its existing module scope.
// Projectile spawning, arrow pickup, pickable hitboxes, and per-tick projectile stepping.

impl Game<'_> {
    /// Adds a projectile, giving it an id from the entity counter
    /// (`Entity.id`, the same counter as the rest) when it has none. Its id.
    pub(in crate::game) fn add_projectile(
        &mut self,
        mut p: horizon_client::projectiles::Projectile,
    ) -> u32 {
        if p.id == 0 {
            self.next_entity += 1;
            p.id = self.next_entity;
        }
        // The UUID its own random made, unless it already has one (a client
        // copy's from the spawn packet).
        if let Some(uuid) = p.uuid.take() {
            self.persist.uuids.get_or_insert_with(p.id, || uuid);
        }
        // Projectile.setOwner: the acting player's or the mob's UUID, which
        // its save keeps even once the owner is gone.
        if p.owner_uuid.is_none() {
            p.owner_uuid = match p.owner {
                Some(Who::Player) => Some(self.acting_player_uuid()),
                Some(Who::Mob(id)) => Some(self.uuid_for(id)),
                None => None,
            };
        }
        // `ShulkerBullet`'s target reference: `EntityReference.of(target)`,
        // the UUID its save keeps until a tick fails to resolve it (resolved
        // in `tick_projectiles_now`, where a miss latches it away). A loaded
        // bullet already carries the UUID it was saved with.
        if p.target_uuid.is_none()
            && let ProjectileKind::ShulkerBullet {
                target: Some(who), ..
            } = &p.kind
        {
            p.target_uuid = Some(match who {
                Who::Player => self.acting_player_uuid(),
                Who::Mob(id) => self.uuid_for(*id),
            });
        }
        let player = (p.owner == Some(Who::Player))
            .then(|| horizon_client::lan::playerdata::ints_uuid(self.acting_player_uuid()));
        let name = if player.is_some() {
            self.acting_player_name().to_owned()
        } else {
            String::new()
        };
        let (id, kind) = (p.id, p.entity_type());
        if let Some(a) = p.arrow.as_mut()
            && !p.stuck
        {
            a.spawn_pos = Some(p.position);
            a.spawn_velocity = Some(p.velocity);
            a.spawn_rot = Some((p.pitch, p.yaw));
        }
        self.insert_projectile(p);
        self.native_projectile_launch(player, &name, id, kind);
        id
    }
    /// `Player.aiStep` touching arrows in its box grown by (1, 0.5, 1):
    /// `AbstractArrow.playerTouch`, then `Player.take`'s pickup sound at the
    /// arrow (`ClientPacketListener.handleTakeItemEntity`).
    pub(in crate::game) fn touch_arrows(&mut self) {
        use horizon_client::arrows::Touch;
        let Some(p) = self.player.as_ref() else {
            return;
        };
        if p.health.dead_or_dying() || self.spectator() {
            return;
        }
        let w = f64::from(p.dimensions.width) / 2.0;
        let reach = Aabb::new(
            Vec3::new(p.position.x - w, p.position.y, p.position.z - w),
            Vec3::new(
                p.position.x + w,
                p.position.y + f64::from(p.dimensions.height),
                p.position.z + w,
            ),
        )
        .inflate(Vec3::new(1.0, 0.5, 1.0));
        // Player.hasInfiniteMaterials.
        let creative = self.creative;
        let mut projectiles = self.creatures.projectiles.lift();
        #[cfg(test)]
        super::entity::taken_pass_tests::after_take(self);
        let mut picked = Vec::new();
        projectiles.retain(|shot| {
            let Some(a) = shot.arrow.as_ref().filter(|a| !a.removed) else {
                return true;
            };
            let at = shot.position;
            let bounds = Aabb::new(
                Vec3::new(at.x - 0.25, at.y, at.z - 0.25),
                Vec3::new(at.x + 0.25, at.y + 0.5, at.z + 0.25),
            );
            if !bounds.intersects(reach) {
                return true;
            }
            let taken = match a.player_touch(creative) {
                Touch::Ignore => false,
                Touch::Take => true,
                // Inventory.add: a creative player takes what does not fit.
                Touch::Give(stack) => self.add_stack_to_inventory(stack).is_none() || creative,
            };
            if taken {
                let r = &mut self.world.random;
                let pitch = (r.next_float() - r.next_float()) * 1.4 + 2.0;
                self.audio.play(
                    "minecraft:entity.item.pickup",
                    Some([at.x, at.y, at.z]),
                    0.2,
                    pitch,
                );
                picked.push(shot.clone());
            }
            !taken
        });
        self.creatures.projectiles.restore(
            projectiles,
            horizon_client::join_seq::RestoreOrder::SurvivorsFirst,
        );
        for shot in picked {
            self.add_pickup(
                super::pickups::Taken::Arrow(Box::new(shot)),
                super::pickups::Collector::Player,
            );
        }
    }
    #[cfg(test)]
    pub(in crate::game) fn tick_projectiles_now(&mut self) -> Result<()> {
        self.tick_projectiles_until(
            horizon_client::join_seq::JoinSeq::UNJOINED,
            horizon_client::join_seq::JoinSeq::MAX,
            true,
        )
    }
    /// Ticks the projectiles whose join is in `lo..hi`, leaving the others for
    /// another pass (a waiting armor stand splits the batch at its join).
    pub(in crate::game) fn tick_projectiles_until(
        &mut self,
        lo: horizon_client::join_seq::JoinSeq,
        hi: horizon_client::join_seq::JoinSeq,
        sizes: bool,
    ) -> Result<()> {
        if self.creatures.projectiles.is_empty() {
            self.flush_lan_explosions();
            return self.flush_wind_bursts();
        }
        if sizes {
            self.native_projectile_sizes();
        }
        let ticking = self.entity_ticking_area();
        // `EntityTickList.forEach`: a projectile that joined during this
        // tick's entity pass (a mob's shot) first ticks on the next one; a
        // player's or a dispenser's, which join before the pass, tick now.
        let (mut round, has_each) = self.native_projectile_pre_batch(&ticking, lo, hi);
        // `ShulkerBullet.tick`: the bullet resolves its `EntityReference`
        // (`Target`) at the top of its tick, and a lookup that answers
        // nothing latches — `finalTarget` stays null for good, the bullet
        // falls, and its save writes no `Target`. Only a bullet that ticks
        // this pass resolves (past the joined-after-the-cutoff and
        // no-ticking-ticket skips the loop below makes): one that has not
        // ticked yet keeps its UUID, so a bullet saved before its first
        // tick — loaded with its target away, say — still saves its
        // `Target`, and only bullets carrying a retained UUID take part (a
        // summoned or remote one keeps the `Who` it was spawned with).
        // Runs after the native pre-batch, so the indices below still
        // match the list as the pre-batch left it (it can mutate it).
        let mut bullet_targets: Vec<(usize, Option<Who>)> = Vec::new();
        for (i, p) in self.creatures.projectiles.iter().enumerate() {
            let Some(uuid) = p.target_uuid else {
                continue;
            };
            if !matches!(p.kind, ProjectileKind::ShulkerBullet { .. })
                || p.join < lo
                || p.join >= hi
                || self.entity_joined_this_pass(p.id)
                || !ticking(p.position.x.floor() as i32, p.position.z.floor() as i32)
            {
                continue;
            }
            bullet_targets.push((i, self.bullet_target_who(uuid)));
        }
        if !bullet_targets.is_empty() {
            let mut bullet_targets = bullet_targets.into_iter().peekable();
            let mut i = 0;
            self.creatures.projectiles.for_each_mut(|p| {
                if bullet_targets.peek().is_some_and(|(at, _)| *at == i)
                    && let Some((_, who)) = bullet_targets.next()
                    && let ProjectileKind::ShulkerBullet { target, .. } = &mut p.kind
                {
                    *target = who;
                    if who.is_none() {
                        // Latched: the reference is gone, as vanilla's is.
                        p.target_uuid = None;
                    }
                }
                i += 1;
            });
        }
        let mut projectiles = self.creatures.projectiles.lift();
        // A mod may keep a projectile from a portal: it is asked with the projectile where its
        // flight ended, which then ticks again from before that flight, by the answer.
        let travel_asked = self.native_hears_travel();
        let mut answered: Option<(u32, bool)> = None;
        let mut proj_ids: Vec<u32> = if has_each || travel_asked {
            projectiles.iter().map(|p| p.id).collect()
        } else {
            Vec::new()
        };
        // Resolve online owners only if a surviving pearl needs a ticket.
        let mut online_player_uuids: Option<horizon_client::fast_hash::FxHashSet<[i32; 4]>> = None;
        let mut hits = Vec::new();
        // Shulker bullets a fire hurt destroyed in their tick.
        let mut burned = Vec::new();
        // The breezes that deflected a projectile, and where.
        let mut deflections: Vec<(u32, [f64; 3])> = Vec::new();
        let mut arrow_events = Vec::new();
        let mut shoot_events = Vec::new();
        let mut trails = Vec::new();
        let mut bubble_tops = Vec::new();
        let mut snow_contacts = Vec::new();
        let mut section_steps = section_steps::begin(self);
        let mut keep_flags = vec![true; projectiles.len()];
        let mut winds = std::mem::take(&mut self.creatures.pickable_projectile_targets);
        // The impacts the mods may cancel (`native_projectile_impact`), on a server.
        let hear = self.native_hears_impacts();
        let mut impacts: Vec<Impact> = Vec::new();
        let mut vehicle_winds = self.vehicle_winds();
        let mut cache = self.projectile_target_cache();
        let mut near: Vec<(Who, Aabb)> = Vec::new();
        let border = Some(self.border.bounds());
        // ThrownEnderpearl.tick: a dead player's pearl is discarded in
        // place of its tick while ender_pearls_vanish_on_death is on.
        let vanish = self
            .ui
            .rules
            .bool_at(horizon_client::gamerules::vanilla::ENDER_PEARLS_VANISH_ON_DEATH);
        // `#minecraft:redirectable_projectile`'s members this tick: what a
        // pearl, arrow or trident may strike (`Projectile.isPickable`).
        let redirectable_types = self.redirectable_types();
        // The projectiles of those types, listed once for the whole pass
        // (recomputed below if a per-entity hook changes the list), so each
        // projectile's search goes over these alone.
        let mut redirectable_candidates =
            redirectable_projectile_indices(&projectiles, &redirectable_types);
        // `Projectile.tick` handles a portal the projectile moved through before it handles
        // what it hit there. Few levels have a portal, and only those are asked.
        let mut portal_sections = std::mem::take(&mut self.portals.level.sections);
        let has_portals = self.remote.is_none() && self.level_may_hold_portal(&mut portal_sections);
        let portal_sections = std::cell::RefCell::new(portal_sections);
        let mut i = 0;
        while i < projectiles.len() {
            if projectiles[i].join < lo || projectiles[i].join >= hi {
                i += 1;
                continue;
            }
            if self.entity_joined_this_pass(projectiles[i].id) {
                i += 1;
                continue;
            }
            // ServerLevel.tick: losing an entity-ticking ticket must not
            // advance projectile flags or motion while its chunk unloads.
            let mut at = projectiles[i].position;
            // `AbstractHurtingProjectile.tick`'s discard, applied here
            // because a projectile outside the ticking area never reaches
            // its tick: on the server a hurting projectile in a chunk that
            // is gone is discarded, not frozen until the chunk returns.
            if self.remote.is_none()
                && projectiles[i].is_hurting()
                && !self.world.loaded(at.x.floor() as i32, at.z.floor() as i32)
            {
                keep_flags[i] = false;
                i += 1;
                continue;
            }
            if !ticking(at.x.floor() as i32, at.z.floor() as i32) {
                projectiles.update(i, |p| p.previous = at);
                i += 1;
                continue;
            }
            let current_id = projectiles[i].id;
            if round.canceled(current_id) {
                i += 1;
                continue;
            }
            let answer = answered.take().filter(|a| a.0 == current_id).map(|a| a.1);
            let mut current_join = projectiles[i].join;
            let current_kind = projectiles[i].entity_type();
            let each_here = has_each && round.each(current_kind);
            if each_here && answer.is_none() {
                projectiles.update(i, |p| p.previous = at);
                let mut canceled = false;
                let proj_changed = self.projectile_yield_each(
                    &mut projectiles,
                    &mut proj_ids,
                    &mut keep_flags,
                    &mut impacts,
                    &mut cache,
                    |game| {
                        game.native_entity_tick_pre(
                            game.dim.id(),
                            current_id,
                            current_kind,
                            &mut canceled,
                        );
                    },
                );
                if proj_changed {
                    redirectable_candidates =
                        redirectable_projectile_indices(&projectiles, &redirectable_types);
                }
                if canceled {
                    round.cancel(current_id);
                    i = if proj_changed {
                        projectiles
                            .iter()
                            .position(|p| {
                                !self.entity_joined_this_pass(p.id) && p.join > current_join
                            })
                            .unwrap_or(projectiles.len())
                    } else {
                        i + 1
                    };
                    continue;
                }
                if proj_changed {
                    let Some(new_i) = projectiles.iter().position(|p| p.id == current_id) else {
                        i = projectiles
                            .iter()
                            .position(|p| {
                                !self.entity_joined_this_pass(p.id) && p.join > current_join
                            })
                            .unwrap_or(projectiles.len());
                        continue;
                    };
                    i = new_i;
                    current_join = projectiles[i].join;
                }
                at = projectiles[i].position;
            }
            #[cfg(feature = "state-digest")]
            if answer.is_none() {
                self.trace_dispatch(&projectiles[i], false);
            }
            horizon_threads::work::set_chunk(
                horizon_core::jmath::floor_i32(at.x) >> 4,
                horizon_core::jmath::floor_i32(at.z) >> 4,
            );
            horizon_threads::work::set_entity(horizon_threads::work::entity_id(current_kind));
            // A ghast's fireball or a wind charge is pickable, so every
            // projectile can strike it (`Projectile.isPickable`,
            // `Projectile.onHit`).
            winds.clear();
            // A stuck arrow reads no box this tick (`arrows::reads_targets`).
            if projectiles[i].arrow.is_none()
                || horizon_client::arrows::reads_targets(&projectiles[i])
            {
                pickable_projectile_hitboxes_with_tags_into(
                    &projectiles,
                    &redirectable_candidates,
                    &keep_flags,
                    i,
                    &redirectable_types,
                    &mut winds,
                );
            }
            let pearl_chunk_before = matches!(projectiles[i].kind, ProjectileKind::EnderPearl)
                .then(|| Self::chunk_of(at));
            let mut redirect = None;
            let met = std::cell::Cell::new(None);
            let to_ask = has_portals && travel_asked && answer.is_none();
            let unflown = to_ask.then(|| projectiles[i].clone());
            {
                // A projectile's tick reads blocks, fluids and boxes, never the teams: their pass over
                // every entity ran once per projectile (`mob_teams`).
                let w = self.mob_world_base_without_teams(&[]);
                let rain = self.arrow_rain();
                let leaves = |p: &Projectile, from: Vec3| {
                    let owner = super::nether_portal::pearl_owner(p);
                    let sections = &mut portal_sections.borrow_mut();
                    if answer != Some(false) {
                        met.set(self.portal_in_flight(p, from, p.position, owner, sections));
                    }
                    met.get().is_some()
                };
                let mut scene = self.arrow_scene(&rain);
                if has_portals {
                    scene.portals = Some(&leaves);
                }
                projectiles.update(i, |p| {
                    use horizon_client::arrows::{ArrowEvent, ArrowSound, BlockReaction};
                    if vanish
                        && matches!(p.kind, ProjectileKind::EnderPearl)
                        && (p.owner == Some(Who::Player)
                            && p.guest
                                .map_or(cache.host_dead, |c| cache.dead_guests.contains(&c))
                            || p.owner_uuid
                                .is_some_and(|u| cache.dead_guest_uuids.contains(&u)))
                    {
                        keep_flags[i] = false;
                        return;
                    }
                    // The projectile as it was, to fly on if a mod cancels its impact.
                    let before = (hear && !p.stuck).then(|| p.clone());
                    let wind_before = vehicle_winds.before(p, &self.crystals);
                    let mob_shot = !matches!(p.owner, Some(Who::Player));
                    // A player's arrows, snowballs and eggs meet every player; a
                    // guest's flies from that guest (Projectile.getOwner), not
                    // from the host, until it has left them.
                    let pvp = !mob_shot && super::lan_pvp::meets_players(&p.kind);
                    let shooter = p
                        .guest
                        .filter(|_| pvp)
                        .and_then(|c| cache.guest_entities.iter().find(|(g, _)| *g == c))
                        .map(|&(_, id)| Who::Mob(id));
                    if shooter.is_some() {
                        p.owner = shooter;
                    }
                    let use_guests = (mob_shot || pvp) && cache.has_guests;
                    if p.arrow.is_some() && !horizon_client::arrows::reads_targets(p) {
                        // A stuck arrow's tick asks no box: none is gathered for it (thousands of
                        // arrows lie in the ground after a battle).
                        near.clear();
                    } else {
                        let reach = horizon_client::projectile_reach::TargetCells::reach(
                            p.position,
                            p.velocity,
                            p.acceleration_power().unwrap_or(0.0),
                        );
                        let shulker_target = match p.kind {
                            ProjectileKind::ShulkerBullet { target, .. } => target,
                            _ => None,
                        };
                        let mut named = [Who::Player; 2];
                        let mut n = 0;
                        for who in p.collision_owner().into_iter().chain(shulker_target) {
                            named[n] = who;
                            n += 1;
                        }
                        if use_guests {
                            if std::mem::take(&mut cache.guests_due) {
                                (cache.targets_guests, cache.cells_guests) =
                                    self.lan_projectile_guest_cells(&cache.targets);
                            }
                            cache.cells_guests.select(
                                &cache.targets_guests,
                                reach,
                                &named[..n],
                                &mut near,
                            );
                        } else {
                            cache
                                .cells
                                .select(&cache.targets, reach, &named[..n], &mut near);
                        }
                        // The pickable projectiles come after the entities.
                        near.extend_from_slice(&winds);
                    }
                    let mut height_removed = false;
                    let (mut keep, mut hit) = if p.arrow.is_some() {
                        // The owner's root-vehicle tree: until the arrow has
                        // left it none of it can be hit, and the tree is only
                        // gathered while that is still to decide.
                        if p.left_owner || !horizon_client::arrows::reads_targets(p) {
                            horizon_client::arrows::tick_tree(p, &scene, &near, &[], &[])
                        } else {
                            let (who, boxes) = self.thrown_ridden(p.collision_owner(), &near);
                            horizon_client::arrows::tick_tree(p, &scene, &near, &who, &boxes)
                        }
                    } else {
                        if cache.free_stands {
                            self.drop_no_physics_stands(&p.kind, &mut near);
                        }
                        let world = ProjWorld {
                            w: &w,
                            targets: &near,
                            border,
                        };
                        let owner = shooter.map_or(p.owner, |_| Some(Who::Player));
                        // Snow that an earlier shot of this pass melted still stands here: a shot
                        // that meets it breaks on it, as it would on the block below.
                        let melting = |pos: [i32; 3]| {
                            arrow_events.iter().any(|(_, event)| {
                                matches!(event, ArrowEvent::Block { pos: at, reaction: BlockReaction::PutOut, .. }
                                    if [at.x, at.y, at.z] == pos)
                            })
                        };
                        match p.tick(&world) {
                            (_, Hit::Block { pos, .. })
                                if p.put_out_by_hit(pos)
                                    && !melting(pos)
                                    && self
                                        .shot_melts_snow((owner, p.guest, p.owner_uuid), pos) =>
                            {
                                (p.fly_on_from_melted(&world), Hit::None)
                            }
                            result => result,
                        }
                    };
                    if p.was_height_removed() {
                        height_removed = true;
                    }
                    if has_portals && !height_removed && p.arrow.is_none() && hit != Hit::None {
                        let hit_at = p.position;
                        if matches!(p.kind, ProjectileKind::ShulkerBullet { .. }) {
                            // `ShulkerBullet.tick` goes the whole way of its motion.
                            p.position = p.previous.add_vector(p.velocity);
                        }
                        if leaves(p, p.previous) {
                            (keep, hit) = (true, Hit::None);
                        } else {
                            p.position = hit_at;
                        }
                    }
                    if shooter.is_some() {
                        p.owner = Some(Who::Player);
                    }
                    if to_ask && met.get().is_some() {
                        return;
                    }
                    // A contact of a projectile without horizontal motion makes nothing (`powder_snow_particle`:
                    // `particle_velocity` refuses it before any draw), so its sweep is skipped: every arrow stuck in
                    // the ground swept its cells each tick.
                    let snow_moot = p.velocity.x == 0.0 && p.velocity.z == 0.0;
                    if !snow_moot
                        && ((p.is_thrown() && !matches!(p.kind, ProjectileKind::LlamaSpit))
                            || p.is_arrow() && p.arrow.as_ref().is_none_or(|a| !a.no_physics))
                    {
                        for block in horizon_client::powder_snow::contacts(
                            p.previous,
                            p.position,
                            p.bounds(),
                            false,
                            |at| w.block_name(at.x, at.y, at.z) == "minecraft:powder_snow",
                        ) {
                            snow_contacts.push((block, p.position, p.velocity));
                        }
                    }
                    if let Some(at) = p.take_shoot_event() {
                        shoot_events.push((p.owner, p.guest, [at.x, at.y, at.z]));
                    }
                    if p.take_fire_destroyed() {
                        burned.push(p.clone());
                    }
                    let (pitch, blocks) = p.take_put_out();
                    let owner = (p.owner, p.guest, p.owner_uuid);
                    for pos in blocks {
                        let event = self.projectile_reaction(owner, pos, BlockReaction::PutOut);
                        arrow_events.extend(event.map(|event| (p.position, event)));
                    }
                    arrow_events.extend(pitch.map(|pitch| {
                        let (sound, volume) = (ArrowSound::Extinguish, 0.7);
                        let event = ArrowEvent::Sound {
                            sound,
                            volume,
                            pitch,
                        };
                        (p.position, event)
                    }));
                    // AbstractHurtingProjectile.tick ends with createParticleTrail.
                    if super::remote_projectiles::has_smoke_trail(&p.kind) {
                        trails.push(p.position);
                    }
                    collect_pearl_bubble_tops(&w, p, keep, hit, &mut bubble_tops);
                    let events_from = arrow_events.len();
                    if let Some(a) = p.arrow.as_mut() {
                        arrow_events.extend(a.events.drain(..).map(|e| {
                            if e == horizon_client::arrows::ArrowEvent::ShootEvent {
                                shoot_events.push((p.owner, p.guest, p.position.components()));
                            }
                            (p.position, e)
                        }));
                    }
                    let wind = matches!(
                        p.kind,
                        ProjectileKind::WindCharge | ProjectileKind::BreezeWindCharge
                    );
                    // Entity.deflection: a breeze turns every projectile but wind charges away.
                    if let Hit::Entity {
                        who: Who::Mob(id),
                        at,
                    } = hit
                        && !wind
                        && cache.breezes.contains(&id)
                    {
                        // `Projectile.hitTargetOrDeflectSelf`: the same
                        // deflector again neither deflects (no draw, no
                        // sound) nor runs `onHit`; it only turns back once.
                        let first = p.last_deflected_by != Some(id);
                        if first {
                            super::wind::reverse(p);
                            p.last_deflected_by = Some(id);
                        }
                        if p.arrow.is_some() {
                            horizon_client::arrows::finish_entity_hit(
                                p,
                                &scene,
                                EntityHit::Deflected,
                            );
                            let a = p.arrow.as_mut().expect("an arrow");
                            arrow_events.extend(a.events.drain(..).map(|e| {
                                if e == horizon_client::arrows::ArrowEvent::ShootEvent {
                                    shoot_events.push((p.owner, p.guest, p.position.components()));
                                }
                                (p.position, e)
                            }));
                        }
                        if first {
                            deflections.push((id, [at.x, at.y, at.z]));
                        }
                        return;
                    }
                    // A charge past the world's top already burst in its own
                    // tick (`AbstractHurtingProjectile.killIfTooHigh`).
                    vehicle_winds.met(p.id, wind_before, hit, &self.crystals);
                    if hit != Hit::None {
                        if !height_removed && let Some(before) = before {
                            impacts.push(Impact {
                                index: i,
                                before,
                                hit,
                                hit_slot: hits.len(),
                                events: events_from..arrow_events.len(),
                            });
                        }
                        hits.push((p.clone(), hit));
                    }
                    keep_flags[i] = keep;
                    // Projectile.onHit: the redirectable projectile it hit (a ghast's
                    // fireball or a wind charge) turns before its own tick.
                    if let Hit::Entity {
                        who: Who::Mob(id), ..
                    } = hit
                        && let Some(j) = pickable_projectile_hit(id)
                    {
                        redirect = Some((j, (p.owner, p.owner_uuid, p.guest)));
                    }
                });
            }
            if let Some(way) = met.get().filter(|_| answer.is_none()) {
                if let Some(unflown) = unflown {
                    let flown = (projectiles[i].position, projectiles[i].velocity);
                    let mut may = false;
                    let proj_changed = self.projectile_yield_each(
                        &mut projectiles,
                        &mut proj_ids,
                        &mut keep_flags,
                        &mut impacts,
                        &mut cache,
                        |game| may = game.may_leave_by(current_id, way),
                    );
                    if proj_changed {
                        redirectable_candidates =
                            redirectable_projectile_indices(&projectiles, &redirectable_types);
                    }
                    // One the mod moved, turned or discarded is done for this tick.
                    let target = super::commands::Target::Projectile(current_id);
                    let here = projectiles.iter().position(|p| {
                        p.id == current_id
                            && (p.position, p.velocity) == flown
                            && !self.persist.removals.contains(&target)
                    });
                    if let Some(here) = here {
                        projectiles.store_back(here, unflown);
                        answered = Some((current_id, may));
                    }
                    i = here
                        .or_else(|| {
                            projectiles.iter().position(|p| {
                                !self.entity_joined_this_pass(p.id) && p.join > current_join
                            })
                        })
                        .unwrap_or(projectiles.len());
                    continue;
                }
                self.may_leave_by(current_id, way);
            }
            // `AbstractHurtingProjectile.tick` ignites a fireball every tick, and
            // `Entity.igniteForTicks` clears its freeze.
            if projectiles[i].kind.is_item_fireball()
                && let Some(horizon_core::nbt::Tag::Compound(raw)) =
                    self.persist.raw.get_mut(&current_id)
            {
                raw.remove(&"TicksFrozen".into());
            }
            if let Some((j, (owner, owner_uuid, guest))) = redirect {
                let look = self.owner_look(owner, guest);
                projectiles.update(j, |wind| {
                    super::deflect::aim_deflect(wind, look, owner, owner_uuid, guest);
                });
            }
            keep_flags[i] = keep_flags[i]
                && section_steps::record(
                    self,
                    &mut section_steps,
                    projectiles.get(i),
                    at,
                    keep_flags[i],
                );
            // `ThrownEnderpearl.tick`: decrement the per-pearl ticket timer
            // after a surviving tick, and refresh the radius-2 ticket only
            // when the timer runs out or the pearl crossed a chunk border.
            let pearl_ticket_refresh = if keep_flags[i]
                && !self.options.execution_role.is_client()
                && matches!(projectiles[i].kind, ProjectileKind::EnderPearl)
            {
                let chunk = Self::chunk_of(projectiles[i].position);
                let chunk_before = pearl_chunk_before.unwrap_or(chunk);
                let timer = projectiles.update(i, |pearl| {
                    pearl.ender_pearl_ticket_timer = pearl.ender_pearl_ticket_timer.wrapping_sub(1);
                    pearl.ender_pearl_ticket_timer
                });
                (timer <= 0 || chunk_before != chunk).then_some(chunk)
            } else {
                None
            };
            let pearl_ticket_chunk = if let Some(chunk) = pearl_ticket_refresh
                && let Some(owner) = projectiles[i].owner_uuid
            {
                let online =
                    online_player_uuids.get_or_insert_with(|| {
                        let mut owners = horizon_client::fast_hash::FxHashSet::default();
                        // A local host has a player body but no guest connection.
                        // Do not use the saved world owner's UUID when no host is present.
                        if self.player.is_some()
                            && self.lan_acting.is_none()
                            && let Some(uuid) = self.level.player_uuid
                        {
                            owners.insert(uuid);
                        }
                        if let Some(host) = self.lan.as_ref() {
                            owners.extend(
                                host.hub
                                    .guests
                                    .iter()
                                    .filter(|guest| guest.participates_online())
                                    .map(|guest| {
                                        horizon_client::lan::playerdata::uuid_ints(guest.uuid)
                                    }),
                            );
                            // Other region games own their guests, but this level
                            // still ticks pearls that entered its chunks.
                            owners.extend(host.hub.roster_others_list().into_iter().map(|entry| {
                                horizon_client::lan::playerdata::uuid_ints(entry.uuid)
                            }));
                        }
                        owners
                    });
                if online.contains(&owner) {
                    projectiles.update(i, |pearl| {
                        pearl.ender_pearl_ticket_timer =
                            horizon_client::ticket_levels::ENDER_PEARL_TICKET_REFRESH;
                    });
                    Some(chunk)
                } else {
                    None
                }
            } else {
                None
            };
            if let Some(chunk) = pearl_ticket_chunk {
                self.tickets.add_ender_pearl(chunk);
            }
            if each_here {
                let proj_changed = self.projectile_yield_each(
                    &mut projectiles,
                    &mut proj_ids,
                    &mut keep_flags,
                    &mut impacts,
                    &mut cache,
                    |game| {
                        game.native_entity_tick_post(game.dim.id(), current_id, current_kind);
                    },
                );
                if proj_changed {
                    redirectable_candidates =
                        redirectable_projectile_indices(&projectiles, &redirectable_types);
                }
                i = if proj_changed {
                    projectiles
                        .iter()
                        .position(|p| !self.entity_joined_this_pass(p.id) && p.join > current_join)
                        .unwrap_or(projectiles.len())
                } else {
                    i + 1
                };
            } else {
                i += 1;
            }
        }
        horizon_threads::work::clear_work();
        self.portals.level.sections = portal_sections.into_inner();
        self.creatures.pickable_projectile_targets = winds;
        for (block, position, movement) in snow_contacts {
            self.powder_snow_particle(block, position, movement);
        }
        let last_ticked_join = projectiles
            .iter()
            .filter(|p| p.join >= lo && p.join < hi)
            .map(|p| p.join)
            .max();
        let listed = keep_flags.clone();
        let mut idx = 0;
        if impacts.is_empty() {
            projectiles.retain(|_| {
                let keep = keep_flags[idx];
                idx += 1;
                keep
            });
        } else {
            // Keep the owners of impacts that may replay alive until the verdict.
            let mut removed = projectiles
                .extract_if(|_| {
                    let take = !keep_flags[idx];
                    idx += 1;
                    take
                })
                .collect();
            self.native_settle_impacts(
                &mut projectiles,
                &mut removed,
                &listed,
                impacts,
                &mut hits,
                &mut arrow_events,
            );
        }
        for (owner, guest, at) in shoot_events {
            self.with_projectile_dispatch(&mut projectiles, |game| {
                game.projectile_shoot_event(owner, guest, at);
            });
        }
        self.smoke_trails(trails);
        self.dragon_breath_trails();
        for pos in bubble_tops {
            self.bubble_column_particles(pos);
        }
        // Breeze.onProjectileDeflect: level.playSound(null, breeze,
        // BREEZE_DEFLECT, HOSTILE, 1, 1).
        for (breeze, at) in deflections {
            let sound = LevelSound::new("minecraft:entity.breeze.deflect", at, 1.0, 1.0)
                .in_source(SoundSource::Hostile);
            self.play_bound_sound(sound, breeze, None);
        }
        for (at, event) in arrow_events {
            self.arrow_event(at, event);
        }
        // `Entity.applyEffectsFromBlocks` sweeps the original cohort by join identity:
        // settlement can remove rows or append hook spawns. Contacts need the lent
        // level here, after the read-only borrow, each still in this batch's tick.
        for i in 0..projectiles.len() {
            if projectiles[i].join < lo
                || last_ticked_join.is_none_or(|last| projectiles[i].join > last)
            {
                continue;
            }
            // A canceled tick skips the flight and its block contacts alike:
            // `applyEffectsFromBlocks` is part of the tick that did not run.
            if round.canceled(projectiles[i].id) {
                continue;
            }
            projectiles.update(i, |p| self.sweep_projectile_inside(p));
        }
        self.creatures.projectiles.restore(
            projectiles,
            horizon_client::join_seq::RestoreOrder::SpawnsFirst,
        );
        section_steps::finish(self, section_steps);
        for mut p in burned {
            // `ShulkerBullet.hurtServer`: the hurt sound and crit burst, then
            // `destroy` (its entity_damage game event) as the bullet goes.
            let at = [p.position.x, p.position.y, p.position.z];
            self.audio
                .play("minecraft:entity.shulker_bullet.hurt", Some(at), 1.0, 1.0);
            if let Some(ty) = horizon_client::particles::ParticleType::from_name("crit") {
                let options = horizon_client::particles::ParticleOptions::simple(ty);
                self.particles
                    .send_particles(&options, at, [0.2, 0.2, 0.2], 0.0, 15);
                self.lan_level_particles(&options, at, [0.2, 0.2, 0.2], 0.0, 15, None);
            }
            self.shulker_bullet_destroyed(&p);
            if p.take_lava_destroyed() {
                // `Entity.lavaHurt` after the hurt took: the generic burn,
                // pitched off the bullet's own random — one draw from a
                // bullet nothing draws from again.
                let pitch = 2.0 + p.entity_random().next_float() * 0.4;
                self.audio
                    .play("minecraft:entity.generic.burn", Some(at), 0.4, pitch);
            }
        }
        self.native_tick_post_batch(round);
        for (p, hit) in hits {
            let Some((mut p, hit)) = self.broken_vehicle_retick(p, hit, &mut vehicle_winds) else {
                continue;
            };
            // `ThrowableProjectile.tick`, `AbstractHurtingProjectile.tick` and
            // `AbstractArrow.stepMoveAndHit` move to the hit and run
            // `applyEffectsFromBlocks` before `onHit` breaks the projectile.
            if crate::game::entity::Entity::sweeps_blocks_inside(&p)
                && self.creatures.projectiles.locate(p.join).is_none()
            {
                use crate::game::block_ticks::BodyContact;
                self.leaving_body_contacts(BodyContact {
                    arrow: p.arrow.is_some(),
                    ..BodyContact::of(&p)
                });
            }
            // A player's arrow on another player lands as the victim's hurt.
            if let Some(victim) = self.projectile_pvp_victim(&p, hit) {
                self.projectile_hits_player(&p, hit, victim)?;
                continue;
            }
            // A guest's projectile lands as theirs: a pearl takes them, what
            // it hurts answers to them. One hitting the host (`Who::Player`
            // here) contacts the host, but a pearl still takes its thrower.
            let hits_host = matches!(
                hit,
                Hit::Entity {
                    who: Who::Player,
                    ..
                }
            );
            // A pearl that loaded before its thrower joined this game, or on a connection they have left since, is
            // theirs: it takes them.
            if let Some(conn) = self.pearl_thrower_here(&p) {
                (p.owner, p.guest) = (Some(Who::Player), Some(conn));
            } else if p.kind == ProjectileKind::EnderPearl
                && p.owner_uuid.is_some()
                && p.guest.take().is_some()
            {
                p.owner = None;
            }
            // One whose thrower another region holds takes them too.
            let far_owner = (p.guest.is_none()
                && p.kind == horizon_client::projectiles::ProjectileKind::EnderPearl)
                .then(|| self.far_pearl_owner_by_uuid(&p))
                .flatten();
            if let Some(uuid) = far_owner {
                self.land_far_pearl(&p, hit, uuid)?;
                continue;
            }
            match p.guest {
                Some(conn) if !hits_host || p.kind == ProjectileKind::EnderPearl => {
                    // Name the host by id across the swap. Who::Player will
                    // refer to the thrower during the teleport hook.
                    let hit = if let Hit::Entity {
                        who: Who::Player,
                        at,
                    } = hit
                    {
                        let attack = self.projectile_attack(&p);
                        let refused = !self.projectile_hit_on_host_allowed(conn);
                        self.with_attack(attack, |g| g.pearl_player_contact(&p, refused));
                        Hit::Entity {
                            who: Who::Mob(self.own_entity_id() as u32),
                            at,
                        }
                    } else {
                        hit
                    };
                    self.guest_projectile_hit(conn, &mut p, hit)?;
                }
                Some(conn)
                    if p.owner == Some(Who::Player)
                        && matches!(
                            p.kind,
                            ProjectileKind::Arrow { .. }
                                | ProjectileKind::Snowball
                                | ProjectileKind::IceBall
                                | ProjectileKind::Thrown(_)
                                | ProjectileKind::WindCharge
                        )
                        && !self.projectile_hit_on_host_allowed(conn) =>
                {
                    // Refuse damage but still let the projectile bounce, break or burst.
                    let saved = std::mem::replace(&mut self.combat.refuse_player_hit, true);
                    let result = self.projectile_hit(&p, hit);
                    self.combat.refuse_player_hit = saved;
                    result?;
                }
                _ => self.projectile_hit(&p, hit)?,
            }
            // ShulkerBullet.onHit ends with `destroy`, whatever the bullet hit.
            if matches!(p.kind, ProjectileKind::ShulkerBullet { .. }) {
                self.shulker_bullet_destroyed(&p);
            }
        }
        self.flush_lan_explosions();
        self.flush_wind_bursts()
    }
    /// Throwables and spawn eggs (SnowballItem/EggItem/EnderpearlItem/SpawnEggItem.use).
    pub(in crate::game) fn throw_item(&mut self, stack: &ItemStack) -> Result<bool> {
        let item = &*stack.item;
        let kind = match item {
            "minecraft:snowball" => ProjectileKind::Snowball,
            "minecraft:ice_ball" => ProjectileKind::IceBall,
            "minecraft:egg" | "minecraft:blue_egg" | "minecraft:brown_egg" => ProjectileKind::Egg,
            "minecraft:ender_pearl" => ProjectileKind::EnderPearl,
            "minecraft:wind_charge" => {
                let thrown = self.throw_wind_charge(stack)?;
                if thrown {
                    self.apply_use_cooldown(stack);
                }
                return Ok(thrown);
            }
            _ if horizon_client::block_entity_item::is_spawn_egg(
                stack,
                world_items!(self).get(&stack.item),
            ) =>
            {
                return self.use_spawn_egg(stack);
            }
            _ => match horizon_client::projectiles::thrown_by_item(item) {
                Some(t) => ProjectileKind::Thrown(t),
                None => return Ok(false),
            },
        };
        let Some(eye) = self.eye_position() else {
            return Ok(false);
        };
        let Some(p) = self.player.as_ref() else {
            return Ok(false);
        };
        // SnowballItem / EggItem / EnderpearlItem.playSound: the player's
        // feet (getX/getY/getZ), not the eye the projectile starts from.
        let feet = [p.position.x, p.position.y, p.position.z];
        // Projectile.shootFromRotation adds getKnownMovement: what the thrower last moved.
        let on_ground = p.ground.on_ground;
        let velocity = self.known_player_movement();
        // ThrowableItemProjectile(type, owner, level, stack): getEyeY() - 0.1F.
        let start = Vec3::new(eye[0], eye[1] - f64::from(0.1_f32), eye[2]);
        let mut proj = Projectile::new(kind.clone(), start, Some(Who::Player));
        proj.set_thrown_stack(stack);
        proj.shoot_from_rotation(self.pitch, self.yaw, 0.0, 1.5, 1.0, velocity, on_ground);
        self.spawn_projectile(proj, stack);
        // SnowballItem.use / EggItem.use / EnderpearlItem.use: awardStat(ITEM_USED).
        self.award_stat("used", item, 1);
        // ItemStack.use's applyAfterUseComponentSideEffects: the pearl's
        // second is the `use_cooldown` component, as for any thrown item.
        self.apply_use_cooldown(stack);
        let sound = match kind {
            ProjectileKind::Snowball | ProjectileKind::Thrown(_) => {
                "minecraft:entity.snowball.throw"
            }
            ProjectileKind::IceBall => "minecraft:entity.ice_ball.throw",
            ProjectileKind::Egg => "minecraft:entity.egg.throw",
            _ => "minecraft:entity.ender_pearl.throw",
        };
        let pitch = 0.4 / (self.world.random.next_float() * 0.4 + 0.8);
        self.audio.play(sound, Some(feet), 0.5, pitch);
        self.swing_arm();
        if !self.creative
            && let Some(s) = self.held_mut().as_mut()
        {
            s.count -= 1;
            if s.count == 0 {
                *self.held_mut() = None;
            }
        }
        if kind == ProjectileKind::Egg
            && let (Some(player), Some(name)) = (self.lan_acting_uuid, self.lan_acting_name.clone())
        {
            self.native_player_egg_throw(player, &name);
        }
        Ok(true)
    }
}

/// The pearl already received its push in Projectile::tick. Only collect the
/// bubble-column tops for the server's particle pass.
pub(super) fn collect_pearl_bubble_tops(
    w: &MobWorld<'_>,
    p: &Projectile,
    keep: bool,
    hit: Hit,
    bubble_tops: &mut Vec<BlockPos>,
) {
    if keep && hit == Hit::None && matches!(p.kind, ProjectileKind::EnderPearl) {
        let (at, h) = (p.position, 0.125);
        bubble_tops.extend(horizon_client::motion::bubble_column_surfaces(
            w.world,
            w.registry,
            w.facts,
            w.collision,
            Aabb::new(
                Vec3::new(at.x - h, at.y, at.z - h),
                Vec3::new(at.x + h, at.y + 2.0 * h, at.z + h),
            ),
        ));
    }
}

/// The indices of the projectiles whose entity type is in
/// `#minecraft:redirectable_projectile` (`members`), in list order: the only
/// ones [`pickable_projectile_hitboxes_with_tags_into`] can find, so each
/// projectile's search goes over these instead of the whole list (every
/// arrow in flight read every other projectile each tick). A projectile's
/// entity type never changes, so a list made once from the tag set holds
/// for a whole tick; the stuck check still happens per search.
pub(super) fn redirectable_projectile_indices(
    projectiles: &[Projectile],
    members: &std::collections::HashSet<String>,
) -> Vec<usize> {
    projectiles
        .iter()
        .enumerate()
        .filter(|(_, q)| members.contains(q.entity_type()))
        .map(|(j, _)| j)
        .collect()
}

/// The boxes of the redirectable projectiles a projectile's tick can strike:
/// of `candidates` ([`redirectable_projectile_indices`] of `projectiles`),
/// those still alive and redirectable, not `skip` itself.
pub(super) fn pickable_projectile_hitboxes_with_tags_into(
    projectiles: &[Projectile],
    candidates: &[usize],
    alive: &[bool],
    skip: usize,
    redirectable: &std::collections::HashSet<String>,
    out: &mut Vec<(Who, Aabb)>,
) {
    out.clear();
    out.extend(
        candidates
            .iter()
            .map(|&j| (j, &projectiles[j]))
            .filter(|(j, q)| {
                *j != skip
                    && alive[*j]
                    && super::deflect::redirectable_in(q, redirectable)
                    && !(matches!(
                        &projectiles[skip].kind,
                        ProjectileKind::WindCharge | ProjectileKind::BreezeWindCharge
                    ) && matches!(
                        &q.kind,
                        ProjectileKind::WindCharge | ProjectileKind::BreezeWindCharge
                    ))
            })
            .map(|(j, q)| (Who::Mob(PICKABLE_PROJECTILE_IDS + j as u32), q.aabb())),
    );
}

#[cfg(test)]
pub(super) fn pickable_projectile_hitboxes(
    projectiles: &[Projectile],
    alive: &[bool],
    skip: usize,
    redirectable: &std::collections::HashSet<String>,
) -> Vec<(Who, Aabb)> {
    let mut out = Vec::new();
    let candidates = redirectable_projectile_indices(projectiles, redirectable);
    pickable_projectile_hitboxes_with_tags_into(
        projectiles,
        &candidates,
        alive,
        skip,
        redirectable,
        &mut out,
    );
    out
}
