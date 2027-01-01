//! Host method declarations; access defaults and game forwarders are generated.
use crate::*;
/// The host's methods both sides share of the `players` area, implemented by the game and reached through [`Host`].
#[horizon_mod_api_macros::host_area]
pub trait PlayersHost {
    /// Side: both.
    /// `ItemCooldowns.getCooldownGroup(stack)`: the group `stack`'s
    /// cooldown is filed under, the group its `use_cooldown` component names
    /// (its own, else its item's default), else its item id.
    #[access(Metadata)]
    fn item_cooldown_group(&self, stack: &ItemStack) -> String;
    /// Side: both.
    /// Resolve a real online player by UUID, never a fake. A fake is reached
    /// through the handle returned by its factory. During a nested player swap,
    /// outer players whose records are displaced return None.
    #[access(WorldOnly)]
    fn player(&self, uuid: u128) -> Option<PlayerRef>;
    /// Side: both.
    /// The player whose action a hook hears, as their state is swapped in
    /// (`run_mod_command`, a guest packet turn, `PlayerRef::clone_item_stack`):
    /// None outside such a hook. A read-only hook such as `clone_item_stack`
    /// names the requesting player this way.
    #[access(WorldOnly)]
    #[game_method(native_acting_player)]
    fn acting_player(&self) -> Option<PlayerRef>;
}
/// The server host's methods of the `players` area, implemented by the game and reached through [`ServerHost`].
#[horizon_mod_api_macros::host_area]
pub trait PlayersServerHost {
    /// Side: server.
    /// Create or retrieve a connectionless player for the level currently in place.
    #[access(WorldOnly)]
    fn fake_player(&mut self, level: LevelRef, uuid: u128, name: &str) -> Option<PlayerRef>;
    /// Side: server.
    /// The most players who may be on at once (`PlayerList.getMaxPlayers`,
    /// `max-players`), as the server list shows it and logins are refused
    /// beyond. None where no server is open to players (a client, or a server
    /// nobody can join): the one reason there is none.
    #[access(WorldOnly)]
    fn server_max_players(&self) -> Option<u32>;
    /// Side: server.
    /// Sets the player limit from the next login and server list ping on
    /// (Paper's `Server.setMaxPlayers`); players already on stay, even when
    /// they are more than the new limit. `server.properties` is not changed,
    /// so a restart goes back to its `max-players`. Writes nothing and refuses
    /// with `PlayerLimitRefusal::NotOpen` where no server is open to players,
    /// and with `TooHigh { maximum }` for a limit above `i32::MAX`, as vanilla
    /// keeps the limit in an `int` (Paper's `setMaxPlayers` takes one). Zero is
    /// taken: it lets nobody else on.
    #[access(WorldOnly)]
    fn server_set_max_players(&mut self, max_players: u32) -> Result<(), PlayerLimitRefusal>;
    /// Side: server.
    /// The text of the mod command whose `run_mod_command` listeners are running, as
    /// submitted and without its leading slash; for `execute … run` and `return run`,
    /// the leaf command after `run`. Whitespace is kept as typed. This is untrusted
    /// input: read validated values from `CommandInvocation`'s typed arguments. None
    /// outside a `run_mod_command` listener.
    #[access(WorldOnly)]
    fn mod_command_raw(&self) -> Option<String>;
    /// Side: server.
    /// Fail the mod command whose `run_mod_command` listeners are running with
    /// `message`, through normal command failure output: red failure text,
    /// silent-source suppression, and `execute store result`/`success` of `0`.
    /// The first failure recorded for a command wins: later calls for the same
    /// command return `false` and keep the first message, so return
    /// `Flow::Cancel` too to keep later listeners from running. Leaving the
    /// failure unset and cancelling succeeds with result `1`; leaving both
    /// unset reports an unknown command. True when this call recorded the
    /// failure; false outside a `run_mod_command` listener, or when one is
    /// already recorded.
    #[access(WorldOnly)]
    fn mod_command_fail(&mut self, message: Text) -> Result<bool, TextFormError>;
    /// Side: server.
    /// Read a real player's inventory by UUID. Reads live slots when they are online,
    /// or the existing player file after pending saves finish. Refuses while the
    /// player is joining, dead or swapped out.
    #[access(WorldOnly)]
    fn server_player_inventory(
        &mut self,
        uuid: u128,
        kind: PlayerInventoryKind,
    ) -> Result<PlayerInventorySnapshot, PlayerInventoryError>;
    /// Side: server.
    /// Move the exact stack an inventory snapshot showed. Fills matching stacks before
    /// empty slots; a player inventory receives into its 36 main slots. The move can
    /// change one existing saved player file and a live player, or two live inventories.
    /// A move within one saved player can change both of their inventories in one write.
    /// Refuses with no change if the stack no longer matches, it cannot fit whole,
    /// or a required file write fails. Call outside a transaction and a player swap.
    #[access(WorldOnly)]
    fn server_move_inventory_stack(
        &mut self,
        request: &PlayerInventoryMove,
    ) -> Result<(), PlayerInventoryError>;
    /// Side: server.
    /// Take the exact stack an inventory snapshot showed out of one inventory, putting it nowhere:
    /// the caller holds it (the stack it passed) and hands it on with `server_give_inventory_stack`,
    /// in this game or, with regions on, in another region's through `schedule_entity_task`. Live or
    /// the existing player file, as `server_move_inventory_stack`. Refuses with no change if the slot
    /// no longer holds `expected`, or with `Elsewhere` for a player another region holds. Call
    /// outside a transaction and a player swap.
    #[access(WorldOnly)]
    fn server_take_inventory_stack(
        &mut self,
        uuid: u128,
        kind: PlayerInventoryKind,
        slot: u32,
        expected: &ItemStack,
    ) -> Result<(), PlayerInventoryError>;
    /// Side: server.
    /// Put one complete stack into one inventory where it fits whole: onto equal stacks first, then
    /// empty slots, the 36 main slots for a player inventory. Live or the existing player file, as
    /// `server_move_inventory_stack`. Refuses with no change if it cannot fit, or with `Elsewhere`
    /// for a player another region holds. Call outside a transaction and a player swap.
    #[access(WorldOnly)]
    fn server_give_inventory_stack(
        &mut self,
        uuid: u128,
        kind: PlayerInventoryKind,
        stack: &ItemStack,
    ) -> Result<(), PlayerInventoryError>;
    /// Side: server.
    /// Define or replace a view owned by the calling mod. Its ID is local to that mod.
    /// An identical definition does nothing. Replacing rules refreshes every selection of that ID.
    #[access(WorldOnly)]
    fn server_define_terrain_view(
        &mut self,
        id: u32,
        rules: &TerrainView,
    ) -> Result<(), TerrainViewError>;
    /// Side: server.
    /// Select the calling mod's view for this connected player and dimension, or release its
    /// selection with `None`. The first mod to select owns the slot until it releases it.
    /// The UUID can come from `player_login`, before a player has a world handle. A changed
    /// selection requeues terrain already sent in that dimension. Rules apply to both native and Wasm mods.
    #[access(WorldOnly)]
    fn player_set_terrain_view(
        &mut self,
        player: u128,
        dimension: &str,
        view: Option<u32>,
    ) -> Result<(), TerrainViewError>;
    /// Side: server.
    /// Whether `uuid` has an entry on the dedicated server's whitelist (`whitelist.json`), read
    /// live (Bukkit's `OfflinePlayer.isWhitelisted`). It answers for the entry, not the gate: an
    /// unlisted player is false even while the whitelist is off, and an entry stays true even when
    /// the whitelist is off. False on a client, on an integrated server and anywhere no server list
    /// is loaded. Read only; adding or removing entries is not part of this method.
    #[access(WorldOnly)]
    fn server_is_whitelisted(&self, uuid: u128) -> bool;
    /// Side: server.
    /// The profile of the player with this UUID, as the server knows it,
    /// never asked of Mojang: an online player's whole profile (the properties
    /// the player list gives, so with those `player_set_profile_property` set),
    /// else the user cache's name (`usercache.json`, a dedicated server's),
    /// without properties. None when neither knows them. For a current Mojang
    /// lookup, including an account the server has never seen, use
    /// [`Profiles::resolve_id`](crate::Profiles).
    #[access(WorldOnly)]
    fn profile_by_uuid(&self, uuid: u128) -> Option<GameProfile>;
    /// Side: server.
    /// The permission level, 0 to 4, a player with this UUID has or will get when they log in
    /// (`PlayerList.getProfilePermissions`: the operators' level, the single-player owner's 4
    /// when commands are allowed), for a mod that decides about a login in `player_login`,
    /// before `player_permission_level` has a `PlayerRef` to ask. The record of a player who is
    /// connected and not placed yet answers with the level it holds; for any other UUID it is the
    /// level the server would give them now. None when no server is open to players, and on a
    /// client.
    #[access(WorldOnly)]
    fn pre_login_permission_level(&self, uuid: u128) -> Option<u8>;
    /// Side: server.
    /// The whole saved player file of the player with this UUID (`players/data/<uuid>.dat`), as the
    /// vanilla player compound `PlayerDataStorage` loads, so a mod can copy or restore a player who
    /// is not online. None for no file, a file that does not read, a client, or a remote world. An
    /// online player reads as of their last save; their live state is `player_ender_chest` and the
    /// other player reads. Reads only.
    #[access(WorldOnly)]
    fn offline_player_data(&self, uuid: u128) -> Option<Compound>;
    /// Side: server.
    /// Writes `data` as the saved player file of the player with this UUID, replacing it whole, as
    /// `write_dat` writes a save. Refuses with nothing written: `NoServer` on a client or a remote
    /// world, `Online` while the player is connected, from the start of their login until the save
    /// of their leave is written (write them with the player writes instead), `Write` when the file
    /// cannot be written. Call it outside a transaction.
    #[access(WorldOnly)]
    fn set_offline_player_data(
        &mut self,
        uuid: u128,
        data: Compound,
    ) -> Result<(), OfflinePlayerDataRefusal>;
    /// Side: server.
    /// The statistics of the player with this UUID as their `players/stats/<uuid>.json` file
    /// holds them, in the text `player_statistics` returns (`ServerStatsCounter.toJson`:
    /// `{"stats":{"minecraft:mined":{"minecraft:stone":3},...},"DataVersion":n}`), so a mod
    /// can read the counters of a player who is not online (a stats command for an offline
    /// name, Paper's `OfflinePlayer#getStatistic`). A player who is online reads as of their last
    /// save, not their live counters: ask `player.statistics(host)` for them. None for a player
    /// with no stats file, a file that is not a `stats` object of whole numbers that fit an
    /// `i32`, a file over 4 MiB, and on a client or in a remote world. Reads only: the file is
    /// never written.
    #[access(WorldOnly)]
    fn offline_player_statistics(&self, uuid: u128) -> Option<String>;
    /// Side: server.
    /// Writes a fresh saved player file for a UUID that never joined (`players/data/<uuid>.dat`):
    /// empty inventory and ender chest, full health and food, the world's default game mode, the
    /// Overworld at the world spawn, and `bukkit.lastKnownName` set to `name`, so
    /// `set_offline_player_data` and the offline slot writes have a file to edit. When that
    /// player later joins, the engine loads the file as it does any returning player's. Refuses
    /// with nothing written: `Exists` when a file (or its backup) is there already, `Online`
    /// while the player is connected, `NoServer` on a client or a remote world, and `Write`
    /// when the file cannot be written. Call it outside a transaction.
    #[access(WorldOnly)]
    fn create_offline_player_data(
        &mut self,
        uuid: u128,
        name: &str,
    ) -> Result<(), OfflinePlayerDataRefusal>;
    /// Side: server.
    /// The profile of the player with this name, any case, as
    /// `profile_by_uuid` knows it: an online player's, else an unexpired
    /// user cache entry. Never asked of Mojang, and an unknown name is not
    /// made an offline player. For a current Mojang lookup, including an
    /// account the server has never seen, use
    /// [`Profiles::resolve_name`](crate::Profiles).
    #[access(WorldOnly)]
    fn profile_by_name(&self, name: &str) -> Option<GameProfile>;
    /// Side: server.
    /// The entries of one of the dedicated server's ban lists, in the list's order: name bans
    /// (`banned-players.json`, `BanListKind::Players`) or address bans (`banned-ips.json`,
    /// `BanListKind::Ips`). An expired ban stays listed until the server next checks it, as
    /// vanilla's list does. Read only: adding or removing a ban is not part of this method
    /// (Paper's `Bukkit.getBanList(type).getEntries()`). Empty on a client, on an integrated
    /// server and where no server list is loaded.
    #[access(WorldOnly)]
    fn server_ban_list(&self, kind: BanListKind) -> Vec<BanRecord>;
    /// Side: server.
    /// Adds a player to the dedicated server's whitelist (`whitelist.json`, saved at once), by UUID and name
    /// (Paper's `OfflinePlayer.setWhitelisted(true)`). Returns true when the entry was added. Returns false,
    /// changing nothing, when the UUID is already listed, when the name is not 1 to 16 ASCII letters, digits or
    /// underscores, and where no server list is loaded (a client, an integrated server). An online player is not
    /// kicked and the whitelist's on or off state is not changed.
    #[access(WorldOnly)]
    fn whitelist_add(&mut self, uuid: u128, name: &str) -> bool;
    /// Side: server.
    /// The entries of the dedicated server's whitelist (`whitelist.json`), in the list's order, each as a
    /// profile with its UUID and name and no properties (the file keeps none). Read only, live: Paper's
    /// `Bukkit.getWhitelistedPlayers()`. Empty on a client, on an integrated server and where no server list
    /// is loaded.
    #[access(WorldOnly)]
    fn server_whitelist(&self) -> Vec<GameProfile>;
    /// Side: server.
    /// Removes a player from the dedicated server's whitelist by UUID (`whitelist.json`, saved at once), as
    /// Paper's `OfflinePlayer.setWhitelisted(false)` does. Returns true when an entry was removed; false when
    /// the UUID was not listed or no server list is loaded (a client, an integrated server). An online player
    /// is not kicked and the whitelist's on or off state is not changed.
    #[access(WorldOnly)]
    fn whitelist_remove(&mut self, uuid: u128) -> bool;
    /// Side: server.
    /// When the player with this UUID last played, in milliseconds since the Unix epoch
    /// (Paper's `OfflinePlayer#getLastPlayed`): the current time for a player who is on now,
    /// else the time their player file was last saved (their leaving, or a periodic save of a
    /// player who has since gone). None when the server has no file for them, which is also how
    /// a mod tells a player who never joined (`OfflinePlayer#hasPlayedBefore` is
    /// `player_last_played(uuid).is_some()` for a player who is not on), and where no world is
    /// open to read from.
    #[access(WorldOnly)]
    fn player_last_played(&self, uuid: u128) -> Option<i64>;
    /// Side: server.
    /// Sends `player` their command tree again, as vanilla does on join, respawn, dimension
    /// change and an operator change: the tree their permission level may use, with the mods' say
    /// on it (a command whose check fails for them is left out). Only that player's client is sent
    /// a packet. Call it when a mod's answers for that player change: the permission node answers
    /// the server kept for that player (for their tree and `player_hide_node`) are asked again. The
    /// server asks every run of a gated command afresh, so a stale tree affects suggestions only.
    /// Refuses, sending nothing, with `PlayerWorldRefusal`: `Client`, `Stale` (no such player in
    /// the server's list, or a handle of an earlier open of the world) and `NoConnection` (a fake
    /// player).
    #[access(WorldOnly)]
    fn player_resend_command_tree(&mut self, player: PlayerRef) -> Result<(), PlayerWorldRefusal>;

    /// Answers the permission node `node` for the player `uuid` through the one selected handler.
    /// The built-in handler answers from the node's default, a custom one from its own policy.
    /// Online and offline UUIDs are both accepted. Refuses with `Unregistered` for a node that is
    /// not declared, `NotInitialized` before the server has gathered its nodes, and `InvalidInput`
    /// for too many contexts or a badly named one. A handler's failure (including its own
    /// `NotInitialized` or `Unregistered` for a declared node), a failed setup and a configured
    /// handler no mod provides are `HandlerFailed`, never a grant. Writes nothing, changes no
    /// operator level and does not fire `permissions_changed`.
    #[access(WorldOnly)]
    fn permission_query(
        &mut self,
        node: &PermissionNode,
        uuid: u128,
        contexts: &[PermissionContext],
    ) -> Result<PermissionValue, PermissionError>;

