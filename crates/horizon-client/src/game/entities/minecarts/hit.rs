//! `VehicleEntity.hurtServer`'s `DamageSource` as far as a minecart reads it,
//! and the tail of an accepted hit: the `ENTITY_DAMAGE` game event, the drop's
//! `CustomName` (`destroy`) and `chestVehicleDestroyed`'s angry piglins.
use super::*;
use crate::game::commands::Target;

/// The `DamageSource` a cart took. `VehicleEntity.hurtServer` attributes its
/// `ENTITY_DAMAGE` to `source.getEntity()`, and `chestVehicleDestroyed` angers
/// piglins only when `source.getDirectEntity()` is the player.
#[derive(Clone, Copy, Default)]
pub(in crate::game) struct CartHit {
    pub(in crate::game) by: Option<Target>,
    pub(in crate::game) by_player: bool,
}

impl CartHit {
    /// A projectile's hit: `getEntity()` is its owner, `getDirectEntity()` the
    /// projectile itself, so it angers no piglin.
    pub(in crate::game) fn projectile(owner: Option<Who>, guest: Option<u32>) -> Self {
        let by = match owner {
            Some(Who::Player) => Some(guest.map_or(Target::Player, Target::Guest)),
            Some(Who::Mob(id)) => Some(Target::Mob(id)),
            None => None,
        };
        Self {
            by,
            by_player: false,
        }
    }
    /// An `AbstractArrow`'s hit (`AbstractArrow.onHitEntity`):
    /// `DamageSources.arrow(this, owner == null ? this : owner)`, so an
    /// ownerless arrow (a dispenser's) is its own causing entity.
    pub(in crate::game) fn arrow(owner: Option<Who>, guest: Option<u32>, arrow_id: u32) -> Self {
        match owner {
            Some(_) => Self::projectile(owner, guest),
            None => Self {
                by: Some(Target::Projectile(arrow_id)),
                by_player: false,
            },
        }
    }
    /// The acting player's own hit (`Player.attack`'s `playerAttack`): its
    /// direct entity is the player in place (the host, or the guest whose turn
    /// it is), whose state `anger_piglins` reads.
    pub(in crate::game) fn player() -> Self {
        Self {
            by: Some(Target::Player),
            by_player: true,
        }
    }
    /// `/damage`'s `DamageSource`: `by` is its direct entity, `causing` the
    /// causing entity `getEntity()` names.
    pub(in crate::game) fn command(by: Option<Target>, causing: Option<Target>) -> Self {
        Self {
            by: causing,
            by_player: matches!(by, Some(Target::Player)),
        }
    }
    /// A hit whose causing entity is `by` and whose direct entity is no player:
    /// a thrown trident, or a blast's indirect source.
    pub(in crate::game) fn attributed(by: Option<Target>) -> Self {
        Self {
            by,
            by_player: false,
        }
    }
}

/// The tail of a cart's `hurtServer`.
impl Game<'_> {
    /// `DamageSource.getEntity()` as a cart ignition (`MinecartTNT.primeFuse`'s
    /// `explosion(this, source.getEntity())`): the player or mob that lit the
    /// cart, with its id, name and (for a mob) species as they are now. A
    /// causing entity of any other kind has no ignition a blast can name, and
    /// one no longer reachable names none either.
    pub(super) fn cart_ignition(&self, by: Target) -> Option<CartIgnition> {
        use horizon_client::mobs::Who;
        match by {
            Target::Player => self.cart_ignition_who(Who::Player, self.lan_acting),
            Target::Guest(conn) => self.cart_ignition_who(Who::Player, Some(conn)),
            Target::Mob(id) => self.cart_ignition_who(Who::Mob(id), None),
            // An ownerless arrow is its own causing entity. `Who` has no
            // projectile variant, so the mob arm carries its id with no
            // species; the blast reads it back as a non-player cause.
            Target::Projectile(id) => Some(CartIgnition {
                who: Who::Mob(id),
                guest: None,
                entity: id,
                name: self.explosion_entity_name(id, "minecraft:arrow"),
                species: None,
            }),
            _ => None,
        }
    }

    /// A cart ignition from the causing entity as a `Who` (a burning arrow's
    /// owner, a hit's `getEntity()`): `guest` is the igniter's connection
    /// when it is the player of a guest's turn.
    pub(super) fn cart_ignition_who(
        &self,
        who: horizon_client::mobs::Who,
        guest: Option<u32>,
    ) -> Option<CartIgnition> {
        use horizon_client::mobs::Who;
        let (entity, name, species) = match who {
            Who::Player => {
                let (entity, name) = match guest {
                    Some(conn) => self.player_attacker(Some(conn))?,
                    None => (
                        self.lan_acting_entity
                            .or_else(|| self.player.as_ref().map(|p| p.entity_id as u32))?,
                        self.player_display_name(),
                    ),
                };
                (entity, name, None)
            }
            Who::Mob(id) => {
                let mob = self.mobs.iter().find(|m| m.id == id)?;
                (id, self.mob_display_name(id)?, Some(mob.species()))
            }
        };
        Some(CartIgnition {
            who,
            guest,
            entity,
            name,
            species,
        })
    }

    /// `VehicleEntity.hurtServer`: shake, add the damage, break past 40 (at
    /// once for creative players); TNT minecarts prime instead when moving
    /// or hurt by fire or an explosion (`damageSourceIgnitesTnt`).
    pub(in crate::game) fn hurt_cart(
        &mut self,
        i: usize,
        damage: f32,
        creative: bool,
        fire: bool,
        hit: CartHit,
    ) {
        self.hurt_cart_result(i, damage, creative, fire, hit);
    }
    /// `VehicleEntity.destroy(level, dropItem)`: the cart's item, carrying the
    /// vehicle's `CustomName` as `DataComponents.CUSTOM_NAME`.
    pub(super) fn cart_drop(&self, kind: CartKind, id: u32) -> ItemStack {
        let mut stack = ItemStack::new(kind.item(), 1);
        if let Some(name) = self.persist_raw(id).and_then(|raw| raw.get("CustomName")) {
            let text = horizon_client::entity_nbt::name_text(name);
            stack.data_mut().custom_name =
                Some(horizon_client::scoreboard::component_tag(&text.component()));
        }
        stack
    }
    /// `chestVehicleDestroyed`'s `angerNearbyPiglins`, for a container cart
    /// (`AbstractMinecartContainer`) that the hit's direct entity, a player,
    /// broke.
    pub(super) fn cart_destroy_angers(&mut self, hit: CartHit, kind: CartKind) {
        if hit.by_player && kind.slots() > 0 {
            self.anger_piglins(true);
        }
    }
}

#[cfg(test)]
#[path = "minecart_hit_tests.rs"]
mod hit_tests;
