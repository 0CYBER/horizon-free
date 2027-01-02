// Shared state, helpers and mixed tests stay at the original LAN action scope.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum MenuOpen {
    Opened,
    Cancelled,
    Refused,
    Stale,
}

/// Per-guest state of the gameplay code that lives outside `Guest`.
#[derive(Default)]
pub(in crate::game) struct GuestPlay {
    mining: Option<Mining>,
    destroy_delay: u32,
    /// The last server tick a firework was attached to the guest, for the movement replay's excuse.
    pub(in crate::game) boosted: Option<u64>,
    /// The last ping the guest had answered at that replay's turn before.
    pub(in crate::game) answered: Option<u64>,
    pub(in crate::game) using: Option<(usize, u32)>,
    use_duration: i32,
    use_start: super::using_item::UseStart,
    use_delay: u32,
    /// The shield's ItemCooldowns entry: an axe disabled it for this many ticks.
    pub(super) shield_cooldown: u32,
    /// `ServerGamePacketListenerImpl.dropSpamThrottler` (`TickThrottler(20, 1480)`): 20 for each
    /// item a creative player drops from the creative screen, one less each tick.
    creative_drops: u32,
    /// `ServerGamePacketListenerImpl.chatSpamThrottler`: 20 for each chat message, one less each tick.
    pub(super) chat_spam: u32,
    /// `commandSpamThrottler`: 20 for each command, one less each tick.
    pub(super) command_spam: u32,
    /// The log lines of the guest's quiet command batches (`lan_quiet.rs`).
    pub(in crate::game) quiet_log: crate::game::lan_quiet::QuietLog,
    /// The recipe viewer's transfer checks (`horizon:recipe_check`): 20 for
    /// each, one less each tick; one from 200 goes unanswered.
    pub(super) recipe_checks: u32,
    /// `ServerCommandSuggestionsProvider`: the latest suggestion request not answered yet (a
    /// newer one replaces it, which then never gets an answer), and whether this tick's one
    /// answer is still free.
    suggestion: Option<Vec<u8>>,
    suggestion_budget: bool,
    /// The guest's `Player.getCooldowns()` (`Game::cooldowns` for its turn).
    pub(super) cooldowns: horizon_client::cooldowns::Cooldowns,
    attack_ticks: i32,
    /// The guest's own attack-strength charge (`Game::hand_strength` for its
    /// turn), so a guest's reset never clears the host's indicator.
    hand_strength: horizon_client::attack_strength::AttackStrength,
    /// The main hand's item at the guest's last tick (`Game::attack_item`).
    attack_item: Option<std::sync::Arc<str>>,
    /// Whether that last-tick stack was broken at the tick: between turns the
    /// selected stack can already be a swapped-in broken one, whose brokenness
    /// must not gate the last-tick item's attack speed until the next tick.
    attack_item_broken: bool,
    swing: horizon_client::first_person::SwingState,
    /// The block being dug and the face the client aimed at.
    digging: Option<([i32; 3], [i32; 3])>,
    /// `ServerPlayerGameMode.gameTicks`: the ticks this player's game mode has run, counted from
    /// its join or its last respawn (a new `ServerPlayerGameMode`), not the server's clock.
    pub(super) game_ticks: u64,
    /// The `game_ticks` the digging started on (ServerPlayerGameMode.destroyProgressStart).
    dig_start: u64,
    /// The block that clock is for (ServerPlayerGameMode.destroyPos). A START is the only writer
    /// that names one (death, a new ServerPlayerGameMode, clears it), so an abort, or a STOP that
    /// arrives out of reach, leaves it: the STOP of a dig resumed on the same block is still
    /// measured from the first START's ticks (arismoko/horizon#4124).
    destroy_pos: Option<[i32; 3]>,
    /// A block the client stopped digging before the server's time was up, and the dig's
    /// `dig_start` (ServerPlayerGameMode.hasDelayedDestroy, delayedDestroyPos, delayedTickStart).
    /// 26.3 measures its progress from that start tick itself, not from the ticks since
    /// (`guest_delayed_destroy`).
    delayed: Option<([i32; 3], u64)>,
    last_progress: i32,
    /// Swings the guest's actions started this tick, for the players around
    /// (`LivingEntity.swing` sends ClientboundSwingAnimationPacket).
    swings: u32,
    /// The guest's riding jump charge (`LocalPlayer.jumpRidingTicks`).
    mount: super::mounts::MountState,
    /// The trading screen the guest has open.
    pub(super) merchant: Option<super::lan_trading::GuestMerchant>,
    /// The mount inventory the guest has open (game/network/lan_mount_menu.rs).
    pub(super) mount_window: Option<super::lan_mount_menu::GuestMount>,
    /// The lectern the guest reads (game/network/lan_stations.rs).
    pub(super) lectern: Option<super::lan_stations::GuestLectern>,
    /// The equipment the mods last heard this guest wear (`native_players_equipment`), by
    /// `EquipmentSlot`: main hand, off hand, feet, legs, chest, head.
    pub(super) equipment_heard: Option<Box<[Option<crate::items::ItemStack>; 6]>>,
    /// The slots of the guest's inventories the mods last heard (`native_players_inventory_changes`),
    /// by `NativeInventoryKind`: Player, Ender, Cursor, Crafting.
    pub(super) inventory_heard: Option<Box<[Vec<Option<crate::items::ItemStack>>; 4]>>,
    /// What the guest's body was given for its effects and enchantments.
    potions: super::potions::BodyPotions,
    /// `ServerPlayer.getStats` and the inventory `inventory_changed` last saw.
    pub(super) stats: super::stats::Stats,
    /// `Stats.LEAVE_GAME` is counted: a guest is saved more than once on the
    /// way out, the statistic is awarded once (`Game::award_leave_game`).
    pub(super) left_game: bool,
    last_inventory: Option<super::advancements::SeenInventory>,
    /// `ServerPlayer.levitationStartPos` and `levitationStartTime`.
    levitation: Option<([f64; 3], u64)>,
    /// The fall, lava ride, Nether trip and blast the guest's advancements track.
    marks: super::advancements::TravelMarks,
    /// `Entity.portalProcess` and `portalCooldown` (game/world/server_travel.rs).
    pub(super) portal: horizon_client::nether_portal::PortalState,
    /// The answer of the last `tick_server_travel` that found no portal block in the box of the guest where it
    /// stood, with what it was worked out from: the box's width and height bits (the traveller's pose dimensions)
    /// and the memo over its cells.
    pub(super) portal_quiet: Option<([u64; 2], horizon_client::lan::box_memo::BoxMemo)>,
    /// The client's PERFORM_RESPAWN came while the End poem was showing (`Guest::won_game`).
    pub(super) respawn_requested: bool,
    /// `Player.takeXpDelay`: ticks until the next orb can be taken.
    pub(super) xp_delay: u32,
    /// This player entity's age and level-up sound cooldown.
    level_up_sound: horizon_client::entities::LevelUpSound,
    /// What last killed the guest outright (`/kill`): the death message's key.
    pub(in crate::game) death_cause: Option<String>,
    /// The equipment modifiers on the guest's attributes (`apply_equipment`)
    /// and the armour and main hand they were put on for: the hub's player
    /// is a `ServerPlayer` too, whose worn armour counts
    /// (`LivingEntity.collectEquipmentChanges`).
    modifiers: Vec<(String, String)>,
    /// Whether `apply_equipment` has run for this guest (see
    /// `Game::equipment_modifiers_applied`).
    equipment_applied: bool,
    equipped: Option<Vec<Option<ItemStack>>>,
    craft_grid: Vec<Option<ItemStack>>,
    /// The guest's cast fishing hook (`Player.fishing`).
    pub(super) hook: horizon_client::join_seq::ResidentSlot<super::fishing::Hook>,
    sculk: super::sculk::PlayerEvents,
    /// What `ServerPlayer` last recorded for the guest's scoreboard criteria
    /// (`lastRecordedHealthAndAbsorption` and the others).
    score_recorded: super::scoreboard::Recorded,
}

