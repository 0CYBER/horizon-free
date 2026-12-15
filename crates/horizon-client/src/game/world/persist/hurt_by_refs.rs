//! `LivingEntity.lastHurtByMob` is an `EntityReference`: a UUID that stands for
//! the entity once it is in the level. What a mob saves of it, how a value read
//! back resolves, and the same for the player in `lastHurtByPlayer`.
use super::Game;
use horizon_client::mobs::{Mob, Who};
use horizon_core::nbt::{JavaString, Tag};

impl Game<'_> {
    /// `LivingEntity.addAdditionalSaveData`'s hurt records, a PARTIAL
    /// projection at save time. `last_hurt_by_mob` and
    /// `ticks_since_last_hurt_by_mob` come from `ai.last_hurt_by` while the
    /// attacker is a living mob in the level with a registered UUID, or the
    /// player, and at most 100 ticks have passed (`baseTick` drops the record
    /// after that, or once the attacker is dead); otherwise both keys go, a
    /// copy read from loaded data included. A reference read back that names
    /// nothing in the level yet (`ai.last_hurt_by_ref`) is written as it is.
    /// `last_hurt_by_player` and `last_hurt_by_player_memory_time` follow the
    /// player reference as `mob_to_nbt` wrote it, with the exact acting
    /// player's UUID from the credit map when one stands, else the level's
    /// player while the memory of the hit stands. This is not
    /// `baseTick`'s cleanup itself, the AI's record, or `#no_anger`.
    pub(in crate::game) fn put_last_hurt_by_mob(&self, m: &Mob, tag: &mut Tag) {
        let Tag::Compound(c) = tag else { return };
        let credit_uuid = self
            .last_hurt_by_player
            .get(&m.id)
            .map(|credit| horizon_client::lan::playerdata::uuid_ints(credit.0));
        // A reference read back and not resolved yet (its attacker is not in
        // the level) is kept as it is, for ever: `baseTick` cannot resolve it,
        // so it does not end it.
        if let Some(uuid) = m.ai.last_hurt_by_ref {
            c.insert("last_hurt_by_mob".into(), Tag::IntArray(uuid.to_vec()));
            c.insert(
                "ticks_since_last_hurt_by_mob".into(),
                Tag::Int((m.age as i32).wrapping_sub(m.ai.last_hurt_by_time)),
            );
        } else {
            let since = (m.age as i32).wrapping_sub(m.ai.last_hurt_by_time);
            let reference = match m.ai.last_hurt_by {
                Some(Who::Mob(attacker))
                    if since <= 100
                        && (self.mobs.iter().any(|a| a.id == attacker && a.alive())
                            // An armor stand attacker is a LivingEntity too
                            // (recorded as Who::Mob at the damage source).
                            || self.armor_stands.iter().any(|a| a.id == attacker)) =>
                {
                    self.persist.uuid_of(attacker)
                }
                // A player's hit sets both records in vanilla
                // (`resolveMobResponsibleForDamage` names any living source):
                // the mob reference is that player's UUID — the exact credit
                // where one stands, else the retained player reference (it
                // outlives the credit map's hundred-tick entry), else the
                // level's single player (the identity `singleplayer_uuid`
                // names), never a made-up one.
                Some(Who::Player) if since <= 100 => credit_uuid
                    .or(m.ai.last_hurt_by_player_ref)
                    .or(self.level.player_uuid),
                _ => None,
            };
            match reference {
                Some(uuid) => {
                    c.insert("last_hurt_by_mob".into(), Tag::IntArray(uuid.to_vec()));
                    c.insert("ticks_since_last_hurt_by_mob".into(), Tag::Int(since));
                }
                None => {
                    c.remove(&JavaString::from("last_hurt_by_mob"));
                    c.remove(&JavaString::from("ticks_since_last_hurt_by_mob"));
                }
            }
        }
        // No exact credit recorded (a hit the mob layer only saw as
        // `Who::Player`): the level's single player, while the memory of
        // the hit stands.
        let level_player = if m.ai.last_hurt_by_player > 0 {
            self.level.player_uuid
        } else {
            None
        };
        match credit_uuid
            .or(m.ai.last_hurt_by_player_ref)
            .or(level_player)
        {
            Some(uuid) => {
                c.insert("last_hurt_by_player".into(), Tag::IntArray(uuid.to_vec()));
                c.insert(
                    "last_hurt_by_player_memory_time".into(),
                    Tag::Int(m.ai.last_hurt_by_player),
                );
            }
            None => {
                c.remove(&JavaString::from("last_hurt_by_player"));
                c.remove(&JavaString::from("last_hurt_by_player_memory_time"));
            }
        }
    }
    /// `EntityReference.getEntity` for `last_hurt_by_mob` read back from a save:
    /// a mob whose reference names an entity now in the level (a mob, or the
    /// player) takes it as `last_hurt_by`, and `baseTick` ends it as it does
    /// any other. One naming nothing here stays a bare UUID, still saved. A
    /// reference to the mob itself resolves like any other (`getEntity` looks
    /// up the UUID and does not exclude the holder).
    pub(in crate::game) fn resolve_last_hurt_by_refs(&mut self) {
        let resolved: Vec<(usize, Who)> = self
            .mobs
            .iter()
            .enumerate()
            .filter_map(|(i, m)| Some((i, self.who_by_uuid(m.ai.last_hurt_by_ref?)?)))
            .collect();
        for (i, who) in resolved {
            let ai = &mut self.mobs[i].ai;
            ai.last_hurt_by = Some(who);
            ai.last_hurt_by_ref = None;
        }
        // A `lastHurtByPlayer` read back from a save: while its memory time
        // stands, the credit map names that player again, as a hit in this
        // session left it (`remember_mob_player_credit`). An entry already
        // standing (the exact acting player) wins.
        // A mob already dead on its first pass keeps its credit too: the
        // death processing that runs next reads its killer from this map.
        let restored: Vec<(u32, [i32; 4])> = self
            .mobs
            .iter()
            .filter(|m| m.ai.last_hurt_by_player > 0)
            .filter_map(|m| Some((m.id, m.ai.last_hurt_by_player_ref?)))
            .filter(|(id, _)| !self.last_hurt_by_player.contains_key(id))
            .collect();
        for (id, uuid) in restored {
            self.last_hurt_by_player.insert(
                id,
                crate::game::combat::PlayerCredit(
                    horizon_client::lan::playerdata::ints_uuid(uuid),
                ),
            );
        }
    }
    /// Remove a departing entity's UUID from `persist.uuids` and switch any
    /// `last_hurt_by` memory pointing at its old entity id to that UUID so
    /// kill credit and last-attacker queries follow it across dimensions.
    pub(in crate::game) fn preserve_hurt_by_uuid_on_departure(&mut self, id: u32) {
        let Some(uuid) = self.persist.uuids.remove(&id) else {
            return;
        };
        let who = Who::Mob(id);
        let rewrite = |mob: &mut Mob| {
            if mob.ai.last_hurt_by == Some(who) {
                mob.ai.last_hurt_by = None;
                mob.ai.last_hurt_by_ref = Some(uuid);
            }
        };
        for mob in &mut self.mobs {
            rewrite(mob);
        }
        for entry in self.persist.off_level.values_mut() {
            if let super::OffLevel::Mob(mob) = entry {
                rewrite(mob);
            }
        }
        for parked in self.levels.parked.values_mut() {
            for mob in &mut parked.mobs {
                rewrite(mob);
            }
        }
        self.combat.remember_last_hurt_by_uuid(id, uuid);
        for combat in self.guest_combat.values_mut() {
            combat.remember_last_hurt_by_uuid(id, uuid);
        }
    }
    /// `NeutralMob.readPersistentAngerSaveData`: `setTarget(getLivingEntity(angry_at))`.
    /// A saved `angry_at` UUID naming an entity now in the level (a mob, or
    /// the player) becomes the anger target and, while the mob has no target
    /// yet, its target, as the read sets it. One naming nothing here stays a
    /// bare UUID beside the `Who::Mob(0)` sentinel, still saved as it was
    /// read; a bee keeps its reference in its own state.
    pub(in crate::game) fn resolve_angry_at_refs(&mut self) {
        let resolved: Vec<(usize, Who, [i32; 4])> = self
            .mobs
            .iter()
            .enumerate()
            .filter_map(|(i, m)| {
                let uuid = match m.species() {
                    horizon_client::mobs::Species::Bee => {
                        horizon_client::mobs::bee::angry_at_ref(m)?
                    }
                    _ => m.extra.angry_at_ref?,
                };
                Some((i, self.who_by_uuid(uuid)?, uuid))
            })
            .collect();
        for (i, who, uuid) in resolved {
            let (id, had_no_target) = {
                let m = &mut self.mobs[i];
                if m.species() == horizon_client::mobs::Species::Bee {
                    horizon_client::mobs::bee::set_angry_at_resolved(m, who);
                } else {
                    m.extra.angry_at = Some(who);
                    m.extra.angry_at_ref = None;
                }
                (m.id, m.ai.target.is_none())
            };
            if had_no_target && !self.native_restore_loaded_target(id, Some(uuid)) {
                // The actor cannot be represented by a native handle (no
                // epoch yet), so no target-change hook can run for it: the
                // plain assignment the load-time restore would have made.
                if let Some(m) = self.mobs.iter_mut().find(|m| m.id == id)
                    && m.ai.target.is_none()
                {
                    m.set_target(Some(who));
                }
            }
        }
    }
}
