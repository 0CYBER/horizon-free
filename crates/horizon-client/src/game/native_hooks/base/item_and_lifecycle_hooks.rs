impl Game<'_> {
    /// `Item.appendHoverText`: an item's own lines in its tooltip, after its
    /// name and before its components' (enchantments, lore, attributes). Add
    /// lines to `lines`, which arrives empty, each with a colour as `rgba` packs
    /// it (`u32::MAX` keeps the text's own); `Text::legacy` reads `§` codes.
    /// The stack has its components (`stack.data()`). Asked each frame the
    /// tooltip shows, never for one the stack hides or a crossbow's loaded
    /// projectile.
    pub(in crate::game) fn native_tooltip(&self, stack: &ItemStack, lines: &mut Vec<(Text, u32)>) {
        self.fire_tooltip(stack, lines);
    }
    /// Client-side image component for this stack's tooltip. Answer its width/height
    /// in GUI pixels; finite positive dimensions reserve space after text and any
    /// vanilla bundle component. None keeps the vanilla tooltip unchanged.
    pub(in crate::game) fn native_tooltip_component(
        &self,
        stack: &ItemStack,
        size: &mut Option<[f32; 2]>,
    ) {
        self.fire_tooltip_component(stack, size);
    }
    /// Render the measured component at origin, inside the tooltip background.
    /// Stack is the component's data. Use native_sprite/native_fill/native_text;
    /// size is the measurement returned by native_tooltip_component this frame.
    pub(in crate::game) fn native_tooltip_component_draw(
        &self,
        stack: &ItemStack,
        draw: &mut HudBatch,
        origin: [f32; 2],
        size: [f32; 2],
    ) {
        self.fire_tooltip_component_draw(stack, draw, origin, size);
    }

    /// The small bar `GuiGraphicsExtractor.itemDecorations` draws under an
    /// item, wherever the game shows one: `bar` arrives holding vanilla's value
    /// (the damage bar, or a bundle's fullness already applied) and may be
    /// replaced (width `0..=13`, colour `rgb`) or set to `None` to hide it.
    /// Asked each frame a stack is drawn. Client-side.
    pub(in crate::game) fn native_item_bar(&self, stack: &ItemStack, bar: &mut Option<(i32, u32)>) {
        self.fire_item_bar(stack, bar);
    }
    /// Append an item's custom decorations after its default bar, cooldown and count.
    /// Coordinates are the icon's top-left in GUI units, as the batch takes them;
    /// no item translation is active.
    /// Runs wherever the shared item-decoration path is used (hotbar, menus, tooltips,
    /// and the other screens that draw item icons: advancements, beacon, stats, trading).
    pub(in crate::game) fn native_item_decorations(
        &self,
        stack: &ItemStack,
        x: f32,
        y: f32,
        draw: &mut HudBatch,
    ) {
        self.fire_item_decorations(stack, x, y, draw);
    }
    /// `ItemStack.useOn`: both logical sides answer after the block passed.
    /// Client reads and local effects cannot perform authoritative writes.
    pub(in crate::game) fn native_use_on(&mut self, call: mod_api::__private::UseOnCall<'_>) {
        self.fire_use_on(call);
    }
    /// `DispenserBlock.getDispenseMethod`: choose a behaviour for any item,
    /// including vanilla items, on the authoritative server (not droppers).
    /// The block the dispenser faces is asked first (`dispense_method`), and
    /// its answer keeps this part from being asked. Leave answer None for
    /// vanilla. Otherwise answer `(remainder, event)`:
    /// a remainder of None empties the slot, `Some(stack)` replaces it (the hook
    /// owns consumption: no extra item is removed afterwards). `event` is the
    /// level event the dispenser plays with its smoke: 1000 the click, 1001 the
    /// fail sound (`OptionalDispenseItemBehavior` without success), or 0 for
    /// nothing at all (`DispenseItemBehavior.NOOP`). To drop one normally,
    /// answer `(dispense_default(..), 1000)`.
    pub(in crate::game) fn native_dispense_item(
        &mut self,
        dimension: &str,
        pos: [i32; 3],
        facing: Direction,
        stack: &ItemStack,
        answer: &mut Option<mod_api::Dispensed>,
    ) {
        self.fire_dispense_item(dimension, pos, facing, stack, answer);
    }
    /// A player uses `call.stack` with this click's `call.hand`: in the air, or
    /// on a block once `native_use_on` let it through, where `Item.use`
    /// starts. Both sides return the full interaction result; Pass continues.
    /// Consume handles without swinging. Cooldown items are skipped.
    pub(in crate::game) fn native_use_item(&mut self, call: mod_api::__private::UseItemCall<'_>) {
        self.fire_use_item(call);
    }
    /// `Item.getUseDuration` of `stack`, in ticks: `duration` arrives with
    /// vanilla's (a consumable's time, 72000 for a shield, a spear, a bow,
    /// 0 for an item with no use over time). A mod's own item (outside
    /// `minecraft:`) with no `consumable`, `blocks_attacks` or kinetic
    /// weapon that answers above 0 is used over time on a right click, as an
    /// `Item.use` that calls `startUsingItem`, until it is let go or the time
    /// runs out (`native_living_entity_use_item_finish`). A consumable's time
    /// changes too, potions and the other vanilla items keep their own.
    /// Asked when a use starts, each tick a mod's item is in use, and each
    /// frame the hand draws one in use, on both sides. It has no user, as
    /// it is asked so often: answer from the stack alone.
    pub(in crate::game) fn native_use_duration(&self, stack: &ItemStack, duration: &mut i32) {
        self.fire_use_duration(stack, duration);
    }
    /// `Player.canEat` for held `stack` (None for an empty hand) for food and cake.
    /// Cake uses `can_always_eat = false`; `vanilla_can_eat` is vanilla's answer (creative,
    /// `can_always_eat`, or hungry). Answer `Some(false)` to refuse the food,
    /// `Some(true)` to let a full player eat; `can_eat` left `None` keeps
    /// `vanilla_can_eat`. Both sides (the client starts eating as the
    /// server does), so answer from the stack and the player alone.
    pub(in crate::game) fn native_can_eat(
        &self,
        stack: Option<&ItemStack>,
        vanilla_can_eat: bool,
        can_eat: &mut Option<bool>,
    ) {
        self.fire_can_eat(stack, vanilla_can_eat, can_eat);
    }
    /// `Player.canEat` for `player` and held `stack` (None for an empty hand) for food and cake:
    /// the additive sibling of `native_can_eat`, asked after it with its answer (or vanilla's)
    /// as `vanilla_can_eat`. Cake uses `can_always_eat = false`. Answer `Some(false)` to refuse
    /// the food, `Some(true)` to let a full player eat; `can_eat` left `None` keeps
    /// `vanilla_can_eat`. Both sides (the client starts eating as the server does), so answer
    /// from `player`, `stack`, and read-only host state alone.
    pub(in crate::game) fn native_can_eat_with_player(
        &self,
        player: PlayerRef,
        stack: Option<&ItemStack>,
        vanilla_can_eat: bool,
        can_eat: &mut Option<bool>,
    ) {
        self.fire_can_eat_with_player(player, stack, vanilla_can_eat, can_eat);
    }
    /// NeoForge's `LivingEntityUseItemEvent.Start`: `entity` starts using
    /// `stack` in `hand` (`LivingEntity.startUsingItem`), for `duration`
    /// ticks (`native_use_duration`'s answer). `entity` is a mob's
    /// `Entity.getId`, None for a player (`native_acting_player` says who);
    /// a mob fires it only for `LivingRef::start_using_item`. Change `duration` (consumables, potions,
    /// spyglasses and mods' items count to it; below 0 refuses the use, and
    /// 0 runs it out on its first tick, as `native_living_entity_use_item_tick`
    /// running it out, unless the item's own is 0 already), or set
    /// `canceled` and the use doesn't start. Both sides, as
    /// vanilla's: on the server for every player of the world, and on a
    /// server's client for the uses it predicts. Answer the same on both,
    /// and change the world only on the server (`native_window` is false
    /// there), not on a server's client.
    pub(in crate::game) fn native_living_entity_use_item_start(
        &mut self,
        stack: &ItemStack,
        entity: Option<i32>,
        hand: Hand,
        duration: &mut i32,
        canceled: &mut bool,
    ) {
        self.fire_living_entity_use_item_start(stack, entity, hand, duration, canceled);
    }
    /// NeoForge's `LivingEntityUseItemEvent.Finish`: `entity`'s use of
    /// `stack` in `hand` ran its time (`LivingEntity.completeUsingItem`),
    /// `duration` the ticks left, always 0. `entity` is as in
    /// `native_living_entity_use_item_start`. `result` arrives with what
    /// `finishUsingItem` left in the hand (the bowl of a stew, none for the
    /// last apple; a mod's own item is kept) and may be replaced. Fired for
    /// consumables, potions, spyglasses and mods' items. Both sides (a server's client sees its prediction);
    /// on the server for every player of the world (the helpers read the acting one).
    pub(in crate::game) fn native_living_entity_use_item_finish(
        &mut self,
        stack: &ItemStack,
        entity: Option<i32>,
        hand: Hand,
        duration: i32,
        result: &mut Option<ItemStack>,
    ) {
        self.fire_living_entity_use_item_finish(stack, entity, hand, duration, result);
    }
    /// NeoForge's `LivingEntityUseItemEvent.Tick`: each tick `entity` uses
    /// `stack` in `hand`, where `LivingEntity.updatingUsingItem` starts,
    /// `duration` the ticks left. `entity` is as in
    /// `native_living_entity_use_item_start`. Change `duration` to move the
    /// end (consumables, potions, spyglasses and mods' items count to it,
    /// and so do a client's eating crumbs and first person pose, as the
    /// started duration of `native_living_entity_use_item_start` does). A
    /// cancel sets it to -1. Once a mod set it, the use goes on
    /// only while it is above 0: at 0 or less, by a cancel or set, the
    /// item's tick is skipped and the server finishes the use
    /// (`completeUsingItem`: `finishUsingItem`, the food eaten,
    /// `native_living_entity_use_item_finish`), while an item used on
    /// release (a crossbow) stays frozen until let go. NeoForge's javadoc
    /// says a cancel stops the use, but its code finishes it; this follows
    /// the code. On a server's client a run-out use stays in use, frozen,
    /// so letting go still tells the server. Both sides, as vanilla's
    /// `updatingUsingItem`: answer the same on both, and change the world
    /// only on the server (`native_window` is false there), not on a
    /// server's client. Runs every tick of every use:
    /// check the item first.
    pub(in crate::game) fn native_living_entity_use_item_tick(
        &mut self,
        stack: &ItemStack,
        entity: Option<i32>,
        hand: Hand,
        duration: &mut i32,
        canceled: &mut bool,
    ) {
        self.fire_living_entity_use_item_tick(stack, entity, hand, duration, canceled);
    }
    /// `Item.onUseTick` of `stack`, used by `entity` with `remaining` ticks
    /// left, always above 0: what a mod's own item does each tick it is used
    /// (cook, charge, drain). It comes where `ItemStack.onUseTick` calls the
    /// item, once `native_living_entity_use_item_tick` let the use go on:
    /// after a consumable's crumbs, for consumables, shields and mods' items
    /// (vanilla's other items do their own, and a kinetic weapon has none on
    /// the server). Both sides, as `native_living_entity_use_item_tick`:
    /// change the world only where this `Game` runs the world, not on a
    /// server's client. Runs every tick of every use: check the item first.
    pub(in crate::game) fn native_on_use_tick(
        &mut self,
        stack: &ItemStack,
        entity: Option<i32>,
        remaining: i32,
    ) {
        self.fire_on_use_tick(stack, entity, remaining);
    }
    /// NeoForge's `LivingEntityUseItemEvent.Stop`: `entity` lets go of
    /// `stack` in `hand` before its use ran its time
    /// (`LivingEntity.releaseUsingItem`: the use button let go, a screen
    /// opened), `duration` the ticks left. Set `canceled` to skip the item's
    /// release (a bow doesn't shoot, a spyglass makes no sound,
    /// `native_release_using` isn't called); the use stops anyway. Not when
    /// the hand changed item, which stops the use without a release. Both
    /// sides, as `native_living_entity_use_item_tick`.
    pub(in crate::game) fn native_living_entity_use_item_stop(
        &mut self,
        stack: &ItemStack,
        entity: Option<i32>,
        hand: Hand,
        duration: i32,
        canceled: &mut bool,
    ) {
        self.fire_living_entity_use_item_stop(stack, entity, hand, duration, canceled);
    }
    /// NeoForge's `ArrowLooseEvent`: the player releases a bow `stack` with
    /// `has_ammo` and `charge` ticks held. Change `charge` or set `canceled`
    /// to prevent the shot; negative charge also prevents it. Unlike
    /// `native_living_entity_use_item_stop`, this does not skip the whole item
    /// release; `native_entity_shoot_bow` reports a spawned arrow afterward
    /// with read-only force. Fires on the Game running the bow release, including
    /// LAN guests; a remote client's own release path is not covered. Crossbows
    /// are not covered; `native_arrow_nock` is the bow's start.
    pub(in crate::game) fn native_arrow_loose(
        &mut self,
        stack: &ItemStack,
        has_ammo: bool,
        charge: &mut i32,
        canceled: &mut bool,
    ) {
        self.fire_arrow_loose(stack, has_ammo, charge, canceled);
    }
    /// NeoForge's `CriticalHitEvent`: a player's melee hit on a living
    /// `target_kind` (`minecraft:zombie`, `minecraft:armor_stand`) that deals
    /// damage, where `Player.attack` decides whether it is critical.
    /// `vanilla_critical` is vanilla's answer; `critical` starts as it and may
    /// be forced or denied (as in vanilla a critical hit prevents the sweep, so
    /// a forced crit loses it; a denied crit loses the crit sound and
    /// particles); `damage_multiplier` starts at 1.5 for vanilla's critical and
    /// 1.0 otherwise, and scales the damage only while `critical` ends true. Not fired for a
    /// target that is no living entity (a dragon part) or when the hit does
    /// no damage. Server only, before `native_critical_hit_v2`.
    pub(in crate::game) fn native_critical_hit(
        &mut self,
        target_kind: &str,
        vanilla_critical: bool,
        critical: &mut bool,
        damage_multiplier: &mut f32,
    ) {
        self.fire_critical_hit(target_kind, vanilla_critical, critical, damage_multiplier);
    }
    /// `Item.releaseUsing` of `stack`: `entity` let it go with `time_left`
    /// ticks of its `native_use_duration` left, so it was held for
    /// `duration - time_left` (a bow-like item shoots by that charge). Set
    /// `used` as vanilla's return, and the stack's use cooldown starts
    /// (`ItemStack.releaseUsing`). After the vanilla item's own release, once
    /// `native_living_entity_use_item_stop` let it through. Both sides, as
    /// vanilla's: change the world only where this `Game` runs the world,
    /// not on a server's client.
    pub(in crate::game) fn native_release_using(
        &mut self,
        stack: &ItemStack,
        entity: Option<i32>,
        time_left: i32,
        used: &mut bool,
    ) {
        self.fire_release_using(stack, entity, time_left, used);
    }
    /// NeoForge's `IItemExtension.onStopUsing`: `entity` (`None` for a
    /// player) stopped using `stack` in `hand` with `time_left` ticks
    /// remaining (`0` when the use finished naturally). Fires once per
    /// stop on both sides after the use state is cleared.
    pub(in crate::game) fn native_on_stop_using(
        &mut self,
        stack: &ItemStack,
        entity: Option<i32>,
        hand: Hand,
        time_left: i32,
    ) {
        self.fire_on_stop_using(stack, entity, hand, time_left);
    }
    /// A player breaks the block `state` at `pos`, once the game allowed it
    /// (the held item can break blocks, the debug stick didn't take the
    /// click): where `ServerPlayerGameMode.destroyBlock` starts. Set
    /// `canceled` to keep the block: nothing is destroyed or dropped, and a
    /// guest sees it back. Server-side, for every player of the world (the
    /// helpers read the acting one).
    pub(in crate::game) fn native_break_block(
        &mut self,
        pos: [i32; 3],
        state: BlockStateId,
        canceled: &mut bool,
        exp_to_drop: &mut Option<u32>,
    ) {
        self.prepare_part_break_experience(pos, state, exp_to_drop);
        let initial = *exp_to_drop;
        self.fire_break_block(pos, state, canceled, exp_to_drop);
        *exp_to_drop = exp_to_drop.or(initial);
    }
    /// `break_block` listeners only, for `PlayerRef::break_canceled`: skips
    /// `prepare_part_break_experience` so a veto ask neither fires scoped `exp_drop`
    /// listeners nor advances `level.world.random` on uniform/spawner XP blocks.
    pub(in crate::game) fn native_break_block_veto(
        &mut self,
        pos: [i32; 3],
        state: BlockStateId,
        canceled: &mut bool,
    ) {
        let mut exp_to_drop = None;
        self.fire_break_block(pos, state, canceled, &mut exp_to_drop);
    }
    /// A player right clicks a block (NeoForge's
    /// `PlayerInteractEvent.RightClickBlock`): once per hand, where
    /// `useItemOn` starts, on the clicking client and on the server (`click`
    /// says which, with the block, the hit, the hand and its stack, and the
    /// player). Before the block's own use (a chest, a door, a lever) and the
    /// item's (`Item.useOn`, `native_use_on`).
    ///
    /// `use_block`: False skips; True overrides sneak; Default skips when sneaking with either hand full (the both-stacks sneak-bypass exception remains open in arismoko/horizon#2934). `use_item`: False skips; True forces
    /// even an empty hand or cooldown; Default requires a held stack off cooldown. Empty hands reach
    /// ItemAfterBlock with no stack, but no item Part. Adventure restrictions still apply; block consumption ends the click. Cancelling
    /// skips both and answers `cancellation_result` in their place:
    /// `Pass` (the default) goes on to the item's own use (`Item.use`) and
    /// then the other hand, `Fail` ends the click, and `Success`,
    /// `SuccessServer` or `Consume` end it as used, with the swing they name.
    /// A mod that keeps players out of land cancels with `Fail`.
    pub(in crate::game) fn native_right_click_block(
        &mut self,
        click: &BlockClick<'_>,
        use_block: &mut TriState,
        use_item: &mut TriState,
        cancellation_result: &mut mod_api::InteractionResult,
        canceled: &mut bool,
    ) {
        self.fire_right_click_block(click, use_block, use_item, cancellation_result, canceled);
    }
    /// A player fills (`stack` an empty bucket) or empties a bucket at `pos`:
    /// `BucketItem.use`, where it asks `Level.mayInteract`. Set `canceled`
    /// and the bucket does nothing. Server-side, for every player of the
    /// world (`native_acting_player` says who).
    pub(in crate::game) fn native_fill_bucket(
        &mut self,
        stack: &ItemStack,
        pos: [i32; 3],
        canceled: &mut bool,
    ) {
        self.fire_fill_bucket(stack, pos, canceled);
    }
    /// A player attacks the entity `entity` (`Entity.getId`) of type `kind`
    /// (`minecraft:item_frame`, `minecraft:cow`, `minecraft:player`) standing
    /// at `pos`: `ServerGamePacketListenerImpl.handleInteract`'s attack, once
    /// in reach, where `Player.attack` starts. The swing has not begun, so the
    /// attacking player's attack strength is still the charge the blow uses
    /// (vanilla reads it at the start of `Player.attack`; the swing resets it
    /// afterwards). Set `canceled` and the blow does nothing (no damage, no
    /// knockback, the frame keeps its item). Server-side, for every player of
    /// the world (`native_acting_player` says who).
    pub(in crate::game) fn native_attack_entity(
        &mut self,
        dimension: &str,
        entity: i32,
        kind: &str,
        pos: [f64; 3],
        canceled: &mut bool,
    ) {
        self.fire_attack_entity(dimension, entity, kind, pos, canceled);
    }
    /// `dimension`'s level opened on the server (NeoForge's `LevelEvent.Load`,
    /// posted in `MinecraftServer.createLevels`): before any of its chunks
    /// (`native_chunk_load`), so a mod sets up what it keeps for the level
    /// here. The level the world opens in comes before `WorldOpenReady`; the
    /// others open when someone first goes there (a player, a portal, an
    /// `execute in` command), with the level in place. Once for each open:
    /// `native_level_unload` follows. Server-side.
    pub(in crate::game) fn native_level_load(&mut self, dimension: &str) {
        self.fire_level_load(dimension);
    }
    /// `dimension`'s level closed (NeoForge's `LevelEvent.Unload`, posted after
    /// `level.close()` in `MinecraftServer.stopServer`), after its last save:
    /// drop what the mod kept for it. Only extra levels close for idleness,
    /// after 300 idle ticks, their save and their chunks' unloads;
    /// every level still open closes when the server stops, before
    /// `WorldCloseFinal`, and when its open or its loop fails, before
    /// `WorldOpenFailed` or `WorldCloseFailed`. Once for each
    /// `native_level_load`. Don't read its blocks. Server-side.
    pub(in crate::game) fn native_level_unload(&mut self, dimension: &str) {
        self.fire_level_unload(dimension);
    }
    /// The Overworld, the Nether and the End were regenerated by a mod's `RuntimeLevels::reset_vanilla`, after their terrain was removed, with the new seed already in effect; they open from it the next time somebody enters them. `native_level_unload` fired for each of them that was open before, and `native_level_load` fires for each that opens again. Server-side.
    pub(in crate::game) fn native_levels_reset(&mut self) {
        self.fire_levels_reset();
    }
    /// The server's difficulty changed, from `from` to `to` (`peaceful`,
    /// `easy`, `normal`, `hard`; NeoForge's `DifficultyChangeEvent`). It is
    /// vanilla's `MinecraftServer.setDifficulty`, which `/difficulty`, a
    /// dedicated server's management and a test environment's difficulty all
    /// go through, and it is told only when the difficulty is another one. It
    /// only hears: the change has already happened. Server-side.
    pub(in crate::game) fn native_difficulty_changed(&mut self, from: &str, to: &str) {
        self.fire_difficulty_changed(from, to);
    }
    /// Chunk `chunk` (`[x, z]`, in chunks) of `dimension` came into the world
    /// (NeoForge's `ChunkEvent.Load`): `new` when it was just generated, false
    /// when read from the save. A flat world's chunk that leaves before it's
    /// first lit isn't saved, so it's generated, and new, again; one generated
    /// as the players left is new when it next comes, unless the server
    /// restarts first, or the level closes for being empty, which drops its
    /// memory of what never saved. Its blocks and block entities are there,
    /// but its saved entities join afterwards and its light may not be ready:
    /// change the world from a later tick. The chunks around the spawn come
    /// before `WorldOpenReady`. Not told of a chunk a client receives.
    /// Server-side.
    pub(in crate::game) fn native_chunk_load(
        &mut self,
        dimension: &str,
        chunk: [i32; 2],
        new: bool,
    ) {
        self.fire_chunk_load(dimension, chunk, new);
    }
    /// `player` (`name`) joined the game (NeoForge's
    /// `PlayerLoggedInEvent`): placed in the world and listed in
    /// `host.players().server_players()`, so `PlayerRef::send_payload` can reach them.
    /// Once a join, with no player's state swapped in. Server-side.
    pub(in crate::game) fn native_player_logged_in(&mut self, player: u128, name: &str) {
        self.fire_player_logged_in(player, name);
    }
    /// `player` (`name`) left the game (NeoForge's `PlayerLoggedOutEvent`), by
    /// any path: a lost connection, a kick, the server stopping or failing.
    /// Once for each player `native_player_logged_in` told of, and also for a
    /// kicked fake without a preceding login. Silent `remove_fake` sends no logout.
    /// They've already
    /// left `native_server_players`, except when the server stops, which tells
    /// before it saves, with them still listed and able to get a last message.
    /// Server-side.
    pub(in crate::game) fn native_player_logged_out(&mut self, player: u128, name: &str) {
        self.fire_player_logged_out(player, name);
    }
    /// `PlayerRespawnPositionEvent`: where `player` respawns, once the server found it. The
    /// `original_*` arguments are that point; the mods may change `level`, `position`, `yaw`,
    /// `pitch` and `copy_original_spawn_position` (`game/world/respawn_position.rs` applies them).
    pub(in crate::game) fn native_player_respawn_position(
        &mut self,
        call: mod_api::__private::PlayerRespawnPositionCall<'_>,
    ) {
        self.fire_player_respawn_position(call);
    }
    /// `player` (`name`) respawned (NeoForge's `PlayerRespawnEvent`): at the
    /// end of `PlayerList.respawn`, once they are placed and their health,
    /// food and experience reset, with their state swapped in. Once for each
    /// death that ends in a respawn, on a server; not for the End-exit one.
    pub(in crate::game) fn native_player_respawned(&mut self, player: u128, name: &str) {
        self.fire_player_respawned(player, name);
    }
    /// A player was saved to the world's store (NeoForge's
    /// `PlayerEvent.SaveToFile`, `PlayerList.save`): when they leave or the
    /// world closes, when a dedicated or integrated server saves its guests,
    /// and for an integrated server's owner when the world saves them.
    /// Once for each save. `directory`
    /// is the world's player directory (`players/data`): write your own file
    /// there, named `<uuid>.<suffix>`, never the player's `.dat`. The player
    /// may be leaving, so no player's state is swapped in. Not cancellable.
    /// Autosave snapshots are written asynchronously: this notification runs
    /// on a later server tick after a successful write, possibly after WorldSaved.
    /// Live state may have advanced beyond the saved snapshot; a process exit
    /// before completions are drained can prevent notification delivery.
    pub(in crate::game) fn native_player_save_to_file(
        &mut self,
        player: u128,
        name: &str,
        directory: &std::path::Path,
    ) {
        self.fire_player_save_to_file(player, name, directory);
    }
    /// A player was loaded from the world's save (NeoForge's
    /// `PlayerEvent.LoadFromFile`, `PlayerList.loadPlayerData`): their `.dat`
    /// has been read and applied, and they are not placed in a level yet.
    /// `directory` is the world's player directory (`players/data`): a mod
    /// reads its own file there, named `<uuid>.<suffix>` as
    /// `getPlayerFile(suffix)` names it. Heard once for each join, for the
    /// owner of an integrated server as for anyone else, on a server, with no
    /// player's state swapped in. Not cancellable.
    pub(in crate::game) fn native_player_load_from_file(
        &mut self,
        player: u128,
        name: &str,
        directory: &std::path::Path,
    ) {
        self.fire_player_load_from_file(player, name, directory);
    }
    /// A player's data was copied to their new player (NeoForge's
    /// `PlayerEvent.Clone`, from `ServerPlayer.restoreFrom`): `was_death` is
    /// true after a death, false when they left the End after the credits
    /// (`respawn` with `keepAllPlayerData`). `original` reads the old player's
    /// complete data until this hook returns; `player` names the replacement.
    /// Heard before the new player is placed, on a server. Not cancellable.
    pub(in crate::game) fn native_player_clone(
        &mut self,
        player: u128,
        name: &str,
        was_death: bool,
        original: mod_api::OriginalPlayerRef,
    ) {
        self.fire_player_clone(player, name, was_death, original);
    }
    /// The number of players with the mod container at `pos` of `dimension`
    /// open went from `previous` to `viewers` (vanilla's
    /// `ContainerOpenersCounter`, as a barrel keeps it): 0 to more than 0 is
    /// `onOpen`, back to 0 is `onClose`, any change `openerCountChanged`, so a
    /// block can show itself open while `viewers` is not 0. Counted every
    /// tick from the players' open menus, so a player who leaves without
    /// closing (a lost connection, death, another dimension, out of reach, the
    /// block gone) is heard too (`recheckOpeners`). Once for each change, with
    /// no player's state swapped in. Server-side.
    pub(in crate::game) fn native_mod_container_viewers(
        &mut self,
        dimension: &str,
        pos: [i32; 3],
        viewers: u32,
        previous: u32,
    ) {
        self.fire_mod_container_viewers(dimension, pos, viewers, previous);
    }
    /// `player` (`name`) opened a menu (NeoForge's `PlayerContainerEvent.Open`,
    /// posted when `ServerPlayer.openMenu` sets the new `containerMenu`): any
    /// menu, vanilla or a mod's. `menu` is the menu type's name
    /// (`minecraft:generic_9x3`, `minecraft:furnace`, `minecraft:merchant`,
    /// `minecraft:crafting`, `minecraft:lectern`, a mod's own), `pos` the
    /// block it is of in `dimension` (none for a trade, a vehicle's, a mod's
    /// native menu or a mount's inventory, which has no menu type in vanilla
    /// and is told as `horizon:mount_inventory`). The player's own inventory
    /// is not one, nor is failed construction. Heard synchronously after construction, the open packet
    /// is queued and full contents sent, with the new menu already current.
    /// Replacing a menu follows its close; even inside one tick, open precedes
    /// `native_player_container_close`. The player's state is swapped in. Server-side.
    pub(in crate::game) fn native_player_container_open(
        &mut self,
        player: u128,
        name: &str,
        dimension: &str,
        menu: &str,
        pos: Option<[i32; 3]>,
    ) {
        self.fire_player_container_open(player, name, dimension, menu, pos);
    }
    /// `player` (`name`) closed the menu `native_player_container_open` told
    /// of (NeoForge's `PlayerContainerEvent.Close`, posted in
    /// `ServerPlayer.doCloseContainer` after the menu's `removed`): they
    /// closed it, walked out of reach, died, changed level, or another menu
    /// opened. A player who leaves closes it before `native_player_logged_out`
    /// (vanilla posts nothing for a disconnect; Horizon does, so each open has
    /// its close). Once for each open; not told when the server stops. The
    /// menu's items are where it left them: the block's, and the cursor stack
    /// back in the inventory. State swapped in, when the player has a body.
    /// Server-side.
    pub(in crate::game) fn native_player_container_close(
        &mut self,
        player: u128,
        name: &str,
        dimension: &str,
        menu: &str,
        pos: Option<[i32; 3]>,
    ) {
        self.fire_player_container_close(player, name, dimension, menu, pos);
    }
    /// A client started tracking an entity (NeoForge's
    /// `PlayerEvent.StartTracking`, posted at the end of
    /// `ServerEntity.addPairing`): `player` (`name`) is now sent `entity`
    /// (its ID, `uuid` its UUID, `kind` its type, `minecraft:zombie`) and its
    /// changes. It comes into range, its client's chunks reach it, or it is
    /// put in the level; another player is an entity too, and a player never
    /// tracks their own. A mod sends the player what they need to show it
    /// (`PlayerRef::send_payload`). The entity is as it was last tick: it
    /// may be gone by now. Heard after the tick's players and entities have
    /// moved, in order, with no player's state swapped in. Server-side.
    pub(in crate::game) fn native_player_start_tracking(
        &mut self,
        player: u128,
        name: &str,
        entity: u32,
        uuid: u128,
        kind: &str,
    ) {
        self.fire_player_start_tracking(player, name, entity, uuid, kind);
    }
    /// A client stopped tracking an entity (NeoForge's
    /// `PlayerEvent.StopTracking`, posted at the end of
    /// `ServerEntity.removePairing`): it went out of range, left the level or
    /// died, or `player` (`name`) left, changed level or respawned, which
    /// stops everything they tracked. `entity`, `uuid` and `kind` are as
    /// `native_player_start_tracking` told. Once for each start, a leaving
    /// player's after `native_player_logged_out`. The entity is not
    /// necessarily still there, and a player who left is gone: no player's
    /// state is swapped in. Server-side.
    pub(in crate::game) fn native_player_stop_tracking(
        &mut self,
        player: u128,
        name: &str,
        entity: u32,
        uuid: u128,
        kind: &str,
    ) {
        self.fire_player_stop_tracking(player, name, entity, uuid, kind);
    }
    /// Whether a mod listens to `native_living_equipment_change` for mobs and
    /// connected players: a mod that hooks it hooks this one too and sets
    /// `listened` (HEAD, `*listened = true`). Without it the game does not read
    /// their equipment each tick and only armor stands are told. A mob or player
    /// counts from empty once it is set. Asked once a tick. Server-side.
    pub(in crate::game) fn native_living_equipment_listened(&mut self, listened: &mut bool) {
        self.fire_living_equipment_listened(listened);
    }
    /// A mob's, an armor stand's or a connected player's equipment slot took a
    /// different stack (NeoForge's `LivingEquipmentChangeEvent`,
    /// `LivingEntity.collectEquipmentChanges`): `entity` its ID, `kind` its type
    /// (`minecraft:player` for a player), `slot` the `EquipmentSlot`, `from` what
    /// the slot held when last heard and `to` what it holds now. Once per changed
    /// slot, after the mobs' tick; one new to the level counts from empty. A
    /// player's `mainhand` is the selected hotbar slot; their `body` and `saddle`
    /// are never told. The world host's own player is heard by `native_on_equip`.
    /// It only hears. Server-side.
    pub(in crate::game) fn native_living_equipment_change(
        &mut self,
        entity: u32,
        kind: &str,
        slot: &str,
        from: Option<&ItemStack>,
        to: Option<&ItemStack>,
    ) {
        self.fire_living_equipment_change(entity, kind, slot, from, to);
    }
    /// `player` died: where `ServerPlayer.die` starts, with the death
    /// message's key when the game knows it (`death.attack.lava`; none for a
    /// message it builds from the combat). It only hears. Server-side, for
    /// every player of the world, whether death messages are shown or not.
    pub(in crate::game) fn native_player_died(&mut self, player: u128, cause: Option<&str>) {
        self.fire_player_died(player, cause);
    }
    /// A new mob of `kind` joined `dimension` at `pos`: `natural` when the
    /// world's spawning made it, false when something else did (a breed, a
    /// raid, a spawner, a conversion, `/summon`, and the second mob of a
    /// jockey the world spawned). One call a mob: a `/summon` with passengers
    /// tells each. Not told of a mob loaded with its chunk, leaving a hive or
    /// changing level. It only hears; the mob is already among the game's
    /// mobs. Server-side.
    pub(in crate::game) fn native_mob_spawned(
        &mut self,
        dimension: &str,
        kind: &str,
        pos: [f64; 3],
        natural: bool,
    ) {
        if !mod_api::__private::listened(mod_api::HookId::MobSpawned) {
            return;
        }
        self.fire_mob_spawned(dimension, kind, pos, natural);
    }
    /// An entity leaves the server level `dimension` (NeoForge's
    /// `EntityLeaveLevelEvent`): vanilla's `onTrackingEnd`, when it is removed
    /// for any reason (picked up, merged, despawned, burnt, blown up, killed,
    /// taken by a hopper or a mob, gone through a portal) or its chunk unloads,
    /// a level closing with nobody in it included. Not for the entities still
    /// loaded when the server stops, as in vanilla. `entity` is its ID and
    /// `kind` its type (`minecraft:item`); it is no longer in the level's lists.
    /// `reason` is why it left (vanilla's `Entity.RemovalReason`): `Killed` or
    /// `Discarded` for a removal that ends it, `UnloadedToChunk` when its chunk
    /// unloaded and it was saved, `UnloadedWithPlayer` for one that went with a
    /// leaving player, and `ChangedDimension` for one that moved to another
    /// level. `stack` is the stack an item entity was carrying, when it was
    /// not empty. It only hears. It tells every kind `native_entity_join_level`
    /// does (`kind` is the type), each once, when the game next notices it gone
    /// (the tick or action that removed it). Check `kind`. Server-side.
    pub(in crate::game) fn native_entity_leave_level(
        &mut self,
        dimension: &str,
        entity: u32,
        kind: &str,
        reason: mod_api::LeaveReason,
        stack: Option<&ItemStack>,
    ) {
        self.fire_entity_leave_level(dimension, entity, kind, reason, stack);
    }
    /// An entity joins the server level `dimension` (NeoForge's
    /// `EntityJoinLevelEvent`): vanilla's `PersistentEntitySectionManager.addEntity`.
    /// `loaded_from_disk` is true for an entity coming back with its chunk,
    /// false for one added fresh (`addFreshEntity`: a drop, an orb, `/summon`,
    /// an arrival through a portal). `entity` is its ID and `kind` its type
    /// (`minecraft:item`). It is already in the level's lists, so helpers that
    /// take an entity ID find it. Set `canceled` to keep it out: it is taken
    /// back out as if never added, and a `/summon` of it fails. Tells every
    /// kind in the game's entity lists (items, orbs, mobs, boats, minecarts,
    /// armor stands, primed TNT, falling blocks, projectiles, rockets,
    /// tridents, end crystals, the dragon, cushions, paintings, item frames,
    /// displays, markers, interactions),
    /// once each, in the order they were created; check `kind`. A drop, an
    /// orb, a mob, a `/summon` and a chunk's entities are told at once, any
    /// other spawn between the tick's phases (it is checked after the blocks,
    /// the vehicles, the projectiles, the items and the mobs, and at the
    /// tick's end). A mod that cancels one of the others sees it removed
    /// before it ticks again. Server-side.
    pub(in crate::game) fn native_entity_join_level(
        &mut self,
        dimension: &str,
        entity: u32,
        kind: &str,
        pos: [f64; 3],
        loaded_from_disk: bool,
        canceled: &mut bool,
    ) {
        self.fire_entity_join_level(dimension, entity, kind, pos, loaded_from_disk, canceled);
    }
    /// An entity mounts or dismounts a vehicle (NeoForge's `EntityMountEvent`, posted from
    /// `Entity.startRiding` and `removeVehicle`): `entity` of type `kind` (`minecraft:player`,
    /// `minecraft:zombie`) in the server level `dimension`, getting on (`mounting`) or off the
    /// `vehicle` of type `vehicle_kind` (`minecraft:oak_boat`, `minecraft:minecart`,
    /// `minecraft:horse`, `minecraft:cushion`). Set `canceled` and it does not: a player stays
    /// where they were, a mob does not board, a `/ride` fails, and a rider whose dismount is
    /// canceled keeps riding, including during vehicle destruction. A removed
    /// boat or cart is no longer a valid handle. Explicit later dismounts notify
    /// again; resident riders also retry in entity-ticking chunks, while rejected
    /// passengers do not tick. Loading a save does not notify. Server-side.
    pub(in crate::game) fn native_entity_mount(
        &mut self,
        call: mod_api::__private::EntityMountCall<'_>,
    ) {
        self.fire_entity_mount(call);
    }
    /// Whether a mod listens to `native_entity_tick_pre` / `native_entity_tick_post` (HEAD,
    /// `*listened = true`). Without it no entity tick is told. Asked once per family per tick.
    pub(in crate::game) fn native_entity_tick_listened(&mut self, listened: &mut bool) {
        self.fire_entity_tick_listened(listened);
    }
    /// Entity `entity` of type `kind` is about to tick in `dimension` (`EntityTickEvent.Pre`).
    /// Setting `canceled` skips its tick (for a player, `ServerPlayer.tick` parts; `doTick`
    /// still runs) and suppresses `native_entity_tick_post`. Fires per family unless named via
    /// `entity_tick_each` / `entity_tick_each_entity` (minecarts, boats, general always per
    /// entity). Covers mobs, items, minecarts, boats, general, players, projectiles, and
    /// unsimulated entities. Server-side.
    pub(in crate::game) fn native_entity_tick_pre(
        &mut self,
        dimension: &str,
        entity: u32,
        kind: &str,
        canceled: &mut bool,
    ) {
        self.fire_entity_tick_pre(dimension, entity, kind, canceled);
    }
    /// Entity `entity` of type `kind` ticked in `dimension` (`EntityTickEvent.Post`), for each
    /// entity `native_entity_tick_pre` let through (including removed ones). Server-side.
    pub(in crate::game) fn native_entity_tick_post(
        &mut self,
        dimension: &str,
        entity: u32,
        kind: &str,
    ) {
        self.fire_entity_tick_post(dimension, entity, kind);
    }
    /// Whether the experience orb `into` takes the orb `from` in (vanilla's
    /// `ExperienceOrb.canMerge`): the same value, and ids a multiple of 40 apart. Asked
    /// for each pair whose boxes meet, when an orb spawns (`tryMergeToExisting`: `from` is
    /// 0, the new orb isn't an entity yet, and only `from_value` is known) and every 20
    /// ticks as an orb scans for neighbours (`scanForMerges`). `can_merge` holds vanilla's
    /// answer; change it either way. A merged orb counts as `count` orbs of `into`'s
    /// value, so forcing orbs of different values together drops points unless the mod
    /// raises `into`'s value with `set_experience_orb` in `native_experience_orb_merge`.
    /// Server-side.
    pub(in crate::game) fn native_experience_orb_can_merge(
        &mut self,
        dimension: &str,
        into: u32,
        from: u32,
        into_value: i32,
        from_value: i32,
        can_merge: &mut bool,
    ) {
        self.fire_experience_orb_can_merge(
            dimension, into, from, into_value, from_value, can_merge,
        );
    }
    /// The experience orb merge hook's entry point: its arguments are declared on the hook.
    pub(in crate::game) fn native_experience_orb_merge(
        &mut self,
        call: mod_api::__private::ExperienceOrbMergeCall<'_>,
    ) {
        self.fire_experience_orb_merge(call);
    }
    /// A totem of undying saved the server player `player` (`name`): their
    /// hurt would have killed them and the totem held in either hand fired
    /// (`LivingEntity.checkTotemDeathProtection`; Bukkit's
    /// `EntityResurrectEvent`), heard just before it is used up and its
    /// effects apply. Listen only: whether the totem saves is decided inside
    /// the health state machine, before a mod is asked, so a mod cannot veto
    /// it from here. The player's state is swapped in, so
    /// `native_acting_player`, `native_tell` and the item helpers reach them.
    /// Once for each totem, on a server; the host of a LAN world's totem is
    /// not heard.
    pub(in crate::game) fn native_player_totem(&mut self, player: u128, name: &str) {
        self.fire_player_totem(player, name);
    }
    /// The item `item` of the server player `player` (`name`) broke in `slot`
    /// (`mainhand`, `offhand`, `head`, `chest`, `legs`, `feet`, `body` or
    /// `saddle`): `LivingEntity.onEquippedItemBroken`, Bukkit's
    /// `PlayerItemBreakEvent`. Listen only; armour has a slot, not a hand.
    /// The player's state is swapped in. Once for each break, on a server; a
    /// creative player and the host of a LAN world are not heard.
    pub(in crate::game) fn native_player_destroy_item(
        &mut self,
        player: u128,
        name: &str,
        item: &str,
        slot: &str,
    ) {
        self.fire_player_destroy_item(player, name, item, slot);
    }
    /// `player`'s melee blow killed the mob `entity` of `kind` (other deaths
    /// aren't told yet). It only hears, after the blow landed. Server-side.
    pub(in crate::game) fn native_mob_killed(&mut self, player: u128, entity: u32, kind: &str) {
        self.fire_mob_killed(player, entity, kind);
    }
    /// A block broke or a mob died, and `drops` are the items about to drop, in
    /// the order they drop: what the loot tables rolled (after
    /// `native_loot_table_load`'s changes), and for a mob what it wore, held or
    /// carried (a fox's mouth item, an allay's, piglin's or horse's inventory),
    /// but not an enderman's carried block or a copper golem's preserved
    /// equipment, or custom drops carrying item-entity state such as an initial
    /// age, which join the later living-drops collection instead.
    /// A charged creeper's head and a fox's mouth
    /// item come before the mob's own table. A block's stacks get its block
    /// entity's data (a shulker box's items) after this. Add, change or take out
    /// stacks; empty ones don't drop (NeoForge's global loot modifiers, Fabric's
    /// `LootTableEvents.MODIFY_DROPS`); `context` says what dropped them and
    /// how, and it is called even when `drops` is empty. A player's use drops
    /// through it too (`LootDrops::used`: shears, a brush, an item
    /// frame), with that player named. It hears blocks that a
    /// player, an explosion or a mob breaks, not other breaks (leaves decaying,
    /// a torch losing its wall, a piston, `/setblock ... destroy`), nor a
    /// creative break or a tool that can't harvest the block, nor experience.
    /// Server-side, for every player.
    pub(in crate::game) fn native_loot_drops(
        &mut self,
        context: &LootDrops<'_>,
        drops: &mut Vec<ItemStack>,
    ) {
        self.fire_loot_drops(context, drops);
    }
    /// A dropped item reaches its lifetime on the server (`ItemEntity.tick`,
    /// NeoForge's `ItemExpireEvent`). Every mod may set or add to `extra_life`,
    /// in ticks, which starts at zero; a positive total keeps the item that much
    /// longer, zero or less lets it expire. Extensions are capped at 32766
    /// ticks.
    pub(in crate::game) fn native_item_expire(
        &mut self,
        entity: u32,
        stack: &ItemStack,
        extra_life: &mut i32,
    ) {
        self.fire_item_expire(entity, stack, extra_life);
    }
    /// The food level of the server player `player` (`name`) is about to change
    /// from `from` to `to` (Bukkit's `FoodLevelChangeEvent`):
    /// eating, hunger and saturation effects, the exhaustion that costs a
    /// point, starving. Change `to` (kept between 0 and 20; saturation never
    /// exceeds it) or set `cancel` to leave the level at `from`, saturation
    /// included. Heard once for the change a player's turn made as a whole, so
    /// two changes in one tick arrive as one. Not heard: the full food bar a
    /// respawn gives, the food a player joins with and the host of a LAN
    /// world. The player's state is swapped in, so `native_acting_player`,
    /// `native_tell` and the item helpers reach them. On a server.
    pub(in crate::game) fn native_food_level_changed(
        &mut self,
        player: u128,
        name: &str,
        from: i32,
        to: &mut i32,
        cancel: &mut bool,
    ) {
        self.fire_food_level_changed(player, name, from, to, cancel);
    }
    /// Before `player` picks up orb `orb` in `dimension`. Mutations to `value`
    /// and `count` take effect only when not canceled. Value keeps vanilla
    /// signed integer semantics; count is kept at least one.
    /// Canceling leaves the orb and pickup delay unchanged. Server-side.
    pub(in crate::game) fn native_pickup_xp(
        &mut self,
        player: u128,
        dimension: &str,
        orb: u32,
        value: &mut i32,
        count: &mut u32,
        canceled: &mut bool,
    ) {
        self.fire_pickup_xp(player, dimension, orb, value, count, canceled);
    }
    /// A player's hit landed on the mob `entity` of type `kind`
    /// (`minecraft:zombie`), holding `stack`: where `Item.hurtEnemy` is called,
    /// before the post-attack enchantments and the weapon's wear. It only
    /// hears. Another player as the target isn't told yet. Server-side, for
    /// every player of the world (the helpers read the acting one).
    pub(in crate::game) fn native_hurt_enemy(
        &mut self,
        stack: &ItemStack,
        entity: u32,
        kind: &str,
    ) {
        self.fire_hurt_enemy(stack, entity, kind);
    }
    /// A server tick of `stack`, the stack a player carries in `slot`: where
    /// `Inventory.tick` calls `Item.inventoryTick`, for every stack, each tick,
    /// `/tick freeze` included (it stops the world, not the player). `slot` is
    /// as `Inventory` saves it (0 to 35; the armour 100 feet to 103 head; -106
    /// the off hand), and `selected` says it is the held slot.
    /// `ItemPlace::PlayerSlot { player, slot }` reads and changes the stack,
    /// which stays in its slot: an emptied one empties the slot, and the
    /// player's client gets the change. Only the `ItemPart`s attached to
    /// `stack`'s item hear it. Server-side, for every living player of the world
    /// (the helpers read the acting one).
    pub(in crate::game) fn native_inventory_tick(
        &mut self,
        stack: &ItemStack,
        slot: i32,
        selected: bool,
    ) {
        self.fire_inventory_tick(stack, slot, selected);
    }
    /// A player's equipment slot `slot` (`head`, `chest`, `legs`, `feet`,
    /// `offhand`, and `mainhand` on a swap of the hands or `/item`) took a different
    /// item, `new` (none when it was emptied): `LivingEntity.onEquipItem`,
    /// before the equip sound. It only hears. Never for a spectator.
    /// Server-side, for every player of the world (the helpers read the
    /// acting one).
    pub(in crate::game) fn native_on_equip(&mut self, slot: &str, new: Option<&ItemStack>) {
        self.fire_on_equip(slot, new);
    }
    /// `MobEffect.shouldApplyEffectTickThisTick` for a content mod's effect
    /// `effect` (`ruby:bleeding`), each tick a player or a mob has it, in
    /// `MobEffectInstance.tickServer` before it counts down: `tick_count` is
    /// the ticks left (the entity's tick count when infinite). Set `apply`
    /// and `native_apply_effect_tick` follows. Server-side.
    pub(in crate::game) fn native_should_apply_effect_tick_this_tick(
        &self,
        effect: EffectKey,
        tick_count: i32,
        amplifier: i32,
        apply: &mut bool,
    ) {
        self.fire_should_apply_effect_tick_this_tick(effect, tick_count, amplifier, apply);
    }
    /// `MobEffect.applyEffectTick`: the content mod's effect `effect` acts on
    /// `entity` in `dimension` (`minecraft:overworld`). Clear `keep` and the
    /// effect ends now, before it counts down. `entity` is a mob's
    /// `Entity.getId`, None for a player (`native_acting_player` says who).
    /// It runs inside the entity's tick: a mob's world borrows the game
    /// there, so the game is read-only, and it does not hold the ticking
    /// mobs, nor the player's effects. `holder` identifies the holder; Host
    /// reads of a mob holder are unavailable while it is ticking. Queued
    /// changes apply after the hook; clearing `keep` ends the effect.
    /// Server-side.
    pub(in crate::game) fn native_apply_effect_tick(
        &self,
        call: mod_api::__private::ApplyEffectTickCall<'_>,
    ) {
        self.fire_apply_effect_tick(call);
    }
    /// `MobEffect.onEffectAdded`: `LivingEntity.addEffect` gave `entity`
    /// (as in `native_apply_effect_tick`) the content mod's effect `effect`,
    /// which it didn't have. Server-side.
    pub(in crate::game) fn native_on_effect_added(
        &mut self,
        effect: EffectKey,
        entity: Option<i32>,
        amplifier: i32,
    ) {
        self.fire_on_effect_added(effect, entity, amplifier);
    }
    /// NeoForge's `MobEffectEvent.Added`, vanilla's `MobEffect.onEffectStarted`:
    /// every `LivingEntity.addEffect` of the content mod's effect `effect`,
    /// new or not, changed or not, after `native_on_effect_added`.
    /// Server-side.
    pub(in crate::game) fn native_mob_effect_added(
        &mut self,
        effect: EffectKey,
        entity: Option<i32>,
        amplifier: i32,
    ) {
        self.fire_mob_effect_added(effect, entity, amplifier);
    }
    /// LivingEntity.knockback before resistance and motion, after the unchanged v1 hook.
    /// Cancellation from either hook wins. Attacker is the attacking entity's network id,
    /// falling back to the victim's last hurt-by mob, or 0 when unknown; `attacker_main` and
    /// `attacker_off` are what it holds (a player's selected and off-hand stacks, a mob's main hand), none when unknown. Player attackers
    /// include the guest whose action runs. Includes mob melee and armor-stand sweeps, not
    /// direct velocity pushes (explosions, Punch arrows, hoglin throws). Non-finite changes
    /// are restored before resistance. Server-side, without self: damage borrows the victim.
    /// Whether a mod hears projectiles' impacts (`native_projectile_impact`):
    /// set `hears`. Asked once a server tick before the projectiles fly; only
    /// then does the tick keep the copy of each flying projectile that a
    /// canceled impact flies on from, so a game without such a mod pays
    /// nothing. Server-side.
    pub(in crate::game) fn native_hears_projectile_impacts(&self, hears: &mut bool) {
        self.fire_hears_projectile_impacts(hears);
    }
    /// A projectile hit something (NeoForge's `ProjectileImpactEvent`, posted
    /// where vanilla's projectile has found what it meets, before the hit
    /// acts): `projectile` (its entity id) of type `kind` (`minecraft:arrow`),
    /// shot by `owner` (a mob's or a player's entity id, 0 for none) in the level
    /// `dimension`. It hit the entity `entity` of type `entity_kind` (a player is
    /// `minecraft:player`; a dragon's part is `minecraft:ender_dragon`), or, with
    /// `entity` None, the block at `block` on its `face` (the face's normal,
    /// `[0, 1, 0]` for the top), at the point `at`. Set `canceled` and the impact
    /// does not happen: no damage, no knockback, no sound, no block reaction, the
    /// arrow does not stick, a pearl does not teleport, a potion or a fireball
    /// does not burst. Cancellation leaves the projectile alive. A flying bobber
    /// skips hooking and redirection to the hit point, but its ordinary move
    /// still stops against solid blocks. Water is not an impact. Bobbers notify
    /// before vanilla's entity deflection and world-border bounce; rockets notify
    /// after deflection and cancellation skips their impact explosion only.
    /// Covers arrows, tridents, thrown items, fireballs, wither skulls, wind
    /// charges, llama spit, shulker bullets, bobbers and rockets. Other families
    /// skip breeze deflections and hits on wind charges. A dragon part or End crystal is told by the id of the
    /// dragon or crystal. Heard only when a mod also sets
    /// `native_hears_projectile_impacts`. Server-side.
    pub(in crate::game) fn native_projectile_impact(
        &mut self,
        call: mod_api::__private::ProjectileImpactCall<'_>,
    ) {
        self.fire_projectile_impact(call);
    }

    /// `Block.stepOn` for a mod block, on its authoritative server level.
    /// No self: the simulation owns the entity during this callback.
    pub(in crate::game) fn native_block_step_on(
        dimension: &str,
        entity: i32,
        kind: &str,
        state: BlockStateId,
        position: [i32; 3],
    ) {
        Self::fire_block_step_on(dimension, entity, kind, state, position);
    }
}