/// A guest's command waiting for the hub (`LanHost::commands`).
pub(super) struct GuestCommand {
    pub(super) conn: u32,
    pub(super) command: String,
    pub(super) permission: u8,
    /// An integrated server's: no level teleports (yet).
    pub(super) integrated: bool,
    /// A mod's quiet command (game/network/lan_quiet.rs): its output suppressed, as
    /// `CommandSourceStack.withSuppressedOutput` does.
    pub(super) quiet: bool,
}

/// Why a guest's turn didn't start (`as_guest_at`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum TurnRefused {
    /// No guest has that `conn` at that place in the list, or it has no body.
    Gone,
    /// The guest is already taking a turn: its record holds an outer player's state. Or a turn
    /// of theirs was interrupted inside a swap: it holds another player's (`leave_guest`).
    Nested,
}

/// The body of the player a guest's turn took the place of. Their inventory, off hand and
/// effects are in that guest's record meanwhile.
pub(in crate::game) struct OuterPlayer {
    /// The guest whose turn it is.
    pub(in crate::game) conn: u32,
    /// None for the host.
    pub(in crate::game) uuid: Option<u128>,
    pub(in crate::game) player: Option<PlayerMotion>,
    pub(in crate::game) selected: usize,
    pub(in crate::game) attachments: horizon_mod_runtime::attachments::ResidentAttachments,
}

