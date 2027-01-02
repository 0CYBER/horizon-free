use super::{Attack, HurtSource, names_its_projectile};
use crate::advancements::EntityView;
use crate::mobs::{Damage, DamageKind, Who};

/// The living handle and direct entity of one damage source. `Who` is the
/// level's handle, not a network id: a local player need not have an id.
pub(crate) struct MobEntities {
    pub causing: Option<Who>,
    pub is_direct: bool,
    pub living_direct: bool,
    pub projectile: bool,
}

impl Attack {
    /// `LivingEntity.getHurtSoundForDamage`: explicit sources already consulted
    /// the damage registry. Factory sources use the level's merged damage tags.
    pub fn plays_hurt_sound(&self, tags: Option<&crate::items::Items>, damage_type: &str) -> bool {
        !self.explicit_no_hurt_sound.unwrap_or_else(|| {
            tags.and_then(|tags| tags.damage_type_in_tag(damage_type, "minecraft:no_hurt_sound"))
                .unwrap_or(false)
        })
    }

    /// `DamageSource.getEntity`: an explicit source names its own cause.
    /// An implicit factory can run inside another hit (e.g. `magic()` during
    /// projectile impact), so it keeps the living handle passed to it.
    fn causing_entity(&self, damage: &Damage) -> Option<Who> {
        if self.direct.is_some() {
            self.living_cause.or(damage.attacker)
        } else {
            damage.attacker
        }
    }

    /// `DamageSource.getDirectEntity` and `DamageSource.isDirect`: use the
    /// projectile the source actually names, not one in an outer hit.
    pub(crate) fn mob_entities(&self, damage: &Damage) -> MobEntities {
        let hit = mob_source(damage, self);
        let causing = self.causing_entity(damage);
        let is_direct = hit.direct == hit.causing
            && (hit.direct != 0
                || self.direct_is_living
                || (self.direct.is_none() && melee(damage.kind)));
        MobEntities {
            causing,
            is_direct,
            living_direct: (is_direct && causing.is_some())
                || (self.direct_is_living && self.direct == Some(hit.direct)),
            projectile: self.is_projectile(hit.direct),
        }
    }

    pub(super) fn is_projectile(&self, direct: i32) -> bool {
        direct != 0 && self.projectile == Some(direct)
    }