    /// Side: server.
    /// The operator level, 0 to 4, of the player `uuid`, online or offline: an online player's
    /// live level (as `player_permission_level` reads it), else the level the operator list
    /// (`ops.json` on a dedicated server, the world's operators on a LAN or single-player one)
    /// gives that UUID, else 0. A permission handler that grants by role or operator level reads
    /// it for players who are not online. None on a client.
    #[access(WorldOnly)]
    fn operator_level(&self, uuid: u128) -> Option<u8>;
    /// Side: server.
    /// Bans the player with this UUID, online or not, as `/ban` does: an entry in
    /// `banned-players.json` naming them `name`, made by `source` (empty: the calling mod's
    /// id), with `reason` (None: vanilla's default reason) until `until` (milliseconds since the
    /// Unix epoch, rounded up to a whole second as the file keeps it; None: for good). An online
    /// player is then disconnected with vanilla's
    /// `multiplayer.disconnect.banned`; the connection closes when the server next polls it.
    /// The entry written comes back. Refuses with nothing written: `NotDedicated` anywhere but a
    /// dedicated server, `AlreadyBanned` for a player with a ban that hasn't ended (the first
    /// stands; `unban_player` first to replace it), `Expired` for an `until` not in the future,
    /// `TooLong` for one further ahead than `player_ban_until` allows, `NotSaved` when
    /// `banned-players.json` could not be written (the ban would not survive a restart).
    #[access(WorldOnly)]
    fn ban_player(
        &mut self,
        uuid: u128,
        name: &str,
        reason: Option<&str>,
        source: &str,
        until: Option<i64>,
    ) -> Result<BanEntry, BanRefusal>;
    /// Side: server.
    /// Takes the player with this UUID off `banned-players.json`: whether they had a ban that
    /// hadn't ended. An ended one is dropped and answers false, where `/pardon` counts it until it
    /// is removed. False anywhere but a dedicated server.
    #[access(WorldOnly)]
    fn unban_player(&mut self, uuid: u128) -> bool;
    /// Side: server.
    /// Bans an IP address as `/ban-ip` does: an entry in `banned-ips.json` made by `source`
    /// (empty: the calling mod's id), with `reason` (None: vanilla's default) until `until`
    /// (milliseconds since the Unix epoch, rounded up to a whole second; None: for good). The
    /// entry keeps the canonical address (`::ffff:192.0.2.1` is `192.0.2.1`), and every existing
    /// entry is found however it spells the address, here, at login and in `unban_ip`, which takes
    /// them all off. Every online player
    /// connected from that address (in any spelling) is disconnected with vanilla's
    /// `multiplayer.disconnect.ip_banned`; their UUIDs come back. Refuses with nothing written: `NotDedicated` anywhere but a dedicated
    /// server, `InvalidAddress` for text that isn't an IP address, `AlreadyBanned` for an address
    /// with a ban that hasn't ended in any spelling, `Expired` for an `until` not in the future,
    /// `TooLong` for one further ahead than `player_ban_until` allows, `NotSaved` when
    /// `banned-ips.json` could not be written (the ban would not survive a restart).
    #[access(WorldOnly)]
    fn ban_ip(
        &mut self,
        address: &str,
        reason: Option<&str>,
        source: &str,
        until: Option<i64>,
    ) -> Result<Vec<u128>, BanRefusal>;
    /// Side: server.
    /// Takes an address off `banned-ips.json`, in every spelling: whether it had a ban that hadn't
    /// ended. An ended one is dropped and answers false, where `/pardon-ip` counts it until it is
    /// removed. False anywhere but a dedicated server and for text that isn't an IP address.
    #[access(WorldOnly)]
    fn unban_ip(&mut self, address: &str) -> bool;
    /// Side: server.
    /// The bans of `banned-players.json` that haven't ended, as `/banlist players` lists them.
    /// Empty anywhere but a dedicated server.
    #[access(WorldOnly)]
    fn bans(&self) -> Vec<BanEntry>;
    /// Side: server.
    /// The bans of `banned-ips.json` that haven't ended, as `/banlist ips` lists them. Empty
    /// anywhere but a dedicated server.
    #[access(WorldOnly)]
    fn ip_bans(&self) -> Vec<IpBanEntry>;
    /// Side: server.
    /// The ban of the player with this UUID, if they have one that hasn't ended. None anywhere
    /// but a dedicated server.
    #[access(WorldOnly)]
    fn ban_entry(&self, uuid: u128) -> Option<BanEntry>;
    /// Side: server.
    /// The ban of an IP address, if it has one that hasn't ended: the entry the login check
    /// would refuse that address with (another spelling of the same address, as `::1` and
    /// `0:0:0:0:0:0:0:1`, matches). None anywhere but a dedicated server.
    #[access(WorldOnly)]
    fn ip_ban_entry(&self, address: &str) -> Option<IpBanEntry>;
}
/// The client host's methods of the `players` area, implemented by the game and reached through [`crate::ClientHost`].
#[horizon_mod_api_macros::host_area]
pub trait PlayersClientHost {
    /// Side: client.
    /// For a client mod: a push added to the local player's velocity, in blocks a tick, as an
    /// explosion's knockback is (the window's player moves itself, as vanilla's client does). Each component is
    /// clamped to -4..4; a spectator, or a value that is not a number, is left alone.
    #[access(WorldOnly)]
    fn push_player(&mut self, kick: [f32; 3]);
    /// Side: client.
    /// For a client mod: chooses the local player's hotbar slot, `slot` (0 to 8), as
    /// `Inventory.setSelectedSlot` does for a number key. It sends nothing itself: the game
    /// sends the carried-item packet at the next tick's start at the latest, and before the
    /// packets of an attack, a use, an interact, a release, a drop and a continued block break
    /// (not before a block break start). Refused above 8 with `OutOfRange`, without a client
    /// world with `NoWorld`, and for a spectator with `Refused` (its number keys open the
    /// spectator menu), leaving the selection as it was.
    #[access(WorldOnly)]
    fn select_hotbar_slot(&mut self, slot: u8) -> Result<(), HotbarSlotError>;
    /// Side: client.
    /// For a client mod: the local player's collision exclusions, the client half of
    /// `EntityRef::set_collision_exclusions`, with the same boxes, rules and refusals (a client
    /// with no player of its own answers `Stale`). The client moves its player itself, so a mod
    /// sets the same boxes on both sides: the engine sends neither set to the other.
    #[access(WorldOnly)]
    fn set_collision_exclusions(
        &mut self,
        boxes: &[[f64; 6]],
    ) -> Result<(), CollisionExclusionsError>;
    /// Moves the window's player through `passage` (arismoko/horizon#3775), one its server told it of, as
    /// Immersive Portals' client does: its feet, where it was a tick ago (so the frames
    /// between two ticks do not jump), its velocity and its look come out at the far side,
    /// turned with the passage, and the server is told the passage and where the feet were.
    /// Nothing else of the player changes: on ground, fall distance, sprinting, what it
    /// uses. The server checks the move to there as any move, then answers with a position
    /// packet that changes nothing (all relative and zero), so the player keeps its velocity;
    /// as any position packet does, it stops mining (a passage crossed while mining aborts
    /// the dig). A refused crossing puts the player back where the server has it
    /// ([`Self::last_passage_refusal`] says why). One crossing at a time: the next waits
    /// for the server's answer. Refused, with nothing moved or sent, when not connected to
    /// a server, with no player, while riding, for a passage the window does not hold, when
    /// the feet are more than 20 blocks from the opening, and when a mod's
    /// `client_packet_send` cancels the crossing's payload.
    #[access(WorldOnly)]
    fn cross_passage(&mut self, passage: PassageId) -> Result<(), PassageCrossError>;
    /// Side: client.
    /// The server's refusal of the window's last crossing ([`Self::cross_passage`]) and the
    /// passage it named, until the next crossing; None when it was not refused or no answer
    /// came yet.
    #[access(WorldOnly)]
    fn last_passage_refusal(&self) -> Option<(PassageId, PassageCrossRefusal)>;
    /// Side: client.
    /// For a client mod: sets the local player's velocity, in blocks a tick, without sending
    /// any network packet (for predicted pushes such as conveyor belts and hover boots,
    /// typically called from `player_tick_pre`). Non-finite values, a spectator, or no local
    /// player leave the velocity unchanged.
    #[access(WorldOnly)]
    fn set_local_player_velocity(&mut self, velocity: [f64; 3]);
    /// Side: client.
    /// For a client mod: sets the local player's on-ground flag without sending any network
    /// packet (for predicted movement such as hover boots or conveyor lifts, typically called
    /// from `player_tick_pre`). A spectator or no local player is left alone.
    #[access(WorldOnly)]
    fn set_local_player_on_ground(&mut self, on_ground: bool);
    /// Side: client.
    /// For a client mod: moves the local player's feet to `position` on this client only, at
    /// once and without interpolating from where it was (for predicting a server teleport: show
    /// the landing at once, and the server's own teleport corrects it if it differs). Velocity,
    /// fall distance and look are left as they are. It gives no more than any client can
    /// already send: the server stays the one that decides where the player is. Sends nothing
    /// itself: the client's next tick reports the position to the server as it does any move (a
    /// move that small is still reported; while the view is another entity's the report waits
    /// for it to return), the server decides whether it accepts it, and a teleport it answers
    /// with applies as usual. This puts the player ahead of the server, so a mod using it is a
    /// cheat on servers that forbid it. Until the client has sent that report, a relative
    /// teleport counts from where the player was before the move, not from the moved position
    /// (vanilla counts from the client's own position). One that arrives after the report was
    /// sent counts from the moved position, even if the server sent it before the report
    /// reached it, as with any move still in flight. If a mod had already cancelled the reports
    /// of earlier movement, the place before the move is not the one the server holds, and such
    /// a teleport is off by that difference. When a client mod cancels this report in
    /// `client_packet_send`, it is retried every tick until one is sent. True when the player
    /// moved.
    /// Refused with nothing changed (false) when there is no local player, when it is dead,
    /// sleeping or riding, when a component is not finite, when the position is outside the
    /// range the server accepts (x and z within 3.0E7, y within 2.0E7), more than 128 blocks
    /// from where the player is, or in a chunk the client has not loaded.
    #[access(WorldOnly)]
    fn set_local_player_position(&mut self, position: [f64; 3]) -> bool;
    /// Side: client.
    /// For a client mod: sets the local player's raw glide flag
    /// (`LivingEntity.startFallFlying`), typically from `player_tick_pre` so the tick's own
    /// glide detection sends `START_FALL_FLYING` as a jump-started glide does. Does not run
    /// `Player.tryToStartFallFlying` eligibility checks (glider item, ground, flight,
    /// levitation, fluid or vehicle); this is a client prediction that the server may clear.
    /// True when the client has a local player; false otherwise.
    #[access(WorldOnly)]
    fn start_local_player_gliding(&mut self) -> bool;
    /// Side: client.
    /// The local player's chest armor stack (armor slot 1, container slot 561), `None` when
    /// there is no logged-in client world or the chest armor slot is empty.
    #[access(ClientSetup)]
    fn local_chest_armor(&self) -> Option<ItemStack>;
    /// Side: client.
    /// The local player's stack in `slot` (`LivingEntity.getItemBySlot`): the selected hotbar
    /// stack, the off hand or a worn armor piece. `None` when the slot is empty, for `Body` and
    /// `Saddle`, which a player has not, and outside a logged-in client world. This is the
    /// client's own copy, and it sends nothing.
    #[access(ClientSetup)]
    fn local_equipment(&self, slot: EquipmentSlot) -> Option<ItemStack>;
    /// Side: client.
    /// Swap the local player's chest armor (container slot 561) with an inventory slot
    /// `slot` (0..36) using pickup clicks, as a player dragging the chest armor would. True
    /// when the swap was made (the chest armor stack changed); false, with nothing changed,
    /// outside a logged-in client world, for a slot past the 36, for a spectator, while the
    /// hand holds a stack, or when the creative screen or a non-inventory container (chest,
    /// furnace, crafting table, etc.) is open — chest armor slot 561 is clickable only while
    /// the player's own inventory menu is active. Horizon's default mode (integrated
    /// singleplayer and multiplayer) runs over `remote`, so each click goes out as a
    /// `ContainerClick`; otherwise the click is applied locally and nothing is sent. Returns
    /// `true` only when the chest armor stack changed versus the value before the swap —
    /// swapping two identical stacks returns `false`.
    #[access(WorldOnly)]
    fn swap_chest_armor(&mut self, slot: u8) -> bool;
    /// Side: client.
    /// The local player's view as yaw and pitch (degrees), in the same form
    /// [`Self::set_local_rotation`] stores: yaw unwrapped (the server wraps it) and pitch
    /// clamped to -90..90. This is the client's current live view angles: a mod set, one set by
    /// the mouse each frame and one the server teleported alike all read back here. None outside
    /// a client world; it sends nothing.
    #[access(ClientSetup)]
    fn local_rotation(&self) -> Option<[f32; 2]>;
    /// Side: client.
    /// The local player's selected hotbar slot (`Inventory.getSelectedSlot`), 0 to 8, the one
    /// `ClientHost::select_hotbar_slot` chooses. None outside a logged-in client world. It reads
    /// this window's player, sends no packet.
    #[access(ClientSetup)]
    fn local_selected_slot(&self) -> Option<u8>;
    /// Side: client.
    /// Sets the local player's head yaw (`Entity.setYHeadRot`) without wrapping, leaving the
    /// previous head yaw untouched. The local body model is built first if it has not been;
    /// the view yaw and body yaw are not changed. `NotFinite`, changing nothing, for a NaN or
    /// infinite value; `NoWorld` outside a logged-in client world or without a local player.
    /// Sends nothing.
    #[access(WorldOnly)]
    fn set_local_head_yaw(&mut self, yaw: f32) -> Result<(), LocalRotationError>;
    /// Side: client.
    /// Sets the local player's previous-frame head yaw (`Entity.yHeadRotO`) without wrapping,
    /// leaving the current head yaw untouched. `NotFinite`, changing nothing, for a NaN or
    /// infinite value; `NoWorld` outside a logged-in client world or without a local player.
    /// Sends nothing.
    #[access(WorldOnly)]
    fn set_local_head_yaw_previous(&mut self, yaw: f32) -> Result<(), LocalRotationError>;
    /// Side: client.
    /// Sets the head pitch the local player's model is drawn with, in degrees, positive down
    /// (`Entity.setXRot`, so `% 360` and clamped to -90..90): the head, and the arms that follow
    /// it (a drawn bow, a spyglass). The player's look is not changed: the camera, the
    /// first-person hands, the reach and what the server is told stay as they are
    /// ([`ClientViewClientHost::set_local_rotation`](super::ClientViewClientHost::set_local_rotation)
    /// is what turns those). The previous shown pitch is left alone. As the head yaw of
    /// [`Self::set_local_head_yaw`], it lasts until the next client tick, which eases back to
    /// the look from it: set it every tick, from `client_tick_post`, to hold it. `NotFinite`,
    /// changing nothing, for a NaN or infinite value; `NoWorld` outside a logged-in client world
    /// or without a local player. Sends nothing.
    #[access(WorldOnly)]
    fn set_local_head_pitch(&mut self, pitch: f32) -> Result<(), LocalRotationError>;
    /// Side: client.
    /// Sets the previous-frame pitch the model is drawn from (`Entity.xRotO`), as given, leaving
    /// the current shown pitch and the look alone. Lasts until the next client tick, as
    /// [`Self::set_local_head_pitch`] does. `NotFinite`, changing nothing, for a NaN or infinite
    /// value; `NoWorld` outside a logged-in client world or without a local player. Sends
    /// nothing.
    #[access(WorldOnly)]
    fn set_local_head_pitch_previous(&mut self, pitch: f32) -> Result<(), LocalRotationError>;
    /// Side: client.
    /// Sets the local player's body yaw (`LivingEntity.setYBodyRot`) without wrapping, leaving
    /// the previous body yaw untouched. The local body model is built first if it has not been.
    /// `NotFinite`, changing nothing, for a NaN or infinite value; `NoWorld` outside a logged-in
    /// client world or without a local player. Sends nothing.
    #[access(WorldOnly)]
    fn set_local_body_yaw(&mut self, yaw: f32) -> Result<(), LocalRotationError>;
    /// Side: client.
    /// Sets the local player's previous-frame body yaw (`LivingEntity.yBodyRotO`) without
    /// wrapping, leaving the current body yaw untouched. `NotFinite`, changing nothing, for a
    /// NaN or infinite value; `NoWorld` outside a logged-in client world or without a local
    /// player. Sends nothing.
    #[access(WorldOnly)]
    fn set_local_body_yaw_previous(&mut self, yaw: f32) -> Result<(), LocalRotationError>;
    /// Side: client.
    /// The local player's 36 main inventory slots (`Inventory.getItems`), hotbar first (0 to 8),
    /// the off hand, armor, the crafting grid and the cursor excluded; each slot `None` when it is
    /// empty. This is the client's own copy, as the hotbar and the inventory screen draw it, not
    /// the server's. None outside a logged-in client world. It sends no packet.
    #[access(ClientSetup)]
    fn local_inventory(&self) -> Option<Vec<Option<ItemStack>>>;
    /// Side: client.
    /// The local player's synced progress on advancement `id`, as the same
    /// [`AdvancementProgress`] snapshot the server read
    /// `player_advancement_progress` returns: the criteria the client holds, in
    /// the order it holds them, each with its stored grant date
    /// (`yyyy-MM-dd HH:mm:ss Z`) or `None`, the requirement groups, the number
    /// of satisfied groups, and `done`; an empty requirements list is not
    /// done. A held but untouched advancement returns every criterion with
    /// `obtained_at: None`, `completed_requirements == 0`, and `done == false`.
    /// `None` outside a logged-in client world, before the tree is sent, and
    /// for an id the client does not hold: unknown, withheld, removed, or
    /// dropped because its parent chain never reached a root. `None` means
    /// unknown here, never not started. It reads only what the server already
    /// sent this client, sends no packet, and grants or revokes nothing. The
    /// snapshot is owned: later packets do not change one already read.
    #[access(ClientSetup)]
    fn local_advancement_progress(&self, id: &Identifier) -> Option<AdvancementProgress>;
    /// Side: client.
    /// The ids of the advancements this client holds, in tree order. `None`
    /// outside a logged-in client world. The result is exactly the set of ids
    /// `local_advancement_progress` answers `Some` for at that moment: held,
    /// untouched, partially done, and done advancements are all listed, and
    /// the caller filters by reading progress for each id it cares about.
    /// Order is tree order, the order of the client's advancement tree as the
    /// screen holds it, stable across calls while the tree does not change.
    /// It is not sorted, and it is not grouped by tab. A logged-in client
    /// that holds nothing yet, including before the tree arrives, returns
    /// `Some` of an empty list, because the set of readable ids is empty
    /// rather than unknown to the caller. The list is owned: later packets,
    /// removals, and resets do not change a list already read, and the next
    /// call reflects the new tree. It reads only what the server already
    /// sent this client, sends no packet, grants or revokes nothing, and
    /// needs no wire change, so a withheld advancement stays withheld
    /// exactly as it does today.
    #[access(ClientSetup)]
    fn local_advancement_ids(&self) -> Option<Vec<Identifier>>;
    /// Side: client.
    /// Whether the local player glides with an elytra (`Player.isFallFlying`): the shared
    /// fall-flying flag, which the server owns and syncs back. False outside a logged-in client
    /// world; it reads this window's player and sends nothing.
    #[access(ClientSetup)]
    fn local_is_fall_flying(&self) -> bool;
    /// Side: client.
    /// Whether the local player swims (`Player.isSwimming`): the swimming state the game keeps
    /// for the player's body, which the pose follows. False outside a logged-in client world; it
    /// reads this window's player and sends nothing.
    #[access(ClientSetup)]
    fn local_is_swimming(&self) -> bool;
    /// Side: client.
    /// Whether the local player flies (`Abilities.flying`): creative flight, which the player's
    /// abilities carry. False outside a logged-in client world; it reads this window's player and
    /// sends nothing.
    #[access(ClientSetup)]
    fn local_is_flying(&self) -> bool;
    /// Side: client.
    /// Whether the local player stands on the ground (`Entity.onGround`): the last move's own
    /// answer, as the game's movement writes it. False outside a logged-in client world; it reads
    /// this window's player and sends nothing.
    #[access(ClientSetup)]
    fn local_is_on_ground(&self) -> bool;
    /// Side: client.
    /// Uses the local player's held item on the block at `pos` (`MultiPlayerGameMode
    /// .performUseItemOn`), as a right click on that block does: the server gets the
    /// `ServerboundUseItemOnPacket` for the hand (`offhand` for the off hand, the main hand
    /// otherwise), the block `pos`, the face (`0..=5`; a face above `5` is refused, sending
    /// nothing), the cursor at the centre of the block, not inside the block, and sequence 0
    /// (a fixed sequence 0, not incremented per use). Nothing is predicted on this client: the
    /// block's use, a placement and the arm swing follow the server's answer, as they do for a
    /// click whose block the game cannot predict. True when the packet was queued for the
    /// server; false, sending nothing, outside a logged-in client world, for a face above `5`,
    /// or when a mod's `client_packet_send` cancels it. Horizon's default mode (integrated
    /// singleplayer and multiplayer) runs over `remote`, so the `UseItemOn` packet is queued;
    /// otherwise nothing is sent.
    #[access(WorldOnly)]
    fn send_use_item_on(&mut self, pos: [i32; 3], face: u8, offhand: bool) -> bool;
    /// Side: client.
    /// Asks the server to move the camera to the player `uuid` names, as the high and low
    /// halves of its UUID (`ServerboundTeleportToEntityPacket`), the way the spectator menu's
    /// Teleport to Player does: a spectator's request, which the server answers by attaching
    /// the camera to that player. Refused, sending nothing, with no logged-in client world,
    /// when the local player is not a spectator, or when a mod's `client_packet_send` cancels
    /// it.
    #[access(WorldOnly)]
    fn send_spectator_teleport(&mut self, uuid: [u64; 2]) -> bool;
    /// Side: client.
    /// Swaps the local player's main inventory slots `slot_a` and `slot_b`
    /// ([`Self::local_inventory`]'s order: the hotbar 0 to 8 first, then the
    /// backpack 9 to 35), so a mod moves a stack between the backpack and the
    /// hotbar the way a player moves it. True when the swap was made; false, with
    /// nothing changed, outside a logged-in client world, for a slot outside
    /// 0..36, for the same slot twice, for a spectator (its number keys open the
    /// spectator menu) or while the hand holds a stack (the clicks need it empty),
    /// or while the creative screen is open. A hotbar key swaps with one SWAP
    /// click; two backpack slots use hotbar slot 0 as a 3-SWAP bridge (slot 0
    /// restored). The swaps are not atomic: if a click fails or another mod
    /// cancels it through `client_packet_send`, some slots may already have
    /// changed. Works with chests, furnaces and crafting tables when both slots
    /// map into the open menu (slot 561 is not required).
    #[access(WorldOnly)]
    fn swap_inventory_slots(&mut self, slot_a: u8, slot_b: u8) -> bool;
}
/// The handles' reads of the `players` area, implemented by the game and reached through [`Backend`].
// hidden: a handle's backend, reached through `Backend`; mods call the handle, never this trait
#[doc(hidden)]
#[horizon_mod_api_macros::host_area]
pub trait PlayersBackend {
    /// Side: server.
    /// Original UUID while its clone hook is active, otherwise None.
    #[access(WorldOnly)]
    fn original_player_uuid(&self, original_player: OriginalPlayerRef) -> Option<u128>;
    /// Side: server.
    /// Original position before the data copy, otherwise None.
    #[access(WorldOnly)]
    fn original_player_position(&self, original_player: OriginalPlayerRef) -> Option<[f64; 3]>;
    /// Side: server.
    /// Original dimension before the data copy, otherwise None.
    #[access(WorldOnly)]
    fn original_player_dimension(&self, original_player: OriginalPlayerRef) -> Option<Identifier>;
    /// Side: server.
    /// Original level before the data copy, otherwise None.
    #[access(WorldOnly)]
    fn original_player_level(&self, original_player: OriginalPlayerRef) -> Option<LevelRef>;
    /// Side: server.
    /// Original inventory slot: 0..35 main, 100..103 feet through head, -106 offhand.
    /// None for an empty or invalid slot or an expired clone hook.
    #[access(WorldOnly)]
    fn original_player_inventory_slot(
        &self,
        original_player: OriginalPlayerRef,
        slot: i32,
    ) -> Option<ItemStack>;
    /// Side: server.
    /// Original health at death or End return; None after the clone hook.
    #[access(WorldOnly)]
    fn original_player_health(&self, original_player: OriginalPlayerRef) -> Option<f32>;
    /// Side: server.
    /// Original experience at death or End return; None after the clone hook.
    #[access(WorldOnly)]
    fn original_player_experience(
        &self,
        original_player: OriginalPlayerRef,
    ) -> Option<PlayerExperience>;
    /// Side: server.
    /// Original active effects at death or End return; None after the clone hook.
    #[access(WorldOnly)]
    fn original_player_effects(
        &self,
        original_player: OriginalPlayerRef,
    ) -> Option<Vec<ActiveEffect>>;
    /// Side: server.
    /// Read one registered custom book's authoritative flags. A fresh book
    /// returns the default pair; an unavailable player or unregistered key
    /// returns None. This never reads a vanilla ordinal or pending client intent.
    #[access(WorldOnly)]
    fn player_recipe_book_settings(
        &self,
        player: PlayerRef,
        book: &RecipeBookTypeKey,
    ) -> Option<RecipeBookSettings>;
    /// Side: server.
    /// The IP address the player connects from, without the port (behind a
    /// Velocity proxy, the address the proxy forwards). Displaced connected
    /// players keep their address; an acting player with no known connection
    /// has an empty address. None for a stale or unavailable player.
    #[access(WorldOnly)]
    fn player_address(&self, player: PlayerRef) -> Option<String>;
    /// Side: server.
    /// The host and port the player's client typed to connect (the handshake's address: the
    /// name a server with several, or a host a mod announces a pack URL under, was reached by),
    /// where `player_address` gives the IP they connect from. A transfer's is the one the
    /// transferring server gave. The host is cut at its first NUL, where a proxy appends its own
    /// data. None for a stale or unavailable player, a player with no connection of their own
    /// (a fake player, the single-player owner) and a client that typed nothing.
    #[access(WorldOnly)]
    fn player_connect_address(&self, player: PlayerRef) -> Option<ConnectAddress>;
    /// Side: server.
    /// The network protocol number of the release the player's client is on: 769 for a 1.21.4
    /// client on a server that accepts older ones, `game_protocol_version` for a client on this
    /// build's own release and for the player running the server. Behind a Horizon proxy that
    /// translates, it is still the client's own number, where `player_handshake` hears the
    /// proxy's. None for a stale or unavailable player and one with no client (a fake player).
    #[access(WorldOnly)]
    fn player_protocol_version(&self, player: PlayerRef) -> Option<i32>;
    /// Side: server.
    /// The stable name of a connected or acting player. None for a stale or
    /// unavailable player; displaced online players retain their identity.
    #[access(WorldOnly)]
    fn player_name(&self, player: PlayerRef) -> Option<String>;
    /// Side: server.
    /// `ServerPlayer.getGameProfile`: the UUID, name and login properties (skin
    /// `textures` included) of a connected or acting player. An offline-mode
    /// player has no properties, and `player_set_profile_property` does not
    /// change them: what a mod sets is published to other players and read by
    /// `profile_by_uuid` and `profile_by_name`. None for a stale or unavailable
    /// player.
    #[access(WorldOnly)]
    fn player_profile(&self, player: PlayerRef) -> Option<GameProfile>;
    /// Side: both.
    /// The level the online player is in (`ServerPlayer.level`): on an integrated
    /// server or dedicated server, the player's current dimension; on a client,
    /// the client's level. None for a stale or unavailable player.
    #[access(WorldOnly)]
    fn player_level(&self, player: PlayerRef) -> Option<LevelRef>;
    /// Side: both.
    /// The dimension the online player is in (`ServerPlayer.level().dimension()`):
    /// `minecraft:overworld`, `minecraft:the_nether`, ... None for a stale
    /// or unavailable player.
    #[access(WorldOnly)]
    fn player_dimension(&self, player: PlayerRef) -> Option<Identifier>;
    /// Side: both.
    /// `Inventory.getSelectedSlot`: the hotbar slot the player holds, 0..9. On a client,
    /// [`crate::ClientHost::select_hotbar_slot`] chooses it.
    #[access(WorldOnly)]
    fn player_selected_slot(&self, player: PlayerRef) -> Option<usize>;
    /// Side: both.
    /// A player's current supported menu. Refuses crafting tables, merchants,
    /// workstations, lecterns, mounts and menus with hidden slots; also refuses
    /// clients, stale players and players whose state is swapped out.
    #[access(WorldOnly)]
    fn player_container_menu(&self, player: PlayerRef) -> Option<MenuRef>;
    /// Side: server.
    /// Every group the player waits on and its ticks left, ordered by
    /// group.
    #[access(WorldOnly)]
    fn player_item_cooldowns(&self, player: PlayerRef) -> Option<Vec<ItemCooldown>>;
    /// Side: server.
    /// `ItemCooldowns.isOnCooldown`: whether `group` still has time to run.
    #[access(WorldOnly)]
    fn player_has_item_cooldown(&self, player: PlayerRef, group: &str) -> Option<bool>;
    /// Side: server.
    /// `ItemCooldowns.getCooldownPercent(group, 0)`: what is left of the
    /// group's cooldown, from 1 (just started) to 0 (none).
    #[access(WorldOnly)]
    fn player_item_cooldown_percent(&self, player: PlayerRef, group: &str) -> Option<f32>;
    /// Side: server.
    /// `Player.getAttackStrengthScale(partial)`: the charge the player's next
    /// `Player.attack` reads, from 0 (just swung) to 1 (full), where `partial`
    /// (vanilla reads 0.5) is how far between ticks the read is. It is
    /// `(attackStrengthTicker + partial) / getCurrentItemAttackStrengthDelay()`,
    /// the delay from the attack speed attribute and the main-hand item.
    /// A direct `attack_entity` runs before `Player.attack` resets the ticker.
    /// At a later secondary hit or projectile impact this reads the current
    /// cooldown, which may have changed since the swing. 1.0 under 1.8.9 rules,
    /// which have no cooldown. None for a stale or unavailable player.
    #[access(WorldOnly)]
    /// Non-finite partial ticks return `None`; finite partials are not restricted.
    fn player_attack_strength_scale(&self, player: PlayerRef, partial: f32) -> Option<f32>;
    /// Side: server.
    /// `LivingEntity.attackStrengthTicker`: ticks since the player's last attack or item swap,
    /// read as an integer (not synced to clients). None for a stale or unavailable player.
    #[access(WorldOnly)]
    fn player_attack_strength_ticker(&self, player: PlayerRef) -> Option<i32>;
    /// Side: server.
    /// `Player.takeXpDelay`: the ticks before the player can take the next
    /// experience orb.
    #[access(WorldOnly)]
    fn player_exp_cooldown(&self, player: PlayerRef) -> Option<u32>;
    /// Side: server.
    /// The player's `WardenSpawnTracker.cooldownTicks`: the ticks left
    /// during which sculk shriekers they set off, or set off near them,
    /// don't warn. `Some(0)` when no cooldown is running. None for a
    /// stale, offline, or displaced player.
    #[access(WorldOnly)]
    fn player_warden_warning_cooldown(&self, player: PlayerRef) -> Option<u32>;
    /// Side: server.
    /// The player's `WardenSpawnTracker.warningLevel`: how close they are
    /// to a warden spawn, as stored. None for a stale, offline, or
    /// displaced player.
    #[access(WorldOnly)]
    fn player_warden_warning_level(&self, player: PlayerRef) -> Option<i32>;
    /// Side: both.
    /// The dimension and block of the player's last death
    /// (`Player.getLastDeathLocation`).
    #[access(WorldOnly)]
    fn player_last_death_location(&self, player: PlayerRef) -> Option<GlobalPos>;
    /// Side: both.
    /// `FoodData.needsFood`: the food level is below 20.
    #[access(WorldOnly)]
    fn player_needs_food(&self, player: PlayerRef) -> Option<bool>;
    /// Side: both.
    /// `FoodData.hasEnoughFood`: the food level is above 6, enough to
    /// sprint.
    #[access(WorldOnly)]
    fn player_has_enough_food(&self, player: PlayerRef) -> Option<bool>;
    /// Side: both.
    /// `Player.canEat(always)`: an invulnerable player (creative), `always`
    /// (food that can always be eaten) or a food level below 20.
    #[access(WorldOnly)]
    fn player_can_eat(&self, player: PlayerRef, always: bool) -> Option<bool>;
    /// Side: both.
    /// `Player.experienceLevel`, `experienceProgress` and `totalExperience`.
    #[access(WorldOnly)]
    fn player_experience(&self, player: PlayerRef) -> Option<PlayerExperience>;
    /// Side: both.
    /// `Player.getXpNeededForNextLevel`: the points the current level needs
    /// to fill.
    #[access(WorldOnly)]
    fn player_xp_needed_for_next_level(&self, player: PlayerRef) -> Option<i32>;
    /// Side: server.
    /// The player's permission level, 0 to 4 (`Player.permissions()`,
    /// `PlayerList.getProfilePermissions`): an op's level, the
    /// single-player owner's 4 with commands allowed. A displaced connected
    /// player keeps their permission level even while their body is unavailable.
    /// None for a stale or unavailable player.
    #[access(WorldOnly)]
    fn player_permission_level(&self, player: PlayerRef) -> Option<u8>;
    /// Side: server.
    /// `MinecraftServer.isSingleplayerOwner`: whether `player` is the integrated
    /// server's owner, comparing the connected player's name with the launch
    /// profile's name ignoring case (UUIDs are not compared, and permission
    /// level does not affect the answer). `false` on a dedicated server, on a
    /// client, or for a stale or unavailable handle.
    #[access(WorldOnly)]
    fn player_is_singleplayer_owner(&self, player: PlayerRef) -> bool;
    /// Side: server.
    /// `Player.hasInfiniteMaterials`: the `abilities.instabuild` ability.
    #[access(WorldOnly)]
    fn player_has_infinite_materials(&self, player: PlayerRef) -> Option<bool>;
    /// Side: server.
    /// `Player.canUseGameMasterBlocks`: `abilities.instabuild` and a
    /// permission level of at least 2, as command blocks, structure blocks
    /// and jigsaws ask.
    #[access(WorldOnly)]
    fn player_can_use_game_master_blocks(&self, player: PlayerRef) -> Option<bool>;
    /// Side: server.
    /// `ServerPlayerGameMode.getPreviousGameModeForPlayer`: the mode the
    /// player last left (`previousPlayerGameType`, saved with the player), or
    /// `Some(None)` when they never changed mode. None for a stale or
    /// unavailable player.
    #[access(WorldOnly)]
    fn player_previous_game_mode(&self, player: PlayerRef) -> Option<Option<GameMode>>;
    /// Side: both.
    /// `Player.isSecondaryUseActive`: whether the player uses items and
    /// blocks as with sneak held, as vanilla reads it from the shift-key
    /// flag (the same read as `EntityRef::is_shift_key_down`). None for a
    /// stale or unavailable player.
    #[access(WorldOnly)]
    fn player_is_secondary_use_active(&self, player: PlayerRef) -> Option<bool>;
    /// Side: server.
    /// Whether a live player handle names a connectionless actor.
    #[access(WorldOnly)]
    fn player_is_fake(&self, player: PlayerRef) -> Option<bool>;
    /// Side: server.
    /// `Player.mayUseItemAt(pos, face, stack)`: whether the player may use `stack` at `pos`, the
    /// block it would be placed in when clicked on its `face`. A player who may build (survival,
    /// creative) always may; an adventure or spectator player only with a stack whose
    /// `can_place_on` component matches the clicked block, the one `pos` lies against. The game's
    /// own use runs the same check (`ItemStack.useOn`, buckets). None for a stale or unavailable
    /// player, and for one in another level than the one in place.
    #[access(WorldOnly)]
    fn player_may_use_item_at(
        &self,
        player: PlayerRef,
        pos: [i32; 3],
        face: BlockFace,
        stack: &ItemStack,
    ) -> Option<bool>;
    /// Side: server.
    /// `ServerLevel.mayInteract(player, pos)`: whether spawn protection and the
    /// world border permit interaction at this block. This is one check to use
    /// before a player-directed write, alongside any applicable build and item
    /// rules. None for a stale or unavailable player or one in another level
    /// than the one in place.
    #[access(WorldOnly)]
    fn player_may_interact(&self, player: PlayerRef, pos: [i32; 3]) -> Option<bool>;
    /// Side: server.
    /// `ServerPlayer.canHarmPlayer(other)`: whether `player` may hurt `other`: the `pvp` game
    /// rule is on, and their teams allow it (allies on a team without friendly fire cannot,
    /// `Player.canHarmPlayer`). Attacks, arrows and tridents ask the same. None when either
    /// handle is stale or unavailable.
    #[access(WorldOnly)]
    fn player_can_harm(&self, player: PlayerRef, other: PlayerRef) -> Option<bool>;
    /// Side: server.
    /// `ServerPlayer.getRespawnConfig`: where the player comes back after dying: a bed, a
    /// respawn anchor or a `/spawnpoint`, with the yaw they face and whether it is forced.
    /// `Some(None)` when they have none and respawn at the world spawn. None for a stale or
    /// unavailable player.
    #[access(WorldOnly)]
    fn player_respawn_config(&self, player: PlayerRef) -> Option<Option<PlayerRespawnConfig>>;
    /// Side: server.
    /// `ServerPlayer.isTextFilteringEnabled`: the text-filtering option the player's client
    /// announced (`ClientInformation.textFilteringEnabled`). False for the player running the
    /// server and for an acting player with no connection, as for a client that sent none. None
    /// for a stale or unavailable player.
    #[access(WorldOnly)]
    fn player_text_filtering(&self, player: PlayerRef) -> Option<bool>;
    /// Side: server.
    /// The connected player's latest language code from `ClientInformation.language`,
    /// such as `en_us`. The client supplies this string. None for a stale or unavailable
    /// player or one without a client, including a fake player.
    #[access(WorldOnly)]
    fn player_locale(&self, player: PlayerRef) -> Option<String>;
    /// Side: server.
    /// Whether `player_set_sleep_ignored` left the player out of the night's sleep count. False
    /// for a player never ignored. None for a stale handle or a player who isn't online.
    #[access(WorldOnly)]
    fn player_sleep_ignored(&self, player: PlayerRef) -> Option<bool>;
    /// Side: server.
    /// Whether the player counts in the night's sleep count (`SleepStatus.update`): not a
    /// spectator, not a fake player, and not left out through `player_set_sleep_ignored` while
    /// out of bed. None for a stale or unavailable player.
    #[access(WorldOnly)]
    fn player_counts_for_sleep(&self, player: PlayerRef) -> Option<bool>;
    /// Side: server.
    /// `Player.getSleepTimer` (`sleepCounter`): the ticks the player has been in bed, 100 once
    /// asleep long enough (`isSleepingLongEnough`, what the night skip waits for), then
    /// counting up 101 to 109 and back to 0 once they are up. None for a stale or unavailable
    /// player.
    #[access(WorldOnly)]
    fn player_sleep_timer(&self, player: PlayerRef) -> Option<u32>;
    /// Side: both.
    /// `Inventory.items`: the non-empty main inventory stacks in slot order, including
    /// their components. None for a stale or unavailable player; on clients only the
    /// local player's inventory is available.
    #[access(WorldOnly)]
    fn player_inventory(&self, player: PlayerRef) -> Option<Vec<ItemStack>>;
    /// Side: server.
    /// The player's non-empty inventory slots by `Inventory`'s numbers, with their
    /// components: 0 to 35 the main inventory (0 to 8 the hotbar), 36 feet, 37 legs, 38
    /// chest, 39 head, 40 the off hand, 41 body and 42 saddle
    /// (`Inventory.EQUIPMENT_SLOT_MAPPING`), lowest first. The numbers
    /// `player_set_inventory_slot` takes, and for 0 to 35 the `Slot` of a saved player's
    /// `Inventory` list. A stack that does not convert for mods (an item the world lacks) is left
    /// out, and its slot refuses a stack as `Unreadable`. None for a player that is not online
    /// (stale handle) and on a client.
    #[access(WorldOnly)]
    fn player_inventory_slots(&self, player: PlayerRef) -> Option<Vec<(u32, ItemStack)>>;
    /// Side: server.
    /// The player's non-empty ender chest slots (`Player.getEnderChestInventory`, 27 slots
    /// numbered 0 to 26 as the `Slot` of a saved player's `EnderItems`), lowest first. None for
    /// a stale or unavailable player and on a client.
    #[access(WorldOnly)]
    fn player_ender_chest(&self, player: PlayerRef) -> Option<Vec<(u32, ItemStack)>>;
    /// Side: server.
    /// The compound mods keep on a server player (NeoForge's `Entity.getPersistentData`),
    /// saved in their file as `NeoForgeData` beside the keys the game keeps; empty when there
    /// is none. None for a stale or unavailable player and on a client.
    #[access(WorldOnly)]
    fn player_persistent_data(&self, player: PlayerRef) -> Option<Compound>;
    /// Side: both.
    /// `ServerPlayerGameMode.getGameModeForPlayer`; Paper `HumanEntity#getGameMode`.
    /// None for stale, offline or unavailable players (including displaced outer players).
    #[access(WorldOnly)]
    fn player_game_mode(&self, player: PlayerRef) -> Option<GameMode>;
    /// Side: server.
    /// Whether other entities collide with and push the player (Paper's `Player.isCollidable`),
    /// by the rule `EntitySelector.pushableBy` applies: a spectator never does, and neither does a
    /// player on a team whose collision rule is `never`. The team's `pushOwnTeam` and
    /// `pushOtherTeams` rules still count as collidable. `None` for a stale or unavailable player.
    #[access(WorldOnly)]
    fn player_is_collidable(&self, player: PlayerRef) -> Option<bool>;
    /// Side: both.
    /// `Player.isCreative`; Paper `HumanEntity#getGameMode`.
    #[access(WorldOnly)]
    fn player_is_creative(&self, player: PlayerRef) -> Option<bool>;
    /// Side: both.
    /// `Player.isSpectator`; Paper `HumanEntity#getGameMode`.
    #[access(WorldOnly)]
    fn player_is_spectator(&self, player: PlayerRef) -> Option<bool>;
    /// Side: both.
    /// `Player.mayBuild`; Paper `HumanEntity#getGameMode`.
    #[access(WorldOnly)]
    fn player_may_build(&self, player: PlayerRef) -> Option<bool>;
    /// Side: both.
    /// `FoodData.getFoodLevel/getSaturationLevel/getExhaustionLevel`; Paper
    /// `HumanEntity#getFoodLevel/getSaturation/getExhaustion`. None until the
    /// guest's body exists, as well as for stale or unavailable players.
    #[access(WorldOnly)]
    fn player_food(&self, player: PlayerRef) -> Option<PlayerFood>;
    /// Side: both.
    /// `Player.getAbilities`; Paper `Player#getAllowFlight/isFlying/getFlySpeed/getWalkSpeed`.
    #[access(WorldOnly)]
    fn player_abilities(&self, player: PlayerRef) -> Option<PlayerAbilities>;
    /// Side: both.
    /// `IPlayerExtension.mayFly` (NeoForge): whether the player may start flying, by game mode
    /// or ability. Read this rather than `player_abilities`' `may_fly`, which a creative-flight
    /// attribute would not show; Horizon has no such attribute yet, so today the two agree.
    /// None for a stale or unavailable player.
    #[access(WorldOnly)]
    fn player_may_fly(&self, player: PlayerRef) -> Option<bool>;
    /// Side: both.
    /// Whether `entity` is within the player's reach by the server's rule
    /// `reach` ([`EntityReach`]): from the player's eyes to the closest point
    /// of the entity's box, with the rule's own buffer, the range from the
    /// player's `minecraft:entity_interaction_range` (3.0, 5.0 in creative)
    /// and, for an attack, the main hand's `attack_range` component. With the
    /// eyes inside the box the distance is 0; there is no ray and no other
    /// fallback. This is the server's check, not the client's pick. None for a
    /// stale player or entity, one whose box Horizon doesn't keep, or one in
    /// another level. On a client, `player` must be the local player: the range and main hand
    /// are its synced copy, its eye position is predicted, and the target's box is its client copy.
    #[access(WorldOnly)]
    fn player_within_entity_reach(
        &self,
        player: PlayerRef,
        entity: EntityRef,
        reach: EntityReach,
    ) -> Option<bool>;
    /// Side: server.
    /// The value of statistic `stat_type` for `key` (`minecraft:stone`,
    /// `minecraft:jump`...), as `ServerStatsCounter.getValue`: 0 when never
    /// counted.
    #[access(WorldOnly)]
    fn player_stat(&self, player: PlayerRef, stat_type: StatType, key: &str) -> Option<i32>;
    /// Side: server.
    /// Whether the player's recipe book knows `recipe`
    /// (`ServerRecipeBook.contains`).
    #[access(WorldOnly)]
    fn player_has_discovered_recipe(&self, player: PlayerRef, recipe: &str) -> Option<bool>;
    /// Side: both.
    /// The recipes in the player's recipe book (`ServerRecipeBook.recipes`), as qualified ids in
    /// order (`minecraft:oak_planks`). None for a player it can't reach.
    #[access(WorldOnly)]
    fn player_discovered_recipes(&self, player: PlayerRef) -> Option<Vec<String>>;
    /// Side: both.
    /// The brand the player's client announced when it connected (`ServerPlayer.clientBrand`),
    /// empty when it sent none. Displaced connected players keep theirs; an acting player with
    /// no known connection has an empty one. None for a stale or unavailable player.
    #[access(WorldOnly)]
    fn player_client_brand(&self, player: PlayerRef) -> Option<String>;
    /// Side: server.
    /// The plugin channels the player's client announced in `minecraft:register`, less those
    /// it withdrew in `minecraft:unregister`, during configuration and play, in announcement
    /// order (Bukkit's `Player.getListeningPluginChannels`). Malformed entries are skipped and
    /// at most 128 channels of up to 64 bytes are kept. Empty for a client that announced
    /// none and for an acting player with no known connection; None for a stale or
    /// unavailable player.
    #[access(WorldOnly)]
    fn player_announced_channels(&self, player: PlayerRef) -> Option<Vec<String>>;
    /// Side: server.
    /// Whether `viewer`'s client is shown the player `target` by the rules players are tracked
    /// with (`ServerPlayer.broadcastToPlayer`; Paper's `Player.canSee`): a spectator is seen
    /// only by spectators, and by them only while it watches through its own camera, and a
    /// player hidden with `player_hide` is seen only by players of at least that level, and one a
    /// mod hid from this viewer with `entity_set_visible_to` is not seen.
    /// Distance and chunks are not part of it, so a player out of range is still seen. A player
    /// sees themselves. Refuses with `PlayerWorldRefusal`: `Client`, `Stale` (a handle of the
    /// two no longer identifies a player in the server's list) and `NoConnection` (a fake
    /// player is no one's viewer or target).
    #[access(WorldOnly)]
    fn player_sees(&self, viewer: PlayerRef, target: PlayerRef)
    -> Result<bool, PlayerWorldRefusal>;
    /// Side: server.
    /// The player's advancement progress as `PlayerAdvancements.save` writes their
    /// `advancements/<uuid>.json` now: JSON text, each started advancement's `criteria`
    /// (criterion to the date it was granted, `yyyy-MM-dd HH:mm:ss Z`) and `done`, and
    /// `DataVersion`. None for a stale or unavailable player and on a client.
    #[access(WorldOnly)]
    fn player_advancements(&self, player: PlayerRef) -> Option<String>;
    /// All of the player's statistics as `ServerStatsCounter.toJson` writes their
    /// `stats/<uuid>.json`: `{"stats":{"minecraft:mined":{"minecraft:stone":3},...},
    /// "DataVersion":n}`, types and keys namespaced, empty types left out. None for a stale
    /// or unavailable player and on a client.
    #[access(WorldOnly)]
    fn player_statistics(&self, player: PlayerRef) -> Option<String>;
    /// Side: server.
    /// The player's latency in milliseconds, as the Tab list shows it
    /// (`ServerCommonPacketListenerImpl.latency`): keep-alive round trips averaged as vanilla
    /// does (`(old * 3 + new) / 4`), 0 until the first answer. 0 for a fake player and an
    /// acting player with no known connection; None for a stale or unavailable player.
    #[access(WorldOnly)]
    fn player_latency(&self, player: PlayerRef) -> Option<i32>;
    /// Side: server.
    /// The permission level `player_hide` hides the player from (players below it don't see
    /// them), None when they are not hidden. Kept by UUID, so it reads the same for a player
    /// who rejoined hidden. The outer None is a stale world epoch or a client.
    #[access(WorldOnly)]
    fn player_hidden(&self, player: PlayerRef) -> Option<Option<u8>>;
    /// Side: server.
    /// The entity the player's view is on while they spectate (`ServerPlayer.getCamera`; Paper
    /// `Player#getSpectatorTarget`): the target a spectator's click or `/spectate` chose, which
    /// the view follows until they sneak, leave spectator mode, are teleported or the entity is
    /// gone. The inner None is a player watching through their own eyes, and a camera the game
    /// follows that has no entity handle (a dragon part, primed TNT, a falling block). The outer
    /// None is a stale or offline player, a fake player and a client. `player_start_spectating_entity`
    /// and `player_stop_spectating_entity` tell the changes.
    #[access(WorldOnly)]
    fn player_spectator_target(&self, player: PlayerRef) -> Option<Option<EntityRef>>;
    /// Side: server.
    /// Whether a terrain view a mod selected for that player (`player_set_terrain_view`) applies
    /// to the level they are in now, so that blocks the view replaces are not what they are sent
    /// (the engine's counterpart of Paper's anti-xray, which is built from terrain views). A mod
    /// that copies or edits blocks for the player reads this to warn that what the client holds
    /// is not the world. None for a stale, offline or fake player and on a client.
    #[access(WorldOnly)]
    fn player_anti_xray_active(&self, player: PlayerRef) -> Option<bool>;
    /// Side: server.
    /// The nickname `player_set_nickname` shows in place of the player's name, None when they
    /// have none. The outer None is a stale or offline player, or no server list.
    #[access(WorldOnly)]
    fn player_nickname(&self, player: PlayerRef) -> Option<Option<String>>;
    /// Side: server.
    /// The server lines `player_hide_messages` keeps from the player (empty when none).
    /// The outer None is a stale or offline player, or no server list.
    #[access(WorldOnly)]
    fn player_hidden_messages(&self, player: PlayerRef) -> Option<Vec<PlayerMessageKind>>;
    /// Side: both.
    /// `Player.hasCorrectToolForDrops(state)`: true when `state` needs no tool, else whether
    /// the stack in the player's selected hotbar slot is a correct tool for it
    /// (`BlockStates::is_correct_tool_for_drops`). Vanilla's own rule: mods'
    /// `can_harvest_block` and `player_harvest_check` are not asked, so a listener of them
    /// may call it. On a client, for the local player only. None for an unknown state, a
    /// stale or unavailable player.
    #[access(WorldOnly)]
    fn player_has_correct_tool_for_drops(
        &self,
        player: PlayerRef,
        state: BlockState,
    ) -> Option<bool>;
    /// Side: server.
    /// The packets waiting to leave the player's connection and their bytes: queued for the
    /// network thread or held by the tick until it flushes. A queue that keeps growing tick
    /// after tick is a client that cannot keep up. None for a stale or unavailable player, one
    /// with no connection (a fake player), and on a client.
    #[access(WorldOnly)]
    fn player_outbound_queue(&self, player: PlayerRef) -> Option<OutboundQueue>;
    /// Side: both.
    /// The four collision flags Java Edition 26.3 `Entity.move` leaves behind on a player:
    /// horizontal, vertical, vertical below and minor horizontal. Copies retained player motion
    /// without rescanning collisions. Covers the local player's client prediction and a
    /// server-owned body (integrated-server host or fake player) that ran the local move path.
    /// Returns `None` for connected server guests (including during their turn: packet moves
    /// commit position and ground state, not all four flags), non-local players on a client,
    /// stale/unavailable handles, and when no player body exists.
    #[access(WorldOnly)]
    fn player_collision_flags(&self, player: PlayerRef) -> Option<PlayerCollisionFlags>;
    /// Side: both.
    /// The supporting block retained from the player's last move (`Entity.mainSupportingBlockPos`)
    /// without rescanning collisions. Returns `Some(Some(pos))` when supported, `Some(None)` when
    /// the player is live with no retained support (for example airborne or before any move), and
    /// `None` for a stale or unavailable player or a non-local player on a client.
    #[access(WorldOnly)]
    fn player_supporting_block(&self, player: PlayerRef) -> Option<Option<[i32; 3]>>;
    /// Side: both.
    /// The block the player stands on (`Entity.getOnPos()`): the retained supporting block when
    /// present, otherwise the feet block offset downward by `1.0E-5F`, without rescanning
    /// collisions. On a server, uses retained guest support when present and the guest's
    /// authoritative position for the feet fallback even before any guest motion is stored; on a
    /// client, uses local prediction. Returns `None` for a stale or unavailable player or a
    /// non-local player on a client.
    #[access(WorldOnly)]
    fn player_on_block(&self, player: PlayerRef) -> Option<[i32; 3]>;
}
/// The handles' client reads of the `players` area, implemented by the game and reached through [`Backend`].
// hidden: a handle's backend, reached through `Backend`; mods call the handle, never this trait
#[doc(hidden)]
#[horizon_mod_api_macros::host_area]
pub trait PlayersClientBackend {
    /// Side: client.
    /// The local player's last authoritative custom-book pair. None before
    /// negotiation, while resynchronizing, or for a nonlocal/stale handle.
    #[access(WorldOnly)]
    fn player_synced_recipe_book_settings(
        &self,
        player: PlayerRef,
        book: &RecipeBookTypeKey,
    ) -> Option<RecipeBookSettings>;
    /// Side: client.
    /// The local player's predicted breaking state, including Idle. None for
    /// stale, nonlocal or fake handles and outside a logged-in client world.
    #[access(WorldOnly)]
    fn player_block_breaking(&self, player: PlayerRef) -> Option<BlockBreakingState>;
    /// Side: client.
    /// The local player's existing cave ambience mood, normally 0 through 1.
    /// None for stale, nonlocal or fake handles and outside a client world.
    #[access(WorldOnly)]
    fn player_ambient_mood(&self, player: PlayerRef) -> Option<f32>;
}
/// Client-only custom book intent, reached through player handles.
// hidden: mods call PlayerRef methods, never the generated backend trait
#[doc(hidden)]
#[horizon_mod_api_macros::host_area]
pub trait PlayersClientBackendMut {
    /// Side: client.
    /// Request a new pair for the local player's negotiated book. True means
    /// queued, not accepted; only an authoritative reply changes saved state.
    #[access(WorldOnly)]
    fn player_request_recipe_book_settings(
        &mut self,
        player: PlayerRef,
        book: &RecipeBookTypeKey,
        settings: RecipeBookSettings,
    ) -> bool;
    /// Side: client.
    /// Sets the local player's stored body yaw (`LivingEntity.setYBodyRot`)
    /// without wrapping or overwriting `previous_body_yaw`. Returns `Ok(false)`
    /// for a stale, non-local, or fake handle, outside a logged-in client
    /// world, or for a non-finite `yaw`, and `Err(LevelWriteError::Unavailable)`
    /// outside a writable phase.
    #[access(WorldOnly)]
    fn player_set_body_yaw(&mut self, player: PlayerRef, yaw: f32)
    -> Result<bool, LevelWriteError>;
    /// Side: client.
    /// Runs every mod's `anvil_update` listeners for the local client player at `pos` with
    /// `update`'s inputs, vanilla result and starting edits (`CommonHooks.onAnvilUpdate`).
    /// Returns `Some(updated)` with the listeners' edits, or `None` when a listener cancelled,
    /// when called re-entrantly from inside an `anvil_update` listener, when `player` is not
    /// the logged-in local player, or when an input stack is refused.
    #[access(WorldOnly)]
    fn anvil_update_client(
        &mut self,
        player: PlayerRef,
        pos: [i32; 3],
        update: &AnvilUpdateInputs,
    ) -> Option<AnvilUpdateEdits>;
}
/// The handles' writes of the `players` area, implemented by the game and reached through [`BackendMut`].
// hidden: a handle's backend, reached through `Backend`; mods call the handle, never this trait
#[doc(hidden)]
#[horizon_mod_api_macros::host_area]
pub trait PlayersBackendMut {
    /// Side: server.
    /// Set a registered custom book's authoritative pair and synchronize an
    /// accepted change. Returns false for an unavailable player, unknown key
    /// or exhausted storage. An unchanged pair succeeds without notification.
    #[access(WorldOnly)]
    fn player_set_recipe_book_settings(
        &mut self,
        player: PlayerRef,
        book: &RecipeBookTypeKey,
        settings: RecipeBookSettings,
    ) -> bool;
    /// Side: server.
    /// A system line in that player's chat, also inside a player's hook for
    /// the acting player; false when they aren't on.
    #[access(WorldOnly)]
    /// Refuses text deeper than 512 component nodes before applying any changes.
    fn player_tell(&mut self, player: PlayerRef, line: Text) -> Result<bool, TextFormError>;
    /// Side: server.
    /// A line over that player's hotbar (the action bar), also inside a
    /// player's hook for the acting player; false when they aren't on.
    #[access(WorldOnly)]
    /// Refuses text deeper than 512 component nodes before applying any changes.
    fn player_action_bar(&mut self, player: PlayerRef, line: Text) -> Result<bool, TextFormError>;
    /// Side: server.
    /// The big title in the middle of that player's screen, as `/title <player> title` shows it
    /// (`ClientboundSetTitleTextPacket`), also inside a player's hook for the acting player;
    /// false when they aren't on. It shows with the subtitle sent before it and fades by the
    /// timings `player_title_times` set last.
    #[access(WorldOnly)]
    /// Refuses text deeper than 512 component nodes before applying any changes.
    fn player_title(&mut self, player: PlayerRef, title: Text) -> Result<bool, TextFormError>;
    /// Side: server.
    /// The line under that player's title (`ClientboundSetSubtitleTextPacket`): the client keeps
    /// it and shows it with the next title, as `/title <player> subtitle` does. False when they
    /// aren't on.
    #[access(WorldOnly)]
    /// Refuses text deeper than 512 component nodes before applying any changes.
    fn player_subtitle(&mut self, player: PlayerRef, subtitle: Text)
    -> Result<bool, TextFormError>;
    /// Side: server.
    /// How that player's titles fade in, stay and fade out, in ticks, as `/title <player> times`
    /// sets them (`ClientboundSetTitlesAnimationPacket`); a negative value keeps that timing
    /// (`Gui.setTimes`). It applies to the title on screen now and the next ones. False when
    /// they aren't on.
    #[access(WorldOnly)]
    fn player_title_times(
        &mut self,
        player: PlayerRef,
        fade_in: i32,
        stay: i32,
        fade_out: i32,
    ) -> bool;
    /// Side: server.
    /// Takes the title and subtitle off that player's screen (`ClientboundClearTitlesPacket`), as
    /// `/title <player> clear` does; with `reset`, as `/title <player> reset`, also puts the
    /// timings back to 10, 70 and 20 ticks. False when they aren't on.
    #[access(WorldOnly)]
    fn player_clear_title(&mut self, player: PlayerRef, reset: bool) -> bool;
    /// Side: server.
    /// The lines over and under that player's list of players (Tab):
    /// `ClientboundTabListPacket`, an empty text for none. False when they
    /// aren't on.
    #[access(WorldOnly)]
    /// Refuses text deeper than 512 component nodes before applying any changes.
    fn player_tab_list(
        &mut self,
        player: PlayerRef,
        header: &Text,
        footer: &Text,
    ) -> Result<bool, TextFormError>;
    /// Side: server.
    /// Disconnects that player with `reason`, as `/kick` does
    /// (`ServerGamePacketListenerImpl.disconnect`): their client shows it, the log's "lost
    /// connection" line names it, `player_kicked` hears it and a dedicated server records a
    /// `kick` event. The connection closes when the server next polls it, so the calling hook
    /// finishes first; works for the acting player inside their own hook, and without the
    /// world published. A fake (client-less) player leaves through the same removal path:
    /// the leave line is broadcast once and `player_logged_out` fires once at the next poll.
    /// False for a stale or unavailable player, the single-player owner (`/kick` refuses the
    /// owner) and a player whose disconnect is already pending (a second call, also from
    /// `player_kicked`: the first reason stands).
    /// A second disconnect on a guest already leaving is a no-op and keeps the first reason.
    #[access(WorldOnly)]
    /// Refuses text deeper than 512 component nodes before applying any changes.
    fn player_disconnect(&mut self, player: PlayerRef, reason: Text)
    -> Result<bool, TextFormError>;
    /// Side: server.
    /// Bans that player until `until` (milliseconds since the Unix epoch):
    /// an entry with that expiry in `banned-players.json`, by the calling mod's id, with `reason`
    /// (empty: vanilla's default), and the ban's disconnect screen. The connection closes when
    /// the server next polls it, so the calling hook finishes first. Bans are a dedicated
    /// server's: false elsewhere, for `until` not in the future or more than `MAX_DURATION`
    /// (`i64::MAX / 2` milliseconds, about 146 million years) ahead, for a player already banned
    /// (the first ban stands, a permanent one too), for a stale or unavailable player and for a
    /// fake player. The list keeps whole seconds: `until` is rounded up to the next one, so the
    /// ban never ends early. To kick without a ban use `player_disconnect`.
    #[access(WorldOnly)]
    fn player_ban_until(&mut self, player: PlayerRef, until: i64, reason: &str) -> bool;
    /// Side: server.
    /// Whether that player counts for `players_sleeping_percentage`: an
    /// ignored player who isn't in bed is left out of the players the night
    /// needs asleep, as a spectator is (an away-from-keyboard mod). Kept
    /// until a mod sets it back or the server stops, also if they leave and
    /// come back. False when the server list is unavailable, the handle is
    /// stale or the player isn't online.
    #[access(WorldOnly)]
    fn player_set_sleep_ignored(&mut self, player: PlayerRef, ignored: bool) -> bool;
    /// Side: server.
    /// `Player#setCompassTarget`: points that player's compasses at the block `pos` in the level
    /// they are in, by sending them the default spawn position (`ClientboundSetDefaultSpawnPositionPacket`).
    /// Their recovery and lodestone compasses are not changed. The world's spawn replaces it
    /// again whenever the game sends it to them (a respawn, a change of level, `/setworldspawn`),
    /// so a mod that wants it to stay sends it again then; to point back at the spawn, send the spawn.
    /// False for a stale or offline player and on a client.
    #[access(WorldOnly)]
    fn player_set_compass_target(&mut self, player: PlayerRef, pos: [i32; 3]) -> bool;
    /// Side: server.
    /// `Player#setPlayerWeather`: that player's client shows `rain` and `thunder` (each clamped
    /// to 0 to 1, rain above 0 is raining) whatever the level's weather does: it is sent at once
    /// and the level's weather changes no longer reach the player, until `player_reset_weather`,
    /// a change of level or the player leaving (a respawn in the same level keeps it). False for a value that is not finite, a stale,
    /// offline or fake player, a player in another level than the one in place, and on a client.
    #[access(WorldOnly)]
    fn player_set_weather(&mut self, player: PlayerRef, rain: f32, thunder: f32) -> bool;
    /// Side: server.
    /// `Player#resetPlayerWeather`: that player is sent the level's weather again and follows it.
    /// False as `player_set_weather`'s false.
    #[access(WorldOnly)]
    fn player_reset_weather(&mut self, player: PlayerRef) -> bool;
    /// Side: server.
    /// `Player#setPlayerTime`: that player's day clock reads `ticks` more than the level's clock
    /// when `relative`, and stands still at `ticks` when not, whatever the level's clock does. The
    /// clock is sent at once; the level's jumps (`/time set`) reach a relative player with their
    /// offset and a fixed one not at all, until `player_reset_time`, a change of level or the
    /// player leaving. False as `player_set_weather`'s false.
    #[access(WorldOnly)]
    fn player_set_time(&mut self, player: PlayerRef, ticks: i64, relative: bool) -> bool;
    /// Side: server.
    /// `Player#resetPlayerTime`: that player is sent the level's clock again and follows it.
    /// False as `player_set_weather`'s false.
    #[access(WorldOnly)]
    fn player_reset_time(&mut self, player: PlayerRef) -> bool;
    /// Side: server.
    /// `ServerPlayer.setRespawnPosition`, as `/spawnpoint` sets it: the player's respawn point
    /// becomes `config`, or is forgotten for None (they then respawn at the world spawn). The
    /// yaw wraps to -180..180 (`RespawnData.of`) and the `player_set_spawn` hook may cancel the
    /// change, which refuses it. Kept with the player's record. False for a stale or unavailable
    /// player, a dead one, a dimension the game doesn't have, a yaw that is not finite and a
    /// canceled change.
    #[access(WorldOnly)]
    fn player_set_respawn_config(
        &mut self,
        player: PlayerRef,
        config: Option<PlayerRespawnConfig>,
    ) -> bool;
    /// Side: server.
    /// Sets the player's `sleepCounter`: 0 to 109, the values the game reaches (see
    /// `player_sleep_timer`). A player in bed at 100 counts as slept long enough for the night
    /// skip. False for a value past 109, a stale or unavailable player, a fake player and a
    /// player in another level than the one in place.
    #[access(WorldOnly)]
    fn player_set_sleep_timer(&mut self, player: PlayerRef, ticks: u32) -> bool;
    /// Side: server.
    /// Shows `nickname` in place of that player's name in chat (their
    /// messages, `/me`, `/msg`) and in the Tab list; None shows their name
    /// again. Hovering the shown name gives the real one, which stays in the
    /// log, commands, selectors and the server's events. Kept until a mod
    /// sets it again or the server stops (also if they leave and come back).
    /// Plain text: the mod checks it (its length, offensive words, other
    /// players' names). False when the server list is unavailable,
    /// the handle is stale or the player isn't online.
    #[access(WorldOnly)]
    fn player_set_nickname(&mut self, player: PlayerRef, nickname: Option<&str>) -> bool;
    /// Side: server.
    /// Stops the server sending `player` the lines of the kinds in `kinds`, which replace what was set
    /// before (empty: all are sent again). Public chat is `chat_recipient`'s. The player's own death and advancement lines are sent as before. Kept by UUID in
    /// every region until a mod sets it again or the server stops, so a rejoining player is still covered.
    /// False, changing nothing, when the server list is unavailable, the handle is stale or the player
    /// isn't online.
    #[access(WorldOnly)]
    fn player_hide_messages(&mut self, player: PlayerRef, kinds: &[PlayerMessageKind]) -> bool;
    /// Side: server.
    /// Shows `sidebar` on that player's screen in place of the one shown before, or takes it
    /// away (None): an objective only their client holds, displayed in the sidebar slot, its
    /// lines as scores with fixed or blank number formats (`ClientboundSetObjectivePacket`,
    /// `SetDisplayObjective`, `SetScore`). The server's scoreboard, `/scoreboard` and the other
    /// players don't see it; it covers a sidebar objective the world shows, for this player,
    /// and is gone when they leave. False when they aren't on.
    #[access(WorldOnly)]
    fn player_set_sidebar(
        &mut self,
        player: PlayerRef,
        sidebar: Option<Sidebar>,
    ) -> Result<bool, TextFormError>;
    /// Side: server.
    /// Sends a one-shot sidebar to the player's sidebar slot, with the same checks and
    /// refusals as `player_set_sidebar`. The world's scoreboard can later replace the
    /// slot, and a team's sidebar slot still wins on the client. The one-shot sidebar
    /// has its own objective. A managed sidebar installed by `player_set_sidebar`
    /// defers the one-shot display write until `player_set_sidebar` clears it with
    /// `None`, even if the world has already taken slot 1. A world update to slot 1
    /// after the one-shot send cancels the deferred write. `None` removes the one-shot
    /// objective and restores the world's sidebar if the one-shot sidebar still owns the slot.
    #[access(WorldOnly)]
    fn player_send_sidebar(
        &mut self,
        player: PlayerRef,
        sidebar: Option<Sidebar>,
    ) -> Result<bool, TextFormError>;
    /// Side: server.
    /// Shows `name` for that player in everyone's Tab list (Paper's `Player.playerListName`,
    /// NeoForge's `ServerPlayer.refreshTabListName`), colours and all; None shows the name the
    /// game would (their nickname or real name). The `player_tab_list_name_format` hook still
    /// has the last word. Only the Tab list: chat, name tags and commands keep the real name.
    /// Kept by UUID until a mod sets it again or the server stops (also if they leave and come
    /// back). False when the server list is unavailable, the handle is stale or the player
    /// isn't online.
    #[access(WorldOnly)]
    fn player_set_list_name(
        &mut self,
        player: PlayerRef,
        name: Option<Text>,
    ) -> Result<bool, TextFormError>;
    /// Side: server.
    /// Give this viewer alone a styled Tab list name for `target`. The viewer must be
    /// in the current server region and allowed to see the target's existing entry.
    /// `Some` overrides global list names, nicknames and formatting until that entry
    /// is removed or this viewer disconnects. `None` restores its current formatted name.
    /// Profiles, name tags, chat and other viewers' lists are unchanged.
    #[access(WorldOnly)]
    fn player_set_list_name_for(
        &mut self,
        viewer: PlayerRef,
        target: PlayerRef,
        name: Option<Text>,
    ) -> Result<(), TabListNameRefusal>;
    /// Side: server.
    /// Shows `score` under the name of `target` in `viewer`'s client only: in the Tab list next to
    /// the name or under the name in the world, as `slot` says. Only that client holds the objective
    /// (`ClientboundSetObjectivePacket`, `SetDisplayObjective`, `SetScore`): the scoreboard,
    /// `/scoreboard` and the other players don't see it. `Some` sets the number, `None` takes the
    /// target's number out of that slot. TAB-style layouts use it per viewer; Paper has no
    /// per-viewer display slot. False when either player is not online or the viewer is a fake
    /// player (no client).
    #[access(WorldOnly)]
    fn player_set_display_score(
        &mut self,
        viewer: PlayerRef,
        slot: PlayerScoreSlot,
        target: PlayerRef,
        score: Option<i32>,
    ) -> bool;
    /// Side: server.
    /// Spawns a client-only entity of `kind` (a type such as `minecraft:shulker` or
    /// `minecraft:block_display`) at `pos` for `viewer`'s client alone: an `AddEntity` to that one
    /// client. The entity is not in the level, no other player sees it, and it is gone when the
    /// viewer leaves; it has no metadata beyond the type's defaults, and the mod moves and removes it
    /// with `viewer_entity_move` and `viewer_entity_remove`. Returns its id, which the level never
    /// gives out to another entity. None when the viewer has no client, `kind` is not an entity
    /// type, `pos` is not finite, or the entity ids are used up.
    #[access(WorldOnly)]
    fn viewer_entity_spawn(&mut self, viewer: PlayerRef, kind: &str, pos: [f64; 3]) -> Option<u32>;
    /// Side: server.
    /// Moves a client-only entity made by `viewer_entity_spawn` to `pos`, in `viewer`'s client only
    /// (`TeleportEntity`). False when the viewer has no such entity or no client, or `pos` is not finite.
    #[access(WorldOnly)]
    fn viewer_entity_move(&mut self, viewer: PlayerRef, id: u32, pos: [f64; 3]) -> bool;
    /// Side: server.
    /// Removes a client-only entity made by `viewer_entity_spawn` from `viewer`'s client
    /// (`RemoveEntities`). False when the viewer has no such entity or no client.
    #[access(WorldOnly)]
    fn viewer_entity_remove(&mut self, viewer: PlayerRef, id: u32) -> bool;
    /// Side: server.
    /// Hides that player (a vanish) from the players below permission
    /// `level`, or shows them again (None): from the next tick those players
    /// lose them from the Tab list and the world (their client stops
    /// tracking the player, as it does a spectator), and don't read their
    /// joining or leaving; players of `level` or more still see them, and
    /// a player made an operator meanwhile sees them again. Kept by UUID, even
    /// after this handle disconnects (the player rejoins hidden), until a mod sets it again
    /// or the server stops. Works inside a player's hook too; false for a stale
    /// world epoch and on a client.
    #[access(WorldOnly)]
    fn player_hide(&mut self, player: PlayerRef, level: Option<u8>) -> bool;
    /// Side: server.
    /// `player_hide` by a permission node: hides that player from every player the Boolean node
    /// `node` does not grant (through the selected permission handler), or shows them again
    /// (None); showing them again clears only a node hide, a level set by `player_hide` stays.
    /// Players the node grants see them in the Tab list and the world, as players of the
    /// level do for `player_hide`; a player the hidden player is not shown to does not read their
    /// joining or leaving. Answers are asked once per viewer and kept until that viewer's
    /// `player_resend_command_tree` (or an operator change), so call it for a viewer whose answer
    /// changed. A failed answer hides. Replaces a `player_hide` level and is replaced by one;
    /// `player_hidden` reads it as level 255 (nobody by level). Kept by UUID until a mod sets it
    /// again or the server stops. False for a node that is not Boolean, a stale world epoch and
    /// on a client.
    #[access(WorldOnly)]
    fn player_hide_node(&mut self, player: PlayerRef, node: Option<&PermissionNode>) -> bool;
    /// Side: server.
    /// Sends one viewer different data for an entity than everyone else has
    /// (`ClientboundSetEntityDataPacket` to that player alone): a custom name, whether it shows
    /// from afar, the shared flags byte (invisible, glowing, crouching...) or the pose. A
    /// per-player hologram text, a seat pose only the sitter sees and a marker only one client
    /// gets are built on it. The server's own state is untouched and nobody else is sent
    /// anything, so the game's next data change for the entity, or its pairing again after the
    /// viewer left its range, gives the viewer the real values back; a mod that keeps a view
    /// sends it again from `player_start_tracking`. The viewer need not track the entity now (its
    /// client ignores data for one it does not have). Refuses with `EntityViewError`: `Client`,
    /// `Stale` (the viewer handle), `NoConnection` (a fake viewer), `StaleEntity`, `Empty`
    /// (nothing to send), `Conflict` (a name and its removal together), `Text` (a name the text boundary
    /// refuses) and `TooLarge` (a name the network encoding cannot carry: over 65,535 bytes of modified
    /// UTF-8 or past the network NBT quota; nothing is sent). Each field is replaced on its own: the
    /// server keeps no per-viewer override, so a later change it sends for one field (the flags, say)
    /// shows that field's real value again while the other replaced fields stay as sent.
    #[access(WorldOnly)]
    fn player_send_entity_data(
        &mut self,
        viewer: PlayerRef,
        entity: EntityRef,
        data: EntityViewData,
    ) -> Result<(), EntityViewError>;
    /// Side: server.
    /// Opens the inventory screen of a horse, donkey, mule, llama, camel, nautilus or other mount
    /// for the player (`ServerPlayer.openHorseInventory`): its saddle, armor and chest slots,
    /// whether or not it is tamed and whether or not the player rides it. The open menu closes
    /// first, as any menu does. False for a stale player or entity, a player with no connection, an
    /// entity that is not such a mount, or when the open is refused (a menu the player cannot leave
    /// or a `container_open` mod that cancels it).
    #[access(WorldOnly)]
    fn player_open_mount_inventory(&mut self, player: PlayerRef, entity: EntityRef) -> bool;
    /// Side: server.
    /// Keeps one viewer's version of an entity's data (`Some`), or lets go of it (`None`): the
    /// data `player_send_entity_data` sends once, here sent again after every `SetEntityData` the
    /// game sends that viewer for the entity (and with its pairing), so the entity's own changes
    /// (a sneak changes the flags byte) never show the real value again. Each set field replaces
    /// the entity's own, the whole flags byte included. It is sent now too, as
    /// `player_send_entity_data` would. Only that viewer's client is touched and the server's
    /// state stays; it is kept by the entity's UUID until released or the viewer leaves (a rejoin
    /// starts with none). `None` sends nothing: the real values come back with the entity's
    /// next data change or pairing. Returns whether a view was kept before. Refuses like
    /// `player_send_entity_data`, and with `Empty` for `Some` with no field set.
    #[access(WorldOnly)]
    fn player_watch_entity_data(
        &mut self,
        viewer: PlayerRef,
        entity: EntityRef,
        data: Option<EntityViewData>,
    ) -> Result<bool, EntityViewError>;
    /// Side: server.
    /// Opens a block entity's menu for a connected player (`ServerPlayer.openMenu`).
    /// Returns Stale for an invalidated entity; Ok(false) for a wrong-level player,
    /// non-provider, cancelled open, or an unconnected player such as a fake player.
    #[access(WorldOnly)]
    fn player_open_menu(
        &mut self,
        player: PlayerRef,
        entity: BlockEntityRef,
    ) -> Result<bool, BlockEntityError>;
    /// Side: server.
    /// Opens this player's own ender inventory in a stock three-row chest screen, without
    /// a block. Returns false for an unavailable, dead or displaced player, a busy open, or
    /// a `container_opened` veto. In `use_item` the open completes as the turn ends, so the
    /// first packet includes the result of the use. Replaces the old menu normally. There
    /// is no block position, lid or block `ender_chest_opened` event.
    #[access(WorldOnly)]
    fn player_open_ender_chest(&mut self, player: PlayerRef) -> bool;
    /// Side: server.
    /// Opens content mod menu type `menu` for a connected player from anywhere, with no
    /// block (`ServerPlayer.openMenu(provider, extraDataWriter)`): an item's use, an entity,
    /// a command. The menu replaces the one they had open. Its container slots show empty
    /// and their clicks go to the mods (`native_menu_clicked`), as `open_menu`'s do. `extra`
    /// (at most 32 KiB) is what the client's `screen_extra_data` reads, and `pos`, when
    /// given, its `screen_pos`. The old menu closes on the server as a close does (its
    /// `removed`, `player_container_close`, the cursor stack and crafting grids back to the
    /// inventory) before the new one is built; `replace` says whether the client is first sent
    /// a close for it, as for `open_menu`. `MenuReplace::InPlace` sends none: the client keeps
    /// its screen and mouse until the new screen replaces it. The window id, or Ok(None) when
    /// a mod cancelled the open. Errors: `NotModMenu`, `PlayerUnavailable` (stale, fake or
    /// vanilla client), `TooLarge`, or `Title` for a title that could not cross; a cancelled or
    /// refused open leaves the old menu as it was.
    #[access(WorldOnly)]
    fn player_open_mod_menu(
        &mut self,
        player: PlayerRef,
        menu: MenuKey,
        title: Text,
        extra: Vec<u8>,
        pos: Option<[i32; 3]>,
        replace: MenuReplace,
    ) -> Result<Option<i32>, OpenMenuError>;
    /// Side: server.
    /// Opens vanilla workstation menu `menu` for a connected player with no block, as a Java
    /// item does with a `ContainerLevelAccess` at the player: `minecraft:crafting`, `loom`,
    /// `grindstone`, `cartography_table`, `stonecutter`, `smithing` or `anvil`. The station
    /// works where the player stands at each use (its sounds, experience and level events);
    /// its input slots start with `inputs` (the crafting grid's nine, row by row; a station's
    /// in its menu's order). It stays open while the player's inventory holds one of `keep`
    /// (`AbstractContainerMenu.stillValid`) and closes as walking away does once it holds
    /// none, so an empty `keep` closes it on the next tick. An anvil opened this way wears no
    /// block and plays no anvil event: its mod does both after `anvil_craft_post`. Before the
    /// inputs go back to the inventory on closing, `station_closing` lets a mod keep them.
    /// The menu replaces the one the player had open, as `player_open_menu`'s does; a stock
    /// client shows it. The window id, or Ok(None) when a mod cancelled the open. Errors:
    /// `NotStation`, `PlayerUnavailable`, `TooManyInputs`, `Stack` for an input the game
    /// refuses, or `Busy` from a hook the player's station asks while it opens or takes a click;
    /// a refused open leaves the old menu as it was.
    #[access(WorldOnly)]
    fn player_open_station(
        &mut self,
        player: PlayerRef,
        menu: MenuKey,
        inputs: Vec<Option<ItemStack>>,
        keep: Vec<ItemKey>,
    ) -> Result<Option<i32>, OpenStationError>;
    /// Side: server.
    /// Backs the container slots of the mod menu `window` that `player_open_mod_menu` opened
    /// for the player with storage that is not a block entity (arismoko/horizon#3385; NeoForge's
    /// `StackCopySlot` and `ResourceHandlerSlot`): `places[n]` is what slot `n` shows. From then
    /// on a click or shift-click on those slots, and an `ItemPlace::MenuSlot` write, go through
    /// that storage's own handler, journalled; the client sees ordinary synced slots, mirrored
    /// after each click and each write through an `ItemPlace` of that storage, never each tick;
    /// an entity's items also after each committed transaction, so what a hopper or another
    /// player moves through its handler shows too.
    /// A slot past `places` stays the mods' own (`native_menu_clicked`). [`MenuSlotPlace::Result`]
    /// marks a take-only result slot; input changes fire `MenuPart::menu_slot_changed`. The menu
    /// closes once a place stops resolving or a held/mod place's bound stack changes, checked
    /// before each click and at each change notice. A `MenuSlotPlace::HeldItem` locks its hotbar
    /// slot while open, and a click taking a `MenuSlotPlace::ModItem` stack out of its place is
    /// undone, so neither can go into itself. Backing again replaces the places; a slot no longer
    /// backed (an empty or shorter list) is emptied, never left holding the copy it showed. A
    /// [`MenuSlotBackRefusal`], and nothing changes, for an offline player, wrong window,
    /// non-blockless mod menu, more places than container slots, or an unresolved place.
    #[access(WorldOnly)]
    fn player_back_mod_menu_slots(
        &mut self,
        player: PlayerRef,
        window: i32,
        places: Vec<MenuSlotPlace>,
    ) -> Result<(), MenuSlotBackRefusal>;
    /// Side: server.
    /// Sends the player `uuid` the whole picture of map `map_id`: 128 x 128
    /// colours (`MapColor` ids times 4 plus the shade, row by row), scale 0,
    /// locked, no decorations, as `ClientboundMapItemDataPacket`. A filled
    /// map the mod gives with that `minecraft:map_id` then shows it in hand
    /// and in item frames; the server keeps nothing (a map id with no saved
    /// map is never sent again by the game), so send it again after the
    /// player joins. Use ids far from the world's own (they count up from 0).
    /// False for a player not here, or `colors` not 16384 long.
    #[access(WorldOnly)]
    fn player_send_map(&mut self, player: PlayerRef, map_id: i32, colors: &[u8]) -> bool;
    /// Side: server.
    /// Opens `dialog` on the player's screen: a dialog as a data pack's file
    /// writes it (`type`, `title`, `body`, `inputs`, `buttons`), sent inline,
    /// as `/dialog show` does for one written out
    /// (`ServerPlayer.openDialog`). The dialog is checked as the client reads it
    /// (`Dialog.DIRECT_CODEC`) and as the wire carries it, since a client that
    /// cannot read it leaves the game: one it would refuse, or whose tag is
    /// too deep to send, sends nothing. The player's own hooks may call it,
    /// the packet going after the hook. False for a player not here, a fake
    /// player, on a client and for such a dialog.
    #[access(WorldOnly)]
    fn player_show_dialog(&mut self, player: PlayerRef, dialog: &Compound) -> bool;
    /// Side: server.
    /// Opens the dialog `id` of the `minecraft:dialog` registry (a world
    /// pack's included, `mymod:shop`, or a vanilla one with or without
    /// `minecraft:`) on the player's screen, as `/dialog show` does. False
    /// for an id the registry doesn't have, and as `player_show_dialog`.
    #[access(WorldOnly)]
    fn player_show_dialog_id(&mut self, player: PlayerRef, id: &str) -> bool;
    /// Side: server.
    /// Closes the dialog the player's client shows (`/dialog clear`,
    /// `ServerPlayer.closeDialog`); nothing happens when it shows none. The
    /// server is never told that a player closed a dialog themselves, so it
    /// cannot read whether one is open. False as `player_show_dialog`.
    #[access(WorldOnly)]
    fn player_clear_dialog(&mut self, player: PlayerRef) -> bool;
    /// Side: server.
    /// Stores a server player's `Abilities` and tells their client
    /// (`ServerPlayer.onUpdateAbilities`). They stay as written until the
    /// player's game mode changes (`GameType.updatePlayerAbilities`), and are
    /// saved with the player. A speed that is not finite refuses the write
    /// (vanilla's setters take any float). Returns false for a
    /// stale or unavailable player, a displaced outer player, and a speed
    /// that is not finite.
    #[access(WorldOnly)]
    fn player_set_abilities(&mut self, player: PlayerRef, abilities: PlayerAbilities) -> bool;
    /// Side: server.
    /// A fake player acts as a player does, through the game's own path for the action
    /// (`ServerGamePacketListenerImpl.handleUseItemOn` / `handleUseItem` / `handleInteract`'s
    /// ATTACK, and `ServerPlayerGameMode.destroyBlock`), as its packet would run it: reach,
    /// protection and the border, then the action. Once it runs, an effect a fake can't take
    /// part in (a menu, sleep, a ride, another dimension) is stopped where it would start, and
    /// the answer says which; the action's own side effects (the swing, the hooks before it,
    /// vanilla's result) have still happened then. The fake is found once, and its turn
    /// starts at that place in the list.
    #[access(WorldOnly)]
    fn player_perform_action(
        &mut self,
        player: PlayerRef,
        action: PlayerAction,
    ) -> Result<ActionOutcome, ActionRefused>;
    /// Side: server.
    /// A machine's one use on the persistent actor, with its private state put back even
    /// when the action refuses. Only the existing guest turn runs gameplay and its hooks.
    #[access(WorldOnly)]
    fn player_perform_action_scoped(
        &mut self,
        player: PlayerRef,
        action: PlayerAction,
        setup: PlayerActionSetup,
    ) -> Result<ScopedActionResult, ActionRefused>;
    /// Side: server.
    /// `ItemCooldowns.addCooldown(group, ticks)`: starts (or restarts) the
    /// group's cooldown, and the player's client draws it on every item of the
    /// group (`ServerItemCooldowns.onCooldownStarted`).
    #[access(WorldOnly)]
    fn player_set_item_cooldown(&mut self, player: PlayerRef, group: &str, ticks: i32) -> bool;
    /// Side: server.
    /// `ItemCooldowns.removeCooldown(group)`: ends the group's cooldown now,
    /// on the client too (`ServerItemCooldowns.onCooldownEnded`).
    #[access(WorldOnly)]
    fn player_remove_item_cooldown(&mut self, player: PlayerRef, group: &str) -> bool;
    /// Side: server.
    /// Sets `Player.takeXpDelay`: no orb is taken for `ticks` ticks. The
    /// change is not reported to `player_exp_cooldown_change`.
    #[access(WorldOnly)]
    fn player_set_exp_cooldown(&mut self, player: PlayerRef, ticks: u32) -> bool;
    /// Side: server.
    /// Sets `LivingEntity.attackStrengthTicker` to `ticks` (not synced to clients).
    /// False for a stale or unavailable player, or on a client.
    #[access(WorldOnly)]
    fn player_set_attack_strength_ticker(&mut self, player: PlayerRef, ticks: i32) -> bool;
    /// Side: server.
    /// `Player.attack(target)` for a connected or fake player, from its start, on `target`:
    /// runs the engine's melee path without the packet's spectator, reach, border or kick checks
    /// and without swinging the arm. Returns `Ok(true)` once past `cannotAttack`, `Ok(false)` when
    /// canceled by `attack_entity` or stopped by `cannotAttack`, or `Err(AttackRefused)` when
    /// refused before running.
    #[access(WorldOnly)]
    fn player_attack(
        &mut self,
        player: PlayerRef,
        target: EntityRef,
    ) -> Result<bool, AttackRefused>;
    /// Side: server.
    /// Sets the player's `WardenSpawnTracker.cooldownTicks`: sculk shriekers
    /// they set off, or set off near them, don't warn for `ticks` ticks. Each
    /// player has a tracker of their own; the others' are unchanged.
    #[access(WorldOnly)]
    fn player_set_warden_warning_cooldown(&mut self, player: PlayerRef, ticks: u32) -> bool;
    /// Side: server.
    /// Fires the mod's criteria trigger `trigger` (`mymod:pipe_connected`)
    /// for `player`: vanilla's
    /// `SimpleCriterionTrigger.trigger`. Each criterion of theirs with that
    /// trigger, not yet granted, of an advancement not yet done, is tested
    /// by `test` and then by its `player` predicate; those that pass are
    /// granted, and an advancement they complete is awarded with its toast,
    /// chat line and rewards, as the game's own triggers award.
    ///
    /// The acting player is reached inside their hook; another live player
    /// is reached in their own level, including during a guest's turn. An
    /// outer player displaced by a nested turn is unavailable. `Ok(())`
    /// means the player was reached, whether or not anything was granted.
    /// A stale/offline/displaced handle, a remote client, or a `minecraft:`
    /// trigger or empty id is refused with a typed reason.
    ///
    /// `test` is lent to this call only. A failed test stops further testing
    /// and reports `Test`; earlier matching criteria may already be granted.
    /// Wasm predicates run synchronously, including callbacks into the group
    /// firing the trigger, within that call's remaining execution and memory limits.
    #[access(WorldOnly)]
    fn player_trigger_criterion(
        &mut self,
        player: PlayerRef,
        trigger: &Identifier,
        test: Arc<dyn CriterionTest>,
    ) -> Result<(), TriggerCriterionError>;
    /// Side: server. Fires only `default_block_use`, without a tool.
    /// The engine fires `any_block_use` once when the enclosing block use consumes.
    /// It sees the hand after the use; a replacement stack is visible, unlike vanilla's original object.
    /// Evaluates vanilla predicates and rewards in the player's own level; never reads inventory.
    /// `Ok(())` means reached, even if no criterion matched. Refuses remote clients
    /// (`NotServer`), stale/offline/displaced players (`PlayerUnavailable`), and
    /// unloaded positions (`UnloadedChunk`).
    #[access(WorldOnly)]
    fn player_trigger_block_use(
        &mut self,
        player: PlayerRef,
        pos: [i32; 3],
    ) -> Result<(), TriggerCriterionError>;
    /// Side: server. Fires only `item_used_on_block` with `original`.
    /// `original` is copied after a before-block PASS and before block/item effects.
    /// The stack is not read from inventory. The engine fires `any_block_use`
    /// once when the enclosing block use consumes, including a consuming cancel.
    /// Call this helper only when the mod also intends the inner criterion.
    /// An invalid stack returns `Stack(StackWriteError)` before the trigger fires.
    /// Evaluates vanilla predicates and rewards in the player's own level.
    /// `Ok(())` means reached, even if nothing matched. Refuses remote clients
    /// (`NotServer`), stale/offline/displaced players (`PlayerUnavailable`), and
    /// unloaded positions (`UnloadedChunk`).
    #[access(WorldOnly)]
    fn player_trigger_item_used_on_block(
        &mut self,
        player: PlayerRef,
        pos: [i32; 3],
        original: &ItemStack,
    ) -> Result<(), TriggerCriterionError>;
    /// Side: server. Fires `minecraft:consume_item` for `player` with `stack`
    /// (`CriteriaTriggers.CONSUME_ITEM.trigger`).
    /// An invalid stack returns `Stack(StackWriteError)` before the trigger fires.
    /// Evaluates vanilla predicates and rewards in the player's own level; never reads inventory.
    /// `Ok(())` means reached, even if nothing matched. Refuses remote clients (`NotServer`)
    /// and stale/offline/displaced players (`PlayerUnavailable`).
    #[access(WorldOnly)]
    fn player_trigger_consume_item(
        &mut self,
        player: PlayerRef,
        stack: &ItemStack,
    ) -> Result<(), TriggerCriterionError>;
    /// Side: server. Fires only `minecraft:placed_block` after a mod places a block.
    /// Pass the placed position and the tool before it shrinks. The game tests the
    /// current block and block entity at that position, with the supplied tool.
    /// Returns `UnloadedChunk` for an unloaded position or `Stack` for an invalid tool.
    /// As with the other typed triggers, the game tests the player's criteria and
    /// grants rewards in their own level. `Ok(())` includes no matches. A remote
    /// client returns `NotServer`, an unavailable player `PlayerUnavailable`.
    #[access(WorldOnly)]
    fn player_trigger_placed_block(
        &mut self,
        player: PlayerRef,
        pos: [i32; 3],
        tool: &ItemStack,
    ) -> Result<(), TriggerCriterionError>;
    /// Side: server. Fires `minecraft:filled_bucket` with the resulting filled stack.
    /// Tests the supplied item and the player without reading or changing the hand.
    /// Returns `Stack` for an invalid stack and `Ok(())` even if nothing matched.
    #[access(WorldOnly)]
    fn player_trigger_filled_bucket(
        &mut self,
        player: PlayerRef,
        filled: &ItemStack,
    ) -> Result<(), TriggerCriterionError>;
    /// Side: server. Fires `minecraft:used_totem` with the item that protected the
    /// player, as it was before consumption. Does not consume it or prevent death.
    /// Returns `Stack` for an invalid stack and `Ok(())` even if nothing matched.
    #[access(WorldOnly)]
    fn player_trigger_used_totem(
        &mut self,
        player: PlayerRef,
        protector: &ItemStack,
    ) -> Result<(), TriggerCriterionError>;
    /// Side: server. Fires `minecraft:summoned_entity` for this player alone.
    /// Tests the live entity from the player's position. A stale entity or one
    /// outside the player's level returns `EntityUnavailable`. Does not spawn
    /// anything. `Ok(())` includes no matches.
    #[access(WorldOnly)]
    fn player_trigger_summoned_entity(
        &mut self,
        player: PlayerRef,
        entity: EntityRef,
    ) -> Result<(), TriggerCriterionError>;
    /// Side: server. Fires `minecraft:tame_animal` after a mod tames an animal.
    /// Tests the live animal from the player's position without changing its owner.
    /// A stale mob or one outside the player's level returns `EntityUnavailable`,
    /// a mob outside vanilla's `Animal` class `NotAnimal`. `Ok(())` includes no matches.
    #[access(WorldOnly)]
    fn player_trigger_tame_animal(
        &mut self,
        player: PlayerRef,
        animal: MobRef,
    ) -> Result<(), TriggerCriterionError>;
    /// Side: server.
    /// `Player.setLastDeathLocation`: stores where the player died, or
    /// forgets it for None. The client hears of it with the player's next
    /// respawn, as in vanilla. False in the cases a read gives None.
    #[access(WorldOnly)]
    fn player_set_last_death_location(
        &mut self,
        player: PlayerRef,
        location: Option<GlobalPos>,
    ) -> bool;
    /// Side: server.
    /// `Player.setSimulationDistance`: tells that player's client how far around them entities are
    /// simulated, from 2 to 32 chunks (`ClientboundSetSimulationDistancePacket`). Only their client
    /// changes: the server's simulation distance and the other players keep theirs. False when the
    /// value is outside 2 to 32 or the player is not on here.
    #[access(WorldOnly)]
    fn player_set_simulation_distance(&mut self, player: PlayerRef, chunks: i32) -> bool;
    /// Side: server.
    /// `FoodData.eat(nutrition, saturationModifier)`: adds `nutrition` to
    /// the food level (0 to 20) and `nutrition * modifier * 2` to the
    /// saturation, which stays at most the food level.
    #[access(WorldOnly)]
    fn player_feed(&mut self, player: PlayerRef, nutrition: i32, saturation_modifier: f32) -> bool;
    /// Side: server.
    /// `Player.causeFoodExhaustion`: adds exhaustion (at most 40), as
    /// sprinting or jumping does. An invulnerable player (creative) or a
    /// spectator gets none, and the call still returns true.
    #[access(WorldOnly)]
    fn player_add_exhaustion(&mut self, player: PlayerRef, amount: f32) -> bool;
    /// Side: server.
    /// `FoodData.setFoodLevel`: sets the food level as it is, unclamped,
    /// as vanilla does.
    #[access(WorldOnly)]
    fn player_set_food_level(&mut self, player: PlayerRef, level: i32) -> bool;
    /// Side: server.
    /// `FoodData.setSaturation`: sets the saturation as it is, unclamped.
    #[access(WorldOnly)]
    fn player_set_saturation(&mut self, player: PlayerRef, saturation: f32) -> bool;
    /// Side: server.
    /// Sets the exhaustion as it is (Paper's `HumanEntity#setExhaustion`;
    /// vanilla's `FoodData` only adds to it).
    #[access(WorldOnly)]
    fn player_set_exhaustion(&mut self, player: PlayerRef, exhaustion: f32) -> bool;
    /// Side: server.
    /// `ServerPlayer.setExperiencePoints`: sets the progress toward the next
    /// level to `points` of the points it needs, kept below a full bar. The
    /// level and the total are kept.
    #[access(WorldOnly)]
    fn player_set_experience_points(&mut self, player: PlayerRef, points: i32) -> bool;
    /// Side: server.
    /// `ServerPlayer.setExperienceLevels`: sets the level, keeping the
    /// progress and the total.
    #[access(WorldOnly)]
    fn player_set_experience_levels(&mut self, player: PlayerRef, levels: i32) -> bool;
    /// Side: server.
    /// Changes a player's game mode as `ServerPlayer.setGameMode` and
    /// `/gamemode` do, including the cancellable change hook and ability
    /// updates. Returns false for a stale or unavailable player, an active
    /// outer guest, no change, or a canceled change.
    #[access(WorldOnly)]
    fn player_set_game_mode(&mut self, player: PlayerRef, mode: GameMode) -> bool;
    /// Side: server.
    /// `Inventory.setSelectedSlot`: makes `slot` (0 to 8) the hotbar slot the player holds and
    /// tells their client (`ClientboundSetHeldSlot`), as `/clear`-style server code does. A new
    /// slot ends a main-hand use in progress, as the client's own switch does, and asks no
    /// `player_switch_hotbar_slot_pre`: that hook is for the player's own input. Returns false for
    /// a slot past 8, a stale or unavailable player, and a dead one; true when the player already
    /// held `slot`.
    #[access(WorldOnly)]
    fn player_set_selected_slot(&mut self, player: PlayerRef, slot: usize) -> bool;
    /// Side: server.
    /// Makes the player's crafting results again from their grids, as
    /// `AbstractContainerMenu.slotsChanged` does after a change to a grid, and tells their client:
    /// for a mod whose `crafting_recipe_choice` answer changed while the grid did not (Polymorph's
    /// selection packet). Covers the inventory's grid, an open crafting table and an open mod
    /// crafting menu; the mods' `prepare_item_craft` has its say as after a click. Returns false
    /// for a stale or unavailable player and one whose state is swapped in for a turn (code
    /// running in that player's own turn): call it from the next `server_tick` instead.
    #[access(WorldOnly)]
    fn player_crafting_changed(&mut self, player: PlayerRef) -> bool;
    /// Side: server.
    /// The swap-hands key for a mod's call: the main-hand and off-hand stacks trade places, as
    /// the F key does for a player who is not a spectator. The inventory sync tells the
    /// client. Returns `true` when the hands were swapped. `false` for a spectator, a client,
    /// and a stale or dead handle, with nothing changed. The call is not a key press: the
    /// `player_swap_hands` hook is not heard for it, and it does not stop an item in use.
    #[access(WorldOnly)]
    fn player_swap_hands(&mut self, player: PlayerRef) -> bool;
    /// Side: server.
    /// `Player#dropItem(boolean)` (`Player.drop(true)`, the drop key): throws the player's
    /// selected stack from their eyes along their view, the whole stack when `whole_stack` is
    /// true and one item otherwise. It takes the same path as the drop key: a held item's
    /// `on_dropped_by_player` part and listeners may keep the stack, and the removal is not
    /// predicted by any client, so the next inventory sync shows it. Returns `true` when a
    /// stack was thrown. `false` for an empty hand, a spectator, a stack kept by a part or a
    /// listener, and a refused handle: a stale or dead player, or a client.
    #[access(WorldOnly)]
    fn player_drop_selected(&mut self, player: PlayerRef, whole_stack: bool) -> bool;
    /// Side: server.
    /// `Player.drop(stack, false, thrown_by_player)`: `stack` is thrown from the player's eyes
    /// along their view as an item entity, with the main hand swinging and `item_toss` asked
    /// first. Nothing is taken from an inventory: the stack is the caller's, taken out through
    /// the item places first, which is what separates it from giving or dropping into the
    /// inventory. `thrown_by_player` names the player as the item's thrower, as the drop key
    /// does. `Ok(None)` when the stack is in the world; otherwise `Ok(Some(stack))` comes back, untouched, for
    /// the caller to put back: an empty stack, a stale or dead player, or a toss a mod canceled
    /// (`item_toss`), so a refused drop never loses items. Invalid API stack conversion returns
    /// `StackWriteError`, as other checked stack writes do.
    #[access(WorldOnly)]
    fn player_drop_stack(
        &mut self,
        player: PlayerRef,
        stack: ItemStack,
        thrown_by_player: bool,
    ) -> Result<Option<ItemStack>, StackWriteError>;
    /// Side: server.
    /// Remove a fake without treating it as a disconnect or saving it.
    #[access(WorldOnly)]
    fn player_remove_fake(&mut self, player: PlayerRef) -> bool;
    /// Side: server.
    /// Replace a fake player's participation in level simulation, returning the previous
    /// choices. A new fake starts with all four off. Retrieving it again keeps the choices.
    /// The server uses the change on its next simulation pass. Each region reads the
    /// latest published choices at the start of its tick. Use `FakePlayerPresence::default()` to
    /// opt out. Refuses real players (`NotFake`), stale, departing or out-of-level
    /// players (`Stale`) and calls during a guest turn, action or transaction (`Busy`).
    /// Call from `server_tick` after placing the fake.
    #[access(WorldOnly)]
    fn player_set_fake_presence(
        &mut self,
        player: PlayerRef,
        presence: FakePlayerPresence,
    ) -> Result<FakePlayerPresence, ActionRefused>;
    /// Side: server.
    /// `Player.awardStat(stat, amount)`: adds `amount`, as the game does
    /// for its own counts, so `player_stat_award` hears it and may rewrite or cancel
    /// it, and scoreboard criteria follow. False for a player it can't
    /// reach.
    #[access(WorldOnly)]
    fn player_award_stat(
        &mut self,
        player: PlayerRef,
        stat_type: StatType,
        key: &str,
        amount: i32,
    ) -> bool;
    /// Side: server.
    /// `Player.resetStat`: sets the statistic back to 0, which scoreboard
    /// criteria follow. False for a player it can't reach.
    #[access(WorldOnly)]
    fn player_reset_stat(&mut self, player: PlayerRef, stat_type: StatType, key: &str) -> bool;
    /// Side: server.
    /// `ServerPlayer.awardRecipes`, as `/recipe give` does: the recipes
    /// unlock in the player's book, with their toasts and the
    /// `player_recipe_discovered` hook, and the client hears of them.
    /// Unknown ids are skipped. The number of recipe displays added, None
    /// for a player it can't reach.
    #[access(WorldOnly)]
    fn player_award_recipes(&mut self, player: PlayerRef, recipes: &[&str]) -> Option<i32>;
    /// Side: server.
    /// `ServerPlayer.resetRecipes`, as `/recipe take` does. The number of
    /// recipe displays taken out, None for a player it can't reach.
    #[access(WorldOnly)]
    fn player_reset_recipes(&mut self, player: PlayerRef, recipes: &[&str]) -> Option<i32>;
    /// Side: server.
    /// `ExperienceOrb.playerTouch`: Mending repairs the player's damaged
    /// items with `points` first (`ExperienceOrb.repairPlayerItems`), then
    /// only the rest goes to their experience
    /// (`Player.giveExperiencePoints`), with the level-up sound. No orb
    /// pickup sound. False, and nothing given, as the other writes; `points`
    /// above `i32::MAX` is refused before Mending repairs anything.
    #[access(WorldOnly)]
    fn player_give_experience_points(&mut self, player: PlayerRef, points: u32) -> bool;
    /// Side: server.
    /// `Player.giveExperienceLevels`: adds `levels`, or takes them off when
    /// negative, as the anvil and the enchanting table charge with. Below 0
    /// the level, the total and the progress toward the next level are all 0.
    #[access(WorldOnly)]
    fn player_give_levels(&mut self, player: PlayerRef, levels: i32) -> bool;
    /// Side: server.
    /// `StopSoundCommand` for one player: their client stops the playing
    /// sounds that match `sound` (an event id) and `source`; `None` matches
    /// any. True means sent.
    #[access(WorldOnly)]
    fn player_stop_sound(
        &mut self,
        player: PlayerRef,
        sound: Option<&str>,
        source: Option<SoundSource>,
    ) -> bool;
    /// Side: server.
    /// `PlaySoundCommand` for one player: plays sound event `sound` at the
    /// player, for them only, under `source`'s volume slider. The seed is the
    /// level random's `nextLong`, drawn once per call. True means sent, not
    /// heard.
    #[access(WorldOnly)]
    fn player_play_sound(
        &mut self,
        player: PlayerRef,
        sound: &str,
        source: SoundSource,
        volume: f32,
        pitch: f32,
    ) -> bool;
    /// Side: server.
    /// Play a sound at a fixed position in this player's world for this player alone.
    /// The server sends it even at a distance. Client volume, range and resource packs
    /// still determine whether it can be heard. Coordinates must fit the sound packet's
    /// signed eighth-block units. Volume and pitch must be finite and nonnegative.
    /// Uses [`PlayerRef::play_sound`]'s event checks and seed draw. A transaction
    /// publishes the sound at root commit, provided the player is still available.
    #[access(WorldOnly)]
    fn player_play_sound_at(
        &mut self,
        player: PlayerRef,
        sound: &str,
        source: SoundSource,
        at: [f64; 3],
        volume: f32,
        pitch: f32,
    ) -> Result<(), PlayerSoundRefusal>;
    /// Side: server.
    /// Applies the profile properties a mod set (`player_set_profile_property`) the way
    /// SkinsRestorer's `applySkin` does: the other players get the player again as
    /// `player_refresh` sends it, and the player's own client is sent their own entry in the player
    /// list again, removed and added with the profile as it is now, so their own view of their
    /// skin changes without a rejoin. A skin's cape and model parts are read from the same
    /// entry. False for a stale or unavailable player, a fake player, and a player not placed in
    /// a level yet (a login still under way).
    #[access(WorldOnly)]
    fn player_apply_skin(&mut self, player: PlayerRef) -> bool;
    /// Side: server.
    /// The calling mod's chunk areas for this player, in place of the ones it asked before; an
    /// empty slice withdraws them, and other mods' areas stay. The engine keeps each area's
    /// chunks loaded with a ticket of its own (`Loaded`, or `Ticking` as a player's simulation
    /// ticket), generates what is missing, and sends a level besides the player's own to a client
    /// that can view it. A chunk no area covers any more is forgotten 52 ticks later. An area
    /// counts as no player for spawning, sleeping, raids or any other rule. Areas are never saved
    /// and end when the player leaves. A call that breaks a limit changes nothing and names it.
    #[access(WorldOnly)]
    fn player_set_chunk_areas(
        &mut self,
        player: PlayerRef,
        areas: &[ChunkArea],
    ) -> Result<(), ChunkAreaRefusal>;
    /// Side: server.
    /// Centres the player's chunk tracking on `center`, a chunk of their own level, as
    /// `ServerPlayer.setCamera` does for a camera entity but without moving the player: the
    /// chunks around it are loaded (and tick) as around a player, to the server's view distance,
    /// and sent to their client to the client's view distance, with the chunk cache centre moved
    /// there so the client keeps and draws them. The chunks around the player themself stay
    /// loaded but are no longer sent while the centre is elsewhere. `None` puts the tracking
    /// back on the player. For a camera mod (a drone, a cinematic camera, a remote view). The
    /// centre ends at a respawn, a level change and when the player leaves. False, changing
    /// nothing, for a stale handle, a player not online, a centre past the world border's
    /// farthest chunk (1,875,000 on an axis) and off a server.
    #[access(WorldOnly)]
    fn player_set_view_center(&mut self, player: PlayerRef, center: Option<ChunkPos>) -> bool;
    /// Side: server.
    /// `ServerPlayerGameMode.destroyBlock`: breaks the block at `pos` in the player's level as
    /// this player breaks it, as FTB Ultimine does for each block of a vein. The player's own
    /// checks hold: a spectator, an adventure player whose tool can't break it, a held item that
    /// can't break blocks (a sword in creative), a game master block without the permission and
    /// a dedicated server's spawn protection leave it. Then `break_block` hears it and may cancel
    /// it, and the break runs as the player's own: the block's effects, events, particles and
    /// sound, `player_destroyed_block`, the loot rolled for the held item and its enchantments,
    /// `block_drops` with this player as the breaker, the item's wear, the mined statistic and
    /// the exhaustion. A vein miner takes each block's drops and experience in `block_drops` and
    /// sets them down where it wants with `LevelRef::pop_resource` and
    /// `LevelRef::award_experience`; what else the break sets loose (a torch losing its support,
    /// a container's contents) still drops in the world. With `into_inventory`, the drops left
    /// after `block_drops` go to the player's inventory instead, and what doesn't fit drops from
    /// them as `Inventory.placeItemBackInInventory` drops it. The player needn't reach or look at
    /// the block. Breaking from `break_block` or `block_drops` makes them hear these breaks too:
    /// a mod keeps its own guard, and a break started from inside eight others is refused (a
    /// Horizon safeguard that the reference does not have). True when the block was removed; false, with nothing broken, for a stale handle, a player who
    /// isn't here or is dead, air, an unloaded block, a block no survival player can break
    /// (bedrock), a canceled break, and off a server.
    #[access(WorldOnly)]
    fn player_destroy_block(
        &mut self,
        player: PlayerRef,
        pos: [i32; 3],
        into_inventory: bool,
    ) -> bool;
    /// Side: server.
    /// Whether breaking the block at `pos` as this player would be stopped without changing the
    /// level (`CommonHooks.fireBlockBreak`, asked where `ServerPlayerGameMode.destroyBlock` asks
    /// it). Runs the player's break checks (a held item's `can_destroy_block`,
    /// `blockActionRestricted` — spectator or adventure without a matching tool — and game master
    /// blocks without the permission) and then `break_block` listeners as this player, without
    /// removing the block or wearing the tool. Answers `Some(true)` when a check refuses the break
    /// or a `break_block` listener cancels it, and `Some(false)` when it would proceed. A held
    /// debug stick answers `Some(true)` as in vanilla (`DebugStickItem.canDestroyBlock`), without
    /// selecting a property on the held stack. Shares the nesting limit of `destroy_block` (eight breaks or
    /// asks inside one another on the server thread): a listener that asks again at the limit is
    /// refused (`Some(true)`). None for a stale handle, a player who isn't here, is dead or is in
    /// another level than the one in place, an unloaded block, and on a client.
    #[access(WorldOnly)]
    fn player_break_canceled(&mut self, player: PlayerRef, pos: [i32; 3]) -> Option<bool>;
    /// Side: server.
    /// Whether an `entity_place` listener would cancel this player placing `state` at `pos`
    /// against the block at `pos` shifted by `face`'s opposite (`EventHooks.onBlockPlace`). Posts
    /// `entity_place` as a single placement by this player of `state` at `pos` against that
    /// neighbour, and answers `Some(true)` when a listener cancels it and `Some(false)` otherwise.
    /// Nothing is placed and no game placement rule is checked (use `may_use_item_at` for the
    /// game's own rule). Shares the nesting limit of `destroy_block` (eight breaks or asks inside
    /// one another on the server thread): a listener that asks again at the limit is refused
    /// (`Some(true)`). None for a stale handle, a player who isn't here, is dead or is in another
    /// level than the one in place, an unloaded block, an unknown state, and on a client.
    #[access(WorldOnly)]
    fn player_place_canceled(
        &mut self,
        player: PlayerRef,
        pos: [i32; 3],
        face: BlockFace,
        state: BlockState,
    ) -> Option<bool>;
    /// Side: both.
    /// Simulate one client movement tick for this server player or fake player without
    /// changing it. Refuses stale, absent, dead, spectator or riding players and invalid
    /// input.
    #[access(WorldOnly)]
    fn player_simulate_move(
        &mut self,
        player: PlayerRef,
        input: PlayerInput,
    ) -> Option<SimulatedMove>;
    /// Side: server.
    /// Runs one movement tick of `input` on a fake player and keeps it: its position,
    /// velocity, look, ground and sprint become the simulated ones, as a client's own move
    /// would leave them, and the next call starts from there. A real player's client owns its
    /// movement, so only a fake takes it; the level is read as `player_simulate_move` reads
    /// it. None for a real player, a stale handle, an input refused there, and inside another
    /// player's turn (a fake's own included) or while a guest is swapped in.
    #[access(WorldOnly)]
    fn player_apply_move(&mut self, player: PlayerRef, input: PlayerInput)
    -> Option<SimulatedMove>;
    /// Side: server.
    /// Respawns a dead player as their client's Respawn button does
    /// (`ServerGamePacketListenerImpl.handleClientCommand`'s `PERFORM_RESPAWN`, then
    /// `PlayerList.respawn`): at their respawn point, else the world spawn, with
    /// `player_respawned` heard. It is a call for outside every player's hook, and it
    /// returns once the player is alive again. Each refusal changes nothing and is named by
    /// `RespawnRefusal`, checked in this order: `Client`, `InPlayerHook` (a player's state is
    /// swapped in; call it from `server_tick`), `Stale` (no player on this server behind the
    /// handle), `NoConnection` (a fake player, or the world's own player in a single-player
    /// world) and `Alive` (health above 0 and the game not won: the Respawn button
    /// ignores exactly that player; one who has won the game and is watching the End poem is
    /// respawned even alive, on the server's next tick, as the button does).
    #[access(WorldOnly)]
    fn player_respawn(&mut self, player: PlayerRef) -> Result<(), RespawnRefusal>;
    /// Side: server.
    /// The play packets the player's connection sent and received since the last call while
    /// packets were counted (`count_packets`), by direction (sent first) then id; clears them.
    /// Keep-alives and the disconnect are counted; packets of the login and configuration
    /// phases are not. Empty while nothing was counted. None for a stale or unavailable
    /// player, one with no connection (a fake player), and on a client.
    #[access(WorldOnly)]
    fn player_take_packet_counts(&mut self, player: PlayerRef) -> Option<Vec<PacketCount>>;
    /// Side: server.
    /// Acknowledges the player's block actions up to `sequence`
    /// (`ServerGamePacketListenerImpl.ackBlockChangesUpTo`), for a mod that handled one itself,
    /// such as an editor's own message: the client's predicted blocks settle on the server's
    /// states once it gets `ClientboundBlockChangedAckPacket`, which goes after the next tick's
    /// block changes. Pending acknowledgements take the maximum: a lower sequence after a
    /// higher one has no effect. Any nonnegative sequence is accepted, so a value too high can
    /// end pending client predictions early. Refuses, queueing nothing, with
    /// `PlayerWorldRefusal`: `Client`, `Stale`, `NoConnection` and `NegativeSequence`.
    #[access(WorldOnly)]
    fn player_ack_block_changes(
        &mut self,
        player: PlayerRef,
        sequence: i32,
    ) -> Result<(), PlayerWorldRefusal>;
    /// Side: server.
    /// Shows that player alone `state` at `pos` in their level (`ClientboundBlockUpdatePacket`
    /// to their client; Paper's `Player.sendBlockChange`), at once. The world is not changed:
    /// the real block comes back when it or its chunk is next sent, as in vanilla, so a mod
    /// sends it again while it still wants it shown. The visual override is not remembered;
    /// it does not itself acknowledge or clear pending client predictions.
    /// Refuses, sending nothing, with `PlayerWorldRefusal`: `Client`, `Stale`, `NoConnection`, `UnknownState` and
    /// `PositionNotSendable` (y outside -2048..=2047, x or z outside -33554432..33554432).
    #[access(WorldOnly)]
    fn player_show_block(
        &mut self,
        player: PlayerRef,
        pos: [i32; 3],
        state: BlockState,
    ) -> Result<(), PlayerWorldRefusal>;
    /// Side: server.
    /// Points that player's view at `entity` (`ClientboundSetCameraPacket`), as a spectator's
    /// click on an entity does, or with `None` back at the player. Only the client's view
    /// changes: the server only remembers which entity a mod pointed the view at (a disguise change points it again), moves nothing and checks nothing, so
    /// the game mode, position and chunks stay the player's own. The client follows an entity it
    /// tracks and ignores one it does not have, so a mod points the camera from
    /// `player_start_tracking` or at an entity the player sees. A client takes the view back on
    /// its own when the entity goes, and the player's sneak key ends the view of a client in
    /// spectator mode only, and only for a camera the server keeps: a view this call set on
    /// a spectator the server has no camera for stays until the mod sends `None` (from a sneak
    /// hook, for one). Refuses with `ViewerPresentationRefusal`: `Client`, `Stale`, `NoConnection`
    /// and `StaleEntity`.
    #[access(WorldOnly)]
    fn player_set_camera_entity(
        &mut self,
        player: PlayerRef,
        entity: Option<EntityRef>,
    ) -> Result<(), ViewerPresentationRefusal>;
    /// Side: server.
    /// Sets the name the player's profile has in the Tab list entry other clients are sent
    /// (`name` in `ClientboundPlayerInfoUpdatePacket`'s add-player entry), which their name tag
    /// shows when no team or display name replaces it, or with `None` the real one again. Other
    /// players see it once the player is sent to them again (`player_refresh`); chat, commands,
    /// scoreboards, saves and `player_profile` keep the real name. A name is 1 to 16 characters
    /// from the printable ASCII range 33..=126 (vanilla's `isValidPlayerName`). Refuses with
    /// `ViewerPresentationRefusal`: `Client`, `Stale`, `NoConnection` and `InvalidName`.
    #[access(WorldOnly)]
    fn player_set_profile_name(
        &mut self,
        player: PlayerRef,
        name: Option<&str>,
    ) -> Result<(), ViewerPresentationRefusal>;
    /// Side: server.
    /// Shows that player alone `text` in place of the number of `target`'s score in the
    /// objective the world shows in display slot `slot` (`list`, `sidebar`, `below_name`, or a
    /// team colour's `sidebar.team.<colour>`): `ClientboundSetScorePacket` with a fixed number
    /// format. `score` is the value the client holds the score at (it orders a sidebar); `None`
    /// sends it with the objective's own format, which is how the real number shows again. The
    /// server's scoreboard is untouched, and the next score update the server sends for that
    /// holder shows the real number again. Refuses, sending nothing, with `ViewerPresentationRefusal`:
    /// `Client`, `Stale`, `NoConnection`, `NoObjective` (no such slot, or nothing shown in it),
    /// `EmptyTarget` and `TooLarge` (a text the network cannot carry).
    #[access(WorldOnly)]
    #[deprecated(note = "use `PlayerRef::set_score_text`, which takes a `DisplaySlot`")]
    fn player_set_display_score_text(
        &mut self,
        player: PlayerRef,
        slot: &str,
        target: &str,
        score: i32,
        text: Option<Text>,
    ) -> Result<(), ViewerPresentationRefusal>;
    /// Side: server.
    /// Shows that player alone `state` at `pos` with the block entity data `nbt`
    /// (`ClientboundBlockUpdatePacket` then `ClientboundBlockEntityDataPacket`), for the data a
    /// client draws from a block entity: a sign's text, a banner's patterns, a skull's profile,
    /// a structure block's box. Like `player_show_block` the world is not changed and the real
    /// block comes back when it or its chunk is next sent. Refuses, sending nothing, with
    /// `ViewerPresentationRefusal`: `Client`, `Stale`, `NoConnection`, `UnknownState`,
    /// `PositionNotSendable`, `NoBlockEntity` (a state whose block has no block entity) and
    /// `TooLarge` (data past the network NBT limits).
    #[access(WorldOnly)]
    fn player_show_block_entity(
        &mut self,
        player: PlayerRef,
        pos: [i32; 3],
        state: BlockState,
        nbt: Compound,
    ) -> Result<(), ViewerPresentationRefusal>;
    /// Side: server.
    /// Sends that player the block the world has at `pos` in `level` now, as a
    /// `ClientboundBlockUpdatePacket` (Paper's `Player.sendBlockChange` with the block's own
    /// data): the undo of an earlier `show_block` at that position. The world is not changed.
    /// Refuses, sending nothing, with `PlayerWorldRefusal`: `Client`, `Stale` (no player behind
    /// the handle), `NoConnection` (a fake player), `StaleLevel` (a level of an earlier open of
    /// the world), `OtherLevel` (not the level in place, where the player is), `OutOfWorld` (y
    /// outside the world), `NotLoaded` (the chunk at `pos` is not loaded) and `PositionNotSendable`.
    #[access(WorldOnly)]
    fn player_revert_block_change(
        &mut self,
        player: PlayerRef,
        level: LevelRef,
        pos: [i32; 3],
    ) -> Result<(), PlayerWorldRefusal>;
    /// Offers that player's client a resource pack while they play
    /// (`ClientboundResourcePackPushPacket`; Paper's `Player.sendResourcePacks`). The client
    /// downloads `pack.url`, checks it against `pack.sha1` when that is not empty, and asks the
    /// player (with `pack.prompt` when it is set) unless the pack is already loaded or accepted.
    /// A pack with the id of one the client holds replaces it; other ids stack, the newest on
    /// top. Its answers come to `resource_pack_status_v2` with `pack` as `pack.id`. `required` only changes
    /// what the client's screen offers: the server does not disconnect a player who declines
    /// (only the `server.properties` pack does), so a mod acts on a status 1 itself. Refuses,
    /// sending nothing, with `PlayerPackRefusal`: `Client`, `Stale`, `NoConnection`, `UrlTooLong`
    /// (over 32767 UTF-16 code units), `HashTooLong` (over 40 UTF-16 code units) and `BadPrompt`
    /// (text the boundary refuses).
    #[access(WorldOnly)]
    fn player_push_resource_pack(
        &mut self,
        player: PlayerRef,
        pack: ResourcePackOffer,
    ) -> Result<(), PlayerPackRefusal>;
    /// Side: server.
    /// Takes the resource pack `id` off that player's client
    /// (`ClientboundResourcePackPopPacket`; Paper's `Player.removeResourcePack`), or with None
    /// every pack the server pushed to them, the `server.properties` pack included. An id the
    /// client does not hold is ignored by the client. Like vanilla, this does not cancel an
    /// offer still waiting in a consent prompt: accepting that prompt can load the pack later.
    /// Refuses, sending nothing, with `PlayerPackRefusal`: `Client`, `Stale` and `NoConnection`.
    #[access(WorldOnly)]
    fn player_pop_resource_pack(
        &mut self,
        player: PlayerRef,
        id: Option<u128>,
    ) -> Result<(), PlayerPackRefusal>;
    /// Side: server.
    /// Writes `state` at `pos` in `level` for the player, for a state the mod already chose
    /// (an editor's or a schematic's). It is `level_set_block` with a placement's flags
    /// (`NEIGHBORS | CLIENTS`, plus `KNOWN_SHAPE` when `update_neighbour_shapes` is false; without
    /// it the neighbours' shapes update, so fences, walls and stairs connect), so the block entity
    /// follows that write's rules, and then `Block.setPlacedBy` of the block that stands there, run in
    /// the player's turn (a bed places its head, a door its upper half). Nothing else of vanilla's `BlockItem.place`
    /// or `useOn` runs: no check that the block may be placed there (survival, entity
    /// obstruction, build permission, spawn protection), no `placed_block` advancement trigger or
    /// statistic, no place sound, no game event, no item used or consumed, and `setPlacedBy` is
    /// not given the player as placer. The player is only whose turn `setPlacedBy` runs in, so it is
    /// not "as player" in the sense of a use-on. The state is written as given. Refuses, writing
    /// nothing, with `PlayerWorldRefusal`: `Client`, `Stale`, `Dead`, `StaleLevel`, `OtherLevel`
    /// (not the level in place, where the player is), `UnknownState`, `OutOfWorld`, `NotLoaded`
    /// and `Unchanged` (that state already stands there, or the write was refused as
    /// `level_set_block` returns false).
    /// Before calling this for a player-directed action, use `PlayerRef::may_interact`
    /// to check spawn protection and the world border.
    #[access(WorldOnly)]
    fn player_place_block(
        &mut self,
        player: PlayerRef,
        level: LevelRef,
        pos: [i32; 3],
        state: BlockState,
        update_neighbour_shapes: bool,
    ) -> Result<(), PlayerWorldRefusal>;
    /// Numbers: 0..35 main (0..8 hotbar), 36..39 feet to head, 40 offhand,
    /// 41 body, 42 saddle. ItemPlace uses 100..103 for armour and -106 for offhand;
    /// InventoryMenu has no 41 or 42.
    /// `Inventory.setItem(slot, stack)` by `player_inventory_slots`' numbers: `stack` (None
    /// empties it) goes into that slot as `/item replace entity <player> <slot>` puts it,
    /// without the slot's item check, so a worn slot takes any item; the equip sound and
    /// equipment changes follow for 36 to 42. The client is sent the slot with the tick's
    /// inventory sync (`ContainerSetSlot`), as vanilla's `broadcastChanges`. Each refusal
    /// writes nothing and is named by `PlayerDataRefusal`: `Stale` (no online player behind
    /// the handle), `Client`, `Dead`, `SlotOutOfRange` (a slot past 42, never a panic),
    /// `Stack` (an item the world lacks, a count or damage the item does not allow) and
    /// `Unreadable` (`stack` would replace one `player_inventory_slots` leaves out).
    /// An open transaction journals this write; an abort restores the previous value.
    /// Equipment effects wait for the outermost commit.
    #[access(WorldOnly)]
    fn player_set_inventory_slot(
        &mut self,
        player: PlayerRef,
        slot: u32,
        stack: Option<ItemStack>,
    ) -> Result<(), PlayerDataRefusal>;
    /// Side: server.
    /// The stack in inventory slot `slot` (`player_inventory_slots`' numbers) changed in place,
    /// as vanilla's and NeoForge mods' code edits the slot's own stack (`ItemStack.set`,
    /// `hurtAndBreak`, an energy item being charged in an armour slot): when the slot holds the
    /// same item as `stack`, the slot takes `stack` with no equip sound and no equip game event,
    /// those being `setItemSlot`'s `onEquipItem`, so a worn stack rewritten every tick is not
    /// heard or felt by sculk sensors every tick; its attribute modifiers and the client's slot
    /// follow as `player_set_inventory_slot`'s do. A slot that holds another item or nothing is
    /// not a change in place: `stack` goes in as `player_set_inventory_slot` puts it, equip
    /// sound and game event included. Refuses as `player_set_inventory_slot` does. An open
    /// transaction journals this write; an abort restores the previous value, and the
    /// equipment modifiers wait for the outermost commit.
    #[access(WorldOnly)]
    fn player_update_inventory_slot(
        &mut self,
        player: PlayerRef,
        slot: u32,
        stack: ItemStack,
    ) -> Result<(), PlayerDataRefusal>;
    /// Side: server.
    /// Takes everything the player carries (`player_inventory_slots`' slots 0 to 42: main
    /// inventory, armour, off hand, body and saddle) out of them in one write and returns it
    /// as `player_inventory_slots` lists it, the slots now empty: a grave collecting a keep-
    /// inventory player's items. It is the one write a dead player allows, as their inventory
    /// is still theirs until they respawn; `player_set_inventory_slot` refuses `Dead`. The
    /// client is sent the slots with the tick's inventory sync, and equipment effects follow
    /// as for `player_set_inventory_slot`. Refuses, taking nothing: `Stale` (no online player
    /// behind the handle) and `Client`. A player carrying nothing returns an empty list.
    /// An open transaction journals this write; an abort restores the items.
    #[access(WorldOnly)]
    fn player_take_inventory(
        &mut self,
        player: PlayerRef,
    ) -> Result<Vec<(u32, ItemStack)>, PlayerDataRefusal>;
    /// Side: server.
    /// `PlayerEnderChestContainer.setItem(slot, stack)`: `stack` (None empties it) in ender
    /// chest slot `slot` (0 to 26). A player looking into their ender chest is sent the slot
    /// with the open menu's sync. Refuses as `player_set_inventory_slot` does, with
    /// `SlotOutOfRange { last: 26 }` for a slot past 26 (never a panic).
    /// An open transaction journals this write; an abort restores the previous value.
    #[access(WorldOnly)]
    fn player_set_ender_chest_slot(
        &mut self,
        player: PlayerRef,
        slot: u32,
        stack: Option<ItemStack>,
    ) -> Result<(), PlayerDataRefusal>;
    /// Side: server.
    /// Gives `stack` as `/give` does, components and all: `Inventory.add` fills matching
    /// stacks, then empty slots (the selected one first); what does not fit is thrown from
    /// the player's eyes with no pickup delay and only they may pick it up; a stack that went
    /// in whole plays the pickup sound. Refuses, with nothing given, with `Stale`, `Client`,
    /// `Dead` or `Stack`, as `player_set_inventory_slot` does.
    /// An open transaction journals this write; an abort restores the previous value.
    /// Overflow drops and pickup sounds wait for the outermost commit.
    #[access(WorldOnly)]
    fn player_give_stack(
        &mut self,
        player: PlayerRef,
        stack: ItemStack,
    ) -> Result<(), PlayerDataRefusal>;
    /// Side: server.
    /// Replaces the compound mods keep on a server player (`player_persistent_data`) with
    /// `data`; an empty compound takes it away. It is saved with the player and never sent to
    /// a client; changing it raises no notification, so a mod that wants to hear of changes
    /// keeps its own. On a death respawn and on a player's first exit from the End (before
    /// the credits) only the `PlayerPersisted` sub-compound is carried to the new player, as
    /// NeoForge does, and every other key is lost; dimension changes, later End exits and
    /// teleports keep the whole compound. For ports: new mods use attachments. Refuses,
    /// writing nothing: `Stale`, `Client`, `Dead`, and `TooDeep` for data that would sit 512
    /// levels deep or more in the player's file.
    /// An open transaction journals this write; an abort restores the previous value.
    #[access(WorldOnly)]
    fn player_set_persistent_data(
        &mut self,
        player: PlayerRef,
        data: Compound,
    ) -> Result<(), PlayerDataRefusal>;
    /// Side: server.
    /// Replaces a server player's advancement progress with `json` (the text
    /// `player_advancements` gives, or another server's file), as `PlayerAdvancements.reload`
    /// then `applyFrom` load a file: advancements this server lacks are dropped, nothing is
    /// awarded (no toast, chat line or reward), and the player's client is sent the whole
    /// tree again with the next update. False, with nothing changed, for text that is not a
    /// JSON object, a stale, unavailable or dead player, a player with no connection, and on
    /// a client.
    #[access(WorldOnly)]
    fn player_set_advancements(&mut self, player: PlayerRef, json: &str) -> bool;
    /// Side: server.
    /// Awards a criterion of loaded advancement `id` to a server player
    /// (`PlayerAdvancements.award`). With `criterion` `None` it grants each criterion not yet
    /// granted, as `/advancement grant` does, but nothing at all once the advancement is done,
    /// even if some of its criteria were never granted. Fires `player_advancement_progress`,
    /// grants completion rewards and toasts in the player's own level when the advancement
    /// becomes done, and queues the progress update to the player's client. Returns `true` if
    /// progress changed (with `None`, whenever the advancement was not yet done); `false` for
    /// an unknown advancement or criterion, an already-granted criterion, an advancement
    /// already done when `criterion` is `None`, a fake/stale/unavailable player, or on a client.
    #[access(WorldOnly)]
    fn player_award_advancement(
        &mut self,
        player: PlayerRef,
        id: &Identifier,
        criterion: Option<&str>,
    ) -> bool;
    /// Side: server.
    /// Revokes a criterion (or every granted criterion when `criterion` is `None`) of loaded
    /// advancement `id` from a server player (`PlayerAdvancements.revoke`). Fires
    /// `player_advancement_progress` for each revoked criterion and queues the update to the
    /// player's client. Returns `true` if progress changed; `false` for an unknown advancement
    /// or criterion, a target with nothing to revoke, a fake/stale/unavailable player, or on a
    /// client.
    #[access(WorldOnly)]
    fn player_revoke_advancement(
        &mut self,
        player: PlayerRef,
        id: &Identifier,
        criterion: Option<&str>,
    ) -> bool;
    /// Side: server.
    /// The player's live progress on one loaded advancement
    /// (`PlayerAdvancements.getOrStartProgress`), returning the same
    /// [`AdvancementProgress`] snapshot captured by `player_advancement_progress` events:
    /// all criteria in definition order with their stored grant dates (or `None`),
    /// requirement groups, satisfied group count, and `done`. An untouched loaded
    /// advancement returns every criterion with `obtained_at: None`,
    /// `completed_requirements == 0`, and `done == false`. `None` for an unknown
    /// advancement id, a stale or unavailable player, or on a client.
    #[access(WorldOnly)]
    fn player_advancement_progress(
        &mut self,
        player: PlayerRef,
        id: &Identifier,
    ) -> Option<AdvancementProgress>;
    /// Side: server.
    /// Sets property `name` of the player's game profile (`textures` for
    /// a skin: Mojang's base64 value and its signature, which the client
    /// checks on an online-mode server), replacing one of the same name.
    /// Other players see it once the player is sent to them again
    /// (`player_refresh`). False for a stale or unavailable player, a fake
    /// player, an empty name, a name, value or signature longer than the
    /// protocol allows (64, 32767 and 1024 UTF-16 code units, so a character past
    /// the basic plane counts twice), and a name the profile does not have yet
    /// when it already holds 16 properties (replacing one of its own names
    /// still works). The integrated server's owner keeps the account's other
    /// properties, of which a profile lists at most 16 in all (the mod's win).
    /// The player's login properties (`player_profile`) stay as they are.
    #[access(WorldOnly)]
    fn player_set_profile_property(
        &mut self,
        player: PlayerRef,
        name: &str,
        value: &str,
        signature: Option<&str>,
    ) -> bool;
    /// Side: server.
    /// Sends the player to the other players again, as Paper's
    /// `hidePlayer` then `showPlayer` does: over the next two ticks they
    /// leave every other player's Tab list and world and come back with
    /// their profile as it is now, so a new skin shows. The player's own
    /// view keeps the skin their client has until they change level or join
    /// again. A player a mod hid (`player_hide`) stays hidden from whom it
    /// hid them. False for a stale or unavailable player and a fake player.
    #[access(WorldOnly)]
    fn player_refresh(&mut self, player: PlayerRef) -> bool;
    /// Side: server.
    /// Replaces all of the player's statistics with `json` (the text `player_statistics`
    /// gives, or another server's `stats/<uuid>.json`), as `StatsCounter.setValue` for each
    /// (Paper's `Player.setStatistic`): a statistic `json` lacks goes back to 0, scoreboard
    /// objectives on a statistic's criterion follow, and the client gets the changed values
    /// the next time it asks (its statistics screen). `player_stat_award` is not heard.
    /// False, with nothing changed, for text that is not a JSON object, a stale, unavailable
    /// or dead player and on a client.
    #[access(WorldOnly)]
    fn player_set_statistics(&mut self, player: PlayerRef, json: &str) -> bool;
    /// Side: server.
    /// Sets a server player's velocity in blocks a tick and tells their
    /// client (`Entity.setDeltaMovement` with `hurtMarked`, which sends
    /// `ClientboundSetEntityMotionPacket` about the player themselves; Paper's
    /// `Player.setVelocity`). The client owns a player's motion, so it moves
    /// by the new value from its next tick. `entity_push` adds to the
    /// velocity instead; `entity_set_velocity` refuses players. False for a
    /// stale or unavailable player, a displaced outer player, and a value
    /// that is not finite.
    #[access(WorldOnly)]
    fn player_set_velocity(&mut self, player: PlayerRef, velocity: [f64; 3]) -> bool;
    /// Side: server.
    /// Offers the player a resource pack (`ClientboundResourcePackPushPacket` in play, Paper's
    /// `Player.setResourcePack(url, hash, required, prompt)`). The pack's id is the name UUID of
    /// `url`, as the server's own `resource-pack` setting makes it, so offering the same url again
    /// replaces the pack. `sha1` is 40 hex digits, or empty when the client should compare nothing;
    /// `required` makes the client refuse to stay without it; `prompt` is the plain text of the
    /// confirmation screen. The answer comes back through `resource_pack_status`. False, with
    /// nothing sent, for a stale, unavailable or fake player, an empty `url` or one longer than
    /// 32767 characters, and a `sha1` that is neither empty nor 40 hex digits.
    #[access(WorldOnly)]
    fn player_send_resource_pack(
        &mut self,
        player: PlayerRef,
        url: &str,
        sha1: &str,
        required: bool,
        prompt: Option<&str>,
    ) -> bool;
    /// Side: server.
    /// Sets how many chunks around the player the server sends and keeps them (Paper's
    /// `Player.setViewDistance`), from 2 up to the server's view distance; a value outside is
    /// clamped, as `ChunkMap.getPlayerViewDistance` clamps what a client asks for. Their chunks
    /// follow from the next tick. The value lasts until the client sends its settings again or the
    /// server's own view distance changes, which set it back to what the client asked for. False for
    /// a stale, unavailable or fake player.
    #[access(WorldOnly)]
    fn player_set_view_distance(&mut self, player: PlayerRef, chunks: i32) -> bool;
    /// Side: server.
    /// Resolves the selector `token` (`@a`, `@e[type=villager]`, `@p`, a player name) as a command
    /// the player ran would: `@s` and `@p` are them, a `distance` is from them (Paper's
    /// `Server.selectEntities(sender, token)`). The token must be exactly one selector; the answer
    /// is the entities it names now, possibly none. `None` for a token that does not parse, a
    /// stale, unavailable or fake player and a client.
    #[access(WorldOnly)]
    fn player_select_entities(&mut self, player: PlayerRef, token: &str) -> Option<Vec<EntityRef>>;
    /// Side: server.
    /// Sets whether a server player or guest is sneaking (`Player#setSneaking`): the shift-key
    /// state the crouching pose and hitbox follow, as a guest's own sneak key sets it. A fake
    /// player takes it too, which is how a fake player is shown crouched. False for a stale handle, a
    /// client, or a player the server does not hold in place.
    #[access(WorldOnly)]
    fn player_set_sneaking(&mut self, player: PlayerRef, sneaking: bool) -> bool;
    /// Side: server.
    /// Says that the calling mod holds the player up on something the server doesn't know as a
    /// block or an entity (a turning platform, a train). It counts for the rest of this server
    /// tick and through the next, so call it every tick the player stands there. Meanwhile the
    /// player isn't kicked for flying, the anticheat's `ground` check takes their claim of the
    /// ground, and they don't fall: the fall distance so far is forgotten, and no move adds to it
    /// or lands. Read `entity_fall_distance` first where the landing itself should hurt.
    ///
    /// It moves nobody and doesn't change `entity_on_ground`, which stays what the player's
    /// client says (`set_local_player_on_ground` in the `local_player_moved` hook). The
    /// anticheat's `prediction` check still compares the player's moves with their keys, and a
    /// vehicle they drive is judged on its own. Takes fake players too. For a player the server
    /// moves itself, without a client's reports, each call only forgets the fall so far. False
    /// for a stale handle, a client, or a player the server does not hold in place.
    #[access(WorldOnly)]
    fn player_hold_up(&mut self, player: PlayerRef) -> bool;
    /// Side: server.
    /// Runs every mod's `anvil_update` listeners for `player` at `pos` with `update`'s inputs,
    /// vanilla result and starting edits, in that player's turn (`CommonHooks.onAnvilUpdate`).
    /// Returns `Some(updated)` with the listeners' edits, or `None` when a listener cancelled,
    /// when called re-entrantly from inside an `anvil_update` listener, when `player` is stale
    /// or unavailable, or when an input stack is refused.
    #[access(WorldOnly)]
    fn anvil_update_server(
        &mut self,
        player: PlayerRef,
        pos: [i32; 3],
        update: &AnvilUpdateInputs,
    ) -> Option<AnvilUpdateEdits>;
    /// `BlockState.getCloneItemStack(level, pos, include_data)`: the stack Pick Block gives
    /// this player for the block at `pos`, before `addBlockDataToItem`. Returns the block's
    /// own clone item (such as a crop's seed or a piston head's piston) unless a block part's
    /// `clone_item_stack` answers in its place (run with this player as the acting player).
    /// Block-entity data is not copied onto the stack; reach and game mode are not checked,
    /// and nothing is given to the player. None for air (an empty stack), a stale or
    /// unavailable player, a dead player, a level other than the one in place, an unloaded
    /// position, or a client.
    #[access(WorldOnly)]
    fn player_clone_item_stack(
        &mut self,
        player: PlayerRef,
        level: LevelRef,
        pos: [i32; 3],
        include_data: bool,
    ) -> Option<ItemStack>;
    /// Side: both.
    /// `BlockBehaviour.getDestroyProgress(state, player, level, pos)` with `Player.getDestroySpeed`
    /// and the `can_harvest_block`, `player_harvest_check` and `player_break_speed` hooks: the
    /// share of `state` one tick of mining at `pos` removes using the player's selected hotbar
    /// slot (never the offhand), efficiency, effects, block-break speed, submerged mining and the
    /// on-ground penalty. Returns `0.0` for an unbreakable state (hardness `-1.0`); `pos` need not
    /// currently hold `state`. On a client, answers for the local player only. Returns `None` for
    /// a stale, unavailable or dead player, an unknown state, a level other than the one in place
    /// (or than the player's own level), or a call from inside a `can_harvest_block`,
    /// `player_harvest_check` or `player_break_speed` listener.
    #[access(WorldOnly)]
    fn player_destroy_progress(
        &mut self,
        player: PlayerRef,
        level: LevelRef,
        pos: [i32; 3],
        state: BlockState,
    ) -> Option<f32>;
}