/// Feedback suspended while a nested guest acts. Events for the whole level stay on the level.
struct GuestFeedback {
    /// The packets queued for that guest.
    packets: Vec<play::Clientbound>,
    /// The entity events queued for that guest.
    entity_events: Vec<i8>,
    /// The equipment breaks queued for that guest.
    equipment_breaks: Vec<i8>,
    /// The cooldown packets queued for that guest.
    cooldown_events: Vec<(std::sync::Arc<str>, i32)>,
    /// The player-source sounds queued for that guest.
    player_sounds: Vec<(String, [f64; 3], f32, f32)>,
    /// The `Level.playSound(player, …)` sounds queued for that guest, with their source.
    level_sounds: Vec<(String, [f64; 3], f32, f32, mod_api::SoundSource)>,
}

/// A dedicated command's active guest loan, which a function can renew.
pub(super) struct CommandGuestTurn {
    swap: GuestSwap,
    outer: Dim,
    conn: u32,
    renewed: bool,
}
/// The game's own state while a guest's is swapped in (`enter_guest`), and
/// the guest's records that live outside `Guest`.
pub(super) struct GuestSwap {
    /// Where this turn's [`OuterPlayer`] is in `lan_outer_players`.
    outer: usize,
    conn: u32,
    i: usize,
    play: GuestPlay,
    player_save_projection: (
        Option<horizon_world::living_fall::ImpulseContext>,
        Option<bool>,
        Option<horizon_client::lan::abilities::PlayerAbilities>,
        Option<f32>,
    ),
    /// Whether the game's own warden spawn tracker was loaded (`sculk.tracker_loaded`).
    warden_loaded: bool,
    /// The guest's eye height and the game's.
    eye: (f32, f32),
    yaw: f32,
    pitch: f32,
    mode: horizon_client::command::args::GameMode,
    creative: bool,
    /// The previous game mode of the turn this one nests in: each player's
    /// own (`ServerPlayerGameMode.previousGameModeForPlayer`).
    previous_mode: Option<horizon_client::command::args::GameMode>,
    /// The abilities of the turn this one nests in.
    abilities: Option<horizon_client::lan::abilities::PlayerAbilities>,
    /// The host's command permission, swapped for the guest's for its turn.
    permission: u8,
    xp: Experience,
    level_up_sound: horizon_client::entities::LevelUpSound,
    host_keys: horizon_client::held::HeldKeys,
    screen: Screen,
    host_sign: Option<super::sign_edit::SignEditor>,
    host_book: Option<super::books::BookScreen>,
    host_command_block: Option<super::command_blocks::CommandBlockScreen>,
    host_mount_menu: super::mount_menu::MountMenu,
    craft_size: usize,
    craft_table: Option<[i32; 3]>,
    craft_grid: Vec<Option<ItemStack>>,
    container: Option<(i32, i32, i32)>,
    mining: Option<Mining>,
    destroy_delay: u32,
    using: Option<(usize, u32)>,
    use_duration: i32,
    use_start: super::using_item::UseStart,
    use_delay: u32,
    pub(super) shield_cooldown: u32,
    /// The guest's item cooldowns (`Game::cooldowns` for its turn).
    cooldowns: horizon_client::cooldowns::Cooldowns,
    /// The guest's `takeXpDelay` (`Game::xp_delay` for its turn).
    xp_delay: u32,
    attack_ticks: i32,
    hand_strength: horizon_client::attack_strength::AttackStrength,
    attack_item: Option<std::sync::Arc<str>>,
    attack_item_broken: bool,
    swing: horizon_client::first_person::SwingState,
    left: bool,
    right: bool,
    riding: Option<u32>,
    host_station: Option<super::stations::Station>,
    sleeping: Option<[i32; 3]>,
    sleep_timer: u32,
    spawn: Option<Vec3>,
    respawn: (
        Option<super::respawn_anchor::RespawnConfig>,
        Option<[f64; 3]>,
    ),
    message: Option<(String, std::time::Instant)>,
    host_ender: Option<((i32, i32, i32), Option<u64>)>,
    adv_loaded: bool,
    last_inventory: Option<super::advancements::SeenInventory>,
    levitation: Option<([f64; 3], u64)>,
    marks: super::advancements::TravelMarks,
    death_cause: Option<String>,
    /// The guest's own damage record, in place while they act.
    combat: super::combat::CombatTracker,
    /// The guest whose turn this one nests in, if any.
    acting: (
        Option<u32>,
        Option<String>,
        Option<u128>,
        Option<u8>,
        Option<u32>,
        Option<i32>,
    ),
    /// Whether the outer turn is a fake player.
    acting_fake: bool,
    /// Whether the outer turn is the hidden virtual operator.
    acting_virtual_operator: bool,
    /// That turn's other-player building boxes.
    building_boxes: BuildingPlayers,
    /// That turn's `known_movement`.
    known_movement: Vec3,
    feedback: GuestFeedback,
    /// The host's count of swings started, kept while the guest acts.
    swings: u32,
    /// How many projectiles there were: those added since are the guest's.
    projectiles: usize,
    /// The host's equipment modifiers.
    modifiers: Vec<(String, String)>,
    /// The host's `equipment_modifiers_applied`.
    equipment_applied: bool,
}

