//! Hosting the open world on the local network ("Open to LAN"): starts the
//! server threads and the play-state hub, feeds it the world's entities each
//! tick and turns what the guests do into gameplay. A world that is not open
//! costs one `Option` check per tick.
mod control;
#[cfg(test)]
mod entity_event_tests;
mod event_timings;
mod game_mode;
#[cfg(test)]
mod game_rule_sync_tests;
#[cfg(test)]
mod level_event_targets;
mod mob_states;
pub(super) mod publish_message;
mod raw_inbox;
mod residency;
pub(super) mod sync;
mod viewed_areas;

use super::{
    Game,
    native_living_effects::{active_effect, mob_effect},
    shield::OFFHAND_SLOT,
};
use crate::game::api_values::{TryIntoApi, TryIntoEngine};
use event_timings::{
    EventTimings, KindTotals, UseDetail, count_kinds, describe_burst, event_kind, note_event,
};
use horizon_client::{
    Result,
    effects::{
        EffectInstance, ModifiedEffectParticles, ShownEffect, effect_particle,
        visible_effect_particles,
    },
    items::ItemStack,
    lan::{
        self, Lan, NetConfig,
        chunks::ChunkEncoder,
        data::{BIOME_REGISTRY, SyncData},
        entity::{EntityState, States},
        hub::{HostEvent, Hub, HubConfig, TickCtx},
        playerdata,
    },
    mobs::{Mob, Who, leash::Holder},
    text::Text,
    world::World,
};
use horizon_protocol::{
    entity_data::{Value, serializer},
    packets::play::{self, Clientbound as C},
};
use horizon_world::block_collision::BlockCollisionRegistry;
use std::{collections::HashMap, sync::Arc, time::Instant};
pub(super) use viewed_areas::PresentFake;

/// The settings of the open world (WorldOptionsScreen's multiplayer section).
#[derive(Clone, Copy, Debug)]
pub struct LanSettings {
    pub port: u16,
    pub guest_commands: bool,
    pub force_game_mode: bool,
}

/// A player on their way from one game to another, with what their host keeps for them
/// ([`LanHost::take_player_kit`], [`LanHost::give_player_kit`]).
pub(super) struct PlayerKit {
    pub guest: horizon_client::lan::guest::Guest,
    play: Option<super::lan_actions::GuestPlay>,
    menus: Option<super::lan_menus::GuestMenus>,
    pose: Option<horizon_client::pose::Pose>,
    mob_player: Option<(u32, u32)>,
    mob_state: Option<(u32, (i32, bool, Option<i32>))>,
    pub combat: Option<super::combat::CombatTracker>,
}

pub(super) struct LanHost {
    pub hub: Hub,
    /// Read-only simulation positions for root-owned bots on a region's ground.
    pub(in crate::game) region_fakes: Vec<PresentFake>,
    /// Connection whose spawn-location listeners can set visibility before placement.
    pub(super) placing: Option<u32>,
    /// The mods heard that everyone still here leaves with the server.
    pub players_told_left: bool,
    pub settings: LanSettings,
    pub play: horizon_client::fast_hash::FxHashMap<u32, super::lan_actions::GuestPlay>,
    /// Each guest's menu owners, outside `play` (`as_guest` lifts that).
    pub menus: horizon_client::fast_hash::FxHashMap<u32, super::lan_menus::GuestMenus>,
    /// Blocks broken this tick and their break sounds (a level event for the guests).
    pub broken: Vec<([f64; 3], std::sync::Arc<str>)>,
    /// Hurt time, death and swing time (while swinging) of the mobs guests
    /// see; the players' hurt time by entity id.
    pub(in crate::game) mob_state: HashMap<super::Dim, HashMap<u32, (i32, bool, Option<i32>)>>,
    /// Each placed guest's pose as the mods last heard it
    /// (`native_entity_pose_change`), by connection.
    pub poses: HashMap<u32, horizon_client::pose::Pose>,
    /// The guest each mob sees as its player, when not the host (game/network/lan_mobs.rs).
    /// Looked up per mob each tick: a fast hasher (never iterated).
    pub mob_players: horizon_client::fast_hash::FxHashMap<u32, u32>,
    /// An integrated server's owner (game/world/integrated.rs).
    pub owner: Option<Owner>,
    /// The players' locator bars, one waypoint manager per level by
    /// dimension id (game/network/lan_waypoints.rs), and the guests who are dead,
    /// whose respawn replaces their waypoint.
    pub waypoints: std::collections::HashMap<String, lan::waypoints::Waypoints>,
    pub waypoint_dead: std::collections::HashSet<u128>,
    /// Per level, live attribute revisions of mobs with no waypoint range.
    pub silent_mob_revisions: HashMap<super::Dim, Vec<u64>>,
    /// The world border as the guests were last told of it (lan/border.rs).
    pub border_sent: Option<lan::border::Sent>,
    /// Guests' commands waiting for the hub to be back in `self.lan`, where
    /// a command can reach every player (game/network/lan_actions/commands.rs).
    pub commands: Vec<super::lan_actions::GuestCommand>,
    /// The events `lan_process_events` has still to handle. One that hands a player to another game sends the
    /// rest of theirs along ([`LanHost::take_player_kit`]).
    pub(super) events: std::collections::VecDeque<HostEvent>,
    /// Commands that asked another region for something and wait for its answer (`/tp <player>` for a player
    /// in another region), with the server tick each first asked in and the one it last ran in: run again once
    /// per tick until answered (game/runtime/region_tasks.rs).
    pub deferred_commands: Vec<(super::lan_actions::GuestCommand, u64, u64)>,
    /// Mods' quiet commands waiting to run a few a tick (game/network/lan_quiet.rs).
    pub quiet: std::collections::VecDeque<super::lan_quiet::QuietBatch>,
    /// Far terrain sampled for Horizon clients (game/network/lan_far.rs); None when
    /// `horizon-lod-distance` is 0.
    pub far: Option<horizon_client::lod_net::Service>,
    /// When the far ring's and far terrain's brakes were last fed the average tick
    /// (`brake_far_work`).
    pub braked: std::time::Instant,
    /// Native mods' commands and the level each needs, once asked (game/modding/native_server.rs).
    /// The generation of the session's mod commands the hub was given.
    pub(super) native_commands_sent: Option<u64>,
    /// The players a native mod leaves out of the sleep count when they
    /// aren't in bed (`native_sleep_ignored`).
    pub sleep_ignored: std::collections::HashSet<u128>,
    /// The entities the guests track, described again every tick
    /// (`lan_entities`) over last tick's states.
    pub(super) states: lan::entity::States,
    /// The entity id counter when this tick's states were taken for guests
    /// (`lan_note_joined`), None when no guest tracked them.
    pub(super) states_next_entity: Option<u32>,
    /// The counter before that (`lan_note_joined`'s first-update states of
    /// the entities that joined this tick).
    pub(super) states_prev_next_entity: Option<u32>,
    /// The projectiles that joined before this tick's entity pass, as they joined
    /// (`lan_mark_synced`): one that ends in its first tick is paired from this.
    pub(super) joined_early: lan::entity::States,
    /// Last tick's states of the idle mobs and items (game/network/lan_idle.rs).
    pub(super) idle_states: super::lan_idle::IdleStates,
    /// Pearls from the players' files waiting for their chunks
    /// (game/network/lan_ender_pearls.rs).
    pub(super) ender_pearls: Vec<super::lan_ender_pearls::WaitingPearl>,
}

impl LanHost {
    /// A host for one region's players on a region thread, made once per region game; each tick it is lent the
    /// region's players ([`LanHost::lend_region`]).
    pub(super) fn region_shell(&self) -> LanHost {
        LanHost {
            hub: self.hub.region_shell(),
            region_fakes: Vec::new(),
            placing: None,
            players_told_left: false,
            settings: self.settings,
            play: Default::default(),
            menus: Default::default(),
            broken: Vec::new(),
            mob_state: HashMap::new(),
            poses: HashMap::new(),
            mob_players: Default::default(),
            owner: None,
            waypoints: Default::default(),
            waypoint_dead: Default::default(),
            silent_mob_revisions: Default::default(),
            border_sent: None,
            commands: Vec::new(),
            deferred_commands: Vec::new(),
            events: Default::default(),
            quiet: Default::default(),
            far: None,
            braked: std::time::Instant::now(),
            native_commands_sent: self.native_commands_sent,
            sleep_ignored: Default::default(),
            states: Default::default(),
            states_next_entity: None,
            states_prev_next_entity: None,
            joined_early: Default::default(),
            idle_states: Default::default(),
            ender_pearls: Vec::new(),
        }
    }

    /// Test only: mark `uuid` as this host's integrated owner, as the
    /// integrated server does for its own player.
    #[cfg(test)]
    pub(in crate::game) fn set_owner_for_test(&mut self, uuid: u128) {
        self.owner = Some(Owner { uuid, saved: None });
    }

