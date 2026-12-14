use super::*;
use std::cell::Cell;

thread_local! {
    /// Set while `anvil_update` listeners are running so a listener calling
    /// `PlayerRef::anvil_update` cannot recurse without bound.
    static IN_ANVIL_UPDATE: Cell<bool> = const { Cell::new(false) };
}

struct AnvilUpdateGuard;

impl AnvilUpdateGuard {
    fn enter() -> Option<Self> {
        IN_ANVIL_UPDATE.with(|active| {
            if active.get() {
                return None;
            }
            active.set(true);
            Some(Self)
        })
    }
}

impl Drop for AnvilUpdateGuard {
    fn drop(&mut self) {
        IN_ANVIL_UPDATE.with(|active| active.set(false));
    }
}

/// The hook points. Each does nothing in Horizon.
impl Game<'_> {
    /// An anvil at `pos` made vanilla's result with a left input, for
    /// `player` (UUID) and `player_entity_id` (`AnvilUpdateEvent`, after
    /// `AnvilMenu.createResult`), whenever an input or the name changed:
    /// `update` holds the inputs (the right one may be empty, for a rename),
    /// the rename text and vanilla's result, and its `output`, `xp_cost`
    /// and `material_cost` start at vanilla's for the mods to change; set
    /// `cancel` for no result. The signed XP cost is preserved; a cost of
    /// zero or less prevents taking the output, not a level refund. Negative
    /// material costs are clamped to zero. Both sides: the server's menu,
    /// and a server's client menu with the local player.
    pub(in crate::game) fn native_anvil_update(
        &mut self,
        player: u128,
        player_entity_id: i32,
        pos: [i32; 3],
        update: &mut mod_api::item::menu::AnvilUpdate,
        cancel: &mut bool,
    ) {
        let Some(_guard) = AnvilUpdateGuard::enter() else {
            *cancel = true;
            return;
        };
        self.fire_anvil_update(player, player_entity_id, pos, update, cancel);
    }

    fn anvil_update_from_inputs(
        &self,
        inputs: &mod_api::AnvilUpdateInputs,
    ) -> Option<crate::menu::AnvilUpdate> {
        use horizon_gameplay::api_values::TryIntoEngine;
        let items = self.items();
        let left = inputs.left.try_into_engine(items).ok()?;
        let right = inputs.right.try_into_engine(items).ok()?;
        let output = inputs.output.try_into_engine(items).ok()?;
        Some(crate::menu::AnvilUpdate {
            left,
            right,
            name: inputs.name.clone(),
            vanilla: crate::menu::AnvilVanilla {
                output: output.clone(),
                xp_cost: inputs.xp_cost,
                material_cost: inputs.material_cost,
            },
            output,
            xp_cost: inputs.xp_cost,
            material_cost: inputs.material_cost,
        })
    }

    fn anvil_update_to_edits(
        update: crate::menu::AnvilUpdate,
    ) -> Option<mod_api::AnvilUpdateEdits> {
        use horizon_gameplay::api_values::TryIntoApi;
        Some(mod_api::AnvilUpdateEdits::new(
            update.output.try_into_api().ok()?,
            update.xp_cost,
            update.material_cost,
        ))
    }

    /// Runs `anvil_update` listeners for `player` on the server in that player's turn
    /// (`PlayerRef::anvil_update` with `HostSide::Server`).
    pub(in crate::game) fn anvil_update_server(
        &mut self,
        player: mod_api::PlayerRef,
        pos: [i32; 3],
        inputs: &mod_api::AnvilUpdateInputs,
    ) -> Option<mod_api::AnvilUpdateEdits> {
        if !self.is_logical_server() || IN_ANVIL_UPDATE.with(Cell::get) {
            return None;
        }
        let mut update = self.anvil_update_from_inputs(inputs)?;
        let uuid = player.uuid();
        let entity_id = player.entity().id() as i32;
        let mut cancel = false;
        let ran = self.native_as_player_handle(player, |game| {
            game.api_anvil_update(uuid, entity_id, pos, &mut update, &mut cancel);
        });
        (ran && !cancel)
            .then(|| Self::anvil_update_to_edits(update))
            .flatten()
    }

    /// Runs `anvil_update` listeners for the local client player (`PlayerRef::anvil_update`
    /// with `HostSide::Client`).
    pub(in crate::game) fn anvil_update_client(
        &mut self,
        player: mod_api::PlayerRef,
        pos: [i32; 3],
        inputs: &mod_api::AnvilUpdateInputs,
    ) -> Option<mod_api::AnvilUpdateEdits> {
        if self.is_logical_server() || IN_ANVIL_UPDATE.with(Cell::get) {
            return None;
        }
        self.native_local_status(player)?;
        let mut update = self.anvil_update_from_inputs(inputs)?;
        let mut cancel = false;
        self.api_anvil_update(
            player.uuid(),
            player.entity().id() as i32,
            pos,
            &mut update,
            &mut cancel,
        );
        (!cancel)
            .then(|| Self::anvil_update_to_edits(update))
            .flatten()
    }
}
