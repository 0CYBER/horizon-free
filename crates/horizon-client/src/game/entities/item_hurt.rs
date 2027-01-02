//! Shared server damage for dropped items and experience orbs.
use super::{Game, commands::Target};
use horizon_client::mobs::Who;

impl Game<'_> {
    /// `ItemEntity.hurtServer`: the item branch reached by `DamageCommand.damage`.
    pub(in crate::game) fn hurt_item_entity(
        &mut self,
        id: u32,
        amount: f32,
        damage_type: &str,
        direct: Option<Target>,
        causing: Option<Target>,
        position: Option<[f64; 3]>,
    ) -> bool {
        let Some(index) = self.dropped.iter().position(|item| item.id == id) else {
            return false;
        };
        let Some(kind) = self.health_resources.damage.id(damage_type) else {
            return false;
        };
        if self.nonliving_refuses_hurt(id, "minecraft:item", damage_type, direct, causing, position)
        {
            return false;
        }
        if !self
            .ui
            .rules
            .bool_at(horizon_client::gamerules::vanilla::MOB_GRIEFING)
            && matches!(causing, Some(Target::Mob(_)))
        {
            return false;
        }
        let registry = &self.health_resources.damage;
        if self.stack_can_be_hurt_by(&self.dropped[index].stack, damage_type) == Some(false)
            || registry.in_tag(kind, "minecraft:is_fire")
                && self.stack_can_be_hurt_by(&self.dropped[index].stack, "minecraft:in_fire")
                    == Some(false)
        {
            return false;
        }
        let item = &mut self.dropped[index];
        // Java subtracts in float before truncating to int, including fractions
        // and accepted zero-damage hits.
        item.health = (item.health as f32 - amount) as i32;
        item.needs_sync = true;
        let at = item.position;
        self.sculk_prepare();
        let who = match causing {
            Some(Target::Player) => Some(Who::Player),
            Some(Target::Mob(id)) => Some(Who::Mob(id)),
            _ => None,
        };
        let context = self.who_context(who, None);
        self.post_game_event("minecraft:entity_damage", [at.x, at.y, at.z], context);
        if self.dropped[index].health <= 0 {
            let fake = self.dropped[index].age == 5999 && self.dropped[index].pickup_delay == 32767;
            let gone = if !fake && self.lan.as_ref().is_some_and(|lan| lan.hub.provenance_on()) {
                vec![(
                    horizon_core::provenance::Destroy::Damage,
                    id,
                    self.dropped[index].stack.clone(),
                )]
            } else {
                Vec::new()
            };
            let contents = self.dropped[index].hurt(0).unwrap_or_default();
            self.note_leave(id, mod_api::LeaveReason::Discarded, None);
            self.dropped.remove(index);
            self.spawn_destroyed_contents_observed(
                contents.into_iter().map(|stack| (stack, at)).collect(),
                gone,
            );
        }
        true
    }

    /// `ExperienceOrb.hurtServer`: the orb branch reached by `DamageCommand.damage`.
    pub(in crate::game) fn hurt_orb_entity(
        &mut self,
        id: u32,
        amount: f32,
        damage_type: &str,
        direct: Option<Target>,
        causing: Option<Target>,
        position: Option<[f64; 3]>,
    ) -> bool {
        if !self.orbs.iter().any(|orb| orb.id == id)
            || self.nonliving_refuses_hurt(
                id,
                "minecraft:experience_orb",
                damage_type,
                direct,
                causing,
                position,
            )
        {
            return false;
        }
        // A mod asked about the damage may have taken the orb away.
        let Some(index) = self.orbs.iter().position(|orb| orb.id == id) else {
            return false;
        };
        if self.orbs[index].hurt(amount) {
            let y = self.orbs[index].position.y;
            self.score_destroyed_vehicle_once(id);
            // The orb stays listed until its riders are off, so that mods hear what they rode.
            self.with_destroying_vehicle(Target::Orb(id), |game| {
                game.dismount_removed_passengers(id, Some(y));
            });
            self.orbs.retain(|orb| orb.id != id);
        }
        true
    }

    /// `Entity.isInvulnerableToBase` of an item or orb, and what mods say to it.
    fn nonliving_refuses_hurt(
        &mut self,
        id: u32,
        entity_kind: &str,
        damage_type: &str,
        direct: Option<Target>,
        causing: Option<Target>,
        position: Option<[f64; 3]>,
    ) -> bool {
        let creative = self.creative_source_of(causing);
        let vanilla = self.saved_refuses_damage(id, damage_type, creative);
        let entity_id = |target| match target {
            Some(Target::Player) => self.own_entity_id(),
            Some(Target::Guest(conn)) => self.command_guest(conn).map_or(0, |g| g.entity_id),
            Some(target) => {
                crate::game::native_entities::target_id(target).map_or(0, |id| id as i32)
            }
            None => 0,
        };
        let source = horizon_client::health::HurtSource {
            damage_type,
            causing: entity_id(causing),
            direct: entity_id(direct),
            position,
        };
        let registry = &self.health_resources.damage;
        let falls = (registry.id(damage_type))
            .is_some_and(|kind| registry.in_tag(kind, "minecraft:is_fall"));
        self.native_nonliving_invulnerable(id, entity_kind, source, vanilla)
            || falls && self.entity_tag_matches("minecraft:fall_damage_immune", entity_kind)
    }
}