    /// The players on `conns` (with their turns' state) and what is kept for the mobs `mobs` (the guest each sees,
    /// its hurt and swing state), lent to region host `r` for its tick; `guests` are the ones the hub split off for
    /// every region at once.
    pub(super) fn lend_region(
        &mut self,
        r: &mut LanHost,
        conns: &[u32],
        mobs: &[u32],
        dim: super::Dim,
        guests: Vec<horizon_client::lan::guest::Guest>,
    ) {
        r.hub.bind_region_dimension(&self.hub);
        r.hub.copy_region_settings(&self.hub);
        r.native_commands_sent = self.native_commands_sent;
        r.sleep_ignored = self.sleep_ignored.clone();
        for guest in &guests {
            guest.trace_handoff("split");
        }
        r.hub.guests.extend(guests);
        r.hub.hold_guests();
        for conn in conns {
            if let Some(p) = self.play.remove(conn) {
                r.play.insert(*conn, p);
            }
            if let Some(menus) = self.menus.remove(conn) {
                r.menus.insert(*conn, menus);
            }
            if let Some(p) = self.poses.remove(conn) {
                r.poses.insert(*conn, p);
            }
        }
        let entity_ids: Vec<u32> = r.hub.guests.iter().map(|g| g.entity_id as u32).collect();
        let states = self.mob_state.entry(dim).or_default();
        let region_states = r.mob_state.entry(dim).or_default();
        for id in mobs.iter().chain(&entity_ids) {
            if let Some(c) = self.mob_players.remove(id) {
                r.mob_players.insert(*id, c);
            }
            if let Some(s) = states.remove(id) {
                region_states.insert(*id, s);
            }
        }
    }

    /// The player on `conn` with what this host keeps for them, taken out to hand to another game's host (a
    /// teleport into another region): the other half of [`LanHost::give_player_kit`]. None when no such player
    /// is here.
    pub(super) fn take_player_kit(&mut self, conn: u32, dim: super::Dim) -> Option<PlayerKit> {
        // Hidden virtual operators stay pinned to the server-thread hub and never hand off.
        if self
            .hub
            .guest(conn)
            .is_some_and(|g| g.is_virtual_operator())
        {
            return None;
        }
        let mut guest = self.hub.hand_guests(&[conn]).pop()?;
        self.hub.keep_scoreboard_away(&guest);
        self.hub.hold_on_the_way(conn);
        let (theirs, others) = std::mem::take(&mut self.events)
            .into_iter()
            .partition(|event| event.follows(&guest));
        self.events = others;
        guest.unhandled.extend(theirs);
        let id = guest.entity_id as u32;
        Some(PlayerKit {
            play: self.play.remove(&conn),
            menus: self.menus.remove(&conn),
            pose: self.poses.remove(&conn),
            mob_player: self.mob_players.remove(&id).map(|c| (id, c)),
            mob_state: self
                .mob_state
                .get_mut(&dim)
                .and_then(|s| s.remove(&id))
                .map(|s| (id, s)),
            combat: None,
            guest,
        })
    }

    /// A player taken out of another game's host by [`LanHost::take_player_kit`], joined to this one's.
    pub(super) fn give_player_kit(&mut self, kit: PlayerKit, dim: super::Dim) {
        let conn = kit.guest.conn;
        if let Some(p) = kit.play {
            self.play.insert(conn, p);
        }
        if let Some(m) = kit.menus {
            self.menus.insert(conn, m);
        }
        if let Some(p) = kit.pose {
            self.poses.insert(conn, p);
        }
        if let Some((id, c)) = kit.mob_player {
            self.mob_players.insert(id, c);
        }
        if let Some((id, s)) = kit.mob_state {
            self.mob_state.entry(dim).or_default().insert(id, s);
        }
        kit.guest.trace_handoff("transfer");
        self.hub.guests.push(kit.guest);
        self.hub.hold_guests();
        self.hub.restore_guest_order();
    }

    /// Region host `r`, merged into this region's: its players and what is kept for them and their mobs.
    pub(super) fn take_peer_region(&mut self, r: &mut LanHost) {
        self.hub.take_peer_guests(&mut r.hub);
        self.play.extend(r.play.drain());
        self.menus.extend(r.menus.drain());
        self.poses.extend(r.poses.drain());
        self.mob_players.extend(r.mob_players.drain());
        for (dim, states) in r.mob_state.iter_mut() {
            self.mob_state
                .entry(*dim)
                .or_default()
                .extend(states.drain());
        }
        self.broken.append(&mut r.broken);
        self.commands.append(&mut r.commands);
        self.deferred_commands.append(&mut r.deferred_commands);
        self.quiet.append(&mut r.quiet);
        self.ender_pearls.append(&mut r.ender_pearls);
    }

    /// Region host `r`'s players back, with what their region's tick left for the server's host.
    pub(super) fn take_region_back(&mut self, r: &mut LanHost) {
        self.hub.take_guests_back(&mut r.hub);
        self.play.extend(r.play.drain());
        self.menus.extend(r.menus.drain());
        self.poses.extend(r.poses.drain());
        self.mob_players.extend(r.mob_players.drain());
        for (dim, states) in r.mob_state.iter_mut() {
            self.mob_state
                .entry(*dim)
                .or_default()
                .extend(states.drain());
        }
        self.broken.append(&mut r.broken);
        self.commands.append(&mut r.commands);
        self.deferred_commands.append(&mut r.deferred_commands);
        self.quiet.append(&mut r.quiet);
        self.ender_pearls.append(&mut r.ender_pearls);
    }
}

pub(super) fn write_arrival_progress(
    tree: &horizon_client::advancements::Tree,
    guest: &horizon_client::lan::guest::Guest,
    statistics: Option<&super::stats::Stats>,
    write: impl Fn(&str, &serde_json::Value) -> std::result::Result<(), String>,
) -> std::result::Result<(), String> {
    use horizon_gameplay::lan::arrival_writes::Progress;
    Progress::capture(tree, guest, statistics).write(write)
}

impl Game<'_> {
    /// `PlayerList.remove`: `player.awardStat(Stats.LEAVE_GAME)` before the
    /// player is saved, heard by native mods first. Once per guest, however
    /// often they are saved.
    pub(super) fn award_leave_game(&mut self, conn: u32, player: u128, name: &str) {
        let Some(play) = self.lan.as_mut().and_then(|host| host.play.get_mut(&conn)) else {
            return;
        };
        if std::mem::replace(&mut play.left_game, true) {
            return;
        }
        let award = if mod_api::__private::listened(mod_api::HookId::PlayerStatAward) {
            self.edited_stat_award(player, name, "minecraft:custom", "minecraft:leave_game", 1)
        } else {
            play.stats.custom("leave_game", 1);
            return;
        };
        if let Some((ty, key, n)) = award
            && let Some(play) = self.lan.as_mut().and_then(|host| host.play.get_mut(&conn))
        {
            play.stats
                .add(ty.strip_prefix("minecraft:").unwrap_or(&ty), &key, n);
        }
    }
    /// `PlayerList.removeAll`: every player who joined leaves with the world.
    pub(super) fn award_leave_game_to_all(&mut self) {
        let Some(host) = self.lan.as_ref() else {
            return;
        };
        let players: Vec<(u32, u128, String)> = host
            .hub
            .guests
            .iter()
            .filter(|g| g.placed && g.participates_online())
            .map(|g| (g.conn, g.uuid, g.name.clone()))
            .collect();
        for (conn, player, name) in players {
            self.award_leave_game(conn, player, &name);
        }
    }
}

/// The player who owns an integrated server's world: a guest whose state is
/// the world's own player (`players/data/<singleplayer_uuid>.dat`), as in
/// single player.
pub(super) struct Owner {
    pub uuid: u128,
    /// The world's player as loaded, until the owner joins.
    pub saved: Option<Box<horizon_client::save::Level>>,
}

/// Where a player is in a server's stop (`Game::stop_players`, `save_leaving_guests`). Only a
/// saved player is skipped later: the stop's fallback saves the others again. A player a panic
/// left displaced has no state of their own here: `keep_interrupted_players` unplaces them, and
/// no save writes an unplaced player, so they keep their last file.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum StopSave {
    /// Not written yet: a player the stop has no entry for.
    Unsaved,
    /// Their file is written: the write reported success.
    Saved,
    /// Their file could not be written: tried once more in the stop (`retried` once it was), and
    /// the stop fails if it still cannot be.
    Failed { retried: bool },
}

impl StopSave {
    /// Only a failed first attempt is eligible for the retry pass, even
    /// when the server has to re-enter shutdown after a panic.
    fn needs_write(self, retry: bool) -> bool {
        match self {
            Self::Unsaved => !retry,
            Self::Saved => false,
            Self::Failed { retried } => retry && !retried,
        }
    }
}

