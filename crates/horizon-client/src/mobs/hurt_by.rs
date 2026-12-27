//! The mob that last hurt a mob (`LivingEntity.lastHurtByMob`): its record in
//! `Ai`, its end in `baseTick`, and what a hit or a stop being angry does to it.
use super::ai::Ai;
use super::{Damage, DamageKind, Mob, MobWorld, Species, Who};

// `LivingEntity.lastHurtByMob` is a lazy `EntityReference`: a record read back
// from `last_hurt_by_mob` stays the bare UUID (`Ai::last_hurt_by_ref`) until the
// game resolves it into `last_hurt_by`. `getLastHurtByMob` answers nothing for
// it and `baseTick` does not end it; its timestamp keeps aging.
impl Ai {
    /// `LivingEntity.setLastHurtByMob(who)`: the new record replaces a
    /// reference read back that was not resolved.
    pub fn hurt_by(&mut self, who: Who, tick: i32) {
        self.last_hurt_by = Some(who);
        self.last_hurt_by_uuid = None;
        self.last_hurt_by_ref = None;
        self.last_hurt_by_time = tick;
    }
    /// `LivingEntity.setLastHurtByMob(null)`, which also stamps the time.
    pub fn forget_hurt_by(&mut self, tick: i32) {
        self.last_hurt_by = None;
        self.last_hurt_by_uuid = None;
        self.last_hurt_by_ref = None;
        self.last_hurt_by_time = tick;
    }
    /// The player whose hit just landed: the kill credit, and the mob record
    /// if the hit made one ([`resolve`] knows only `Who::Player`).
    pub fn name_player_hit(&mut self, uuid: [i32; 4]) {
        self.last_hurt_by_player_ref = Some(uuid);
        if self.last_hurt_by == Some(Who::Player) {
            self.last_hurt_by_uuid.get_or_insert(uuid);
        }
    }
}
/// `LivingEntity.resolveMobResponsibleForDamage` and
/// `resolvePlayerResponsibleForDamage` after a hit landed: a mob's hit names
/// its attacker, unless the type is in `#no_anger` (`DamageTypeTagsProvider`
/// holds `mob_attack_no_aggro` alone, a goat's ram), or it is a
/// `wind_charge` and the mob is in `#no_anger_from_wind_charge` (breezes,
/// skeletons, zombies, spiders, slimes and their kin). Both skip only the mob
/// record: a player's hit still counts for the kill credit.
pub(super) fn resolve(m: &mut Mob, source: &Damage) {
    let Some(who) = source.attacker else { return };
    let no_anger = match source.kind {
        DamageKind::MobAttackNoAggro => true,
        DamageKind::WindCharge => m.kind.flags.no_anger_from_wind_charge,
        _ => false,
    };
    if !no_anger {
        m.ai.hurt_by(who, m.age as i32);
        if m.species() == Species::Villager {
            super::villager::ext_mut(m)
                .pending_hurt_by
                .push((who, None));
        }
    }
    if who == Who::Player {
        // `LivingEntity.setLastHurtByPlayer(player, 100)`. This layer does
        // not know the acting player's UUID: the game layer records the
        // exact credit (`remember_mob_player_credit`), and the save
        // projection falls back to the level's player where none stands.
        m.ai.last_hurt_by_player = 100;
        m.ai.last_hurt_by_player_ref = None;
    }
}
/// The species' hooks that run before `LivingEntity.hurtServer`'s guards:
/// `Guardian.hurtServer`'s spikes answer its attacker even for a blow the
/// guardian then refuses.
pub(super) fn before_hurt(m: &mut Mob, source: &Damage) {
    if matches!(m.species(), Species::Guardian | Species::ElderGuardian) {
        super::guardian::hurt_server(m, source);
    }
}
/// `LivingEntity.baseTick`'s hurt timers: `hurtTime` and `invulnerableTime`
/// count down, and the mob that hurt it is forgotten once it is not alive or
/// after more than 100 ticks. One that is not in the level
/// (`getLastHurtByMob` is null) goes on.
pub(super) fn base_tick(m: &mut Mob, w: &MobWorld) {
    if m.hurt_time > 0 {
        m.hurt_time -= 1;
    }
    if m.invulnerable > 0 {
        m.invulnerable -= 1;
    }
    // A player who hit it need not be the one it fights.
    let attacker_alive = match m.ai.last_hurt_by {
        Some(Who::Player) => w
            .attacking_player(m)
            .and_then(|key| w.player_view(key))
            .map(|by| by.alive),
        Some(who) => w.target_info(who).map(|by| by.alive),
        None => None,
    };
    if let Some(alive) = attacker_alive
        && (!alive || (m.age as i32).wrapping_sub(m.ai.last_hurt_by_time) > 100)
    {
        m.ai.forget_hurt_by(m.age as i32);
    }
}
#[cfg(test)]
#[path = "hurt_by_tests.rs"]
mod tests;
