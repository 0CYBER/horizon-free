//! `Mob.doHurtTarget` for native mod handles: a mob's melee blow, run through the same combat path
//! a melee goal's blow takes.
use super::{Game, commands::Target, native_server::Acting};
use horizon_client::mobs::{
    self, MobEvent, Who,
    ai::{do_hurt_target, do_hurt_target_any},
    goals::Cx,
};
use mod_api::{AttackRefused, EntityRef, LivingRef, MobRef};

impl Game<'_> {
    /// `Mob.doHurtTarget(target)`, as `MeleeAttack` calls it after its own swing: the blow with
    /// the held weapon, its knockback and the species' effects, dealt through the mob's combat
    /// tick context (`mob_reset_goals` builds the same one). It runs no swing, cooldown or reach
    /// check. True means the blow was dealt; a shield or armour may still take it. False for a
    /// stale or unavailable mob or target, a client, the dragon, a target `native_mob_valid_target`
    /// refuses, a mob that names itself, and a guest target.
    pub(super) fn mob_attack(&mut self, mob: MobRef, target: LivingRef) -> bool {
        let Some(Target::Mob(id)) = self.native_entity_target(mob.entity()) else {
            return false;
        };
        let Some(kind) = self.native_entity_target(target.entity()) else {
            return false;
        };
        let who = match kind {
            Target::Player => Who::Player,
            Target::Mob(other) if other != id => Who::Mob(other),
            _ => return false,
        };
        let Some(index) = self.mobs.iter().position(|m| m.id == id && !m.removed) else {
            return false;
        };
        if !self.native_mob_valid_target(&self.mobs[index], kind) {
            return false;
        }
        let snapshot: Vec<_> = self
            .mobs
            .iter()
            .map(|m| super::creatures::seen(m, self.level.player_uuid, self.items()))
            .collect();
        let mut mobs = self.mobs.lift();
        let mut lent = horizon_client::health::LentLevel::take(&mut self.world);
        let mut w = self.mob_world_base(&snapshot);
        let pos = mobs[index].position;
        w.difficulty = self.local_difficulty([pos.x, pos.y, pos.z]);
        let mut events = Vec::new();
        {
            let mut level = horizon_client::health::DamageLevel::lent(
                &self.world,
                self.pack.assets.registry,
                &mut lent,
                Some(world_items!(self)),
                Some(&self.pack.block_registries),
                &self.damage_hooks,
            )
            .with_attributes(&self.motion.attributes)
            .with_epoch(self.native_lifecycle.epoch())
            .with_entity_attachments(&self.entity_attachments);
            let m = &mut mobs[index];
            let mut cx = Cx {
                w: &w,
                level: &mut level,
                events: &mut events,
            };
            do_hurt_target(m, who, &mut cx);
            mobs::apply_brain_events(&mut mobs, &mut level, &mut events, 0);
        }
        drop(w);
        lent.give_back(&mut self.world);
        self.mobs
            .restore(mobs, horizon_client::join_seq::RestoreOrder::SurvivorsFirst);
        self.handle_mob_events(events).ok();
        true
    }

    /// `Mob.doHurtTarget(target)` for native mods: runs `do_hurt_target_any` (including warden,
    /// creeper and iron golem overrides) without swinging, returning vanilla's `wasHurt` or a
    /// typed refusal.
    pub(super) fn mob_do_hurt_target(
        &mut self,
        mob: MobRef,
        target: EntityRef,
    ) -> Result<bool, AttackRefused> {
        if !self.is_logical_server() {
            return Err(AttackRefused::Stale);
        }
        let Some(epoch) = self.native_lifecycle.epoch() else {
            return Err(AttackRefused::Stale);
        };
        if mob.entity().epoch() != epoch || target.epoch() != epoch {
            return Err(AttackRefused::Stale);
        }
        if !self.lan_guest_swaps.is_empty()
            || !self.transactions.is_empty()
            || self.fake_action.acting()
            || self.held_out.contains(&mob.entity().id())
            || self.held_out.contains(&target.id())
        {
            return Err(AttackRefused::Busy);
        }
        let Target::Mob(id) = self.attack_target(mob.entity())? else {
            return Err(AttackRefused::Unsupported);
        };
        let Some(index) = self.mobs.iter().position(|m| m.id == id && !m.removed) else {
            return Err(AttackRefused::Stale);
        };
        if target.id() == mob.entity().id() {
            return Err(AttackRefused::Unsupported);
        }
        let (who, guest_conn) = match self.attack_target(target)? {
            Target::Player => (Who::Player, None),
            Target::Guest(conn) => (Who::Player, Some(conn)),
            Target::Mob(other) => (Who::Mob(other), None),
            _ => return Err(AttackRefused::Unsupported),
        };

        let _acting = Acting::start_unswung(&self.fake_action);
        let run_strike = |game: &mut Game<'_>| -> (bool, Vec<MobEvent>) {
            let snapshot: Vec<_> = game
                .mobs
                .iter()
                .map(|m| super::creatures::seen(m, game.level.player_uuid, game.items()))
                .collect();
            let mut mobs = game.mobs.lift();
            let mut lent = horizon_client::health::LentLevel::take(&mut game.world);
            let mut w = game.mob_world_base(&snapshot);
            let pos = mobs[index].position;
            w.difficulty = game.local_difficulty([pos.x, pos.y, pos.z]);
            let mut events = Vec::new();
            let answered_true = {
                let mut level = horizon_client::health::DamageLevel::lent(
                    &game.world,
                    game.pack.assets.registry,
                    &mut lent,
                    Some(world_items!(game)),
                    Some(&game.pack.block_registries),
                    &game.damage_hooks,
                );
                let m = &mut mobs[index];
                let mut cx = Cx {
                    w: &w,
                    level: &mut level,
                    events: &mut events,
                };
                let answered = do_hurt_target_any(m, who, &mut cx);
                mobs::apply_brain_events(&mut mobs, &mut level, &mut events, 0);
                answered
            };
            drop(w);
            lent.give_back(&mut game.world);
            game.mobs
                .restore(mobs, horizon_client::join_seq::RestoreOrder::SurvivorsFirst);
            (answered_true, events)
        };

        let strike = |g: &mut Game<'_>| {
            let (answered_true, events) = run_strike(g);
            let prev_hit = std::mem::take(&mut g.combat.hit_landed);
            let prev_golem = std::mem::replace(&mut g.combat.record_golem_hit, true);
            let prev_mob = g.combat.melee_mob;
            if matches!(who, Who::Player) {
                g.combat.melee_mob = Some(id);
            }
            let dispatch = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                let _ = g.handle_mob_events(events);
            }));
            g.combat.melee_mob = prev_mob;
            g.combat.record_golem_hit = prev_golem;
            let landed = std::mem::replace(&mut g.combat.hit_landed, prev_hit);
            if let Err(panic) = dispatch {
                std::panic::resume_unwind(panic);
            }
            answered_true || landed
        };
        if let Some(conn) = guest_conn {
            self.as_guest(conn, strike).ok_or(AttackRefused::Stale)
        } else {
            Ok(strike(self))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::native_entity_refs::tests::with_game;
    use super::*;
    use horizon_client::mobs::Mob;
    use horizon_core::geometry::Vec3;
    use mod_api::{EntityRef, WorldEpoch};

    /// A zombie (id 12) hits an unarmored pig (id 13) for its 3.0 attack
    /// damage. A mob that names itself or a stale handle is refused.
    #[test]
    #[ignore = "daily"]
    fn a_mob_blow_hits_the_target_with_its_own_attack_damage() {
        with_game(|game| {
            let zombie = game
                .res
                .mob_types()
                .get("minecraft:zombie")
                .unwrap()
                .clone();
            let pig = game.res.mob_types().get("minecraft:pig").unwrap().clone();
            game.mobs
                .push(Mob::new(12, zombie, Vec3::new(3.5, 65.0, 3.5), 0.0));
            game.mobs
                .push(Mob::new(13, pig, Vec3::new(4.5, 65.0, 3.5), 0.0));
            let attacker = game.mob(game.entity(12).unwrap()).unwrap();
            let victim = game.living(game.entity(13).unwrap()).unwrap();
            game.mobs[0].age = 37;
            let before = game.mobs[1].health;
            assert!(game.mob_attack(attacker, victim));
            assert_eq!(game.mobs[1].health, before - 3.0);
            let itself = game.living(game.entity(12).unwrap()).unwrap();
            assert_eq!(itself.last_hurt_mob(game), Some((victim.entity(), 37)));
            assert_eq!(victim.last_hurt_mob(game), None);
            assert_eq!(victim.last_attacker(game), Some(itself.entity()));
            game.mobs[0].age += 101;
            assert!(game.mob_attack(attacker, victim)); // hurt cooldown refuses a second blow
            assert_eq!(itself.last_hurt_mob(game), Some((victim.entity(), 37)));
            assert!(!game.mob_attack(attacker, itself));
            let stale = MobRef::new(EntityRef::new(
                WorldEpoch::new(attacker.entity().epoch().get() + 1),
                12,
            ));
            assert!(!game.mob_attack(stale, victim));
            assert_eq!(LivingRef::new(stale.entity()).last_hurt_mob(game), None);
            assert_eq!(game.mobs[1].health, before - 3.0);

            // Death does not rewrite the attacker's target during the hit.
            // It is the attacker's next base tick that forgets the dead body.
            game.options.dedicated = Some(Vec::new());
            game.world.chunks.insert(
                (0, 0),
                std::sync::Arc::new(horizon_client::chunk::Chunk::empty(0, 0)),
            );
            game.mobs[0].no_ai = true;
            game.mobs[1].health = 0.0;
            assert_eq!(itself.last_hurt_mob(game), Some((victim.entity(), 37)));
            game.tick_creature_entities().unwrap();
            assert_eq!(itself.last_hurt_mob(game), None);

            // Same-pass death: killer in slot 0 kills victim in slot 2 before
            // attacker in slot 1 runs its base-tick cleanup.
            let puffer_kind = game
                .res
                .mob_types()
                .get("minecraft:pufferfish")
                .unwrap()
                .clone();
            let zombie_kind = game
                .res
                .mob_types()
                .get("minecraft:zombie")
                .unwrap()
                .clone();
            let pig_kind = game.res.mob_types().get("minecraft:pig").unwrap().clone();
            game.mobs.clear();
            let mut killer = Mob::new(14, puffer_kind, Vec3::new(8.5, 65.0, 8.5), 0.0);
            killer.extra.size = 2;
            let mut middle = Mob::new(15, zombie_kind, Vec3::new(3.5, 65.0, 3.5), 0.0);
            middle.no_ai = true;
            middle.last_hurt_mob = Some((16, 50));
            let mut later_victim = Mob::new(16, pig_kind, Vec3::new(8.5, 65.0, 8.5), 0.0);
            later_victim.no_ai = true;
            later_victim.health = 1.0;
            game.mobs.push(killer);
            game.mobs.push(middle);
            game.mobs.push(later_victim);
            let middle_living = game.living(game.entity(15).unwrap()).unwrap();
            game.tick_creature_entities().unwrap();
            assert!(!game.mob_by_id(16).unwrap().alive());
            assert_eq!(middle_living.last_hurt_mob(game), None);
        });
    }

    /// `MobRef::do_hurt_target` strikes a mob, applies creeper and iron golem
    /// overrides, and refuses self, non-mob/player targets, stale handles, and held-out mobs.
    #[test]
    #[ignore = "daily"]
    fn do_hurt_target_strikes_mob_and_player_with_species_overrides() {
        with_game(|game| {
            let zombie_kind = game
                .res
                .mob_types()
                .get("minecraft:zombie")
                .unwrap()
                .clone();
            let creeper_kind = game
                .res
                .mob_types()
                .get("minecraft:creeper")
                .unwrap()
                .clone();
            let golem_kind = game
                .res
                .mob_types()
                .get("minecraft:iron_golem")
                .unwrap()
                .clone();
            // The victim is a pig (no armour) so the zombie's 3.0 damage lands in full:
            // a zombie victim's 2 armour would reduce it to 2.94.
            let pig_kind = game
                .res
                .mob_types()
                .get("minecraft:pig")
                .unwrap()
                .clone();
            game.mobs
                .push(Mob::new(20, zombie_kind, Vec3::new(3.5, 65.0, 3.5), 0.0));
            game.mobs
                .push(Mob::new(21, pig_kind, Vec3::new(4.5, 65.0, 3.5), 0.0));
            game.mobs
                .push(Mob::new(22, creeper_kind, Vec3::new(5.5, 65.0, 3.5), 0.0));
            game.mobs
                .push(Mob::new(23, golem_kind, Vec3::new(6.5, 65.0, 3.5), 0.0));

            let zombie = game.mob(game.entity(20).unwrap()).unwrap();
            let victim = game.entity(21).unwrap();
            let creeper = game.mob(game.entity(22).unwrap()).unwrap();
            let golem = game.mob(game.entity(23).unwrap()).unwrap();

            // Zombie hits the pig for 3.0 damage and returns Ok(true).
            let before = game.mobs[1].health;
            assert_eq!(zombie.do_hurt_target(game, victim), Ok(true));
            assert_eq!(game.mobs[1].health, before - 3.0);

            // Creeper.doHurtTarget returns Ok(true) without hurting the victim.
            let hp_after_zombie = game.mobs[1].health;
            assert_eq!(creeper.do_hurt_target(game, victim), Ok(true));
            assert_eq!(game.mobs[1].health, hp_after_zombie);

            // IronGolem.doHurtTarget hurts the victim (clear invulnerability first) and returns Ok(true).
            game.mobs[1].hurt_time = 0;
            game.mobs[1].invulnerable = 0;
            game.mobs[1].invulnerable_time = 0;
            assert_eq!(golem.do_hurt_target(game, victim), Ok(true));
            assert!(game.mobs[1].health < hp_after_zombie);

            // Refusals: self -> Unsupported, dropped item -> Unsupported, stale -> Stale, held_out -> Busy.
            assert_eq!(
                zombie.do_hurt_target(game, zombie.entity()),
                Err(AttackRefused::Unsupported)
            );
            let (item_id, _) = game
                .spawn_item_own(
                    horizon_client::items::ItemStack::new("minecraft:stone", 1),
                    [3.5, 65.0, 3.5],
                    0,
                )
                .unwrap();
            let item_ref = game.entity(item_id).unwrap();
            assert_eq!(
                zombie.do_hurt_target(game, item_ref),
                Err(AttackRefused::Unsupported)
            );
            let stale = MobRef::new(EntityRef::new(
                WorldEpoch::new(zombie.entity().epoch().get() + 1),
                20,
            ));
            assert_eq!(
                stale.do_hurt_target(game, victim),
                Err(AttackRefused::Stale)
            );
            game.held_out.push(20);
            assert_eq!(
                zombie.do_hurt_target(game, victim),
                Err(AttackRefused::Busy)
            );
            game.held_out.pop();
        });
    }
}
