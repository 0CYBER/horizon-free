//! Powder snow and water cauldrons putting a burning player out: the block
//! change they make is gated on `mayInteract`, and the move that put the fire
//! out plays the extinguish hiss (`Entity.playEntityOnFireExtinguishedSound`).
use super::Game;
use horizon_client::{lan::playerdata::ints_uuid, mobs::Who, motion::MotionEvent};
use horizon_core::position::BlockPos;

impl Game<'_> {
    /// `ServerLevel.mayInteract` for the player whose turn it is: a player
    /// under spawn protection or outside the world border may not change the
    /// block (`ServerPlayer.mayInteract`). The fire goes out either way.
    pub(super) fn may_interact_at(&self, pos: BlockPos) -> bool {
        self.border
            .geometry()
            .is_within_bounds(f64::from(pos.x), f64::from(pos.z), 0.0)
            && !self.lan_acting_spawn_protection.is_some_and(|radius| {
                self.spawn_protects(radius, self.dim.id(), [pos.x, pos.y, pos.z])
            })
    }
    /// `Projectile.mayInteract` for a projectile a player owns, applied
    /// outside that player's turn: `ServerPlayer.mayInteract` of guest `conn`
    /// (spawn protection, then the world border at `pos`), or of the player
    /// whose turn it is when the projectile names no guest.
    pub(super) fn shooter_may_interact_at(&self, guest: Option<u32>, pos: BlockPos) -> bool {
        let Some(conn) = guest else {
            return self.may_interact_at(pos);
        };
        let uuid = (self.lan.as_ref()).and_then(|host| Some(host.hub.guest(conn)?.uuid));
        uuid.map_or_else(
            || self.pos_inside_border(pos),
            |uuid| self.far_player_may_interact_at(uuid, pos),
        )
    }
    /// `Projectile.mayInteract` of a player's shot: the one place that asks it, for every projectile. None: no player
    /// shot it. `Projectile.getOwner` goes by the owner's UUID, which finds them in any level or region; a player who
    /// has left the server is a null owner, whom nothing holds back.
    pub(super) fn player_shot_may_interact(
        &self,
        owner: Option<Who>,
        guest: Option<u32>,
        owner_uuid: Option<[i32; 4]>,
        pos: BlockPos,
    ) -> Option<bool> {
        let uuid = owner_uuid.map(ints_uuid);
        if let Some(uuid) = uuid.filter(|&uuid| self.online_player_mode(uuid).is_some()) {
            return Some(self.far_player_may_interact_at(uuid, pos));
        }
        match (owner, guest) {
            (_, Some(_)) if uuid.is_some() => Some(true),
            (_, Some(_)) | (Some(Who::Player), None) => {
                Some(self.shooter_may_interact_at(guest, pos))
            }
            _ => None,
        }
    }
    /// [`Self::shooter_may_interact_at`] for the player `uuid`, who may be in another level or region:
    /// `isUnderSpawnProtection` asks about the projectile's level, not theirs.
    pub(super) fn far_player_may_interact_at(&self, uuid: u128, pos: BlockPos) -> bool {
        let radius = (self.lan.as_ref()).and_then(|host| self.spawn_protection_for(host, uuid));
        let at = [pos.x, pos.y, pos.z];
        !radius.is_some_and(|radius| self.spawn_protects(radius, self.dim.id(), at))
            && self.pos_inside_border(pos)
    }
    /// The game mode of the player `uuid` while they are on the server: `Projectile.getOwner` finds them in any level
    /// (`EntityReference.getEntity` asks `getEntityInAnyDimension`).
    pub(super) fn online_player_mode(&self, uuid: u128) -> Option<i32> {
        let hub = &self.lan.as_ref()?.hub;
        let here = hub.guests.iter().find(|g| g.uuid == uuid);
        here.map(|g| g.game_mode).or_else(|| {
            let far = hub.far_player(uuid)?;
            Some(far.place.map_or(0, |place| place.game_mode))
        })
    }
    fn pos_inside_border(&self, pos: BlockPos) -> bool {
        let border = self.border.geometry();
        border.is_within_bounds(f64::from(pos.x), f64::from(pos.z), 0.0)
    }
    /// `Entity.applyEffectsFromBlocks` along a server player's moves: the
    /// blocks that put the fire out (`PowderSnowBlock.entityInside`'s
    /// runBefore EXTINGUISH, `LayeredCauldronBlock.entityInside`) change
    /// first, then the hiss plays once, as vanilla plays it when the move
    /// left `wasOnFire && !isOnFire()`.
    pub(super) fn block_extinguish_player(&mut self, events: &[MotionEvent]) {
        let mut out = false;
        for event in events {
            match event {
                MotionEvent::CauldronExtinguish { pos } => self.cauldron_extinguish(*pos),
                MotionEvent::PowderSnowMelt { pos } => self.powder_snow_melt(*pos),
                _ => continue,
            }
            out = true;
        }
        let at = self
            .player
            .as_ref()
            .map(|p| [p.position.x, p.position.y, p.position.z]);
        if out && let Some(at) = at {
            self.extinguish_sound(at);
        }
    }
    /// `LayeredCauldronBlock.handleEntityOnFireInside` for a burning player
    /// in the cauldron at `pos` (`mayInteract`): the fill level drops
    /// (`lowerFillLevel`, a `block_change` with no source). A server's
    /// cauldron is the server's.
    pub(super) fn cauldron_extinguish(&mut self, pos: BlockPos) {
        if self.may_interact_at(pos) {
            self.lower_cauldron(pos);
        }
    }
    /// `PowderSnowBlock.entityInside` and `LayeredCauldronBlock.entityInside`, runBefore
    /// EXTINGUISH, for a burning entity other than a player whose own `mayInteract` agreed:
    /// powder snow melts with mob_griefing only, a cauldron always loses its level.
    pub(super) fn put_out_by_block(&mut self, pos: BlockPos) {
        if !self.is_powder_snow([pos.x, pos.y, pos.z]) {
            self.lower_cauldron(pos);
        } else if self.can_entity_grief(None) {
            self.powder_snow_melt_nonplayer(pos);
        }
    }
    /// `LayeredCauldronBlock.handleEntityOnFireInside`, for whoever may change the block.
    pub(super) fn lower_cauldron(&mut self, pos: BlockPos) {
        if self.remote.is_some() {
            return;
        }
        let at = [pos.x, pos.y, pos.z];
        let registry = &self.pack.assets.registry.clone();
        let Some(old) = registry
            .state(self.world.block(at[0], at[1], at[2]))
            .filter(|s| {
                matches!(
                    s.name.as_str(),
                    "minecraft:water_cauldron" | "minecraft:powder_snow_cauldron"
                )
            })
            .cloned()
        else {
            return;
        };
        let Ok(new) = registry.resolve(&horizon_client::cauldron::extinguished(&old)) else {
            return;
        };
        let level = |state: &horizon_world::chunk::BlockState| {
            if matches!(state.name.as_str(), "minecraft:cauldron") {
                0
            } else if state.name == "minecraft:lava_cauldron" {
                3
            } else {
                state
                    .properties
                    .get("level")
                    .and_then(|level| level.parse().ok())
                    .unwrap_or(1)
            }
        };
        let Some(new_state) = registry.state(new).cloned() else {
            return;
        };
        if !self.native_cauldron_level_change_allowed(
            pos,
            level(&old),
            level(&new_state),
            "extinguishing",
        ) {
            return;
        }
        // The hook had `&mut self`: the block must still be the one it judged.
        let unchanged = registry
            .state(self.world.block(at[0], at[1], at[2]))
            .is_some_and(|now| now.name == old.name && now.properties == old.properties);
        if !unchanged {
            return;
        }
        if self.level_set(at, new).is_ok() {
            self.post_block_game_event("minecraft:block_change", at, None, Some(new));
        }
    }
}

#[cfg(test)]
#[path = "extinguish/extinguish_tests.rs"]
mod extinguish_tests;
