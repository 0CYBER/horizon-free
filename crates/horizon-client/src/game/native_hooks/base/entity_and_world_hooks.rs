impl Game<'_> {
    /// A server entity was moved by a same-level teleport command, after its
    /// position changed. `entity` is its network id; `from` and `to` are
    /// coordinates in `dimension`. This hook reports command teleports that
    /// use Horizon's same-level target path; it does not change vanilla's
    /// movement.
    pub(in crate::game) fn native_entity_teleport(
        &mut self,
        dimension: &str,
        entity: u32,
        from: [f64; 3],
        to: [f64; 3],
    ) {
        self.fire_entity_teleport(dimension, entity, from, to);
    }

    /// A server entity finished its portal wait and is beginning to leave
    /// `dimension` through `pos`. The destination follows the portal rules.
    pub(in crate::game) fn native_entity_portal(
        &mut self,
        dimension: &str,
        entity: u32,
        pos: [i32; 3],
    ) {
        self.fire_entity_portal(dimension, entity, pos);
    }

    /// A server projectile was added to the level. `player` is set only for
    /// a player launch; other sources have an empty `name`.
    pub(in crate::game) fn native_projectile_launch(
        &mut self,
        player: Option<u128>,
        name: &str,
        entity: u32,
        kind: &str,
    ) {
        self.fire_projectile_launch(player, name, entity, kind);
    }

    /// A player bow or crossbow launched an arrow with `force`, after the
    /// projectile entered the level.
    pub(in crate::game) fn native_entity_shoot_bow(
        &mut self,
        player: u128,
        name: &str,
        projectile: u32,
        force: f32,
    ) {
        self.fire_entity_shoot_bow(player, name, projectile, force);
    }

    /// A guest's fall flying state changed on the server. The change has
    /// already been applied.
    pub(in crate::game) fn native_entity_toggle_glide(
        &mut self,
        player: u128,
        name: &str,
        gliding: bool,
    ) {
        self.fire_entity_toggle_glide(player, name, gliding);
    }

    /// A guest player's synchronized pose changed from `from` to `to`.
    pub(in crate::game) fn native_entity_pose_change(
        &mut self,
        player: u128,
        name: &str,
        from: &str,
        to: &str,
    ) {
        self.fire_entity_pose_change(player, name, from, to);
    }

    /// A dropped item entity was successfully added to the server level.
    pub(in crate::game) fn native_item_spawn(
        &mut self,
        entity: u32,
        item: &str,
        count: i32,
        pos: [f64; 3],
    ) {
        self.fire_item_spawn(entity, item, count, pos);
    }

    /// A mob became tamed after its owner and persistent state were set.
    pub(in crate::game) fn native_entity_tame(
        &mut self,
        entity: u32,
        kind: &str,
        owner: Option<u128>,
    ) {
        self.fire_entity_tame(entity, kind, owner);
    }

    /// Two mobs completed a breeding action. `child` is absent when vanilla
    /// lays an egg instead of creating a baby.
    pub(in crate::game) fn native_entity_breed(
        &mut self,
        parent: u32,
        partner: u32,
        child: Option<u32>,
    ) {
        self.fire_entity_breed(parent, partner, child);
    }

    /// A furnace at `pos` began cooking `item` (its cooking timer advanced
    /// from zero). Server-side.
    pub(in crate::game) fn native_furnace_start_smelt(&mut self, pos: [i32; 3], item: &str) {
        self.fire_furnace_start_smelt(pos, item);
    }
    /// A furnace at `pos` consumed fuel and began or resumed burning it.
    /// `fuel` is the item consumed from its fuel slot. Server-side.
    pub(in crate::game) fn native_furnace_burn(&mut self, pos: [i32; 3], fuel: &str) {
        self.fire_furnace_burn(pos, fuel);
    }
    /// A furnace finished smelting `item` into `result` at `pos`. Server-side.
    pub(in crate::game) fn native_furnace_smelt(
        &mut self,
        pos: [i32; 3],
        item: &str,
        result: &str,
    ) {
        self.fire_furnace_smelt(pos, item, result);
    }
    /// A server player took an output from a furnace at `pos`; `item` is the output item id and
    /// `count` is how many were taken. The player's state is not swapped in.
    pub(in crate::game) fn native_furnace_extract(
        &mut self,
        player: u128,
        name: &str,
        pos: [i32; 3],
        item: &str,
        count: u32,
    ) {
        self.fire_furnace_extract(player, name, pos, item, count);
    }
    /// A server player applied an enchantment at `pos`; `item` is the finished item and `levels` the levels charged. The player's state is not swapped in.
    pub(in crate::game) fn native_enchant_item(
        &mut self,
        player: u128,
        name: &str,
        pos: [i32; 3],
        item: &ItemStack,
        levels: i32,
    ) {
        self.fire_enchant_item(player, name, pos, item, levels);
    }
    /// Enchanting offers were calculated for a server player at `pos`. Change `costs` before they are sent to the menu.
    pub(in crate::game) fn native_prepare_item_enchant(
        &mut self,
        player: u128,
        name: &str,
        pos: [i32; 3],
        costs: &mut [i32; 3],
    ) {
        self.fire_prepare_item_enchant(player, name, pos, costs);
    }
    /// A player took an anvil's result at `pos` (`AnvilCraftEvent.Pre`), before the levels are charged, the inputs used up and the anvil worn. `craft` holds the inputs, the result, and the menu's experience level cost (`xp_cost`) as they were before the take. Set `cancel` to refuse the take: the result stays in its slot and the inputs, levels, inventory and cursor are as before the click.
    pub(in crate::game) fn native_anvil_craft_pre(
        &mut self,
        player: u128,
        name: &str,
        pos: [i32; 3],
        craft: &mod_api::item::menu::AnvilCraft,
        cancel: &mut bool,
    ) {
        self.fire_anvil_craft_pre(player, name, pos, craft, cancel);
    }
    /// A player took an anvil's result at `pos` and the levels, inputs and anvil wear are done (`AnvilCraftEvent.Post`); a broken anvil is already air. `craft` holds the inputs, the result, and the pre-take experience level cost (`xp_cost`), shared identically with `anvil_craft_pre`. Not called when `native_anvil_craft_pre` cancelled.
    pub(in crate::game) fn native_anvil_craft_post(
        &mut self,
        player: u128,
        name: &str,
        pos: [i32; 3],
        craft: &mod_api::item::menu::AnvilCraft,
    ) {
        self.fire_anvil_craft_post(player, name, pos, craft);
    }
    /// Supply a result when no smithing recipe matched. To change or clear an existing result, use `prepare_smithing_result`.
    pub(in crate::game) fn native_prepare_smithing(
        &mut self,
        player: u128,
        name: &str,
        pos: [i32; 3],
        result: &mut Option<ItemStack>,
    ) {
        self.fire_prepare_smithing(player, name, pos, result);
    }
    /// Supply a result when no crafting recipe matched. To change or clear an existing result, use `prepare_item_craft_result`.
    pub(in crate::game) fn native_prepare_item_craft(
        &mut self,
        player: u128,
        name: &str,
        pos: Option<[i32; 3]>,
        result: &mut Option<ItemStack>,
    ) {
        self.fire_prepare_item_craft(player, name, pos, result);
    }
    /// A server player selected trade `index` from `villager` in the trading menu.
    pub(in crate::game) fn native_trade_select(
        &mut self,
        player: u128,
        name: &str,
        villager: Option<u32>,
        index: usize,
    ) {
        self.fire_trade_select(player, name, villager, index);
    }
    /// The server changed its weather parameters. `raining` and `thundering`
    /// are the requested final states. Set `cancel` to keep the previous
    /// weather parameters. Server-side.
    pub(in crate::game) fn native_weather_change(
        &mut self,
        dimension: &str,
        raining: bool,
        thundering: bool,
        cancel: &mut bool,
    ) {
        crate::game::level_control_hooks::LevelControl::Weather
            .hear(|| self.fire_weather_change(dimension, raining, thundering, cancel));
    }

    /// The server changed its thunder state through `/weather`. Set `cancel`
    /// to keep the previous thunder state and timer. Server-side.
    pub(in crate::game) fn native_thunder_change(
        &mut self,
        dimension: &str,
        thundering: bool,
        cancel: &mut bool,
    ) {
        crate::game::level_control_hooks::LevelControl::Weather
            .hear(|| self.fire_thunder_change(dimension, thundering, cancel));
    }

    /// A server lightning bolt is about to be created. `cause` is `weather`,
    /// `trident`, `command` or `mod` (a native mod's `strike_lightning`); `player` is the responsible player when known.
    /// Set `cancel` to prevent the bolt and its effects.
    pub(in crate::game) fn native_lightning_strike(
        &mut self,
        player: Option<u128>,
        pos: [i32; 3],
        cause: &str,
        cancel: &mut bool,
    ) {
        self.fire_lightning_strike(player, pos, cause, cancel);
    }

    /// Enough players slept through the night in level `dimension` and the clock is about to
    /// move to the morning (NeoForge's `SleepFinishedTimeEvent`). `adjustment` comes in as
    /// `Marker(minecraft:wake_up_from_sleep)` and a mod may set `Absolute`, `Relative` (from
    /// `current`) or another marker; `new_time` is the vanilla morning, read only (contract 2: in
    /// version 1 a mod wrote it). Times are the level's own clock's; resolved once after every mod
    /// (`game/world/wake_time.rs`): a time before `current` or past `i64::MAX`, or a marker the
    /// clock lacks, moves to the morning. `native_time_skip` then hears the jump and may cancel
    /// it. Set `canceled` and the clock stays, and `native_time_skip` is not asked.
    pub(in crate::game) fn native_sleep_finished_time(
        &mut self,
        dimension: &str,
        current: i64,
        new_time: i64,
        adjustment: &mut ClockAdjustment,
        canceled: &mut bool,
    ) {
        self.fire_sleep_finished_time(dimension, current, new_time, adjustment, canceled);
    }

    /// The overworld clock is about to jump, from sleep or `/time`. Set
    /// `cancel` to keep `from`.
    pub(in crate::game) fn native_time_skip(
        &mut self,
        dimension: &str,
        from: i64,
        to: i64,
        cause: &str,
        cancel: &mut bool,
    ) {
        self.fire_time_skip(dimension, from, to, cause, cancel);
    }
    /// The world's spawn point changed to `pos` and `angle`.
    pub(in crate::game) fn native_spawn_change(&mut self, pos: [i32; 3], angle: [f32; 2]) {
        self.fire_spawn_change(pos, angle);
    }

    /// The server world's border bounds changed, either immediately or when
    /// its timed size change was requested.
    pub(in crate::game) fn native_world_border_bounds_changed(&mut self) {
        crate::game::level_control_hooks::LevelControl::BorderBounds
            .hear(|| self.fire_world_border_bounds_changed());
    }

    /// The server world's border center changed.
    pub(in crate::game) fn native_world_border_center_changed(&mut self) {
        crate::game::level_control_hooks::LevelControl::BorderCenter
            .hear(|| self.fire_world_border_center_changed());
    }

    /// A Nether portal was built for a dimension travel, or an End platform
    /// was made for an arrival. `pos` is the lower corner of the Nether
    /// portal rectangle or the End platform origin. The completed blocks are
    /// already in the world.
    pub(in crate::game) fn native_portal_create(&mut self, dimension: &str, pos: [i32; 3]) {
        self.fire_portal_create(dimension, pos);
    }

    /// A raid wave has been spawned at `pos`; `wave` is its one-based wave
    /// number and `raiders` counts the raiders, not the mobs they ride.
    pub(in crate::game) fn native_raid_spawn_wave(
        &mut self,
        raid: i32,
        pos: [i32; 3],
        wave: i32,
        raiders: usize,
    ) {
        self.fire_raid_spawn_wave(raid, pos, wave, raiders);
    }

    /// A raid at `pos` changed to `state` (`triggered`, `victory`, `loss` or
    /// `stopped`). The handle identifies its owning level, even if parked.
    pub(in crate::game) fn native_raid_state_change(
        &mut self,
        raid: mod_api::RaidRef,
        pos: [i32; 3],
        state: &str,
    ) {
        self.fire_raid_state_change(raid, pos, state);
    }

    /// The server is starting a whole-world save cycle, after save admission
    /// succeeds and before any level, player, or level-data writing starts.
    /// `wait` says chunk writes will be flushed before returning.
    pub(in crate::game) fn native_world_save_start(&mut self, wait: bool) {
        self.fire_world_save_start(wait);
    }

    /// The server completed a world save cycle. `wait` says chunk writes were
    /// flushed before returning.
    pub(in crate::game) fn native_world_saved(&mut self, wait: bool) {
        self.fire_world_saved(wait);
    }

    /// Entities from `chunk` finished loading into the server world. `count`
    /// is the number of saved entity records read.
    pub(in crate::game) fn native_entities_load(
        &mut self,
        dimension: &str,
        chunk: [i32; 2],
        count: usize,
    ) {
        self.fire_entities_load(dimension, chunk, count);
    }

    /// Entities in `chunk` left the active server world and were queued for
    /// saving. `count` is the number of entity records.
    pub(in crate::game) fn native_entities_unload(
        &mut self,
        dimension: &str,
        chunk: [i32; 2],
        count: usize,
    ) {
        self.fire_entities_unload(dimension, chunk, count);
    }

    /// A guest asked to complete `command`; `suggestions` may be added to or
    /// filtered. `range` is the replaced byte range.
    pub(in crate::game) fn native_tab_complete(
        &mut self,
        player: u128,
        name: &str,
        command: &str,
        range: [usize; 2],
        suggestions: &mut Vec<Suggestion>,
    ) {
        self.fire_tab_complete(player, name, command, range, suggestions);
    }

    /// A server broadcast line is about to be logged and sent. Change `line`
    /// or set `cancel` to drop it.
    pub(in crate::game) fn native_broadcast_message(&self, line: &mut Text, cancel: &mut bool) {
        self.fire_broadcast_message(line, cancel);
    }

    /// The dedicated server's whitelist changed to `enabled`. 305.
    pub(in crate::game) fn native_whitelist_state_update(&mut self, enabled: bool) {
        self.fire_whitelist_state_update(enabled);
    }

    /// A mob entered love mode after player interaction. `player` is the
    /// feeder when known.
    pub(in crate::game) fn native_entity_enter_love_mode(
        &mut self,
        entity: u32,
        kind: &str,
        player: Option<u128>,
    ) {
        self.fire_entity_enter_love_mode(entity, kind, player);
    }

    /// A thrown splash or lingering potion applied its hit effects.
    pub(in crate::game) fn native_potion_splash(&mut self, item: &str, pos: [f64; 3]) {
        self.fire_potion_splash(item, pos);
    }

    /// A firework rocket completed its explosion effects.
    pub(in crate::game) fn native_firework_explode(
        &mut self,
        entity: u32,
        pos: [f64; 3],
        bursts: usize,
    ) {
        self.fire_firework_explode(entity, pos, bursts);
    }

    /// An experience bottle broke and its experience was awarded.
    pub(in crate::game) fn native_exp_bottle(&mut self, pos: [f64; 3], experience: u32) {
        self.fire_exp_bottle(pos, experience);
    }

    /// A player ignited a creeper with an item.
    pub(in crate::game) fn native_creeper_ignite(&mut self, entity: u32, player: u128, item: &str) {
        self.fire_creeper_ignite(entity, player, item);
    }

    /// Lightning charged a creeper.
    pub(in crate::game) fn native_creeper_power(&mut self, entity: u32, lightning: [f64; 3]) {
        self.fire_creeper_power(entity, lightning);
    }

    /// A mob broke the door at `pos`.
    pub(in crate::game) fn native_entity_break_door(
        &mut self,
        entity: u32,
        kind: &str,
        pos: [i32; 3],
    ) {
        self.fire_entity_break_door(entity, kind, pos);
    }

    /// A mob changed a block at `pos`, after the new state was applied.
    pub(in crate::game) fn native_entity_change_block(
        &mut self,
        entity: u32,
        kind: &str,
        pos: [i32; 3],
        from: &str,
        to: &str,
    ) {
        self.fire_entity_change_block(entity, kind, pos, from, to);
    }

    /// A bee entered the hive at `pos` and was stored there.
    pub(in crate::game) fn native_entity_enter_block(
        &mut self,
        entity: u32,
        kind: &str,
        pos: [i32; 3],
        block: &str,
    ) {
        self.fire_entity_enter_block(entity, kind, pos, block);
    }

    /// A server player finished loading the world around them after joining, respawning or changing
    /// dimension. The guest's state is not swapped in. Server-side.
    pub(in crate::game) fn native_player_client_loaded_world(&mut self, player: u128, name: &str) {
        self.fire_player_client_loaded_world(player, name);
    }
    /// A server player released the use-item key, or a mod's `LivingRef::release_using_item` did,
    /// before the item finished being used. The player's state is swapped in.
    pub(in crate::game) fn native_player_stop_using_item(&mut self, player: u128, name: &str) {
        self.fire_player_stop_using_item(player, name);
    }
    /// A server player's authoritative recipe book flags changed.
    /// Typed identity keeps custom books separate from vanilla ordinals.
    pub(in crate::game) fn native_player_recipe_book_settings_change(
        &mut self,
        player: u128,
        name: &str,
        book: mod_api::RecipeBookIdentity,
        open: bool,
        filtering: bool,
    ) {
        self.fire_player_recipe_book_settings_change(player, name, book, open, filtering);
    }
    /// A server player released a drawn bow with `arrow` selected, by the use-item
    /// key or a mod's `LivingRef::release_using_item`. The player's state is swapped in.
    pub(in crate::game) fn native_player_ready_arrow(
        &mut self,
        player: u128,
        name: &str,
        arrow: &str,
    ) {
        self.fire_player_ready_arrow(player, name, arrow);
    }
    /// A server player selected a bundle item in `slot` at `index`. The guest's
    /// state is not swapped in during packet handling.
    pub(in crate::game) fn native_player_bundle_item_select(
        &mut self,
        player: u128,
        name: &str,
        slot: i32,
        index: i32,
    ) {
        self.fire_player_bundle_item_select(player, name, slot, index);
    }
    /// A server player stopped digging `pos` before the block broke, after
    /// the server cleared the dig and sent the block back to the client.
    /// The player's state is not swapped in.
    pub(in crate::game) fn native_block_damage_abort(
        &mut self,
        player: u128,
        name: &str,
        pos: [i32; 3],
    ) {
        self.fire_block_damage_abort(player, name, pos);
    }
    /// A hopper at `pos` began an item transfer attempt. This runs after its
    /// cooldown and enabled checks, before pushing or pulling any items.
    /// Server-side, including the single-player server.
    pub(in crate::game) fn native_prepare_hopper_transfer(&mut self, pos: [i32; 3]) {
        self.fire_prepare_hopper_transfer(pos);
    }
    /// A hopper is about to move one item between containers, a composter's
    /// bone meal included. Set `cancel` to leave it in its source slot. A chest
    /// boat or minecart is reported at the block it is in.
    pub(in crate::game) fn native_inventory_move_item(
        &self,
        source: [i32; 3],
        destination: [i32; 3],
        item: &str,
        cancel: &mut bool,
    ) {
        self.fire_inventory_move_item(source, destination, item, cancel);
    }
    /// A hopper selected a container while searching for items to push or
    /// pull. Exactly one of `container` and `entity` identifies the target.
    pub(in crate::game) fn native_hopper_inventory_search(
        &mut self,
        hopper: [i32; 3],
        container: Option<[i32; 3]>,
        entity: Option<u32>,
    ) {
        self.fire_hopper_inventory_search(hopper, container, entity);
    }
    /// A vault at `pos` is about to eject a loot item.
    pub(in crate::game) fn native_vault_loot(&mut self, pos: [i32; 3], item: &str) {
        self.fire_vault_loot(pos, item);
    }
    /// A timed world-border size change finished on the server, after its
    /// final size was applied. Server-side, including the single-player
    /// server.
    pub(in crate::game) fn native_world_border_bounds_change_finish(&mut self) {
        self.fire_world_border_bounds_change_finish();
    }

    /// A server player launched a projectile item, after it was created.
    /// `item` is the projectile's held item.
    pub(in crate::game) fn native_player_launch_projectile(
        &mut self,
        player: u128,
        name: &str,
        item: &str,
    ) {
        self.fire_player_launch_projectile(player, name, item);
    }
    /// A server explosion is about to begin at `center`, with `radius` (Bukkit's
    /// `ExplosionPrimeEvent`). This is listen-only: the explosion proceeds as
    /// usual. Server-side, including the single-player server.
    pub(in crate::game) fn native_explosion_prime(&mut self, center: [f64; 3], radius: f32) {
        self.fire_explosion_prime(center, radius);
    }
    /// A dropped item entity reached its 6000-tick lifetime and is about to be
    /// removed (Bukkit's `ItemDespawnEvent`).
    pub(in crate::game) fn native_item_despawn(
        &mut self,
        entity: u32,
        item: &str,
        count: i32,
        pos: [f64; 3],
    ) {
        self.fire_item_despawn(entity, item, count, pos);
    }
    /// A mob is about to drop `count` of `item` at `pos` (Bukkit's
    /// `EntityDropItemEvent`).
    pub(in crate::game) fn native_entity_drop_item(
        &mut self,
        entity: u32,
        item: &str,
        count: i32,
        pos: [f64; 3],
    ) {
        self.fire_entity_drop_item(entity, item, count, pos);
    }
    /// A leashed mob's leash was removed, before any lead drop is handled
    /// (Bukkit's `EntityUnleashEvent`).
    pub(in crate::game) fn native_entity_unleash(&mut self, entity: u32, kind: &str) {
        self.fire_entity_unleash(entity, kind);
    }
    /// A vehicle is about to take damage from a player's attack. `kind` is
    /// `boat` or the minecart type; mods may change `damage` or set `cancel`
    /// to leave its damage and wobble unchanged. The attack itself still
    /// completes. Server-side.
    pub(in crate::game) fn native_vehicle_damage(
        &mut self,
        kind: &str,
        damage: &mut f32,
        cancel: &mut bool,
    ) {
        self.fire_vehicle_damage(kind, damage, cancel);
    }
    /// A boat or minecart was created at `pos`, after it joined the level.
    /// `kind` is the vehicle type. Server-side.
    pub(in crate::game) fn native_vehicle_create(&mut self, kind: &str, pos: [f64; 3]) {
        self.fire_vehicle_create(kind, pos);
    }
    /// A boat or minecart is about to be destroyed at `pos`. TNT minecarts
    /// that prime instead of breaking are not heard. Server-side.
    pub(in crate::game) fn native_vehicle_destroy(&mut self, kind: &str, pos: [f64; 3]) {
        self.fire_vehicle_destroy(kind, pos);
    }
    /// A guest sent the server's current `PlayerInput` flags, after they were applied to the hub. The guest's state is swapped in. Server-side.
    pub(in crate::game) fn native_player_input(&mut self, player: u128, name: &str, flags: i32) {
        self.fire_player_input(player, name, flags);
    }
    /// A guest's arm swing was handled by the server. `hand` is `mainhand`. Server-side.
    pub(in crate::game) fn native_player_arm_swing(
        &mut self,
        player: u128,
        name: &str,
        hand: &str,
    ) {
        self.fire_player_arm_swing(player, name, hand);
    }
    /// A guest's raw `UseItem` packet reached the server, with the held item's id. Server-side.
    pub(in crate::game) fn native_player_air_right_click(
        &mut self,
        call: mod_api::__private::PlayerAirRightClickCall<'_>,
    ) {
        self.fire_player_air_right_click(call);
    }
    /// A guest's accepted movement made the server jump them from the ground. Server-side.
    pub(in crate::game) fn native_player_jump(&mut self, player: u128, name: &str) {
        self.fire_player_jump(player, name);
    }
    /// A network or fake guest was kicked, after the hub recorded the rendered `reason`. The guest's state is
    /// swapped in unless they were already removed in the same poll.
    pub(in crate::game) fn native_player_kicked(&mut self, player: u128, name: &str, reason: &str) {
        self.fire_player_kicked(player, name, reason);
    }
    /// A server player's experience level changed, after the new level was applied.
    pub(in crate::game) fn native_player_level_change(
        &mut self,
        player: u128,
        name: &str,
        from: i32,
        to: i32,
    ) {
        self.fire_player_level_change(player, name, from, to);
    }
    /// A click in a menu a mod opened (`open_menu`), which moved
    /// nothing: the menu's `slot` (its own first, then the player's
    /// inventory, `native_menu_inventory_slot`; -999 outside), the `button`
    /// and the click's `mode` (`ClickType`'s id) of the player `uuid`.
    /// No player's state is swapped in: the menu helpers take the player's
    /// UUID.
    pub(in crate::game) fn native_menu_clicked(
        &mut self,
        uuid: u128,
        window: i32,
        slot: i32,
        button: i32,
        mode: i32,
    ) {
        self.fire_menu_clicked(uuid, window, slot, button, mode);
    }
    /// A menu a mod opened closed: the player closed it, the server or a mod
    /// opened another, or the player left.
    pub(in crate::game) fn native_menu_closed(&mut self, uuid: u128, window: i32) {
        self.fire_menu_closed(uuid, window);
    }
}
