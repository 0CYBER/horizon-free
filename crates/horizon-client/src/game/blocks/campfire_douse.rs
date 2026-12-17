//! `CampfireBlock.useItemOn`: an item in `#minecraft:douses_campfires` (the
//! shovels) put on a lit campfire puts it out.
use super::{Game, Hit, item_abilities::ability};
use horizon_client::{Result, animate_tick::make_campfire_smoke, items::ItemStack};
use horizon_core::position::BlockPos;
use horizon_world::chunk::BlockState;

impl Game<'_> {
    /// `CampfireBlock.douse` on this client: the twenty smoke puffs of
    /// `makeParticles(level, pos, signalFire, smoking = true)`.
    pub(super) fn campfire_douse_puffs(&mut self, pos: [i32; 3], signal: bool) {
        for _ in 0..20 {
            make_campfire_smoke(&mut self.particles, pos, signal, true);
        }
    }

    /// The signal-fire flag of the lit, not-yet-waterlogged campfire at
    /// `pos`, where pouring water into it would put it out
    /// (`CampfireBlock.placeLiquid`: `!waterlogged && isLit`): None
    /// elsewhere (a lit waterlogged campfire, set by hand, stays lit and
    /// draws no douse).
    pub(super) fn lit_campfire_signal(&self, pos: [i32; 3]) -> Option<bool> {
        let state = self
            .pack
            .assets
            .registry
            .state(self.world.block(pos[0], pos[1], pos[2]))?;
        let campfire = matches!(&*state.name, "minecraft:campfire" | "minecraft:soul_campfire");
        let lit = state.properties.get("lit").map(String::as_str) == Some("true");
        let dry = state.properties.get("waterlogged").map(String::as_str) != Some("true");
        (campfire && lit && dry)
            .then(|| state.properties.get("signal_fire").map(String::as_str) == Some("true"))
    }

    /// The lit campfire at `pos` that `held` puts out, when `held` performs
    /// `shovel_douse` (vanilla: `#minecraft:douses_campfires`, `CampfireBlock.useItemOn`).
    fn campfire_to_douse(&self, pos: [i32; 3], held: Option<&ItemStack>) -> Option<BlockState> {
        held.filter(|s| {
            let vanilla = self
                .res
                .items()
                .item_tags
                .get("minecraft:douses_campfires")
                .is_some_and(|members| members.contains(&*s.item));
            self.stack_can_perform(s, ability::SHOVEL_DOUSE, vanilla)
        })?;
        self.pack
            .assets
            .registry
            .state(self.world.block(pos[0], pos[1], pos[2]))
            .filter(|s| matches!(&*s.name, "minecraft:campfire" | "minecraft:soul_campfire"))
            .filter(|s| s.properties.get("lit").map(String::as_str) == Some("true"))
            .cloned()
    }

    /// `CampfireBlock.useItemOn` as this client runs it before the server's
    /// answer (`MultiPlayerGameMode.useItemOn`): the twenty smoke puffs of
    /// `CampfireBlock.douse` and the campfire gone out, kept as predicted
    /// under `seq`. The level event's sound comes from the server. True when
    /// it doused (SUCCESS), which ends the click for both hands.
    pub(super) fn predict_campfire_douse(
        &mut self,
        hit: &Hit,
        held: Option<&ItemStack>,
        seq: i32,
    ) -> bool {
        let pos = hit.pos;
        let (Some(held), Some(mut state)) = (held, self.campfire_to_douse(pos, held)) else {
            return false;
        };
        state.properties.insert("lit".into(), "false".into());
        let Ok(unlit) = self.pack.assets.registry.resolve(&state) else {
            return false;
        };
        let player = self.player.is_some().then(|| self.own_entity_id() as u32);
        let Some(unlit) = self.hit_tool_modification(
            hit.pos,
            hit.face,
            hit.point,
            player,
            self.hand,
            held,
            mod_api::ToolAbility::ShovelDouse,
            Some(unlit),
        ) else {
            return false;
        };
        let signal = state.properties.get("signal_fire").map(String::as_str) == Some("true");
        self.campfire_douse_puffs(pos, signal);
        let at = BlockPos::new(pos[0], pos[1], pos[2]);
        self.predict_blocks(&vec![(at, unlit)], seq);
        true
    }

    /// Shared `BlockState.getToolModifiedState` plumbing (`ToolModifiedState` block part and
    /// `block_tool_modification` hook) for `ability` on `pos` with `stack`.
    #[allow(clippy::too_many_arguments)]
    pub(in crate::game) fn hit_tool_modification(
        &self,
        pos: [i32; 3],
        face: [i32; 3],
        click: [f64; 3],
        player: Option<u32>,
        hand: horizon_client::first_person::Hand,
        stack: &ItemStack,
        ability: mod_api::ToolAbility,
        vanilla: Option<horizon_world::registry::BlockStateId>,
    ) -> Option<horizon_world::registry::BlockStateId> {
        let block = self.world.block(pos[0], pos[1], pos[2]);
        if !mod_api::__private::listened(mod_api::HookId::BlockToolModification)
            && !crate::game::api_values::block_state::block_listens(
                mod_api::HookId::ToolModifiedState,
                block,
            )
        {
            return vanilla;
        }
        let tool = mod_api::ToolUse::from(mod_api::__private::built::ToolUse {
            player,
            hand,
            pos,
            face,
            click,
            ability,
            simulated: false,
        });
        let mut state = vanilla;
        let mut cancel = false;
        self.mod_tool_modification(stack, block, &tool, &mut state, &mut cancel);
        if cancel { None } else { state }
    }

    /// NeoForge's `IBlockExtension.getToolModifiedState(FIRESTARTER_LIGHT)`: no lit state unless
    /// `stack` answers `firestarter_light`, then vanilla's `can_light` (`lit=true` on an unlit
    /// campfire, candle, or candle cake), followed by the block's parts and `block_tool_modification`.
    pub(in crate::game) fn fire_starter_lit(
        &self,
        pos: [i32; 3],
        face: [i32; 3],
        click: [f64; 3],
        player: Option<u32>,
        hand: horizon_client::first_person::Hand,
        stack: &ItemStack,
    ) -> Option<horizon_world::registry::BlockStateId> {
        if !self.stack_fire_starter(stack) {
            return None;
        }
        let clicked = self.world.block(pos[0], pos[1], pos[2]);
        let name = self.res.facts().get(clicked).name.clone();
        let vanilla = self
            .can_light(clicked, &name)
            .then(|| {
                let registry = self.pack.assets.registry;
                let mut state = registry.state(clicked)?.clone();
                state.properties.insert("lit".into(), "true".into());
                registry.resolve(&state).ok()
            })
            .flatten();
        self.hit_tool_modification(
            pos,
            face,
            click,
            player,
            hand,
            stack,
            mod_api::ToolAbility::FirestarterLight,
            vanilla,
        )
    }

    /// `CampfireBlock.useItemOn` with `held` in the hand that acts, the block
    /// at `pos` clicked: true when it doused a lit campfire (SUCCESS).
    pub(super) fn use_campfire_douse(
        &mut self,
        hit: &Hit,
        held: Option<&ItemStack>,
    ) -> Result<bool> {
        let pos = hit.pos;
        let (Some(used), Some(mut state)) = (held.cloned(), self.campfire_to_douse(pos, held))
        else {
            return Ok(false);
        };
        state.properties.insert("lit".into(), "false".into());
        let Ok(unlit) = self.pack.assets.registry.resolve(&state) else {
            return Ok(false);
        };
        let player = self.player.is_some().then(|| self.own_entity_id() as u32);
        let Some(unlit) = self.hit_tool_modification(
            hit.pos,
            hit.face,
            hit.point,
            player,
            self.hand,
            &used,
            mod_api::ToolAbility::ShovelDouse,
            Some(unlit),
        ) else {
            return Ok(false);
        };
        // Level event 1009 (SOUND_EXTINGUISH_FIRE) goes to every player.
        self.level_event_at(1009, pos, 0);
        // CampfireBlock.douse: the acting client's own smoke (twenty puffs),
        // then the block change game event from the player.
        if self.lan_acting.is_none() {
            let signal = state.properties.get("signal_fire").map(String::as_str) == Some("true");
            self.campfire_douse_puffs(pos, signal);
        }
        self.post_block_game_event("minecraft:block_change", pos, self.sculk_actor(), None);
        self.level_set(pos, unlit)?;
        self.damage_held(1);
        // ServerPlayerGameMode.useItemOn: the action was consumed.
        self.trigger_block("minecraft:item_used_on_block", pos, &used);
        Ok(true)
    }
}