impl GuestPlay {
    /// `PlayerList.respawn`: the new `ServerPlayer` starts with an empty `ItemCooldowns`
    /// (`Player.<init>`, `createItemCooldowns`), which `ServerPlayer.restoreFrom` never copies.
    pub(in crate::game) fn forget_item_cooldowns(&mut self) {
        self.cooldowns = Default::default();
        self.shield_cooldown = 0;
    }

    /// The guest's `Player.attackStrengthTicker` outside its turn.
    pub(in crate::game) fn attack_ticks(&self) -> i32 {
        self.attack_ticks
    }
    pub(in crate::game) fn set_attack_ticks(&mut self, ticks: i32) {
        self.attack_ticks = ticks;
    }
    /// Fresh play state for a scoped fake-player action: starts with a full attack charge
    /// (100 ticks, matching a local player's initial `attack_ticks`) so weapon attacks deal
    /// full damage.
    pub(in crate::game) fn scoped() -> Self {
        Self {
            attack_ticks: 100,
            ..Self::default()
        }
    }
    /// The main-hand item of the guest's last tick (`Game.attack_item`).
    pub(in crate::game) fn attack_item(&self) -> Option<&str> {
        self.attack_item.as_deref()
    }
    /// Whether the last-tick stack named by `attack_item` was broken then.
    pub(in crate::game) fn attack_item_broken(&self) -> bool {
        self.attack_item_broken
    }
    /// The item in use: its slot and for how many ticks.
    pub(super) fn using(&self) -> Option<(usize, u32)> {
        self.using
    }
    /// `LivingEntity.getUsedItemHand` of the item in use, none when none is.
    pub(super) fn used_hand(&self) -> Option<Hand> {
        super::item_use::hand_of(self.using)
    }
    /// `LivingEntity.useItemRemaining` of the item in use, 0 when none is.
    pub(super) fn use_remaining(&self) -> i32 {
        super::item_use::remaining_of(self.using, self.use_duration)
    }
    /// Sets `useItemRemaining`; false when no item is in use.
    pub(super) fn set_use_remaining(&mut self, remaining: i32) -> bool {
        super::item_use::set_remaining(self.using, &mut self.use_duration, remaining)
    }
    /// The `ServerPlayerGameMode.destroyProgressStart` a STOP on `pos` is measured from: the clock
    /// belongs to the block the START named (`destroyPos`), and only a START writes either, so a
    /// dig resumed after a fall still runs on the first START's ticks (arismoko/horizon#4124).
    fn dig_start_for(&self, pos: [i32; 3]) -> Option<u64> {
        (self.destroy_pos == Some(pos)).then_some(self.dig_start)
    }
    /// A dig that ends without a break (such as an abort): the guest holds attack no more
    /// (`digging` is `as_guest`'s left button and `tick_mining`'s `forced_hit`), while the clock
    /// `destroy_pos` names stays for a STOP when the guest is in reach (arismoko/horizon#4124).
    fn dig_ended(&mut self) {
        self.digging = None;
        self.mining = None;
    }
}