/// A mob's synched data as ServerEntity sends it (only the values that differ
/// from the defaults the client constructs), with vanilla's entry indices:
/// Entity 0..=7, LivingEntity 8..=14, Mob 15, then the subclasses.
/// `defaults` gets the defaults of the entries that can go back to theirs.
pub(super) fn mob_meta(
    m: &Mob,
    hub: &Hub,
    player_entity: Option<i32>,
    game_time: i64,
    meta: &mut Vec<(u8, i32, Value)>,
    defaults: &mut Vec<(u8, i32, Value)>,
) {
    let effects = mob_effect_meta(m, hub);
    let sync = hub.sync_data();
    mob_meta_sync(m, sync, effects, player_entity, game_time, meta, defaults);
}

/// With the game mode forced, the guests online take the default mode
/// (setting a mode does nothing when it is already theirs). A world open to
/// LAN is an integrated server, which leaves out the players who have game
/// master permission; a dedicated server does not.
fn enforce_guest_game_mode(host: &mut LanHost, world: &World, collision: &BlockCollisionRegistry) {
    if !host.hub.config.force_game_mode {
        return;
    }
    let mode = host.hub.config.default_game_mode;
    game_mode::enforce_guest_game_modes(host, mode, None, world, collision);
}

impl Game<'_> {
    /// MinecraftServer.setRespawnData: every placed player hears a changed world spawn.
    pub(super) fn lan_broadcast_world_spawn(&self) {
        if let Some(host) = &self.lan {
            for guest in host.hub.guests.iter().filter(|guest| guest.placed) {
                guest.send(&host.hub.default_spawn(
                    self.level.spawn_dimension(),
                    self.raw_world_spawn_position(),
                    self.level.world_spawn_angle,
                ));
            }
        }
    }

    /// Save a guest when they leave or the world closes (after
    /// `take_parent_vehicle`, `PlayerList.save`): an integrated server's owner
    /// into the level (`/data`) and their file (`playerdata::save_owner`),
    /// anyone else into their own file. `PlayerEvent.SaveToFile` is heard only for a file that
    /// was written. The guest record holds the live attachments: the game's
    /// `player_state.attachments` holds them only for the length of a turn, and a save runs
    /// outside one.
    pub(super) fn save_guest(&mut self, guest: &mut horizon_client::lan::guest::Guest) {
        // The watchdog let the region go: its players were disconnected as their last save left them.
        if !guest.participates_in_player_simulation() || self.region_abandoned() {
            return;
        }
        // A proxy released this record to another server, which now owns saving it.
        if guest.placed && !guest.released {
            let _ = self.finish_player_autosaves(true);
            use horizon_core::provenance::{Pass, Place};
            let max_stack = |stack: &ItemStack| stack.max_stack_size(world_items!(self));
            let census = self.lan.as_mut().and_then(|host| {
                let tick = host.hub.ticks;
                let mut provenance = host.hub.provenance_host_mut()?;
                let mut view = provenance.census_view(&max_stack);
                view.player(guest, true, false);
                view.saved_vehicle(guest);
                Some((tick, view.finish()))
            });
            let owner = self
                .lan
                .as_ref()
                .and_then(|host| host.owner.as_ref())
                .map(|owner| owner.uuid);
            // An autosave's `level.dat` may still be in flight: the owner's rewrite below is of
            // the same file, and is the one that must be last.
            if owner == Some(guest.uuid)
                && let Err(e) = self.world_writes.flush()
            {
                log::warn!("Horizon: an autosave's level.dat did not reach the disk: {e}");
            }
            let saved = if owner == Some(guest.uuid) {
                // The record's map is the live one outside the owner's own turn, and a save runs
                // outside one: the turn's slot is empty here.
                debug_assert!(
                    self.lan_acting_uuid != Some(guest.uuid),
                    "the owner was saved during their own turn"
                );
                playerdata::save_owner(guest, &mut self.level, &self.world_root)
            } else {
                self.player_autosaves
                    .save_after_disk(guest, &self.world_root, census.is_some())
                    .1
            };
            if let Some(host) = self.lan.as_mut() {
                if let Some((tick, held)) = census
                    && let Some(provenance) = host.hub.provenance_host_mut()
                {
                    let place = Place::Player(guest.uuid);
                    if saved {
                        provenance.census(tick, Pass::Save, place, &held);
                    }
                    provenance.census(tick, Pass::Unload, place, &held);
                }
                host.hub.record_player_logout_save(guest.uuid, saved);
            }
            self.stop_ledger().record_write(guest.uuid, saved);
            if saved {
                let directory = playerdata::directory(&self.world_root);
                self.native_player_save_to_file(guest.uuid, &guest.name, &directory);
            }
        }
        if let Some(host) = self.lan.as_ref() {
            self.save_guest_records(host, guest, true);
        }
    }

    /// `PlayerList.remove` of a guest out of the hub: its file takes the
    /// vehicle it alone rides (`saveParentVehicle`'s RootVehicle, kept in
    /// `saved` as a file not yet ridden again), the vehicle tree leaves the
    /// world, and the guest stops riding (`unRide`).
    pub(super) fn take_parent_vehicle(&mut self, guest: &mut horizon_client::lan::guest::Guest) {
        let Some(vehicle) = guest.vehicle.take() else {
            return;
        };
        if !guest.placed {
            return;
        }
        self.finish_vehicle_trip(guest, vehicle);
        let Some(host) = self.lan.as_ref() else {
            return;
        };
        let others = self.ridden_by_others(&host.hub.guests, &guest.dimension, None, true);
        let Some((tag, attach)) =
            self.parent_vehicle_in(&guest.dimension, Some(vehicle), &others, true)
        else {
            return;
        };
        let saved = guest
            .saved
            .get_or_insert_with(|| horizon_core::nbt::Tag::Compound(Default::default()));
        if let horizon_core::nbt::Tag::Compound(p) = saved {
            p.insert("RootVehicle".into(), tag);
        }
        guest.saved_vehicle = Some(attach);
    }

    /// `PlayerAdvancements.load` and `ServerStatsCounter.parseLocal` of a
    /// network player who joined; every statistic goes out on the first
    /// request (`PlayerList.placeNewPlayer`'s `markAllDirty`).
    fn load_guest_records(&mut self, conn: u32) {
        let Some(host) = self.lan.as_ref() else {
            return;
        };
        let Some((uuid, name)) = host
            .hub
            .guest(conn)
            .and_then(|g| Some((self.records_uuid(host, g.uuid)?, g.name.clone())))
        else {
            return;
        };
        let tree = self.advancement_tree();
        let path = super::stats::player_json(&self.world_root, "advancements", uuid);
        let saved = super::stats::load_advancements_json(&path);
        let Some(host) = self.lan.as_mut() else {
            return;
        };
        if saved.is_err() {
            let _ = host
                .hub
                .update_guest(conn, |g| g.advancements_read_failed = true);
        }
        if let Ok(Some(json)) = saved {
            let _ = host.hub.update_guest(conn, |g| {
                let mut progress = horizon_client::advancements::Progress::from_json(&json);
                // PlayerAdvancements.applyFrom: advancements this server lacks are dropped.
                progress.warn_unknown(&tree, &path);
                progress
                    .criteria
                    .retain(|id, _| tree.by_id.contains_key(id));
                g.advancements = progress;
                g.advancements_loaded = true;
            });
        }
        // PlayerList.getPlayerStats: locateStatsFile moves an old name-based file first.
        let mut stats = super::stats::Stats::read(&super::stats::locate_player_json(
            &self.world_root,
            "stats",
            uuid,
            &name,
        ));
        stats.mark_all_dirty();
        host.play.entry(conn).or_default().stats = stats;
    }

    /// The world's default game mode (`defaultgamemode`).
    pub(super) fn set_default_game_mode(&mut self, mode: i32) {
        self.set_default_game_mode_counting(mode);
    }

    /// Apply the default mode to connected players when forcing it is enabled.
    pub(super) fn set_force_game_mode(&mut self, force: bool) {
        if let Some(host) = self.lan.as_mut() {
            host.settings.force_game_mode = force;
            host.hub.config.force_game_mode = force;
            enforce_guest_game_mode(host, &self.world, self.collision);
        }
    }

    /// Update the live view distance used for player chunk tracking.
    pub(super) fn set_view_distance(&mut self, distance: i32) {
        if let Some(host) = self.lan.as_mut() {
            host.hub.set_view_distance(distance);
        }
    }

    /// Update the live spawn-protection radius.
    pub(super) fn set_spawn_protection(&mut self, radius: i32) {
        if let Some(host) = self.lan.as_mut() {
            host.hub.spawn_protection = radius;
        }
    }

    /// Update the live simulation distance sent to player clients.
    pub(super) fn set_simulation_distance(&mut self, distance: i32) {
        if let Some(host) = self.lan.as_mut() {
            host.hub.set_simulation_distance(distance);
        }
    }

    /// Update the live entity tracking range percentage.
    pub(super) fn set_entity_broadcast_range_percentage(&mut self, percentage: i32) {
        if let Some(host) = self.lan.as_mut() {
            host.hub.entity_range_percent = percentage;
        }
    }

    /// Update the live movement check's flight policy.
    pub(super) fn set_allow_flight(&mut self, allow: bool) {
        if let Some(host) = self.lan.as_mut() {
            host.hub.config.allow_flight = allow;
        }
    }

    /// Update whether status responses include online player names.
    pub(super) fn set_hide_online_players(&mut self, hide: bool) {
        if let Some(host) = self.lan.as_ref() {
            host.hub.lan.shared.set_hide_online_players(hide);
        }
    }

    /// Update whether the server answers connection status requests.
    pub(super) fn set_status_replies(&mut self, enable: bool) {
        if let Some(host) = self.lan.as_ref() {
            host.hub.lan.shared.set_enable_status(enable);
        }
    }

    /// New command access and game mode forcing settings of the open world.
    pub(super) fn lan_apply_settings(&mut self, guest_commands: bool, force: bool) {
        if let Some(server) = &self.integrated {
            server.call(move |g| g.lan_apply_settings(guest_commands, force));
            return;
        }
        // An integrated server gives guests commands only where the world
        // allows them (IntegratedServer.getCustomPermissionLevel).
        let effective = guest_commands && (!self.serving() || self.allow_commands());
        if let Some(host) = self.lan.as_mut() {
            host.settings.guest_commands = guest_commands;
            host.hub.config.guest_commands = effective;
        }
        self.set_force_game_mode(force);
        self.resend_commands_filtered();
    }

    pub(super) fn lan_port(&self) -> Option<u16> {
        if let Some(server) = &self.integrated {
            return server.published();
        }
        if self.serving() {
            return self.published_port();
        }
        self.lan.as_ref().map(|h| h.settings.port)
    }

    /// `LivingEntity.updateSynchronizedMobEffectParticles` while a native mod
    /// listens to `effect_particle_modification`: the mobs and players whose
    /// effects changed since the mods were last asked (vanilla's
    /// `effectsDirty`) are asked again, and what they leave is kept and sent
    /// until the next change. An entity whose effects are gone has none
    /// (`removeEffectParticles`).
    fn lan_effect_particles(&mut self) {
        let Some(host) = self.lan.as_ref() else {
            return;
        };
        for i in 0..self.mobs.len() {
            let m = &self.mobs[i];
            if m.removed {
                continue;
            }
            if let Some(update) = self.modified_effect_particles(
                &host.hub,
                m.id,
                m.extra.modified_effect_particles.as_ref(),
                || mob_effects(m),
                |i| mob_effect(m, &m.extra.effects[i]),
            ) {
                self.mobs[i].extra.modified_effect_particles = update;
            }
        }
        for i in 0..host.hub.guests.len() {
            let Some(host) = self.lan.as_ref() else {
                return;
            };
            let (hub, g) = (&host.hub, &host.hub.guests[i]);
            if !hub.here(g) {
                continue;
            }
            if let Some(update) = self.modified_effect_particles(
                hub,
                g.entity_id as u32,
                g.modified_effect_particles.as_ref(),
                || g.effects.list.iter().map(EffectInstance::shown),
                |i| active_effect(&g.effects.list[i]),
            ) && let Some(host) = self.lan.as_mut()
            {
                host.hub
                    .guests
                    .update(i, |g| g.modified_effect_particles = update);
            }
        }
    }

    /// Apply gameplay events produced while the hub handles guest packets.
    ///
    /// Both the pre-block packet phase and the normal LAN tick receive the
    /// same event stream. Keep their side effects in one place so joins,
    /// departures, chat, and queued guest commands cannot drift apart. None when a native hook's
    /// command closed the hub.
    fn lan_process_events(
        &mut self,
        mut host: LanHost,
        events: impl IntoIterator<Item = HostEvent>,
        entities: &[EntityState],
        spawn: [f64; 3],
    ) -> Option<LanHost> {
        // A slow tick's line says which event took it, and whose (`spans::note`): each event's
        // time is noted when the next one starts (an event's arm may `continue`), the last's
        // after the loop.
        let timed = horizon_client::spans::recording_here();
        let mut previous = None;
        for i in 0..host.hub.guests.len() {
            if !host.hub.guests[i].unhandled.is_empty() {
                let late = host
                    .hub
                    .guests
                    .update(i, |g| std::mem::take(&mut g.unhandled));
                host.events.extend(late);
            }
        }
        host.events.extend(events);
        // The arms below borrow the hub through `self.lan` (their helpers take no host:
        // the fork's borrow shape), so the host is put back for the match and taken out
        // again on the way through.
        self.lan = Some(host);
        // Joins held on a spawn search place before this batch's events.
        self.resume_pending_spawns();
        let mut timings = EventTimings::new(horizon_client::spans::NOTE_MS);
        let mut kinds = KindTotals::default();
        while let Some(event) = self.lan.as_mut().and_then(|host| host.events.pop_front()) {
            // Let go by the watchdog meanwhile: its players are gone, and what they asked for with them.
            if self.region_abandoned() {
                break;
            }
            if timed && let Some(host) = self.lan.as_ref() {
                note_event(host, previous.take(), &mut timings, &mut kinds);
            }
            if timed {
                let detail = self
                    .lan
                    .as_ref()
                    .and_then(|host| self.event_detail(host, &event));
                previous = Some((Instant::now(), event_kind(&event), detail));
            }
            match event {
                HostEvent::InputCredits(credits) => drop(credits),
                HostEvent::RawPayload(delivery) => self.receive_raw_delivery(delivery),
                event @ (HostEvent::Chat { .. } | HostEvent::Warn(_) | HostEvent::Error(_)) => {
                    self.lan_log_event(event);
                }
                HostEvent::PlayerChat { sender, text } => {
                    self.lan_player_chatted(sender, &text);
                }
                HostEvent::ChatSubmitted {
                    message,
                    bound,
                    name,
                } => {
                    let host = self.lan.as_ref()?;
                    // A line read before an earlier one of the same batch kicked or banned
                    // its sender goes nowhere.
                    let Some((id, conn)) = host
                        .hub
                        .guests
                        .iter()
                        .find(|g| {
                            g.placed
                                && g.participates_online()
                                && !g.disconnect_pending
                                && g.uuid == message.sender
                        })
                        .map(|g| (g.entity_id, g.conn))
                    else {
                        continue;
                    };
                    let mut message = *message;
                    let sender = message.sender;
                    let raw = message.content.clone();
                    // `PlayerChatMessage.decoratedContent`: the text as a literal.
                    let original = Text::untrusted(raw.clone());
                    let mut text = original.clone();
                    let mut cancel = false;
                    let mut replies = Vec::new();
                    let mut engine_replies = Vec::new();
                    if mod_api::__private::listened(mod_api::HookId::ServerChat)
                        && let Ok(mut api_text) = text.try_into_api()
                    {
                        // A filter that panics never stops the server: its line counts as
                        // cancelled, and the batch goes on.
                        let heard = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                            self.native_server_chat(mod_api::__private::ServerChatCall {
                                player_id: id,
                                player: sender,
                                username: &name,
                                raw_text: &raw,
                                message: &mut api_text,
                                replies: &mut replies,
                                cancel: &mut cancel,
                            });
                        }));
                        // Validate all fields before applying any event writes.
                        let converted: std::result::Result<_, String> = match heard {
                            Err(_) => Err("panicked".to_owned()),
                            Ok(()) => (|| {
                                Ok((
                                    api_text.try_into_engine(&())?,
                                    replies.try_into_engine(&())?,
                                ))
                            })()
                            .map_err(
                                |e: mod_api::text::TextFormError| {
                                    format!("left a message or reply that is not a text ({e})")
                                },
                            ),
                        };
                        match converted {
                            Ok((message, answers)) => {
                                text = message;
                                engine_replies = answers;
                            }
                            // A filter's line it broke is dropped, never relayed as typed.
                            Err(why) => {
                                cancel = true;
                                let mods =
                                    mod_api::__private::listening_mods(mod_api::HookId::ServerChat);
                                let who = chat_listener_blame(&mods);
                                log::warn!("Horizon: {who} {why}: {name}'s chat line is dropped");
                            }
                        }
                    }
                    // The mods' replies reach the sender alone, as a
                    // command's do, before the message (if any) goes out.
                    if !engine_replies.is_empty() {
                        let host = self.lan.as_ref()?;
                        for line in engine_replies {
                            host.hub.send_to(
                                conn,
                                &C::SystemChat(play::SystemChat {
                                    content: horizon_client::lan::data::component_nbt(
                                        &line.component(),
                                    ),
                                    overlay: false,
                                }),
                            );
                        }
                    }
                    // Canceled: stop before `detectRateSpam`.
                    if cancel {
                        continue;
                    }
                    if text != original {
                        // `withUnsignedContent`: clients show the mod's text,
                        // the signature still covers what was typed.
                        message.unsigned_content =
                            Some(horizon_client::lan::data::component_nbt(&text.component()));
                    }
                    let said = text.plain();
                    let line = self
                        .lan
                        .as_ref()?
                        .hub
                        .sync_data()
                        .pack_chat(&bound, || text.component())
                        .map_or_else(|| format!("<{name}> {said}"), |line| line.plain());
                    self.lan_broadcast_chat(&message, &bound, line, &name, &said)?;
                    // The event stream and its bridges record what players saw, a mod's
                    // rewrite included.
                    self.lan_player_chatted(sender, if text != original { &said } else { &raw });
                }
                HostEvent::ChatSessionStarted(update) => {
                    let host = self.lan.as_mut()?;
                    host.hub.broadcast_tab(&C::PlayerInfoUpdate(*update));
                }
                HostEvent::Joined(conn) => {
                    // Reject players still inside an escalating anticheat kick cooldown before
                    // placement or join announcements, stopping auto-reconnect spam.
                    if let Some((uuid, name)) = self
                        .lan
                        .as_ref()
                        .and_then(|host| host.hub.guest(conn))
                        .map(|g| (g.uuid, g.name.clone()))
                    {
                        let mut cancel = false;
                        let mut reason = None;
                        self.native_player_login(uuid, &name, &mut cancel, &mut reason);
                        if cancel {
                            let reason = match reason {
                                Some(text) => {
                                    horizon_client::lan::data::component_nbt(&text.component())
                                }
                                None => horizon_protocol::text::translatable(
                                    "multiplayer.disconnect.generic",
                                    &[],
                                ),
                            };
                            let host = self.lan.as_mut()?;
                            host.hub.kick(conn, reason);
                            continue;
                        }
                    }
                    let host = self.lan.as_mut()?;
                    // PlayerList.placeNewPlayer: the name the user cache knew,
                    // before it learns this one, for a renamed player's join line.
                    let mut renamed = None;
                    if let Some((uuid, name)) =
                        host.hub.guest(conn).map(|g| (g.uuid, g.name.clone()))
                        && let Some(old) = super::dedicated::cached_user_by_id(uuid)
                    {
                        if !old.name.eq_ignore_ascii_case(&name) {
                            renamed = Some(old.name.clone());
                        }
                        host.hub.former_names.insert(uuid, old.name);
                    }
                    self.lan_guest_joined(conn, entities, spawn);
                    if self
                        .lan
                        .as_ref()?
                        .hub
                        .guest(conn)
                        .is_none_or(|g| g.disconnect_pending)
                    {
                        continue;
                    }
                    // PlayerList.placeNewPlayer: the joined player is added
                    // to the nameToIdCache (and the file saved), on an
                    // integrated server's joins as on a dedicated one's, so
                    // a legacy owner of theirs converts to their UUID before
                    // the offline fallback (`convertMobOwnerIfNecessary`).
                    if let Some((uuid, name)) = self
                        .lan
                        .as_ref()
                        .and_then(|host| host.hub.guest(conn))
                        .map(|g| (g.uuid, g.name.clone()))
                    {
                        super::dedicated::player_joined(uuid, &name);
                        horizon_client::save::note_known_player(&name, uuid);
                    }
                    self.lan.as_ref()?;
                    // A spawn search the join is waiting on replays the
                    // announcements from `resume_pending_spawns` instead.
                    if let Some(p) = self.pending_spawns.iter_mut().find(|p| p.0 == conn) {
                        p.4 = renamed.clone();
                    }
                    self.announce_guest_joined(conn, renamed);
                    // With regions out, the player goes on to the region that owns where they stand.
                    self.hand_joined_to_region(conn);
                }
                HostEvent::Left(mut guest) => {
                    if !guest.participates_online() {
                        self.with_lan_lifted(|game, host| game.cleanup_fake_player(host, &guest))?;
                        if guest.is_virtual_operator() {
                            self.forget_node_answers(Some(guest.uuid));
                            if !guest.left_reason.is_empty() {
                                crate::game::dedicated::log(
                                    "WARN",
                                    &format!("[vop] despawned: {}", guest.left_reason),
                                );
                            }
                        }
                        self.native_guest_left(&guest);
                        continue;
                    }
                    let logout = guest.take_logout_guard();
                    // The menu they had open closes, in the level they were in
                    // (`ServerPlayer.disconnect` -> `doCloseContainer`).
                    if guest.placed {
                        let back = self.dim;
                        let theirs = super::Dim::from_name(guest.dimension);
                        if self.enter_level(theirs).is_ok() {
                            let conn = guest.conn;
                            let (uuid, name) = (guest.uuid, guest.name.clone());
                            let reason = guest.left_reason.clone();
                            let host = self.lan.as_mut()?;
                            let at = host.hub.guests.len();
                            host.hub.guests.push(*guest);
                            // Still placed, with their state in: a mod can act on them first.
                            self.announce_player_leaving(conn, uuid, &name, &reason);
                            self.guest_disconnected(conn);
                            let Some(host) = self.lan.as_mut() else {
                                unreachable!("LanHost dropped inside a tick; closes are deferred")
                            };
                            assert_eq!(host.hub.guests[at].conn, conn);
                            *guest = host.hub.guests.remove(at);
                        }
                        if let Err(e) = self.enter_level(back) {
                            log::error!("could not reopen {}: {e}", back.id());
                        }
                    }
                    self.lan_crafting_left(&mut guest);
                    if guest.placed {
                        self.award_leave_game(guest.conn, guest.uuid, &guest.name);
                    }
                    // PlayerList.remove: their ender pearls go into their file and leave the
                    // world, and the vehicle it alone rides goes too.
                    self.take_ender_pearls(&mut guest);
                    self.take_parent_vehicle(&mut guest);
                    self.save_guest(&mut guest);
                    // What other games hold of their pearls goes into the file just written.
                    if guest.placed && guest.participates_in_player_simulation() {
                        self.ask_other_games_for_pearls(guest.uuid);
                    }
                    drop(logout);
                    let host = self.lan.as_mut()?;
                    host.play.remove(&guest.conn);
                    host.forget_menus(guest.conn);
                    self.clear_guest_book_connection(guest.conn);
                    self.native_guest_left(&guest);
                }
                HostEvent::Flight { conn, flying } => {
                    self.lan_flight_toggled(conn, flying);
                }
                HostEvent::Sneak { conn, sneaking } => {
                    if !mod_api::__private::listened(mod_api::HookId::PlayerToggleSneak) {
                        continue;
                    }
                    if let Some(g) = self.lan.as_ref().and_then(|host| host.hub.guest(conn)) {
                        let (uuid, name) = (g.uuid, g.name.clone());
                        self.as_guest(conn, |game| {
                            game.native_player_toggle_sneak(uuid, &name, sneaking);
                        });
                    }
                }
                HostEvent::Kicked {
                    conn,
                    player,
                    name,
                    reason,
                } => {
                    if !mod_api::__private::listened(mod_api::HookId::PlayerKicked) {
                        continue;
                    }
                    // The same poll can have removed the guest (their `Left`): the mods hear the
                    // kick anyway, without the guest's state swapped in.
                    if self
                        .lan
                        .as_ref()
                        .is_some_and(|host| host.hub.guest(conn).is_some())
                    {
                        self.as_guest(conn, |game| {
                            game.native_player_kicked(player, &name, &reason);
                        });
                    } else {
                        self.native_player_kicked(player, &name, &reason);
                    }
                }
                HostEvent::PlayerMove(conn) => self.lan_player_move(conn),
                HostEvent::PlayerMovePacket {
                    conn,
                    to,
                    to_rotation,
                    on_ground,
                    has_position,
                    has_rotation,
                } => self.announce_player_move_packet(
                    conn,
                    to,
                    to_rotation,
                    (on_ground, has_position, has_rotation),
                ),
                HostEvent::Pong { conn, id } => self.announce_player_pong(conn, id),
                HostEvent::PacketHeard(conn) => self.lan_packet_heard(conn),
                HostEvent::Input { conn, flags } => {
                    if !mod_api::__private::listened(mod_api::HookId::PlayerInput) {
                        continue;
                    }
                    if let Some(g) = self.lan.as_ref().and_then(|host| host.hub.guest(conn)) {
                        let (uuid, name) = (g.uuid, g.name.clone());
                        self.as_guest(conn, |game| {
                            game.native_player_input(uuid, &name, flags);
                        });
                    }
                }
                HostEvent::ClientInformation(conn, old, new) => {
                    if let Some(g) = self.lan.as_ref().and_then(|host| host.hub.guest(conn)) {
                        let (uuid, entity_id, name) = (g.uuid, g.entity_id, g.name.clone());
                        // The packet's raw ids become the enums once, here.
                        let old = client_info(&old);
                        let new = client_info(&new);
                        self.native_client_information_updated(uuid, entity_id, &name, &old, &new);
                    }
                }
                HostEvent::PlayerLoaded(conn) => {
                    if let Some(g) = self.lan.as_ref().and_then(|host| host.hub.guest(conn)) {
                        let (uuid, name) = (g.uuid, g.name.clone());
                        self.native_player_client_loaded_world(uuid, &name);
                    }
                    self.sync_guest_inventory_extra_slots(conn, true);
                }
                HostEvent::RecipeBookSettings {
                    conn,
                    book,
                    open,
                    filtering,
                } => {
                    if let Some(g) = self.lan.as_ref().and_then(|host| host.hub.guest(conn)) {
                        let (uuid, name) = (g.uuid, g.name.clone());
                        self.notify_vanilla_book_settings(uuid, &name, book, open, filtering);
                    }
                }
                HostEvent::Packet(conn, packet) => {
                    self.lan_guest_packet(conn, *packet);
                    if self.lan.as_ref().is_some_and(|host| {
                        !host.commands.is_empty() || host.hub.has_pending_chats()
                    }) {
                        self.run_guest_commands();
                    }
                }
                // handleClientTickEnd's movement reset, in packet order behind the
                // MoveVehicle the hub queued for this drain (a rider's move of the tick).
                HostEvent::TickEnd(conn, known) => {
                    if let Some(host) = self.lan.as_mut() {
                        host.hub.client_tick_end(conn, known);
                    }
                }
                HostEvent::Jump { conn, from, yaw } => {
                    self.guest_jump(conn, from, yaw);
                }
            }
        }
        if timed && let Some(host) = self.lan.as_ref() {
            note_event(host, previous, &mut timings, &mut kinds);
            count_kinds(&kinds);
            for burst in timings.bursts() {
                horizon_client::spans::note(burst.ms, || describe_burst(host, &burst));
            }
        }
        self.lan.take()
    }

    /// Run the hub for this tick and apply what the guests did. While the
    /// single player game is `paused` only the connections run
    /// (`IntegratedServer.tickPaused`): `ServerGamePacketListenerImpl.tick`
    /// skips `tickPlayer`, so no player's air, hunger or damage moves on.
    pub(super) fn tick_lan(&mut self, paused: bool) {
        // A frozen level does not reach tick_lan_packets through tick_world.
        // Apply its packets before taking the snapshot too.
        self.tick_lan_packets();
        if self.lan.is_none() {
            if self.level_pass.running.is_none() {
                self.level_pass.packets_drained = false;
            }
            return;
        }
        // What the tick sends a guest goes to its connection at the end.
        let holding = lan::Holding::start();
        self.register_native_commands();
        if !self.is_dedicated_server()
            && let Some(host) = self.lan.as_mut()
        {
            host.hub.drain_provenance_alerts();
            host.hub
                .drain_provenance_reports(|line| log::info!("{line}"));
        }
        // The host's own commands' (and command blocks') players moving
        // to another level, and their broadcastToAdmins lines.
        if !self.level_teleports.is_empty() {
            self.run_level_teleports();
        }
        if !self.admin_feedback.is_empty() {
            self.send_admin_feedback(None);
        }
        // An animal whose rider left the game (or the level) stops taking
        // its input.
        let Some(host) = self.lan.as_ref() else {
            return;
        };
        for m in &mut self.mobs {
            if m.rider.is_some()
                && self.riding != Some(m.id)
                && !host.hub.guests.iter().any(|g| g.vehicle == Some(m.id))
            {
                m.rider = None;
            }
        }
        // A guest whose file names the vehicle it rode rides it again.
        self.restore_guest_vehicles();
        // Finish the players' mining, item use and pickups before describing
        // this tick to their clients. Otherwise a newly broken block and its
        // drops remain absent from the snapshot until the following tick.
        if !paused {
            horizon_client::spans::time("lan_guests", || self.tick_guests());
            // The vehicles the guests just moved enter their portals now.
            let Some(host) = self.lan.as_ref() else {
                return;
            };
            let ridden: Vec<u32> = host.hub.guests.iter().filter_map(|g| g.vehicle).collect();
            self.find_ridden_vehicle_portals(&ridden);
        }
        // A guest's mount fired its `started_riding` with that guest alone in
        // place (the hub held by its action): now every player on the vehicle
        // hears it (`Entity.startRiding`).
        if !self.started_riding.is_empty() {
            self.flush_started_riding();
        }
        {
            let Some(host) = self.lan.as_mut() else {
                return;
            };
            let has_guests = !host.hub.guests.is_empty();
            let mut states = std::mem::take(&mut host.states);
            // Only this pass keeps its states for next tick. One-off views and
            // early pairing do not need a cache.
            states.reuse_drop_stacks(if has_guests { self.dropped.len() } else { 0 });
            if has_guests {
                self.lan_assign_ids();
                let Some(host) = self.lan.as_mut() else {
                    return;
                };
                let mut guests: Vec<(i64, u32, i32)> = host
                    .hub
                    .guests
                    .iter()
                    .filter_map(|g| Some((g.vehicle_order, g.vehicle?, g.entity_id)))
                    .collect();
                guests.sort_by_key(|&(order, ..)| order);
                let guests: Vec<(u32, i32)> = guests
                    .into_iter()
                    .map(|(_, vehicle, id)| (vehicle, id))
                    .collect();
                let mut riding = std::mem::take(&mut host.hub.riding);
                self.lan_riding(&guests, &mut riding);
                let Some(host) = self.lan.as_mut() else {
                    return;
                };
                host.hub.riding = riding;
                // Idle states are kept only when the players' moves are in:
                // the clients that could pair are known. The range scale is
                // the one the tracker gets below.
                let mut idle_states = std::mem::take(&mut host.idle_states);
                let mut kept = if self.level_pass.packets_drained {
                    let percent = if host.hub.config.integrated {
                        (self.settings.entity_distance * 100.0).round() as i32
                    } else {
                        host.hub.entity_range_percent
                    };
                    idle_states.pass(&host.hub, percent)
                } else {
                    None
                };
                horizon_client::spans::time("lan_entity_states", || {
                    self.lan_entities(&mut states, true, 0, kept.as_mut());
                    if let Some(kept) = kept {
                        kept.finish();
                    }
                    self.tick_npc_hooks();
                    self.lan_hook_states(&mut states);
                    self.lan_entity_uuids(&mut states);
                });
                let Some(host) = self.lan.as_mut() else {
                    return;
                };
                host.idle_states = idle_states;
                if let Some(old) = host.states_next_entity.replace(self.next_entity) {
                    host.states_prev_next_entity = Some(old);
                }
            } else {
                let Some(host) = self.lan.as_mut() else {
                    return;
                };
                host.states_prev_next_entity = host.states_next_entity.take();
                states.clear();
                // Nobody can receive past movement. A returning viewer pairs
                // from the cart's current position/rotation, as AddEntity does.
                self.carts.for_each_mut(|cart| cart.lerp_steps.clear());
            }
            // Persist is swapped per level, so parked dimensions retain their marks.
            self.spend_forced_meta();
            self.lan_syncs_looked();

            // The step command reaches clients before the events its tick
            // generated, as ServerTickRateManager.updateStepTicks does.
            let Some(host) = self.lan.as_mut() else {
                return;
            };
            host.hub.sync_ticking(
                self.clock.rate(),
                self.clock.frozen(),
                self.clock.step_state(),
            );
            // `runBlockEvents`' broadcast precedes what the events change (held
            // for the next tick, `tick_world`), and follows the blocks changed
            // before them (`lan_broadcast_changes`): the guest re-runs a
            // piston's `triggerEvent` on the blocks as they were before the
            // move, a base the last tick restored included.
            for (pos, b0, b1, state) in std::mem::take(&mut self.level_outbox.block_events) {
                host.hub.block_event(&self.world, pos, b0, b1, state);
            }
            let entities = states.as_slice();
            self.lan_pair_ended(entities);
            self.lan_prepare_captured_sounds(entities);
            let Some(host) = self.lan.as_mut() else {
                return;
            };
            // ChunkMap.TrackedEntity sends to its current viewers. Drain before
            // tick_level changes those pairs, including before equipment clears
            // and removals. Only an entity still awaiting AddEntity has to wait.
            self.level_outbox.entity_events.retain(|queued| {
                let (id, event) = queued.packet;
                if !host.hub.tracks(id)
                    && horizon_client::mobs::item_break::equipment_break_slot(event).is_none()
                {
                    return true;
                }
                host.hub
                    .queued_entity_event(id, event, queued.viewers.as_ref());
                false
            });
            host.hub.far_level(&self.save);
            // What the guests' moves collide with (a paused tick drains here).
            let mut colliders = std::mem::take(&mut host.hub.entity_colliders);
            let mut collider_ids = std::mem::take(&mut host.hub.solids.ids);
            let mut mod_roots = std::mem::take(&mut host.hub.solids.mod_roots);
            self.guest_entity_collisions(&mut colliders, &mut collider_ids, &mut mod_roots);
            let spawn = self.world_spawn_position();
            // Pull shared cross-region hides before `tick_level`'s `sync_tab_lists`, so local
            // viewers' `sees_hidden` sets are refreshed before player-list packets go out.
            self.sync_shared_player_visibility();
            let events = {
                let clock_rate = self.network_clock_rate();
                let Some(host) = self.lan.as_mut() else {
                    return;
                };
                host.hub.entity_colliders = colliders;
                host.hub.solids.ids = collider_ids;
                host.hub.solids.mod_roots = mod_roots;
                let mut ctx = TickCtx {
                    sea_level: self.end.locator().map_or(63, |terrain| terrain.sea_level()),
                    world: &mut self.world,
                    entities,
                    next_entity: &mut self.next_entity,
                    spawn,
                    spawn_angle: self.level.world_spawn_angle,
                    spawn_dimension: self.level.spawn_dimension(),
                    difficulty: i32::from(self.ui.difficulty),
                    difficulty_locked: self.level.difficulty_locked,
                    clock_rate,
                    tick_rate: self.clock.rate(),
                    tick_frozen: self.clock.frozen(),
                    tick_steps: self.clock.step_state(),
                    collision: Some(self.collision),
                    border: &self.border,
                    streaming: Some(&self.streaming),
                };
                host.hub.movement_checks = (
                    self.ui
                        .rules
                        .bool_at(horizon_client::gamerules::vanilla::PLAYER_MOVEMENT_CHECK),
                    self.ui
                        .rules
                        .bool_at(horizon_client::gamerules::vanilla::ELYTRA_MOVEMENT_CHECK),
                );
                // IntegratedServer.getScaledTrackingDistance: the Entity Distance
                // option scales what an integrated server or a LAN host tracks (a
                // dedicated one keeps its entity-broadcast-range-percentage).
                if host.hub.config.integrated {
                    host.hub.entity_range_percent =
                        (self.settings.entity_distance * 100.0).round() as i32;
                }
                host.hub.set_immediate_respawn(
                    self.ui
                        .rules
                        .bool_at(horizon_client::gamerules::vanilla::IMMEDIATE_RESPAWN),
                );
                host.hub.set_limited_crafting(
                    self.ui
                        .rules
                        .bool_at(horizon_client::gamerules::vanilla::LIMITED_CRAFTING),
                );
                // `MinecraftServer.onGameRuleChanged` sends entity event 22 / 23,
                // and `PlayerList.placeNewPlayer` puts the rule in Login.
                host.hub.set_reduced_debug_info(
                    self.ui
                        .rules
                        .bool_at(horizon_client::gamerules::vanilla::REDUCED_DEBUG_INFO),
                );
                // A server with several levels runs a pass for each
                // (`tick_server`): the network is read once, before the first.
                // Player packets may already have been drained before
                // scheduled block ticks (`tick_lan_packets`).
                Self::sync_hub_mod_flags(&mut host.hub);
                // Tracking pairs entities by this level's alias: the level in place's, before
                // the pass (each level of a server takes its turn here).
                if !host.hub.level_alias.same(ctx.world.chunks.alias()) {
                    host.hub.level_alias = ctx.world.chunks.alias().clone();
                }
                let pass = self.level_pass;
                // Even paused worlds completed their ordered input segments at
                // entry, before world sync/physics or any scheduled work.
                let mut events = Vec::new();
                events.extend(horizon_client::spans::time("lan_tick_level", || {
                    host.hub.tick_level(&mut ctx)
                }));
                if pass.last {
                    horizon_client::spans::time("lan_end_tick", || host.hub.end_tick());
                }
                events
            };
            self.flush_dirty_node_sight();
            self.wake_woken_guests();
            let Some(host) = self.lan.take() else {
                return;
            };
            let processed = horizon_client::spans::time("lan_process_events", || {
                // A join's search starts from the stored world spawn
                // (`PrepareSpawnTask.start`), as in `lan_tick`.
                self.lan_process_events(host, events, entities, self.raw_world_spawn_position())
            });
            let Some(back) = processed else {
                return;
            };
            self.lan = Some(back);
            let Some(host) = self.lan.as_mut() else {
                return;
            };
            host.states = states;
            self.lan_vehicle_effects();
        }
        if self.lan.as_ref().is_some_and(|host| !host.quiet.is_empty()) {
            self.run_quiet_commands();
        }
        if self
            .lan
            .as_ref()
            .is_some_and(|host| !host.hub.native_advancement_grants.is_empty())
        {
            self.run_native_advancement_grants();
        }
        if self
            .lan
            .as_ref()
            .is_some_and(|host| !host.hub.native_menu_events.is_empty())
        {
            self.run_native_menu_events();
        }
        self.run_chunk_watches();
        self.flush_passages();
        if let Some(host) = self.lan.as_mut() {
            host.hub.collect_tracking();
        }
        if self
            .lan
            .as_ref()
            .is_some_and(|host| !host.hub.native_tracking.is_empty())
        {
            self.run_native_tracking();
        }
        // A blast from a guest's attack, and a mace's wind burst.
        self.flush_lan_explosions();
        let _ = self.flush_wind_bursts();
        // A sweep attack's reach to the other players from a guest's attack.
        self.flush_sweeps();
        // A reeled-in hook pulling a player.
        self.flush_hook_pulls();
        // Particles a guest's turn sent (sweep attack, damage indicator, a hook's splashes).
        self.flush_lan_particles();
        self.lan_flush_effects();
        self.lan_living_flags();
        self.lan_stuck(paused);
        // Pending arrivals and portal progression for this host's players:
        // one server pass, whatever launch arguments this host runs with.
        self.tick_server_travel();
        self.lan_swings();
        self.lan_update_streaming();
        self.lan_guest_poses();
        self.lan_update_waypoints();
        self.lan_sync_scoreboard();
        self.lan_sync_border();
        if let Some(host) = self.lan.as_mut() {
            host.hub.anticheat_ping();
        }
        self.lan_recorder_tick();
        drop(holding);
        self.flush_attachment_sync();
        self.settle_far_terrain();
        self.brake_far_work();
        // Sounds first, so a watched sound packet is ruled on in this tick too.
        self.flush_native_sounds();
        self.flush_inventory_extra_slots();
        self.rule_outgoing_packets();
        if let Some(host) = self.lan.as_ref() {
            lan::flush_all(host.hub.guests.iter().map(|g| &g.sender));
        }
        // `tick_server` resets the pass after all dimensions; outside a pass
        // the packet gate is per-tick.
        if self.level_pass.running.is_none() {
            self.level_pass.packets_drained = false;
        }
    }

    /// A guest's join: their saved place, or for a player new to the world a
    /// place searched from `spawn`, the stored world spawn (`PrepareSpawnTask.start`).
    pub(super) fn lan_guest_joined(
        &mut self,
        conn: u32,
        entities: &[EntityState],
        spawn: [f64; 3],
    ) {
        let published = self.published_port().is_some();
        // The player's stacks are built against this world's item prototypes.
        let prototypes = self.items().component_defaults.clone();
        let registry = self.items().component_registry.clone();
        let recipe_index = world_stations!(self).recipe_index.clone();
        let max_stack = |stack: &ItemStack| stack.max_stack_size(world_items!(self));
        let Some(host) = self.lan.as_mut() else {
            return;
        };
        host.hub.hold_login(conn);
        let default_mode = host.hub.config.default_game_mode;
        // `ServerPlayer.calculateGameModeForNewPlayer`: a player new to the
        // world takes the default mode; a known one keeps its own unless the
        // server forces its mode, which spares the players who may change
        // their own (`getProfilePermissions` on an integrated server).
        let forced =
            game_mode::forced_game_type(&host.hub.config, published, self.level.hardcore).is_some();
        let spares_operators = host.hub.config.integrated;
        let root = self.world_root.clone();
        let levels = host.hub.config.levels.clone();
        let owner = host.owner.as_mut();
        let tick = host.hub.ticks;
        let (guests, provenance) = host.hub.provenance_parts();
        let Some(loaded) = guests.update_connection(conn, |g| {
            // PlayerList.loadPlayerData: the owner gets the world's player file,
            // everyone else their own.
            let known = match owner.filter(|o| o.uuid == g.uuid) {
                Some(o) => {
                    let known = playerdata::try_load_owner(
                        g,
                        &root,
                        o.saved.as_deref(),
                        &prototypes,
                        Some(&registry),
                    )?;
                    o.saved = None;
                    known
                }
                None => playerdata::try_load_disk(
                    g,
                    &root,
                    &prototypes,
                    Some(&registry),
                    provenance.is_some(),
                )?,
            };
            // ServerRecipeBook.loadUntrusted: recipes the manager does not have are dropped.
            g.recipe_book.recipes.retain(|r| recipe_index.contains(r));
            g.recipe_book
                .to_be_displayed
                .retain(|r| recipe_index.contains(r));
            if let Some(mut provenance) = provenance {
                use horizon_core::provenance::{Pass, Place};
                let mut view = provenance.census_view(&max_stack);
                view.player(g, true, false);
                view.saved_vehicle(g);
                let held = view.finish();
                provenance.census(tick, Pass::Load, Place::Player(g.uuid), &held);
            }
            // `PlayerList.placeNewPlayer`: a saved level the world no longer has is the Overworld.
            if !levels.has(&g.dimension) {
                g.dimension = "minecraft:overworld".into();
            }
            // PlayerEvent.LoadFromFile: the player's data is read and applied,
            // the player not yet placed.
            Ok((known, g.uuid, g.name.clone()))
        }) else {
            return;
        };
        let (known, uuid, name) = match loaded {
            Ok(player) => player,
            Err(error) => {
                let reason = playerdata::load_failure(error);
                host.hub
                    .kick(conn, horizon_protocol::text::literal(&reason));
                return;
            }
        };
        self.initialize_server_player(uuid, conn);
        self.native_player_load_from_file(uuid, &name, &playerdata::directory(&root));
        let Some(host) = self.lan.as_mut() else {
            return;
        };
        if host
            .hub
            .update_guest(conn, |g| {
                // PrepareSpawnTask: with no saved rotation the player faces the world
                // spawn's angle (`/setworldspawn ... <angle>`).
                playerdata::face_world_spawn(g, known, self.level.world_spawn_angle);
                if !known || (forced && !(spares_operators && g.permission >= 2)) {
                    g.game_mode = default_mode;
                    // ServerPlayerGameMode.setGameModeForPlayer: the abilities of the mode chosen.
                    g.abilities.update_for_mode(default_mode);
                }
            })
            .is_none()
        {
            return;
        }
        // ServerPlayer.adjustSpawnLocation searches only for new players.
        // A returning player waits around their saved Overworld position. Read while another
        // level is in place, a join goes on in the Overworld's next turn.
        let placement = if known {
            host.hub
                .guest(conn)
                .filter(|g| super::Dim::from_name(g.dimension) == super::Dim::Overworld)
                .map(|g| super::initial_spawn::JoinSpawn::Returning(g.position))
        } else {
            Some(super::initial_spawn::JoinSpawn::Searching(None))
        };
        if let Some(mut placement) = placement {
            let feet = match placement.ready(self, spawn) {
                Ok(Some(feet)) => feet,
                Ok(None) => {
                    placement.defer(self, conn, entities.to_vec(), spawn, None);
                    return;
                }
                Err(chunk) => {
                    self.refuse_without_ground(conn, chunk);
                    return;
                }
            };
            if !known && !self.place_new_guest_at(conn, feet) {
                return;
            }
        }
        self.finish_guest_joined(conn, entities);
    }

    /// The join's announcements once its player is in the world: the
    /// dedicated server's lines, the host's chat, and the mods' login
    /// (`announce_login`). A player still waiting on their spawn search
    /// (not placed, not held) hears none of it yet;
    /// `resume_pending_spawns` calls this when their placement lands, so
    /// each announcement fires exactly once either way.
    fn announce_guest_joined(&mut self, conn: u32, renamed: Option<String>) {
        let Some((uuid, name, held, placed)) = self
            .lan
            .as_ref()
            .and_then(|host| host.hub.guest(conn))
            .map(|g| (g.uuid, g.name.clone(), g.held, g.placed))
        else {
            return;
        };
        if !placed && !held {
            return;
        }
        if self.is_dedicated_server()
            && let Some(g) = self.lan.as_ref().and_then(|host| host.hub.guest(conn))
        {
            // The broadcast join message (the nameToIdCache add already
            // happened in the Joined arm, dedicated or integrated alike).
            super::dedicated::events::record(
                "join",
                &g.name,
                g.uuid,
                serde_json::json!({ "address": g.address.ip().to_string() }),
            );
            let [x, y, z] = g.position;
            super::dedicated::log(
                "INFO",
                &format!(
                    "{}[/{}] logged in with entity id {} at ({}, {}, {})",
                    g.name,
                    g.address,
                    g.entity_id,
                    horizon_core::java_number::double_to_string(x),
                    horizon_core::java_number::double_to_string(y),
                    horizon_core::java_number::double_to_string(z)
                ),
            );
            // A held player is not announced: it is not in the world yet.
            if g.held {
                super::dedicated::log("INFO", &horizon_client::lan::arrivals::held_line(&g.name));
            } else if let Some(old) = renamed {
                let line = Text::translate(
                    "multiplayer.player.joined.renamed",
                    &[Text::literal(g.name.clone()), Text::literal(old)],
                );
                super::dedicated::log("INFO", &format!("System chat: {}", line.plain()));
            } else {
                super::dedicated::log("INFO", &format!("System chat: {} joined the game", g.name));
            }
        } else if placed && self.player.is_some() {
            // The host's chat hears of the newcomer as the guests do.
            let who = self.player_text(&name, uuid);
            let joined = match renamed {
                Some(old) => Text::translate(
                    "multiplayer.player.joined.renamed",
                    &[who, Text::literal(old)],
                ),
                None => Text::translate("multiplayer.player.joined", &[who]),
            };
            self.system_message(joined.with_color(horizon_client::text::YELLOW));
        }
        if placed {
            self.announce_login(uuid, &name);
        }
    }

    /// `Level.blockEvent` for the guests (`ClientboundBlockEventPacket`).
    pub(super) fn lan_block_event(&mut self, pos: [i32; 3], b0: i32, b1: i32) {
        if self.audio.capture.is_some() {
            let state = self.world.block(pos[0], pos[1], pos[2]).0;
            self.level_outbox.block_events.push((pos, b0, b1, state));
        }
    }
}