    /// `WitherBoss.hurtServer` / `Shulker.hurtServer`: test the direct entity's
    /// `AbstractArrow` family, independently of the damage type's name or tags.
    pub fn direct_is_arrow(&self, damage: &Damage) -> bool {
        self.projectile_is_arrow && self.is_projectile(mob_source(damage, self).direct)
    }
    /// `DamageSource.getWeaponItem`: melee's direct living entity or a projectile's saved weapon.
    pub fn weapon_of(&self, direct: i32) -> Option<&crate::items::ItemStack> {
        if direct == 0 {
            None
        } else if self.projectile == Some(direct) {
            self.projectile_weapon.as_ref()
        } else if direct == self.attacker {
            self.held[0].as_ref()
        } else {
            None
        }
    }
    /// `Player.hurtServer` / `LivingEntity.applyItemBlocking`: a hit of 0 still lands when the
    /// projectile's weapon item is in `#knocks_back_players_even_with_zero_damage`.
    pub fn weapon_knocks_back_on_zero_hit(
        &self,
        items: &crate::items::Items,
        damage_type: &str,
    ) -> bool {
        self.is_projectile(self.projectile_direct(damage_type))
            && self.projectile_weapon_item.as_ref().is_some_and(|item| {
                items.item_in_tag("minecraft:knocks_back_players_even_with_zero_damage", item)
            })
    }
    /// `LivingEntity.dealDefaultKnockback`: where the push on a player comes from, (`xd`, `zd`)
    /// off `victim`: against the direct projectile's flight, else the source position, else none.
    pub fn knockback_from(&self, damage_type: &str, victim: [f64; 2]) -> [f64; 2] {
        match self.projectile_motion {
            Some([x, z]) if self.is_projectile(self.projectile_direct(damage_type)) => [-x, -z],
            _ => self
                .position
                .map_or([0.0; 2], |at| [at[0] - victim[0], at[2] - victim[1]]),
        }
    }
    /// The direct entity passed by the damage factory, not whichever entity is nearby.
    pub fn projectile_direct(&self, damage_type: &str) -> i32 {
        if let Some(direct) = self.direct {
            direct
        } else if names_its_projectile(damage_type) {
            self.projectile.unwrap_or(0)
        } else {
            0
        }
    }
    /// `DamageSource.getDirectEntity` as an entity predicate sees it, where the source of
    /// `damage_type` names this hit's projectile.
    pub fn direct_projectile(&self, damage_type: &str) -> Option<EntityView> {
        if !self.is_projectile(self.projectile_direct(damage_type)) {
            return None;
        }
        let (kind, position) = self.projectile_entity?;
        Some(EntityView {
            kind: kind.into(),
            position,
            nbt: self.direct_nbt.as_deref().cloned(),
            ..Default::default()
        })
    }
    /// The current player's source, shared by every phase and equipment continuation.
    pub fn player_source<'a>(&self, damage_type: &'a str, causing: i32) -> HurtSource<'a> {
        let melee = direct_entity_source(damage_type);
        HurtSource {
            damage_type,
            causing,
            direct: self.direct.unwrap_or_else(|| {
                if melee {
                    causing
                } else {
                    self.projectile_direct(damage_type)
                }
            }),
            position: self.position,
        }
    }
}
/// The damage type id of a Horizon damage kind. `caused`: the source has a
/// causing entity (a blast's and a fireball's type depend on it:
/// `DamageSources.explosion`, `DamageSources.fireball`).
pub fn damage_type(kind: DamageKind, caused: bool) -> &'static str {
    use crate::mobs::DamageKind as K;
    match kind {
        K::Named(named) => named.name,
        K::PlayerAttack => "minecraft:player_attack",
        K::MaceSmash => "minecraft:mace_smash",
        K::Spear => "minecraft:spear",
        K::MobAttack => "minecraft:mob_attack",
        K::MobAttackNoAggro => "minecraft:mob_attack_no_aggro",
        K::Arrow => "minecraft:arrow",
        K::Trident => "minecraft:trident",
        K::Thrown => "minecraft:thrown",
        K::Fireball if caused => "minecraft:fireball",
        K::Fireball => "minecraft:unattributed_fireball",
        K::Explosion if caused => "minecraft:player_explosion",
        K::Explosion => "minecraft:explosion",
        K::Fall => "minecraft:fall",
        K::FlyIntoWall => "minecraft:fly_into_wall",
        K::FallingBlock => "minecraft:falling_block",
        K::FallingStalactite => "minecraft:falling_stalactite",
        K::OnFire => "minecraft:on_fire",
        K::InFire => "minecraft:in_fire",
        K::Campfire => "minecraft:campfire",
        K::Lava => "minecraft:lava",
        K::Drown => "minecraft:drown",
        K::DryOut => "minecraft:dry_out",
        K::Magic => "minecraft:magic",
        K::IndirectMagic => "minecraft:indirect_magic",
        K::Sting => "minecraft:sting",
        K::Cactus => "minecraft:cactus",
        K::SweetBerryBush => "minecraft:sweet_berry_bush",
        K::Generic => "minecraft:generic",
        K::InWall => "minecraft:in_wall",
        K::Thorns => "minecraft:thorns",
        K::SonicBoom => "minecraft:sonic_boom",
        K::Freeze => "minecraft:freeze",
        K::OutOfWorld => "minecraft:out_of_world",
        K::Cramming => "minecraft:cramming",
        K::FallingAnvil => "minecraft:falling_anvil",
        K::Fireworks => "minecraft:fireworks",
        K::GenericKill => "minecraft:generic_kill",
        K::LightningBolt => "minecraft:lightning_bolt",
        K::OutsideBorder => "minecraft:outside_border",
        K::Spit => "minecraft:spit",
        K::Stalagmite => "minecraft:stalagmite",
        K::Starve => "minecraft:starve",
        K::HotFloor => "minecraft:hot_floor",
        K::SulfurCubeHot => "minecraft:sulfur_cube_hot",
        K::WindCharge => "minecraft:wind_charge",
        K::Wither => "minecraft:wither",
        K::WitherSkull => "minecraft:wither_skull",
    }
}
/// The damage type id of a mob's damage source (`DamageSources.explosion`: a
/// blast with a causing entity is `player_explosion` whoever it is, an
/// exploding creeper too).
pub fn source_damage_type(d: Damage) -> &'static str {
    damage_type(d.kind, d.attacker.is_some())
}
/// Whether the causing entity deals `kind` itself, so it is the source's
/// direct entity too: a melee hit (`DamageSources.mobAttack`, `playerAttack`,
/// a mace's or a spear's), a sting, a sonic boom, thorns.
pub fn melee(kind: DamageKind) -> bool {
    direct_entity_source(damage_type(kind, false))
}
/// A mob's damage as its `DamageSource`: the causing entity is known when it
/// is a mob, or the player whose attack the level lends. The direct entity is
/// the attacker in melee, or the projectile when this damage type names one
/// (`arrow`, `wither_skull`). `magic()` does not, even during the impact.
pub fn mob_source(damage: &Damage, attack: &Attack) -> HurtSource<'static> {
    let causing = match attack.causing_entity(damage) {
        Some(Who::Mob(id)) => id as i32,
        Some(Who::Player) => attack.attacker,
        // Explicit sources can also name a nonliving cause (e.g. /damage by
        // a projectile without `from`), which has no `Who` but still has an id.
        None if attack.direct.is_some()
            || matches!(
                damage.kind,
                DamageKind::FallingBlock | DamageKind::FallingAnvil | DamageKind::FallingStalactite
            ) =>
        {
            attack.attacker
        }
        None => 0,
    };
    let damage_type = source_damage_type(*damage);
    let melee = melee(damage.kind);
    HurtSource {
        damage_type,
        causing,
        direct: if let Some(direct) = attack.direct {
            direct
        } else if melee {
            causing
        } else {
            attack.projectile_direct(damage_type)
        },
        position: damage.from,
    }
}

/// `DamageSources`: these factories pass their single living entity as both cause and direct.
pub fn direct_entity_source(damage_type: &str) -> bool {
    matches!(
        damage_type,
        "minecraft:player_attack"
            | "minecraft:mob_attack"
            | "minecraft:mob_attack_no_aggro"
            | "minecraft:mace_smash"
            | "minecraft:spear"
            | "minecraft:sting"
            | "minecraft:sonic_boom"
            | "minecraft:thorns"
    )
}

#[cfg(test)]
#[path = "attack_tests.rs"]
mod tests;
