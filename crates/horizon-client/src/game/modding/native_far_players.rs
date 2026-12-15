//! Players another game of the server holds, as native mods see them with regions on (docs/hosting.md, "Native
//! mods with regions on"). A mod runs in the game that owns the player or chunk its hook is about; the other
//! players of the server are in other games, on other threads. Every game sees them through the shared roster
//! (`lan::FarPlayer`, at most one tick old): their handle, name, level, place, rotation, health, game mode and
//! permission level. What a mod sends them (a chat line, the action bar, the Tab list's header and footer, a
//! sidebar, a payload, a disconnect, a command-tree resend) goes to the game that holds them, for its next tick;
//! their nickname, Tab list name and
//! hide reach every game (`Hub::set_nickname`, `set_list_name`, `set_hidden`). Any other change to such a player
//! is the job of a task on their region (`schedule_entity_task`). With regions off there is no other game, and
//! nothing here answers.
use super::Game;
use horizon_client::lan::FarPlayer;
use mod_api::PlayerRef;

impl Game<'_> {
    /// The player with `uuid` when another game of the server holds them.
    pub(super) fn far_player(&self, uuid: u128) -> Option<FarPlayer> {
        self.lan.as_ref()?.hub.far_player(uuid)
    }

    /// The player whose entity is `entity_id` when another game of the server holds them.
    pub(super) fn far_player_by_entity(&self, entity_id: u32) -> Option<FarPlayer> {
        self.lan.as_ref()?.hub.far_player_by_entity(entity_id)
    }

    /// The far player a handle of this open world names.
    pub(super) fn far_of(&self, player: PlayerRef) -> Option<FarPlayer> {
        (self.native_lifecycle.epoch()? == player.entity().epoch()).then_some(())?;
        self.far_player(player.uuid())
            .filter(|f| f.entity_id == player.entity().id())
    }

    /// The far player an entity handle names.
    pub(super) fn far_entity(&self, entity: mod_api::EntityRef) -> Option<FarPlayer> {
        (self.native_lifecycle.epoch()? == entity.epoch()).then_some(())?;
        self.far_player_by_entity(entity.id())
    }

    /// The handle of a far player, in this open world.
    pub(super) fn far_player_ref(&self, far: &FarPlayer) -> Option<PlayerRef> {
        let epoch = self.native_lifecycle.epoch()?;
        Some(mod_api::__private::game::player_ref(
            mod_api::EntityRef::new(epoch, far.entity_id),
            far.uuid,
        ))
    }

    /// Runs `work` in the game that holds the far player `uuid`, at the start of its next tick (an entity task,
    /// which follows them to wherever they are by then). False when no other game holds them.
    pub(super) fn forward_to_far_player(
        &self,
        uuid: u128,
        work: impl for<'a, 'b> FnOnce(&'a mut Game<'b>) + Send + 'static,
    ) -> bool {
        if self.far_player(uuid).is_none() {
            return false;
        }
        self.regions.tasks.entity(uuid, work, None);
        true
    }
}