struct ItemRules<'a>(
    &'a horizon_client::items::Items,
    &'a horizon_client::enchant::Enchantments,
    Option<&'a dyn horizon_client::menu::SlotRules>,
    &'a dyn horizon_client::menu::Maps,
    &'a std::cell::Cell<u32>,
);
impl Rules for ItemRules<'_> {
    fn map_handouts(&self) -> Option<(&dyn horizon_client::menu::Maps, &std::cell::Cell<u32>)> {
        Some((self.3, self.4))
    }
    fn items(&self) -> &horizon_client::items::Items {
        self.0
    }
    fn enchantments(&self) -> &horizon_client::enchant::Enchantments {
        self.1
    }
    fn max_stack(&self, item: &str) -> u32 {
        self.0.get(item).map_or(64, |i| i.max_stack)
    }
    fn slot_rules(&self) -> Option<&dyn horizon_client::menu::SlotRules> {
        self.2
    }
}

/// `Player.isWithinEntityInteractionRange(entity, buffer)` for a guest: the
/// eyes closer than the live entity interaction range (3, 5 in creative) plus
/// `buffer` to the entity's box.
pub(super) fn guest_within_entity_range(
    g: &horizon_client::lan::guest::Guest,
    bounds: &horizon_core::geometry::Aabb,
    buffer: f64,
) -> bool {
    let range = g.entity_interaction_range() + buffer;
    horizon_client::lan::guest::eye_to_aabb_distance_squared(g.eye(), bounds) < range * range
}
fn building_player(g: &horizon_client::lan::guest::Guest) -> BuildingPlayer {
    BuildingPlayer {
        conn: Some(g.conn),
        dimension: Dim::from_name(g.dimension),
        bounds: g.blocks_building().then(|| g.bounds()),
        borrowed: false,
    }
}

use horizon_client::lan::guest_list::GuestList;

thread_local! {
    /// The hub's bodies for the turns of one `tick_guests`, built once instead
    /// of for every turn (players x turns a tick), with the guest list's layout
    /// they were built for. A guest's entry is refreshed when its turn ends
    /// ([`refresh_building_player`]), so the turns after it see it where it went
    /// (a pearl, a death, spectator mode).
    static BUILDING_CACHE: std::cell::RefCell<Option<(u64, HubBodies)>> =
        const { std::cell::RefCell::new(None) };
}

/// The bodies of the simulation guests as they are now.
pub(super) fn built_bodies(guests: &GuestList) -> (u64, HubBodies) {
    guests.drain_written(|_, _| {});
    (
        guests.layout(),
        shared(guests.simulation_iter().map(building_player)),
    )
}

/// The cached bodies, if they were built for these guests as they are laid out, else bodies
/// built afresh from the guests.
pub(super) fn bodies_of(guests: &GuestList, cache: Option<&(u64, HubBodies)>) -> HubBodies {
    match cache {
        Some((built_for, bodies)) if *built_for == guests.layout() => bodies.clone(),
        _ => shared(guests.simulation_iter().map(building_player)),
    }
}

/// Copies every guest written since the last time into the cached bodies (none when the guests
/// were laid out differently since: [`bodies_of`] builds afresh then).
pub(super) fn refresh_bodies(guests: &GuestList, (built_for, bodies): &(u64, HubBodies)) {
    if *built_for == guests.layout() {
        guests.drain_written(|place, g| bodies[place].set(building_player(g)));
    }
}

