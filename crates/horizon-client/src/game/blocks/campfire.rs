//! Campfires' cooking: `CampfireBlock.useItemOn` (`CampfireBlockEntity.placeFood`)
//! and the block entity's `cookTick` (lit) and `cooldownTick` (unlit). The
//! items drawn on the fire are `campfire_geometry`'s; a server's clients get
//! them through the block entity's update tag (`lan::chunks::entity_tag`).
use super::Game;
use horizon_assets::item_model::DisplayContext;
use horizon_client::{
    Result, actions::Action, block_entities::Pos, block_entity_render::vertex_light,
    containers::BlockEntity, items::ItemStack, mesher::Vertex, mobs::Who,
};
use horizon_core::position::BlockPos;

/// The `campfire_cooking` recipe kind (`RecipeType.CAMPFIRE_COOKING`).
const KIND: &str = "minecraft:campfire_cooking";

fn is_campfire(name: &str) -> bool {
    matches!(
        horizon_client::block_entity_types::factory_block(name),
        "minecraft:campfire" | "minecraft:soul_campfire"
    )
}

impl Game<'_> {
    /// `CampfireBlock.useItemOn` with a held item that is a campfire recipe's
    /// input (`RecipePropertySet.CAMPFIRE_INPUT`): on a server level the food
    /// goes into the first free slot (`placeFood`), and the use is consumed
    /// whether or not there was room. A client of a server leaves the placing
    /// to the server. Whether the food went in; None when this isn't a
    /// campfire use, so the item's own use runs.
    pub(super) fn use_on_campfire(&mut self, pos: [i32; 3]) -> Result<Option<bool>> {
        // `ServerPlayerGameMode.useItemOn`'s `suppressUsingBlock`: sneaking
        // with a stack in either hand never reaches the block's `useItemOn`,
        // so the food stays in the hand and the item's own use (eating)
        // runs instead.
        if self.keys.held(Action::Sneak) {
            return Ok(None);
        }
        let state = self.world.block(pos[0], pos[1], pos[2]);
        if !is_campfire(&self.res.facts().get(state).name) {
            return Ok(None);
        }
        let Some(held) = self.held().cloned() else {
            return Ok(None);
        };
        let Some(time) = self
            .recipes()
            .cook(&self.loop_context, KIND, &held)
            .map(|r| r.time as i32)
        else {
            return Ok(None);
        };
        // A client of a server predicts the placing; the server decides.
        if self.remote.is_some() {
            return Ok(Some(true));
        }
        let key = (pos[0], pos[1], pos[2]);
        let mut one = self.one_from_hand(&held);
        let placed = match self.world.block_entities.get_mut(&key) {
            Some(BlockEntity::Campfire(c)) => c.place_food(&mut one, time),
            _ => false,
        };
        if placed {
            self.native_campfire_start(pos, &held.item);
            // ItemStack.consumeAndReturn: creative keeps the item.
            self.consume_held_for_transfer();
            self.award_custom_stat("interact_with_campfire", 1);
            self.post_block_game_event(
                "minecraft:block_change",
                pos,
                Some(Who::Player),
                Some(state),
            );
            self.mark_block_entity_updated(key);
        }
        // `ServerPlayerGameMode.useItemOn` triggers ITEM_USED_ON_BLOCK with
        // the stack before the use once `useItemOn` consumed the click, both
        // when the food went in (SUCCESS_SERVER) and on a full campfire
        // (CONSUME).
        self.trigger_block("minecraft:item_used_on_block", pos, &held);
        Ok(Some(placed))
    }

    /// `CampfireBlockEntity.cookTick` of a lit campfire, `cooldownTick` of an
    /// unlit one. A finished item's result (the recipe's, or the item itself
    /// when no recipe takes it any more) drops at the block's corner
    /// (`Containers.dropItemStack` at its integer position), then the clients
    /// see the slot empty and a `block_change` goes out.
    pub(super) fn tick_campfire(&mut self, pos: Pos) -> Result<()> {
        let state = self.world.block(pos.0, pos.1, pos.2);
        let lit = self
            .pack
            .assets
            .registry
            .state(state)
            .and_then(|s| s.properties.get("lit"))
            .is_some_and(|v| v == "true");
        let Some(BlockEntity::Campfire(c)) = self.world.block_entities.get_mut(&pos) else {
            return Ok(());
        };
        // BlockEntity.setChanged: a timer that moved is saved with the
        // chunk (no update to the clients, who don't see the timers).
        let changed = if lit {
            c.items.iter().any(Option::is_some)
        } else {
            c.cooldown_tick()
        };
        if changed {
            self.world.mark_dirty((pos.0 >> 4, pos.2 >> 4));
        }
        if !lit {
            self.sleep_idle_campfire(pos, false);
            return Ok(());
        }
        let Some(BlockEntity::Campfire(c)) = self.world.block_entities.get_mut(&pos) else {
            return Ok(());
        };
        let done = c.cook_tick();
        let asking = mod_api::__private::listened(mod_api::HookId::PrepareBlockCraft);
        for (slot, item) in done {
            // The world's table, as placing the item (`self.recipes()`) asked.
            let (result, recipe) = {
                let cooking = world_recipes!(self).cook(&self.loop_context, KIND, &item);
                (
                    cooking.map_or_else(|| item.clone(), |r| r.result.clone()),
                    cooking
                        .filter(|_| asking)
                        .map(|r| horizon_client::crafting::qualified(&r.id)),
                )
            };
            let mut result = Some(result);
            if asking {
                let kind = self.res.facts().get(state).name.clone();
                self.native_prepare_block_craft(
                    [pos.0, pos.1, pos.2],
                    &kind,
                    recipe.as_deref(),
                    &mut result,
                );
            }
            // No result: the item stays on the fire with its time up, where `cookTick`
            // keeps one whose result it can't make (`isItemEnabled`), and is asked about
            // again next tick. A slot a mod filled meanwhile, or a campfire it took away,
            // lets the item drop as it is.
            let Some(result) = result else {
                if let Some(BlockEntity::Campfire(c)) = self.world.block_entities.get_mut(&pos)
                    && c.items[slot].is_none()
                {
                    c.items[slot] = Some(item);
                } else {
                    self.campfire_drop(pos, item);
                }
                continue;
            };
            // `CampfireBlockEntity.cookTick`: a result the level's enabled
            // features do not enable (`ItemStack.isItemEnabled`) is neither
            // dropped nor cleared — the item stays cooking in its slot, as
            // in the no-result case above.
            if !self.campfire_result_enabled(&result) {
                if let Some(BlockEntity::Campfire(c)) = self.world.block_entities.get_mut(&pos)
                    && c.items[slot].is_none()
                {
                    c.items[slot] = Some(item);
                } else {
                    self.campfire_drop(pos, item);
                }
                continue;
            }
            self.native_block_cook([pos.0, pos.1, pos.2], &item.item, &result.item);
            self.campfire_drop(pos, result);
            self.mark_block_entity_updated(pos);
            self.post_block_game_event(
                "minecraft:block_change",
                [pos.0, pos.1, pos.2],
                None,
                Some(state),
            );
        }
        self.sleep_idle_campfire(pos, true);
        Ok(())
    }

    /// `ItemStack.isItemEnabled(level.enabledFeatures())`: the item's
    /// required features (vanilla's default set when it declares none) are
    /// a subset of the level's enabled features, whose own empty list is
    /// that same default set.
    fn campfire_result_enabled(&self, stack: &ItemStack) -> bool {
        let enabled = mod_api::FeatureFlags::new(self.enabled_feature_ids().clone());
        let required: &[String] = match self.items().items.get(&stack.item) {
            Some(info) => &info.required_features,
            None => &[],
        };
        if required.is_empty() {
            return enabled.contains("minecraft:vanilla");
        }
        required.iter().all(|feature| enabled.contains(feature))
    }

    fn sleep_idle_campfire(&mut self, pos: Pos, lit: bool) {
        if matches!(self.world.block_entities.get(&pos), Some(BlockEntity::Campfire(c)) if c.idle(lit))
        {
            self.world.block_entities.sleep(pos);
        }
    }

    /// `CampfireRenderer`: each cooking item lies on the fire, slot `i`
    /// turned to `Direction.from2DDataValue((i + facing) % 4)`, laid flat
    /// (90° about X), at a corner and three eighths of its size, drawn as a
    /// FIXED item seeded by the block's position plus the slot.
    pub(super) fn campfire_geometry(&self, camera: glam::DVec3, out: &mut Vec<Vertex>) {
        for (key, entity) in self
            .world
            .block_entities
            .listed(horizon_client::block_entities::Listed::Campfire)
        {
            let BlockEntity::Campfire(c) = entity else {
                continue;
            };
            if c.items.iter().all(Option::is_none) {
                continue;
            }
            let at = glam::DVec3::new(f64::from(key.0), f64::from(key.1), f64::from(key.2));
            if at.distance_squared(camera) >= 64.0 * 64.0 {
                continue;
            }
            // Direction.get2DDataValue: south 0, west 1, north 2, east 3.
            let state = self.world.block(key.0, key.1, key.2);
            let facing = match self
                .pack
                .assets
                .registry
                .state(state)
                .and_then(|s| s.properties.get("facing"))
                .map(String::as_str)
            {
                Some("west") => 1,
                Some("north") => 2,
                Some("east") => 3,
                _ => 0,
            };
            let light = vertex_light(self.world.light(key.0, key.1, key.2));
            let packed = BlockPos::new(key.0, key.1, key.2).pack();
            for (i, stack) in c.items.iter().enumerate() {
                let Some(stack) = stack else {
                    continue;
                };
                let seed = (packed as i32).wrapping_add(i as i32);
                let item = self.resolve_item(stack, DisplayContext::Fixed, None, seed);
                if item.is_empty() {
                    continue;
                }
                // Direction.toYRot: 90° per 2D step from south.
                let yaw = -(((i + facing) % 4) as f32 * 90.0);
                let pose = glam::Mat4::from_translation(
                    (at - camera).as_vec3() + glam::Vec3::new(0.5, 0.449_218_75, 0.5),
                ) * glam::Mat4::from_rotation_y(yaw.to_radians())
                    * glam::Mat4::from_rotation_x(90f32.to_radians())
                    * glam::Mat4::from_translation(glam::Vec3::new(-0.3125, -0.3125, 0.0))
                    * glam::Mat4::from_scale(glam::Vec3::splat(0.375));
                self.submit_item_world(&item, pose, light, out);
            }
        }
    }

    /// `Containers.dropItemStack(level, x, y, z, stack)` at the block's
    /// integer position.
    pub(super) fn campfire_drop(&mut self, pos: Pos, stack: ItemStack) {
        let at = BlockPos::new(pos.0, pos.1, pos.2);
        for piece in
            horizon_world::level::removal::drop_item_stack(&mut self.world.random, at, stack.count)
        {
            self.spawn_item(
                ItemStack {
                    count: piece.count,
                    ..stack.clone()
                },
                piece.pos,
                piece.motion,
                0,
            );
        }
    }
}

#[cfg(test)]
#[path = "tests/campfire_tests.rs"]
mod campfire_tests;
