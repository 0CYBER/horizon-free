//! `LivingEntity.lastHurtByMob` is an `EntityReference`: a UUID that stands for
//! the entity once it is in the level. What a mob saves of it, how a value read
//! back resolves, and the same for the player in `lastHurtByPlayer`.
use super::Game;
use horizon_client::mobs::{Mob, Who};
use horizon_core::nbt::{JavaString, Tag};

impl Game<'_> {
    pub(super) fn saved_attacker(&self, attacker: u32, since: i32) -> Option<[i32; 4]> {
        // An armor stand attacker is a LivingEntity too.
        if since <= 100
            && (self.mobs.iter().any(|a| a.id == attacker && a.alive())
                || self.armor_stands.iter().any(|a| a.id == attacker))
        {
            self.persist.uuid_of(attacker)
        } else {
            None
        }
    }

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
                Some(Who::Mob(attacker)) => self.saved_attacker(attacker, since),
                // A player's hit sets both records in vanilla
                // (`resolveMobResponsibleForDamage` names any living source):
                // the mob reference is that player's UUID, else the exact credit
                // where one stands, else the retained player reference (it
                // outlives the credit map's hundred-tick entry), else the
                // level's single player (the identity `singleplayer_uuid`
                // names), never a made-up one.
                Some(Who::Player) if since <= 100 => (m.ai.last_hurt_by_uuid)
                    .or(credit_uuid)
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
        self.release_absent_attackers();
        let resolved: Vec<(usize, Who)> = self
            .mobs
            .iter()
            .enumerate()
            .filter_map(|(i, m)| {
                let uuid = m.ai.last_hurt_by_ref?;
                let guest = || self.guest_by_uuid(uuid).map(|_| Who::Player);
                Some((i, self.who_by_uuid(uuid).or_else(guest)?))
            })
            .collect();
        for (i, who) in resolved {
            let ai = &mut self.mobs[i].ai;
            if who == Who::Player {
                ai.last_hurt_by_uuid = ai.last_hurt_by_ref;
            }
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
                crate::game::combat::PlayerCredit(horizon_client::lan::playerdata::ints_uuid(uuid)),
            );
        }
    }
    /// A guest who hit a mob and is not in its level any more is nobody to
    /// it, not the player it sees next: the record goes back to their UUID.
    /// One who died is forgotten (`LivingEntity.baseTick`).
    fn release_absent_attackers(&mut self) {
        let Some(host) = self.lan.as_ref() else {
            return;
        };
        let dimension = self.dim.id();
        let gone: Vec<(usize, Option<[i32; 4]>)> = self
            .mobs
            .iter()
            .enumerate()
            .filter(|(_, m)| m.ai.last_hurt_by == Some(Who::Player))
            .filter_map(|(i, m)| {
                let ints = m.ai.last_hurt_by_uuid?;
                if self.player.is_some() && self.level.player_uuid == Some(ints) {
                    return None;
                }
                let uuid = horizon_client::lan::playerdata::ints_uuid(ints);
                let guest = host.hub.guests.iter().find(|g| g.uuid == uuid);
                match guest.filter(|g| g.placed_in(dimension)) {
                    Some(guest) => guest.dead.then_some((i, None)),
                    None => Some((i, Some(ints))),
                }
            })
            .collect();
        for (i, uuid) in gone {
            let m = &mut self.mobs[i];
            match uuid {
                Some(_) => {
                    m.ai.last_hurt_by = None;
                    m.ai.last_hurt_by_ref = uuid;
                }
                None => m.ai.forget_hurt_by(m.age as i32),
            }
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
    pub(super) fn angry_guest_uuid(&self, id: u32) -> Option<[i32; 4]> {
        let host = self.lan.as_ref()?;
        let guest = host.hub.guest(*host.mob_players.get(&id)?)?;
        Some(horizon_client::lan::playerdata::uuid_ints(guest.uuid))
    }

    /// `NeutralMob.addPersistentAngerSaveData` names the player a mob is angry
    /// at by that player's UUID. `mob_to_nbt` writes `Who::Player` as the
    /// level's single player; on a server, a mob that answers to a guest
    /// (`mob_players`) is angry at that guest, so the save names them instead.
    pub(in crate::game) fn put_angry_at_guest(&self, m: &Mob, tag: &mut Tag) {
        if !angry_at_player(m) {
            return;
        }
        let Some(uuid) = self.angry_guest_uuid(m.id) else {
            return;
        };
        if let Tag::Compound(c) = tag
            && (c.contains_key(&JavaString::from("angry_at"))
                || m.species() == horizon_client::mobs::Species::Bee)
        {
            c.insert("angry_at".into(), Tag::IntArray(uuid.to_vec()));
        }
    }
    /// A dedicated server has no player of its own, so `Who::Player` names a
    /// guest only through `mob_players`. A mob angry at `Who::Player` with no
    /// guest bound (a save that named the single player, or a guest who left)
    /// is angry at a player who is not here, as vanilla is angry at a UUID
    /// nobody online has: kept as that UUID, not handed to the nearest guest.
    fn unbind_absent_player_anger(&mut self) {
        self.release_absent_anger();
        if !self.options.execution_role.is_dedicated_server() {
            return;
        }
        let Some(host) = self.lan.as_ref() else {
            return;
        };
        let absent: Vec<usize> = self
            .mobs
            .iter()
            .enumerate()
            .filter(|(_, m)| {
                m.extra.angry_at == Some(Who::Player)
                    && m.extra.angry_at_ref.is_none()
                    && !host.mob_players.contains_key(&m.id)
            })
            .map(|(i, _)| i)
            .collect();
        if absent.is_empty() {
            return;
        }
        let single = horizon_client::lan::playerdata::uuid_ints(
            horizon_protocol::crypto::offline_uuid("Player"),
        );
        for i in absent {
            let m = &mut self.mobs[i];
            m.extra.angry_at = Some(Who::Mob(0));
            m.extra.angry_at_ref = Some(single);
        }
    }
    /// A mob stays angry at a guest who left its level (`EntityReference`),
    /// and is free to see the others: the anger keeps their UUID until they
    /// are back.
    pub(in crate::game) fn release_absent_anger(&mut self) {
        let Some(host) = self.lan.as_ref() else {
            return;
        };
        let dimension = self.dim.id();
        let gone: Vec<(usize, [i32; 4])> = self
            .mobs
            .iter()
            .enumerate()
            .filter(|(_, m)| angry_at_player(m))
            .filter_map(|(i, m)| {
                let conn = *host.mob_players.get(&m.id)?;
                let guest = host.hub.guest(conn);
                if guest.is_some_and(|g| g.placed_in(dimension)) {
                    return None;
                }
                let uuid = match guest {
                    Some(g) => horizon_client::lan::playerdata::uuid_ints(g.uuid),
                    None => m.ai.guest_identity.filter(|(seen, _)| *seen == conn)?.1,
                };
                Some((i, uuid))
            })
            .collect();
        for (i, uuid) in gone {
            let m = &mut self.mobs[i];
            if m.species() == horizon_client::mobs::Species::Bee {
                horizon_client::mobs::bee::set_angry_at_absent(m, uuid);
            } else {
                m.extra.angry_at = Some(Who::Mob(0));
                m.extra.angry_at_ref = Some(uuid);
            }
            if m.ai.target == Some(Who::Player) {
                m.set_target(None);
            }
        }
    }
    /// A guest in this level whose UUID is `uuid`: the connection a mob's
    /// `Who::Player` then names.
    fn guest_by_uuid(&self, uuid: [i32; 4]) -> Option<u32> {
        let dimension = self.dim.id();
        self.lan
            .as_ref()?
            .hub
            .guests
            .iter()
            .find(|g| {
                g.placed_in(dimension) && horizon_client::lan::playerdata::uuid_ints(g.uuid) == uuid
            })
            .map(|g| g.conn)
    }
    /// `NeutralMob.readPersistentAngerSaveData`: `setTarget(getLivingEntity(angry_at))`.
    /// A saved `angry_at` UUID naming an entity now in the level (a mob, or
    /// the player) becomes the anger target and, while the mob has no target
    /// yet, its target, as the read sets it. One naming nothing here stays a
    /// bare UUID beside the `Who::Mob(0)` sentinel, still saved as it was
    /// read; a bee keeps its reference in its own state.
    pub(in crate::game) fn resolve_angry_at_refs(&mut self) {
        self.unbind_absent_player_anger();
        let resolved: Vec<(usize, Who, [i32; 4], Option<u32>)> = self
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
                // A guest is `Who::Player` for a mob bound to them.
                match self.who_by_uuid(uuid) {
                    Some(who) => Some((i, who, uuid, None)),
                    None => Some((i, Who::Player, uuid, Some(self.guest_by_uuid(uuid)?))),
                }
            })
            .collect();
        for (i, who, uuid, guest) in resolved {
            if let Some(conn) = guest
                && let Some(host) = self.lan.as_mut()
            {
                host.mob_players.insert(self.mobs[i].id, conn);
            }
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

/// Whether the player a mob is bound to is who it is angry at.
fn angry_at_player(m: &Mob) -> bool {
    match m.species() {
        horizon_client::mobs::Species::Bee => {
            horizon_client::mobs::bee::get(m).and_then(|b| b.angry_at) == Some(Who::Player)
        }
        _ => m.extra.angry_at == Some(Who::Player) && m.extra.angry_at_ref.is_none(),
    }
}