/// The hub's current bodies, across dimensions. A borrowed ancestor's
/// live body takes precedence over this saved state until its turn returns.
fn building_players(host: &LanHost) -> HubBodies {
    BUILDING_CACHE.with(|c| bodies_of(&host.hub.guests, c.borrow().as_ref()))
}

/// Builds the hub's bodies once for the turns to come (`Some`), or drops them.
pub(super) fn building_cache(host: Option<&LanHost>) {
    let bodies = host.map(|host| built_bodies(&host.hub.guests));
    BUILDING_CACHE.with(|c| *c.borrow_mut() = bodies);
}

/// The cached bodies as they are now in the hub, after `conn`'s turn (or its
/// death step): every guest written since the last refresh, not only the
/// actor, as a turn can move, kill or change another guest too (`/tp`, an
/// attack, an explosion), and the turns after it must see that guest where
/// it is now, as a list built afresh would. The guest list notes each write
/// (`drain_written`), so the work follows the guests that changed,
/// not their number. Copies into the shared cells, no allocation.
fn refresh_building_player(host: &LanHost, _conn: u32) {
    BUILDING_CACHE.with(|c| {
        if let Some(cache) = c.borrow().as_ref() {
            #[cfg(test)]
            if REFRESH_EVERY_GUEST.get() {
                return refresh_every_guest(&host.hub.guests, cache);
            }
            refresh_bodies(&host.hub.guests, cache);
        }
    });
}

#[cfg(test)]
thread_local! {
    /// Test only: refresh every guest's body after each turn, as the code did before the guest
    /// list noted its writes. The tests that compare the two run a scenario under each.
    static REFRESH_EVERY_GUEST: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Test only: the refresh of every body, whatever was written.
#[cfg(test)]
fn refresh_every_guest(guests: &GuestList, (built_for, bodies): &(u64, HubBodies)) {
    if *built_for == guests.layout() {
        for (cell, g) in bodies.iter().zip(guests.simulation_iter()) {
            cell.set(building_player(g));
        }
        guests.drain_written(|_, _| {});
    }
}

/// Kept at LAN action scope to preserve its derived internals point identity.
impl Game<'_> {
    pub(super) fn vehicle_has_other_viewers(
        container: Option<(i32, i32, i32)>,
        guests: &[horizon_client::lan::guest::Guest],
        closing_conn: Option<u32>,
        key: (i32, i32, i32),
    ) -> bool {
        container == Some(key)
            || guests.iter().any(|g| {
                Some(g.conn) != closing_conn
                    && g.menu
                        .as_ref()
                        .is_some_and(|m| m.slots == Slots::Block(key))
            })
    }
}

/// Whether `sound` is the break sound of one of `blocks`. Any other sound at a
/// broken block, such as the bucket that scooped it up, is the server's own.
fn captured_block_break(
    sound: &horizon_client::audio::CapturedSound,
    blocks: &[([f64; 3], std::sync::Arc<str>)],
) -> bool {
    sound.entity.is_none()
        && blocks.iter().any(|(b, name)| {
            **name == *sound.event && (0..3).all(|k| (b[k] + 0.5 - sound.position[k]).abs() < 1e-6)
        })
}

/// ClientboundSwingAnimationPacket: the hand and the animation (its type and
/// base duration; each client applies the swinger's haste and fatigue).
pub(super) fn swing_packet(id: i32, hand: Hand, animation: SwingAnimation) -> C {
    C::SwingAnimation(play::SwingAnimation {
        id,
        hand: i32::from(hand == Hand::Off),
        kind: i32::from(animation.kind),
        duration: animation.duration,
    })
}

/// What `ServerPlayerGameMode.handleBlockBreakAction`'s STOP_DESTROY_BLOCK branch does with a
/// guest's STOP.
#[derive(Clone, Copy, Debug, PartialEq)]
enum StopDig {
    /// A block the last START did not name: the STOP is not this dig's.
    Other,
    /// Already broken, by the guest's own tick: only the crack goes.
    Gone,
    /// The dig the START counts is at least 70 % done: the block breaks outright.
    Break,
    /// Less than that: the server finishes it alone from that same START.
    Delay(u64),
}

