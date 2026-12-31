impl Game<'_> {
    /// A player takes an item from an armor stand or puts one on it
    /// (`ArmorStand.interact`, after the stand's disabled-slot checks and
    /// `swapItem`'s take/put locks, before anything moves): `stand_id` is the
    /// stand's `Entity.getId` and `slot` the one the click reached
    /// (`mainhand`, `offhand`, `feet`, `legs`, `chest` or `head`). Set
    /// `cancel` and nothing changes: neither the stand nor the player's hand,
    /// and the click is spent. The player's state is swapped in for the call;
    /// `player` is the UUID the helpers take. Not told of a click that changes
    /// nothing (an empty hand on an empty slot). Not covered, other ways a
    /// stand's equipment moves: breaking or blasting the stand (its items
    /// drop), a dispenser putting armour on one, a mod's own changes.
    /// Server-side, for every player of the world.
    pub(in crate::game) fn native_armor_stand_manipulate(
        &mut self,
        player: u128,
        name: &str,
        stand_id: i32,
        slot: &str,
        cancel: &mut bool,
    ) {
        self.fire_armor_stand_manipulate(player, name, stand_id, slot, cancel);
    }
    /// A boat or minecart (`kind`, `minecraft:oak_boat`) moved since the last
    /// tick (`VehicleMoveEvent`): `from` and `to` are its positions, heard
    /// after the tick moved it. Once a tick for each vehicle that carries a
    /// server player, whose state is then swapped in (as for
    /// `native_run_mod_command`: `native_acting_player`, `native_tell` and
    /// the item helpers reach them; `player` is their UUID), and for one a
    /// server player rode and left, until it has stood still for ten
    /// seconds (`player` is none, nobody is swapped in). It only hears.
    /// Cheap when nothing moves: one position compare a tick for each watched
    /// vehicle. Not heard: a vehicle moved before anyone rode it, a mount
    /// (horse, pig...) or a vehicle carrying only a mob. Server-side, in the
    /// level the vehicle is in.
    pub(in crate::game) fn native_vehicle_moved(
        &mut self,
        player: Option<u128>,
        kind: &str,
        from: [f64; 3],
        to: [f64; 3],
    ) {
        self.fire_vehicle_moved(player, kind, from, to);
    }
    /// A player opens one of the game's own menus (`ServerPlayer.openMenu`; the
    /// job of NeoForge's `PlayerContainerEvent.Open`, which comes after the
    /// menu is open and cannot stop it): `kind` is the menu type
    /// (`minecraft:generic_9x3`, `minecraft:furnace`, `minecraft:crafting`,
    /// `minecraft:merchant`, `minecraft:anvil`, `minecraft:lectern`...; a
    /// horse's inventory is `minecraft:horse_inventory`) and `pos` the block
    /// it belongs to, none for a villager, a mount or a vehicle's chest.
    /// Heard after the checks that refuse the menu (a locked container, a
    /// spectator) and before the menu that was open closes. Set `cancel` and
    /// nothing opens: the open menu stays as it was and the click is spent.
    /// The player's state is swapped in for the call, as for
    /// `native_run_mod_command`, so `native_acting_player`, `native_tell` and
    /// the item helpers reach them. Not heard: a menu a mod opens
    /// (`open_menu`), the inventory screen, and the editors (sign,
    /// book, command block). Server-side, for every player of the world.
    pub(in crate::game) fn native_container_opened(
        &mut self,
        player: u128,
        name: &str,
        kind: &str,
        pos: Option<[i32; 3]>,
        cancel: &mut bool,
    ) {
        self.fire_container_opened(player, name, kind, pos, cancel);
    }
    /// A creative-mode player sets a slot of their inventory from the
    /// creative screen (`ServerGamePacketListenerImpl.handleSetCreativeModeSlot`):
    /// `slot` is the inventory menu's slot (5 to 8 armour, 9 to 35 the
    /// inventory, 36 to 44 the hotbar, 45 the off hand; below 0 is a stack
    /// thrown out of the screen, which is dropped) and `item` (`minecraft:air`
    /// for an emptied slot) and `count` what is put there. Heard once the
    /// packet passed vanilla's checks (a creative player, a real slot, a valid
    /// stack) and before the slot changes or the stack drops. Set `cancel`
    /// and the packet is ignored. The player's state is swapped in for the
    /// call, as for `native_run_mod_command`, so `native_acting_player`,
    /// `native_tell` and the item helpers reach them. Not heard: stacks a
    /// creative player gets other ways (middle-click pick block, `/give`).
    /// Server-side, for every player of the world.
    pub(in crate::game) fn native_creative_slot(
        &mut self,
        player: u128,
        name: &str,
        slot: i32,
        item: &str,
        count: i32,
        cancel: &mut bool,
    ) {
        self.fire_creative_slot(player, name, slot, item, count, cancel);
    }
    /// `player` (`name`) changed dimension (NeoForge's
    /// `PlayerChangedDimensionEvent`): `from` and `to` are dimension ids
    /// (`minecraft:overworld`, `minecraft:the_nether`, `minecraft:the_end`).
    /// Heard once per move, when it has ended: the portal's exit is found
    /// and the player stands there (after the destination has loaded), a
    /// command's teleport has landed, or a respawn in another level than the
    /// death's is placed for good (a bed or anchor, or the world spawn's
    /// free column, after the fallback when a respawn block was gone). The
    /// level of `to` is the one in place, and the player's state is swapped
    /// in, as for `native_run_mod_command`: `native_acting_player`,
    /// `native_tell`, the item helpers and the rest reach them. Heard for:
    /// Nether and End portals (also riding a vehicle, and leaving the End as
    /// its winner), `/execute in ... run tp` and any other command that
    /// teleports a player into another level, and death respawns, on dedicated
    /// and integrated servers (single player and LAN), where the world is simulated.
    /// Not heard by a remote client window, for a move within a level (`/tp`,
    /// an End gateway), for a player who leaves before the move ends, or for a
    /// move ending where it started (a respawn in the dimension of the death).
    pub(in crate::game) fn native_player_changed_dimension(
        &mut self,
        player: u128,
        name: &str,
        from: &str,
        to: &str,
    ) {
        self.fire_player_changed_dimension(player, name, from, to);
    }
    /// A player's client started (`flying`) or stopped flying (vanilla's
    /// `handlePlayerAbilities`, which honours it only for a player who may
    /// fly: creative or spectator), heard once for each change, on a server,
    /// with the player's state swapped in, so `native_tell` and the other
    /// helpers reach them. The player is already flying or not as asked, as
    /// vanilla leaves them; set `cancel` to refuse it: they keep the state
    /// they had and the server sends their abilities back, as vanilla does
    /// for what it refuses, so the client lands or flies again. Only what a
    /// client asks for is heard: not the flight a game-mode change starts or
    /// ends (`/gamemode`), and not a LAN host's own player.
    pub(in crate::game) fn native_player_toggle_flight(
        &mut self,
        player: u128,
        name: &str,
        flying: bool,
        cancel: &mut bool,
    ) {
        self.fire_player_toggle_flight(player, name, flying, cancel);
    }
    /// A guest's client changed sneaking in its player input packet, after the hub applied the new state.
    /// The guest's state is swapped in. Server-side.
    pub(in crate::game) fn native_player_toggle_sneak(
        &mut self,
        player: u128,
        name: &str,
        sneaking: bool,
    ) {
        self.fire_player_toggle_sneak(player, name, sneaking);
    }
    /// A player finished editing a sign: `ServerGamePacketListenerImpl.updateSignText`
    /// has taken their update packet and every check has passed (they were
    /// editing that sign, within reach, the sign is not
    /// waxed), right before the lines go on the sign. `pos` in
    /// `dimension`, the `front` or back side, and the four `lines` as written,
    /// plain text with the formatting codes still in (vanilla strips them
    /// afterwards). Rewrite `lines` (made four lines again) and that is what
    /// the sign gets, or set
    /// `cancel` and the sign keeps its old text. With the player's state
    /// swapped in, so `native_tell` and the helpers that act on the player
    /// reach them. Once for each update a player sends on a server. Not told:
    /// the host's own editing of a sign on a LAN or single-player world
    /// (the editor writes into their world directly), and the sign changes
    /// that are no edit of the text (dyeing, glow ink, waxing, `/data`,
    /// `/setblock`, mods' `native_with_mod_block_entity`).
    pub(in crate::game) fn native_sign_changed(
        &mut self,
        call: mod_api::__private::SignChangedCall<'_>,
    ) {
        self.fire_sign_changed(call);
    }
    /// A command a player typed (NeoForge's `CommandEvent`, before
    /// `Commands.performCommand` runs it), without its slash: any command,
    /// vanilla's and the mods' own, also one the player may not run. Set
    /// `canceled` to stop it: nothing runs and nothing is answered but the
    /// lines pushed to `replies`, which go to the player as system chat.
    /// No player's state is swapped in and the server's player list is busy
    /// with this one, so `native_tell` and the other helpers that take a UUID
    /// reach nobody here: answer through `replies`. Once for each command a
    /// player sends, on a server, and for each line of a quiet command batch
    /// (`horizon:quiet_commands`, whose replies are dropped). A command the
    /// server refuses before reading it (unsigned chat arguments, the chat
    /// rate limit) never reaches it.
    pub(in crate::game) fn native_player_command(
        &mut self,
        player: u128,
        name: &str,
        command: &str,
        canceled: &mut bool,
        replies: &mut Vec<Text>,
    ) {
        self.fire_player_command(player, name, command, canceled, replies);
    }
    /// A server player's or mob's ender pearl is about to teleport its `owner`
    /// (`EntityTeleportEvent.EnderPearl`, `ThrownEnderpearl.onHit`). `owner` is
    /// the live entity handle, `pearl` its projectile id, `from` the owner's feet
    /// and `target` the pearl's previous position. A mod may move the target;
    /// non-finite changes keep the original spot. Canceling leaves the owner
    /// in place with no teleport sound, damage or endermite roll; the pearl is
    /// used up. Player owners keep their acting-player context and mutable fall
    /// `damage` (5; nonpositive is none). Mob owners take no fall damage and
    /// make no endermite draw; their `damage` starts at zero and is player-only.
    /// An owner moved, removed, killed or put to sleep by a listener is not moved
    /// again using the old decision. The impact hook still hears the hit.
    pub(in crate::game) fn native_ender_pearl_teleport(
        &mut self,
        call: mod_api::__private::EnderPearlTeleportCall<'_>,
    ) {
        self.fire_ender_pearl_teleport(call);
    }
    /// A server player or fox that ate chorus fruit (or another item with the
    /// `teleport_randomly` consume effect) is about to try a random spot
    /// (NeoForge's `EntityTeleportEvent.ItemConsumption`, vanilla's
    /// `TeleportRandomlyConsumeEffect.apply`): once per attempt (up to 16),
    /// after they stopped riding. `from` is their feet, `target` the spot
    /// drawn; a mod may move it (its y kept inside the level's height, a
    /// value that is not a number ignored), and the game still looks down
    /// from it for ground it may land on. Canceling ends the effect: no teleport and no
    /// more attempts. `consumed` is the stack captured before use, including its
    /// count and components. The player's state is swapped in
    /// (`native_acting_player`); a fox's full-host callback runs at its inline
    /// consumption boundary, before living AI and movement.
    pub(in crate::game) fn native_item_consumption_teleport(
        &mut self,
        consumer: mod_api::LivingRef,
        consumed: &mod_api::ItemStack,
        from: [f64; 3],
        target: &mut [f64; 3],
        cancel: &mut bool,
    ) {
        self.fire_item_consumption_teleport(consumer, consumed, from, target, cancel);
    }
    /// A server player a command teleported (NeoForge's
    /// `EntityTeleportEvent`, for a player): `/tp` and `/teleport`, inside
    /// their level or into another one. `from` and `to` are their feet before
    /// and after, `dimension` the level they are in now. Heard after the move
    /// has reached the player's state and their client (an inter-level
    /// teleport: when the new level is entered, before it has loaded around
    /// them), so it cannot stop it. The player's state is swapped in, so the
    /// helpers that read the acting player and `native_tell` work. Once for
    /// each teleported player, on a server. Ender pearls and chorus fruit
    /// have their own hooks; a spectator's teleport menu is not heard yet;
    /// portals and respawns are not teleports here.
    pub(in crate::game) fn native_player_teleported(
        &mut self,
        player: u128,
        name: &str,
        from: [f64; 3],
        to: [f64; 3],
        dimension: &str,
    ) {
        self.fire_player_teleported(player, name, from, to, dimension);
    }
    /// A player whose login the server has accepted (NeoForge's
    /// `PlayerNegotiationEvent` stage): the name, whitelist, ban and
    /// server-full checks have passed and the player holds a place, but their
    /// saved state is not loaded and they are not placed in a level yet. Set
    /// `cancel` to refuse them: they are disconnected with `reason` (a plain
    /// "Disconnected" if it is left unset) and nothing else of the join (the
    /// join message, `native_player_logged_in`) happens. Once for each player
    /// who joins, on a server. The player is not placed yet and their client
    /// has no world to show a message in, so no player's state is swapped in
    /// and `native_tell` reaches nobody: the refusal `reason` is the answer.
    /// The checks that need no mod (name, whitelist, bans, a full server,
    /// the proxy's forwarding) refuse earlier, on the connection, and this
    /// hook does not hear those players.
    pub(in crate::game) fn native_player_login(
        &mut self,
        player: u128,
        name: &str,
        cancel: &mut bool,
        reason: &mut Option<Text>,
    ) {
        self.fire_player_login(player, name, cancel, reason);
    }
    /// The command tree a server sends a player (NeoForge's and Paper's
    /// "commands sent to a player" stage): when they join and when their
    /// level changes (`/op`, `/deop`, the LAN settings). `names` are the
    /// root commands their client would get, vanilla's they may use and the
    /// mods'; take a name out and that client gets the tree without it
    /// (and without what it leads to), so it neither completes nor
    /// highlights it. This hides the command from the client only: the
    /// server still runs a typed one, `native_player_command` stops it.
    /// For a player who is already on, their state is swapped in and the
    /// helpers (`native_tell`...) work; for one who is joining it is not, and
    /// their client has no world to tell yet. The tree the hub sends again by
    /// itself (after a respawn or a change of level) keeps the last answer
    /// and does not ask again; the integrated server's owner is not asked
    /// when the world's cheats are switched.
    pub(in crate::game) fn native_player_commands_sent(
        &mut self,
        player: u128,
        name: &str,
        names: &mut Vec<String>,
    ) {
        self.fire_player_commands_sent(player, name, names);
    }
    /// A server player's sprint started or stopped: their client sent
    /// `START_SPRINTING` or `STOP_SPRINTING` (the sprint key, a double tap
    /// forward, or letting go) and the server's player is now `sprinting`
    /// (vanilla's `setSprinting` in `handlePlayerCommand`). Heard only when it
    /// changes. It cannot be stopped, and it hears what the client asks, not
    /// what the server does: a sprint that ends by itself (a hit's knockback,
    /// hunger, a wall) is not reported. The player's state is swapped in, so
    /// the helpers and `native_tell` work. Once for each change, on a server.
    pub(in crate::game) fn native_player_sprint(
        &mut self,
        player: u128,
        name: &str,
        sprinting: bool,
    ) {
        self.fire_player_sprint(player, name, sprinting);
    }
    /// A server player's client answered a resource pack in play (vanilla's
    /// `ServerboundResourcePackPacket`): `status` is `Action`'s number, 0
    /// successfully loaded, 1 declined, 2 failed download, 3 accepted, 4
    /// downloaded, 5 invalid URL, 6 failed reload, 7 discarded. Heard when the
    /// packet arrives, after the server has handled it; it cannot be stopped.
    /// The player's state is swapped in, so the helpers and `native_tell`
    /// work. The pack a dedicated server offers in the configuration
    /// (`resource-pack` in `server.properties`) is answered before the
    /// player has joined, and those answers are not heard. Once for each
    /// answer, on a server.
    pub(in crate::game) fn native_resource_pack_status(
        &mut self,
        player: u128,
        name: &str,
        status: i32,
    ) {
        self.fire_resource_pack_status(player, name, status);
    }
    /// `native_resource_pack_status` with `pack`, the id of the pack it answers
    /// (`ServerboundResourcePackPacket.id`, the id a pack pushed by
    /// `player.push_resource_pack` was given). Heard just before the version
    /// without it, which keeps its arguments and its firing point; also heard
    /// while the player is dead.
    pub(in crate::game) fn native_resource_pack_status_v2(
        &mut self,
        player: u128,
        name: &str,
        pack: u128,
        status: i32,
    ) {
        self.fire_resource_pack_status_v2(player, name, pack, status);
    }
    /// A server player places a hanging entity: an item frame
    /// (`minecraft:item_frame`, `minecraft:glow_item_frame`), a painting
    /// (`minecraft:painting`) or a leash knot (`minecraft:leash_knot`, when a
    /// lead is tied to a fence that has none yet), `kind` its entity type and
    /// `pos` the block it takes (the fence's for a knot). Where
    /// `HangingEntityItem.useOn` and `LeadItem.useOn` create it, once it is
    /// known to fit and before anything is placed or used up. Set `cancel`
    /// and nothing is placed: the item stays in the player's hand. The
    /// player's state is swapped in, so `native_tell` answers them. Only for
    /// guests of a server; `/summon`, a dispenser and the game's own player
    /// are not heard, nor is a lead tied to a mob or a boat.
    pub(in crate::game) fn native_hanging_place(
        &mut self,
        player: u128,
        name: &str,
        kind: &str,
        pos: [i32; 3],
        cancel: &mut bool,
    ) {
        self.fire_hanging_place(player, name, kind, pos, cancel);
    }
    /// An item frame (`minecraft:item_frame`, `minecraft:glow_item_frame`) or
    /// a painting (`minecraft:painting`), `kind` its entity type and `pos` the
    /// block it hangs in, is about to break: a server player's hit
    /// (`player`, their state swapped in, so `native_tell` answers them), a
    /// blast, or the wall it hangs on gone (`player` None for both). Where
    /// `BlockAttachedEntity.hurtServer` and its survival check would kill
    /// it, before anything drops or sounds. Set `cancel` and it stays, as it
    /// was. A hit that only takes the item out of a frame does not break the
    /// frame and is not asked. The game's own player's hit is not asked, nor
    /// is `/kill`.
    pub(in crate::game) fn native_hanging_break(
        &mut self,
        dimension: &str,
        player: Option<u128>,
        kind: &str,
        pos: [i32; 3],
        cancel: &mut bool,
    ) {
        self.fire_hanging_break(dimension, player, kind, pos, cancel);
    }
    /// A server player empties a bucket at `pos` (`fluid`: `minecraft:water`,
    /// `minecraft:lava`, `minecraft:powder_snow`; a fish or axolotl bucket
    /// empties `minecraft:water`): where `BucketItem.use` has found the block
    /// the fluid goes into and the player may build there, right before it is
    /// placed. Set `cancel` and nothing is poured and the bucket stays full.
    /// The player's state is swapped in, so `native_tell` answers them. Only
    /// for guests of a server. `native_fill_bucket` hears this click too (and
    /// the filling one) without the player and the fluid. Not heard: a
    /// dispenser, a cauldron, and a fluid a block places itself.
    pub(in crate::game) fn native_bucket_empty(
        &mut self,
        player: u128,
        name: &str,
        pos: [i32; 3],
        fluid: &str,
        cancel: &mut bool,
    ) {
        self.fire_bucket_empty(player, name, pos, fluid, cancel);
    }
    /// TNT at `pos` is about to be lit (primed): a flint and steel or a fire
    /// charge on it, fire burning it, a redstone signal, an arrow, or a
    /// dispenser's flint and steel or TNT item. `player` is the server player
    /// whose click lit it, with their state swapped in (so `native_tell`
    /// answers them), None when no player is behind it (fire, redstone, an
    /// arrow, a dispenser). Set `cancel` and it is not primed: a TNT block
    /// stays where it is (one that fire or a signal had already taken out is
    /// put back, without a block update), a dispenser's TNT item stays in it.
    /// Not asked: TNT set off by a blast (`native_explosion_detonate` spares
    /// blocks), a TNT minecart and a sulfur cube. Server-side and in single
    /// player.
    pub(in crate::game) fn native_tnt_primed(
        &mut self,
        player: Option<u128>,
        pos: [i32; 3],
        cancel: &mut bool,
    ) {
        self.fire_tnt_primed(player, pos, cancel);
    }
    /// `PlayerSwitchHotbarSlotEvent.Pre`: a server player is switching from hotbar slot `old_slot`
    /// to `new_slot` (0 to 8), after the slot range check and before the selected slot changes.
    /// Fired only when the slot differs. The player's state is not swapped in. Set `cancel` to keep
    /// the old slot; the client is sent that slot again, and the post hook doesn't fire.
    pub(in crate::game) fn native_player_switch_hotbar_slot_pre(
        &mut self,
        player: u128,
        player_entity_id: i32,
        old_slot: i32,
        new_slot: i32,
        cancel: &mut bool,
    ) {
        self.fire_player_switch_hotbar_slot_pre(
            player,
            player_entity_id,
            old_slot,
            new_slot,
            cancel,
        );
    }
    /// `PlayerSwitchHotbarSlotEvent.Post`: a server player switched from hotbar slot `old_slot`
    /// to `new_slot`, after the selected slot changed and a main-hand item use stopped. The
    /// player's state is not swapped in.
    pub(in crate::game) fn native_player_switch_hotbar_slot_post(
        &mut self,
        player: u128,
        player_entity_id: i32,
        old_slot: i32,
        new_slot: i32,
    ) {
        self.fire_player_switch_hotbar_slot_post(player, player_entity_id, old_slot, new_slot);
    }
    /// A server player picked an item from a block or entity, before it enters the hotbar. `pos` is
    /// zero for an entity; `entity_id` is zero for a block. The player's state is swapped in. Set
    /// `cancel` to leave the inventory and client unchanged.
    pub(in crate::game) fn native_player_pick_item(
        &mut self,
        player: u128,
        name: &str,
        from_entity: bool,
        pos: [i32; 3],
        entity_id: i32,
        cancel: &mut bool,
    ) {
        self.fire_player_pick_item(player, name, from_entity, pos, entity_id, cancel);
    }
    /// A server player is about to enter a bed after the sleep checks pass. Set `cancel` to keep them
    /// out. The player's state is swapped in.
    pub(in crate::game) fn native_player_bed_enter(
        &mut self,
        player: u128,
        name: &str,
        pos: [i32; 3],
        cancel: &mut bool,
    ) {
        self.fire_player_bed_enter(player, name, pos, cancel);
    }
    /// A server player's book edit or signing packet is about to be applied. `pages` is its page
    /// count; `signing` means the packet has a title. Set `cancel` to drop the edit.
    pub(in crate::game) fn native_player_edit_book(
        &mut self,
        player: u128,
        name: &str,
        pages: i32,
        signing: bool,
        cancel: &mut bool,
    ) {
        self.fire_player_edit_book(player, name, pages, signing, cancel);
    }
    /// A player shearing a mob is about to do so. Set `cancel` to leave the mob and shears unchanged.
    /// The guest's state is swapped in.
    pub(in crate::game) fn native_player_shear_entity(
        &mut self,
        player: u128,
        name: &str,
        entity_id: i32,
        off_hand: bool,
        cancel: &mut bool,
    ) {
        self.fire_player_shear_entity(player, name, entity_id, off_hand, cancel);
    }
    /// A server player completed an advancement, after progress was recorded.
    pub(in crate::game) fn native_player_advancement_done(
        &mut self,
        player: u128,
        name: &str,
        advancement: &str,
    ) {
        self.fire_player_advancement_done(player, name, advancement);
    }
    /// A criterion of a server player's advancement was granted or revoked, after its progress changed
    /// and before any completion rewards. A grant or revoke that changes nothing is not heard.
    /// The call carries a snapshot of all criterion dates and requirement results at this mutation;
    /// no player-progress storage is borrowed while listeners run.
    pub(in crate::game) fn native_player_advancement_progress(
        &mut self,
        call: mod_api::__private::PlayerAdvancementProgressCall<'_>,
    ) {
        self.fire_player_advancement_progress(call);
    }
    /// A statistic is about to be awarded to a server player, before its count and scoreboard criteria
    /// change. `stat_type` and `stat` are ids such as `minecraft:mined` and `minecraft:stone`, and
    /// `value` the amount; all three are writable. Invalid rewrites retain the original. Set `cancel` to award nothing.
    pub(in crate::game) fn native_player_stat_award(
        &mut self,
        player: u128,
        name: &str,
        stat_type: &mut String,
        stat: &mut String,
        value: &mut i32,
        cancel: &mut bool,
    ) {
        self.fire_player_stat_award(player, name, stat_type, stat, value, cancel);
    }
    /// An item cooldown is about to start for a server player. `item` is the item id and `ticks` its
    /// duration. The player's state is not swapped in. Set `cancel` to skip starting the cooldown.
    /// Server-side.
    pub(in crate::game) fn native_player_item_cooldown(
        &mut self,
        player: u128,
        name: &str,
        item: &str,
        ticks: i32,
        cancel: &mut bool,
    ) {
        self.fire_player_item_cooldown(player, name, item, ticks, cancel);
    }
    /// A recipe is about to be unlocked for a server player. Set `cancel` to keep it locked. The
    /// player's state is not swapped in. Server-side.
    pub(in crate::game) fn native_player_recipe_discovered(
        &mut self,
        player: u128,
        name: &str,
        recipe: &str,
        cancel: &mut bool,
    ) {
        self.fire_player_recipe_discovered(player, name, recipe, cancel);
    }
    /// A server player launched with a riptide trident, after the velocity,
    /// spin attack and grounded lift have been applied. The player's state is
    /// swapped in. No reply is needed.
    pub(in crate::game) fn native_player_riptide(&mut self, player: u128, name: &str) {
        self.fire_player_riptide(player, name);
    }
    /// A server player's fishing rod, with `state`: 0 the cast
    /// (`FishingRodItem.use` throwing the bobber), 1 a fish biting
    /// (`FishingHook.catchingFish`), 2 the reel-in of a bite, which gives the
    /// catch, 3 the reel-in with nothing on the line, 4 the reel-in of a
    /// bobber hooked to an entity or item (like Bukkit's `PlayerFishEvent`;
    /// NeoForge's `ItemFishedEvent` is later, in `FishingHook.retrieve`). Set `cancel` on the cast and nothing
    /// is thrown; on a bite the fish gets away and the wait starts over; on
    /// a reel-in (2 to 4) nothing happens, the bobber stays out and the rod
    /// takes no wear. The bobber ending by itself (too far, the rod put
    /// away, the owner dying), nor the host of a LAN world's rod. The
    /// player's state is swapped in, so `native_acting_player`, `native_tell`
    /// and the item helpers reach them. Once for each cast, bite and reel-in,
    /// on a server.
    pub(in crate::game) fn native_player_fish(
        &mut self,
        player: u128,
        name: &str,
        state: i32,
        cancel: &mut bool,
    ) {
        self.fire_player_fish(player, name, state, cancel);
    }
    /// A sculk sensor or shrieker received a vibration for `event` at `pos`.
    /// Set `cancel` to suppress its response. Server-side.
    pub(in crate::game) fn native_block_receive_game(
        &mut self,
        dimension: &str,
        pos: [i32; 3],
        block: &str,
        event: &str,
        cancel: &mut bool,
    ) {
        self.fire_block_receive_game(dimension, pos, block, event, cancel);
    }
    /// A dispenser sheared `entity` of kind `kind` at the block in front of
    /// its own block at `pos`, after the shearing effects. Server-side.
    pub(in crate::game) fn native_block_shear_entity(
        &mut self,
        dimension: &str,
        pos: [i32; 3],
        entity: u32,
        kind: &str,
    ) {
        self.fire_block_shear_entity(dimension, pos, entity, kind);
    }
    /// A dispenser equipped `item` on the first eligible `target` in front
    /// of its block at `pos`. `target` is `player`, `mob` or `armor_stand`.
    /// The equip, item consumption, sound and game event have completed.
    /// Server-side.
    pub(in crate::game) fn native_block_dispense_armor(
        &mut self,
        dimension: &str,
        pos: [i32; 3],
        item: &str,
        target: &str,
    ) {
        self.fire_block_dispense_armor(dimension, pos, item, target);
    }
    /// A brewing stand at `pos` began brewing `ingredient`, after fuel and the timer were set. Server-side.
    pub(in crate::game) fn native_brewing_start(&mut self, pos: [i32; 3], ingredient: &str) {
        self.fire_brewing_start(pos, ingredient);
    }
    /// A brewing stand at `pos` consumed `fuel` and gained brewing fuel. Server-side.
    pub(in crate::game) fn native_brewing_fuel(&mut self, pos: [i32; 3], fuel: &str) {
        self.fire_brewing_fuel(pos, fuel);
    }
    /// A brewing stand finished brewing at `pos`, after its bottle contents
    /// were changed. Server-side.
    pub(in crate::game) fn native_brewing_complete(&mut self, pos: [i32; 3]) {
        self.fire_brewing_complete(pos);
    }
    /// An item was placed on a campfire at `pos` and began cooking.
    pub(in crate::game) fn native_campfire_start(&mut self, pos: [i32; 3], item: &str) {
        self.fire_campfire_start(pos, item);
    }
    /// A block finished cooking `item` into `result` at `pos`.
    pub(in crate::game) fn native_block_cook(&mut self, pos: [i32; 3], item: &str, result: &str) {
        self.fire_block_cook(pos, item, result);
    }
    /// A compostable item was added to the composter at `pos`.
    pub(in crate::game) fn native_compost_item(&mut self, pos: [i32; 3], item: &str) {
        self.fire_compost_item(pos, item);
    }
    /// A crafter at `pos` completed recipe `recipe`.
    pub(in crate::game) fn native_crafter_craft(&mut self, pos: [i32; 3], recipe: &str) {
        self.fire_crafter_craft(pos, recipe);
    }
    /// A server player is about to open an inventory supplied by a block at
    /// `pos`. Set `cancel` to leave the inventory closed. The player's state
    /// is not swapped in.
    pub(in crate::game) fn native_inventory_block_start(
        &mut self,
        player: u128,
        name: &str,
        pos: [i32; 3],
        cancel: &mut bool,
    ) {
        self.fire_inventory_block_start(player, name, pos, cancel);
    }

    /// A sculk catalyst at `pos` has begun blooming after taking experience.
    /// The catalyst block state has changed. Server-side.
    pub(in crate::game) fn native_sculk_bloom(&mut self, dimension: &str, pos: [i32; 3]) {
        self.fire_sculk_bloom(dimension, pos);
    }
    /// A sculk pulse may have its length overridden by a native mod.
    /// `kind` is one of `"sensor_active"`, `"catalyst_bloom"` or `"shrieker"`.
    /// `default_ticks` is the vanilla duration. A listener writes the replacement
    /// into `ticks`; the engine uses `ticks` clamped to 1..=200, or
    /// `default_ticks` when unset, so an unmodified game keeps vanilla behaviour.
    /// Server-side.
    pub(in crate::game) fn native_sculk_pulse_length(
        &mut self,
        kind: &str,
        default_ticks: i32,
        ticks: &mut Option<i32>,
    ) {
        self.fire_sculk_pulse_length(kind, default_ticks, ticks);
    }

    /// A projectile hit the target block at `pos`, which now has `strength`
    /// output power. Server-side.
    pub(in crate::game) fn native_target_hit(
        &mut self,
        dimension: &str,
        pos: [i32; 3],
        strength: i32,
    ) {
        self.fire_target_hit(dimension, pos, strength);
    }

    /// A vault at `pos` changed to `state`. Its block state is updated.
    /// Server-side.
    pub(in crate::game) fn native_vault_change_state(
        &mut self,
        dimension: &str,
        pos: [i32; 3],
        state: &str,
    ) {
        self.fire_vault_change_state(dimension, pos, state);
    }

    /// A dispenser at `pos` failed to dispense `item`. Server-side.
    pub(in crate::game) fn native_block_failed_dispense(
        &mut self,
        dimension: &str,
        pos: [i32; 3],
        item: &str,
    ) {
        self.fire_block_failed_dispense(dimension, pos, item);
    }

    /// A beacon at `pos` activated or deactivated after its beam was checked.
    /// `active` says whether it now has a complete pyramid. Server-side.
    pub(in crate::game) fn native_beacon_state_change(
        &mut self,
        dimension: &str,
        pos: [i32; 3],
        active: bool,
    ) {
        self.fire_beacon_state_change(dimension, pos, active);
    }

    /// An anvil at `pos` took damage, changing its block from `from` to `to`.
    /// `to` is air when the anvil broke. Server-side.
    pub(in crate::game) fn native_anvil_damaged(
        &mut self,
        dimension: &str,
        pos: [i32; 3],
        from: &str,
        to: &str,
    ) {
        self.fire_anvil_damaged(dimension, pos, from, to);
    }

    /// A server guest's block-breaking animation changed to `progress` at
    /// `pos` (0 through 9).
    pub(in crate::game) fn native_block_break_progress_update(
        &mut self,
        player: u128,
        name: &str,
        pos: [i32; 3],
        progress: i32,
    ) {
        self.fire_block_break_progress_update(player, name, pos, progress);
    }

    /// A guest's block inventory lock check at `pos`. `locked` is the
    /// vanilla result and may be changed. The guest's state is not swapped in.
    pub(in crate::game) fn native_block_lock_check(
        &mut self,
        player: u128,
        name: &str,
        pos: [i32; 3],
        locked: &mut bool,
    ) {
        self.fire_block_lock_check(player, name, pos, locked);
    }

    /// A server player reset their attack strength by swinging (`handlePunch`). The swing and reset
    /// have already happened. The player's state is not swapped in. Server-side.
    pub(in crate::game) fn native_player_attack_cooldown_reset(
        &mut self,
        player: u128,
        name: &str,
    ) {
        self.fire_player_attack_cooldown_reset(player, name);
    }
    /// A server player caught a mob in a bucket, after it was removed and the filled bucket was given.
    /// Server-side.
    pub(in crate::game) fn native_player_bucket_entity(
        &mut self,
        player: u128,
        name: &str,
        entity_id: i32,
        entity: &str,
    ) {
        self.fire_player_bucket_entity(player, name, entity_id, entity);
    }
    /// A server player milked a cow, a mooshroom or a goat with a bucket, after the milk bucket
    /// was given. `entity` is the species id. Server-side.
    pub(in crate::game) fn native_player_milk_entity(
        &mut self,
        player: u128,
        name: &str,
        entity_id: i32,
        entity: &str,
    ) {
        self.fire_player_milk_entity(player, name, entity_id, entity);
    }
    /// A server player changed a beacon's selected effects, after they were stored. Each selected
    /// effect is its load-owned key; None means no effect. Server-side.
    pub(in crate::game) fn native_player_change_beacon_effect(
        &mut self,
        player: u128,
        name: &str,
        pos: [i32; 3],
        primary: Option<EffectKey>,
        secondary: Option<EffectKey>,
    ) {
        self.fire_player_change_beacon_effect(player, name, pos, primary, secondary);
    }
    /// A server player has slept for 100 ticks in a bed and now counts as deeply asleep for the
    /// night-skip check.
    pub(in crate::game) fn native_player_deep_sleep(&mut self, player: u128, name: &str) {
        self.fire_player_deep_sleep(player, name);
    }
    /// A server player threw an egg, after its projectile was launched and the use was applied.
    /// Server-side.
    pub(in crate::game) fn native_player_egg_throw(&mut self, player: u128, name: &str) {
        self.fire_player_egg_throw(player, name);
    }
    /// A server player used a firework rocket to boost while gliding, after the rocket was launched
    /// and consumed. Server-side.
    pub(in crate::game) fn native_player_elytra_boost(&mut self, player: u128, name: &str) {
        self.fire_player_elytra_boost(player, name);
    }
    /// A server player put a plant into a flower pot, after the potted block state was stored and the
    /// item consumed. `plant` is the item id and `pos` the pot position. Server-side.
    pub(in crate::game) fn native_player_flower_pot_manipulate(
        &mut self,
        player: u128,
        name: &str,
        pos: [i32; 3],
        plant: &str,
    ) {
        self.fire_player_flower_pot_manipulate(player, name, pos, plant);
    }
    /// A server player inserted a book into a lectern, after the block entity and inventory changed.
    /// `book` is the item id. Server-side.
    pub(in crate::game) fn native_player_insert_lectern_book(
        &mut self,
        player: u128,
        name: &str,
        pos: [i32; 3],
        book: &str,
    ) {
        self.fire_player_insert_lectern_book(player, name, pos, book);
    }
    /// A server player took the book from a lectern, after the menu and block entity changed. `book`
    /// is the removed item id. Server-side.
    pub(in crate::game) fn native_player_take_lectern_book(
        &mut self,
        player: u128,
        name: &str,
        pos: [i32; 3],
        book: &str,
    ) {
        self.fire_player_take_lectern_book(player, name, pos, book);
    }
    /// A server player changed the page of a lectern, after its page and redstone pulse changed.
    /// `page` is the zero-based new page. Server-side.
    pub(in crate::game) fn native_player_lectern_page_change(
        &mut self,
        player: u128,
        name: &str,
        pos: [i32; 3],
        page: i32,
    ) {
        self.fire_player_lectern_page_change(player, name, pos, page);
    }
    /// A server player changed an item frame after its contents or rotation changed. `action` is
    /// `put`, `rotate`, `remove_item` or `break`; `item` is empty when no item remains, and `rotation`
    /// is the resulting step. Server-side.
    pub(in crate::game) fn native_player_item_frame_change(
        &mut self,
        player: u128,
        name: &str,
        entity_id: u32,
        action: &str,
        item: &str,
        rotation: u8,
    ) {
        self.fire_player_item_frame_change(player, name, entity_id, action, item, rotation);
    }
    /// Mending is about to repair a server player's item with experience from an
    /// orb. `repair` is the durability vanilla would restore and `experience`
    /// the orb's value; what a listener leaves in them is what the game applies.
    /// Server-side.
    pub(in crate::game) fn native_player_item_mend(
        &mut self,
        player: u128,
        name: &str,
        item: &str,
        repair: &mut u32,
        experience: &mut u32,
    ) {
        self.fire_player_item_mend(player, name, item, repair, experience);
    }
    /// A server player completed a villager or wandering trader trade. `entity_id` is the merchant
    /// network id. Server-side.
    pub(in crate::game) fn native_player_trade(
        &mut self,
        player: u128,
        name: &str,
        entity_id: u32,
    ) {
        self.fire_player_trade(player, name, entity_id);
    }
    /// A server player traded with a villager or a wandering trader
    /// (NeoForge's `TradeWithVillagerEvent`, at vanilla's
    /// `MerchantResultSlot.onTake` once the offer is taken): `merchant` is
    /// the trader's entity id and `kind` its type (`minecraft:villager`,
    /// `minecraft:wandering_trader`), `offer` the trade as it is after this
    /// one (its `uses` counted, `result` what the player got). Once per
    /// trade, so a shift-click that trades several times is heard for each,
    /// after the trade's statistic and `villager_trade` trigger. Listen
    /// only: the trade is made. The player's state is swapped in
    /// (`native_acting_player`).
    pub(in crate::game) fn native_trade_with_villager(
        &mut self,
        merchant: u32,
        kind: &str,
        offer: &mut MerchantOffer,
    ) {
        self.fire_trade_with_villager(merchant, kind, offer);
    }
    /// A server player's shield was disabled by a blocked melee hit. The
    /// shield cooldown is set immediately after this call. Helpers looking up
    /// the guest through `self.lan` may find nothing during packet handling.
    /// Server-side. 276.
    pub(in crate::game) fn native_player_shield_disable(
        &mut self,
        player: u128,
        name: &str,
        ticks: u32,
    ) {
        self.fire_player_shield_disable(player, name, ticks);
    }
    /// A server player's shield was disabled by a blocked melee hit, after the
    /// `player_shield_disable` hook: change `ticks` to lengthen or shorten the
    /// shield stun window (0 starts no cooldown), or set `cancel` to skip
    /// starting it; the cooldown is set immediately after this call. Helpers
    /// looking up the guest through `self.lan` may find nothing during packet
    /// handling. Server-side.
    pub(in crate::game) fn native_player_shield_disable_v2(
        &mut self,
        player: u128,
        name: &str,
        ticks: &mut u32,
        cancel: &mut bool,
    ) {
        self.fire_player_shield_disable_v2(player, name, ticks, cancel);
    }
    /// A server player selected a loom pattern, after the loom menu accepted the button. `pattern` is
    /// the zero-based button index. Server-side.
    pub(in crate::game) fn native_player_loom_pattern_select(
        &mut self,
        player: u128,
        name: &str,
        pattern: i32,
    ) {
        self.fire_player_loom_pattern_select(player, name, pattern);
    }
    /// A server player named a mob with a name tag, after its name and persistence changed and the tag
    /// was consumed. Server-side.
    pub(in crate::game) fn native_player_name_entity(
        &mut self,
        player: u128,
        name: &str,
        entity_id: u32,
        entity_name: &str,
    ) {
        self.fire_player_name_entity(player, name, entity_id, entity_name);
    }
    /// A server player opened a sign for editing, after the editor state was made. `front` selects the
    /// front or back side. Server-side.
    pub(in crate::game) fn native_player_open_sign(
        &mut self,
        player: u128,
        name: &str,
        pos: [i32; 3],
        front: bool,
    ) {
        self.fire_player_open_sign(player, name, pos, front);
    }
    /// A server player picked up an arrow after it was removed and its pickup was applied. `item` is
    /// the arrow's pickup item id. Server-side.
    pub(in crate::game) fn native_player_pickup_arrow(
        &mut self,
        player: u128,
        name: &str,
        entity_id: u32,
        item: &str,
    ) {
        self.fire_player_pickup_arrow(player, name, entity_id, item);
    }
    /// A server player selected a stonecutter recipe, after the menu accepted
    /// its button. `recipe` is the zero-based button index. Server-side.
    pub(in crate::game) fn native_player_stonecutter_recipe_select(
        &mut self,
        player: u128,
        name: &str,
        recipe: i32,
    ) {
        self.fire_player_stonecutter_recipe_select(player, name, recipe);
    }
    /// A server player stopped spectating `entity_id`, after their camera returned to the player.
    pub(in crate::game) fn native_player_stop_spectating_entity(
        &mut self,
        player: u128,
        name: &str,
        entity_id: i32,
    ) {
        self.fire_player_stop_spectating_entity(player, name, entity_id);
    }
    /// A server applied `velocity` to a player, when syncing changed motion to that player's client.
    pub(in crate::game) fn native_player_velocity(
        &mut self,
        player: u128,
        name: &str,
        velocity: [f64; 3],
    ) {
        self.fire_player_velocity(player, name, velocity);
    }
    /// A server player removed an entity's leash, after it was cleared.
    pub(in crate::game) fn native_player_unleash_entity(
        &mut self,
        player: u128,
        name: &str,
        entity_id: u32,
    ) {
        self.fire_player_unleash_entity(player, name, entity_id);
    }
    /// A server player toggled an ageable mob's age lock with a golden
    /// dandelion, after the lock and item use changed.
    pub(in crate::game) fn native_player_toggle_entity_age_lock(
        &mut self,
        player: u128,
        name: &str,
        entity_id: u32,
        locked: bool,
    ) {
        self.fire_player_toggle_entity_age_lock(player, name, entity_id, locked);
    }
    /// A server player swapped their main and off hands, after both inventory slots changed.
    /// Server-side.
    pub(in crate::game) fn native_player_swap_with_equipment_slot(
        &mut self,
        player: u128,
        name: &str,
        slot: &str,
    ) {
        self.fire_player_swap_with_equipment_slot(player, name, slot);
    }
    /// A server player filled an empty map, after the filled map and its saved data were created.
    /// Server-side.
    pub(in crate::game) fn native_player_map_filled(
        &mut self,
        player: u128,
        name: &str,
        map_id: i32,
    ) {
        self.fire_player_map_filled(player, name, map_id);
    }
    /// A server player is about to travel through an End gateway at `gateway`. Set `cancel` to leave
    /// them at the entrance; the gateway is not consumed and its cooldown does not start. Server-side.
    pub(in crate::game) fn native_player_teleport_end_gateway(
        &mut self,
        player: u128,
        name: &str,
        gateway: [i32; 3],
        cancel: &mut bool,
    ) {
        self.fire_player_teleport_end_gateway(player, name, gateway, cancel);
    }
    /// A server player's recipe book requested a known recipe be placed in
    /// their crafting grid. `recipe` is the recipe id; `all` is the shift
    /// click form. Server-side.
    pub(in crate::game) fn native_player_recipe_book_click(
        &mut self,
        player: u128,
        name: &str,
        recipe: &str,
        all: bool,
    ) {
        self.fire_player_recipe_book_click(player, name, recipe, all);
    }
    /// A server player's XP orb pickup cooldown changed to `ticks`. It is
    /// reported after the value changes. Server-side.
    pub(in crate::game) fn native_player_exp_cooldown_change(
        &mut self,
        player: u128,
        name: &str,
        ticks: u32,
    ) {
        self.fire_player_exp_cooldown_change(player, name, ticks);
    }
}