/// `LivingEntity.DATA_LIVING_ENTITY_FLAGS` for an item in use: 1, and 2 when
/// it is the off hand's, and 4 for a Riptide spin (`isAutoSpinAttack`). A stop
/// is 0 here; vanilla leaves bit 1 set, so its stop of an off-hand use is 2.
/// Both mean "not using" (bit 0 is clear), and nothing reads bit 1 without
/// bit 0.
pub(super) fn living_flags(using: Option<(usize, u32)>, spinning: bool) -> i8 {
    using.map_or(0, |(slot, _)| if slot == OFFHAND_SLOT { 3 } else { 1 })
        | if spinning { 4 } else { 0 }
}

/// The name a mod hears for an equipment slot (the armor stand hook's names, plus
/// the two slots a mount's gear uses).
fn equipment_slot_name(slot: horizon_core::equipment_slot::EquipmentSlot) -> &'static str {
    use horizon_core::equipment_slot::EquipmentSlot;
    match slot {
        EquipmentSlot::MainHand => "mainhand",
        EquipmentSlot::OffHand => "offhand",
        EquipmentSlot::Head => "head",
        EquipmentSlot::Chest => "chest",
        EquipmentSlot::Legs => "legs",
        EquipmentSlot::Feet => "feet",
        EquipmentSlot::Body => "body",
        EquipmentSlot::Saddle => "saddle",
    }
}

