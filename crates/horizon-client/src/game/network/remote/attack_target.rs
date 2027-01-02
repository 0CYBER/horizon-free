use super::*;

impl Game<'_> {
    /// Send one selected attack with the same prediction and charge bookkeeping as vanilla.
    pub(in crate::game) fn remote_attack_entity(&mut self, id: i32, distance: f64) -> bool {
        // Minecraft.startAttack checks the main hand's custom range on any entity hit.
        if !self.held_range_allows(distance) {
            return false;
        }
        // A veto or an unavailable connection leaves the ordinary local swing
        // and charge bookkeeping, but no outgoing hit to predict as critical.
        let sent = self.send_body(S::Attack(play::Attack { id }));
        if let Some(index) = self.mobs.iter().position(|mob| mob.id as i32 == id) {
            let kind = crate::game::native_hooks::mob_kind(&self.mobs[index]);
            self.remote_sweep_event(&kind, true, sent);
            self.pvp_attacked(id, distance);
            self.remote_player_attack(index);
        } else if let Some(projectile) = self
            .creatures
            .projectiles
            .iter()
            .find(|p| p.id as i32 == id)
        {
            if !self.redirectable_projectile(projectile) {
                self.remote_sweep_event("minecraft:shulker_bullet", false, sent);
                self.remote_attacker_extra_knockback();
            }
        } else if let Some((kind, living)) = self.remote_attacked_object(id) {
            self.remote_sweep_event(&kind, living, sent);
            // Boats, minecarts and End crystals override `Entity.hurtClient` to return true,
            // so a sprint hit runs the attacker's side of `causeExtraKnockback`.
            if !living
                && kind != "minecraft:tnt"
                && !self
                    .remote
                    .as_ref()
                    .is_some_and(|r| r.general_entities.shown(id).is_some())
            {
                self.remote_attacker_extra_knockback();
            }
        }
        self.reset_attack_strength();
        // MultiPlayerGameMode.attack: a creative hit waits before the next block break.
        if self.creative
            && let Some(r) = self.remote.as_mut()
        {
            r.destroy_delay = 5;
        }
        true
    }
}