/// The STOP branch's decision: a STOP is measured from the START that named its block
/// (`destroyPos`, which an abort or a STOP from out of reach leaves alone), whose ticks times
/// `getDestroyProgress` decide between the break and the delayed dig (arismoko/horizon#4124).
fn stop_dig(play: &GuestPlay, pos: [i32; 3], air: bool, ticks: u64, per_tick: f32) -> StopDig {
    match play.dig_start_for(pos) {
        None => StopDig::Other,
        Some(_) if air => StopDig::Gone,
        Some(start) if per_tick * (ticks - start + 1) as f32 >= 0.7 => StopDig::Break,
        Some(start) => StopDig::Delay(start),
    }
}

/// What `copyRespawnPosition` sets at respawn time, when it is decided here:
/// nothing to decide for a point with a block (`has_config`, copied once the
/// block is found); otherwise the Overworld forced point's block (`spawn`,
/// stored at its bottom centre), or none.
fn copied_respawn_point(has_config: bool, spawn: Option<[f64; 3]>) -> Option<Option<[i32; 3]>> {
    (!has_config).then(|| spawn.map(|s| s.map(|c| c.floor() as i32)))
}

/// ServerPlayer.swingAndResetAttackStrength resets only when a use starts a swing.
fn reset_use_attack_strength(ticker: &mut i32, before: u32, after: u32) {
    if before != after {
        *ticker = 0;
    }
}

/// A `ServerboundSelectBundleItemPacket` slot as the hub's `select_bundle_item` reads it.
/// With a crafting table or a station open (`own` slots of its own first), its
/// inventory part is the inventory menu's main inventory and hotbar from slot 9, in
/// the same order; its own slots hold no bundle the hub can reach.
fn bundle_inventory_slot(slot: usize, own: Option<usize>) -> Option<usize> {
    match own {
        Some(own) => slot.checked_sub(own).filter(|s| *s < 36).map(|s| s + 9),
        None => Some(slot),
    }
}

/// Where the server aims a guest's attack or interact on a mob. The packet names only the
/// entity, so the server picked the mob's centre; a slab, trapdoor, stair or fence between the
/// eyes and that centre then hid a mob the guest's own crosshair hit through the gap (#5772).
/// This returns the centre when it is visible, else the visible point of the box nearest to it (the one nearer the eyes when two are equally near)
/// (`occluded` tells whether a block outline hides a point from the eyes); the centre again
/// when the whole box is hidden.
fn visible_aim_point(
    eye: [f64; 3],
    lo: [f64; 3],
    hi: [f64; 3],
    occluded: impl Fn([f64; 3]) -> bool,
) -> [f64; 3] {
    let centre = [0, 1, 2].map(|k| (lo[k] + hi[k]) / 2.0);
    if !occluded(centre) {
        return centre;
    }
    let margin = [0, 1, 2].map(|k| ((hi[k] - lo[k]) / 2.0).min(0.02));
    let across = |k: usize, steps: usize| {
        (0..=steps)
            .map(|i| {
                lo[k] + margin[k] + (hi[k] - lo[k] - 2.0 * margin[k]) * i as f64 / steps as f64
            })
            .collect::<Vec<f64>>()
    };
    let (xs, ys, zs) = (across(0, 2), across(1, 4), across(2, 2));
    let mut candidates = Vec::with_capacity(xs.len() * ys.len() * zs.len());
    for &x in &xs {
        for &y in &ys {
            for &z in &zs {
                candidates.push([x, y, z]);
            }
        }
    }
    let nearness = |p: &[f64; 3]| (0..3).map(|k| (p[k] - centre[k]).powi(2)).sum::<f64>();
    let from_eye = |p: &[f64; 3]| (0..3).map(|k| (p[k] - eye[k]).powi(2)).sum::<f64>();
    candidates.sort_by(|a, b| {
        nearness(a)
            .total_cmp(&nearness(b))
            .then(from_eye(a).total_cmp(&from_eye(b)))
            .then(a[1].total_cmp(&b[1]))
            .then(a[0].total_cmp(&b[0]))
            .then(a[2].total_cmp(&b[2]))
    });
    candidates
        .into_iter()
        .find(|p| !occluded(*p))
        .unwrap_or(centre)
}

