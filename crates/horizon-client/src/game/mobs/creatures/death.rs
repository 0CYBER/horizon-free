// Included in creatures/mod.rs to preserve its existing module scope.
// Mob death handling, slime/magma splitting, kill credit, experience, and loot drops.

impl Game<'_> {
    /// `LivingEntity.makePoofParticles` (entity event 60) about a mob's box.
    pub(in crate::game) fn death_poof(&mut self, at: [f64; 3], width: f64, height: f64) {
        let options = horizon_client::particles::ParticleOptions::simple(
            horizon_client::particles::ParticleType::Poof,
        );
        for _ in 0..20 {
            let r = self.particles.level_random();
            let xa = r.next_gaussian() * 0.02;
            let ya = r.next_gaussian() * 0.02;
            let za = r.next_gaussian() * 0.02;
            let x = at[0] + width * (2.0 * r.next_double() - 1.0) - xa * 10.0;
            let y = at[1] + height * r.next_double() - ya * 10.0;
            let z = at[2] + width * (2.0 * r.next_double() - 1.0) - za * 10.0;
            self.particles.add(&options, [x, y, z], [xa, ya, za]);
        }
    }
    /// `LivingEntity.die` right after the hit that killed the mob `id`, not
    /// with the next tick's deaths, which then skip it. True when `id` is a
    /// dead mob still in the level.
    pub(in crate::game) fn mob_dies_now(&mut self, id: u32) -> bool {
        let Some(m) = self
            .mobs
            .iter()
            .find(|m| m.id == id && !m.alive() && !m.removed)
            .cloned()
        else {
            return false;
        };
        if self.died.insert(id) {
            self.mob_died(&m);
        }
        true
    }
    /// LivingEntity.die / dropAllDeathLoot.
    pub(in crate::game) fn mob_died(&mut self, m: &Mob) {
        // The killing blow for the drop hooks.
        let source = (!mod_api::__private::mods().is_empty()).then(|| self.mob_damage_source(m));
        let killer = self
            .last_hurt_by_player
            .get(&m.id)
            .copied()
            .filter(|_| m.ai.last_hurt_by_player > 0)
            .and_then(|credit| self.resolve_player_credit(credit));
        if self.mob_death_canceled(m) {
            return;
        }
        // LivingEntity.die: a sleeper gets up, and its bed is free again.
        if let Some(bed) = horizon_client::mobs::villager::sleeping_pos(m) {
            self.wake_villager(m.id);
            // The body may be gone already.
            self.set_bed_occupied(bed, false);
        }
        // `LivingEntity.die` calls `stopUsingItem` before anything is dropped:
        // the synced use ends, with its interact-finish vibration.
        let using_off_hand = self
            .mobs
            .iter()
            .find(|body| body.id == m.id)
            .filter(|body| horizon_client::mobs::spear_use::is_using_item(body))
            .map(|body| body.extra.using_off_hand);
        if let Some(off_hand) = using_off_hand {
            // The use ends before the finish vibration (vanilla clears the
            // using flag first): a listener the vibration runs synchronously
            // must find no active use to release a second time.
            let stack = self.mob_hand_stack(m.id, off_hand);
            if let Some(body) = self.mobs.iter_mut().find(|body| body.id == m.id) {
                horizon_client::mobs::spear_use::stop_using_item(body);
            }
            if let Some(stack) = stack {
                self.mob_use_vibration(m.id, &stack, "minecraft:item_interact_finish");
            }
        }
        // `LivingEntity.die`: a named entity's death reaches the server log.
        if !m.removed && (m.custom_name.is_some() || m.custom_name_text.is_some()) {
            let message = self.mob_death_message(m, killer).plain();
            ::log::info!(
                "{}",
                crate::game::combat::named_death_line(m, &self.level.name, &message)
            );
        }
        // LivingEntity.die leaves `lastHurtByPlayer` intact while the body
        // stays in the world; it expires with the memory timer or body removal.
        // TamableAnimal.die, before the rest of LivingEntity.die.
        self.tell_owner_pet_died(m, killer);
        self.love_cause.remove(&m.id);
        let by_player = m.ai.last_hurt_by_player > 0;
        let mut dying = m.clone();
        // LivingEntity.die: the death is heard, and a sculk catalyst nearby
        // takes the experience (before the loot is dropped). It takes what
        // would drop, whoever killed the mob. Experience the catalyst takes is
        // never dropped, so living_experience_drop does not hear of it.
        self.sculk_mob_died(m);
        let mut catalyst_xp = 0;
        let consumed =
            self.catalyst_takes_experience([m.position.x, m.position.y, m.position.z], |_| {
                catalyst_xp = if horizon_client::mobs::drops::drops_experience(&dying) {
                    horizon_client::mobs::drops::base_experience(&mut dying).max(0) as u32
                } else {
                    0
                };
                catalyst_xp
            });
        // `SculkCatalystBlockEntity.CatalystListener.tryAwardItSpreadsAdvancement`:
        // with experience to take, KILL_MOB_NEAR_SCULK_CATALYST goes to the
        // mob's `getLastHurtByMob` only when that is a player. A tame wolf's
        // bite, or a mob's hit after a player's, names that mob there, so no
        // one gets it, though the player credit (`killer`) still takes the
        // kill. When a player hurt it last, that hit also set the credit.
        if consumed && catalyst_xp > 0 && m.ai.last_hurt_by == Some(Who::Player) {
            let who = match killer {
                Some(Some(conn)) if self.lan_acting == Some(conn) => {
                    Some(super::commands::Target::Player)
                }
                Some(Some(conn)) => Some(super::commands::Target::Guest(conn)),
                Some(None) if self.lan_acting.is_none() => Some(super::commands::Target::Player),
                _ => None,
            };
            if let Some(who) = who {
                self.for_player(who, |g| {
                    // CatalystListener: trigger(player, killedEntity, damageSource).
                    let view = g.mob_entity(m);
                    let blow = g.last_blow(m);
                    g.trigger_killed_as(
                        "minecraft:kill_mob_near_sculk_catalyst",
                        &view,
                        blow.as_ref(),
                    );
                });
            }
        }
        if let Some(killer) = killer {
            // Only the resolved player receives statistics and advancements.
            match killer {
                Some(conn) if self.lan_acting != Some(conn) => {
                    self.as_guest(conn, |g| g.credit_kill(m));
                }
                _ => self.credit_kill(m),
            }
        }
        // The body keeps its scores until it is removed (`ServerLevel.
        // EntityCallbacks.onDestroyed` → `Scoreboard.entityRemoved`, run by
        // `score_destroyed_entities`): LivingEntity.die does not reset them.
        // Raider.die's hero and Villager.tellWitnessesThatIWasMurdered go to
        // the causing entity, not the credited player: a tame wolf's kill is
        // neither its owner's heroism nor a murder by them, nor is a fall's.
        let slain_by_player = by_player && super::combat::killed_by_player(m);
        self.raider_died(m, slain_by_player, killer.flatten());
        self.villager_murdered(m, slain_by_player, killer.flatten());
        let pos = [m.position.x, m.position.y, m.position.z];
        let killer_entity = self.killer_loot_entity(killer.flatten());
        // LAST_DAMAGE_PLAYER only while the player is still in the world and
        // the hurt memory lasts (LivingEntity.dropFromLootTable). Experience
        // and equipment use the timer alone (dropExperience / playerKilled):
        // a guest who has left still counts.
        let player = killer
            .filter(|_| m.ai.last_hurt_by_player > 0)
            .and_then(|conn| self.killer_uuid(conn));
        if let Some(player) = player.filter(|_| m.extra.leash.is_some()) {
            self.lead_killers.insert(m.id, (player, self.dim));
        }
        self.drop_death_loot(
            &mut dying,
            player,
            m.ai.last_hurt_by_player > 0,
            killer_entity,
            consumed,
            pos,
            source,
        );
        self.finish_mob_death(m, &mut dying, source);
    }
    /// `AbstractCubeMob.remove`: split only as the dead body is removed.
    pub(super) fn split_dead_cube(&mut self, mut dying: Mob) {
        if matches!(
            dying.species(),
            Species::Slime | Species::MagmaCube | Species::SulfurCube
        ) && dying.extra.size > 1
        {
            // AbstractCubeMob.remove: convert without spawn finalization.
            let drawn = horizon_client::mobs::cube::split_count(&mut dying);
            if drawn > 0 {
                let count = self.mob_split_count(&dying, drawn);
                // `AbstractCubeMob.remove` captures `getTeam()` into the
                // `ConversionParams` before the loop; `ConversionType.
                // convertCommon` adds each child to that team and takes the
                // parent out of it while it is still the parent's team.
                self.load_scoreboard();
                let dying_name = horizon_client::save::uuid_text(self.uuid_for(dying.id));
                let team = self
                    .score
                    .board
                    .players_team(&dying_name)
                    .map(|t| t.name.clone());
                for i in 0..count {
                    self.next_entity += 1;
                    let mut child =
                        Mob::new(self.next_entity, dying.kind.clone(), dying.position, 0.0);
                    horizon_client::mobs::cube::split_child(&mut dying, &mut child, i);
                    let mut child_name = None;
                    if let Some(team) = &team {
                        let name = horizon_client::save::uuid_text(self.uuid_for(child.id));
                        self.score.board.add_to_team(&name, team);
                        if self
                            .score
                            .board
                            .players_team(&dying_name)
                            .is_some_and(|t| &t.name == team)
                        {
                            self.score.board.remove_from_team(&dying_name);
                        }
                        child_name = Some(name);
                    }
                    let child_id = child.id;
                    // `SPLIT_ON_DEATH`'s convertCommon: each child keeps the
                    // parent's tags, custom data and portal cooldown.
                    self.copy_conversion_tags(dying.id, child_id);
                    self.copy_conversion_data(dying.id, child_id);
                    self.copy_portal_cooldown(dying.id, child_id);
                    self.mobs.push(child);
                    self.native_mobs_joined(self.mobs.len() - 1, false);
                    // A mod canceling the join takes the child back out and
                    // forgets its UUID, so the destroyed-entity cleanup can
                    // no longer find its team entry: drop it here instead.
                    if let Some(name) = child_name
                        && !self.mobs.iter().any(|m| m.id == child_id)
                    {
                        self.score.board.remove_from_team(&name);
                    }
                }
                // The children carry the parent's cooldown now; its own
                // portal entry goes with the parent.
                self.portals.level.entities.remove(&dying.id);
            }
        }
    }
    /// The killer's side of a mob's death: `ServerPlayer.awardKillScore`'s
    /// statistics and scores, and the `player_killed_entity` trigger.
    pub(super) fn credit_kill(&mut self, m: &Mob) {
        // Player.killedEntity: the killed statistic goes to the causing
        // entity, so a kill by a mob (a tame wolf credited to its owner)
        // leaves it out; ServerPlayer.awardKillScore counts the rest.
        if !killed_by_mob(m) {
            self.award_stat("killed", &m.kind.id, 1);
        }
        self.award_custom_stat("mob_kills", 1);
        self.score_player_killed(super::commands::Target::Mob(m.id));
        let view = self.mob_entity(m);
        let blow = self.last_blow(m);
        self.trigger_killed(&view, blow.as_ref());
    }
    /// The damage source a mob died to (`die`'s), its direct entity included when the mob
    /// recorded one ([`Mob::last_direct`]).
    pub(super) fn last_blow(&self, m: &Mob) -> Option<horizon_client::advancements::DamageView> {
        let (d, _) = m.last_damage?;
        let mut view = self.damage_view(d);
        if let Some(direct) = &m.last_direct {
            match direct {
                // The source names the actual direct entity: it is the causing one only
                // when their types agree (`DamageSource.isDirect`).
                Some(kind) => {
                    let same = view.source.as_ref().is_some_and(|s| s.kind == *kind);
                    view.direct = if same {
                        view.source.clone()
                    } else {
                        Some(horizon_client::advancements::EntityView {
                            kind: kind.clone(),
                            position: d.from.unwrap_or_default(),
                            // `/damage … by` a projectile: the compound its attack lent.
                            nbt: m.last_direct_nbt.as_deref().cloned(),
                            ..Default::default()
                        })
                    };
                    view.is_direct = same;
                }
                // An explicit source with no direct entity.
                None => {
                    view.direct = None;
                    view.is_direct = view.source.is_none();
                }
            }
        }
        // KilledTrigger reads the projectile `die` was given as it hit: the one
        // behind `last_damage`, since kept on the mob.
        if m.last_direct.is_none()
            && projectile_entity(d.kind).is_some()
            && let Some(direct) = view.direct.as_mut()
        {
            direct.nbt = m.last_direct_nbt.as_deref().cloned();
        }
        Some(view)
    }
    /// A mob's damage source as advancement predicates see it: its type, the
    /// causing entity, and the projectile when one dealt it.
    pub(in crate::game) fn damage_view(
        &self,
        d: Damage,
    ) -> horizon_client::advancements::DamageView {
        let source = match d.attacker {
            // Its callers are KilledTrigger's: the source as their killing_blow sees it.
            Some(Who::Player) => Some(self.player_entity_for_any(&[
                "minecraft:player_killed_entity",
                "minecraft:kill_mob_near_sculk_catalyst",
            ])),
            Some(Who::Mob(id)) => self
                .mobs
                .iter()
                .find(|o| o.id == id)
                .map(|o| self.mob_entity(o)),
            None => None,
        };
        let projectile = projectile_entity(d.kind);
        let direct = match projectile {
            Some(kind) => Some(horizon_client::advancements::EntityView {
                kind: kind.into(),
                position: d.from.unwrap_or_default(),
                ..Default::default()
            }),
            None => source.clone(),
        };
        horizon_client::advancements::DamageView {
            kind: source_damage_type(d).to_owned(),
            // DamageSource.isDirect: the causing entity is the direct one.
            is_direct: projectile.is_none(),
            direct,
            source,
            ..Default::default()
        }
    }
    /// `dropAllDeathLoot` through `mobs::drops`: the entity loot table from the
    /// world's random sequence, equipment by drop chance, species extras and
    /// the experience orbs, spawned in order.
    /// The UUID of the player `last_hurt_by_player` keeps: the guest on
    /// connection `conn` (None once they left), else the player in place
    /// (None on a server, which has none of its own).
    /// The entity id of the player `killer_uuid` names for `conn`.
    pub(in crate::game) fn player_entity_id_by_connection(&self, conn: Option<u32>) -> Option<i32> {
        match conn {
            Some(conn) if self.lan_acting != Some(conn) => {
                Some(self.lan.as_ref()?.hub.guest(conn)?.entity_id)
            }
            Some(_) => Some(self.own_entity_id()),
            None if self.lan_acting.is_none() && self.player.is_some() => {
                Some(self.own_entity_id())
            }
            None => None,
        }
    }
    /// [`Self::player_entity_id_by_connection`] for the player who threw or shot something that
    /// lands in a guest's turn, where the host is set aside.
    pub(in crate::game) fn thrower_entity_id(&self, conn: Option<u32>) -> Option<i32> {
        self.player_entity_id_by_connection(conn).or_else(|| {
            let host = self.lan_outer_players.iter().find(|o| o.uuid.is_none())?;
            conn.is_none()
                .then(|| host.player.as_ref().map(|p| p.entity_id))?
        })
    }
    pub(super) fn killer_uuid(&mut self, conn: Option<u32>) -> Option<u128> {
        match conn {
            // During that guest's own turn, the player in place has their UUID.
            Some(conn) if self.lan_acting != Some(conn) => {
                Some(self.lan.as_ref()?.hub.guest(conn)?.uuid)
            }
            Some(_) => Some(self.native_acting_id()),
            None if self.lan_acting.is_none() && self.player.is_some() => {
                Some(self.native_acting_id())
            }
            None => None,
        }
    }
    /// `LivingEntity.dropExperience`: the experience a dying mob or player is worth once
    /// the mods have had their say; 0 when they cancel it.
    pub(in crate::game) fn living_experience_drop(
        &mut self,
        entity: u32,
        kind: &str,
        attacker: Option<u128>,
        original: i32,
    ) -> i32 {
        let (mut amount, mut cancel) = (original, false);
        self.native_living_experience_drop(
            entity,
            kind,
            attacker,
            original,
            &mut amount,
            &mut cancel,
        );
        if cancel { 0 } else { amount.max(0) }
    }
    /// Adds the items a dying entity dropped to the level, each at its own
    /// position. `thrown` gives the motion and pickup delay of a stack (by its index)
    /// that is thrown; the others leave with their own random's motion and
    /// `setDefaultPickUpDelay`'s 10 ticks. With mods, they first hear the list
    /// (`native_living_drops`): edited or canceled.
    pub(in crate::game) fn drop_death_items(
        &mut self,
        dying: &DyingDrops<'_>,
        stacks: Vec<(ItemStack, [f64; 3], i32)>,
        mut thrown: impl FnMut(&mut Self, usize) -> Option<([f64; 3], u32)>,
    ) {
        let Some(source) = &dying.source else {
            for (i, (mut stack, position, age)) in stacks.into_iter().enumerate() {
                if let Some(mint) = &dying.mint {
                    mint.report(self, &mut stack, position);
                }
                let mut random = super::spill::prepare_item_random(None);
                random.state.age = age;
                let (motion, pickup_delay) = thrown(self, i).unwrap_or((random.velocity, 10));
                self.add_item_entity_prepared(
                    stack,
                    position,
                    Some(motion),
                    pickup_delay,
                    Some(random),
                );
            }
            return;
        };
        // Vanilla builds each item entity (and draws its motion) when it
        // collects the drop, before the event sees the list.
        let mut drops: Vec<super::spill::BlockItemDrop> = stacks
            .into_iter()
            .enumerate()
            .map(|(i, (stack, position, age))| {
                let random = super::spill::prepare_item_random(None);
                let (velocity, pickup_delay) = thrown(self, i).unwrap_or((random.velocity, 10));
                super::spill::BlockItemDrop {
                    random: Some(random),
                    stack,
                    position,
                    velocity,
                    pickup_delay,
                    state: super::spill::DropState {
                        age,
                        ..Default::default()
                    },
                }
            })
            .filter(|drop| drop.stack.count > 0 && &*drop.stack.item != "minecraft:air")
            .collect();
        let mut cancel = false;
        if mod_api::__private::listened(mod_api::HookId::LivingDrops)
            && let Ok(mut snapshots) = drops.try_into_api()
        {
            self.native_living_drops(mod_api::__private::LivingDropsCall {
                entity: dying.entity,
                kind: dying.kind,
                player: dying.player,
                source,
                recently_hit: dying.recently_hit,
                drops: &mut snapshots,
                cancel: &mut cancel,
            });
            if let Ok(mut next) =
                super::api_values::item_drops_into_engine(&snapshots, self.items())
            {
                for (drop, original) in next.iter_mut().zip(&drops) {
                    drop.random = original.random;
                }
                drops = next;
            } else {
                cancel = false;
            }
        }
        if cancel {
            return;
        }
        for mut drop in drops {
            if drop.stack.count > 0 && &*drop.stack.item != "minecraft:air" {
                if let Some(mint) = &dying.mint {
                    mint.report(self, &mut drop.stack, drop.position);
                }
                self.spawn_prepared_drop(drop);
            }
        }
    }
    /// `LivingEntity.resolvePlayerResponsibleForDamage` after `source` hurt a
    /// mob: a tame wolf's hit is its owner's (`setLastHurtByPlayer(uuid, 100)`),
    /// so the kill drops experience and player-only loot and the owner, when
    /// in the world, gets the credit (`getKillCredit`); a tame wolf without an
    /// owner clears it. A player's own hits are recorded where they land.
    pub(in crate::game) fn resolve_player_responsible(&mut self, victim: u32, source: Damage) {
        let Some(Who::Mob(attacker)) = source.attacker else {
            return;
        };
        let Some(owner) = self
            .mobs
            .iter()
            .find(|m| m.id == attacker && m.species() == Species::Wolf && m.extra.tame)
            .map(|m| m.extra.owner)
        else {
            return;
        };
        let Some(m) = self.mobs.iter_mut().find(|m| m.id == victim) else {
            return;
        };
        m.ai.last_hurt_by_player = if owner.is_some() { 100 } else { 0 };
        m.ai.last_hurt_by_player_ref = owner;
        match owner {
            Some(uuid) => self.last_hurt_by_player.insert(
                victim,
                super::combat::PlayerCredit(horizon_client::lan::playerdata::ints_uuid(uuid)),
            ),
            None => self.last_hurt_by_player.remove(&victim),
        };
    }
    /// Remember the acting player for a mob's `lastHurtByPlayer`.
    pub(in crate::game) fn remember_mob_player_credit(&mut self, victim: u32) {
        if let Some(uuid) = self.player_uuid_of(self.lan_acting) {
            if let Some(m) = self.mobs.iter_mut().find(|m| m.id == victim) {
                // `setLastHurtByPlayer(player, 100)`: the reference and its
                // memory time are set as one pair, not left to whichever
                // hurt resolve happened to run before this credit.
                m.ai.name_player_hit(uuid);
                m.ai.last_hurt_by_player = 100;
            }
            self.last_hurt_by_player.insert(
                victim,
                super::combat::PlayerCredit(horizon_client::lan::playerdata::ints_uuid(uuid)),
            );
            // The hit that just landed queues its attacker as a bare
            // `Who::Player`; stamp this player's UUID onto it now, before a
            // later hit by someone else replaces the victim-keyed credit
            // above. The reputation tick drains each hit against its own
            // stamped player (`Villager.setLastHurtByMob`).
            if let Some(m) = self
                .mobs
                .iter_mut()
                .find(|m| m.id == victim && m.species() == Species::Villager)
            {
                horizon_client::mobs::villager::ext_mut(m).stamp_pending_hurt_by_player(uuid);
            }
        }
    }
    /// Resolve `EntityReference.getEntity` across levels. None inside means
    /// the player in place; Some is a guest connection.
    pub(in crate::game) fn resolve_player_credit(
        &self,
        credit: super::combat::PlayerCredit,
    ) -> Option<Option<u32>> {
        let uuid = horizon_client::lan::playerdata::uuid_ints(credit.0);
        if self.player.is_some()
            && horizon_client::mobs::tame::owned_by(Some(uuid), self.acting_uuid())
        {
            return Some(self.lan_acting);
        }
        let uuid = horizon_client::lan::playerdata::ints_uuid(uuid);
        self.lan
            .iter()
            .flat_map(|h| h.hub.guests.iter())
            .find(|g| g.placed && g.uuid == uuid)
            .map(|g| Some(g.conn))
    }
    /// `LivingEntity.dropFromGiftLootTable`: the gift table from its random
    /// sequence with the mob as `this` (a chicken's egg depends on its
    /// variant); the loot data of the game's resources decides, and without it
    /// the items' table engine (no entity) rolls it. Whether anything dropped.
    pub(super) fn drop_gift_loot(&mut self, mob: u32, table: &'static str, at: [f64; 3]) -> bool {
        use horizon_world::loot::EntityLootParams;
        let loot = self.server_loot.get();
        let this = self
            .mobs
            .iter()
            .find(|m| m.id == mob)
            .map(|m| self.mob_loot_entity(m));
        let origin = this.as_ref().and_then(|this| this.position).unwrap_or(at);
        let place = self.loot_place_at(origin, None);
        let stacks = horizon_world::loot::with_native_loot_place(place, || match (loot, this) {
            (Some(loot), Some(this)) if loot.has_table(table) => {
                let params = EntityLootParams {
                    origin: this.position,
                    this,
                    ..EntityLootParams::default()
                };
                let seed = self.level.seed;
                // LootContext.Builder.create: the level's random with no sequence.
                let rolled = match loot.random_sequence(table) {
                    Some(id) => loot.roll_entity(table, self.rand_sequences.get(id, seed), &params),
                    None => loot.roll_entity(table, &mut self.world.random, &params),
                };
                rolled
                    .iter()
                    .filter(|s| !s.is_empty())
                    .map(from_loot)
                    .collect()
            }
            _ => world_items!(self).loot_table(table, false, None, &mut self.world.random),
        });
        let dropped = !stacks.is_empty();
        for d in stacks {
            // The ItemEntity constructor's motion, from the entity's own
            // random (not the level's).
            self.spawn_item_own(d, at, 10);
        }
        dropped
    }
}

/// Whether the killing blow's causing entity (`DamageSource.getEntity`) was a
/// mob, such as a tame wolf whose owner gets the kill credit.
pub(super) fn killed_by_mob(m: &Mob) -> bool {
    m.last_damage
        .is_some_and(|(d, _)| matches!(d.attacker, Some(Who::Mob(_))))
}