#[cfg(test)]
use level_event_targets::level_event_except;

/// `HumanoidArm.BY_ID`: 1 is right, anything else (including 0) is left.
pub(in crate::game) fn main_hand(id: i32) -> mod_api::MainHand {
    if id == 1 {
        mod_api::MainHand::Right
    } else {
        mod_api::MainHand::Left
    }
}

/// A client's settings as the mod API names them.
pub(in crate::game) fn client_info(
    i: &horizon_protocol::packets::configuration::ClientInformation,
) -> mod_api::ClientInfo {
    mod_api::ClientInfo {
        language: i.language.clone(),
        view_distance: i.view_distance,
        chat_visibility: match i.chat_visibility.rem_euclid(3) {
            0 => mod_api::ChatVisibility::Full,
            1 => mod_api::ChatVisibility::System,
            _ => mod_api::ChatVisibility::Hidden,
        },
        chat_colors: i.chat_colors,
        model_customisation: i.model_customisation,
        main_hand: main_hand(i.main_hand),
        text_filtering: i.text_filtering,
        allows_listing: i.allows_listing,
        particle_status: match i.particle_status.rem_euclid(3) {
            0 => mod_api::ParticleStatus::All,
            1 => mod_api::ParticleStatus::Decreased,
            _ => mod_api::ParticleStatus::Minimal,
        },
    }
}

use super::stats;
mod advancement_records;

include!("entity_meta.rs");
include!("lifecycle.rs");
include!("guest_persistence.rs");
include!("host_events.rs");
include!("tick_sync.rs");
include!("guest_join.rs");
include!("effects_streaming.rs");

#[cfg(test)]
mod tests;
#[cfg(test)]
include!("sync_tests.rs");
#[cfg(test)]
include!("guest_save_tests.rs");
#[cfg(test)]
include!("advancement_save_tests.rs");
#[cfg(test)]
include!("merchant_tests.rs");
#[cfg(test)]
mod no_gravity_sync_tests;
#[cfg(test)]
mod on_fire_sync_tests;
