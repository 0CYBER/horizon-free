//! Accepted melee hits on special targets and their shared attacker tail.
use super::{dragon::Hurt, minecarts::CartHit, *};
use horizon_client::mobs::DamageKind;

impl Game<'_> {
    /// Player.attack's cost after an accepted special-entity hurt. Hanging
    /// decorations consume their hit in skipAttackInteraction, before this tail.
    pub(super) fn special_attack_exhaustion(&mut self) {
        if let Some(player) = self.player.as_mut() {
            player.cause_food_exhaustion(0.1);
        }
    }
    /// The attacker's side of Player.causeExtraKnockback, including when the
    /// accepted target was removed by its hurt implementation.
    pub(super) fn special_attack_slowdown(&mut self, knockback: f32) {
        if knockback > 0.0 {
            if let Some(player) = self.player.as_mut() {
                player.velocity.x *= horizon_client::attack_strength::ATTACKER_SLOWDOWN;
                player.velocity.z *= horizon_client::attack_strength::ATTACKER_SLOWDOWN;
            }
            self.stop_sprint_after_extra_knockback();
        }
    }

    pub(super) fn attack_dragon(&mut self) -> bool {
        let Some((id, d)) = self.dragon_hit() else {
            return false;
        };
        if !self.before_block(d) || self.mob_hit().is_some_and(|m| m.1 < d) {
            return false;
        }
        self.strike_dragon(id)
    }

    pub(super) fn strike_dragon(&mut self, id: u32) -> bool {
        // A dragon part is no LivingEntity: `canCriticalAttack` is false.
        let ((amount, scale, _, _), admitted) = self.melee_damage_with_admission(
            "minecraft:ender_dragon",
            false,
            self.dragon.as_ref().map(|dragon| dragon.id),
        );
        self.swing_arm();
        if !admitted {
            // Player.attack: no base or enchantment damage, so the part is not
            // hurt and no sound plays; `onAttack` still resets the charge.
            self.attack_ticks = 0;
            return true;
        }
        // The part's box.
        let area = self
            .special_targets()
            .into_iter()
            .find(|(part, _)| *part == id)
            .map(|(_, b)| b);
        // The sweep and the sounds read the charge, which the hit then spends.
        let sweep = self.sweep_before_hit("minecraft:ender_dragon", false);
        let hurt = self.hit_special(id, amount, true, DamageKind::PlayerAttack, None);
        if let (Some(area), Hurt::Landed { .. }) = (area, hurt) {
            let origin = self
                .dragon
                .as_ref()
                .map(|d| [d.position.x, d.position.y, d.position.z]);
            let (knockback, _) = self.extra_knockback("minecraft:ender_dragon", origin, scale);
            self.attack_effects(area, sweep, None, false, super::mace::Spared::Nothing, None);
            self.set_player_hurt_target(None);
            self.post_attack_dragon_burst();
            // `itemAttackInteraction` on the part's parent dragon: the
            // post-attack effects run first, then `postHurtEnemy` wears the
            // weapon. A crystal is no LivingEntity, so destroying one never
            // wears it.
            if id < super::dragon::CRYSTAL_IDS
                && let Some(stack) = self.held().cloned()
            {
                self.weapon_wear(&stack);
            }
            self.special_attack_slowdown(knockback);
            self.special_attack_exhaustion();
        }
        self.attack_ticks = 0;
        true
    }
    /// `VehicleEntity.hurtServer` from the player's attack.
    pub(super) fn attack_cart(&mut self) -> bool {
        let Some((i, d)) = self.cart_hit() else {
            return false;
        };
        if !self.before_block(d) || self.mob_hit().is_some_and(|m| m.1 < d) {
            return false;
        }
        self.strike_cart(i)
    }

    pub(super) fn strike_cart(&mut self, i: usize) -> bool {
        let burning = self
            .held()
            .is_some_and(|s| s.enchantment_level("minecraft:fire_aspect") > 0);
        let area = self.carts[i].bounds();
        // Player.attack's full damage against the cart's entity type.
        let id = self.carts[i].id as i32;
        let kind = self.carts[i].kind.id();
        let victim = self.carts[i].position;
        let ((damage, scale, _, magic), admitted) =
            self.melee_damage_with_admission(kind, false, Some(id as u32));
        if !admitted {
            // Player.attack: no base or enchantment damage, so no hurt, no
            // sounds and no sweep; `onAttack` still resets the charge.
            self.attack_ticks = 0;
            self.swing_arm();
            return true;
        }
        let sweep = self.sweep_before_hit(kind, false);
        let attacker = self.own_entity_id();
        let source = horizon_client::health::HurtSource {
            damage_type: "minecraft:player_attack",
            causing: attacker,
            direct: attacker,
            position: None,
        };
        let vanilla =
            self.saved_refuses_damage(id as u32, "minecraft:player_attack", self.creative);
        if !crate::game::entity::damage_level_of!(self, scoped).invulnerability_check(
            horizon_client::health::Hurting::Entity(id, kind, source),
            vanilla,
        ) && self.hurt_cart_result(i, damage, self.creative, burning, CartHit::player())
            && damage > 0.0
        {
            self.set_player_hurt_target(None);
            let (knockback, _) = self.extra_knockback(
                kind,
                Some([victim.x, victim.y, victim.z]),
                scale,
            );
            self.special_attack_slowdown(knockback);
            self.special_attack_exhaustion();
        }
        self.vehicle_attack_sounds(area, sweep, magic.then_some(id));
        // Player.onAttack: the hit starts the attack strength again.
        self.attack_ticks = 0;
        self.swing_arm();
        true
    }
}
