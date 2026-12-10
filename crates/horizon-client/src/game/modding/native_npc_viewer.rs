//! Host calls for an NPC mod: a bobber cast by an entity that is not a player
//! (`entity_launch_fishing_hook`, `entity_reel_in_fishing_hook`) and a mount's inventory screen
//! opened for a player (`player_open_mount_inventory`).
use super::{Game, commands::Target};
use horizon_core::geometry::Vec3;
use mod_api::{EntityRef, PlayerRef};

/// `FishingHook.shouldStopFishing`: the owner is this far (squared) away.
const OWNER_RANGE_SQUARED: f64 = 1024.0;

impl Game<'_> {
    /// The mob's id and eye position when it is a living mob that can own a bobber.
    fn npc_hook_owner(&self, entity: EntityRef) -> Option<(u32, Vec3)> {
        if !self.is_logical_server() || self.native_lifecycle.epoch() != Some(entity.epoch()) {
            return None;
        }
        let Some(Target::Mob(id)) = self.native_entity_target(entity) else {
            return None;
        };
        let mob = self.mobs.iter().find(|m| m.id == id && m.alive())?;
        Some((id, Vec3::new(mob.position.x, mob.eye_y(), mob.position.z)))
    }

    /// Casts a bobber for `entity` and returns its id on the clients.
    pub(super) fn entity_launch_fishing_hook(
        &mut self,
        entity: EntityRef,
        velocity: [f64; 3],
    ) -> Option<i32> {
        if !velocity.iter().all(|v| v.is_finite()) || self.entity_ids_exhausted() {
            return None;
        }
        let (owner, at) = self.npc_hook_owner(entity)?;
        self.npc_hooks.retain(|h| h.owner() != owner);
        let id = self.take_entity_id();
        let hook = crate::game::fishing::NpcHook::new(
            id,
            owner,
            self.dim.id(),
            at,
            Vec3::new(velocity[0], velocity[1], velocity[2]),
        );
        self.npc_hooks.push(hook);
        i32::try_from(id).ok()
    }

    /// Takes `entity`'s bobber away. Whether it had one.
    pub(super) fn entity_reel_in_fishing_hook(&mut self, entity: EntityRef) -> bool {
        let owner = entity.id();
        let before = self.npc_hooks.len();
        self.npc_hooks.retain(|h| h.owner() != owner);
        self.npc_hooks.len() != before
    }

    /// One tick of the bobbers in the level in place: they fly, and one whose owner is gone,
    /// dead or out of range is taken away.
    pub(in crate::game) fn tick_npc_hooks(&mut self) {
        if self.npc_hooks.is_empty() {
            return;
        }
        let level = self.dim.id();
        let mut hooks = std::mem::take(&mut self.npc_hooks);
        hooks.retain_mut(|hook| {
            if hook.dim() != level {
                return true;
            }
            let Some(owner) = self
                .mobs
                .iter()
                .find(|m| m.id == hook.owner() && m.alive())
                .map(|m| Vec3::new(m.position.x, m.eye_y(), m.position.z))
            else {
                return false;
            };
            let p = hook.position();
            let (dx, dy, dz) = (p.x - owner.x, p.y - owner.y, p.z - owner.z);
            if dx * dx + dy * dy + dz * dz > OWNER_RANGE_SQUARED {
                return false;
            }
            self.step_npc_hook(hook, owner);
            true
        });
        // A cast during the pass is kept too.
        hooks.append(&mut self.npc_hooks);
        self.npc_hooks = hooks;
    }

    /// `ServerPlayer.openHorseInventory` for a mount, whoever rides it.
    pub(super) fn player_open_mount_inventory(
        &mut self,
        player: PlayerRef,
        entity: EntityRef,
    ) -> bool {
        if !self.is_logical_server()
            || self.native_lifecycle.epoch() != Some(entity.epoch())
            || self.online_player_record(player).is_none()
        {
            return false;
        }
        let Some(conn) = self.native_conn(player.uuid()) else {
            return false;
        };
        let Some(Target::Mob(id)) = self.native_entity_target(entity) else {
            return false;
        };
        self.mob_has_mount_menu(id) && self.lan_open_mount(conn, id)
    }
}

#[cfg(test)]
mod tests {
    use crate::game::fishing::NpcHook;
    use horizon_client::lan::entity::States;
    use horizon_core::geometry::Vec3;

    #[test]
    #[ignore = "daily"]
    fn an_npc_bobber_is_tracked_with_its_owner() {
        let hook = NpcHook::new(
            77,
            12,
            "minecraft:overworld",
            Vec3::new(1.0, 2.0, 3.0),
            Vec3::ZERO,
        );
        let mut states = States::default();
        hook.track(&mut states);
        let all = states.as_slice();
        assert_eq!(all.len(), 1);
        assert_eq!(all[0].id, 77);
        assert_eq!(all[0].data, 12);
        assert_eq!(all[0].position, [1.0, 2.0, 3.0]);
    }
}
