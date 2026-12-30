//! Committing AI decisions to live targets and player state.
use super::super::{Game, Species, Who};

impl Game<'_> {
    pub(super) fn accept_alert_target(&mut self, mob: u32, target: Who, player: Option<u32>) {
        // `alertOther(other, lastHurtByMob)` hands over the attacker itself: a
        // player target is the one the alerting mob saw when it sent this, not
        // the receiver's nearest, nor whom an earlier alert in the batch rebound
        // the alerting mob to.
        if !self.accepts_mob_alert(mob, target, player) {
            return;
        }
        let previous_angry = self.mobs.iter().find(|m| m.id == mob).and_then(|m| {
            (m.extra.anger > 0)
                .then_some(m.extra.piglin.angry_at)
                .flatten()
        });
        let accepted = self.set_event_ai_target(mob, Some(target), player);
        // `PiglinAi.setAngerTarget` where the recipient is a
        // piglin or brute (see `apply_piglin_anger_target`).
        self.apply_piglin_anger_target(mob, previous_angry, accepted);
    }

    pub(super) fn defer_piglin_hunt(&mut self, mob: u32) {
        if let Some(m) = self.mobs.iter_mut().find(|m| m.id == mob) {
            horizon_client::mobs::piglin::dont_hunt_for_a_while(m, &mut self.world.random);
        }
    }

    pub(super) fn start_hoglin_hunt(&mut self, mob: u32, target: u32) {
        if self
            .mobs
            .iter()
            .any(|m| m.id == mob && m.ai.target.is_none())
        {
            let player = self
                .lan
                .as_ref()
                .and_then(|host| host.mob_players.get(&mob).copied())
                .or(self.lan_acting);
            if self.set_event_ai_target(mob, Some(Who::Mob(target)), player)
                && let Some(at) = self.mobs.iter().position(|m| m.id == mob)
                && let Some(who) = self.mobs[at].ai.target
            {
                // `StartHuntingHoglin`'s `broadcastAngerTarget`:
                // the joined piglin is angry at the hoglin too.
                // A listener may have redirected the hunt target
                // (or cleared it, handled by the `who` above), so
                // the anger follows the accepted target, as in
                // the `SetTarget` arm.
                let species = match who {
                    Who::Mob(id) => self.mobs.iter().find(|m| m.id == id).map(|m| m.species()),
                    Who::Player => None,
                };
                horizon_client::mobs::piglin::set_anger_target(
                    &mut self.mobs[at],
                    who,
                    (species == Some(Species::Hoglin)).then_some(&mut self.world.random),
                );
            }
        }
    }

    pub(super) fn support_axolotl_player(&mut self, mob: u32) {
        let previous = self
            .potions
            .effects
            .get("regeneration")
            .map_or(0, |e| e.duration);
        if (0..=2399).contains(&previous) {
            self.potions
                .effects
                .add(horizon_client::effects::EffectInstance::new(
                    "regeneration",
                    (previous + 100).min(2400),
                    0,
                ));
        }
        self.potions
            .effects
            .list
            .retain(|e| e.id != "mining_fatigue");
        let source = self
            .mobs
            .iter()
            .find(|m| m.id == mob)
            .map(|m| self.mob_entity(m));
        self.trigger_effects_changed_by(source);
    }

    pub(super) fn locate_dolphin_treasure(&mut self, mob: u32) {
        // ServerLevel.findNearestMapStructure(#dolphin_located, 50).
        let Some(at) = self
            .mobs
            .iter()
            .find(|m| m.id == mob)
            .map(|m| [m.position.x, m.position.y, m.position.z].map(|v| v.floor() as i32))
        else {
            return;
        };
        let names = self.structure_tag("minecraft:dolphin_located");
        let found = self
            .end
            .locator()
            .filter(|_| !names.is_empty())
            .and_then(|t| t.locate(&names, at, 50));
        if let Some(m) = self.mobs.iter_mut().find(|m| m.id == mob) {
            m.extra.home = found.as_ref().map(|(_, p)| *p);
        }
        // DolphinSwimToTreasureGoal.start: entity event 38 once it has a treasure.
        if found.is_some() {
            self.mob_event_particles(mob, 38);
        }
    }

    pub(super) fn set_raider_event_target(&mut self, mob: u32, target: Who, aggressive: bool) {
        let player = self
            .lan
            .as_ref()
            .and_then(|host| host.mob_players.get(&mob).copied())
            .or(self.lan_acting);
        self.set_event_ai_target(mob, Some(target), player);
        if let Some(m) = self.mobs.iter_mut().find(|m| m.id == mob) {
            m.ai.aggressive |= aggressive;
        }
    }

    pub(super) fn wololo_sheep(&mut self, mob: u32) {
        if let Some(m) = self.mobs.iter_mut().find(|m| m.id == mob) {
            // DyeColor.RED.
            m.extra.color = 14;
        }
    }

    pub(super) fn request_mob_jump(&mut self, mob: u32) {
        if let Some(m) = self.mobs.iter_mut().find(|m| m.id == mob) {
            m.ai.jumping = true;
        }
    }

    pub(super) fn lock_breeding_gaze(&mut self, mob: u32, partner: u32) {
        if let Some(m) = self.mobs.iter_mut().find(|m| m.id == mob) {
            horizon_client::mobs::animal_brain::lock_gaze(m, partner);
        }
    }

    pub(super) fn set_breeding_target(&mut self, mob: u32, partner: u32) {
        if let Some(m) = self.mobs.iter_mut().find(|m| m.id == mob) {
            horizon_client::mobs::animal_brain::set_breed_partner(m, partner);
        }
    }

    pub(super) fn receive_piglin_retreat(&mut self, mob: u32, from: Who, at: [f64; 3]) {
        if let Some(m) = self.mobs.iter_mut().find(|m| m.id == mob) {
            horizon_client::mobs::piglin::receive_retreat(m, from, at);
        }
    }

    pub(super) fn notify_event_leash_holder(&mut self, holder: u32) {
        if let Some(m) = self.mobs.iter_mut().find(|m| m.id == holder) {
            horizon_client::mobs::happy_ghast::notify_leash_holder(m);
        }
    }

    pub(super) fn assign_patrol_target(&mut self, mob: u32, target: [i32; 3]) {
        if let Some(m) = self.mobs.iter_mut().find(|m| m.id == mob) {
            horizon_client::mobs::raider::set_patrol_target(m, target);
        }
    }
}