/// The first target `(id, removed, bounds)` whose box meets the swept box,
/// skipping removed ones and the vehicle the player rides.
fn first_spin_target(
    swept: Aabb,
    riding: Option<u32>,
    mut targets: impl Iterator<Item = (u32, bool, Aabb)>,
) -> Option<usize> {
    targets.position(|(id, removed, b)| !removed && Some(id) != riding && b.intersects(swept))
}

/// `Entity.touchingUnloadedChunk`: the box at `at` inflated by one block
/// reaches a chunk that is not loaded (`Level.hasChunksAt` over the floor of
/// its minimum and the ceiling of its maximum, as section coordinates).
fn touching_unloaded_chunk(
    at: [f64; 3],
    body: Dimensions,
    loaded: impl Fn(i32, i32) -> bool,
) -> bool {
    let half = f64::from(body.width) / 2.0 + 1.0;
    let section = |v: f64| (v as i32) >> 4;
    let (x0, x1) = (
        section((at[0] - half).floor()),
        section((at[0] + half).ceil()),
    );
    let (z0, z1) = (
        section((at[2] - half).floor()),
        section((at[2] + half).ceil()),
    );
    !(x0..=x1).all(|x| (z0..=z1).all(|z| loaded(x, z)))
}

#[cfg(test)]
fn host_action_test(game: &mut Game<'_>, motd: &str, max_players: usize) {
    use horizon_client::lan::NetConfig;

    super::lan::host_test_lan(
        game,
        NetConfig {
            announce: false,
            ..NetConfig::loopback(0, motd.into(), max_players)
        },
        max_players,
        false,
    );
}

#[cfg(test)]
#[path = "tests/shared_tests.rs"]
mod tests;

#[cfg(test)]
#[path = "tests/hotbar_tests.rs"]
mod hotbar_tests;

#[cfg(test)]
#[path = "tests/respawn_position_tests.rs"]
mod respawn_position_tests;

#[cfg(test)]
#[path = "tests/pickup_xp_tests.rs"]
mod pickup_xp_tests;

#[cfg(test)]
#[path = "tests/respawn_world_point_tests.rs"]
mod respawn_world_point_tests;

#[cfg(test)]
#[path = "tests/swing_echo_tests.rs"]
mod swing_echo_tests;

#[cfg(test)]
#[path = "tests/guest_close_listener_tests.rs"]
mod guest_close_listener_tests;

#[cfg(test)]
#[path = "tests/item_on_block_cooldown_tests.rs"]
mod item_on_block_cooldown_tests;

#[cfg(test)]
#[path = "tests/aim_point_tests.rs"]
mod aim_point_tests;

#[cfg(test)]
#[path = "tests/boat_holder_movement_tests.rs"]
mod boat_holder_movement_tests;

#[cfg(test)]
#[path = "tests/bundle_slot_tests.rs"]
mod bundle_slot_tests;

#[cfg(test)]
#[path = "tests/container_opener_tests.rs"]
mod container_opener_tests;

#[cfg(test)]
#[path = "tests/crack_feedback_tests.rs"]
mod crack_feedback_tests;

#[cfg(test)]
#[path = "tests/death_menu_drops_tests.rs"]
mod death_menu_drops_tests;

#[cfg(test)]
#[path = "tests/discarded_mob_tests.rs"]
mod discarded_mob_tests;

#[cfg(test)]
#[path = "tests/interaction_target_box_tests.rs"]
mod interaction_target_box_tests;

#[cfg(test)]
#[path = "tests/menu_still_valid_tests.rs"]
mod menu_still_valid_tests;

#[cfg(test)]
#[path = "tests/blockless_menu_button_tests.rs"]
mod blockless_menu_button_tests;

#[cfg(test)]
#[path = "tests/projectile_lifecycle_tests.rs"]
mod projectile_lifecycle_tests;

#[cfg(test)]
#[path = "tests/respawn_cooldown_tests.rs"]
mod respawn_cooldown_tests;

#[cfg(test)]
#[path = "tests/spin_target_tests.rs"]
mod spin_target_tests;

#[cfg(test)]
#[path = "tests/execution_role_tests.rs"]
mod execution_role_tests;

#[cfg(test)]
#[path = "tests/spawn_protection_tests.rs"]
mod spawn_protection_tests;

#[cfg(test)]
#[path = "tests/unloaded_chunk_tests.rs"]
mod unloaded_chunk_tests;
