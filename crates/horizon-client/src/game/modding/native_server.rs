//! Server commands and players for native mods (docs/modding/src/how-to/native-mods.md,
//! "Server commands and players"): the commands mods add to the
//! server's command tree (`native_register_commands`), a player's command
//! reaching them (`native_run_mod_command`), and the helpers a server mod
//! answers with: the players online, a line to one of them or to all, the
//! command's feedback and the world's folder; and the acting
//! player's plain items: count, take, give. They act on the server's own
//! players (the hub's: a dedicated server's, a LAN host's, single player's
//! server thread's), never on a client's.
#[path = "native_server/argument_kinds.rs"]
mod argument_kinds;
#[cfg(test)]
#[path = "native_server/bounded_merged_tests.rs"]
mod bounded_merged_tests;
#[path = "native_server/client_commands.rs"]
mod client_commands;
#[path = "native_server/command_reply.rs"]
mod command_reply;
#[path = "native_server/command_tree.rs"]
mod command_tree;
#[path = "native_server/permission_gate.rs"]
mod permission_gate;
#[cfg(test)]
#[path = "native_server/permission_gate_tests.rs"]
mod permission_gate_tests;
#[path = "native_server/registered_commands.rs"]
mod registered_commands;
#[cfg(test)]
#[path = "native_server/selector_tests.rs"]
mod selector_tests;
#[cfg(test)]
#[path = "native_server/wasm_selector_tests.rs"]
mod wasm_selector_tests;

use super::api_values::{TryIntoApi, TryIntoEngine};
use super::{Dim, Game, commands::execute, respawn_anchor::RespawnConfig};
use crate::game::level_control_hooks::LevelControl;
#[cfg(test)]
use argument_kinds::parser;
pub(super) use argument_kinds::{CommandArguments, command_arguments};
use argument_kinds::{
    custom_value, dimension_value, nbt_value, parsed_type, positional_value, resource_or_tag_value,
};
#[cfg(test)]
use command_tree::command_tree_accepting;
use command_tree::{BaseTree, command_tree_for, runs_at, usage_nodes};
pub(super) use command_tree::{command_tree, register_dispatcher};
use mod_api::__private::game::*;
pub(super) use registered_commands::{NativeCommandState, command_overrides};
// Their old home, for mixin code that names them here.
#[cfg(test)]
use horizon_client::command::Dispatcher;
use horizon_client::{
    command::{Arg, ArgType, Context},
    items::ItemStack,
    lan::{abilities::PlayerAbilities, data::component_nbt, guest::Guest},
    motion::PlayerMotion,
    text::Text,
};
use horizon_core::position::BlockPos;
use horizon_protocol::packets::play::{self, Clientbound as C};
use mod_api::LevelRef;
use mod_api::{
    ActionOutcome, ActionRefused, FakeEffect, GameMode, GlobalPos, Identifier, PlayerAction,
    PlayerActionSetup, PlayerFood, PlayerRef, PlayerRespawnConfig, ScopedActionResult,
};
#[cfg(test)]
use serde_json::Value;
use serde_json::json;
#[cfg(test)]
use std::collections::HashMap;
use std::sync::{
    Mutex, PoisonError,
    atomic::{AtomicBool, Ordering},
};
use std::{path::PathBuf, sync::Arc};

/// A sidebar a server mod shows one player (`native_sidebar`): its title and
/// up to 15 lines, top first, each a text on the left and, where the score's
/// number would be, an optional text on the right.
#[allow(dead_code)]
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct NativeSidebar {
    pub(crate) title: Text,
    pub(crate) lines: Vec<(Text, Option<Text>)>,
}

/// One sidebar a mod sent: the connection it is for (None: a player with no record), and its
/// number among the server's, higher for a later one.
#[derive(Clone, Copy, Debug)]
pub(crate) struct SidebarSend {
    pub(crate) conn: Option<u32>,
    pub(crate) number: u64,
}

/// What becomes of a [`SidebarSend`] in this game.
enum SidebarWay {
    Here,
    /// Another game of the server holds the player: it goes there.
    Follow,
    /// A later one was shown, or the player has come back on another connection.
    Stale,
}

/// The objective a mod's sidebar is sent as: the player's client only; the
/// server's scoreboard never holds it. The space keeps it apart from every
/// objective of the world: commands take only `[A-Za-z0-9_.+-]` in a name.
pub(super) const SIDEBAR_OBJECTIVE: &str = "horizon native sidebar";
/// The objective of a one-shot sidebar (`player_send_sidebar`), apart from the
/// personal one so the two calls never remove or recreate each other's.
pub(super) const SENT_SIDEBAR_OBJECTIVE: &str = "horizon native sent sidebar";

/// The live player body, or a guest record outside a player swap.
pub(super) enum PlayerRead<'a> {
    Acting {
        mode: i32,
        body: Option<&'a PlayerMotion>,
        /// The player's stored abilities, when it is a server player's turn.
        abilities: Option<PlayerAbilities>,
        /// Where the player last died: the acting guest's record, swapped
        /// into the level for their turn.
        last_death: Option<&'a (String, [i32; 3])>,
    },
    Guest(&'a Guest),
}

impl PlayerRead<'_> {
    fn last_death(&self) -> Option<&(String, [i32; 3])> {
        match self {
            Self::Acting { last_death, .. } => *last_death,
            Self::Guest(guest) => guest.last_death.as_ref(),
        }
    }

    fn mode(&self) -> i32 {
        match self {
            Self::Acting { mode, .. } => *mode,
            Self::Guest(guest) => guest.game_mode,
        }
    }

    fn creative(&self) -> bool {
        self.mode() == 1
    }

    fn may_build(&self) -> bool {
        match self {
            Self::Acting {
                abilities: Some(a), ..
            } => a.may_build,
            Self::Guest(guest) => guest.abilities.may_build,
            Self::Acting { mode, .. } => *mode < 2,
        }
    }

    pub(super) fn instabuild(&self) -> bool {
        match self {
            Self::Acting {
                abilities: Some(a), ..
            } => a.instabuild,
            Self::Guest(guest) => guest.abilities.instabuild,
            Self::Acting { mode, .. } => *mode == 1,
        }
    }

    fn body(&self) -> Option<&PlayerMotion> {
        match self {
            Self::Acting { body, .. } => *body,
            Self::Guest(guest) => guest.motion.as_deref(),
        }
    }

    fn food(&self) -> Option<PlayerFood> {
        let food = &self.body()?.health.food;
        let (level, saturation) = match self {
            Self::Acting { .. } => (food.food, food.saturation),
            Self::Guest(guest) => (guest.food, guest.saturation),
        };
        Some(PlayerFood::from(mod_api::__private::built::PlayerFood {
            level,
            saturation,
            exhaustion: food.exhaustion,
        }))
    }

    fn abilities(&self) -> Option<mod_api::PlayerAbilities> {
        let a = match self {
            Self::Acting {
                abilities: Some(a), ..
            } => *a,
            Self::Acting { mode, body, .. } => {
                // No server turn: what the mode gives, with the body's flight.
                let body = body.as_ref()?;
                let mut a = PlayerAbilities {
                    flying: body.flying,
                    flying_speed: body.flying_speed,
                    ..Default::default()
                };
                a.update_for_mode(*mode);
                a.flying = body.flying;
                a
            }
            Self::Guest(guest) => guest.abilities,
        };
        Some(mod_api::PlayerAbilities::from(
            mod_api::__private::built::PlayerAbilities {
                invulnerable: a.invulnerable,
                flying: a.flying,
                may_fly: a.may_fly,
                instabuild: a.instabuild,
                may_build: a.may_build,
                fly_speed: a.flying_speed,
                walk_speed: a.walking_speed,
            },
        ))
    }
}

/// Helpers for server mods, kept as stable as the hook points.
// Native mods use these; nothing in Horizon does.
#[allow(dead_code)]
impl Game<'_> {
    /// Create or retrieve a connectionless player for the level currently in place.
    pub(super) fn fake_player(
        &mut self,
        level: LevelRef,
        uuid: u128,
        name: &str,
    ) -> Option<PlayerRef> {
        if !self.level_in_place(level)
            || !self.lan_guest_swaps.is_empty()
            || !horizon_client::lan::conn::valid_name(name)
        {
            return None;
        }
        let epoch = self.native_lifecycle.epoch()?;
        if self
            .level
            .player_uuid
            .map(horizon_client::lan::playerdata::ints_uuid)
            == Some(uuid)
        {
            return None;
        }
        let host = self.lan.as_ref()?;
        if host
            .hub
            .guests
            .iter()
            .any(|g| g.uuid == uuid && g.participates_online())
        {
            return None;
        }
        if let Some(g) = host
            .hub
            .guests
            .iter()
            .find(|g| g.uuid == uuid && g.dimension == level.dimension_id())
        {
            return (g.name == name).then_some(mod_api::__private::game::player_ref(
                mod_api::EntityRef::new(epoch, g.entity_id as u32),
                uuid,
            ));
        }
        let id = self.next_entity.checked_add(1)?;
        let entity_id = id as i32;
        let motion = PlayerMotion::new(
            self.motion,
            horizon_core::geometry::Vec3::new(0.0, 0.0, 0.0),
        )
        .ok()?;
        let host = self.lan.as_mut()?;
        let conn = host.hub.lan.shared.next_id()?;
        let mut guest = Guest::connectionless(conn, uuid, name.into(), entity_id, [0.0; 3], motion);
        guest.dimension = level.dimension_id().into();
        host.hub.guests.push(guest);
        host.play
            .insert(conn, super::lan_actions::GuestPlay::default());
        self.next_entity = id;
        Some(mod_api::__private::game::player_ref(
            mod_api::EntityRef::new(epoch, id),
            uuid,
        ))
    }

    /// Discard state belonging to an already removed connectionless guest.
    pub(super) fn cleanup_fake_player(&mut self, host: &mut super::lan::LanHost, guest: &Guest) {
        host.play.remove(&guest.conn);
        host.forget_menus(guest.conn);
        host.poses.remove(&guest.conn);
        host.mob_players.retain(|_, conn| *conn != guest.conn);
        self.destroying.remove(&guest.entity_id);
        self.guest_combat.remove(&guest.conn);
    }

    /// Remove a fake without treating it as a disconnect or saving it.
    pub(super) fn player_remove_fake(&mut self, player: PlayerRef) -> bool {
        if self.native_lifecycle.epoch() != Some(player.fields().entity.epoch())
            || !self.lan_guest_swaps.is_empty()
        {
            return false;
        }
        self.with_lan_lifted(|game, host| {
            let index = host.hub.guests.iter().position(|g| {
                g.is_fake()
                    && g.uuid == player.fields().uuid
                    && g.entity_id as u32 == player.fields().entity.id()
                    && host
                        .hub
                        .holder_guest(g.uuid, &g.dimension)
                        .is_some_and(|owner| owner.conn == g.conn)
            });
            let Some(index) = index else {
                return false;
            };
            let guest = host.hub.guests.remove(index);
            game.cleanup_fake_player(host, &guest);
            true
        })
        .unwrap_or(false)
    }

    /// A fake player acts as a player does, through the game's own path for the action
    /// (`ServerGamePacketListenerImpl.handleUseItemOn` / `handleUseItem` / `handleInteract`'s
    /// ATTACK, and `ServerPlayerGameMode.destroyBlock`), as its packet would run it: reach,
    /// protection and the border, then the action. Once it runs, an effect a fake can't take
    /// part in (a menu, sleep, a ride, another dimension) is stopped where it would start, and
    /// the answer says which; the action's own side effects (the swing, the hooks before it,
    /// vanilla's result) have still happened then. The fake is found once, and its turn
    /// starts at that place in the list.
    pub(super) fn player_perform_action(
        &mut self,
        player: PlayerRef,
        action: PlayerAction,
    ) -> Result<ActionOutcome, ActionRefused> {
        let (gi, conn) = self.fake_action_actor(player, action)?;
        self.perform_fake_action(gi, conn, action)
    }

    /// A machine's one use on the persistent actor, with its private state put back even
    /// when the action refuses. Only the existing guest turn runs gameplay and its hooks.
    pub(super) fn player_perform_action_scoped(
        &mut self,
        player: PlayerRef,
        action: PlayerAction,
        setup: PlayerActionSetup,
    ) -> Result<ScopedActionResult, ActionRefused> {
        let (gi, conn) = self.fake_action_actor(player, action)?;
        if !setup.eye.iter().all(|v| v.is_finite())
            || !setup.yaw.is_finite()
            || !setup.pitch.is_finite()
        {
            return Err(ActionRefused::InvalidSetup);
        }
        let mut state = ScopedPlayerState::new(self.motion, self.items(), setup)?;
        let host = self.lan.as_mut().expect("validated fake's host");
        host.hub.guests.update(gi, |guest| state.swap(guest));
        let play = host
            .play
            .insert(conn, crate::game::lan_actions::GuestPlay::scoped());
        let menus = host.menus.insert(conn, Default::default());
        // A hook that panics during the action must not leave the fake on the scoped body: its
        // own body, inventory, menus and play state are put back before the panic goes on.
        let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            self.perform_fake_action(gi, conn, action)
        }));
        let host = self.lan.as_mut().expect("guest turns retain the host");
        let (held, other) = host.hub.guests.update(gi, |guest| {
            let held = guest
                .inventory
                .get_mut(guest.selected)
                .and_then(Option::take)
                .filter(|s| s.count > 0);
            let other: Vec<horizon_items::items::ItemStack> = guest
                .inventory
                .iter_mut()
                .chain([&mut guest.offhand, &mut guest.carried])
                .chain(guest.armor.iter_mut())
                .filter_map(Option::take)
                .filter(|s| s.count > 0)
                .collect();
            state.swap(guest);
            (held, other)
        });
        host.menus.remove(&conn);
        if let Some(menus) = menus {
            host.menus.insert(conn, menus);
        }
        host.play.remove(&conn);
        if let Some(play) = play {
            host.play.insert(conn, play);
        }
        let outcome = match outcome {
            Ok(outcome) => outcome,
            Err(panic) => std::panic::resume_unwind(panic),
        };
        // `state` holds the scoped actor again. The action ran in the level in place, at the
        // scoped place, so a stack the API can't express is dropped there as an ordinary item
        // entity, outside any guest turn. It is subject to what any drop is: a mod's
        // `entity_join_level` veto discards it, it is saved only as its chunk is, and a spawn
        // hook that panics ends the loop before the stacks after it.
        let at = state.position;
        let mut kept = Vec::new();
        let held = api_stack_or_keep(held, &mut kept);
        let other = other
            .into_iter()
            .filter_map(|stack| api_stack_or_keep(Some(stack), &mut kept))
            .collect();
        for stack in kept {
            self.spawn_item_own(stack, at, 10);
        }
        outcome.map(|outcome| ScopedActionResult::new(outcome, held, other))
    }

    pub(super) fn player_set_fake_presence(
        &mut self,
        player: PlayerRef,
        presence: mod_api::FakePlayerPresence,
    ) -> Result<mod_api::FakePlayerPresence, ActionRefused> {
        let (index, _) = self.idle_fake_actor(player)?;
        let guests = &mut self.lan.as_mut().ok_or(ActionRefused::Stale)?.hub.guests;
        if guests[index].disconnect_pending || guests[index].dimension != self.dim.id() {
            return Err(ActionRefused::Stale);
        }
        Ok(guests.update(index, |g| std::mem::replace(&mut g.fake_presence, presence)))
    }

    /// Actions and presence changes require the same live, idle connectionless actor.
    fn idle_fake_actor(&self, player: PlayerRef) -> Result<(usize, u32), ActionRefused> {
        if self.native_lifecycle.epoch() != Some(player.fields().entity.epoch()) {
            return Err(ActionRefused::Stale);
        }
        let found = self.lan.as_ref().and_then(|host| {
            let index = host
                .hub
                .guests
                .identity_index(player.fields().uuid, player.fields().entity.id())?;
            let guest = host.hub.guests.get(index)?;
            guest.placed.then_some((index, guest))
        });
        let (gi, conn) = match found {
            Some((gi, g)) if g.is_fake() => (gi, g.conn),
            Some(_) => return Err(ActionRefused::NotFake),
            // Not in the hub's list as itself: the acting player, or gone.
            None => {
                return Err(match self.player_is_fake(player) {
                    Some(false) => ActionRefused::NotFake,
                    Some(true) => ActionRefused::Busy,
                    None => ActionRefused::Stale,
                });
            }
        };
        if !self.lan_guest_swaps.is_empty()
            || !self.transactions.is_empty()
            || self.fake_action.acting()
        {
            return Err(ActionRefused::Busy);
        }
        Ok((gi, conn))
    }

    fn fake_action_actor(
        &self,
        player: PlayerRef,
        action: PlayerAction,
    ) -> Result<(usize, u32), ActionRefused> {
        let (gi, conn) = self.idle_fake_actor(player)?;
        if let PlayerAction::InteractOn { location, .. } = action
            && !location.iter().all(|v| v.is_finite())
        {
            return Err(ActionRefused::InvalidSetup);
        }
        if let PlayerAction::Attack { target } | PlayerAction::InteractOn { target, .. } = action
            && (self.native_lifecycle.epoch() != Some(target.epoch())
                || target.id() == player.fields().entity.id())
        {
            return Err(ActionRefused::InvalidTarget);
        }
        Ok((gi, conn))
    }

    fn perform_fake_action(
        &mut self,
        gi: usize,
        conn: u32,
        action: PlayerAction,
    ) -> Result<ActionOutcome, ActionRefused> {
        let acting = Acting::start(&self.fake_action);
        let failed = std::mem::replace(&mut self.use_failed, false);
        let consumed = match action {
            PlayerAction::UseOn { hand, pos, hit } => {
                let hit = super::Hit {
                    pos,
                    face: hit.face,
                    point: hit.point,
                    inside: hit.inside,
                };
                self.guest_use_item_on(conn, gi, hit, hand)
            }
            PlayerAction::UseItem { hand } => self.guest_use_item(conn, gi, hand, None),
            PlayerAction::InteractOn {
                hand,
                target,
                location,
            } => {
                let id = super::entity_id_to_wire(target.id());
                self.guest_interact(conn, gi, id, hand, location)
            }
            PlayerAction::Attack { target } => {
                let id = super::entity_id_to_wire(target.id());
                self.guest_attack(conn, gi, id)
            }
            PlayerAction::BreakBlock { pos } => self.guest_break_block(conn, gi, pos),
        };
        // FAIL ends the click, but is not a consuming InteractionResult.
        let consumed = consumed.map(|used| used && !self.use_failed);
        self.use_failed = failed;
        let consumed = consumed?;
        Ok(match acting.blocked() {
            Some(effect) => ActionOutcome::EffectBlocked(effect),
            None if consumed => ActionOutcome::Consumed,
            None => ActionOutcome::Passed,
        })
    }

    /// Whether `effect` must not start because the player acting is a fake one: true stops it,
    /// and, inside `perform_action`, records it for the action's answer. The one check every
    /// effect a fake can't take part in makes where it starts.
    pub(super) fn fake_blocks(&self, effect: FakeEffect) -> bool {
        if !self.lan_acting_fake {
            return false;
        }
        self.fake_action.block(effect);
        true
    }

    /// Drop the fake players belonging to a level as it closes, and move any virtual operator
    /// parked in that level back to the overworld so its dimension stays valid.
    pub(super) fn remove_level_fake_players(&mut self, dimension: &str) {
        self.with_lan_lifted(|game, host| {
            let mut i = 0;
            while i < host.hub.guests.len() {
                let g = &host.hub.guests[i];
                if g.is_fake() && g.dimension == dimension {
                    let guest = host.hub.guests.remove(i);
                    game.cleanup_fake_player(host, &guest);
                } else if g.is_virtual_operator()
                    && g.dimension == dimension
                    && dimension != "minecraft:overworld"
                {
                    host.hub
                        .guests
                        .update(i, |g| g.dimension = "minecraft:overworld".into());
                    i += 1;
                } else {
                    i += 1;
                }
            }
        });
    }

    /// Whether a live player handle names a connectionless actor.
    pub(super) fn player_is_fake(&self, player: PlayerRef) -> Option<bool> {
        match self.player_handle_read(player)? {
            PlayerRead::Acting { .. } => Some(self.lan_acting_fake),
            PlayerRead::Guest(guest) => Some(guest.is_fake()),
        }
    }

    /// Resolve a real online player by UUID, never a fake. A fake is reached
    /// through the handle returned by its factory. During a nested player swap,
    /// outer players whose records are displaced return None.
    pub(super) fn player(&self, uuid: u128) -> Option<PlayerRef> {
        let epoch = self.native_lifecycle.epoch()?;
        if let Some(remote) = self
            .remote
            .as_ref()
            .filter(|r| r.logged_in && r.profile == uuid)
        {
            return Some(mod_api::__private::game::player_ref(
                mod_api::EntityRef::new(epoch, super::wire_entity_id_to_u32(remote.entity_id)),
                uuid,
            ));
        }
        let Some((_, id)) = self.player_lookup(uuid) else {
            // Spawn-location listeners can hide the newcomer before the first roster packet.
            // Keep them out of online enumeration and normal player-state lookups until placed.
            if let Some(host) = &self.lan
                && let Some(conn) = host.placing
                && let Some(guest) = host.hub.guest(conn)
                && guest.uuid == uuid
                && guest.participates_online()
            {
                return Some(mod_api::__private::game::player_ref(
                    mod_api::EntityRef::new(epoch, guest.entity_id as u32),
                    uuid,
                ));
            }
            // A player another region holds (native_far_players.rs).
            return self.far_player_ref(&self.far_player(uuid)?);
        };
        Some(mod_api::__private::game::player_ref(
            mod_api::EntityRef::new(epoch, id),
            uuid,
        ))
    }

    /// The player `uuid` with the entity id `id`, both as the caller knows them: for a hook told
    /// of a player [`Self::player`] doesn't find, such as a fake one or another player on a
    /// client. None with no world open.
    pub(in crate::game) fn player_handle_of(&self, uuid: u128, id: u32) -> Option<PlayerRef> {
        let entity = mod_api::EntityRef::new(self.native_lifecycle.epoch()?, id);
        Some(mod_api::__private::game::player_ref(entity, uuid))
    }

    /// The chunks players started and stopped watching that the hub
    /// recorded (`lan::chunk_watch`), told to the mods in the hub's order,
    /// with no player's state swapped in, and a sent chunk's passages sent
    /// after it. The player handle is built from the record, so an unwatch
    /// after a disconnect still names them. Nothing while the log is empty.
    pub(super) fn run_chunk_watches(&mut self) {
        use horizon_client::lan::chunk_watch::ChunkWatchKind;
        let Some(host) = self.lan.as_mut() else {
            return;
        };
        if host.hub.chunk_watches.is_empty() {
            return;
        }
        let runs = host.hub.chunk_watches.take();
        let Some(epoch) = self.native_lifecycle.epoch() else {
            return;
        };
        for run in runs {
            // A level the server no longer holds: nothing to name.
            let Some(level) = self.level(&run.dimension) else {
                continue;
            };
            for watch in run.watches {
                let id = super::wire_entity_id_to_u32(watch.entity_id);
                let player = mod_api::__private::game::player_ref(
                    mod_api::EntityRef::new(epoch, id),
                    watch.uuid,
                );
                let chunk = mod_api::ChunkRef::new(level, watch.chunk);
                match watch.kind {
                    ChunkWatchKind::Watch => self.native_chunk_watch(player, chunk),
                    ChunkWatchKind::Sent => {
                        self.native_chunk_sent(player, chunk);
                        self.send_chunk_passages(level, watch.uuid, watch.chunk);
                    }
                    ChunkWatchKind::Unwatch => self.native_chunk_unwatch(player, chunk),
                }
            }
        }
    }

    /// The level changes the level in place's tickets made since the last
    /// call (`ChunkTickets::take_changes`), told to the mods in order as
    /// `chunk_ticket_level_updated`, with no player's state swapped in. The
    /// tickets keep them only while a mod listens (`update_chunk_tickets`).
    pub(in crate::game) fn run_chunk_ticket_level_updates(&mut self) {
        use horizon_client::ticket_levels::UNLOADED;
        let changes = self.tickets.take_changes();
        if changes.is_empty() {
            return;
        }
        let Some(level) = self.level(self.dim.id()) else {
            return;
        };
        let told = |level| match level {
            UNLOADED => mod_api::ChunkTicketLevel::Unloaded,
            level => mod_api::ChunkTicketLevel::Loaded(level),
        };
        for change in changes {
            let chunk = mod_api::ChunkRef::new(level, [change.chunk.0, change.chunk.1]);
            self.native_chunk_ticket_level_updated(chunk, told(change.old), told(change.new));
        }
    }

    /// The identity in place on the server, including a fake during its turn.
    /// An incomplete actor must not fall through to the integrated host.
    pub(super) fn server_body_identity(&self) -> Option<(u128, u32)> {
        if let Some(uuid) = self.lan_acting_uuid {
            return Some((uuid, self.lan_acting_entity?));
        }
        if self.lan_acting_fake || self.serving.is_none() {
            return None;
        }
        Some((
            horizon_client::lan::playerdata::ints_uuid(self.level.player_uuid?),
            u32::try_from(self.player.as_ref()?.entity_id).ok()?,
        ))
    }

    fn player_lookup(&self, uuid: u128) -> Option<(PlayerRead<'_>, u32)> {
        // The real actor takes precedence over its swapped-out record. Otherwise
        // prefer an online guest to the integrated host; never find a fake by UUID.
        if (self.lan_acting_uuid != Some(uuid) || self.lan_acting_fake)
            && let Some(guest) = self.lan.as_ref().and_then(|host| {
                host.hub
                    .guests
                    .simulation_iter()
                    .find(|guest| {
                        guest.placed
                            && guest.participates_online()
                            && guest.uuid == uuid
                            && !self.lan_guest_swaps.contains(&guest.conn)
                    })
                    .or_else(|| {
                        host.hub.virtual_operator().filter(|guest| {
                            guest.uuid == uuid && !self.lan_guest_swaps.contains(&guest.conn)
                        })
                    })
            })
        {
            return Some((PlayerRead::Guest(guest), guest.entity_id as u32));
        }
        let (actor, id) = self.server_body_identity()?;
        if self.lan_acting_fake || actor != uuid {
            return None;
        }
        Some((
            PlayerRead::Acting {
                mode: self.mode_id(),
                body: self.player.as_ref(),
                abilities: self.acting_abilities,
                last_death: self.level.last_death.as_ref(),
            },
            id,
        ))
    }

    /// The dimension id and block of the player's last death, through the
    /// shared player resolver. None for a stale or unavailable player.
    pub(super) fn native_player_last_death_record(
        &self,
        player: PlayerRef,
    ) -> Option<(String, [i32; 3])> {
        if !self.is_logical_server() {
            // A client's copy: what the login and respawn packets carried.
            return (self.local_player()? == player)
                .then(|| self.level.last_death.clone())
                .flatten();
        }
        self.player_handle_read(player)?.last_death().cloned()
    }

    /// `player_handle_read` for the reads that work on both sides. On a
    /// client the local player (`Minecraft.player`) reads its own copy of
    /// what the server sent (`LocalPlayer`): the game mode, food, abilities,
    /// hotbar slot and experience. Any other player reads None there: the
    /// client is not sent their state.
    pub(super) fn player_read_both(&self, player: PlayerRef) -> Option<PlayerRead<'_>> {
        if self.is_logical_server() {
            return self.player_handle_read(player);
        }
        (self.local_player()? == player).then(|| PlayerRead::Acting {
            mode: self.mode_id(),
            body: self.player.as_ref(),
            abilities: Some(self.client_abilities()),
            last_death: self.level.last_death.as_ref(),
        })
    }
    /// The local player's `Abilities` on a client: what its game mode gives
    /// (`GameType.updatePlayerAbilities`, `mayBuild` among them), then the
    /// flags and speeds `ClientPacketListener.handlePlayerAbilities` took.
    /// `flying` is the body's own: a double jump toggles `LocalPlayer`'s
    /// abilities before the server hears of it, and the server sends none back.
    fn client_abilities(&self) -> PlayerAbilities {
        let mut a = PlayerAbilities::default();
        a.update_for_mode(self.mode_id());
        if let Some(p) = self.remote_abilities() {
            a.invulnerable = p.flags & 1 != 0;
            a.flying = p.flags & 2 != 0;
            a.may_fly = p.flags & 4 != 0;
            a.instabuild = p.flags & 8 != 0;
            a.flying_speed = p.flying_speed;
            a.walking_speed = p.walking_speed;
        }
        if let Some(body) = self.player.as_ref() {
            a.flying = body.flying;
        }
        a
    }

    pub(super) fn player_handle_read(&self, player: PlayerRef) -> Option<PlayerRead<'_>> {
        (self.native_lifecycle.epoch()? == player.fields().entity.epoch()).then_some(())?;
        if self.lan_acting_fake
            && self.lan_acting_uuid == Some(player.fields().uuid)
            && self.lan_acting_entity == Some(player.fields().entity.id())
        {
            return Some(PlayerRead::Acting {
                mode: self.mode_id(),
                body: self.player.as_ref(),
                abilities: self.acting_abilities,
                last_death: self.level.last_death.as_ref(),
            });
        }
        if let Some((read, id)) = self.player_lookup(player.fields().uuid)
            && id == player.fields().entity.id()
        {
            return Some(read);
        }
        let guests = &self.lan.as_ref()?.hub.guests;
        let guest = guests
            .get(guests.identity_index(player.fields().uuid, player.fields().entity.id())?)?;
        if !guest.placed
            || !(guest.is_fake() || guest.is_virtual_operator())
            || self.lan_guest_swaps.contains(&guest.conn)
        {
            return None;
        }
        Some(PlayerRead::Guest(guest))
    }

    /// `ServerPlayerGameMode.getGameModeForPlayer`; Paper `HumanEntity#getGameMode`.
    /// None for stale, offline or unavailable players (including displaced outer players).
    pub(super) fn player_game_mode(&self, player: PlayerRef) -> Option<GameMode> {
        let Some(read) = self.player_read_both(player) else {
            return GameMode::from_id(self.far_of(player)?.place?.game_mode);
        };
        match read {
            PlayerRead::Acting { .. } => Some(self.mode),
            PlayerRead::Guest(guest) => GameMode::from_id(guest.game_mode),
        }
    }

    /// Changes a player's game mode as `ServerPlayer.setGameMode` and
    /// `/gamemode` do, including the cancellable change hook and ability
    /// updates. Returns false for a stale or unavailable player, an active
    /// outer guest, no change, or a canceled change.
    pub(super) fn player_set_game_mode(&mut self, player: PlayerRef, mode: GameMode) -> bool {
        if self.player_handle_read(player).is_none() {
            return false;
        }
        let mut changed = false;
        self.native_as_player_handle(player, |game| {
            changed = game.set_game_mode_because(mode, "plugin");
        }) && changed
    }

    /// Stores a server player's `Abilities` and tells their client
    /// (`ServerPlayer.onUpdateAbilities`). They stay as written until the
    /// player's game mode changes (`GameType.updatePlayerAbilities`), and are
    /// saved with the player. A speed that is not finite refuses the write
    /// (vanilla's setters take any float). Returns false for a
    /// stale or unavailable player, a displaced outer player, and a speed
    /// that is not finite.
    pub(super) fn player_set_abilities(
        &mut self,
        player: PlayerRef,
        abilities: mod_api::PlayerAbilities,
    ) -> bool {
        if !abilities.fly_speed.is_finite() || !abilities.walk_speed.is_finite() {
            return false;
        }
        let stored = PlayerAbilities {
            invulnerable: abilities.invulnerable,
            flying: abilities.flying,
            may_fly: abilities.may_fly,
            instabuild: abilities.instabuild,
            may_build: abilities.may_build,
            flying_speed: abilities.fly_speed,
            walking_speed: abilities.walk_speed,
        };
        if self.player_handle_read(player).is_none() {
            return false;
        }
        let mut stored_here = false;
        self.native_as_player_handle(player, |game| {
            let Some(slot) = game.acting_abilities.as_mut() else {
                return;
            };
            *slot = stored;
            if let Some(body) = game.player.as_mut() {
                body.invulnerable = stored.invulnerable;
                body.may_fly = stored.may_fly;
                body.flying = stored.flying;
                body.flying_speed = stored.flying_speed;
            }
            stored_here = true;
        }) && stored_here
    }

    /// `Player.isCreative`; Paper `HumanEntity#getGameMode`.
    pub(super) fn player_is_creative(&self, player: PlayerRef) -> Option<bool> {
        Some(self.player_read_both(player)?.creative())
    }

    /// `Inventory.getSelectedSlot`: the hotbar slot the player holds, 0..9.
    pub(super) fn player_selected_slot(&self, player: PlayerRef) -> Option<usize> {
        Some(match self.player_read_both(player)? {
            PlayerRead::Acting { .. } => self.selected,
            PlayerRead::Guest(guest) => guest.selected,
        })
    }

    /// `Inventory.setSelectedSlot` for a server write: `slot` (0 to 8) becomes the hotbar slot the
    /// player holds and a guest's client is told (`SetHeldSlot`). A new slot ends a main-hand use,
    /// as `handleSetCarriedItem` does, without `player_switch_hotbar_slot_pre`, which is for the
    /// player's own input. False for a slot past 8, a stale or dead player.
    pub(super) fn player_set_selected_slot(&mut self, player: PlayerRef, slot: usize) -> bool {
        if slot >= 9 {
            return false;
        }
        // The connection to tell: a parked guest's, or the acting guest's, whose state is in
        // place for their turn (`leave_guest` stores the slot back but sends nothing). The host
        // has none.
        let conn = match self.player_handle_read(player) {
            Some(PlayerRead::Guest(guest)) => Some(guest.conn),
            Some(PlayerRead::Acting { .. }) => self.lan_acting_uuid.and_then(|uuid| {
                self.lan
                    .as_ref()?
                    .hub
                    .guests
                    .iter()
                    .find(|guest| guest.uuid == uuid)
                    .map(|guest| guest.conn)
            }),
            None => None,
        };
        let changed = self.player_selected_slot(player) != Some(slot);
        if !self.native_as_player_handle(player, |game| {
            if changed
                && game
                    .using
                    .is_some_and(|(held, _)| held != crate::game::shield::OFFHAND_SLOT)
            {
                game.stop_active_item_use();
            }
            game.selected = slot;
        }) {
            return false;
        }
        if let (Some(conn), Some(host)) = (conn, self.lan.as_ref()) {
            host.hub.send_to(
                conn,
                &C::SetHeldSlot(play::SetHeldSlot { slot: slot as i32 }),
            );
        }
        true
    }

    /// `Player.drop(stack, false, thrown_by_player)`: `stack` thrown from the player's eyes along
    /// their view as an item entity with the drop key's pickup delay, the main hand swinging and
    /// `item_toss` asked first. Nothing is taken from an inventory: the stack is the caller's
    /// (take it out through the item places first). `thrown_by_player` names the player as the
    /// thrower, as the drop key does. None once the item is in the world; the stack back,
    /// untouched, for an empty stack, a stale or dead player and a toss a mod canceled, so a
    /// refused drop never loses items.
    pub(super) fn player_drop_stack(
        &mut self,
        player: PlayerRef,
        stack: ItemStack,
        thrown_by_player: bool,
    ) -> Option<ItemStack> {
        if self.entity_ids_exhausted() {
            return Some(stack);
        }
        if stack.count == 0 {
            return Some(stack);
        }
        let mut dropped = false;
        self.native_as_player_handle(player, |game| {
            let Some(eye) = game.drop_origin(&stack) else {
                return;
            };
            let (at, v) = game.throw_path(eye, false);
            let thrower = thrown_by_player.then(|| game.acting_player_uuid());
            // The caller still owns a refused stack, even if a listener requested
            // restitution. Neither cancellation point may see a reusable derived id.
            let Ok(id) = game.admit_item_toss(stack.clone(), at, v, thrower) else {
                return;
            };
            game.join_item_entity(id, at);
            let Some(item) = game.dropped_item_mut(id) else {
                return;
            };
            dropped = true;
            if item
                .stack
                .data()
                .is_some_and(|d| d.map_post_processing.is_some())
            {
                let mut delivered = item.stack.clone();
                let maps = game.prepare_map_handout(&mut delivered);
                let count = delivered.count;
                game.dropped_item_mut(id).unwrap().stack = delivered;
                game.accept_map_handout(player.uuid(), maps, count);
            }
        });
        (!dropped).then_some(stack)
    }

    /// `Player.isSpectator`; Paper `HumanEntity#getGameMode`.
    pub(super) fn player_is_spectator(&self, player: PlayerRef) -> Option<bool> {
        Some(self.player_read_both(player)?.mode() == 3)
    }

    /// `Player.mayBuild`; Paper `HumanEntity#getGameMode`.
    pub(super) fn player_may_build(&self, player: PlayerRef) -> Option<bool> {
        Some(self.player_read_both(player)?.may_build())
    }

    /// `FoodData.getFoodLevel/getSaturationLevel/getExhaustionLevel`; Paper
    /// `HumanEntity#getFoodLevel/getSaturation/getExhaustion`. None until the
    /// guest's body exists, as well as for stale or unavailable players.
    pub(super) fn player_food(&self, player: PlayerRef) -> Option<PlayerFood> {
        let mut food = self.player_read_both(player)?.food()?;
        // A client is not sent exhaustion in SetHealth. Report the channel value
        // when it has arrived; otherwise the documented 0.
        if !self.is_logical_server() {
            food.exhaustion = self
                .remote
                .as_ref()
                .and_then(|remote| remote.exhaustion)
                .unwrap_or(0.0);
        }
        Some(food)
    }

    /// `Player.getAbilities`; Paper `Player#getAllowFlight/isFlying/getFlySpeed/getWalkSpeed`.
    pub(super) fn player_abilities(&self, player: PlayerRef) -> Option<mod_api::PlayerAbilities> {
        self.player_read_both(player)?.abilities()
    }

    /// The players on this server, in the order they joined; in single player that
    /// includes the world's owner, who joins its server like any player. Empty on a client.
    pub(super) fn native_server_players(&self) -> Vec<PlayerRef> {
        let Some(epoch) = self.native_lifecycle.epoch() else {
            return Vec::new();
        };
        let Some(host) = &self.lan else {
            return Vec::new();
        };
        // Construct from the online records, not the live-body resolver: outer
        // players remain connected while their bodies are displaced by a turn.
        let mut players: Vec<PlayerRef> = host
            .hub
            .online_players()
            .map(|g| {
                mod_api::__private::game::player_ref(
                    mod_api::EntityRef::new(epoch, g.entity_id as u32),
                    g.uuid,
                )
            })
            .collect();
        // The players other regions hold, and with regions on the server's own when this is a region.
        host.hub.for_each_far_player_id(|entity_id, uuid| {
            players.push(mod_api::__private::game::player_ref(
                mod_api::EntityRef::new(epoch, entity_id),
                uuid,
            ));
        });
        players
    }

    /// Find a connected player by their account name, case-insensitively.
    pub(super) fn native_player_by_name(&self, name: &str) -> Option<PlayerRef> {
        let epoch = self.native_lifecycle.epoch()?;
        let hub = &self.lan.as_ref()?.hub;
        let Some(player) = hub
            .online_players()
            .find(|player| player.name.eq_ignore_ascii_case(name))
        else {
            return self.far_player_ref(&hub.far_player_named(name)?);
        };
        Some(mod_api::__private::game::player_ref(
            mod_api::EntityRef::new(epoch, player.entity_id as u32),
            player.uuid,
        ))
    }

    /// A connected player's record, including one displaced by a nested turn.
    pub(super) fn online_player_record(&self, player: PlayerRef) -> Option<&Guest> {
        (self.native_lifecycle.epoch()? == player.entity().epoch()).then_some(())?;
        self.lan
            .as_ref()?
            .hub
            .online_players()
            .find(|g| g.uuid == player.uuid() && g.entity_id as u32 == player.entity().id())
    }

    /// The active virtual operator's record when `player` names it.
    pub(super) fn virtual_operator_record(&self, player: PlayerRef) -> Option<&Guest> {
        (self.native_lifecycle.epoch()? == player.entity().epoch()).then_some(())?;
        self.lan
            .as_ref()?
            .hub
            .virtual_operator()
            .filter(|g| g.uuid == player.uuid() && g.entity_id as u32 == player.entity().id())
    }

    /// The stable name of a connected or acting player. None for a stale or
    /// unavailable player; displaced online players retain their identity.
    pub(super) fn player_name(&self, player: PlayerRef) -> Option<String> {
        if self.native_acting_player() == Some(player) {
            return self.lan_acting_name.clone();
        }
        match self
            .online_player_record(player)
            .or_else(|| self.virtual_operator_record(player))
        {
            Some(guest) => Some(guest.name.clone()),
            None => Some(self.far_of(player)?.name),
        }
    }

    /// The dimension key of an online player (`ServerPlayer.level().dimension()`):
    /// the dimension the player is placed in.
    pub(super) fn player_dimension_key(&self, player: PlayerRef) -> Option<mod_api::DimensionKey> {
        let epoch = self.native_lifecycle.epoch()?;
        if epoch != player.fields().entity.epoch() {
            return None;
        }
        if !self.is_logical_server() {
            return (self.local_player()? == player).then(|| self.native_level_key());
        }
        if self.native_acting_player() == Some(player) {
            let dim = match self.lan_acting {
                Some(conn) => {
                    let g = self.command_guest(conn)?;
                    Dim::from_name(g.dimension).key()
                }
                None => self.dim.key(),
            };
            return Some(dim);
        }
        if let Some(guest) = self
            .online_player_record(player)
            .or_else(|| self.virtual_operator_record(player))
        {
            return Some(Dim::from_name(guest.dimension).key());
        }
        if let Some(far) = self.far_of(player) {
            return Some(Dim::from_id(&far.place?.dimension).key());
        }
        if self.serving.is_some()
            && self.player(player.uuid()) == Some(player)
            && self
                .level
                .player_uuid
                .map(horizon_client::lan::playerdata::ints_uuid)
                == Some(player.uuid())
        {
            return Some(self.dim.key());
        }
        None
    }

    /// The level the online player is in (`ServerPlayer.level`): on an integrated
    /// server or dedicated server, the player's current dimension; on a client,
    /// the client's level. None for a stale or unavailable player.
    pub(super) fn player_level(&self, player: PlayerRef) -> Option<LevelRef> {
        let dim = self.player_dimension_key(player)?;
        Some(self.level_ref(player.fields().entity.epoch(), dim))
    }

    /// The dimension the online player is in (`ServerPlayer.level().dimension()`):
    /// `minecraft:overworld`, `minecraft:the_nether`, ... None for a stale
    /// or unavailable player.
    pub(super) fn player_dimension(&self, player: PlayerRef) -> Option<Identifier> {
        let level = self.player_level(player)?;
        Identifier::parse(level.dimension_id()).ok()
    }

    /// The IP address the player connects from, without the port (behind a
    /// Velocity proxy, the address the proxy forwards). Displaced connected
    /// players keep their address; an acting player with no known connection
    /// has an empty address. None for a stale or unavailable player.
    pub(super) fn player_address(&self, player: PlayerRef) -> Option<String> {
        if let Some(guest) = self.online_player_record(player) {
            return Some(guest.address.ip().to_string());
        }
        (self.native_acting_player() == Some(player)).then(String::new)
    }

    /// The host and port the player's client typed in its handshake: the connection's
    /// `PlayerSender` carries them from the login. None for a stale player and one with none.
    pub(super) fn player_connect_address(
        &self,
        player: PlayerRef,
    ) -> Option<mod_api::ConnectAddress> {
        let (host, port) = self.online_player_record(player)?.sender.connect.as_ref()?;
        Some(mod_api::ConnectAddress::new(&**host, *port))
    }

    /// The brand the player's client announced when it connected (`ServerPlayer.clientBrand`),
    /// empty when it sent none. Displaced connected players keep theirs; an acting player with
    /// no known connection has an empty one. None for a stale or unavailable player.
    pub(super) fn player_client_brand(&self, player: PlayerRef) -> Option<String> {
        if let Some(guest) = self.online_player_record(player) {
            return Some(guest.brand.clone());
        }
        (self.native_acting_player() == Some(player)).then(String::new)
    }

    /// The plugin channels the player's client announced (`minecraft:register` less
    /// `minecraft:unregister`), kept by its connection from configuration on.
    pub(super) fn player_announced_channels(&self, player: PlayerRef) -> Option<Vec<String>> {
        if let Some(guest) = self.online_player_record(player) {
            return Some(guest.sender.announced.list());
        }
        (self.native_acting_player() == Some(player)).then(Vec::new)
    }

    /// Validate identity without requiring a live body: sending to an online
    /// displaced player still works, as it did through the UUID send path.
    pub(super) fn message_player_uuid(&self, player: PlayerRef) -> Option<u128> {
        (self.native_acting_player() == Some(player)
            || self.online_player_record(player).is_some()
            || self.virtual_operator_record(player).is_some()
            || self.far_of(player).is_some())
        .then_some(player.uuid())
    }
    /// A system line in that player's chat, also inside a player's hook for
    /// the acting player; false when they aren't on.
    pub(super) fn player_tell(&mut self, player: PlayerRef, line: Text) -> bool {
        let Some(uuid) = self.message_player_uuid(player) else {
            return false;
        };
        self.native_send(uuid, system_chat(&line))
    }
    /// A line over that player's hotbar (the action bar), also inside a
    /// player's hook for the acting player; false when they aren't on.
    pub(super) fn player_action_bar(&mut self, player: PlayerRef, line: Text) -> bool {
        let Some(uuid) = self.message_player_uuid(player) else {
            return false;
        };
        let packet = C::SystemChat(play::SystemChat {
            content: component_nbt(&line.component()),
            overlay: true,
        });
        self.native_send(uuid, packet)
    }
    /// The big title in the middle of that player's screen, as `/title <player> title` sends
    /// it; false when they aren't on.
    pub(super) fn player_title(&mut self, player: PlayerRef, title: Text) -> bool {
        let Some(uuid) = self.message_player_uuid(player) else {
            return false;
        };
        let packet = C::SetTitleText(play::Text {
            text: component_nbt(&title.component()),
        });
        self.native_send(uuid, packet)
    }
    /// The line shown under that player's next title, as `/title <player> subtitle` sends it;
    /// false when they aren't on.
    pub(super) fn player_subtitle(&mut self, player: PlayerRef, subtitle: Text) -> bool {
        let Some(uuid) = self.message_player_uuid(player) else {
            return false;
        };
        let packet = C::SetSubtitleText(play::Text {
            text: component_nbt(&subtitle.component()),
        });
        self.native_send(uuid, packet)
    }
    /// That player's title fade-in, stay and fade-out ticks, as `/title <player> times` sends
    /// them (a negative one keeps that timing on the client); false when they aren't on.
    pub(super) fn player_title_times(
        &mut self,
        player: PlayerRef,
        fade_in: i32,
        stay: i32,
        fade_out: i32,
    ) -> bool {
        let Some(uuid) = self.message_player_uuid(player) else {
            return false;
        };
        let packet = C::SetTitlesAnimation(play::TitlesAnimation {
            fade_in,
            stay,
            fade_out,
        });
        self.native_send(uuid, packet)
    }
    /// Clears that player's title and subtitle, as `/title <player> clear` does, and with
    /// `reset` also their timings, as `/title <player> reset`; false when they aren't on.
    pub(super) fn player_clear_title(&mut self, player: PlayerRef, reset: bool) -> bool {
        let Some(uuid) = self.message_player_uuid(player) else {
            return false;
        };
        self.native_send(uuid, C::ClearTitles(play::Bool1 { value: reset }))
    }
    /// Sends `packet` to that player, also when they are the acting player
    /// (their packets then go after the hook); false when they aren't on.
    pub(super) fn native_send(&mut self, uuid: u128, packet: C) -> bool {
        self.native_send_all(uuid, vec![packet])
    }
    pub(super) fn native_send_all(&mut self, uuid: u128, packets: Vec<C>) -> bool {
        if self.lan_acting_uuid == Some(uuid) && !self.lan_acting_fake {
            self.guest_packets.extend(packets);
            return true;
        }
        let Some(host) = &self.lan else {
            return false;
        };
        let Some(g) = host.hub.packet_recipient(uuid) else {
            if self.away_server_players().any(|p| p.uuid == uuid) {
                for packet in packets {
                    self.queue_for_away(uuid, packet, false);
                }
                return true;
            }
            // A player another region holds: their region sends it at its next tick, after its own packets.
            return self.forward_to_far_player(uuid, move |game| {
                game.native_send_all(uuid, packets);
            });
        };
        // One ordered list, not packet by packet: a protected removal in it
        // holds the whole list for the sound batch, so later packets in the
        // list cannot overtake it on the wire.
        host.hub.send_list_to(g.conn, packets);
        true
    }
    /// Where a mod's sidebar goes that was sent as `send`; `shown` is the number of the last one
    /// of its kind on a record. A player who left this game, also in the tick it was sent in, is
    /// followed with the whole sidebar, not its packets: what their client shows is noted on their
    /// record, and a vanilla client told twice of a new objective ends its connection.
    fn sidebar_way(&self, uuid: u128, send: SidebarSend, shown: fn(&Guest) -> u64) -> SidebarWay {
        let held = self
            .lan
            .as_ref()
            .and_then(|host| host.hub.guests.iter().find(|g| g.uuid == uuid));
        let theirs = |conn: u32| send.conn.is_none_or(|c| c == conn);
        match held {
            Some(g) if theirs(g.conn) && shown(g) < send.number => SidebarWay::Here,
            Some(_) => SidebarWay::Stale,
            None => match self.far_player(uuid) {
                Some(far) if theirs(far.conn) => SidebarWay::Follow,
                Some(_) => SidebarWay::Stale,
                None => SidebarWay::Here,
            },
        }
    }

    /// The next number of the server's sidebars, for the connection that player has now.
    pub(super) fn sidebar_send(&self, uuid: u128) -> SidebarSend {
        let conn = self
            .lan
            .as_ref()
            .and_then(|host| host.hub.guests.iter().find(|g| g.uuid == uuid))
            .map(|g| g.conn)
            .or_else(|| self.far_player(uuid).map(|far| far.conn));
        SidebarSend {
            conn,
            number: self.regions.tasks.next_sidebar(),
        }
    }

    /// Shows `sidebar` on that player's screen, in place of the one shown
    /// before, or takes it away (None). Only their client holds it: the
    /// server's scoreboard, its `/scoreboard` and the other players don't
    /// see it, and it is gone when they leave (a mod sends it again when
    /// they come back). It takes the place of the sidebar the client shows:
    /// slot 1 and, when the player is on a coloured team, that team's slot,
    /// which the client prefers over slot 1. Clearing it gives every slot it
    /// may have emptied (slot 1 and all the team colours', whichever team the
    /// player is on now) back to the objectives the world shows there, and
    /// sends nothing when no personal sidebar is on. False when they aren't on.
    pub(super) fn native_sidebar(&mut self, uuid: u128, sidebar: Option<&NativeSidebar>) -> bool {
        let send = self.sidebar_send(uuid);
        self.native_sidebar_as(uuid, sidebar, send)
    }

    /// [`Self::native_sidebar`], sent as `send`. False also when a later one or another connection
    /// has taken its place.
    pub(super) fn native_sidebar_as(
        &mut self,
        uuid: u128,
        sidebar: Option<&NativeSidebar>,
        send: SidebarSend,
    ) -> bool {
        match self.sidebar_way(uuid, send, |g| g.personal_sidebar_number) {
            SidebarWay::Here => {}
            SidebarWay::Stale => return false,
            SidebarWay::Follow => {
                let sidebar = sidebar.cloned();
                return self.forward_to_far_player(uuid, move |game| {
                    game.native_sidebar_as(uuid, sidebar.as_ref(), send);
                });
            }
        }
        self.load_scoreboard();
        // The slot of the player's team colour (DisplaySlot ids: list 0, sidebar 1, below name 2, then
        // the team colours in the order of the chat colours).
        let found = self
            .lan
            .as_ref()
            .and_then(|host| host.hub.guests.iter().find(|g| g.uuid == uuid))
            .map(|g| {
                (
                    g.conn,
                    g.name.clone(),
                    g.personal_sidebar,
                    g.sent_sidebar_claims_slot,
                )
            });
        let board = &self.score.board;
        let team_slot = found
            .as_ref()
            .and_then(|(_, name, ..)| board.players_team(name))
            .and_then(|team| team.color.as_deref())
            .and_then(|color| {
                let index = horizon_client::text::COLORS
                    .iter()
                    .position(|c| c.1 == color)?;
                Some(3 + index as i32)
            });
        // A player whose record isn't here: a vanilla client ignores the removal of what it hasn't.
        let was_set = found.as_ref().is_none_or(|(_, _, set, _)| *set);
        let one_shot_claims_slot = found.as_ref().is_some_and(|(.., claims_slot)| *claims_slot);
        let slots: Vec<i32> = std::iter::once(1).chain(team_slot).collect();
        let mut packets = Self::sidebar_packets(SIDEBAR_OBJECTIVE, sidebar, was_set, &slots);
        if sidebar.is_none() && was_set {
            // Removing the objective empties every slot that showed it, also the slots of a team the
            // player has left since; the world's own objectives come back in all of them.
            let slots = std::iter::once((1, horizon_client::scoreboard::SLOT_SIDEBAR.to_owned()))
                .chain(
                    horizon_client::text::COLORS
                        .iter()
                        .enumerate()
                        .map(|(index, color)| {
                            (3 + index as i32, format!("sidebar.team.{}", color.1))
                        }),
                );
            for (slot, name) in slots {
                if let Some(world) = board.display_objective(&name) {
                    packets.push(C::SetDisplayObjective(play::SetDisplayObjective {
                        slot,
                        objective: world.name.clone(),
                    }));
                }
            }
            if one_shot_claims_slot {
                packets.push(C::SetDisplayObjective(play::SetDisplayObjective {
                    slot: 1,
                    objective: SENT_SIDEBAR_OBJECTIVE.to_owned(),
                }));
            }
        }
        let sent = self.native_send_all(uuid, packets);
        if sent && let Some((conn, ..)) = found {
            let set = sidebar.is_some();
            if let Some(host) = self.lan.as_mut() {
                host.hub.update_guest(conn, |g| {
                    g.personal_sidebar = set;
                    g.personal_sidebar_number = send.number;
                });
            }
        }
        sent
    }
    /// A one-shot sidebar in that player's slot 1, on an objective of its own
    /// (`SENT_SIDEBAR_OBJECTIVE`): the world's scoreboard may take the slot back
    /// later, and a team's sidebar slot still wins on the client. An installed
    /// personal sidebar (`native_sidebar`) defers the one-shot display write
    /// until cleared, even if the world has already taken slot 1. A world
    /// update to slot 1 after the one-shot send cancels the deferred write.
    /// None removes this objective and restores the world's sidebar if the
    /// one-shot sidebar still owns slot 1. False when they aren't on.
    pub(super) fn native_send_sidebar(
        &mut self,
        uuid: u128,
        sidebar: Option<&NativeSidebar>,
    ) -> bool {
        let send = self.sidebar_send(uuid);
        self.native_send_sidebar_as(uuid, sidebar, send)
    }

    /// [`Self::native_send_sidebar`], sent as `send`, as [`Self::native_sidebar_as`] does.
    pub(super) fn native_send_sidebar_as(
        &mut self,
        uuid: u128,
        sidebar: Option<&NativeSidebar>,
        send: SidebarSend,
    ) -> bool {
        match self.sidebar_way(uuid, send, |g| g.sent_sidebar_number) {
            SidebarWay::Here => {}
            SidebarWay::Stale => return false,
            SidebarWay::Follow => {
                let sidebar = sidebar.cloned();
                return self.forward_to_far_player(uuid, move |game| {
                    game.native_send_sidebar_as(uuid, sidebar.as_ref(), send);
                });
            }
        }
        self.load_scoreboard();
        let found = self
            .lan
            .as_ref()
            .and_then(|host| host.hub.guests.iter().find(|g| g.uuid == uuid))
            .map(|g| {
                (
                    g.conn,
                    g.personal_sidebar,
                    g.sent_sidebar_exists,
                    g.sent_sidebar_claims_slot,
                )
            });
        // As above: with no record here, removed first.
        let (_, managed, existed, claims_slot) = found.unwrap_or((0, false, true, false));
        let slots: &[i32] = if managed { &[] } else { &[1] };
        let mut packets = Self::sidebar_packets(SENT_SIDEBAR_OBJECTIVE, sidebar, existed, slots);
        if sidebar.is_none()
            && claims_slot
            && !managed
            && let Some(world) = self
                .score
                .board
                .display_objective(horizon_client::scoreboard::SLOT_SIDEBAR)
        {
            packets.push(C::SetDisplayObjective(play::SetDisplayObjective {
                slot: 1,
                objective: world.name.clone(),
            }));
        }
        let sent = self.native_send_all(uuid, packets);
        if sent && let Some((conn, ..)) = found {
            let set = sidebar.is_some();
            if let Some(host) = self.lan.as_mut() {
                host.hub.update_guest(conn, |g| {
                    g.sent_sidebar_exists = set;
                    g.sent_sidebar_number = send.number;
                    g.sent_sidebar_claims_slot = set;
                });
            }
        }
        sent
    }

    /// The packets that put `sidebar` on `objective` and show it in `slots`, after
    /// removing the objective when `remove_current` (one is on); None only removes.
    fn sidebar_packets(
        objective: &str,
        sidebar: Option<&NativeSidebar>,
        remove_current: bool,
        slots: &[i32],
    ) -> Vec<C> {
        let objective = objective.to_owned();
        let mut packets = Vec::new();
        // Removed first, so the new one's lines replace all the old ones; only when one is on.
        if remove_current {
            packets.push(C::SetObjective(play::SetObjective {
                name: objective.clone(),
                method: 1,
                display: None,
            }));
        }
        if let Some(sidebar) = sidebar {
            let title = component_nbt(&sidebar.title.component());
            packets.push(C::SetObjective(play::SetObjective {
                name: objective.clone(),
                method: 0,
                display: Some((title, 0, Some(play::NumberFormat::Blank))),
            }));
            // DisplaySlot.SIDEBAR, then the team colour's slot when there is one.
            for &slot in slots {
                packets.push(C::SetDisplayObjective(play::SetDisplayObjective {
                    slot,
                    objective: objective.clone(),
                }));
            }
            let lines = &sidebar.lines[..sidebar.lines.len().min(15)];
            for (i, (left, right)) in lines.iter().enumerate() {
                packets.push(C::SetScore(play::SetScore {
                    // Highest first. The display name shows, not the owner;
                    // an owner starting with '#' is hidden from the sidebar
                    // (ScoreHolder's isHidden), and ':' is in no player's name.
                    owner: format!("horizon:line{i:02}"),
                    objective: objective.clone(),
                    score: (lines.len() - i) as i32,
                    display: Some(component_nbt(&left.component())),
                    number_format: Some(match right {
                        Some(t) => play::NumberFormat::Fixed(component_nbt(&t.component())),
                        None => play::NumberFormat::Blank,
                    }),
                }));
            }
        }
        packets
    }

    /// The lines over and under that player's list of players (Tab):
    /// `ClientboundTabListPacket`, an empty text for none. False when they
    /// aren't on.
    pub(super) fn player_tab_list(
        &mut self,
        player: PlayerRef,
        header: &Text,
        footer: &Text,
    ) -> bool {
        let Some(uuid) = self.message_player_uuid(player) else {
            return false;
        };
        let packet = C::TabList(play::TabList {
            header: component_nbt(&header.component()),
            footer: component_nbt(&footer.component()),
        });
        self.native_send(uuid, packet)
    }
    /// The server's tick rate (20 unless `/tick rate` changed it) and the
    /// milliseconds its ticks took on average lately, as `/tick query`
    /// reports them. The ticks a second it keeps up is the rate, or
    /// 1000 / milliseconds when that is lower.
    pub(super) fn tick_stats(&self) -> (f32, f64) {
        (
            self.clock.rate(),
            self.clock.average_nanos() as f64 / 1_000_000.0,
        )
    }
    /// A mod's `set_tick_rate`: `apply_tick_rate`, refused inside the `server_tick_rate_changed`
    /// hook so a listener can't fire it again without end.
    pub(in crate::game) fn set_tick_rate(&mut self, rate: f32) -> bool {
        !LevelControl::TickRate.is_heard() && self.apply_tick_rate(rate)
    }
    /// `/tick rate`'s `ServerTickRateManager.setTickRate`, then `MinecraftServer.onTickRateChanged`
    /// (the hook, and the autosave wait shortened). False for a rate outside 1 to 10000 and
    /// on a client, which follows its server's rate. The command runs it from a listener too,
    /// as vanilla does.
    pub(in crate::game) fn apply_tick_rate(&mut self, rate: f32) -> bool {
        if !self.is_logical_server() || !(1.0..=10_000.0).contains(&rate) {
            return false;
        }
        self.clock.set_rate(rate);
        self.on_tick_rate_changed();
        true
    }
    /// Whether that player counts for `players_sleeping_percentage`: an
    /// ignored player who isn't in bed is left out of the players the night
    /// needs asleep, as a spectator is (an away-from-keyboard mod). Kept
    /// until a mod sets it back or the server stops, also if they leave and
    /// come back. False when the server list is unavailable, the handle is
    /// stale or the player isn't online.
    pub(super) fn player_set_sleep_ignored(&mut self, player: PlayerRef, ignored: bool) -> bool {
        let Some(uuid) = self.sleep_list_uuid(player) else {
            return false;
        };
        let Some(host) = &mut self.lan else {
            return false;
        };
        if ignored {
            host.sleep_ignored.insert(uuid);
        } else {
            host.sleep_ignored.remove(&uuid);
        }
        true
    }
    /// The UUID of a player the server list holds, whom the sleep count can
    /// leave out: None when the list is unavailable, the handle is stale or
    /// the player isn't online.
    fn sleep_list_uuid(&self, player: PlayerRef) -> Option<u128> {
        let uuid = self.message_player_uuid(player)?;
        self.lan
            .as_ref()?
            .hub
            .online_players()
            .any(|g| g.uuid == uuid)
            .then_some(uuid)
    }
    /// Whether `player_set_sleep_ignored` left the player out of the sleep
    /// count. None as the write's false.
    pub(super) fn player_sleep_ignored(&self, player: PlayerRef) -> Option<bool> {
        let uuid = self.sleep_list_uuid(player)?;
        Some(self.lan.as_ref()?.sleep_ignored.contains(&uuid))
    }
    /// Whether `SleepStatus.update` counts the player: not a spectator, not a
    /// fake, and not an ignored player who is out of bed (`sleep_counts`'s
    /// own rule). None for a stale or unavailable player.
    pub(super) fn player_counts_for_sleep(&self, player: PlayerRef) -> Option<bool> {
        let ignored = |game: &Self| {
            game.lan
                .as_ref()
                .is_some_and(|host| host.sleep_ignored.contains(&player.uuid()))
        };
        Some(match self.player_handle_read(player)? {
            // The player in place: the host's own, or a guest in their turn.
            PlayerRead::Acting { .. } => {
                !self.lan_acting_fake
                    && !self.spectator()
                    && (self.sleeping.is_some() || !ignored(self))
            }
            PlayerRead::Guest(guest) => self.guest_counts_for_sleep(guest),
        })
    }
    /// `Player.getSleepTimer`: the ticks in bed (`sleepCounter`), in the
    /// record of a guest or in place for the acting player. None for a
    /// stale or unavailable player.
    pub(super) fn player_sleep_timer(&self, player: PlayerRef) -> Option<u32> {
        Some(match self.player_handle_read(player)? {
            PlayerRead::Acting { .. } => self.sleep_timer,
            PlayerRead::Guest(guest) => guest.sleep_timer,
        })
    }
    /// Sets `Player.sleepCounter` to `ticks`, 0 to 109 (what `tick_sleep_timer`
    /// reaches), through the sleep writes' guard: false for a fake player,
    /// a guest in another level and a stale player.
    pub(super) fn player_set_sleep_timer(&mut self, player: PlayerRef, ticks: u32) -> bool {
        if ticks > super::MAX_SLEEP_TIMER || self.player_handle_read(player).is_none() {
            return false;
        }
        let Some(target) = self.native_entity_target(player.entity()) else {
            return false;
        };
        self.native_player_sleep_write(target, |game| {
            game.sleep_timer = ticks;
            true
        })
    }
    /// `ServerPlayer.isTextFilteringEnabled`: what the client's
    /// `ClientInformation` said, false for the player running the server and
    /// for an acting player with no connection. None for a stale or
    /// unavailable player.
    pub(crate) fn player_text_filtering(&self, player: PlayerRef) -> Option<bool> {
        if let Some(guest) = self.online_player_record(player) {
            return Some(guest.info.text_filtering);
        }
        (self.native_acting_player() == Some(player)).then_some(false)
    }
    pub(super) fn player_locale(&self, player: PlayerRef) -> Option<String> {
        Some(self.online_player_record(player)?.info.language.clone())
    }
    /// `ServerPlayer.getRespawnConfig`: the player's respawn point as the
    /// game keeps it (the guest's record, or the acting player's in place),
    /// `Some(None)` when they have none. None for a stale or unavailable
    /// player, or a dimension key the API can't name.
    pub(super) fn player_respawn_config(
        &self,
        player: PlayerRef,
    ) -> Option<Option<PlayerRespawnConfig>> {
        let saved = match self.player_handle_read(player)? {
            PlayerRead::Acting { .. } => self.respawn_config.map(|c| c.saved()),
            PlayerRead::Guest(guest) => guest.respawn_elsewhere.clone(),
        };
        let Some((dimension, [x, y, z], yaw, _pitch, forced)) = saved else {
            return Some(None);
        };
        Some(Some(PlayerRespawnConfig {
            position: GlobalPos::new(Identifier::parse(&dimension).ok()?, BlockPos::new(x, y, z)),
            yaw,
            forced,
        }))
    }
    /// `ServerPlayer.setRespawnPosition`, as `/spawnpoint` sets it (the
    /// same `set_respawn_point`): `config`, or none for None. False for a
    /// stale, unavailable or dead player, a dimension the game doesn't
    /// have, a yaw that isn't finite and a change a mod canceled.
    pub(super) fn player_set_respawn_config(
        &mut self,
        player: PlayerRef,
        config: Option<PlayerRespawnConfig>,
    ) -> bool {
        let stored = match config {
            Some(config) => {
                let dimension = config.position.dimension().to_string();
                if !config.yaw.is_finite() || !Dim::exists(&dimension) {
                    return false;
                }
                let at = config.position.pos();
                Some(RespawnConfig::wrapped(
                    Dim::from_id(&dimension),
                    [at.x, at.y, at.z],
                    config.yaw,
                    config.forced,
                ))
            }
            None => None,
        };
        let mut set = false;
        self.native_as_player_handle(player, |game| set = game.set_respawn_point(stored)) && set
    }
    /// Hides that player (a vanish) from the players below permission
    /// `level`, or shows them again (None): from the next tick those players
    /// lose them from the Tab list and the world (their client stops
    /// tracking the player, as it does a spectator), and don't read their
    /// joining or leaving; players of `level` or more still see them, and
    /// a player made an operator meanwhile sees them again. Kept by UUID, even
    /// after this handle disconnects (the player rejoins hidden), until a mod sets it again
    /// or the server stops. Works inside a player's hook too; false for a stale
    /// world epoch and on a client.
    pub(super) fn player_hide(&mut self, player: PlayerRef, level: Option<u8>) -> bool {
        if self.native_lifecycle.epoch() != Some(player.entity().epoch()) {
            return false;
        }
        let uuid = player.uuid();
        let Some(host) = &mut self.lan else {
            return false;
        };
        // Pull any cross-region node hide first so replacing it refreshes local sight too.
        let synced = host.hub.sync_shared_names();
        let had_node =
            host.hub.take_node_sight_dirty() | synced | host.hub.node_hidden.contains_key(&uuid);
        // Every hub of the server takes it (with regions on, the other regions at their next tick).
        // A level replaces any hide by a permission node (`player_hide_node`).
        host.hub.set_hidden(uuid, level);
        self.node_hidden.clone_from(&host.hub.node_hidden);
        if had_node {
            self.refresh_node_sight();
        }
        true
    }
    /// Shows `nickname` in place of that player's name in chat (their
    /// messages, `/me`, `/msg`) and in the Tab list; None shows their name
    /// again. Hovering the shown name gives the real one, which stays in the
    /// log, commands, selectors and the server's events. Kept until a mod
    /// sets it again or the server stops (also if they leave and come back).
    /// Plain text: the mod checks it (its words, its length,
    /// other players' names). False when the server list is unavailable,
    /// the handle is stale or the player isn't online.
    pub(super) fn player_set_nickname(
        &mut self,
        player: PlayerRef,
        nickname: Option<&str>,
    ) -> bool {
        let Some(uuid) = self.message_player_uuid(player) else {
            return false;
        };
        let Some(host) = &mut self.lan else {
            return false;
        };
        if !host.hub.online_players().any(|g| g.uuid == uuid) && host.hub.far_player(uuid).is_none()
        {
            return false;
        }
        host.hub.set_nickname(uuid, nickname.map(str::to_owned));
        true
    }
    /// Whether the server's word list (`server.toml` `[chat_filter]`) lets `text` through: true
    /// without one, None inside a player's hook. Only this call asks it: chat is the chat-guard
    /// mod's to filter.
    pub(super) fn native_text_allowed(&self, text: &str) -> Option<bool> {
        let host = self.lan.as_ref()?;
        Some(!host.hub.chat_filter_matches(text))
    }
    /// A system line in every player's chat and the server's log.
    pub(super) fn native_broadcast(&self, mut line: Text) {
        let mut cancel = false;
        self.native_broadcast_message(&mut line, &mut cancel);
        if cancel {
            return;
        }
        let plain = line.plain();
        if self.is_dedicated_server() {
            super::dedicated::log("INFO", &plain);
        } else {
            log::info!("{plain}");
        }
        let Some(host) = &self.lan else {
            return;
        };
        let packet = system_chat(&line);
        host.hub.broadcast_system_all(&packet);
    }
    /// Posts a line to the dedicated server's event stream (`GET /api/v1/events`)
    /// as an `announce` event, which horizon-server's Discord bridge relays when
    /// `[discord] events` lists `announce`: `name` and `uuid` say who it is
    /// about (empty and 0 for no one), `message` is the line (`§` codes colour it).
    /// Only on a dedicated server; false elsewhere and for an empty message.
    pub(super) fn native_server_event(&self, name: &str, uuid: u128, message: &str) -> bool {
        if !self.is_dedicated_server() || message.trim().is_empty() {
            return false;
        }
        super::dedicated::events::record("announce", name, uuid, json!({ "message": message }));
        true
    }
    /// A command's success feedback, routed to its originating source using
    /// vanilla's silence, send-command-feedback and block/cart track-output rules.
    pub(super) fn native_feedback(&mut self, line: Text) {
        self.send_success(line, false);
    }
    /// A command's success feedback, routed to its originating source and broadcast
    /// to other operators and the server log (`CommandSourceStack.sendSuccess(..., true)`).
    pub(super) fn native_feedback_broadcast(&mut self, line: Text) {
        self.send_success(line, true);
    }
    /// A command's failure line (`CommandSourceStack.sendFailure`), routed to its
    /// originating source using vanilla's silence and block/cart track-output rules,
    /// independent of `send_command_feedback`.
    pub(super) fn native_failure(&mut self, line: Text) {
        let source = self.command_source.unwrap_or_else(|| self.player_source());
        if source.silent {
            return;
        }
        self.with_source(
            super::commands::execute::Source {
                dimension: source.origin_dimension,
                ..source
            },
            |game| game.command_failure(line),
        );
    }
    /// The player whose action or command a hook hears, as their state is
    /// swapped in (`native_run_mod_command`, `native_right_click_block`,
    /// `native_use_on`, `native_break_block`...): None outside such a
    /// hook.
    pub(super) fn native_acting_player(&self) -> Option<PlayerRef> {
        self.player.as_ref()?;
        self.lan_acting_name.as_ref()?;
        self.lan_acting_permission?;
        Some(mod_api::__private::game::player_ref(
            mod_api::EntityRef::new(self.native_lifecycle.epoch()?, self.native_acting_entity()),
            self.lan_acting_uuid?,
        ))
    }
    /// Runs `line` (no slash) as the server's console does: permission
    /// level 4, from the overworld's spawn, with no output. A teleport to
    /// another level (`execute in minecraft:the_nether run tp Alex 0 70 0`)
    /// happens at the next tick's start, as the console's. Whether it ran
    /// without failing. During a guest's turn, live players (including the
    /// acting player) are reachable; displaced outer players are excluded
    /// from name, UUID and selector resolution on this path only.
    pub(super) fn native_run_command(&mut self, line: &str) -> bool {
        self.run_console_command(line, false).0
    }
    /// The one path `native_run_command` and `native_run_command_with_output` run a line
    /// by: the console's source from the overworld's spawn, the native command filter on,
    /// and the running command's own chat capture, so a call inside another capture leaves
    /// the outer one as it was. With `capture`, the source is not silent and the feedback
    /// comes back as the second value.
    pub(super) fn run_console_command(
        &mut self,
        line: &str,
        capture: bool,
    ) -> (bool, Vec<horizon_client::text::Text>) {
        if self.lan.is_none() {
            return (false, Vec::new());
        }
        let base = self.server_source();
        let server = execute::Source {
            dimension: Dim::Overworld,
            silent: base.silent && !capture,
            ..base
        };
        let outer = self.command_source.replace(server);
        let outer_remote = self.regions.remote_source.take();
        let filter = std::mem::replace(&mut self.native_command_filter, true);
        let outer_capture = capture.then(|| self.chat_capture.replace(Vec::new()));
        // With regions on, a command whose targets another region holds is sent there (region_scatter.rs) and
        // runs at its next tick: it ran, though it found nothing here. What it tells there is not captured.
        let outer_scatter = self.take_scattered();
        let outer_routed = std::mem::take(&mut self.regions.routed_away);
        let result = self.as_console(|game| {
            std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| game.run_command(line)))
        });
        let sent = !self.take_scattered().is_empty() || self.regions.routed_away;
        self.regions.scatter_rx = outer_scatter;
        self.regions.routed_away = outer_routed;
        let result = result.map(|ran| ran || sent);
        let lines = match outer_capture {
            Some(outer_capture) => {
                std::mem::replace(&mut self.chat_capture, outer_capture).unwrap_or_default()
            }
            None => Vec::new(),
        };
        self.native_command_filter = filter;
        self.regions.remote_source = outer_remote;
        self.command_source = outer;
        (
            result.unwrap_or_else(|panic| std::panic::resume_unwind(panic)),
            lines,
        )
    }
    /// The open world's folder (`world/`, beside its `level.dat`): a server
    /// mod keeps its data in a folder of its own there, so the world's
    /// backups carry it. None when no world is open.
    ///
    /// Not on wasm: a path in the game's file system, which a wasm mod has none of; a wasm mod
    /// keeps world data in level attachments.
    pub(super) fn world_dir(&self) -> Option<PathBuf> {
        (!self.world_root.as_os_str().is_empty()).then(|| self.world_root.clone())
    }

    /// The `dimensions` of the open world's settings, as `resolve_world_gen_snapshot` read them
    /// when it opened: a mod's own fields included. None on a client.
    pub(super) fn world_gen_dimensions(&self) -> Option<mod_api::Compound> {
        if !self.is_logical_server() {
            return None;
        }
        match self.level.world_gen_settings.as_ref()?.get("dimensions")? {
            horizon_core::nbt::Tag::Compound(dimensions) => Some(dimensions.clone()),
            _ => None,
        }
    }
}

/// The box `min`..`max` with each axis's pair in order, as vanilla's `AABB` takes it;
/// None when a bound is not finite (NaN or infinite).
fn ordered_box(min: [f64; 3], max: [f64; 3]) -> Option<([f64; 3], [f64; 3])> {
    if !min.iter().chain(&max).all(|v| v.is_finite()) {
        return None;
    }
    Some((
        std::array::from_fn(|i| min[i].min(max[i])),
        std::array::from_fn(|i| min[i].max(max[i])),
    ))
}

/// Test each orb's effective box against the same ordered query box.
fn orb_meets(min: [f64; 3], max: [f64; 3]) -> impl Fn(horizon_core::geometry::Aabb) -> bool {
    use horizon_core::geometry::{Aabb, Vec3};
    let area = Aabb::new(
        Vec3::new(min[0], min[1], min[2]),
        Vec3::new(max[0], max[1], max[2]),
    );
    move |bounds| bounds.intersects(area)
}

/// Experience for server mods.
#[allow(dead_code)]
impl Game<'_> {
    /// The experience orbs of the server level `dimension` whose box meets
    /// the box `min`..`max`, in the level's order: what a mod reads before it
    /// cancels an orb in `native_entity_join_level`, to give its points with
    /// `PlayerRef::give_experience_points`. Empty for a level not in place, on a
    /// client of a server and for a bound that is not finite (NaN or infinite); a
    /// minimum above its maximum is the same box with the two swapped (`AABB`).
    pub(super) fn experience_orbs(
        &self,
        dimension: &str,
        min: [f64; 3],
        max: [f64; 3],
    ) -> Vec<mod_api::ExperienceOrb> {
        let Some((min, max)) = ordered_box(min, max) else {
            return Vec::new();
        };
        if (self.serving.is_none() && self.options.dedicated.is_none())
            || dimension != self.dim.id()
        {
            return Vec::new();
        }
        let meets = orb_meets(min, max);
        self.orbs
            .iter()
            .filter(|o| o.count > 0 && meets(o.bounds()))
            .map(|o| mod_api::ExperienceOrb {
                id: o.id,
                position: [o.position.x, o.position.y, o.position.z],
                value: o.value,
                count: o.count,
            })
            .collect()
    }
    /// Writes the experience orb `id`'s `value` (the points a pickup gives), `count`
    /// (orbs merged into it, each worth `value`) and `age` (ticks lived; an orb
    /// despawns at 6000); a `None` is left as it is.
    /// False, and nothing written, for an orb not in the server level `dimension`, a
    /// `count` of 0 or above `i32::MAX`, a `value` outside -32768..=32767 (a save keeps
    /// `Value` as a short and `Count` as an int, so a write it accepts reloads
    /// unchanged), and on a client of a server. In `experience_orb_merge`, a write to
    /// `into` is the merged orb.
    pub(super) fn set_experience_orb(
        &mut self,
        dimension: &str,
        id: u32,
        value: Option<i32>,
        count: Option<u32>,
        age: Option<u32>,
    ) -> bool {
        if (self.serving.is_none() && self.options.dedicated.is_none())
            || dimension != self.dim.id()
            || count == Some(0)
            || count.is_some_and(|c| c > crate::orb_limits::MAX_COUNT)
            || value.is_some_and(|v| !crate::orb_limits::value_fits(v))
        {
            return false;
        }
        let Some(orb) = self.orbs.iter_mut().find(|o| o.id == id) else {
            return false;
        };
        orb.value = value.unwrap_or(orb.value);
        orb.count = count.unwrap_or(orb.count);
        if let Some(age) = age {
            // Keep an expired unsigned age expired even if a save or /data
            // reload narrows it to a signed short before the next tick.
            orb.age = age.min(i16::MAX as u32) as i32;
        }
        true
    }
    pub(super) fn native_as_player_handle(
        &mut self,
        player: PlayerRef,
        f: impl FnOnce(&mut Self),
    ) -> bool {
        self.native_as_player_handle_with(player, false, f)
    }

    /// `native_as_player_handle`, which with `allow_dead` also runs for a dead player (a grave
    /// takes what a keep-inventory death left them).
    pub(super) fn native_as_player_handle_with(
        &mut self,
        player: PlayerRef,
        allow_dead: bool,
        f: impl FnOnce(&mut Self),
    ) -> bool {
        let Some(read) = self.player_handle_read(player) else {
            return false;
        };
        let conn = match read {
            PlayerRead::Acting { .. } => None,
            PlayerRead::Guest(g) if allow_dead || !g.dead => Some(g.conn),
            PlayerRead::Guest(_) => return false,
        };
        let Some(conn) = conn else {
            if self
                .player
                .as_ref()
                .is_none_or(|p| !allow_dead && p.health.health() <= 0.0)
            {
                return false;
            }
            f(self);
            return true;
        };
        self.as_guest_in_own_level(conn, f).is_some()
    }

    /// Runs `f` with the player `uuid`'s state in place: theirs already when
    /// they are the acting player (the host, or a guest swapped in), else a
    /// guest's in their current level, including within another guest's turn.
    /// False when it didn't run: no such player here, or dead.
    pub(super) fn native_as_player(&mut self, uuid: u128, f: impl FnOnce(&mut Self)) -> bool {
        self.native_as_player_with(uuid, false, f)
    }

    /// `native_as_player` for a restore: a dead player's journaled inventory goes back too
    /// (a take from a dead player inside a transaction journals through `slot_set`).
    pub(super) fn native_as_player_allowing_dead(
        &mut self,
        uuid: u128,
        f: impl FnOnce(&mut Self),
    ) -> bool {
        self.native_as_player_with(uuid, true, f)
    }

    fn native_as_player_with(
        &mut self,
        uuid: u128,
        allow_dead: bool,
        f: impl FnOnce(&mut Self),
    ) -> bool {
        // A server's player is in place for their own turn only. Outside it (a payload handler,
        // a server tick) they are their guest record, the single-player owner as well, whose
        // UUID is `native_acting_id`'s fallback all the same (`player_lookup`'s order).
        if self.lan_acting_uuid != Some(uuid)
            && let Some((conn, dead)) = self.lan.as_ref().and_then(|host| {
                let guest = host.hub.holder_guest_any_level(uuid, self.dim.id())?;
                Some((guest.conn, guest.dead))
            })
        {
            return (allow_dead || !dead) && self.as_guest_in_own_level(conn, f).is_some();
        }
        if uuid == self.native_acting_id() {
            if self
                .player
                .as_ref()
                .is_none_or(|p| !allow_dead && p.health.health() <= 0.0)
            {
                return false;
            }
            f(self);
            return true;
        }
        false
    }
}

pub(super) fn system_chat(line: &Text) -> C {
    C::SystemChat(play::SystemChat {
        content: component_nbt(&line.component()),
        overlay: false,
    })
}

/// Where the game calls the server hook points.
impl Game<'_> {
    /// A mod changed the commands it registers (`native_register_commands`):
    /// at the start of the next server tick every mod is asked again, the
    /// commands players may run are rebuilt, and every player on the server is
    /// sent their tree again, after `native_player_commands_sent`. Nothing
    /// happens where no world is open to players, and nothing for a server
    /// whose mods never call it. API @API:refresh_commands@.
    pub(super) fn native_refresh_commands(&mut self) {
        self.native_commands.refresh = true;
    }

    /// Asks the mods what root commands each player's tree keeps
    /// (`native_player_commands_sent`) and stores the answer in the hub,
    /// which sends the trees without what the mods took out: for `only`, or
    /// for every placed player.
    pub(super) fn native_filter_commands(&mut self, only: Option<u32>) {
        // `player_commands_sent` can call `player_resend_command_tree`, which comes back here:
        // asked again meanwhile, the running pass is the one that answers and sends.
        if std::mem::replace(&mut self.native_commands.filtering, true) {
            log::warn!(
                "Horizon: player_commands_sent resent a command tree while it was asked; the running pass sends it"
            );
            return;
        }
        // A mod's panic unwinds through here: the flag must not stay set for later passes.
        let passed = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            self.filter_commands_pass(only);
        }));
        self.native_commands.filtering = false;
        if let Err(payload) = passed {
            std::panic::resume_unwind(payload);
        }
        // A resend a listener asked for meanwhile is done now.
        self.run_deferred_tree_resends();
    }

    fn filter_commands_pass(&mut self, only: Option<u32>) {
        let Some(host) = self.lan.as_ref() else {
            return;
        };
        let players: Vec<(u32, u128, String)> = host
            .hub
            .guests
            .iter()
            .filter(|g| only.map_or(g.placed, |conn| g.conn == conn))
            .map(|g| (g.conn, g.uuid, g.name.clone()))
            .collect();
        for (conn, uuid, name) in players {
            let hidden_paths = self.node_hidden_paths(uuid);
            let Some(host) = self.lan.as_ref() else {
                return;
            };
            let names = host.hub.command_names(conn);
            let mut kept = names.clone();
            let placed = host.hub.guest(conn).is_some_and(|g| g.placed);
            if !placed {
                // A joining player has no world yet: nothing can be told them.
                self.native_player_commands_sent(uuid, &name, &mut kept);
            } else if self.lan_acting == Some(conn) {
                self.native_player_commands_sent(uuid, &name, &mut kept);
            } else {
                self.as_guest(conn, |g| {
                    g.native_player_commands_sent(uuid, &name, &mut kept);
                });
            }
            if let Some(host) = self.lan.as_mut() {
                let _ = host.hub.update_guest(conn, |g| {
                    g.hidden_commands = names.into_iter().filter(|n| !kept.contains(n)).collect();
                    g.hidden_command_paths = hidden_paths;
                });
            }
        }
    }

    /// Asks the permission nodes again for the connection `conn` and stores what they refuse, so the
    /// next tree it is sent (a dimension change, a respawn) does not reuse an earlier decision.
    pub(super) fn native_refresh_node_paths(&mut self, conn: u32) {
        let Some(uuid) = self
            .lan
            .as_ref()
            .and_then(|host| host.hub.guest(conn))
            .map(|g| g.uuid)
        else {
            return;
        };
        // A resend the handler asks for runs once the paths are stored (`publishing`).
        self.publishing(|game| {
            let hidden_paths = game.node_hidden_paths(uuid);
            if let Some(host) = game.lan.as_mut() {
                let _ = host
                    .hub
                    .update_guest(conn, |g| g.hidden_command_paths = hidden_paths);
            }
        });
    }

    /// Whether players' command trees wait for their permission nodes, asked with the player
    /// placed (`send_tree_with_fresh_nodes`, which also decides the node-hidden players they
    /// see): only while a node gates a mod command path or hides a player. Otherwise the hub
    /// sends the tree where vanilla does.
    pub(super) fn defers_command_tree(&self) -> bool {
        self.lan
            .as_ref()
            .is_some_and(|host| !host.hub.node_hidden.is_empty())
            || self
                .native_commands
                .registered
                .as_ref()
                .is_some_and(|registered| !registered.gate.is_empty())
    }

    /// Sends the guest on connection `conn` its command tree with the permission nodes asked
    /// again first, for a tree a join (`Hub::place_new_player_with`), `Hub::change_level_with`
    /// or `Hub::respawn_with` left out while the tree is deferred (`defers_command_tree`):
    /// the nodes see the player placed, in its new level. The guest is looked up again after
    /// the nodes answered, since a handler may change the guest list (a fake player removed).
    /// One publication (`publishing`): a resend a handler asks for while the nodes are asked waits
    /// until this tree is sent.
    pub(super) fn send_tree_with_fresh_nodes(&mut self, conn: u32) {
        self.publishing(|game| {
            if let Some(uuid) = game
                .lan
                .as_ref()
                .and_then(|host| host.hub.guest(conn))
                .map(|g| g.uuid)
            {
                game.forget_node_answers(Some(uuid));
            }
            game.native_refresh_node_paths(conn);
            // A newcomer, or a player in a new level, sees the node-hidden players its answers
            // allow.
            game.refresh_node_sight();
            if let Some(host) = game.lan.as_ref()
                && let Some(i) = host.hub.guests.iter().position(|g| g.conn == conn)
            {
                host.hub.send_commands(i);
            }
        });
    }

    /// After `Hub::place_new_player_with` left a join's tree out (`deferred`, as
    /// `defers_command_tree` was): the nodes are asked now that the player is placed and
    /// `host.player` finds it, then the tree is sent. A held arrival is not placed yet: it gets
    /// its tree once `confirm_arrival` places it (`send_held_initial_tree`).
    pub(super) fn send_or_hold_initial_tree(&mut self, conn: u32, deferred: bool) {
        if !deferred {
            return;
        }
        let placed = self
            .lan
            .as_ref()
            .and_then(|host| host.hub.guest(conn))
            .is_some_and(|g| g.placed);
        if placed {
            self.send_tree_with_fresh_nodes(conn);
        } else if !self.native_commands.held_trees.contains(&conn) {
            self.native_commands.held_trees.push(conn);
        }
    }

    /// A held arrival on connection `conn` was placed (`confirm_arrival`): the tree its placement
    /// left out is sent, even when no gate is left by now, since nothing else sends a tree to a
    /// player not yet placed; so is it while the tree is deferred. The nodes are asked while the
    /// player can be found.
    pub(super) fn send_held_initial_tree(&mut self, conn: u32) {
        let held = &mut self.native_commands.held_trees;
        let left_out = held.contains(&conn);
        held.retain(|&other| other != conn);
        if left_out || self.defers_command_tree() {
            self.send_tree_with_fresh_nodes(conn);
        }
    }

    /// The gated command paths a permission node refuses this player (empty before a handler is
    /// selected): their tree leaves them out. The answers the game keeps for the player
    /// are used; a node it has no answer for is asked once (`kept_node_answer`).
    fn node_hidden_paths(&mut self, uuid: u128) -> Vec<Vec<String>> {
        let Some(registered) = self.native_commands.registered.as_ref() else {
            return Vec::new();
        };
        if registered.gate.is_empty() {
            return Vec::new();
        }
        let gate = registered.gate.clone();
        gate.denied_for(&mut permission_gate::KeptGameNodes(self), uuid)
    }

    /// Whether a gated command path refuses the run. A player's node is asked afresh; an error
    /// refuses. A source with no player runs it at the usage's level (`permission_gate::refuses`).
    fn native_gate_refuses(&mut self, path: &[String], origin: &mod_api::CommandSource) -> bool {
        let Some((node, level)) = self
            .native_commands
            .registered
            .as_ref()
            .and_then(|registered| registered.gate.node(path))
            .map(|(node, level)| (node.clone(), level))
        else {
            return false;
        };
        permission_gate::refuses(&mut permission_gate::GameNodes(self), &node, level, origin)
    }

    /// `Hub::resend_commands` with the mods' say on each tree.
    pub(super) fn resend_commands_filtered(&mut self) {
        let Some(host) = self.lan.as_mut() else {
            return;
        };
        host.hub.refresh_permissions();
        // A level changed: every kept node answer may have too.
        self.forget_node_answers(None);
        self.native_filter_commands(None);
        self.refresh_node_sight();
        if let Some(host) = self.lan.as_mut() {
            host.hub.resend_commands();
        }
    }

    /// The dispatcher names of a parsed command (`Context::nodes`) when a permission node gates
    /// them; None for an ungated path, and without naming it while nothing is gated.
    fn native_gated_path<R>(&self, parsed: &[(usize, R)]) -> Option<Vec<String>> {
        let gate = &self.native_commands.registered.as_ref()?.gate;
        if gate.is_empty() {
            return None;
        }
        let path = permission_gate::path_names(&self.ui.dispatcher.0, parsed);
        gate.node(&path).is_some().then_some(path)
    }

    /// The source a gated path's node is asked about: the player behind the command when there
    /// is one (`origin_player`: they typed it, or it runs in a function or an advancement reward
    /// of theirs), else the command's own origin (`native_command_origin`): a function no player
    /// runs, a command block, a minecart or the console, which run at the usage's level. The mod
    /// still hears the command's own origin.
    fn native_gate_subject(
        &mut self,
        permission: u8,
    ) -> super::commands::R<mod_api::CommandSource> {
        let source = self.command_source.unwrap_or_else(|| self.player_source());
        if !source.origin_player {
            return self.native_command_origin(permission);
        }
        let player = self
            .native_acting_player()
            .ok_or_else(|| super::commands::err("argument.entity.notfound.player", &[]))?;
        Ok(mod_api::CommandSource::Player {
            player,
            permission: mod_api::PermissionLevel::from_level(i32::from(permission)),
        })
    }

    /// Whether the acting player's `line` is kept from the raw listeners. Where a node refuses the
    /// player a gated path under the line's root (`NativeCommandState::root`), only a line that
    /// runs goes raw: the dispatcher's parse of the whole line is a complete usage whose path the
    /// player is not refused. Any other line goes to the run, which answers it, so a raw listener
    /// never sees words it could take as a refused path. A player refused nothing under the root
    /// keeps the raw route for every line. Each node is asked once per line, so a handler's first
    /// answer decides: a complete usage asks only its own node (none for an ungated one), and only
    /// a line that doesn't run asks every node under the root.
    fn native_line_refused(&mut self, line: &str, permission: u8) -> bool {
        let Some(registered) = self.native_commands.registered.as_ref() else {
            return false;
        };
        let nodes = registered.gate.nodes_under(NativeCommandState::root(line));
        if nodes.is_empty() {
            return false;
        }
        let Some(player) = self.native_acting_player() else {
            return false;
        };
        let origin = mod_api::CommandSource::Player {
            player,
            permission: mod_api::PermissionLevel::from_level(i32::from(permission)),
        };
        let dispatcher = &self.ui.dispatcher.0;
        let parsed = dispatcher.parse(line, &self.ui.registries);
        if let Ok((context, _)) = parsed.executable() {
            let path = permission_gate::path_names(dispatcher, &context.nodes);
            return self.native_gate_refuses(&path, &origin);
        }
        nodes.iter().any(|node| {
            permission_gate::refuses(&mut permission_gate::GameNodes(self), node, 0, &origin)
        })
    }

    /// Resolve the source once at the command boundary, retaining its output origin.
    pub(super) fn native_command_origin(
        &mut self,
        permission: u8,
    ) -> super::commands::R<mod_api::CommandSource> {
        use super::commands::err;
        use mod_api::CommandSource;
        let permission = mod_api::PermissionLevel::from_level(i32::from(permission));
        let source = self.command_source.unwrap_or_else(|| self.player_source());
        let origin = if let Some(id) = self.exec.functions.last() {
            CommandSource::Function {
                id: mod_api::Identifier::parse(id).map_err(|_| err("command.failed", &[]))?,
                permission,
            }
        } else if let Some((x, y, z)) = source.block {
            CommandSource::CommandBlock {
                position: [x, y, z],
                level: source.origin_dimension.key(),
                permission,
            }
        } else if let Some(id) = source.cart {
            let entity = self
                .with_source(
                    super::commands::execute::Source {
                        dimension: source.origin_dimension,
                        ..source
                    },
                    |game| game.entity(id),
                )
                .ok_or_else(|| err("argument.entity.notfound.entity", &[]))?;
            CommandSource::CommandBlockMinecart { entity, permission }
        } else if source.origin_player {
            let player = self
                .native_acting_player()
                .ok_or_else(|| err("argument.entity.notfound.player", &[]))?;
            CommandSource::Player { player, permission }
        } else {
            CommandSource::Console { permission }
        };
        Ok(origin)
    }

    /// The shared command-node executor, also reached by functions and `execute`.
    pub(super) fn run_native_command(&mut self, context: Context) -> super::commands::R<i32> {
        use super::commands::err;
        // A refused gated path answers as an unknown command, as its tree leaves it out. It is
        // asked before the arguments resolve, so a refused player never sees an argument error.
        if let Some(path) = self.native_gated_path(&context.nodes) {
            let subject = self.native_gate_subject(self.ui.registries.permission)?;
            if self.native_gate_refuses(&path, &subject) {
                return Err(err("command.unknown.command", &[]));
            }
        }
        let start = context.range.0;
        let raw = self
            .exec
            .native_command_input
            .as_deref()
            .and_then(|input| input.get(start..))
            .map(str::to_owned);
        // Merged roots bypass raw guest dispatch so vanilla siblings stay vanilla.
        // Offer only the parsed mod leaf, after the permission checks above.
        if start == 0
            && let Some(line) = raw.as_deref()
            && self.native_commands.level(line).is_none()
            && self.run_registered_player_command(line, self.ui.registries.permission)
        {
            return Ok(1);
        }
        let command = self.resolve_native_command(context)?;
        let origin = self.native_command_origin(self.ui.registries.permission)?;
        let mut ran = false;
        let outer = std::mem::replace(&mut self.exec.native_command_raw, raw);
        let outer_failure = std::mem::take(&mut self.exec.native_command_failure);
        // A vanilla root a mod took over runs in that mod only.
        let owner = command
            .literals
            .first()
            .and_then(|root| self.native_commands.taken(root));
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            mod_api::__private::with_run_owner(owner, || {
                self.native_run_mod_command(&origin, &command, &mut ran)
            })
        }));
        self.exec.native_command_raw = outer;
        let failure = std::mem::replace(&mut self.exec.native_command_failure, outer_failure);
        result.unwrap_or_else(|panic| std::panic::resume_unwind(panic));
        if let Some(message) = failure {
            Err(horizon_client::command::CommandError::new(message))
        } else if ran {
            Ok(1)
        } else {
            Err(err("command.unknown.command", &[]))
        }
    }

    pub(super) fn native_command_player_target(
        &self,
        target: super::commands::Target,
    ) -> Option<PlayerRef> {
        use super::commands::Target;
        match target {
            Target::Player => self.native_acting_player(),
            Target::Guest(conn) => self
                .command_guest(conn)
                .and_then(|guest| self.player(guest.uuid)),
            _ => None,
        }
    }

    pub(super) fn native_command_entity_target(
        &mut self,
        target: super::commands::Target,
    ) -> Option<mod_api::EntityRef> {
        if let Some(player) = self.native_command_player_target(target) {
            return Some(player.entity());
        }
        let id = super::native_entities::target_id(target)?;
        self.in_target_level(target, |game| game.entity(id))
            .flatten()
    }

    /// Online players held by other regions that match `selector` for a native mod command argument.
    /// Supports exact player name (and nickname), UUID, and unbounded `@a` selectors.
    fn resolve_native_far_players(
        &self,
        selector: &horizon_client::command::args::Selector,
        players: bool,
        local_uuids: &[u128],
    ) -> Vec<PlayerRef> {
        let Some(host) = self.lan.as_ref() else {
            return Vec::new();
        };
        let Some(epoch) = self.native_lifecycle.epoch() else {
            return Vec::new();
        };
        match_far_players_for_selector(&host.hub, epoch, selector, players, local_uuids)
    }

    /// `EntityArgument.getEntity` / `getEntities` / `getPlayer` / `getPlayers`:
    /// convert validated arguments through the shared source-aware selector resolver.
    fn resolve_native_command(
        &mut self,
        context: Context,
    ) -> Result<mod_api::CommandInvocation, horizon_client::command::CommandError> {
        use super::commands::err;
        use mod_api::{CommandArgument, CommandArgumentValue as Value};
        let mut arguments = Vec::with_capacity(context.args.len());
        for argument in context.args {
            let ty = parsed_type(&self.ui.dispatcher.0, &context.nodes, argument.range);
            let value = match argument.value {
                Arg::Str(text) if matches!(ty, Some(ArgType::Nbt)) => nbt_value(&text)?,
                // A `player_name` argument takes a name, never a selector.
                Arg::Entity(_) if matches!(ty, Some(ArgType::GameProfile)) => {
                    return Err(err("argument.entity.notfound.player", &[]));
                }
                Arg::Str(value) => Value::String(value),
                Arg::Int(value) => Value::Integer(value),
                Arg::Long(value) => Value::Long(value),
                Arg::Double(value) => Value::Number(value),
                Arg::Bool(value) => Value::Boolean(value),
                Arg::Entity(selector) => {
                    // The parsed node, not its name, determines cardinality: usages may
                    // repeat an argument name or use different kinds on separate branches.
                    let (single, players) = context
                        .nodes
                        .iter()
                        .find_map(|(node, range)| {
                            if *range != argument.range {
                                return None;
                            }
                            match &self.ui.dispatcher.0.nodes[*node].kind {
                                horizon_client::command::NodeKind::Argument {
                                    ty: ArgType::Entity { single, players },
                                    ..
                                } => Some((*single, *players)),
                                _ => None,
                            }
                        })
                        .expect("parsed entity argument has its dispatcher node");
                    let local_targets: Vec<_> = self
                        .select(&selector)
                        .into_iter()
                        .filter(|t| !players || t.is_player())
                        .collect();
                    if players {
                        let mut selected: Vec<PlayerRef> = local_targets
                            .into_iter()
                            .filter_map(|target| self.native_command_player_target(target))
                            .collect();
                        let local_uuids: Vec<u128> = selected.iter().map(|p| p.uuid()).collect();
                        selected.extend(self.resolve_native_far_players(
                            &selector,
                            true,
                            &local_uuids,
                        ));
                        if selected.is_empty() {
                            return Err(err("argument.entity.notfound.player", &[]));
                        }
                        if single && selected.len() > 1 {
                            return Err(err("argument.player.toomany", &[]));
                        }
                        if single {
                            Value::Player(selected[0])
                        } else {
                            Value::Players(selected)
                        }
                    } else {
                        let mut selected: Vec<mod_api::EntityRef> = local_targets
                            .into_iter()
                            .filter_map(|target| self.native_command_entity_target(target))
                            .collect();
                        if selected.is_empty() {
                            selected.extend(
                                self.resolve_native_far_players(&selector, false, &[])
                                    .into_iter()
                                    .map(|p| p.entity()),
                            );
                        }
                        if selected.is_empty() {
                            return Err(err("argument.entity.notfound.entity", &[]));
                        }
                        if single && selected.len() > 1 {
                            return Err(err("argument.entity.toomany", &[]));
                        }
                        if single {
                            Value::Entity(selected[0])
                        } else {
                            Value::Entities(selected)
                        }
                    }
                }
                Arg::Coords(coordinates) => positional_value(
                    ty.as_ref(),
                    &coordinates,
                    self.resolve_coords(&coordinates),
                    self.source_rotation(),
                ),
                Arg::Item(input) => Value::Item(
                    self.command_item_stack(&input, 1)?
                        .try_into_api()
                        .expect("command item validation resolves registered items"),
                ),
                Arg::Resource(id) if matches!(ty, Some(ArgType::Dimension)) => {
                    dimension_value(&id, |dimension| self.level(dimension))?
                }
                Arg::Resource(id) if matches!(ty, Some(ArgType::ResOrTagKey(_))) => {
                    resource_or_tag_value(&id)?
                }
                Arg::Resource(id) => Value::Id(
                    mod_api::Identifier::parse(&id).map_err(|_| err("command.failed", &[]))?,
                ),
                Arg::Custom { kind, value } => custom_value(&kind, value),
                _ => unreachable!("the native tree contains only registered native argument kinds"),
            };
            arguments.push(CommandArgument::new(argument.name, value));
        }
        Ok(self.native_invocation(context.literals, arguments))
    }

    /// `ServerHost::mod_command_raw`: the leaf text of the mod command whose
    /// `run_mod_command` listeners are running, None outside them.
    pub(super) fn mod_command_raw(&self) -> Option<String> {
        mod_api::content::crash::current_native_call()
            .filter(|call| call.hook == "run_mod_command")?;
        self.exec.native_command_raw.clone()
    }

    /// `ServerHost::mod_command_fail`: record the failure `run_native_command`
    /// reports for the running mod command. The first failure for a command
    /// wins; false outside a `run_mod_command` listener, or when one is
    /// already recorded.
    pub(super) fn mod_command_fail(&mut self, message: Text) -> bool {
        if mod_api::content::crash::current_native_call()
            .filter(|call| call.hook == "run_mod_command")
            .is_none()
        {
            return false;
        }
        if self.exec.native_command_failure.is_some() {
            return false;
        }
        self.exec.native_command_failure = Some(message);
        true
    }

    /// Dispatch raw input before parsing a registered player command.
    fn run_registered_player_command(&mut self, line: &str, permission: u8) -> bool {
        if !mod_api::__private::listened(mod_api::HookId::RegisteredPlayerCommand) {
            return false;
        }
        let Some(player) = self.native_acting_player() else {
            return false;
        };
        let mut handled = false;
        self.native_registered_player_command(player, permission, line, &mut handled);
        handled
    }

    /// A guest's command for the mods, inside their swap
    /// (`run_guest_command`): true when one ran it.
    pub(super) fn perform_native_command(&mut self, conn: u32, permission: u8, line: &str) -> bool {
        let Some(host) = &self.lan else {
            return false;
        };
        let root = line.split_whitespace().next();
        if (host.hub.provenance_on() && root == Some("antidupe"))
            || (host.hub.anticheat_command_level().is_some() && root == Some("anticheat"))
        {
            return false;
        }
        if self
            .native_commands
            .level(line)
            .is_none_or(|level| level > permission)
        {
            return false;
        }
        if host.hub.guest(conn).is_none() {
            return false;
        }
        let secret = self.native_commands.secret(line);
        let previous = std::mem::replace(&mut self.ui.registries.permission, permission);
        // A gated path the node refuses goes to the run, which answers it as an unknown command.
        let mut ran = true;
        if self.native_line_refused(line, permission)
            || !self.run_registered_player_command(line, permission)
        {
            ran = self.run_command(line);
        }
        self.ui.registries.permission = previous;
        // The control path captures the feedback: a failed secret line must not echo its text.
        if !ran
            && secret
            && let Some(captured) = self.chat_capture.as_mut()
        {
            captured.clear();
            captured.push(Text::literal(SECRET_INPUT_FAILED));
        }
        true
    }
}

/// What the console logs for a failed line of a secret root, in place of the parser's text.
pub(in crate::game) const SECRET_INPUT_FAILED: &str =
    "The command failed; its text is not logged (secret input)";

impl Game<'_> {
    /// A console line for the mods: true when a mod registered its command
    /// (`native_register_commands`). The console is level 4, so a registered
    /// usage is always allowed; a command no mod takes answers as vanilla's
    /// unknown command.
    pub(super) fn perform_native_console_command(&mut self, line: &str) -> bool {
        if self.lan.is_none()
            || self.native_commands.level(line).is_none()
            || (self.provenance_on() && line.split_whitespace().next() == Some("antidupe"))
            || (self
                .lan
                .as_ref()
                .is_some_and(|h| h.hub.anticheat_command_level().is_some())
                && line.split_whitespace().next() == Some("anticheat"))
        {
            return false;
        }
        let secret = self.native_commands.secret(line);
        self.as_console_in_overworld(|game| {
            let previous = game
                .command_source
                .replace(super::commands::execute::Source {
                    silent: false,
                    ..game.server_source()
                });
            let ran = game.run_command(line);
            game.command_source = previous;
            // A failed line of a secret root (`Command::secret_input`) is answered with the
            // parser's context, which holds what was typed: the caller logs this text instead.
            if !ran
                && secret
                && let Some(captured) = game.chat_capture.as_mut()
            {
                captured.clear();
                captured.push(Text::literal(SECRET_INPUT_FAILED));
            }
        });
        true
    }
}

/// The temporary state of the same persistent guest, not another player or action engine.
/// Swapped back after the ordinary guest action has restored the server's outer state.
/// `stack` as the API's value; a stack the API can't express (an unknown item, components it
/// has no value for) goes into `kept` instead.
fn api_stack_or_keep(
    stack: Option<horizon_items::items::ItemStack>,
    kept: &mut Vec<horizon_items::items::ItemStack>,
) -> Option<mod_api::ItemStack> {
    let stack = stack?;
    match stack.try_into_api() {
        Ok(api) => Some(api),
        Err(error) => {
            log::warn!(
                "a scoped player action's {} can't be returned ({error:?}): dropped at the actor",
                stack.item
            );
            kept.push(stack);
            None
        }
    }
}

struct ScopedPlayerState {
    motion: Option<Box<PlayerMotion>>,
    position: [f64; 3],
    yaw: f32,
    pitch: f32,
    head_yaw: f32,
    on_ground: bool,
    game_mode: i32,
    previous_game_mode: Option<i32>,
    abilities: PlayerAbilities,
    sneaking: bool,
    sprinting: bool,
    fall_flying: bool,
    inventory: Vec<Option<horizon_items::items::ItemStack>>,
    selected: usize,
    armor: [Option<horizon_items::items::ItemStack>; 4],
    offhand: Option<horizon_items::items::ItemStack>,
    carried: Option<horizon_items::items::ItemStack>,
    equipment: horizon_items::equipment::Equipment,
    effects: horizon_client::effects::PlayerEffects,
    health: f32,
    food: i32,
    saturation: f32,
}
impl ScopedPlayerState {
    fn new(
        resources: &horizon_client::motion::MotionResources,
        items: &horizon_items::items::Items,
        setup: PlayerActionSetup,
    ) -> Result<Self, ActionRefused> {
        // Standing eye height even for secondary use, just as a freshly positioned fake.
        let position = [
            setup.eye[0],
            setup.eye[1] - f64::from(1.62_f32),
            setup.eye[2],
        ];
        let mut motion = PlayerMotion::new(
            resources,
            horizon_core::geometry::Vec3::new(position[0], position[1], position[2]),
        )
        .map_err(|_| ActionRefused::InvalidSetup)?;
        motion.shift_key_down = setup.secondary_use;
        let mut inventory = vec![None; 36];
        inventory[0] = setup
            .stack
            .try_into_engine(items)
            .map_err(ActionRefused::InvalidStack)?;
        Ok(Self {
            motion: Some(Box::new(motion)),
            position,
            yaw: setup.yaw,
            pitch: setup.pitch,
            head_yaw: setup.yaw,
            on_ground: false,
            game_mode: 0,
            previous_game_mode: None,
            abilities: PlayerAbilities::default(),
            sneaking: setup.secondary_use,
            sprinting: false,
            fall_flying: false,
            inventory,
            selected: 0,
            armor: Default::default(),
            offhand: None,
            carried: None,
            equipment: Default::default(),
            effects: Default::default(),
            health: 20.0,
            food: 20,
            saturation: 5.0,
        })
    }

    fn swap(&mut self, guest: &mut Guest) {
        std::mem::swap(&mut self.motion, &mut guest.motion);
        std::mem::swap(&mut self.position, &mut guest.position);
        std::mem::swap(&mut self.yaw, &mut guest.yaw);
        std::mem::swap(&mut self.pitch, &mut guest.pitch);
        std::mem::swap(&mut self.head_yaw, &mut guest.head_yaw);
        std::mem::swap(&mut self.on_ground, &mut guest.on_ground);
        std::mem::swap(&mut self.game_mode, &mut guest.game_mode);
        std::mem::swap(&mut self.previous_game_mode, &mut guest.previous_game_mode);
        std::mem::swap(&mut self.abilities, &mut guest.abilities);
        std::mem::swap(&mut self.sneaking, &mut guest.sneaking);
        std::mem::swap(&mut self.sprinting, &mut guest.sprinting);
        std::mem::swap(&mut self.fall_flying, &mut guest.fall_flying);
        std::mem::swap(&mut self.inventory, &mut guest.inventory);
        std::mem::swap(&mut self.selected, &mut guest.selected);
        std::mem::swap(&mut self.armor, &mut guest.armor);
        std::mem::swap(&mut self.offhand, &mut guest.offhand);
        std::mem::swap(&mut self.carried, &mut guest.carried);
        std::mem::swap(&mut self.equipment, &mut guest.equipment);
        std::mem::swap(&mut self.effects, &mut guest.effects);
        std::mem::swap(&mut self.health, &mut guest.health);
        std::mem::swap(&mut self.food, &mut guest.food);
        std::mem::swap(&mut self.saturation, &mut guest.saturation);
    }
}

/// A fake player's `perform_action` in progress: set for its length by [`Acting`], whose drop
/// clears it on every exit, an early return or a panic unwinding through a mod's hook, and the
/// effect it stopped, cleared as each action starts.
#[derive(Default)]
pub(super) struct FakeAction {
    acting: AtomicBool,
    suppress_swing: AtomicBool,
    /// The first effect stopped since the action started.
    blocked: Mutex<Option<FakeEffect>>,
}
impl FakeAction {
    /// Whether a fake player's action or mod-initiated attack is running.
    pub(super) fn acting(&self) -> bool {
        self.acting.load(Ordering::Relaxed)
    }
    /// Whether arm swings are suppressed for the current mod-initiated attack.
    pub(super) fn suppress_swing(&self) -> bool {
        self.suppress_swing.load(Ordering::Relaxed)
    }
    fn block(&self, effect: FakeEffect) {
        // The first effect stopped is the one the action answers.
        self.blocked
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get_or_insert(effect);
    }
}
/// Marks a fake player's action or mod-initiated attack as running until it drops.
pub(super) struct Acting(Arc<FakeAction>);
impl Acting {
    pub(super) fn start(action: &Arc<FakeAction>) -> Self {
        *action
            .blocked
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = None;
        action.suppress_swing.store(false, Ordering::Relaxed);
        action.acting.store(true, Ordering::Relaxed);
        Self(Arc::clone(action))
    }
    /// Marks a mod-initiated attack as running while suppressing `swing_arm` until dropped.
    pub(super) fn start_unswung(action: &Arc<FakeAction>) -> Self {
        *action
            .blocked
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = None;
        action.suppress_swing.store(true, Ordering::Relaxed);
        action.acting.store(true, Ordering::Relaxed);
        Self(Arc::clone(action))
    }
    /// The effect this action stopped, if any.
    fn blocked(&self) -> Option<FakeEffect> {
        *self
            .0
            .blocked
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }
}
impl Drop for Acting {
    fn drop(&mut self) {
        self.0.suppress_swing.store(false, Ordering::Relaxed);
        self.0.acting.store(false, Ordering::Relaxed);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use horizon_client::chunk::block_entity::BlockEntity;

    /// A stack the API can't express is kept for the world instead of ending the action:
    /// an item it has no key for, or components it has no value for; the rest converts.
    #[test]
    fn a_stack_the_api_cant_express_is_kept() {
        crate::game::api_values::prepare_stack_boundary_tests();
        let mut kept = Vec::new();
        let unknown = ItemStack::new("test:not_an_item", 3);
        let mut odd_components = ItemStack::new("minecraft:stick", 2);
        // A removal entry must be the empty compound; this one isn't.
        odd_components
            .data_mut()
            .set_other("!minecraft:damage", Some(horizon_core::nbt::Tag::Int(1)));
        assert!(matches!(
            odd_components.try_into_api(),
            Err(horizon_gameplay::api_values::StackReadError::InvalidComponents(_))
        ));
        let plain = ItemStack::new("minecraft:stick", 5);
        assert_eq!(api_stack_or_keep(Some(unknown.clone()), &mut kept), None);
        assert_eq!(
            api_stack_or_keep(Some(odd_components.clone()), &mut kept),
            None
        );
        assert_eq!(api_stack_or_keep(None, &mut kept), None);
        assert_eq!(
            api_stack_or_keep(Some(plain.clone()), &mut kept),
            Some(plain.try_into_api().unwrap())
        );
        assert_eq!(kept, vec![unknown, odd_components]);
    }

    /// Box bounds come from mod code: one that is not finite reads no orb and never
    /// panics, and an inverted box reads what the ordered one does.
    #[test]
    #[ignore = "daily"]
    fn experience_orbs_refuse_bounds_that_are_not_finite_and_swap_an_inverted_box() {
        let mut resources = None;
        let mut game = crate::game::game_tests::tests::server_game(&mut resources);
        game.options.dedicated = Some(Vec::new());
        let at = horizon_core::geometry::Vec3::new(1.0, 70.0, 1.0);
        game.orbs.push(horizon_client::entities::ExperienceOrb {
            attachment_lifetime: Default::default(),
            fall_distance: 0.0,
            rotation: [0.0, 0.0],
            join: Default::default(),
            section_order: 0,
            id: 40,
            position: at,
            previous: at,
            velocity: horizon_core::geometry::Vec3::ZERO,
            value: 3,
            age: 0,
            on_ground: true,
            support: Default::default(),
            count: 1,
            fire_ticks: 0,
            ticks: 0,
            health: 5,
            air: 300,
            no_gravity: true,
            following: None,
            first_tick: false,
            size_answer: None,
        });
        let dimension = game.dim.id().to_owned();
        let ids = |game: &Game<'_>, min, max| -> Vec<u32> {
            game.experience_orbs(&dimension, min, max)
                .into_iter()
                .map(|orb| orb.id)
                .collect()
        };
        assert_eq!(ids(&game, [0.0, 69.0, 0.0], [2.0, 71.0, 2.0]), [40]);
        for (min, max) in [
            ([f64::NAN, 69.0, 0.0], [2.0, 71.0, 2.0]),
            ([0.0, 69.0, 0.0], [2.0, f64::NAN, 2.0]),
            ([f64::NEG_INFINITY, 69.0, 0.0], [2.0, 71.0, 2.0]),
            ([0.0, 69.0, 0.0], [2.0, 71.0, f64::INFINITY]),
            ([f64::NEG_INFINITY; 3], [f64::INFINITY; 3]),
        ] {
            assert_eq!(ids(&game, min, max), Vec::<u32>::new(), "{min:?} {max:?}");
        }
        assert_eq!(ids(&game, [2.0, 69.0, 0.0], [0.0, 71.0, 2.0]), [40]);
        assert_eq!(ids(&game, [2.0, 71.0, 2.0], [0.0, 69.0, 0.0]), [40]);
        game.orbs.update(0, |o| {
            o.position = horizon_core::geometry::Vec3::new(15.0, 64.0, -2.5);
            o.size_answer = Some(horizon_client::pose::SizeAnswer {
                pose: mod_api::Pose::Standing,
                vanilla: o.vanilla_dims(),
                size: Some([10.0, 0.5, 0.2]),
            });
        });
        assert_eq!(ids(&game, [10.0, 64.0, -3.0], [11.0, 65.0, -2.0]), [40]);
    }

    /// A mod's `announce` reaches the dedicated server's event stream and nothing else's.
    /// The integrated server thread keeps the launch configuration (`options.dedicated`) too,
    /// so it cannot be what decides.
    #[test]
    #[ignore = "daily"]
    fn server_events_are_posted_only_on_the_dedicated_role() {
        use crate::game::execution_role::ExecutionRole;
        let mut resources = None;
        let mut game = crate::game::game_tests::tests::server_game(&mut resources);
        game.options.dedicated = Some(Vec::new());
        for (role, posted) in [
            (ExecutionRole::DedicatedServer, true),
            (ExecutionRole::IntegratedServer, false),
            (ExecutionRole::Client, false),
        ] {
            game.options.execution_role = role;
            assert_eq!(
                game.native_server_event("Alex", 7, "hello"),
                posted,
                "{role:?}"
            );
        }
    }

    fn with_command_sources(test: impl FnOnce(&mut Game<'_>)) {
        use horizon_client::{chunk::Chunk, command_block::CommandBlock};
        use horizon_core::geometry::Vec3;
        super::super::native_guest_turn_tests::with_guests(|game| {
            game.build_registries();
            game.register_native_commands();
            game.world
                .chunks
                .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
            let state = game
                .pack
                .assets
                .registry
                .default_state("minecraft:command_block")
                .unwrap();
            game.world.set(1, 64, 1, state).unwrap();
            game.world.block_entities.insert(
                (1, 64, 1),
                BlockEntity::CommandBlock(Box::new(CommandBlock {
                    command: "execute in minecraft:the_nether run origin".into(),
                    condition_met: true,
                    ..Default::default()
                })),
            );
            let mut cart = super::super::minecarts::Minecart::new(
                99,
                super::super::minecarts::CartKind::CommandBlock,
                Vec3::new(1.0, 64.0, 1.0),
            );
            cart.command.command = "origin".into();
            game.carts.push(cart);
            test(game);
        });
    }

    #[test]
    #[ignore = "daily"]
    fn native_command_feedback_respects_track_output_and_silence() {
        use super::super::commands::execute::Source;
        with_command_sources(|game| {
            let source = Source {
                block: Some((1, 64, 1)),
                silent: false,
                ..game.server_source()
            };
            for track in [true, false] {
                if let Some(BlockEntity::CommandBlock(block)) =
                    game.world.block_entities.get_mut(&(1, 64, 1))
                {
                    block.track_output = track;
                    block.last_output = None;
                }
                game.with_source(source, |game| game.native_feedback(Text::literal("answer")));
                let Some(BlockEntity::CommandBlock(block)) =
                    game.world.block_entities.get(&(1, 64, 1))
                else {
                    panic!("block missing")
                };
                assert_eq!(block.last_output.is_some(), track);
            }
            game.chat_capture = Some(Vec::new());
            game.with_source(
                Source {
                    silent: true,
                    block: None,
                    ..source
                },
                |game| game.native_feedback(Text::literal("silent")),
            );
            assert!(game.chat_capture.take().unwrap().is_empty());
            assert!(game.command_source.is_none());
            game.as_guest(12, |game| {
                let source = game.server_source();
                game.with_source(source, |game| {
                    assert!(matches!(
                        game.native_command_origin(4),
                        Ok(mod_api::CommandSource::Console { .. })
                    ));
                });
            })
            .unwrap();
            game.exec.functions.push("test:outer".into());
            assert!(game.native_run_command("list"));
            assert_eq!(game.exec.functions, ["test:outer"]);
        });
    }

    type Heard = Vec<(&'static str, u32, u128, &'static str, [i32; 2])>;
    /// Logs each of the watch trio: (hook, player id, UUID, level, chunk).
    struct Watcher(std::sync::Arc<std::sync::Mutex<Heard>>);
    impl Watcher {
        fn log(&self, hook: &'static str, player: PlayerRef, chunk: mod_api::ChunkRef) {
            self.0.lock().unwrap().push((
                hook,
                player.entity().id(),
                player.uuid(),
                chunk.level().dimension_id(),
                chunk.pos(),
            ));
        }
    }
    #[mod_api::__subscriptions]
    impl mod_api::Hooks for Watcher {
        fn chunk_watch(&self, _: &mut dyn mod_api::ServerHost, e: &mut mod_api::ChunkWatchEvent) {
            self.log("watch", e.player, e.chunk);
        }
        fn chunk_sent(&self, _: &mut dyn mod_api::ServerHost, e: &mut mod_api::ChunkSentEvent) {
            self.log("sent", e.player, e.chunk);
        }
        fn chunk_unwatch(
            &self,
            _: &mut dyn mod_api::ServerHost,
            e: &mut mod_api::ChunkUnwatchEvent,
        ) {
            self.log("unwatch", e.player, e.chunk);
        }
    }

    /// `ChunkWatchEvent`: the hub's records reach the mods in order, each
    /// with the player (entity id and UUID, even after they left) and the
    /// chunk in its level; a level the server doesn't hold is skipped.
    #[test]
    #[ignore = "daily"]
    fn the_hubs_chunk_watches_reach_the_mods_in_order() {
        use horizon_client::lan::chunk_watch::{
            ChunkWatch, ChunkWatchKind, ChunkWatchLog, LevelWatches,
        };
        let heard = std::sync::Arc::default();
        let mods = vec![mod_api::ModEntry::new(
            "watch",
            Box::new(Watcher(std::sync::Arc::clone(&heard))),
        )]
        .into();
        mod_platform::testing::with_mods(mods, || {
            super::super::native_entity_refs::tests::with_game(|game| {
                super::super::native_item_places::tests::open_to_lan(game);
                let here = game.dim.id();
                let watch = |kind, chunk| ChunkWatch {
                    kind,
                    uuid: 127,
                    entity_id: 42,
                    chunk,
                };
                let run = |dimension: &str, watches| LevelWatches {
                    dimension: dimension.into(),
                    watches,
                };
                game.lan.as_mut().unwrap().hub.chunk_watches = ChunkWatchLog::new(vec![
                    run(
                        here,
                        vec![
                            watch(ChunkWatchKind::Watch, [1, 2]),
                            watch(ChunkWatchKind::Sent, [1, 2]),
                        ],
                    ),
                    run(
                        "minecraft:nowhere",
                        vec![watch(ChunkWatchKind::Unwatch, [0, 0])],
                    ),
                    run(here, vec![watch(ChunkWatchKind::Unwatch, [1, 2])]),
                ]);
                game.run_chunk_watches();
                assert!(game.lan.as_ref().unwrap().hub.chunk_watches.is_empty());
                assert_eq!(
                    *heard.lock().unwrap(),
                    [
                        ("watch", 42, 127, here, [1, 2]),
                        ("sent", 42, 127, here, [1, 2]),
                        ("unwatch", 42, 127, here, [1, 2]),
                    ]
                );
            });
        });
    }

    fn player_guest() -> Guest {
        use horizon_client::lan::{Joined, PlayerSender};
        use horizon_protocol::packets::configuration::ClientInformation;
        use std::sync::atomic::{AtomicI32, AtomicUsize};
        let (tx, _rx) = std::sync::mpsc::channel();
        Guest::new(
            Joined {
                conn: 1,
                uuid: 123,
                name: "guest".into(),
                properties: Vec::new(),
                info: ClientInformation::new(8),
                brand: String::new(),
                sender: PlayerSender::new(tx, Arc::new(AtomicUsize::new(0))),
                latency: Arc::new(AtomicI32::new(0)),
                address: "127.0.0.1:1".parse().unwrap(),
                expected: false,
            },
            1,
            [0.0; 3],
            10,
        )
    }

    #[test]
    fn player_reads_use_guest_mode_and_abilities() {
        let mut guest = player_guest();
        guest.abilities.flying_speed = 0.08;
        let read = PlayerRead::Guest(&guest);
        assert_eq!(read.mode(), 0);
        assert_eq!(
            read.food(),
            None,
            "food is unavailable before body creation"
        );
        assert_eq!(
            read.abilities(),
            Some(mod_api::PlayerAbilities::from(
                mod_api::__private::built::PlayerAbilities {
                    invulnerable: false,
                    flying: false,
                    may_fly: false,
                    instabuild: false,
                    may_build: true,
                    fly_speed: 0.08,
                    walk_speed: 0.1,
                }
            ))
        );
        guest.game_mode = 1;
        guest.abilities.update_for_mode(1);
        guest.abilities.flying = true;
        let read = PlayerRead::Guest(&guest);
        assert_eq!(read.mode(), 1);
        assert_eq!(
            read.abilities(),
            Some(mod_api::PlayerAbilities::from(
                mod_api::__private::built::PlayerAbilities {
                    invulnerable: true,
                    flying: true,
                    may_fly: true,
                    instabuild: true,
                    may_build: true,
                    fly_speed: 0.08,
                    walk_speed: 0.1,
                }
            ))
        );
        guest.game_mode = 3;
        guest.abilities.update_for_mode(3);
        let abilities = PlayerRead::Guest(&guest).abilities().unwrap();
        assert!(!abilities.may_build && !abilities.instabuild && abilities.may_fly);
    }

    fn tree(commands: &[mod_api::Command]) -> (Value, HashMap<String, u8>, Vec<String>) {
        command_tree(commands, |name| name == "give", &HashMap::new())
    }

    fn stack(item: &str, count: u32) -> Option<ItemStack> {
        Some(ItemStack::new(item, count))
    }

    #[test]
    fn orbs_are_found_by_their_half_block_box() {
        use horizon_client::entities::ExperienceOrb;
        use horizon_core::geometry::Vec3;
        // A block's cell, as a mod asks for a broken block's drops.
        let meets = orb_meets([10.0, 64.0, -3.0], [11.0, 65.0, -2.0]);
        let at = |x, y, z| meets(ExperienceOrb::box_at(Vec3::new(x, y, z)));
        assert!(at(10.5, 64.2, -2.5), "inside");
        assert!(at(11.2, 64.0, -2.5), "its box reaches in");
        assert!(at(10.5, 63.6, -2.5), "standing just below");
        assert!(!at(11.25, 64.0, -2.5), "a face touching");
        assert!(!at(10.5, 63.5, -2.5), "its top touching");
        assert!(!at(10.5, 65.0, -2.5), "standing on top");
    }

    #[test]
    fn whole_stacks_are_given_onto_equal_stacks_only() {
        use super::super::inventory_add;
        let mut inv = vec![stack("minecraft:dirt", 64); 36];
        inv[2] = stack("minecraft:iron_sword", 1);
        inv[2].as_mut().unwrap().damage = 5;
        inv[5] = stack("minecraft:arrow", 60);
        inv[7] = None;
        inv[20] = None;
        let mut off = stack("minecraft:arrow", 62);

        // A damaged sword never joins another stack: the first free slot.
        let mut sword = stack("minecraft:iron_sword", 1).unwrap();
        sword.damage = 40;
        let mut hotbar_pop = [0; 10];
        assert!(!inventory_add(
            &mut inv,
            &mut off,
            5,
            1,
            false,
            true,
            &mut hotbar_pop,
            &mut sword
        ));
        assert_eq!(inv[7].as_ref().unwrap().damage, 40, "its damage is kept");
        assert_eq!(inv[2].as_ref().unwrap().damage, 5);

        // Arrows: the selected slot, then the off hand, then a free slot,
        // and what is left over comes back.
        let mut arrows = stack("minecraft:arrow", 80).unwrap();
        assert!(inventory_add(
            &mut inv,
            &mut off,
            5,
            64,
            false,
            false,
            &mut hotbar_pop,
            &mut arrows
        ));
        assert_eq!(inv[5].as_ref().unwrap().count, 64);
        assert_eq!(off.as_ref().unwrap().count, 64);
        assert_eq!(inv[20].as_ref().unwrap().count, 64);
        assert_eq!(arrows.count, 80 - 4 - 2 - 64);

        // A full inventory with an empty off hand takes nothing.
        let mut off = None;
        let mut apple = stack("minecraft:apple", 3).unwrap();
        assert!(inventory_add(
            &mut inv,
            &mut off,
            0,
            64,
            false,
            false,
            &mut hotbar_pop,
            &mut apple
        ));
        assert!(off.is_none(), "never into an empty off hand (getFreeSlot)");
        assert_eq!(apple.count, 3);
    }

    #[test]
    fn usages_merge_into_one_tree_with_runnable_nodes() {
        let (t, levels, problems) = tree(&[
            mod_api::Command::new("balance [player:player]"),
            mod_api::Command::new("pay <player:player> <amount:integer>"),
            mod_api::Command::op("eco give <player:player> <amount:integer>", 3),
            mod_api::Command::op("eco take <player:player> <amount:integer>", 3),
        ]);
        assert!(problems.is_empty(), "{problems:?}");
        let c = &t["children"];
        assert_eq!(c["balance"]["executable"], true);
        assert_eq!(c["balance"]["children"]["player"]["executable"], true);
        assert_eq!(
            c["balance"]["children"]["player"]["parser"],
            "minecraft:entity"
        );
        assert_eq!(c["pay"]["executable"], false);
        assert_eq!(c["pay"]["children"]["player"]["executable"], false);
        let amount = &c["pay"]["children"]["player"]["children"]["amount"];
        assert_eq!(amount["executable"], true);
        assert_eq!(amount["parser"], "brigadier:integer");
        assert!(amount.get("children").is_none());
        assert_eq!(c["eco"]["permissions"]["permission"]["level"], "admins");
        assert!(c["eco"]["children"]["give"].is_object());
        assert!(c["eco"]["children"]["take"].is_object());
        assert!(c["pay"].get("permissions").is_none());
        assert_eq!(levels["eco"], 3);
        assert_eq!(levels["pay"], 0);
    }

    #[test]
    fn a_usage_with_another_string_kind_is_left_out_in_either_order() {
        for (first, second, line, other) in [
            (
                "foo <value:word>",
                "foo <value:text>",
                "foo hello",
                "foo hello world",
            ),
            (
                "foo <value:text>",
                "foo <value:word>",
                "foo hello world",
                "foo hello",
            ),
        ] {
            let (tree, _, problems) =
                tree(&[mod_api::Command::new(first), mod_api::Command::new(second)]);
            assert_eq!(problems.len(), 1, "{first} then {second}: {problems:?}");
            assert!(problems[0].starts_with(&format!("`{second}`")));
            let mut dispatcher = Dispatcher::new();
            register_dispatcher(
                &mut dispatcher,
                &tree,
                "native_mod_command",
                &HashMap::new(),
            );
            let registries = horizon_client::command::Registries::default();
            assert!(dispatcher.parse(line, &registries).executable().is_ok());
            // The kept kind decides: `word` stops at the space, `text` takes it all.
            let kept_greedy = first.contains(":text");
            assert_eq!(
                dispatcher.parse(other, &registries).executable().is_ok(),
                kept_greedy,
                "{first} then {second}: {other}"
            );
        }
    }

    const POSITIONED: &str = "kinds <at:vec3> <by:vec3_uncentered> <at2:vec2> <by2:vec2_uncentered> \
         <column:column_pos> <look:rotation> <level:dimension> <tag:nbt>";

    #[test]
    fn position_rotation_dimension_and_nbt_kinds_are_vanillas_parsers() {
        let (tree, _, problems) = tree(&[mod_api::Command::new(POSITIONED)]);
        assert!(problems.is_empty(), "{problems:?}");
        let mut node = &tree["children"]["kinds"];
        for (name, parser) in [
            ("at", "minecraft:vec3"),
            ("by", "minecraft:vec3"),
            ("at2", "minecraft:vec2"),
            ("by2", "minecraft:vec2"),
            ("column", "minecraft:column_pos"),
            ("look", "minecraft:rotation"),
            ("level", "minecraft:dimension"),
            ("tag", "minecraft:nbt_compound_tag"),
        ] {
            node = &node["children"][name];
            assert_eq!(node["parser"], parser, "{name}");
            assert_eq!(
                node["uncentered"] == true,
                matches!(name, "by" | "by2"),
                "{name}"
            );
        }
    }

    #[test]
    fn vec3_and_vec3_uncentered_do_not_share_a_node() {
        let (_, _, problems) = tree(&[
            mod_api::Command::new("go <to:vec3>"),
            mod_api::Command::new("go <to:vec3_uncentered>"),
        ]);
        assert_eq!(problems.len(), 1, "{problems:?}");
        assert!(problems[0].contains("another kind"), "{problems:?}");
    }

    #[test]
    fn vec2_and_vec2_uncentered_do_not_share_a_node() {
        let (_, _, problems) = tree(&[
            mod_api::Command::new("go2 <to:vec2>"),
            mod_api::Command::new("go2 <to:vec2_uncentered>"),
        ]);
        assert_eq!(problems.len(), 1, "{problems:?}");
        assert!(problems[0].contains("another kind"), "{problems:?}");
    }

    #[test]
    fn positions_and_rotations_resolve_against_the_source() {
        let (tree, _, problems) = tree(&[mod_api::Command::new(POSITIONED)]);
        assert!(problems.is_empty(), "{problems:?}");
        let mut dispatcher = Dispatcher::new();
        register_dispatcher(
            &mut dispatcher,
            &tree,
            "native_mod_command",
            &HashMap::new(),
        );
        let registries = horizon_client::command::Registries::default();
        let (origin, rotation) = ([10.0, 70.0, -2.0], [45.0, 30.0]);
        let value = |line: &str, name: &str, kind: &str| {
            let parsed = dispatcher.parse(line, &registries);
            let (context, _) = parsed.executable().unwrap();
            let Some(Arg::Coords(coordinates)) = context.get(name) else {
                panic!("{name} is a position")
            };
            let range = context.args.iter().find(|a| a.name == name).unwrap().range;
            let ty = parsed_type(&dispatcher, &context.nodes, range);
            assert_eq!(
                format!("{ty:?}"),
                format!("{:?}", Some(parser(kind).unwrap().2)),
                "{name}: the type comes from the parsed node"
            );
            positional_value(
                ty.as_ref(),
                coordinates,
                coordinates.position(origin, rotation),
                rotation,
            )
        };
        let relative =
            "kinds ~1 ~ ~-1 ~1 ~ ~-1 ~2 ~-3 ~2 ~-3 ~3 ~-4 ~10 ~-5 minecraft:the_nether {}";
        assert_eq!(
            value(relative, "at", "vec3"),
            mod_api::CommandArgumentValue::Vec3([11.0, 70.0, -3.0])
        );
        assert_eq!(
            value(relative, "at2", "vec2"),
            mod_api::CommandArgumentValue::Vec2([12.0, -5.0])
        );
        assert_eq!(
            value(relative, "by2", "vec2_uncentered"),
            mod_api::CommandArgumentValue::Vec2([12.0, -5.0])
        );
        assert_eq!(
            value(relative, "column", "column_pos"),
            mod_api::CommandArgumentValue::ColumnPos([13, -6])
        );
        assert_eq!(
            value(relative, "look", "rotation"),
            mod_api::CommandArgumentValue::Rotation([55.0, 25.0])
        );
        // A whole `x` and `z` is centred by `vec3`/`vec2` and kept by `vec3_uncentered`/`vec2_uncentered`.
        let absolute = "kinds 5 64 -7 5 64 -7 5 -7 5 -7 0 0 0 0 minecraft:overworld {}";
        assert_eq!(
            value(absolute, "at", "vec3"),
            mod_api::CommandArgumentValue::Vec3([5.5, 64.0, -6.5])
        );
        assert_eq!(
            value(absolute, "by", "vec3_uncentered"),
            mod_api::CommandArgumentValue::Vec3([5.0, 64.0, -7.0])
        );
        assert_eq!(
            value(absolute, "at2", "vec2"),
            mod_api::CommandArgumentValue::Vec2([5.5, -6.5])
        );
        assert_eq!(
            value(absolute, "by2", "vec2_uncentered"),
            mod_api::CommandArgumentValue::Vec2([5.0, -7.0])
        );
    }

    #[test]
    fn a_dimension_the_world_lacks_is_refused_and_an_nbt_argument_is_a_compound() {
        let refusal = dimension_value("minecraft:nowhere", |_| None).unwrap_err();
        assert_eq!(refusal.key, "argument.dimension.invalid");
        let mut expected = horizon_core::nbt::Compound::new();
        expected.insert("answer".into(), horizon_core::nbt::Tag::Byte(42));
        assert_eq!(
            nbt_value("{answer:42b}").unwrap(),
            mod_api::CommandArgumentValue::Nbt(expected)
        );
    }

    #[test]
    fn every_supported_kind_has_a_parser() {
        assert!(
            argument_kinds::KINDS
                .into_iter()
                .all(|kind| parser(kind).is_some())
        );
    }

    /// A test mod's argument type: named machines, one word, completed by prefix.
    struct MachineArgument;

    impl mod_api::CommandArgumentType for MachineArgument {
        fn kind(&self) -> mod_api::CommandArgumentKind {
            mod_api::CommandArgumentKind::Word
        }

        fn parse(&self, input: &str) -> Result<String, mod_api::CommandArgumentError> {
            match input {
                "press" | "furnace" => Ok(input.to_owned()),
                _ => Err(mod_api::CommandArgumentError::new(
                    mod_api::Text::translate(
                        "test.commands.machine.unknown",
                        vec![mod_api::Text::literal(input)],
                    ),
                )),
            }
        }

        fn suggest(
            &self,
            _: Option<&mod_api::CommandSender>,
            prefix: &str,
        ) -> Vec<mod_api::CommandSuggestion> {
            ["press", "furnace"]
                .into_iter()
                .filter(|machine| machine.starts_with(prefix))
                .map(mod_api::CommandSuggestion::new)
                .collect()
        }
    }

    struct HostileArgument;

    impl mod_api::CommandArgumentType for HostileArgument {
        fn kind(&self) -> mod_api::CommandArgumentKind {
            mod_api::CommandArgumentKind::Word
        }
        fn parse(&self, input: &str) -> Result<String, mod_api::CommandArgumentError> {
            if input == "panic" {
                panic!("parser")
            }
            Ok(input.into())
        }
        fn suggest(
            &self,
            _: Option<&mod_api::CommandSender>,
            prefix: &str,
        ) -> Vec<mod_api::CommandSuggestion> {
            match prefix {
                "panic" => panic!("completer"),
                "text" => vec![mod_api::CommandSuggestion::new("a".repeat(32768))],
                "tip" => vec![mod_api::CommandSuggestion::with_tooltip(
                    "ok",
                    "a".repeat(65536),
                )],
                "unicode" => vec![mod_api::CommandSuggestion::with_tooltip(
                    "ok",
                    "\0".repeat(32768),
                )],
                _ => vec![mod_api::CommandSuggestion::with_tooltip(
                    "a".repeat(32767),
                    "a".repeat(65535),
                )],
            }
        }
    }

    #[test]
    fn hostile_argument_callbacks_are_refused_without_losing_the_dispatcher() {
        let arguments: CommandArguments = HashMap::from([(
            "test:hostile".into(),
            Arc::new(HostileArgument) as Arc<dyn mod_api::CommandArgumentType>,
        )]);
        let (tree, _, problems) = super::command_tree(
            &[mod_api::Command::new("probe <value:test:hostile>")],
            |_| false,
            &arguments,
        );
        assert!(problems.is_empty());
        let mut dispatcher = Dispatcher::new();
        register_dispatcher(&mut dispatcher, &tree, "native_mod_command", &arguments);
        let registries = horizon_client::command::Registries::default();
        for prefix in ["panic", "text", "tip", "unicode"] {
            let input = format!("probe {prefix}");
            let parsed = dispatcher.parse(&input, &registries);
            assert_eq!(parsed.executable().is_err(), prefix == "panic");
            let (_, suggestions) = dispatcher.suggestions(&parsed, input.len(), &registries);
            assert!(suggestions.is_empty(), "{prefix}");
        }
        let input = "probe valid";
        let parsed = dispatcher.parse(input, &registries);
        let (_, suggestions) = dispatcher.suggestions(&parsed, input.len(), &registries);
        assert_eq!(suggestions.len(), 1);
        assert_eq!(suggestions[0].text.len(), 32767);
    }

    #[test]
    fn panicking_argument_kind_is_left_out_of_the_tree() {
        struct PanicKind;
        impl mod_api::CommandArgumentType for PanicKind {
            fn kind(&self) -> mod_api::CommandArgumentKind {
                panic!("kind")
            }
            fn parse(&self, _: &str) -> Result<String, mod_api::CommandArgumentError> {
                unreachable!()
            }
            fn suggest(
                &self,
                _: Option<&mod_api::CommandSender>,
                _: &str,
            ) -> Vec<mod_api::CommandSuggestion> {
                unreachable!()
            }
        }
        let arguments: CommandArguments = HashMap::from([(
            "test:panic".into(),
            Arc::new(PanicKind) as Arc<dyn mod_api::CommandArgumentType>,
        )]);
        let (_, _, problems) = super::command_tree(
            &[mod_api::Command::new("probe <value:test:panic>")],
            |_| false,
            &arguments,
        );
        assert_eq!(problems.len(), 1);
        assert!(problems[0].contains("panicked"));
    }

    struct Machines;

    #[mod_api::__subscriptions]
    impl mod_api::Hooks for Machines {
        fn register(&self, r: &mut dyn mod_api::Registrar, _: &mod_api::RegistrationContext) {
            r.register_command_argument("machine", MachineArgument);
        }
    }

    #[test]
    fn a_registered_argument_type_parses_and_completes_its_values() {
        mod_platform::__private::part_tests::install_parts_fixture(&[mod_api::ModEntry::new(
            "test",
            Box::new(Machines),
        )])
        .unwrap();
        let arguments = command_arguments();
        assert!(arguments.contains_key("test:machine"));

        let (tree, _, problems) = super::command_tree(
            &[mod_api::Command::new("machine use <machine:test:machine>")],
            |_| false,
            &arguments,
        );
        assert!(problems.is_empty(), "{problems:?}");
        let machine = &tree["children"]["machine"]["children"]["use"]["children"]["machine"];
        assert_eq!(machine["custom_argument"], "test:machine");
        assert_eq!(machine["suggestions"], "minecraft:ask_server");
        assert_eq!(machine["properties"], json!({"type": "word"}));

        let mut dispatcher = Dispatcher::new();
        register_dispatcher(&mut dispatcher, &tree, "native_mod_command", &arguments);
        let registries = horizon_client::command::Registries::default();
        let parsed = dispatcher.parse("machine use press", &registries);
        let (context, _) = parsed.executable().unwrap();
        assert_eq!(
            context.get("machine"),
            Some(&Arg::Custom {
                kind: "test:machine".into(),
                value: "press".into(),
            })
        );
        assert!(
            dispatcher
                .parse("machine use banana", &registries)
                .executable()
                .is_err(),
            "the mod's parser rejects what it does not know"
        );

        let typed = "machine use pr";
        let parse = dispatcher.parse(typed, &registries);
        let (_, suggestions) = dispatcher.suggestions(&parse, typed.len(), &registries);
        assert_eq!(
            suggestions
                .iter()
                .map(|s| s.text.as_str())
                .collect::<Vec<_>>(),
            ["press"]
        );
    }

    #[test]
    fn the_player_name_kind_completes_names_only_and_refuses_a_selector() {
        let (tree, _, problems) = tree(&[mod_api::Command::new("seen <who:player_name>")]);
        assert!(problems.is_empty(), "{problems:?}");
        let who = &tree["children"]["seen"]["children"]["who"];
        assert_eq!(who["parser"], "minecraft:game_profile");
        assert_eq!(who["suggestions"], "minecraft:ask_server");

        let mut dispatcher = Dispatcher::new();
        register_dispatcher(
            &mut dispatcher,
            &tree,
            "native_mod_command",
            &command_arguments(),
        );
        let registries = horizon_client::command::Registries {
            players: vec!["Alex".into(), "Steve".into()],
            ..Default::default()
        };
        let typed = "seen ";
        let parse = dispatcher.parse(typed, &registries);
        let (_, suggestions) = dispatcher.suggestions(&parse, typed.len(), &registries);
        let texts: Vec<_> = suggestions.iter().map(|s| s.text.as_str()).collect();
        assert_eq!(texts, ["Alex", "Steve"], "no selector is offered");
        let parsed = dispatcher.parse("seen Alex", &registries);
        let (context, _) = parsed.executable().unwrap();
        assert_eq!(
            context.get("who"),
            Some(&Arg::Custom {
                kind: argument_kinds::MOD_ID.into(),
                value: "Alex".into(),
            })
        );
        assert!(
            dispatcher
                .parse("seen @p", &registries)
                .executable()
                .is_err(),
            "a selector is not a name"
        );
    }

    #[test]
    fn the_id_kind_reads_a_free_identifier_with_no_registry() {
        let (tree, _, problems) = tree(&[mod_api::Command::new("map fullrender <world:id>")]);
        assert!(problems.is_empty(), "{problems:?}");
        let world = &tree["children"]["map"]["children"]["fullrender"]["children"]["world"];
        assert_eq!(world["parser"], "minecraft:resource_location");
        assert!(
            world.get("properties").is_none(),
            "ResourceLocationArgument carries no properties"
        );
        // The free `id` has no list of its own: its node asks the server, which answers from the
        // mods' own suggestions (`tab_complete`), so an unmodded client is not left with nothing.
        assert_eq!(world["suggestions"], "minecraft:ask_server");

        let mut dispatcher = Dispatcher::new();
        register_dispatcher(
            &mut dispatcher,
            &tree,
            "native_mod_command",
            &HashMap::new(),
        );
        let registries = horizon_client::command::Registries::default();
        for (line, id) in [
            ("map fullrender minecraft:overworld", "minecraft:overworld"),
            ("map fullrender mymod:custom", "mymod:custom"),
            ("map fullrender overworld", "minecraft:overworld"),
        ] {
            let parsed = dispatcher.parse(line, &registries);
            let (context, _) = parsed.executable().unwrap_or_else(|e| {
                panic!("{line}: {}", e.message.plain());
            });
            assert_eq!(context.get("world"), Some(&Arg::Str(id.into())), "{line}");
        }
        for refused in [
            "map fullrender Minecraft:overworld",
            "map fullrender minecraft:overworld:again",
            "map fullrender 50%stone,50%dirt",
        ] {
            assert!(
                dispatcher.parse(refused, &registries).executable().is_err(),
                "{refused}"
            );
        }
    }

    /// A test mod's argument type for a WorldEdit-style pattern list: the greedy text holds
    /// several tokens, and the completion is for the one being typed.
    struct PatternArgument;

    impl mod_api::CommandArgumentType for PatternArgument {
        fn kind(&self) -> mod_api::CommandArgumentKind {
            mod_api::CommandArgumentKind::Greedy
        }

        fn parse(&self, input: &str) -> Result<String, mod_api::CommandArgumentError> {
            Ok(input.trim().to_owned())
        }

        fn suggest(
            &self,
            _: Option<&mod_api::CommandSender>,
            prefix: &str,
        ) -> Vec<mod_api::CommandSuggestion> {
            let start = prefix.rfind(' ').map_or(0, |space| space + 1);
            ["stone", "dirt"]
                .into_iter()
                .filter(|block| block.starts_with(&prefix[start..]))
                .map(|block| mod_api::CommandSuggestion::new(block).replacing_from(start))
                .collect()
        }
    }

    #[test]
    fn a_greedy_argument_completes_the_token_being_typed() {
        let arguments: CommandArguments = HashMap::from([(
            "test:pattern".into(),
            Arc::new(PatternArgument) as Arc<dyn mod_api::CommandArgumentType>,
        )]);
        let (tree, _, problems) = super::command_tree(
            &[mod_api::Command::new("replace <pattern:test:pattern>")],
            |_| false,
            &arguments,
        );
        assert!(problems.is_empty(), "{problems:?}");
        let mut dispatcher = Dispatcher::new();
        register_dispatcher(&mut dispatcher, &tree, "native_mod_command", &arguments);
        let registries = horizon_client::command::Registries::default();

        // The second token: the range covers it, and the text in front of it is kept.
        let typed = "replace stone st";
        let parse = dispatcher.parse(typed, &registries);
        let (range, suggestions) = dispatcher.suggestions(&parse, typed.len(), &registries);
        assert_eq!(
            suggestions
                .iter()
                .map(|s| s.text.as_str())
                .collect::<Vec<_>>(),
            ["stone"]
        );
        assert_eq!(range, (14, typed.len()), "the token, not the whole text");
        assert_eq!(suggestions[0].apply(typed), "replace stone stone");

        // The first token of the text replaces it whole, as before.
        let typed = "replace dir";
        let parse = dispatcher.parse(typed, &registries);
        let (range, suggestions) = dispatcher.suggestions(&parse, typed.len(), &registries);
        assert_eq!(range, (8, typed.len()));
        assert_eq!(suggestions[0].apply(typed), "replace dirt");
    }

    struct QuestObjectArgument;

    impl mod_api::CommandArgumentType for QuestObjectArgument {
        fn kind(&self) -> mod_api::CommandArgumentKind {
            mod_api::CommandArgumentKind::Quotable
        }

        fn parse(&self, input: &str) -> Result<String, mod_api::CommandArgumentError> {
            Ok(input.to_owned())
        }

        fn suggest(
            &self,
            _: Option<&mod_api::CommandSender>,
            prefix: &str,
        ) -> Vec<mod_api::CommandSuggestion> {
            let typed = prefix.trim_start_matches(['"', '\'']);
            if "Getting Started".starts_with(typed) {
                vec![mod_api::CommandSuggestion::new("\"Getting Started\"")]
            } else {
                Vec::new()
            }
        }
    }

    #[test]
    fn a_string_usage_and_a_quotable_type_read_a_quoted_phrase_before_the_next_argument() {
        let arguments: CommandArguments = HashMap::from([(
            "test:quest".into(),
            Arc::new(QuestObjectArgument) as Arc<dyn mod_api::CommandArgumentType>,
        )]);
        let (tree, _, problems) = super::command_tree(
            &[
                mod_api::Command::new("saytitle <title:string> <count:integer>"),
                mod_api::Command::new("quests open <object:test:quest> <count:integer>"),
            ],
            |_| false,
            &arguments,
        );
        assert!(problems.is_empty(), "{problems:?}");

        let title_node = &tree["children"]["saytitle"]["children"]["title"];
        assert_eq!(title_node["parser"], "brigadier:string");
        assert_eq!(title_node["properties"], json!({"type": "phrase"}));
        assert!(title_node.get("suggestions").is_none());

        let object_node = &tree["children"]["quests"]["children"]["open"]["children"]["object"];
        assert_eq!(object_node["parser"], "brigadier:string");
        assert_eq!(object_node["properties"], json!({"type": "phrase"}));
        assert_eq!(object_node["suggestions"], "minecraft:ask_server");

        // `token:<id>` requires a Word type, not Quotable.
        let (_, _, bad_problems) = super::command_tree(
            &[mod_api::Command::new(
                "quests bad <object:token:test:quest>",
            )],
            |_| false,
            &arguments,
        );
        assert_eq!(bad_problems.len(), 1);

        let mut dispatcher = Dispatcher::new();
        register_dispatcher(&mut dispatcher, &tree, "native_mod_command", &arguments);
        let registries = horizon_client::command::Registries::default();

        for (line, expected) in [
            ("saytitle hello 3", "hello"),
            (r#"saytitle "Some Title" 3"#, "Some Title"),
            (r#"saytitle "a \"b\" \\ c" 3"#, r#"a "b" \ c"#),
            (r#"saytitle "" 3"#, ""),
        ] {
            let parsed = dispatcher.parse(line, &registries);
            let (ctx, _) = parsed.executable().unwrap();
            assert_eq!(ctx.get("title"), Some(&Arg::Str(expected.into())), "{line}");
            assert_eq!(ctx.get("count"), Some(&Arg::Int(3)), "{line}");
        }

        for (line, expected) in [
            ("quests open 0A1B 4", "0A1B"),
            (r##"quests open "#chapter_one" 4"##, "#chapter_one"),
            (r#"quests open 'say "hi"' 4"#, r#"say "hi""#),
            (r#"quests open "" 4"#, ""),
        ] {
            let parsed = dispatcher.parse(line, &registries);
            let (ctx, _) = parsed.executable().unwrap();
            assert_eq!(
                ctx.get("object"),
                Some(&Arg::Custom {
                    kind: "test:quest".into(),
                    value: expected.into(),
                }),
                "{line}"
            );
            assert_eq!(ctx.get("count"), Some(&Arg::Int(4)), "{line}");
        }

        let err = dispatcher
            .parse(r#"quests open "unclosed"#, &registries)
            .executable()
            .unwrap_err();
        assert_eq!(
            err.message.translation_key(),
            Some("parsing.quote.expected.end")
        );
        assert_eq!(err.cursor, r#"quests open "unclosed"#.len());
    }

    #[test]
    #[ignore = "daily"]
    fn mod_command_feedback_broadcast_reaches_operators_and_respects_silence() {
        use super::super::commands::execute::Source;
        use horizon_client::gamerules::Value as RuleValue;
        struct BroadcastMod;
        #[mod_api::__subscriptions]
        impl mod_api::Hooks for BroadcastMod {
            fn register_commands(
                &self,
                _: &mut dyn mod_api::ServerHost,
                event: &mut mod_api::RegisterCommandsEvent<'_>,
            ) {
                event.commands.extend([
                    mod_api::Command::new("announce"),
                    mod_api::Command::new("announce_quietly"),
                ]);
            }
            fn run_mod_command(
                &self,
                host: &mut dyn mod_api::ServerHost,
                event: &mut mod_api::RunModCommandEvent<'_>,
            ) -> mod_api::Flow {
                match event.command.literals.first().map(String::as_str) {
                    Some("announce") => {
                        host.commands()
                            .feedback_broadcast(mod_api::Text::literal("Disbanded team"))
                            .unwrap();
                        mod_api::Flow::Cancel
                    }
                    Some("announce_quietly") => {
                        host.commands()
                            .feedback(mod_api::Text::literal("Quiet line"))
                            .unwrap();
                        mod_api::Flow::Cancel
                    }
                    _ => mod_api::Flow::Continue,
                }
            }
        }
        mod_platform::testing::with_mods(
            vec![mod_api::ModEntry::new("broadcast", Box::new(BroadcastMod))].into(),
            || {
                with_command_sources(|game| {
                    game.build_registries();
                    game.register_native_commands();

                    // Quiet feedback queues no admin broadcast.
                    game.admin_feedback.clear();
                    game.as_guest(12, |game| {
                        assert!(game.run_command("announce_quietly"));
                    })
                    .unwrap();
                    assert!(game.admin_feedback.is_empty());

                    // Broadcast feedback queues an admin line for operators.
                    assert!(
                        game.ui
                            .rules
                            .set("send_command_feedback", RuleValue::Bool(true))
                    );
                    assert!(
                        game.ui
                            .rules
                            .set("log_admin_commands", RuleValue::Bool(true))
                    );
                    game.admin_feedback.clear();
                    game.as_guest(12, |game| {
                        assert!(game.run_command("announce"));
                    })
                    .unwrap();
                    assert_eq!(game.admin_feedback.len(), 1);
                    let (ref line, to_ops, _) = game.admin_feedback[0];
                    assert!(to_ops);
                    assert_eq!(line.translation_key(), Some("chat.type.admin"));

                    // Silent source suppresses both source feedback and admin broadcast.
                    game.admin_feedback.clear();
                    game.chat_capture = Some(Vec::new());
                    let silent = Source {
                        silent: true,
                        ..game.player_source()
                    };
                    game.with_source(silent, |game| {
                        game.native_feedback_broadcast(Text::literal("hidden"));
                    });
                    assert!(game.chat_capture.take().unwrap().is_empty());
                    assert!(game.admin_feedback.is_empty());

                    // Command block with send_command_feedback off still honours
                    // command_block_output and log_admin_commands independently.
                    game.admin_feedback.clear();
                    assert!(
                        game.ui
                            .rules
                            .set("send_command_feedback", RuleValue::Bool(false))
                    );
                    assert!(
                        game.ui
                            .rules
                            .set("command_block_output", RuleValue::Bool(true))
                    );
                    assert!(
                        game.ui
                            .rules
                            .set("log_admin_commands", RuleValue::Bool(true))
                    );
                    if let Some(BlockEntity::CommandBlock(block)) =
                        game.world.block_entities.get_mut(&(1, 64, 1))
                    {
                        block.track_output = true;
                        block.last_output = None;
                    }
                    let block_source = Source {
                        block: Some((1, 64, 1)),
                        silent: false,
                        ..game.server_source()
                    };
                    game.with_source(block_source, |game| {
                        game.native_feedback_broadcast(Text::literal("Block announced"));
                    });
                    if let Some(BlockEntity::CommandBlock(block)) =
                        game.world.block_entities.get(&(1, 64, 1))
                    {
                        assert!(
                            block.last_output.is_none(),
                            "send_command_feedback off suppresses block last_output"
                        );
                    }
                });
            },
        );
    }

    #[test]
    #[ignore = "daily"]
    fn mod_command_invocation_reports_executor_entity_rotation_and_player() {
        type Heard = Arc<std::sync::Mutex<Vec<mod_api::CommandInvocation>>>;
        struct Probe(Heard);
        #[mod_api::__subscriptions]
        impl mod_api::Hooks for Probe {
            fn register_commands(
                &self,
                _: &mut dyn mod_api::ServerHost,
                event: &mut mod_api::RegisterCommandsEvent<'_>,
            ) {
                event.commands.extend([mod_api::Command::new("execprobe")]);
            }
            fn run_mod_command(
                &self,
                _: &mut dyn mod_api::ServerHost,
                event: &mut mod_api::RunModCommandEvent<'_>,
            ) -> mod_api::Flow {
                if event.command.literals.first().map(String::as_str) == Some("execprobe") {
                    self.0.lock().unwrap().push(event.command.clone());
                    return mod_api::Flow::Cancel;
                }
                mod_api::Flow::Continue
            }
        }
        let heard: Heard = Arc::default();
        mod_platform::testing::with_mods(
            vec![mod_api::ModEntry::new(
                "execprobe",
                Box::new(Probe(heard.clone())),
            )]
            .into(),
            || {
                super::super::native_guest_turn_tests::with_guests(|game| {
                    game.build_registries();
                    game.register_native_commands();

                    // Console starts with no entity and zero rotation.
                    assert!(game.native_run_command("execprobe"));
                    // `execute as <player> rotated <yaw> <pitch>` sets entity, player, and rotation.
                    assert!(
                        game.native_run_command("execute as guest12 rotated 45 -15 run execprobe")
                    );

                    let guest12 = game.player(12).unwrap();
                    let heard = heard.lock().unwrap();
                    assert_eq!(heard.len(), 2);

                    assert_eq!(heard[0].entity, None);
                    assert_eq!(heard[0].player(), None);
                    assert_eq!(heard[0].rotation, [0.0, 0.0]);

                    assert_eq!(heard[1].entity, Some(guest12.entity()));
                    assert_eq!(heard[1].player(), Some(guest12));
                    assert_eq!(heard[1].rotation, [45.0, -15.0]);
                });
            },
        );
    }

    /// A test mod's account argument: one token, so `*` and `**` are taken as typed.
    struct TokenArgument;

    impl mod_api::CommandArgumentType for TokenArgument {
        fn kind(&self) -> mod_api::CommandArgumentKind {
            mod_api::CommandArgumentKind::Word
        }

        fn parse(&self, input: &str) -> Result<String, mod_api::CommandArgumentError> {
            Ok(input.to_owned())
        }

        fn suggest(
            &self,
            _: Option<&mod_api::CommandSender>,
            _: &str,
        ) -> Vec<mod_api::CommandSuggestion> {
            Vec::new()
        }
    }

    #[test]
    fn a_token_argument_goes_out_as_a_word_and_is_read_as_a_token_by_the_server() {
        let arguments: CommandArguments = HashMap::from([(
            "test:account".into(),
            Arc::new(TokenArgument) as Arc<dyn mod_api::CommandArgumentType>,
        )]);
        let (tree, _, problems) = super::command_tree(
            &[mod_api::Command::new(
                "eco give <who:token:test:account> <amount:integer>",
            )],
            |_| false,
            &arguments,
        );
        assert!(problems.is_empty(), "{problems:?}");
        let who = &tree["children"]["eco"]["children"]["give"]["children"]["who"];
        assert_eq!(who["parser"], "brigadier:string");
        assert_eq!(who["properties"]["type"], "word");
        assert_eq!(who["token"], true);
        // The same type without the prefix stays a word.
        let (plain, _, problems) = super::command_tree(
            &[mod_api::Command::new("eco give <who:test:account>")],
            |_| false,
            &arguments,
        );
        assert!(problems.is_empty(), "{problems:?}");
        assert!(plain["children"]["eco"]["children"]["give"]["children"]["who"]["token"].is_null());
        let mut dispatcher = Dispatcher::new();
        register_dispatcher(&mut dispatcher, &tree, "native_mod_command", &arguments);
        let registries = horizon_client::command::Registries::default();
        let parsed = dispatcher.parse("eco give ** 7", &registries);
        let (context, _) = parsed.executable().unwrap();
        assert_eq!(
            context.get("who"),
            Some(&Arg::Custom {
                kind: "test:account".into(),
                value: "**".into(),
            })
        );
    }

    /// A test mod's identifier-shaped argument: accepts vanilla identifiers mid-command.
    struct ModifierIdArgument;

    impl mod_api::CommandArgumentType for ModifierIdArgument {
        fn kind(&self) -> mod_api::CommandArgumentKind {
            mod_api::CommandArgumentKind::Id
        }

        fn parse(&self, input: &str) -> Result<String, mod_api::CommandArgumentError> {
            Ok(input.to_owned())
        }

        fn suggest(
            &self,
            _: Option<&mod_api::CommandSender>,
            prefix: &str,
        ) -> Vec<mod_api::CommandSuggestion> {
            ["tconstruct:haste", "tconstruct:luck"]
                .into_iter()
                .filter(|id| id.starts_with(prefix))
                .map(mod_api::CommandSuggestion::new)
                .collect()
        }
    }

    #[test]
    fn an_id_custom_argument_sends_resource_location_parser_and_completes_mid_command() {
        let arguments: CommandArguments = HashMap::from([(
            "test:modifier".into(),
            Arc::new(ModifierIdArgument) as Arc<dyn mod_api::CommandArgumentType>,
        )]);
        let (tree, _, problems) = super::command_tree(
            &[mod_api::Command::new(
                "modifier apply <mod:test:modifier> <level:integer>",
            )],
            |_| false,
            &arguments,
        );
        assert!(problems.is_empty(), "{problems:?}");
        let node = &tree["children"]["modifier"]["children"]["apply"]["children"]["mod"];
        assert_eq!(node["parser"], "minecraft:resource_location");
        assert!(node["properties"].is_null());
        assert_eq!(node["custom_argument"], "test:modifier");
        assert_eq!(node["suggestions"], "minecraft:ask_server");

        // `token:` only applies to Word types.
        let (_, _, token_problems) = super::command_tree(
            &[mod_api::Command::new(
                "modifier apply <mod:token:test:modifier>",
            )],
            |_| false,
            &arguments,
        );
        assert_eq!(token_problems.len(), 1);
        assert!(token_problems[0].contains("needs a Word type"));

        let mut dispatcher = Dispatcher::new();
        register_dispatcher(&mut dispatcher, &tree, "native_mod_command", &arguments);
        let registries = horizon_client::command::Registries::default();
        let parsed = dispatcher.parse("modifier apply tconstruct:haste 2", &registries);
        let (context, _) = parsed.executable().unwrap();
        assert_eq!(
            context.get("mod"),
            Some(&Arg::Custom {
                kind: "test:modifier".into(),
                value: "tconstruct:haste".into(),
            })
        );
        assert_eq!(context.get("level"), Some(&Arg::Int(2)));

        let typed = "modifier apply tconstruct:h";
        let parse = dispatcher.parse(typed, &registries);
        let (range, suggestions) = dispatcher.suggestions(&parse, typed.len(), &registries);
        assert_eq!(range, ("modifier apply ".len(), typed.len()));
        assert_eq!(
            suggestions
                .iter()
                .map(|s| s.text.as_str())
                .collect::<Vec<_>>(),
            ["tconstruct:haste"]
        );
    }

    /// A type whose completion mixes one the text can hold with one it cannot.
    struct MixedOffsets;

    impl mod_api::CommandArgumentType for MixedOffsets {
        fn kind(&self) -> mod_api::CommandArgumentKind {
            mod_api::CommandArgumentKind::Greedy
        }

        fn parse(&self, input: &str) -> Result<String, mod_api::CommandArgumentError> {
            Ok(input.to_owned())
        }

        fn suggest(
            &self,
            _: Option<&mod_api::CommandSender>,
            prefix: &str,
        ) -> Vec<mod_api::CommandSuggestion> {
            vec![
                mod_api::CommandSuggestion::new("stone").replacing_from(0),
                mod_api::CommandSuggestion::new("dirt").replacing_from(prefix.len() + 1),
            ]
        }
    }

    #[test]
    fn a_suggestion_with_an_offset_past_the_text_is_refused_and_the_others_stay() {
        let arguments: CommandArguments = HashMap::from([(
            "test:mixed".into(),
            Arc::new(MixedOffsets) as Arc<dyn mod_api::CommandArgumentType>,
        )]);
        let (tree, _, problems) = super::command_tree(
            &[mod_api::Command::new("fill <blocks:test:mixed>")],
            |_| false,
            &arguments,
        );
        assert!(problems.is_empty(), "{problems:?}");
        let mut dispatcher = Dispatcher::new();
        register_dispatcher(&mut dispatcher, &tree, "native_mod_command", &arguments);
        let registries = horizon_client::command::Registries::default();
        let typed = "fill st";
        let parse = dispatcher.parse(typed, &registries);
        let (_, suggestions) = dispatcher.suggestions(&parse, typed.len(), &registries);
        assert_eq!(
            suggestions
                .iter()
                .map(|s| s.text.as_str())
                .collect::<Vec<_>>(),
            ["stone"],
            "the suggestion past the typed text is left out, never applied"
        );
    }

    #[test]
    fn resource_and_mod_id_kinds_accept_only_known_ids() {
        let mut arguments = command_arguments();
        // The test process loads no package: stand in for one the way `command_arguments` does.
        arguments.insert(
            argument_kinds::MOD_ID.into(),
            Arc::new(mod_api::ChoiceArgument::new(["demo"])),
        );
        let (tree, _, problems) = super::command_tree(
            &[
                mod_api::Command::new("spawnof <kind:resource:minecraft:entity_type>"),
                mod_api::Command::new("about <id:mod_id>"),
                mod_api::Command::new("bad <kind:resource:NotOk>"),
                mod_api::Command::new("worse <kind:resource:a:b:c>"),
                mod_api::Command::new("worst <kind:resource:a/b:c>"),
            ],
            |_| false,
            &arguments,
        );
        assert_eq!(problems.len(), 3, "{problems:?}");
        assert!(
            problems
                .iter()
                .all(|p| p.contains("is not a `namespace:path` resource location")),
            "{problems:?}"
        );
        for refused in ["bad", "worse", "worst"] {
            assert!(tree["children"].get(refused).is_none(), "{refused}");
        }
        let kind = &tree["children"]["spawnof"]["children"]["kind"];
        assert_eq!(kind["parser"], "minecraft:resource_key");
        assert_eq!(
            kind["properties"],
            json!({"registry": "minecraft:entity_type"})
        );
        assert_eq!(
            tree["children"]["about"]["children"]["id"]["custom_argument"],
            argument_kinds::MOD_ID
        );

        let mut dispatcher = Dispatcher::new();
        register_dispatcher(&mut dispatcher, &tree, "native_mod_command", &arguments);
        let registries = horizon_client::command::Registries {
            entity_types: vec!["minecraft:zombie".into()],
            ..Default::default()
        };
        let parsed = dispatcher.parse("spawnof minecraft:zombie", &registries);
        let (context, _) = parsed.executable().unwrap();
        assert_eq!(
            context.get("kind"),
            Some(&Arg::Resource("minecraft:zombie".into()))
        );
        for refused in ["spawnof minecraft:nope", "about no_such_mod"] {
            assert!(
                dispatcher.parse(refused, &registries).executable().is_err(),
                "{refused}"
            );
        }
        let parsed = dispatcher.parse("about demo", &registries);
        let (context, _) = parsed.executable().unwrap();
        let Some(Arg::Custom { kind, value }) = context.get("id").cloned() else {
            panic!("a mod id parses as the built-in custom kind");
        };
        assert_eq!(
            custom_value(&kind, value),
            mod_api::CommandArgumentValue::String("demo".into()),
            "a loaded mod id reaches the mod as its plain string"
        );
    }

    #[test]
    fn resource_or_tag_argument_parses_completes_and_delivers_entered_form() {
        let (tree, _, problems) = tree(&[
            mod_api::Command::new("biome <target:resource_or_tag:minecraft:worldgen/biome>"),
            mod_api::Command::new("bad_rot <target:resource_or_tag:NotARegistry>"),
        ]);
        assert_eq!(problems.len(), 1, "{problems:?}");
        assert!(
            problems[0].contains("is not a `namespace:path` resource location"),
            "{problems:?}"
        );
        assert!(tree["children"].get("bad_rot").is_none());
        let target = &tree["children"]["biome"]["children"]["target"];
        assert_eq!(target["parser"], "minecraft:resource_or_tag_key");
        assert_eq!(
            target["properties"],
            json!({"registry": "minecraft:worldgen/biome"})
        );

        let mut dispatcher = Dispatcher::new();
        register_dispatcher(
            &mut dispatcher,
            &tree,
            "native_mod_command",
            &HashMap::new(),
        );
        let registries = horizon_client::command::Registries::from_export(&json!({
            "by_registry": {
                "minecraft:worldgen/biome": {
                    "ids": ["minecraft:plains", "minecraft:desert"],
                    "tags": ["minecraft:is_ocean"],
                }
            }
        }));

        // Entry id (canonicalised when namespace omitted) -> tag: false
        for (input, expected) in [
            ("biome minecraft:plains", "minecraft:plains"),
            ("biome plains", "minecraft:plains"),
            ("biome mymod:custom_biome", "mymod:custom_biome"),
        ] {
            let parsed = dispatcher.parse(input, &registries);
            let (context, _) = parsed.executable().unwrap();
            let Some(Arg::Resource(raw)) = context.get("target") else {
                panic!("expected resource arg for {input}");
            };
            assert_eq!(
                resource_or_tag_value(raw).unwrap(),
                mod_api::CommandArgumentValue::ResourceOrTag {
                    tag: false,
                    id: mod_api::Identifier::parse(expected).unwrap(),
                },
                "{input}"
            );
        }

        // Tag (with `#`, canonicalised when namespace omitted) -> tag: true, id without `#`
        for (input, expected) in [
            ("biome #minecraft:is_ocean", "minecraft:is_ocean"),
            ("biome #is_ocean", "minecraft:is_ocean"),
            ("biome #mymod:cold", "mymod:cold"),
        ] {
            let parsed = dispatcher.parse(input, &registries);
            let (context, _) = parsed.executable().unwrap();
            let Some(Arg::Resource(raw)) = context.get("target") else {
                panic!("expected resource tag arg for {input}");
            };
            assert_eq!(
                resource_or_tag_value(raw).unwrap(),
                mod_api::CommandArgumentValue::ResourceOrTag {
                    tag: true,
                    id: mod_api::Identifier::parse(expected).unwrap(),
                },
                "{input}"
            );
        }

        // Invalid text is refused.
        for refused in [
            "biome",
            "biome BadUpper",
            "biome #BadUpper",
            "biome a:b:c",
            "biome #a:b:c",
        ] {
            assert!(
                dispatcher.parse(refused, &registries).executable().is_err(),
                "{refused} should be refused"
            );
        }
        // Bare `#` parses as `#minecraft:` in vanilla's key-only parser (so `#` still completes),
        // and value conversion refuses the empty path before a listener runs.
        assert!(resource_or_tag_value("#minecraft:").is_err());

        // Completion offers both `#tags` and entry ids of the named registry.
        let parse = dispatcher.parse("biome ", &registries);
        let offered: Vec<String> = dispatcher
            .client_suggestions(&parse, "biome ".len(), &registries)
            .1
            .into_iter()
            .map(|s| s.text)
            .collect();
        assert!(
            offered.contains(&"#minecraft:is_ocean".to_owned()),
            "expected tag completion in {offered:?}"
        );
        assert!(
            offered.contains(&"minecraft:plains".to_owned()),
            "expected entry completion in {offered:?}"
        );
        assert!(
            offered.contains(&"minecraft:desert".to_owned()),
            "expected entry completion in {offered:?}"
        );

        let tag_parse = dispatcher.parse("biome #", &registries);
        let tag_offered: Vec<String> = dispatcher
            .client_suggestions(&tag_parse, "biome #".len(), &registries)
            .1
            .into_iter()
            .map(|s| s.text)
            .collect();
        assert_eq!(tag_offered, vec!["#minecraft:is_ocean"]);
    }

    /// A `resource_or_tag:<registry>` usage reaches `run_mod_command` end to end: the
    /// dispatcher parse, `resolve_native_command`'s conversion and the hook's argument.
    #[test]
    #[ignore = "daily"]
    fn resource_or_tag_argument_reaches_run_mod_command() {
        struct Biomes(Arc<Mutex<Vec<mod_api::CommandArgumentValue>>>);
        #[mod_api::__subscriptions]
        impl mod_api::Hooks for Biomes {
            fn register_commands(
                &self,
                _: &mut dyn mod_api::ServerHost,
                event: &mut mod_api::RegisterCommandsEvent<'_>,
            ) {
                event.commands.push(mod_api::Command::new(
                    "biome <target:resource_or_tag:minecraft:worldgen/biome>",
                ));
            }

            fn run_mod_command(
                &self,
                _: &mut dyn mod_api::ServerHost,
                event: &mut mod_api::RunModCommandEvent<'_>,
            ) -> mod_api::Flow {
                let Some(value) = event.command.argument("target") else {
                    panic!("expected a target argument");
                };
                self.0.lock().unwrap().push(value.clone());
                mod_api::Flow::Cancel
            }
        }

        let heard = Arc::new(Mutex::new(Vec::new()));
        mod_platform::testing::with_mods(
            vec![mod_api::ModEntry::new(
                "biomes",
                Box::new(Biomes(heard.clone())),
            )]
            .into(),
            || {
                super::super::native_guest_turn_tests::with_guests(|game| {
                    game.build_registries();
                    game.register_native_commands();
                    assert!(game.perform_native_console_command("biome #is_ocean"));
                    assert!(game.perform_native_console_command("biome plains"));
                    // An empty tag path is refused in conversion, before the listener runs:
                    // the captured values below stay at the two deliveries above.
                    game.perform_native_console_command("biome #minecraft:");
                })
            },
        );
        assert_eq!(
            *heard.lock().unwrap(),
            [
                mod_api::CommandArgumentValue::ResourceOrTag {
                    tag: true,
                    id: mod_api::Identifier::parse("minecraft:is_ocean").unwrap(),
                },
                mod_api::CommandArgumentValue::ResourceOrTag {
                    tag: false,
                    id: mod_api::Identifier::parse("minecraft:plains").unwrap(),
                },
            ]
        );
    }

    #[test]
    fn native_usages_parse_with_their_permissions_in_the_server_dispatcher() {
        let (tree, _, problems) = tree(&[
            mod_api::Command::new("warp [name:word]"),
            mod_api::Command::op("warp set <amount:integer>", 2),
            mod_api::Command::new("toggle <enabled:boolean>"),
        ]);
        assert!(problems.is_empty(), "{problems:?}");
        let mut dispatcher = Dispatcher::new();
        register_dispatcher(
            &mut dispatcher,
            &tree,
            "native_mod_command",
            &HashMap::new(),
        );
        let mut registries = horizon_client::command::Registries::default();
        assert!(dispatcher.parse("warp", &registries).executable().is_ok());
        assert!(
            dispatcher
                .parse("warp home", &registries)
                .executable()
                .is_ok()
        );
        assert!(
            dispatcher
                .parse("warp set 7", &registries)
                .executable()
                .is_err()
        );
        registries.permission = 2;
        assert!(
            dispatcher
                .parse("warp set 7", &registries)
                .executable()
                .is_ok()
        );
        assert!(
            dispatcher
                .parse("warp set nope", &registries)
                .executable()
                .is_err()
        );
        assert!(
            dispatcher
                .parse("warp set", &registries)
                .executable()
                .is_err()
        );
        assert!(
            dispatcher
                .parse("toggle true", &registries)
                .executable()
                .is_ok()
        );
        assert!(
            dispatcher
                .parse("toggle maybe", &registries)
                .executable()
                .is_err()
        );
    }

    /// A usage's alias is registered, parsed, listed and run as a root of its own: the dispatcher
    /// takes `t 7`, `command_info` answers `t` as `tool`, and the mod hears the word typed.
    #[test]
    #[ignore = "daily"]
    fn a_registered_alias_is_looked_up_and_runs_the_command() {
        struct Aliased(Arc<Mutex<Vec<(String, i32)>>>);
        #[mod_api::__subscriptions]
        impl mod_api::Hooks for Aliased {
            fn register_commands(
                &self,
                _: &mut dyn mod_api::ServerHost,
                event: &mut mod_api::RegisterCommandsEvent<'_>,
            ) {
                event
                    .commands
                    .push(mod_api::Command::new("tool <n:integer>").alias("t"));
                // Vanilla's `time` is taken: this alias is left out, the command stays.
                event
                    .commands
                    .push(mod_api::Command::new("clock").alias("time"));
            }

            fn run_mod_command(
                &self,
                _: &mut dyn mod_api::ServerHost,
                event: &mut mod_api::RunModCommandEvent<'_>,
            ) -> mod_api::Flow {
                let Some(mod_api::CommandArgumentValue::Integer(n)) = event.command.argument("n")
                else {
                    return mod_api::Flow::Continue;
                };
                self.0
                    .lock()
                    .unwrap()
                    .push((event.command.literals[0].clone(), *n));
                mod_api::Flow::Cancel
            }
        }
        let heard = Arc::new(Mutex::new(Vec::new()));
        mod_platform::testing::with_mods(
            vec![mod_api::ModEntry::new(
                "aliased",
                Box::new(Aliased(heard.clone())),
            )]
            .into(),
            || {
                super::super::native_guest_turn_tests::with_guests(|game| {
                    game.build_registries();
                    game.register_native_commands();
                    let registered = game.native_commands.registered.as_ref().unwrap();
                    assert!(registered.levels.contains_key("tool"));
                    assert!(registered.levels.contains_key("t"));
                    assert_eq!(
                        registered.aliases,
                        HashMap::from([("t".to_owned(), "tool".to_owned())]),
                        "vanilla's `time` is not an alias of `clock`"
                    );
                    let dispatcher = &game.ui.dispatcher.0;
                    for line in ["tool 7", "t 7"] {
                        assert!(
                            dispatcher
                                .parse(line, &game.ui.registries)
                                .executable()
                                .is_ok(),
                            "{line}"
                        );
                    }
                    assert!(
                        dispatcher
                            .parse("t nope", &game.ui.registries)
                            .executable()
                            .is_err()
                    );
                    let info = game.native_command_info("t").unwrap();
                    assert_eq!(info.name, "tool");
                    assert_eq!(info.aliases, ["t"]);
                    assert_eq!(info.usages, ["tool <n:integer>"]);
                    assert!(game.native_command_names().contains(&"t".to_owned()));
                    assert!(game.perform_native_console_command("t 7"));
                    assert!(game.perform_native_console_command("tool 8"));
                });
            },
        );
        assert_eq!(
            *heard.lock().unwrap(),
            [("t".to_owned(), 7), ("tool".to_owned(), 8)]
        );
    }

    #[test]
    #[ignore = "daily"]
    fn command_refresh_rebuilds_the_typed_dispatcher_only_on_request() {
        use std::sync::atomic::AtomicUsize;
        struct ChangingCommands {
            changed: Arc<AtomicBool>,
            registrations: Arc<AtomicUsize>,
        }
        #[mod_api::__subscriptions]
        impl mod_api::Hooks for ChangingCommands {
            fn register_commands(
                &self,
                _: &mut dyn mod_api::ServerHost,
                event: &mut mod_api::RegisterCommandsEvent<'_>,
            ) {
                self.registrations.fetch_add(1, Ordering::Relaxed);
                event.commands.push(mod_api::Command::new(
                    if self.changed.load(Ordering::Relaxed) {
                        "after <n:integer>"
                    } else {
                        "before"
                    },
                ));
            }
            fn player_commands_sent(
                &self,
                _: &mut dyn mod_api::ServerHost,
                event: &mut mod_api::PlayerCommandsSentEvent<'_>,
            ) {
                event.names.retain(|name| name != "before");
            }
        }
        let changed = Arc::new(AtomicBool::new(false));
        let registrations = Arc::new(AtomicUsize::new(0));
        mod_platform::testing::with_mods(
            vec![mod_api::ModEntry::new(
                "refresh",
                Box::new(ChangingCommands {
                    changed: changed.clone(),
                    registrations: registrations.clone(),
                }),
            )]
            .into(),
            || {
                super::super::native_guest_turn_tests::with_guests(|game| {
                    game.build_registries();
                    game.register_native_commands();
                    assert_eq!(registrations.load(Ordering::Relaxed), 1);
                    changed.store(true, Ordering::Relaxed);
                    game.register_native_commands();
                    assert_eq!(registrations.load(Ordering::Relaxed), 1);
                    let registered = game.native_commands.registered.as_ref().unwrap();
                    assert!(registered.levels.contains_key("before"));
                    mod_api::Commands::refresh_commands(game);
                    mod_api::Commands::refresh_commands(game);
                    assert_eq!(
                        registrations.load(Ordering::Relaxed),
                        1,
                        "requests are deferred"
                    );
                    game.register_native_commands();
                    assert!(!game.native_commands.refresh);
                    assert_eq!(
                        registrations.load(Ordering::Relaxed),
                        2,
                        "requests coalesce"
                    );
                    let commands = game.native_commands.registered.as_ref().unwrap();
                    assert!(!commands.levels.contains_key("before"));
                    assert!(commands.levels.contains_key("after"));
                    let dispatcher = &game.ui.dispatcher.0;
                    assert!(
                        dispatcher
                            .parse("after 7", &game.ui.registries)
                            .executable()
                            .is_ok()
                    );
                    assert!(
                        dispatcher
                            .parse("after nope", &game.ui.registries)
                            .executable()
                            .is_err()
                    );
                    assert!(
                        dispatcher
                            .parse("before", &game.ui.registries)
                            .executable()
                            .is_err()
                    );
                    game.register_native_commands();
                    assert_eq!(registrations.load(Ordering::Relaxed), 2);
                    mod_api::Commands::refresh_commands(game);
                    game.register_native_commands();
                    assert_eq!(registrations.load(Ordering::Relaxed), 3);
                    assert!(game.native_commands.level("after").is_some());
                    changed.store(false, Ordering::Relaxed);
                    game.reload_datapacks(false, &game.level.enabled_features.clone())
                        .unwrap();
                    let (sent, received) = std::sync::mpsc::channel();
                    game.lan
                        .as_mut()
                        .unwrap()
                        .hub
                        .update_guest(12, |guest| {
                            guest.sender =
                                horizon_client::lan::PlayerSender::new(sent, Default::default());
                        })
                        .unwrap();
                    game.register_native_commands();
                    let packet = received
                        .try_iter()
                        .flat_map(|out| match out {
                            horizon_client::lan::Out::Packet(body) => vec![body],
                            horizon_client::lan::Out::Packets(bodies) => bodies,
                            horizon_client::lan::Out::Disconnect(_) => {
                                panic!("reload disconnected guest")
                            }
                        })
                        .find_map(|body| {
                            let mut reader = horizon_protocol::buf::Reader::new(&body);
                            let id = reader.varint().unwrap();
                            match C::decode(id, &body[reader.position()..]).unwrap() {
                                C::Commands(packet) => Some(packet),
                                _ => None,
                            }
                        })
                        .expect("reload must deliver a command tree");
                    let names: Vec<_> = packet.nodes[packet.root as usize]
                        .children
                        .iter()
                        .map(|&i| packet.nodes[i as usize].name.as_str())
                        .collect();
                    assert!(!names.is_empty());
                    assert!(
                        !names.contains(&"before"),
                        "new reload root must be filtered"
                    );
                    assert!(!names.contains(&"after"), "old root must be retired");
                })
            },
        );
    }

    #[test]
    #[ignore = "daily"]
    fn direct_player_mod_commands_can_validate_their_own_arguments() {
        #[derive(Default)]
        struct Observations {
            raw: Vec<(u128, String)>,
            cancelled: Vec<String>,
            typed: Vec<i32>,
        }
        struct Commands(Arc<Mutex<Observations>>);

        #[mod_api::__subscriptions]
        impl mod_api::Hooks for Commands {
            fn register_commands(
                &self,
                _: &mut dyn mod_api::ServerHost,
                event: &mut mod_api::RegisterCommandsEvent<'_>,
            ) {
                event
                    .commands
                    .push(mod_api::Command::op("raw <coins:integer>", 3));
            }

            fn registered_player_command(
                &self,
                _: &mut dyn mod_api::ServerHost,
                event: &mut mod_api::RegisteredPlayerCommandEvent<'_>,
            ) -> mod_api::Flow {
                assert_eq!(event.permission, 3);
                self.0
                    .lock()
                    .unwrap()
                    .raw
                    .push((event.player.uuid(), event.raw.to_owned()));
                match event.raw {
                    "raw 3" => mod_api::Flow::Continue,
                    "raw 2" => {
                        event.cancelled = true;
                        mod_api::Flow::Continue
                    }
                    _ => mod_api::Flow::Cancel,
                }
            }

            fn run_mod_command(
                &self,
                _: &mut dyn mod_api::ServerHost,
                event: &mut mod_api::RunModCommandEvent<'_>,
            ) -> mod_api::Flow {
                let Some(mod_api::CommandArgumentValue::Integer(coins)) =
                    event.command.argument("coins")
                else {
                    panic!("expected typed coins");
                };
                self.0.lock().unwrap().typed.push(*coins);
                mod_api::Flow::Cancel
            }
        }

        struct ClearCancellation(Arc<Mutex<Observations>>);
        #[mod_api::__subscriptions]
        impl mod_api::Hooks for ClearCancellation {
            #[listener(receive_cancelled)]
            fn registered_player_command(
                &self,
                _: &mut dyn mod_api::ServerHost,
                event: &mut mod_api::RegisteredPlayerCommandEvent<'_>,
            ) -> mod_api::Flow {
                if event.cancelled {
                    self.0.lock().unwrap().cancelled.push(event.raw.to_owned());
                    event.cancelled = false;
                }
                mod_api::Flow::Continue
            }
        }

        let heard = Arc::new(Mutex::new(Observations::default()));
        mod_platform::testing::with_mods(
            vec![
                mod_api::ModEntry::new("raw_commands", Box::new(Commands(heard.clone()))),
                mod_api::ModEntry::new("clear_cancel", Box::new(ClearCancellation(heard.clone()))),
            ]
            .into(),
            || {
                super::super::native_guest_turn_tests::with_guests(|game| {
                    game.build_registries();
                    game.register_native_commands();
                    game.as_guest(12, |game| {
                        let line = "raw 2147483648";
                        assert!(!game.perform_native_command(12, 0, line));
                        assert!(game.perform_native_command(12, 3, line));
                        assert!(game.perform_native_command(12, 3, "raw 1"));
                        assert!(game.perform_native_command(12, 3, "raw 2"));
                        assert!(game.perform_native_command(12, 3, "raw 3"));
                    })
                    .unwrap();
                    assert!(game.perform_native_console_command("raw 4"));
                })
            },
        );
        let heard = heard.lock().unwrap();
        assert_eq!(
            heard.raw,
            [
                (12, "raw 2147483648".into()),
                (12, "raw 1".into()),
                (12, "raw 2".into()),
                (12, "raw 3".into()),
            ]
        );
        assert_eq!(heard.cancelled, ["raw 2147483648", "raw 1", "raw 2"]);
        assert_eq!(
            heard.typed,
            [3, 4],
            "only the unhandled player command and the console command reach typed dispatch"
        );
    }

    #[test]
    #[ignore = "daily"]
    fn native_mod_command_raw_is_hidden_from_reentrant_hooks() {
        struct Menus(Arc<AtomicBool>);
        #[mod_api::__subscriptions]
        impl mod_api::Hooks for Menus {
            fn register_commands(
                &self,
                _: &mut dyn mod_api::ServerHost,
                event: &mut mod_api::RegisterCommandsEvent<'_>,
            ) {
                event.commands.push(mod_api::Command::new("open_menu"));
            }

            fn run_mod_command(
                &self,
                host: &mut dyn mod_api::ServerHost,
                event: &mut mod_api::RunModCommandEvent<'_>,
            ) -> mod_api::Flow {
                let mod_api::CommandSource::Player { player, .. } = event.source else {
                    panic!("expected a player command");
                };
                assert_eq!(host.mod_command_raw().as_deref(), Some("open_menu"));
                assert!(
                    host.open_menu(
                        player.uuid(),
                        1,
                        mod_api::Text::literal("Test"),
                        Vec::new(),
                        mod_api::MenuReplace::InPlace,
                    )
                    .unwrap()
                    .is_some()
                );
                assert!(self.0.load(Ordering::Relaxed));
                assert_eq!(host.mod_command_raw().as_deref(), Some("open_menu"));
                mod_api::Flow::Cancel
            }

            fn player_container_open(
                &self,
                host: &mut dyn mod_api::ServerHost,
                _: &mut mod_api::PlayerContainerOpenEvent<'_>,
            ) {
                assert_eq!(host.mod_command_raw(), None);
                self.0.store(true, Ordering::Relaxed);
            }
        }

        let opened = Arc::new(AtomicBool::new(false));
        mod_platform::testing::with_mods(
            vec![mod_api::ModEntry::new(
                "menus",
                Box::new(Menus(opened.clone())),
            )]
            .into(),
            || {
                super::super::native_guest_turn_tests::with_guests(|game| {
                    game.build_registries();
                    game.register_native_commands();
                    game.as_guest(12, |game| assert!(game.run_command("open_menu")))
                        .unwrap();
                });
            },
        );
        assert!(opened.load(Ordering::Relaxed));
    }

    #[test]
    #[ignore = "daily"]
    fn nested_native_command_unwind_restores_the_outer_frame() {
        use crate::game::functions::Outcome;
        use horizon_client::datapack::{Function, FunctionLine};
        use mod_api::{CommandSource, PermissionLevel};
        use std::panic::{AssertUnwindSafe, catch_unwind};

        struct Commands;
        #[mod_api::__subscriptions]
        impl mod_api::Hooks for Commands {
            fn register_commands(
                &self,
                _: &mut dyn mod_api::ServerHost,
                event: &mut mod_api::RegisterCommandsEvent<'_>,
            ) {
                event
                    .commands
                    .push(mod_api::Command::new("scoped <message:text>"));
            }

            fn run_mod_command(
                &self,
                host: &mut dyn mod_api::ServerHost,
                event: &mut mod_api::RunModCommandEvent<'_>,
            ) -> mod_api::Flow {
                let raw = host.mod_command_raw();
                if raw.as_deref() == Some("scoped inner") {
                    assert!(matches!(event.source, CommandSource::Console { .. }));
                    panic!("nested listener panic");
                }
                assert!(matches!(
                    event.source,
                    CommandSource::Function { id, permission }
                        if id.to_string() == "test:outer" && *permission == PermissionLevel::Gamemasters
                ));
                match raw.as_deref() {
                    Some("scoped outer") => {
                        let panic = catch_unwind(AssertUnwindSafe(|| {
                            host.commands()
                                .run_command("execute positioned 1 2 3 run scoped inner")
                        }))
                        .unwrap_err();
                        assert_eq!(panic.downcast_ref::<&str>(), Some(&"nested listener panic"));
                        assert_eq!(host.mod_command_raw().as_deref(), Some("scoped outer"));
                    }
                    Some("scoped return  value") => {}
                    _ => panic!("unexpected raw command: {raw:?}"),
                }
                mod_api::Flow::Cancel
            }
        }

        mod_platform::testing::with_mods(
            vec![mod_api::ModEntry::new(
                "scoped_commands",
                Box::new(Commands),
            )]
            .into(),
            || {
                super::super::native_guest_turn_tests::with_guests(|game| {
                    game.build_registries();
                    game.register_native_commands();
                    let function = Function {
                        id: "test:outer".into(),
                        lines: vec![
                            FunctionLine::Command("scoped outer".into()),
                            FunctionLine::Command("return run scoped return  value".into()),
                        ],
                        parameters: Vec::new(),
                    };
                    assert_eq!(
                        game.run_function(&function, None, game.server_source())
                            .unwrap(),
                        Outcome::Value(1)
                    );
                    assert!(game.exec.functions.is_empty());
                    let panic = catch_unwind(AssertUnwindSafe(|| {
                        game.execute_line("scoped inner", game.server_source())
                    }))
                    .unwrap_err();
                    assert_eq!(panic.downcast_ref::<&str>(), Some(&"nested listener panic"));
                    assert!(game.exec.native_command_input.is_none());
                    assert!(game.exec.native_command_raw.is_none());
                    assert!(game.command_source.is_none());
                });
            },
        );
    }

    #[test]
    #[ignore = "daily"]
    fn native_typed_commands_reach_listeners_after_parse_and_source_resolution() {
        use mod_api::{CommandArgumentValue as Value, CommandInvocation};
        struct Commands(
            Arc<Mutex<Vec<(bool, CommandInvocation)>>>,
            Arc<Mutex<Vec<Option<String>>>>,
        );
        impl Commands {
            fn record(&self, console: bool, command: &CommandInvocation) {
                if command.literals == ["typed", "give"] {
                    let Some(Value::Integer(amount)) = command.argument("amount") else {
                        panic!("listener must receive an integer")
                    };
                    let Some(Value::Player(player)) = command.argument("who") else {
                        panic!("listener must receive a resolved player")
                    };
                    assert_ne!(*amount, 0);
                    assert_ne!(player.uuid(), 0);
                }
                self.0.lock().unwrap().push((console, command.clone()));
            }
        }
        #[mod_api::__subscriptions]
        impl mod_api::Hooks for Commands {
            fn register_commands(
                &self,
                _: &mut dyn mod_api::ServerHost,
                event: &mut mod_api::RegisterCommandsEvent<'_>,
            ) {
                event.commands.extend([
                    mod_api::Command::new("typed give <who:player> <amount:integer> [message:text]"),
                    mod_api::Command::new("typed data <word:word> <number:number> <enabled:boolean> <item:item> <pos:block_pos>"),
                    mod_api::Command::new("typed opt [value:integer]"),
                    mod_api::Command::new("/set <x:word>"),
                    mod_api::Command::new("typed repeat <value:player> <value:integer>"),
                    mod_api::Command::new("typed at <pos:vec3>"),
                    mod_api::Command::op("protected <who:player>", 4),
                ]);
            }
            fn run_mod_command(
                &self,
                host: &mut dyn mod_api::ServerHost,
                event: &mut mod_api::RunModCommandEvent<'_>,
            ) -> mod_api::Flow {
                self.record(
                    matches!(event.source, mod_api::CommandSource::Console { .. }),
                    event.command,
                );
                self.1.lock().unwrap().push(host.mod_command_raw());
                mod_api::Flow::Cancel
            }
        }
        let heard = Arc::new(Mutex::new(Vec::new()));
        let raws = Arc::new(Mutex::new(Vec::new()));
        mod_platform::testing::with_mods(
            vec![mod_api::ModEntry::new(
                "typed_commands",
                Box::new(Commands(heard.clone(), raws.clone())),
            )]
            .into(),
            || {
                super::super::native_guest_turn_tests::with_guests(|game| {
                    game.build_registries();
                    game.register_native_commands();
                    let other = game.player(13).unwrap();
                    let acting = game.player(12).unwrap();
                    game.as_guest(12, |game| {
                        for line in [
                            "typed give guest13 nope",
                            "typed give guest13",
                            "typed give missing 7",
                            "typed give @a 7",
                            "typed data word 1 maybe stone ~ ~ ~",
                            "typed data word NaN true stone ~ ~ ~",
                            "typed data word 1 true does_not_exist ~ ~ ~",
                            "typed opt 1 extra",
                        ] {
                            assert!(game.perform_native_command(12, 4, line), "{line}");
                        }
                        let random = game.world.random.state();
                        assert!(!game.perform_native_command(12, 0, "protected @r"));
                        assert_eq!(game.world.random.state(), random, "denied selectors must not resolve");
                        assert!(heard.lock().unwrap().is_empty(), "failed input must not reach listeners");
                        for line in [
                            "typed give guest13 37 hello  typed world",
                            "typed give @s -4",
                            "typed opt",
                            "typed opt 9",
                            "typed data word -1.25 true stone[minecraft:custom_name='\"Rock\"'] ~1 ~2 ~-3",
                            "typed data word 2 false dirt ^0 ^0 ^0",
                        ] {
                            assert!(game.perform_native_command(12, 4, line), "{line}");
                        }
                    }).unwrap();
                    game.spawn = Some(horizon_core::geometry::Vec3::new(10.5, 70.0, -2.5));
                    game.yaw = 45.0;
                    game.pitch = 30.0;
                    for (line, key) in [
                        ("typed give guest13 nope", "parsing.int.expected"),
                        ("typed give missing 1", "argument.entity.notfound.player"),
                    ] {
                        game.chat_capture = Some(Vec::new());
                        assert!(game.perform_native_console_command(line));
                        let output = game.chat_capture.take().unwrap();
                        assert_eq!(
                            output[0].plain(),
                            Text::translate(key, &[]).plain(),
                            "{line}"
                        );
                    }
                    assert!(game.perform_native_console_command("typed give @s 1"));
                    assert_eq!(
                        heard.lock().unwrap().len(),
                        6,
                        "console has no source player"
                    );
                    assert!(game.perform_native_console_command("typed give guest13 11"));
                    assert!(
                        game.perform_native_console_command(
                            "typed data console 3 true dirt ~1 ~2 ~3"
                        )
                    );
                    assert!(game.perform_native_console_command(
                        "typed data console 3 true dirt ^0.5 ^0.5 ^0.5"
                    ));
                    assert!(game.perform_native_console_command("typed repeat guest13 3"));
                    assert!(game.perform_native_console_command("typed at 1 64.25 ~1"));
                    // A point is three numbers: two, or text, is a parse error and is not heard
                    // (the count of 12 heard lines below holds neither).
                    game.perform_native_console_command("typed at 1 64.25");
                    game.perform_native_console_command("typed at 1 up 3");
                    assert!(game.command_source.is_none(), "console source restored");
                    game.as_guest(12, |game| {
                        assert!(game.native_run_command("execute as guest13 run typed opt 13"))
                    })
                    .unwrap();
                    let observations = heard.clone();
                    let heard = heard.lock().unwrap();
                    assert_eq!(heard.len(), 12);
                    let first = &heard[0].1;
                    assert_eq!(first.literals, ["typed", "give"]);
                    let raws = raws.lock().unwrap();
                    assert_eq!(
                        raws[0].as_deref(),
                        Some("typed give guest13 37 hello  typed world")
                    );
                    assert_eq!(raws[11].as_deref(), Some("typed opt 13"));
                    assert_eq!(game.mod_command_raw(), None, "cleared after the listeners");
                    assert_eq!(first.argument("who"), Some(&Value::Player(other)));
                    assert_eq!(first.argument("amount"), Some(&Value::Integer(37)));
                    assert_eq!(
                        first.argument("message"),
                        Some(&Value::String("hello  typed world".into()))
                    );
                    assert_eq!(heard[1].1.argument("who"), Some(&Value::Player(acting)));
                    assert_eq!(heard[1].1.argument("amount"), Some(&Value::Integer(-4)));
                    assert!(heard[1].1.argument("message").is_none());
                    assert!(heard[2].1.arguments.is_empty());
                    assert_eq!(heard[3].1.argument("value"), Some(&Value::Integer(9)));
                    let data = &heard[4].1;
                    assert_eq!(data.argument("word"), Some(&Value::String("word".into())));
                    assert_eq!(data.argument("number"), Some(&Value::Number(-1.25)));
                    assert_eq!(data.argument("enabled"), Some(&Value::Boolean(true)));
                    assert_eq!(data.argument("pos"), Some(&Value::BlockPos([4, 66, 2])));
                    let Some(Value::Item(item)) = data.argument("item") else {
                        panic!("typed item")
                    };
                    assert_eq!(
                        mod_api::__private::item_key_id(item.item()),
                        Some("minecraft:stone")
                    );
                    assert_eq!(item.count(), 1);
                    assert!(item.components().is_some(), "command components retained");
                    assert_eq!(heard[5].1.argument("enabled"), Some(&Value::Boolean(false)));
                    assert_eq!(
                        heard[5].1.argument("pos"),
                        Some(&Value::BlockPos([3, 64, 5]))
                    );
                    assert!(heard[..6].iter().all(|(console, _)| !console));
                    assert!(heard[6..].iter().all(|(console, _)| *console));
                    assert_eq!(heard[6].1.argument("who"), Some(&Value::Player(other)));
                    assert_eq!(heard[6].1.argument("amount"), Some(&Value::Integer(11)));
                    assert_eq!(
                        heard[7].1.argument("pos"),
                        Some(&Value::BlockPos([11, 72, 0]))
                    );
                    assert_eq!(
                        heard[8].1.argument("pos"),
                        Some(&Value::BlockPos([10, 70, -3]))
                    );
                    assert_eq!(heard[9].1.arguments[0].value, Value::Player(other));
                    assert_eq!(heard[9].1.argument("value"), Some(&Value::Integer(3)));
                    // `1 64.25 ~1`: a whole x is a block centre (1.5), y is as typed, and `~1`
                    // is one block from the console's z.
                    assert_eq!(
                        heard[10].1.argument("pos"),
                        Some(&Value::Vec3([1.5, 64.25, -2.0]))
                    );
                    // Both guards go before the guest commands: the listener takes the raw lines' lock too.
                    drop(heard);
                    drop(raws);
                    game.lan
                        .as_mut()
                        .unwrap()
                        .hub
                        .update_guest(12, |g| g.permission = 4)
                        .unwrap();
                    let inventory = game
                        .lan
                        .as_ref()
                        .unwrap()
                        .hub
                        .guest(12)
                        .unwrap()
                        .inventory
                        .clone();
                    game.guest_command(12, "/set stone", None);
                    game.guest_command(12, "typed opt 17", None);
                    game.guest_command(12, "/give guest12 minecraft:stone 1", None);
                    game.run_guest_commands();
                    let heard = observations.lock().unwrap();
                    assert_eq!(heard.len(), 14);
                    assert_eq!(heard[12].1.literals, ["/set"]);
                    assert_eq!(
                        heard[12].1.argument("x"),
                        Some(&Value::String("stone".into()))
                    );
                    assert_eq!(heard[13].1.literals, ["typed", "opt"]);
                    assert_eq!(heard[13].1.argument("value"), Some(&Value::Integer(17)));
                    assert_eq!(
                        game.lan.as_ref().unwrap().hub.guest(12).unwrap().inventory,
                        inventory
                    );
                });
            },
        );
    }

    #[test]
    #[ignore = "daily"]
    fn native_commands_keep_function_block_and_cart_sources() {
        use horizon_client::datapack::{Function, FunctionLine};
        use mod_api::{CommandSource, PermissionLevel as Permission};
        struct Commands(Arc<Mutex<Vec<CommandSource>>>);
        #[mod_api::__subscriptions]
        impl mod_api::Hooks for Commands {
            fn register_commands(
                &self,
                _: &mut dyn mod_api::ServerHost,
                event: &mut mod_api::RegisterCommandsEvent<'_>,
            ) {
                event.commands.extend([
                    mod_api::Command::new("origin"),
                    mod_api::Command::op("denied", 4),
                    mod_api::Command::new("unhandled"),
                ]);
            }
            fn run_mod_command(
                &self,
                host: &mut dyn mod_api::ServerHost,
                event: &mut mod_api::RunModCommandEvent<'_>,
            ) -> mod_api::Flow {
                if event.command.literals == ["unhandled"] {
                    return mod_api::Flow::Continue;
                }
                self.0.lock().unwrap().push(event.source.clone());
                host.commands()
                    .feedback(mod_api::Text::literal("source answer"))
                    .unwrap();
                mod_api::Flow::Cancel
            }
        }
        let heard = Arc::new(Mutex::new(Vec::new()));
        mod_platform::testing::with_mods(
            vec![mod_api::ModEntry::new(
                "origins",
                Box::new(Commands(heard.clone())),
            )]
            .into(),
            || {
                with_command_sources(|game| {
                    game.command_block_tick(BlockPos::new(1, 64, 1));
                    let Some(BlockEntity::CommandBlock(block)) =
                        game.world.block_entities.get(&(1, 64, 1))
                    else {
                        panic!("block missing")
                    };
                    assert_eq!(block.success_count, 1);
                    let source = heard.lock().unwrap()[0].clone();
                    assert!(
                        matches!(source, CommandSource::CommandBlock { position: [1, 64, 1], level, .. } if level == game.dim.key())
                    );
                    assert_eq!(source.permission(), Permission::Gamemasters);
                    assert!(game.perform_cart_command(99));
                    assert_eq!(game.carts[0].command.success_count, 1);
                    assert!(game.carts[0].command.last_output.is_some());
                    assert!(
                        matches!(heard.lock().unwrap().last().unwrap(), CommandSource::CommandBlockMinecart { entity, .. } if entity.id() == 99)
                    );
                    game.chat_capture = Some(Vec::new());
                    let mut function = Function {
                        id: "test:inner".into(),
                        lines: vec![
                            FunctionLine::Command("execute positioned 2 64 3 run origin".into()),
                            FunctionLine::Command("denied".into()),
                        ],
                        parameters: vec![],
                    };
                    game.ensure_datapacks();
                    game.fns
                        .store
                        .functions
                        .insert(function.id.clone(), function.clone());
                    function.id = "test:outer".into();
                    function.lines = vec![FunctionLine::Command("function test:inner".into())];
                    let before = heard.lock().unwrap().len();
                    game.run_function(&function, None, game.server_source())
                        .unwrap();
                    assert_eq!(heard.lock().unwrap().len(), before + 1);
                    assert!(
                        matches!(heard.lock().unwrap().last().unwrap(), CommandSource::Function { id, permission } if id.to_string() == "test:inner" && *permission == Permission::Gamemasters)
                    );
                    assert!(
                        game.chat_capture.take().unwrap().is_empty(),
                        "functions suppress both success and failure"
                    );
                    assert!(game.exec.functions.is_empty());
                    game.ui.registries.permission = 4;
                    assert!(!game.run_command("unhandled"));
                    assert!(game.run_command(
                        "execute store result storage test:result value int 1 run origin"
                    ));
                    assert!(
                        game.run_command(
                            "execute if data storage test:result {value:1} run origin"
                        )
                    );
                });
            },
        );
    }

    #[test]
    #[ignore = "daily"]
    fn native_mod_command_failure_message_reports_error_and_zero_store_result() {
        struct Commands;
        #[mod_api::__subscriptions]
        impl mod_api::Hooks for Commands {
            fn register_commands(
                &self,
                host: &mut dyn mod_api::ServerHost,
                event: &mut mod_api::RegisterCommandsEvent<'_>,
            ) {
                // Outside a `run_mod_command` listener no failure is recorded.
                assert!(
                    !host
                        .mod_command_fail(mod_api::Text::literal("Too early"))
                        .unwrap()
                );
                event.commands.extend([
                    mod_api::Command::new("failcmd"),
                    mod_api::Command::new("okcmd"),
                    mod_api::Command::new("unhandledcmd"),
                ]);
            }

            fn run_mod_command(
                &self,
                host: &mut dyn mod_api::ServerHost,
                event: &mut mod_api::RunModCommandEvent<'_>,
            ) -> mod_api::Flow {
                match event.command.literals.first().map(String::as_str) {
                    Some("failcmd") => {
                        assert!(
                            host.mod_command_fail(mod_api::Text::literal("Custom failure reason"))
                                .unwrap()
                        );
                        // The first failure wins: a second call records nothing.
                        assert!(
                            !host
                                .mod_command_fail(mod_api::Text::literal("Later failure reason"))
                                .unwrap()
                        );
                        mod_api::Flow::Cancel
                    }
                    Some("okcmd") => mod_api::Flow::Cancel,
                    _ => mod_api::Flow::Continue,
                }
            }
        }

        struct SecondListener(Arc<std::sync::atomic::AtomicUsize>);
        #[mod_api::__subscriptions]
        impl mod_api::Hooks for SecondListener {
            fn run_mod_command(
                &self,
                _: &mut dyn mod_api::ServerHost,
                _: &mut mod_api::RunModCommandEvent<'_>,
            ) -> mod_api::Flow {
                self.0.fetch_add(1, Ordering::Relaxed);
                mod_api::Flow::Continue
            }
        }

        let second_calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        mod_platform::testing::with_mods(
            vec![
                mod_api::ModEntry::new("cmd_fail", Box::new(Commands)),
                mod_api::ModEntry::new(
                    "cmd_second",
                    Box::new(SecondListener(second_calls.clone())),
                ),
            ]
            .into(),
            || {
                super::super::native_guest_turn_tests::with_guests(|game| {
                    game.build_registries();
                    game.register_native_commands();
                    game.ui.registries.permission = 4;

                    // Loud failure: red failure feedback, no second listener dispatch.
                    game.chat_capture = Some(Vec::new());
                    assert!(!game.run_command("failcmd"));
                    let loud = game.chat_capture.take().unwrap();
                    assert_eq!(
                        loud,
                        vec![
                            Text::empty()
                                .append(Text::literal("Custom failure reason"))
                                .with_color(horizon_client::text::RED)
                        ]
                    );
                    assert_eq!(second_calls.load(Ordering::Relaxed), 0);

                    // Silent failure: output suppressed, still fails.
                    game.chat_capture = Some(Vec::new());
                    assert!(!game.run_command_quietly("failcmd"));
                    assert!(game.chat_capture.take().unwrap().is_empty());

                    // `execute store result` and `execute store success` both write 0 on failure.
                    assert!(game.run_command("data modify storage test:fail res set value 7"));
                    assert!(game.run_command("data modify storage test:fail suc set value 7"));
                    assert!(!game.run_command(
                        "execute store result storage test:fail res int 1 run failcmd"
                    ));
                    assert!(
                        game.run_command("execute if data storage test:fail {res:0} run okcmd")
                    );
                    assert!(!game.run_command(
                        "execute store success storage test:fail suc int 1 run failcmd"
                    ));
                    assert!(
                        game.run_command("execute if data storage test:fail {suc:0} run okcmd")
                    );

                    // Handled command without failure stays Ok(1).
                    game.chat_capture = Some(Vec::new());
                    assert!(
                        game.run_command(
                            "execute store result storage test:ok res int 1 run okcmd"
                        )
                    );
                    assert!(game.chat_capture.take().unwrap().is_empty());
                    assert!(game.run_command("execute if data storage test:ok {res:1} run okcmd"));

                    // Unhandled command without failure keeps unknown-command error and result 0.
                    game.chat_capture = Some(Vec::new());
                    assert!(!game.run_command("unhandledcmd"));
                    let unknown = game.chat_capture.take().unwrap();
                    assert_eq!(
                        unknown,
                        vec![
                            Text::empty()
                                .append(Text::tr("command.unknown.command", &[]))
                                .with_color(horizon_client::text::RED)
                        ]
                    );
                    assert_eq!(second_calls.load(Ordering::Relaxed), 1);
                });
            },
        );
    }

    #[test]
    #[ignore = "daily"]
    fn native_unauthorized_commands_never_reach_the_listener() {
        struct Commands(Arc<Mutex<Vec<mod_api::CommandInvocation>>>);
        #[mod_api::__subscriptions]
        impl mod_api::Hooks for Commands {
            fn register_commands(
                &self,
                _: &mut dyn mod_api::ServerHost,
                event: &mut mod_api::RegisterCommandsEvent<'_>,
            ) {
                event.commands.extend([
                    mod_api::Command::op("foo [value:integer]", 4),
                    mod_api::Command::new("foo bar"),
                    mod_api::Command::op("choice <a:integer>", 4),
                    mod_api::Command::new("choice <a:integer> bar"),
                    mod_api::Command::new("choice <b:word>"),
                ]);
            }
            fn run_mod_command(
                &self,
                _: &mut dyn mod_api::ServerHost,
                event: &mut mod_api::RunModCommandEvent<'_>,
            ) -> mod_api::Flow {
                self.0.lock().unwrap().push(event.command.clone());
                mod_api::Flow::Cancel
            }
        }
        let heard = Arc::new(Mutex::new(Vec::new()));
        let mods = vec![mod_api::ModEntry::new(
            "commands",
            Box::new(Commands(heard.clone())),
        )]
        .into();
        mod_platform::testing::with_mods(mods, || {
            super::super::native_entity_refs::tests::with_game(|game| {
                super::super::native_item_places::tests::open_to_lan(game);
                game.register_native_commands();
                game.lan.as_mut().unwrap().hub.guests.push(player_guest());
                for line in ["foo", "foo 7", "foo nope"] {
                    assert!(game.perform_native_command(1, 0, line));
                }
                assert!(
                    heard.lock().unwrap().is_empty(),
                    "denied usages must not call a mod"
                );
                assert!(game.perform_native_command(1, 0, "foo bar"));
                assert!(game.perform_native_command(1, 4, "foo"));
                assert!(game.perform_native_command(1, 4, "foo 7"));
                for line in ["choice 7", "choice 7 bar", "choice text"] {
                    assert!(game.perform_native_command(1, 0, line));
                }
                let heard = heard.lock().unwrap();
                assert_eq!(heard.len(), 6);
                assert_eq!(heard[0].literals, ["foo", "bar"]);
                assert_eq!(heard[1].literals, ["foo"]);
                assert!(heard[1].arguments.is_empty());
                assert_eq!(heard[2].literals, ["foo"]);
                assert_eq!(
                    heard[2].argument("value"),
                    Some(&mod_api::CommandArgumentValue::Integer(7))
                );
                assert_eq!(heard[3].literals, ["choice"]);
                assert!(heard[3].argument("a").is_none());
                assert_eq!(
                    heard[3].argument("b"),
                    Some(&mod_api::CommandArgumentValue::String("7".into()))
                );
                assert_eq!(heard[4].literals, ["choice", "bar"]);
                assert_eq!(
                    heard[4].argument("a"),
                    Some(&mod_api::CommandArgumentValue::Integer(7))
                );
                assert_eq!(heard[5].literals, ["choice"]);
                assert_eq!(
                    heard[5].argument("b"),
                    Some(&mod_api::CommandArgumentValue::String("text".into()))
                );
            });
        });
    }

    #[test]
    fn native_executable_permissions_do_not_follow_public_descendants() {
        for optional in [false, true] {
            for reverse in [false, true] {
                let admin = if optional {
                    "foo [value:integer]"
                } else {
                    "foo"
                };
                let mut commands = vec![
                    mod_api::Command::op(admin, 4),
                    mod_api::Command::new("foo bar"),
                ];
                if reverse {
                    commands.reverse();
                }
                let (tree, _, problems) = tree(&commands);
                assert!(problems.is_empty(), "{problems:?}");
                let mut dispatcher = Dispatcher::new();
                register_dispatcher(
                    &mut dispatcher,
                    &tree,
                    "native_mod_command",
                    &HashMap::new(),
                );
                for permission in 0..=4 {
                    let registries = horizon_client::command::Registries {
                        permission,
                        ..Default::default()
                    };
                    for line in ["foo", "foo bar", "foo 7"] {
                        let allowed =
                            line == "foo bar" || permission == 4 && (line == "foo" || optional);
                        assert_eq!(
                            dispatcher.parse(line, &registries).executable().is_ok(),
                            allowed,
                            "{commands:?}, level {permission}, {line}"
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn native_public_prefixes_do_not_open_admin_children() {
        for reverse in [false, true] {
            let mut commands = vec![
                mod_api::Command::new("foo"),
                mod_api::Command::op("foo bar", 4),
            ];
            if reverse {
                commands.reverse();
            }
            let (tree, _, problems) = tree(&commands);
            assert!(problems.is_empty(), "{problems:?}");
            let mut dispatcher = Dispatcher::new();
            register_dispatcher(
                &mut dispatcher,
                &tree,
                "native_mod_command",
                &HashMap::new(),
            );
            for permission in 0..=4 {
                let registries = horizon_client::command::Registries {
                    permission,
                    ..Default::default()
                };
                assert!(dispatcher.parse("foo", &registries).executable().is_ok());
                assert_eq!(
                    dispatcher
                        .parse("foo bar", &registries)
                        .executable()
                        .is_ok(),
                    permission == 4
                );
            }
        }
    }

    #[test]
    fn native_shared_executable_prefix_takes_its_lowest_usage_level() {
        for reverse in [false, true] {
            let mut commands = vec![
                mod_api::Command::op("foo [value:integer]", 4),
                mod_api::Command::op("foo", 2),
            ];
            if reverse {
                commands.reverse();
            }
            let (tree, _, problems) = tree(&commands);
            assert!(problems.is_empty(), "{problems:?}");
            let mut dispatcher = Dispatcher::new();
            register_dispatcher(
                &mut dispatcher,
                &tree,
                "native_mod_command",
                &HashMap::new(),
            );
            for permission in 0..=4 {
                let registries = horizon_client::command::Registries {
                    permission,
                    ..Default::default()
                };
                assert_eq!(
                    dispatcher.parse("foo", &registries).executable().is_ok(),
                    permission >= 2
                );
                assert_eq!(
                    dispatcher.parse("foo 7", &registries).executable().is_ok(),
                    permission == 4
                );
            }
        }
    }

    #[test]
    fn native_rejected_usage_cannot_open_an_executable_prefix() {
        let (tree, _, problems) = tree(&[
            mod_api::Command::op("foo <value:integer>", 4),
            mod_api::Command::new("foo [value:word]"),
        ]);
        assert_eq!(problems.len(), 1);
        let mut dispatcher = Dispatcher::new();
        register_dispatcher(
            &mut dispatcher,
            &tree,
            "native_mod_command",
            &HashMap::new(),
        );
        for permission in 0..=4 {
            let registries = horizon_client::command::Registries {
                permission,
                ..Default::default()
            };
            assert!(dispatcher.parse("foo", &registries).executable().is_err());
            assert!(
                dispatcher
                    .parse("foo hello", &registries)
                    .executable()
                    .is_err()
            );
            assert_eq!(
                dispatcher.parse("foo 7", &registries).executable().is_ok(),
                permission == 4
            );
        }
    }

    #[test]
    fn a_command_takes_its_lowest_level() {
        let (t, levels, _) = tree(&[
            mod_api::Command::new("warp [name:word]"),
            mod_api::Command::op("warp set <name:word>", 2),
        ]);
        assert_eq!(levels["warp"], 0);
        assert!(t["children"]["warp"].get("permissions").is_none());
        let set = &t["children"]["warp"]["children"]["set"];
        assert_eq!(set["permissions"]["permission"]["level"], "gamemasters");
    }

    #[test]
    fn bad_usages_and_vanilla_names_are_left_out() {
        let (t, levels, problems) = tree(&[
            mod_api::Command::new("give <x:integer>"),
            mod_api::Command::new("a [x:integer] <y:integer>"),
            mod_api::Command::new("b <x:text> <y:word>"),
            mod_api::Command::new("c <x:colour>"),
            mod_api::Command::new("<x:integer>"),
            mod_api::Command::new("b.d"),
            mod_api::Command::new("d <x:integer>"),
            mod_api::Command::new("d <x:word>"),
        ]);
        assert_eq!(problems.len(), 7, "{problems:?}");
        assert_eq!(levels.keys().collect::<Vec<_>>(), ["d"]);
        assert_eq!(
            t["children"]["d"]["children"]["x"]["parser"],
            "brigadier:integer"
        );
        let (none, levels, _) = tree(&[]);
        assert!(none.is_null() && levels.is_empty());
    }

    /// Brigadier's literals keep their case: Crash Utilities' `cu callItemClear` registers and runs
    /// as written, and `cu callitemclear` doesn't.
    #[test]
    fn literal_words_keep_their_case() {
        let (t, levels, problems) = tree(&[mod_api::Command::new("cu callItemClear")]);
        assert!(problems.is_empty(), "{problems:?}");
        assert_eq!(levels.keys().collect::<Vec<_>>(), ["cu"]);
        assert_eq!(
            t["children"]["cu"]["children"]["callItemClear"]["type"],
            "literal"
        );
        let arguments = command_arguments();
        let mut dispatcher = Dispatcher::new();
        register_dispatcher(&mut dispatcher, &t, "native_mod_command", &arguments);
        let registries = horizon_client::command::Registries::default();
        let parsed = dispatcher.parse("cu callItemClear", &registries);
        let (context, _) = parsed.executable().expect("`cu callItemClear` runs");
        assert_eq!(context.literals, ["cu", "callItemClear"]);
        assert!(
            dispatcher
                .parse("cu callitemclear", &registries)
                .executable()
                .is_err()
        );
    }

    /// WorldEdit-style `//set`: the usage `/set <x:word>` (typed `//set` with the chat slash) is a
    /// root literal `/set` with its argument, and the server dispatches it as typed.
    #[test]
    fn a_first_word_may_start_with_one_slash() {
        let (t, levels, problems) = tree(&[mod_api::Command::new("/set <x:word>")]);
        assert!(problems.is_empty(), "{problems:?}");
        assert_eq!(levels.keys().collect::<Vec<_>>(), ["/set"]);
        assert_eq!(t["children"]["/set"]["type"], "literal");
        assert_eq!(t["children"]["/set"]["children"]["x"]["type"], "argument");
        for refused in ["//x", "/", "/ <x:word>", "a /b", "a /"] {
            let (_, levels, problems) = tree(&[mod_api::Command::new(refused)]);
            assert!(levels.is_empty(), "{refused}");
            assert!(
                problems.len() == 1 && problems[0].contains("is not a command word"),
                "{refused}: {problems:?}"
            );
        }
        let arguments = command_arguments();
        let mut dispatcher = Dispatcher::new();
        register_dispatcher(&mut dispatcher, &t, "native_mod_command", &arguments);
        let registries = horizon_client::command::Registries::default();
        let parsed = dispatcher.parse("/set stone", &registries);
        let (context, _) = parsed.executable().expect("`//set stone` runs");
        assert_eq!(context.literals, ["/set"]);
        assert_eq!(context.get("x"), Some(&Arg::Str("stone".into())));
        assert!(
            dispatcher
                .parse("set stone", &registries)
                .executable()
                .is_err()
        );
    }
}

#[cfg(test)]
pub(super) mod fake_action_tests {
    use super::super::Game;
    use super::super::native_entity_refs::tests::with_game;
    use super::{Acting, ActionOutcome, ActionRefused, FakeEffect, PlayerAction};
    use horizon_client::items::ItemStack;
    use mod_api::PlayerActionSetup;
    use mod_api::{BlockHit, Hand, PlayerRef};
    use std::sync::Arc;

    /// A server with a real guest (uuid 1) and a fake (uuid 2) standing at (0.5, 64, 0.5) on
    /// a stone floor, holding `item`, in game mode `mode`: the fake's handle and both conns.
    pub(in crate::game) fn fake(
        game: &mut Game<'_>,
        item: Option<&str>,
        mode: i32,
    ) -> (PlayerRef, u32, u32) {
        super::super::bossbars::audience_tests::add_real_and_fake(game);
        game.options.dedicated = Some(Vec::new());
        for (x, z) in (-1..=1).flat_map(|x| (-1..=1).map(move |z| (x, z))) {
            let mut chunk = horizon_client::chunk::Chunk::empty(x, z);
            chunk.lit = true;
            game.world.chunks.insert((x, z), Arc::new(chunk));
        }
        let stone = game
            .pack
            .assets
            .registry
            .default_state("minecraft:stone")
            .unwrap();
        for x in -3..=3 {
            for z in -3..=3 {
                game.world.set(x, 63, z, stone).unwrap();
            }
        }
        let level = game.level(game.dim.id()).unwrap();
        let player = game.fake_player(level, 2, "fake").unwrap();
        let host = game.lan.as_mut().unwrap();
        let conn = |uuid| {
            host.hub
                .guests
                .iter()
                .find(|g| g.uuid == uuid)
                .unwrap()
                .conn
        };
        let (fake, real) = (conn(2), conn(1));
        host.hub.guests.update_all(|g| {
            g.position = [0.5, 64.0, 0.5];
            g.game_mode = mode;
            g.abilities.update_for_mode(mode);
            g.inventory[g.selected] = item.map(|i| ItemStack::new(i, 1));
        });
        (player, fake, real)
    }

    fn place(game: &mut Game<'_>, pos: [i32; 3], state: &str) {
        // `name[key=value,...]`, as a command writes a state.
        let (name, props) = state.split_once('[').unwrap_or((state, "]"));
        let properties = props
            .trim_end_matches(']')
            .split(',')
            .filter_map(|kv| kv.split_once('='))
            .map(|(k, v)| (k.into(), v.into()))
            .collect();
        let state = horizon_world::chunk::BlockState {
            name: name.into(),
            properties,
        };
        let id = game.pack.assets.registry.resolve(&state).unwrap();
        game.world.set(pos[0], pos[1], pos[2], id).unwrap();
    }

    /// A click on the top of the block at `pos`.
    fn on_top(pos: [i32; 3]) -> PlayerAction {
        let [x, y, z] = pos.map(f64::from);
        PlayerAction::UseOn {
            hand: Hand::Main,
            pos,
            hit: BlockHit::new([x + 0.5, y + 1.0, z + 0.5], [0, 1, 0], false),
        }
    }

    use super::super::{
        boats::Boat, minecarts::CART_KEY_Y, minecarts::CartKind, minecarts::Minecart,
        respawn_anchor::RespawnConfig, stations::Kind, stations::Station,
    };

    fn held(game: &Game<'_>, uuid: u128) -> Option<ItemStack> {
        let host = game.lan.as_ref().unwrap();
        let g = host.hub.guests.iter().find(|g| g.uuid == uuid).unwrap();
        g.inventory[g.selected].clone()
    }

    /// A wandering trader at `at`, entity id `id`, and its handle.
    fn trader(game: &mut Game<'_>, id: u32, at: [f64; 3]) -> mod_api::EntityRef {
        let kind = game
            .res
            .mob_types()
            .get("minecraft:wandering_trader")
            .unwrap()
            .clone();
        let [x, y, z] = at;
        game.mobs.push(horizon_client::mobs::Mob::new(
            id,
            kind,
            horizon_core::geometry::Vec3::new(x, y, z),
            0.0,
        ));
        mod_api::EntityRef::new(game.native_lifecycle.epoch().unwrap(), id)
    }

    /// A fake player's use on a trader frees it again: the session the use
    /// opened closes through the merchant's own close path, so the trader is
    /// not left trading and the next use opens it as the first did.
    #[test]
    #[ignore = "daily"]
    fn a_trader_a_fake_player_used_trades_with_the_next_one() {
        with_game(|game| {
            let (player, ..) = fake(game, Some("minecraft:stick"), 0);
            let id = 6000;
            let target = trader(game, id, [2.5, 64.0, 0.5]);
            let interact = PlayerAction::InteractOn {
                hand: Hand::Main,
                target,
                location: [0.0, 0.5, 0.0],
            };
            assert_eq!(
                game.player_perform_action(player, interact),
                Ok(ActionOutcome::Consumed)
            );
            let mob = game.mobs.iter().find(|m| m.id == id).unwrap();
            // With no offers the menu never opens, and this test would say nothing.
            let offers = mob.extra.trade.as_ref().map_or(0, |t| t.offers.len());
            assert!(offers > 0, "a wandering trader has offers");
            assert!(!mob.extra.flag2, "the trader is not left trading");
            assert!(game.station.is_none(), "the session is not left open");
            assert_eq!(
                game.player_perform_action(player, interact),
                Ok(ActionOutcome::Consumed),
                "the next use opens it again",
            );
        });
    }

    /// A chest minecart, a hopper minecart and a chest boat: the items stay
    /// on the vehicle, and the menu's stand-in is out of the level, where a
    /// transfer would edit it instead of the vehicle.
    #[test]
    #[ignore = "daily"]
    fn a_vehicles_chest_a_fake_player_used_keeps_its_items_and_no_stand_in() {
        with_game(|game| {
            let (player, fake_conn, _) = fake(game, None, 0);
            let at = horizon_core::geometry::Vec3::new(2.5, 64.0, 0.5);
            let diamonds = Some(ItemStack::new("minecraft:diamond", 5));
            let mut vehicles = Vec::new();
            for (id, kind) in [(6100, CartKind::Chest), (6101, CartKind::Hopper)] {
                let mut cart = Minecart::new(id, kind, at);
                cart.items[3] = diamonds.clone();
                vehicles.push((id, false));
                game.carts.push(cart);
            }
            let mut boat = Boat::new(6102, "oak".into(), at, 0.0).with_chest();
            boat.items[3] = diamonds.clone();
            // ChestBoat.interact opens the chest for a sneaking player.
            vehicles.push((6102, true));
            game.boats.push(boat);

            for (id, sneaking) in vehicles {
                let target = mod_api::EntityRef::new(game.native_lifecycle.epoch().unwrap(), id);
                let interact = PlayerAction::InteractOn {
                    hand: Hand::Main,
                    target,
                    location: [0.0, 0.5, 0.0],
                };
                // Twice: the second use is the next one finding it as it was.
                for _ in 0..2 {
                    game.lan
                        .as_mut()
                        .unwrap()
                        .hub
                        .update_guest(fake_conn, |guest| guest.sneaking = sneaking)
                        .unwrap();
                    assert_eq!(
                        game.player_perform_action(player, interact),
                        Ok(ActionOutcome::Consumed)
                    );
                    let key = (i32::MAX - 15, CART_KEY_Y, id as i32);
                    assert!(
                        game.world.block_entities.get(&key).is_none(),
                        "vehicle {id} left a stand-in",
                    );
                    assert!(game.container.is_none());
                    let items = game
                        .carts
                        .iter()
                        .find(|c| c.id == id)
                        .map(|c| &c.items)
                        .or_else(|| game.boats.iter().find(|b| b.id == id).map(|b| &b.items))
                        .unwrap();
                    assert_eq!(items[3], diamonds, "vehicle {id} lost its items");
                }
            }
        });
    }

    /// A real guest keeps its vehicle menu over a cart a fake player then
    /// uses: the refused open closes only a stand-in nobody is looking at,
    /// and the staging does not reset what the viewer's menu is editing.
    #[test]
    #[ignore = "daily"]
    fn a_viewer_keeps_the_vehicle_menu_a_fake_player_used() {
        use horizon_client::containers::BlockEntity;
        use horizon_client::lan::menu::Slots;
        with_game(|game| {
            let (player, fake_conn, real_conn) = fake(game, None, 0);
            let at = horizon_core::geometry::Vec3::new(2.5, 64.0, 0.5);
            let mut cart = Minecart::new(6110, CartKind::Chest, at);
            cart.items[3] = Some(ItemStack::new("minecraft:diamond", 5));
            game.carts.push(cart);
            let gi = game
                .lan
                .as_ref()
                .unwrap()
                .hub
                .guests
                .iter()
                .position(|g| g.conn == real_conn)
                .unwrap();
            game.lan
                .as_mut()
                .unwrap()
                .hub
                .update_guest(real_conn, |guest| guest.position = [0.5, 64.0, 0.5])
                .unwrap();
            assert_eq!(
                game.guest_interact(real_conn, gi, 6110, Hand::Main, [2.5, 64.5, 0.5]),
                Ok(true),
                "the guest's use opens the vehicle's menu",
            );
            let key = (i32::MAX - 15, CART_KEY_Y, 6110);
            let viewer = |game: &Game<'_>| {
                game.lan
                    .as_ref()
                    .unwrap()
                    .hub
                    .guest(real_conn)
                    .unwrap()
                    .menu
                    .as_ref()
                    .is_some_and(|m| m.slots == Slots::Block(key))
            };
            assert!(viewer(game), "the guest's use opened the vehicle's menu");
            assert!(game.world.block_entities.contains_key(&key));
            // The viewer's live edit: its menu's clicks write through to the
            // stand-in (`source.write` after every click).
            let emerald = Some(ItemStack::new("minecraft:emerald", 2));
            if let Some(horizon_client::containers::BlockEntity::Chest(items)) =
                game.world.block_entities.get_mut(&key)
            {
                items[4] = emerald.clone();
            }
            let target = mod_api::EntityRef::new(game.native_lifecycle.epoch().unwrap(), 6110);
            assert_eq!(
                game.player_perform_action(
                    player,
                    PlayerAction::InteractOn {
                        hand: Hand::Main,
                        target,
                        location: [0.0, 0.5, 0.0],
                    },
                ),
                Ok(ActionOutcome::Consumed)
            );
            assert!(viewer(game), "the fake's use kept the viewer's menu");
            assert!(
                game.world.block_entities.contains_key(&key),
                "the fake's use kept the stand-in the menu backs",
            );
            let BlockEntity::Chest(items) = &game.world.block_entities[&key] else {
                unreachable!()
            };
            assert_eq!(items[3], Some(ItemStack::new("minecraft:diamond", 5)));
            assert_eq!(items[4], emerald, "the staging kept the viewer's edit");
            game.guest_close_all(real_conn);
            assert!(!game.world.block_entities.contains_key(&key));
            let items = &game.carts.iter().find(|c| c.id == 6110).unwrap().items;
            assert_eq!(
                items[3],
                Some(ItemStack::new("minecraft:diamond", 5)),
                "the viewer's close put the items back",
            );
            assert_eq!(items[4], emerald, "the viewer's edit reached the vehicle");
            assert!(
                game.lan
                    .as_ref()
                    .unwrap()
                    .hub
                    .guest(fake_conn)
                    .unwrap()
                    .menu
                    .is_none()
            );
        });
    }

    /// A fake player's click on a shulker box or an ender chest is refused
    /// at the open: no open count climbs, no stand-in chest enters the level
    /// and no lid opens.
    #[test]
    #[ignore = "daily"]
    fn a_shulker_box_and_an_ender_chest_a_fake_player_used_are_left_shut() {
        with_game(|game| {
            let (player, ..) = fake(game, None, 0);
            let shulker = [1, 64, 0];
            place(game, shulker, "minecraft:shulker_box");
            let count =
                |game: &Game<'_>| game.be_anims.shulkers.get(&shulker).map(|s| s.open_count);
            assert_eq!(
                game.player_perform_action(player, on_top(shulker)),
                Ok(ActionOutcome::EffectBlocked(FakeEffect::Menu))
            );
            assert!(
                count(game).is_none_or(|c| c == 0),
                "the use is refused at the open, nothing opened"
            );
            assert!(game.container.is_none());
            assert_eq!(
                game.player_perform_action(player, on_top(shulker)),
                Ok(ActionOutcome::EffectBlocked(FakeEffect::Menu)),
                "the next use is refused the same way",
            );
            assert!(
                count(game).is_none_or(|c| c == 0),
                "the count doesn't climb"
            );

            let diamonds = Some(ItemStack::new("minecraft:diamond", 5));
            game.ender_items[0] = diamonds.clone();
            let ender = [2, 64, 0];
            place(game, ender, "minecraft:ender_chest");
            let key = (ender[0], ender[1], ender[2]);
            // A raw block state has no stand-in. Establish the closed state
            // whose preservation this refused action is meant to check.
            game.open_ender_chest(key);
            game.close_ender_chest();
            game.container = None;
            assert_eq!(
                game.player_perform_action(player, on_top(ender)),
                Ok(ActionOutcome::EffectBlocked(FakeEffect::Menu))
            );
            assert!(game.ender_open.is_none());
            match game.world.block_entities.get(&key) {
                Some(horizon_client::chunk::block_entity::BlockEntity::Chest(items)) => assert!(
                    items.iter().all(Option::is_none),
                    "the player's items stayed"
                ),
                other => panic!("the ender chest lost its block entity: {other:?}"),
            }
            assert_eq!(
                game.ender_items[0], diamonds,
                "the server's own ender items changed"
            );
            assert!(!game.lid_openers.contains_key(&key), "its lid stayed open");
        });
    }

    /// Each field holds a value the use can't have written, so a swap that
    /// forgets one fails whether the use changed it or not.
    #[test]
    #[ignore = "daily"]
    fn the_servers_own_player_state_comes_back_after_a_fake_use() {
        with_game(|game| {
            let (player, ..) = fake(game, None, 0);
            let dim = game.dim;
            let config = RespawnConfig {
                dim,
                pos: [1, 2, 3],
                yaw: 0.0,
                pitch: 0.0,
                forced: false,
            };
            let spawn = horizon_core::geometry::Vec3::new(1.0, 2.0, 3.0);
            game.station = Some(Station::new_kind(Kind::Anvil, [4, 5, 6]));
            game.craft_table = Some([7, 8, 9]);
            game.experience.level = 7;
            game.respawn_config = Some(config);
            game.spawn = Some(spawn);
            // An ender inventory left open goes back while the fake player
            // acts, and its stand-in returns afterwards, as a guest's turn does.
            let stand_in = (12, 64, 8);
            game.open_ender_chest(stand_in);
            game.container = None;

            place(game, [1, 64, 0], "minecraft:crafting_table");
            assert_eq!(
                game.player_perform_action(player, on_top([1, 64, 0])),
                Ok(ActionOutcome::EffectBlocked(FakeEffect::Menu))
            );
            assert_eq!(
                game.station.as_ref().map(|s| (s.kind, s.pos)),
                Some((Kind::Anvil, [4, 5, 6])),
            );
            assert_eq!(game.craft_table, Some([7, 8, 9]));
            assert_eq!(game.experience.level, 7);
            assert_eq!(game.respawn_config, Some(config));
            assert_eq!(game.spawn, Some(spawn));
            assert_eq!(game.ender_open.map(|(k, _)| k), Some(stand_in));
            assert!(game.world.block_entities.get(&stand_in).is_some());

            let setup = PlayerActionSetup::new(
                Some(crate::game::api_values::test_snapshot(&ItemStack::new(
                    "minecraft:fishing_rod",
                    1,
                ))),
                [0.5, 64.0 + f64::from(1.62_f32), 0.5],
                0.0,
                0.0,
                false,
            );
            let rod = player
                .perform_action_scoped(game, PlayerAction::UseItem { hand: Hand::Main }, setup)
                .unwrap();
            assert_eq!(rod.outcome, ActionOutcome::Consumed, "the rod casts");
            assert!(game.hook.is_none(), "no hook is left for nobody to reel in");
        });
    }

    #[test]
    #[ignore = "daily"]
    fn scoped_fake_player_attack_starts_fully_charged() {
        with_game(|game| {
            let (player, ..) = fake(game, None, 0);
            let kind = game.res.mob_types().get("minecraft:cow").unwrap().clone();
            game.mobs.push(horizon_client::mobs::Mob::new(
                5001,
                kind,
                horizon_core::geometry::Vec3::new(2.0, 64.0, 0.5),
                0.0,
            ));
            let target = game.entity(5001).unwrap();
            let setup = PlayerActionSetup::new(
                Some(crate::game::api_values::test_snapshot(&ItemStack::new(
                    "minecraft:diamond_sword",
                    1,
                ))),
                [0.5, 64.0 + f64::from(1.62_f32), 0.5],
                -90.0,
                0.0,
                false,
            );
            let result = player
                .perform_action_scoped(game, PlayerAction::Attack { target }, setup)
                .unwrap();
            assert_eq!(result.outcome, ActionOutcome::Consumed);
            let cow = game.mobs.iter().find(|m| m.id == 5001).unwrap();
            // A fully charged diamond sword deals 7.0 damage to a 10.0-HP cow (leaving 3.0);
            // an uncharged attack at attack_ticks == 0 would deal only a small fraction.
            assert!(
                (cow.health - 3.0).abs() < 0.01,
                "expected full-charge diamond sword hit leaving 3.0 HP, got {}",
                cow.health
            );
        });
    }

    #[test]
    #[ignore = "daily"]
    fn a_fake_uses_items_through_the_players_own_path() {
        // A log on stone: placed, one used up.
        with_game(|game| {
            let (player, ..) = fake(game, Some("minecraft:oak_log"), 0);
            assert_eq!(
                game.player_perform_action(player, on_top([1, 63, 0])),
                Ok(ActionOutcome::Consumed)
            );
            let level = game.level(game.dim.id()).unwrap();
            let log = game.level_block_property(level, [1, 64, 0], "axis");
            assert_eq!(log.as_deref(), Some("y"), "placed on a top face, standing");
            assert_eq!(held(game, 2), None);
        });
        // A bucket clicked on a block passes, as vanilla's does (BucketItem has no useOn), and
        // empties when used, by its ray from the eyes (looking straight down here).
        with_game(|game| {
            let (player, ..) = fake(game, Some("minecraft:water_bucket"), 0);
            game.lan.as_mut().unwrap().hub.guests.update_all(|g| {
                g.pitch = 90.0;
            });
            assert_eq!(
                game.player_perform_action(player, on_top([1, 63, 0])),
                Ok(ActionOutcome::Passed)
            );
            let water = PlayerAction::UseItem { hand: Hand::Main };
            assert_eq!(
                game.player_perform_action(player, water),
                Ok(ActionOutcome::Consumed)
            );
            let level = game.level(game.dim.id()).unwrap();
            assert_eq!(
                game.level_block(level, [0, 64, 0])
                    .and_then(mod_api::__private::block_key_id),
                Some("minecraft:water")
            );
            assert_eq!(
                held(game, 2).map(|s| s.item.to_string()).as_deref(),
                Some("minecraft:bucket")
            );
        });
        // A pearl thrown into the air: one used up.
        with_game(|game| {
            let (player, ..) = fake(game, Some("minecraft:ender_pearl"), 0);
            let pearl = PlayerAction::UseItem { hand: Hand::Main };
            assert_eq!(
                game.player_perform_action(player, pearl),
                Ok(ActionOutcome::Consumed)
            );
            assert_eq!(held(game, 2), None);
        });
    }

    /// A zombie standing at `at`, entity id `id`, and its handle.
    fn zombie(game: &mut Game<'_>, id: u32, at: [f64; 3]) -> mod_api::EntityRef {
        let kind = game
            .res
            .mob_types()
            .get("minecraft:zombie")
            .unwrap()
            .clone();
        let [x, y, z] = at;
        game.mobs.push(horizon_client::mobs::Mob::new(
            id,
            kind,
            horizon_core::geometry::Vec3::new(x, y, z),
            0.0,
        ));
        mod_api::EntityRef::new(game.native_lifecycle.epoch().unwrap(), id)
    }

    fn health(game: &Game<'_>, id: u32) -> f32 {
        game.mobs.iter().find(|m| m.id == id).unwrap().health
    }

    #[test]
    #[ignore = "daily"]
    fn scoped_fake_use_returns_items_and_restores_persistent_state() {
        with_game(|game| {
            let (player, conn, _) = fake(game, Some("minecraft:diamond"), 1);
            game.lan
                .as_mut()
                .unwrap()
                .hub
                .update_guest(conn, |guest| {
                    guest.yaw = 31.0;
                    guest.pitch = 12.0;
                    guest.selected = 3;
                    guest.inventory[3] = Some(ItemStack::new("minecraft:emerald", 4));
                    guest.offhand = Some(ItemStack::new("minecraft:apple", 2));
                    guest.sneaking = true;
                    guest.previous_game_mode = Some(3);
                    guest.motion.as_mut().unwrap().shift_key_down = true;
                })
                .unwrap();
            game.lan
                .as_mut()
                .unwrap()
                .play
                .get_mut(&conn)
                .unwrap()
                .cooldowns
                .add("minecraft:bucket".into(), 100);
            let kind = game.res.mob_types().get("minecraft:cow").unwrap().clone();
            game.mobs.push(horizon_client::mobs::Mob::new(
                5000,
                kind,
                horizon_core::geometry::Vec3::new(2.0, 64.0, 0.5),
                0.0,
            ));
            let target = game.entity(5000).unwrap();
            let setup = PlayerActionSetup::new(
                Some(crate::game::api_values::test_snapshot(&ItemStack::new(
                    "minecraft:bucket",
                    2,
                ))),
                [0.5, 64.0 + f64::from(1.62_f32), 0.5],
                170.0,
                -15.0,
                false,
            );
            let action = PlayerAction::InteractOn {
                hand: Hand::Main,
                target,
                location: [0.0, 0.5, 0.0],
            };
            let result = player.perform_action_scoped(game, action, setup).unwrap();
            assert_eq!(result.outcome, ActionOutcome::Consumed);
            assert_eq!(
                result.held,
                Some(crate::game::api_values::test_snapshot(&ItemStack::new(
                    "minecraft:bucket",
                    1
                )))
            );
            assert_eq!(
                result.other,
                vec![crate::game::api_values::test_snapshot(&ItemStack::new(
                    "minecraft:milk_bucket",
                    1
                ))]
            );
            let guest = game.lan.as_ref().unwrap().hub.guest(conn).unwrap();
            assert_eq!(guest.position, [0.5, 64.0, 0.5]);
            assert_eq!(
                (guest.yaw, guest.pitch, guest.selected, guest.game_mode),
                (31.0, 12.0, 3, 1)
            );
            assert_eq!(guest.previous_game_mode, Some(3));
            assert_eq!(guest.offhand, Some(ItemStack::new("minecraft:apple", 2)));
            assert_eq!(
                guest.inventory[3],
                Some(ItemStack::new("minecraft:emerald", 4))
            );
            assert!(guest.sneaking && guest.motion.as_ref().unwrap().shift_key_down);
            let level = game.level(game.dim.id()).unwrap();
            assert_eq!(game.fake_player(level, 2, "fake"), Some(player));
            // The original cooldown is still in force, not the temporary action's timer.
            assert!(
                game.lan.as_ref().unwrap().play[&conn]
                    .cooldowns
                    .is_on_cooldown("minecraft:bucket")
            );
            assert_eq!(game.lan.as_ref().unwrap().hub.guests.len(), 2);
        });
    }

    #[test]
    #[ignore = "daily"]
    fn scoped_fake_use_restores_the_persistent_menu_owner() {
        with_game(|game| {
            let (player, conn, _) = fake(game, Some("minecraft:diamond"), 1);
            let mut menu = Box::new(horizon_client::menu::Menu::new(
                horizon_client::menu::Kind::Inventory,
            ));
            menu.carried = Some(ItemStack::new("minecraft:stick", 3));
            let owner = (&*menu) as *const horizon_client::menu::Menu;
            *game
                .lan
                .as_mut()
                .unwrap()
                .menus
                .entry(conn)
                .or_default()
                .crafting
                .inventory = Some(menu);
            place(game, [1, 64, 0], "minecraft:chest");
            let setup = PlayerActionSetup::new(
                Some(crate::game::api_values::test_snapshot(&ItemStack::new(
                    "minecraft:oak_log",
                    1,
                ))),
                [0.5, 64.0 + f64::from(1.62_f32), 0.5],
                0.0,
                90.0,
                false,
            );
            let result = game
                .player_perform_action_scoped(player, on_top([1, 64, 0]), setup)
                .unwrap();
            assert_eq!(
                result.outcome,
                ActionOutcome::EffectBlocked(FakeEffect::Menu)
            );
            let restored = game.lan.as_ref().unwrap().menus[&conn]
                .crafting
                .inventory
                .as_ref()
                .unwrap();
            assert_eq!((&**restored) as *const horizon_client::menu::Menu, owner);
            assert_eq!(restored.carried, Some(ItemStack::new("minecraft:stick", 3)));
        });
    }

    #[test]
    #[ignore = "daily"]
    fn scoped_fake_use_uses_viewpoint_secondary_use_and_restores_on_refusal() {
        with_game(|game| {
            let (player, conn, _) = fake(game, Some("minecraft:diamond"), 1);
            let setup = |item, sneaking| {
                PlayerActionSetup::new(
                    Some(crate::game::api_values::test_snapshot(&ItemStack::new(
                        item, 1,
                    ))),
                    [0.5, 64.0 + f64::from(1.62_f32), 0.5],
                    0.0,
                    90.0,
                    sneaking,
                )
            };
            // Air use rays from the supplied eyes/look, not the persistent fake's view.
            let mut viewpoint = setup("minecraft:water_bucket", false);
            viewpoint.eye = [2.5, 64.0 + f64::from(1.62_f32), 2.5];
            viewpoint.yaw = 117.0;
            let result = game
                .player_perform_action_scoped(
                    player,
                    PlayerAction::UseItem { hand: Hand::Main },
                    viewpoint,
                )
                .unwrap();
            assert_eq!(result.outcome, ActionOutcome::Consumed);
            assert_eq!(
                result.held,
                Some(crate::game::api_values::test_snapshot(&ItemStack::new(
                    "minecraft:bucket",
                    1
                )))
            );
            let level = game.level(game.dim.id()).unwrap();
            assert_eq!(
                game.level_block(level, [2, 64, 2])
                    .and_then(mod_api::__private::block_key_id),
                Some("minecraft:water")
            );
            place(game, [1, 64, 0], "minecraft:chest");
            let result = game
                .player_perform_action_scoped(
                    player,
                    on_top([1, 64, 0]),
                    setup("minecraft:oak_log", false),
                )
                .unwrap();
            assert_eq!(
                result.outcome,
                ActionOutcome::EffectBlocked(FakeEffect::Menu)
            );
            let result = game
                .player_perform_action_scoped(
                    player,
                    on_top([1, 64, 0]),
                    setup("minecraft:oak_log", true),
                )
                .unwrap();
            assert_eq!(result.outcome, ActionOutcome::Consumed);
            assert_eq!(
                result.held, None,
                "survival placement consumes the temporary stack"
            );
            assert_eq!(
                game.level_block(level, [1, 65, 0])
                    .and_then(mod_api::__private::block_key_id),
                Some("minecraft:oak_log")
            );
            assert_eq!(
                game.player_perform_action_scoped(
                    player,
                    on_top([40, 63, 0]),
                    setup("minecraft:oak_log", false)
                ),
                Err(ActionRefused::OutOfReach)
            );
            let mut invalid = setup("minecraft:oak_log", false);
            invalid.eye[0] = f64::NAN;
            assert_eq!(
                game.player_perform_action_scoped(player, on_top([1, 63, 0]), invalid),
                Err(ActionRefused::InvalidSetup)
            );
            let real = game.player(1).unwrap();
            assert_eq!(
                game.player_perform_action_scoped(
                    real,
                    on_top([1, 63, 0]),
                    setup("minecraft:oak_log", false)
                ),
                Err(ActionRefused::NotFake)
            );
            let acting = Acting::start(&game.fake_action);
            assert_eq!(
                game.player_perform_action_scoped(
                    player,
                    on_top([1, 63, 0]),
                    setup("minecraft:oak_log", false)
                ),
                Err(ActionRefused::Busy)
            );
            drop(acting);
            assert_eq!(held(game, 2), Some(ItemStack::new("minecraft:diamond", 1)));
            let guest = game.lan.as_ref().unwrap().hub.guest(conn).unwrap();
            assert_eq!(guest.game_mode, 1);
            assert_eq!(guest.position, [0.5, 64.0, 0.5]);
        });
    }

    #[test]
    #[ignore = "daily"]
    fn fake_entity_interaction_checks_targets_and_does_not_use_items_in_air() {
        with_game(|game| {
            let (player, ..) = fake(game, Some("minecraft:ender_pearl"), 0);
            let near = zombie(game, 5000, [2.0, 64.0, 0.5]);
            let far = zombie(game, 5001, [20.0, 64.0, 0.5]);
            let interact = |target| PlayerAction::InteractOn {
                hand: Hand::Main,
                target,
                location: [0.0; 3],
            };
            assert_eq!(
                game.player_perform_action(player, interact(near)),
                Ok(ActionOutcome::Passed)
            );
            assert_eq!(
                held(game, 2),
                Some(ItemStack::new("minecraft:ender_pearl", 1))
            );
            assert!(game.creatures.projectiles.is_empty());
            assert_eq!(
                game.player_perform_action(player, interact(far)),
                Err(ActionRefused::OutOfReach)
            );
            assert_eq!(
                game.player_perform_action(player, interact(player.entity())),
                Err(ActionRefused::InvalidTarget)
            );
            let stale = mod_api::EntityRef::new(mod_api::WorldEpoch::new(0), near.id());
            assert_eq!(
                game.player_perform_action(player, interact(stale)),
                Err(ActionRefused::InvalidTarget)
            );
        });
    }

    /// A hook that panics inside a scoped action leaves the fake on its own body: its
    /// inventory, menus and play state are back once the panic has passed.
    #[test]
    #[ignore = "daily"]
    fn a_panic_inside_a_scoped_action_puts_the_fake_back() {
        use mod_api::{Flow, Hooks, HostSide, RightClickBlockEvent};
        #[derive(Default)]
        struct Boom;
        #[mod_api::horizon_mod]
        impl Hooks for Boom {
            fn right_click_block(&self, _: HostSide, _: &mut RightClickBlockEvent) -> Flow {
                panic!("a mod's hook fails mid-action");
            }
        }
        mod_platform::testing::with_mods(
            vec![mod_api::ModEntry::new("boom", Box::new(Boom))].into(),
            || {
                with_game(|game| {
                    let (player, conn, _) = fake(game, Some("minecraft:diamond"), 0);
                    let setup = PlayerActionSetup::new(
                        Some(crate::game::api_values::test_snapshot(&ItemStack::new(
                            "minecraft:oak_log",
                            1,
                        ))),
                        [0.5, 64.0 + f64::from(1.62_f32), 0.5],
                        0.0,
                        0.0,
                        false,
                    );
                    let panicked = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                        game.player_perform_action_scoped(player, on_top([1, 63, 0]), setup)
                    }));
                    assert!(panicked.is_err(), "the hook's panic goes on");
                    assert_eq!(held(game, 2), Some(ItemStack::new("minecraft:diamond", 1)));
                    let guest = game.lan.as_ref().unwrap().hub.guest(conn).unwrap();
                    assert_eq!(guest.position, [0.5, 64.0, 0.5]);
                    assert!(game.lan.as_ref().unwrap().play.contains_key(&conn));
                    assert!(!game.fake_action.acting());
                });
            },
        );
    }

    #[test]
    #[ignore = "daily"]
    fn scoped_fake_use_hooks_see_the_setup_and_fail_is_not_consumed() {
        use mod_api::{Flow, Hooks, HostSide, RightClickBlockEvent};
        use std::sync::atomic::{AtomicBool, Ordering};
        #[derive(Default)]
        struct Deny(Arc<AtomicBool>);
        #[mod_api::horizon_mod]
        impl Hooks for Deny {
            fn right_click_block(&self, host: HostSide, event: &mut RightClickBlockEvent) -> Flow {
                let HostSide::Server(host) = host else {
                    panic!("server action");
                };
                assert_eq!(event.click.player, 2);
                let entity = host.entity(event.click.player_entity_id as u32).unwrap();
                assert_eq!(entity.rotation(host), Some([123.0, 17.0]));
                assert_eq!(
                    entity.eye_position(host),
                    Some([0.5, 64.0 + f64::from(1.62_f32), 0.5])
                );
                assert_eq!(entity.is_shift_key_down(host), Some(true));
                self.0.store(true, Ordering::Relaxed);
                *event.cancellation_result = mod_api::InteractionResult::Fail;
                Flow::Cancel
            }
        }
        let heard = Arc::new(AtomicBool::new(false));
        mod_platform::testing::with_mods(
            vec![mod_api::ModEntry::new(
                "deny",
                Box::new(Deny(heard.clone())),
            )]
            .into(),
            || {
                with_game(|game| {
                    let (player, ..) = fake(game, Some("minecraft:diamond"), 0);
                    game.use_failed = true;
                    let result = player
                        .perform_action_scoped(
                            game,
                            on_top([1, 63, 0]),
                            PlayerActionSetup::new(
                                Some(crate::game::api_values::test_snapshot(&ItemStack::new(
                                    "minecraft:oak_log",
                                    1,
                                ))),
                                [0.5, 64.0 + f64::from(1.62_f32), 0.5],
                                123.0,
                                17.0,
                                true,
                            ),
                        )
                        .unwrap();
                    assert!(
                        heard.load(Ordering::Relaxed),
                        "normal Host-bearing hook ran"
                    );
                    assert_eq!(result.outcome, ActionOutcome::Passed);
                    assert_eq!(
                        result.held,
                        Some(crate::game::api_values::test_snapshot(&ItemStack::new(
                            "minecraft:oak_log",
                            1
                        )))
                    );
                    assert!(game.use_failed, "outer per-action flag restored");
                    let level = game.level(game.dim.id()).unwrap();
                    assert_eq!(
                        game.level_block(level, [1, 64, 0])
                            .and_then(mod_api::__private::block_key_id),
                        Some("minecraft:air")
                    );
                    assert_eq!(held(game, 2), Some(ItemStack::new("minecraft:diamond", 1)));
                });
            },
        );
    }

    #[test]
    #[ignore = "daily"]
    fn mob_target_setters_refuse_persistent_and_acting_fakes() {
        with_game(|game| {
            let (player, conn, _) = fake(game, None, 0);
            let entity = zombie(game, 5000, [2.0, 64.0, 0.5]);
            let mob = game.mob(entity).unwrap();
            let target = game.living(player.entity()).unwrap();
            assert!(!mob.set_target(game, Some(target)));
            assert_eq!(mob.target(game), None);
            assert_eq!(
                game.as_guest(conn, |g| mob.set_target(g, Some(target))),
                Some(false)
            );
            assert_eq!(mob.target(game), None);
            assert!(!game.lan.as_ref().unwrap().mob_players.contains_key(&5000));
        });
    }

    #[test]
    #[ignore = "daily"]
    fn a_fake_attacks_through_the_players_own_path() {
        with_game(|game| {
            let (player, fake_conn, _) = fake(game, None, 0);
            game.lan.as_mut().unwrap().hub.guests.update_all(|g| {
                g.yaw = -90.0;
            });
            // A fist does 1 (the attack damage attribute's base), scaled by the attack strength
            // of a player that hasn't waited (`getAttackStrengthScale(0.5)`: 0.5 of a 5-tick
            // delay, 0.1, so 0.2 + 0.1² × 0.8 = 0.208), then by a zombie's 2 armour
            // (`CombatRules.getDamageAfterAbsorb`: 1 - (2 - 0.208 / 2) / 25).
            let near = zombie(game, 5000, [2.0, 64.0, 0.5]);
            let full = health(game, 5000);
            assert_eq!(
                game.player_perform_action(player, PlayerAction::Attack { target: near }),
                Ok(ActionOutcome::Consumed)
            );
            let dealt = 0.208f32 * (1.0 - (2.0 - 0.208 / 2.0) / 25.0);
            assert!((full - health(game, 5000) - dealt).abs() < 1e-4);
            // No mob takes the fake as the player to answer.
            let bound = game.lan.as_ref().unwrap().mob_players.get(&5000).copied();
            assert_ne!(bound, Some(fake_conn));
            assert_eq!(bound, None);
            // Ten blocks off is past the attack range; the fake itself isn't a target, nor is
            // an id no entity has.
            let far = zombie(game, 5001, [10.5, 64.0, 0.5]);
            assert_eq!(
                game.player_perform_action(player, PlayerAction::Attack { target: far }),
                Err(ActionRefused::OutOfReach)
            );
            assert_eq!(health(game, 5001), full);
            assert_eq!(
                game.player_perform_action(
                    player,
                    PlayerAction::Attack {
                        target: player.entity()
                    }
                ),
                Err(ActionRefused::InvalidTarget)
            );
            let nobody = mod_api::EntityRef::new(game.native_lifecycle.epoch().unwrap(), 6000);
            assert_eq!(
                game.player_perform_action(player, PlayerAction::Attack { target: nobody }),
                Err(ActionRefused::InvalidTarget)
            );
        });
    }

    /// A listener on `attack_entity` records the target's health where the hook
    /// runs; with `cancel` set it vetoes the blow.
    struct AttackWatcher {
        seen: std::sync::Arc<std::sync::Mutex<Vec<f32>>>,
        cancel: std::sync::Arc<std::sync::atomic::AtomicBool>,
    }

    #[mod_api::__subscriptions]
    impl mod_api::Hooks for AttackWatcher {
        fn attack_entity(
            &self,
            host: &mut dyn mod_api::ServerHost,
            event: &mut mod_api::AttackEntityEvent<'_>,
        ) -> mod_api::Flow {
            let health = u32::try_from(event.entity)
                .ok()
                .and_then(|id| host.entity(id))
                .and_then(|entity| host.living(entity))
                .and_then(|living| living.health(host))
                .expect("the watcher's target is a live zombie");
            self.seen.lock().unwrap().push(health);
            if self.cancel.load(std::sync::atomic::Ordering::Relaxed) {
                return mod_api::Flow::Cancel;
            }
            mod_api::Flow::Continue
        }
    }

    /// `attack_entity` runs at `Player.attack`'s start, before the blow and the
    /// swing's attack-strength reset (vanilla's `getAttackStrengthScale(0.5)`
    /// is read there too, and `onAttack` resets the ticker after it). The hook
    /// sees the target untouched, the blow uses the charge that was there when
    /// the hook ran, and a veto leaves both the target and the charge alone.
    /// The charge itself is read through the damage it deals: the read a mod
    /// gets in the hook is `PlayerRef::attack_strength_scale` (part of the same
    /// issue, landed separately).
    #[test]
    #[ignore = "daily"]
    fn attack_entity_runs_before_the_blow_resets_the_attack_charge() {
        use std::sync::{
            Mutex,
            atomic::{AtomicBool, Ordering},
        };

        let seen = Arc::new(Mutex::new(Vec::new()));
        let cancel = Arc::new(AtomicBool::new(false));
        let mods: mod_api::Mods = vec![mod_api::ModEntry::new(
            "attack-watcher",
            Box::new(AttackWatcher {
                seen: seen.clone(),
                cancel: cancel.clone(),
            }),
        )]
        .into();
        mod_platform::testing::with_mods(mods, || {
            // Half a fist's cooldown (delay 5 ticks): the charge is (2 + 0.5) / 5 = 0.5.
            with_game(|game| {
                let (player, fake_conn, _) = fake(game, None, 0);
                // A placed fake participates in actions, not online-player tracking.
                // The packet attack gate must still reach the hook and damage below.
                let host = game.lan.as_ref().unwrap();
                let guest = host.hub.guest(fake_conn).unwrap();
                assert!(guest.is_fake());
                assert!(guest.placed);
                assert_eq!(guest.dimension, host.hub.config.dimension);
                assert!(!guest.participates_online());
                game.lan
                    .as_mut()
                    .unwrap()
                    .hub
                    .guests
                    .update_all(|g| g.yaw = -90.0);
                let near = zombie(game, 5000, [2.0, 64.0, 0.5]);
                let full = health(game, 5000);
                game.as_guest(fake_conn, |g| g.attack_ticks = 2).unwrap();
                assert_eq!(
                    game.player_perform_action(player, PlayerAction::Attack { target: near }),
                    Ok(ActionOutcome::Consumed)
                );
                assert_eq!(
                    *seen.lock().unwrap(),
                    vec![full],
                    "the hook runs before the blow lands"
                );
                // The hit then uses the charge that was there for the hook: 0.5 scales a fist's
                // 1 to 0.4, and a zombie's 2 armour takes `getDamageAfterAbsorb`'s share.
                let dealt = 0.4f32 * (1.0 - (2.0 - 0.4 / 2.0) / 25.0);
                assert!(
                    (full - health(game, 5000) - dealt).abs() < 1e-4,
                    "the blow uses the pre-reset charge"
                );
                assert_eq!(
                    game.as_guest(fake_conn, |g| g.attack_ticks).unwrap(),
                    0,
                    "the swing resets the charge after the hit"
                );
            });
            // A veto at the hook leaves the target unhurt and the charge where it was: neither
            // the hit nor the reset has run yet.
            with_game(|game| {
                let (player, fake_conn, _) = fake(game, None, 0);
                game.lan
                    .as_mut()
                    .unwrap()
                    .hub
                    .guests
                    .update_all(|g| g.yaw = -90.0);
                let near = zombie(game, 5001, [2.0, 64.0, 0.5]);
                let full = health(game, 5001);
                seen.lock().unwrap().clear();
                cancel.store(true, Ordering::Relaxed);
                game.as_guest(fake_conn, |g| g.attack_ticks = 2).unwrap();
                assert_eq!(
                    game.player_perform_action(player, PlayerAction::Attack { target: near }),
                    Ok(ActionOutcome::Passed)
                );
                assert_eq!(*seen.lock().unwrap(), vec![full]);
                assert_eq!(health(game, 5001), full, "a veto stops the blow");
                assert_eq!(
                    game.as_guest(fake_conn, |g| g.attack_ticks).unwrap(),
                    2,
                    "and the swing that would reset the charge never starts"
                );
            });
        });
    }

    #[test]
    #[ignore = "daily"]
    fn attack_strength_rejects_non_finite_partial_without_restricting_finite_ticks() {
        with_game(|game| {
            let (player, conn, _) = fake(game, None, 0);
            game.as_guest(conn, |g| g.attack_ticks = 2).unwrap();
            for partial in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
                assert_eq!(game.player_attack_strength_scale(player, partial), None);
                game.as_guest(conn, |g| {
                    assert_eq!(g.attack_strength_scale_at(partial), None);
                    assert_eq!(g.player_attack_strength_scale(player, partial), None);
                })
                .unwrap();
            }
            for (partial, expected) in [(-1.0, 0.2), (0.5, 0.5), (2.0, 0.8)] {
                assert_eq!(
                    game.player_attack_strength_scale(player, partial),
                    Some(expected)
                );
                game.as_guest(conn, |g| {
                    assert_eq!(g.attack_strength_scale_at(partial), Some(expected));
                    assert_eq!(
                        g.player_attack_strength_scale(player, partial),
                        Some(expected)
                    );
                })
                .unwrap();
            }
        });
    }

    /// A listener on `attack_entity` reads the attacking player's attack
    /// strength where the hook runs.
    struct ChargeWatcher(std::sync::Arc<std::sync::Mutex<Vec<Option<f32>>>>);

    #[mod_api::__subscriptions]
    impl mod_api::Hooks for ChargeWatcher {
        fn attack_entity(
            &self,
            host: &mut dyn mod_api::ServerHost,
            _event: &mut mod_api::AttackEntityEvent<'_>,
        ) -> mod_api::Flow {
            let player = host.players().acting_player().expect("an attacking player");
            let scale = player.attack_strength_scale(host, 0.5);
            self.0.lock().unwrap().push(scale);
            mod_api::Flow::Continue
        }
    }

    /// `PlayerRef::attack_strength_scale` inside `attack_entity` reads the
    /// charge the blow uses: `Player.attack` reads `getAttackStrengthScale`
    /// itself at its start, and the hook runs before that read and before the
    /// swing resets the ticker. After the blow the same read sees 0. A
    /// resting player reads its saved ticker and body too.
    #[test]
    #[ignore = "daily"]
    fn attack_strength_scale_reads_the_charge_at_the_hook_and_not_after_the_swing() {
        use std::sync::Mutex;

        let seen = Arc::new(Mutex::new(Vec::new()));
        let mods: mod_api::Mods = vec![mod_api::ModEntry::new(
            "charge-watcher",
            Box::new(ChargeWatcher(seen.clone())),
        )]
        .into();
        mod_platform::testing::with_mods(mods, || {
            with_game(|game| {
                let (player, fake_conn, _) = fake(game, None, 0);
                game.lan
                    .as_mut()
                    .unwrap()
                    .hub
                    .guests
                    .update_all(|g| g.yaw = -90.0);
                let near = zombie(game, 5000, [2.0, 64.0, 0.5]);
                let full = health(game, 5000);
                // A fist's cooldown is 5 ticks: a full ticker reads 1.0, and half of one
                // ((2 + 0.5) / 5) reads 0.5.
                game.as_guest(fake_conn, |g| g.attack_ticks = 5).unwrap();
                assert_eq!(
                    player.attack_strength_scale(game, 0.5),
                    Some(1.0),
                    "a full ticker is a fully charged blow"
                );
                game.as_guest(fake_conn, |g| g.attack_ticks = 2).unwrap();
                assert_eq!(
                    player.attack_strength_scale(game, 0.5),
                    Some(0.5),
                    "a resting fake reads its saved ticker and body"
                );
                assert_eq!(
                    game.player_perform_action(player, PlayerAction::Attack { target: near }),
                    Ok(ActionOutcome::Consumed)
                );
                assert_eq!(*seen.lock().unwrap(), vec![Some(0.5)]);
                // The blow uses the charge the hook read: 0.5 scales a fist's 1 to 0.4, and a
                // zombie's 2 armour takes `getDamageAfterAbsorb`'s share.
                let dealt = 0.4f32 * (1.0 - (2.0 - 0.4 / 2.0) / 25.0);
                assert!((full - health(game, 5000) - dealt).abs() < 1e-4);
                assert_eq!(
                    player.attack_strength_scale(game, 0.5),
                    Some(0.1),
                    "the swing reset the ticker to 0 after the blow: (0 + 0.5) / 5"
                );
            });
        });
    }

    #[test]
    #[ignore = "daily"]
    fn a_fake_breaks_blocks_at_once_by_the_game_modes_rules() {
        let level_block = |game: &mut Game<'_>, pos| {
            let level = game.level(game.dim.id()).unwrap();
            game.level_block(level, pos)
        };
        // Survival, bare-handed: stone breaks at once, with no digging time.
        with_game(|game| {
            let (player, ..) = fake(game, None, 0);
            let pos = [1, 63, 0];
            assert_eq!(
                game.player_perform_action(player, PlayerAction::BreakBlock { pos }),
                Ok(ActionOutcome::Consumed)
            );
            assert_eq!(
                level_block(game, pos).and_then(mod_api::__private::block_key_id),
                Some("minecraft:air")
            );
            // Air breaks nothing; bedrock, which no digging breaks (destroy time -1), stays;
            // ten blocks off is out of reach.
            assert_eq!(
                game.player_perform_action(player, PlayerAction::BreakBlock { pos }),
                Ok(ActionOutcome::Passed)
            );
            place(game, [-1, 63, 0], "minecraft:bedrock");
            assert_eq!(
                game.player_perform_action(player, PlayerAction::BreakBlock { pos: [-1, 63, 0] }),
                Ok(ActionOutcome::Passed)
            );
            assert_eq!(
                level_block(game, [-1, 63, 0]).and_then(mod_api::__private::block_key_id),
                Some("minecraft:bedrock")
            );
            place(game, [3, 64, 3], "minecraft:stone");
            game.lan.as_mut().unwrap().hub.guests.update_all(|g| {
                g.position = [-6.5, 64.0, -6.5];
            });
            assert_eq!(
                game.player_perform_action(player, PlayerAction::BreakBlock { pos: [3, 64, 3] }),
                Err(ActionRefused::OutOfReach)
            );
        });
        // Creative breaks what survival can't dig.
        with_game(|game| {
            let (player, ..) = fake(game, None, 1);
            place(game, [1, 63, 0], "minecraft:bedrock");
            assert_eq!(
                game.player_perform_action(player, PlayerAction::BreakBlock { pos: [1, 63, 0] }),
                Ok(ActionOutcome::Consumed)
            );
            assert_eq!(
                level_block(game, [1, 63, 0]).and_then(mod_api::__private::block_key_id),
                Some("minecraft:air")
            );
        });
        // Adventure mode can't break a block (blockActionRestricted), and a sword in creative
        // breaks nothing (canDestroyBlock).
        for (mode, item) in [(2, None), (1, Some("minecraft:iron_sword"))] {
            with_game(|game| {
                let (player, ..) = fake(game, item, mode);
                let pos = [1, 63, 0];
                assert_eq!(
                    game.player_perform_action(player, PlayerAction::BreakBlock { pos }),
                    Ok(ActionOutcome::Passed),
                    "game mode {mode}, holding {item:?}"
                );
                assert_eq!(
                    level_block(game, pos).and_then(mod_api::__private::block_key_id),
                    Some("minecraft:stone")
                );
            });
        }
    }

    /// `as_guest_at` starts a turn only for the guest it names: another `conn` at that place,
    /// a place past the list's end, and a guest already in a turn are refused, not a panic.
    #[test]
    #[ignore = "daily"]
    fn a_turn_at_a_place_is_refused_for_another_guest() {
        use super::super::lan_actions::TurnRefused;
        with_game(|game| {
            let (_, fake_conn, real_conn) = fake(game, None, 0);
            let gi = game
                .lan
                .as_ref()
                .unwrap()
                .hub
                .guests
                .iter()
                .position(|g| g.conn == fake_conn)
                .unwrap();
            assert_eq!(
                game.as_guest_at(gi, real_conn, |_| ()),
                Err(TurnRefused::Gone)
            );
            assert_eq!(
                game.as_guest_at(999, fake_conn, |_| ()),
                Err(TurnRefused::Gone)
            );
            let nested = game.as_guest_at(gi, fake_conn, |g| g.as_guest_at(gi, fake_conn, |_| ()));
            assert_eq!(nested, Ok(Err(TurnRefused::Nested)));
            assert_eq!(game.as_guest_at(gi, fake_conn, |_| 7), Ok(7));
        });
    }

    #[test]
    #[ignore = "daily"]
    fn a_fakes_effects_are_stopped_where_they_start() {
        // A chest's menu (Game::open_menu).
        with_game(|game| {
            let (player, ..) = fake(game, None, 0);
            place(game, [1, 64, 0], "minecraft:chest");
            assert_eq!(
                game.player_perform_action(player, on_top([1, 64, 0])),
                Ok(ActionOutcome::EffectBlocked(FakeEffect::Menu))
            );
        });
        // A bed (Game::try_sleep).
        with_game(|game| {
            let (player, ..) = fake(game, None, 0);
            place(
                game,
                [1, 64, 0],
                "minecraft:red_bed[facing=north,part=foot]",
            );
            place(
                game,
                [1, 64, -1],
                "minecraft:red_bed[facing=north,part=head]",
            );
            assert_eq!(
                game.player_perform_action(player, on_top([1, 64, 0])),
                Ok(ActionOutcome::EffectBlocked(FakeEffect::Sleep))
            );
        });
        // A spectator's chest, the menu that bypasses Game::open_menu (spectator_open_menu).
        with_game(|game| {
            let (player, ..) = fake(game, None, 3);
            place(game, [1, 64, 0], "minecraft:chest");
            assert_eq!(
                game.player_perform_action(player, on_top([1, 64, 0])),
                Ok(ActionOutcome::EffectBlocked(FakeEffect::Menu))
            );
        });
        // A sign placed opens no editor (open_sign_editor), but the sign is placed.
        with_game(|game| {
            let (player, ..) = fake(game, Some("minecraft:oak_sign"), 0);
            assert_eq!(
                game.player_perform_action(player, on_top([1, 63, 0])),
                Ok(ActionOutcome::EffectBlocked(FakeEffect::Menu))
            );
            let level = game.level(game.dim.id()).unwrap();
            assert_eq!(
                game.level_block(level, [1, 64, 0])
                    .and_then(mod_api::__private::block_key_id),
                Some("minecraft:oak_sign")
            );
        });
        // Boarding (native_may_board, every boarding path's gate): refused for the fake only.
        with_game(|game| {
            let (_, fake_conn, real_conn) = fake(game, None, 0);
            assert_eq!(
                game.as_guest(fake_conn, |g| g.native_may_board(99)),
                Some(false)
            );
            assert_eq!(
                game.as_guest(real_conn, |g| g.native_may_board(99)),
                Some(true)
            );
        });
    }

    #[test]
    #[ignore = "daily"]
    fn a_fakes_action_is_refused_before_anything_runs() {
        with_game(|game| {
            let (player, ..) = fake(game, Some("minecraft:water_bucket"), 0);
            // Out of reach: nothing used, the bucket still full.
            let far = PlayerAction::UseOn {
                hand: Hand::Main,
                pos: [40, 63, 0],
                hit: BlockHit::new([40.5, 64.0, 0.5], [0, 1, 0], false),
            };
            assert_eq!(
                game.player_perform_action(player, far),
                Err(ActionRefused::OutOfReach)
            );
            assert_eq!(
                held(game, 2).map(|s| s.item.to_string()).as_deref(),
                Some("minecraft:water_bucket")
            );
            // A real player's handle.
            let real = game.player(1).unwrap();
            assert_eq!(
                game.player_perform_action(real, on_top([1, 63, 0])),
                Err(ActionRefused::NotFake)
            );
            // Inside another action, as a hook running during it would ask.
            let acting = Acting::start(&game.fake_action);
            assert_eq!(
                game.player_perform_action(player, on_top([1, 63, 0])),
                Err(ActionRefused::Busy)
            );
            assert_eq!(
                game.player_set_fake_presence(player, Default::default()),
                Err(ActionRefused::Busy)
            );
            drop(acting);
            assert!(!game.fake_action.acting());
        });
    }

    /// 1, 64 and 256 fakes each clicking the stone floor with an empty hand every tick, the full
    /// admission and use path (vanilla passes). Run with `-- --ignored --nocapture`, in release.
    #[test]
    #[ignore = "timing"]
    fn fakes_acting_each_tick_cost() {
        #[derive(Clone, Copy, Debug)]
        enum Kind {
            UseOn,
            Attack,
            BreakBlock,
        }
        for kind in [Kind::UseOn, Kind::Attack, Kind::BreakBlock] {
            for count in [1u128, 64, 256] {
                with_game(|game| {
                    let (first, ..) = fake(game, None, 0);
                    let level = game.level(game.dim.id()).unwrap();
                    let mut players = vec![first];
                    for i in 1..count {
                        players.push(
                            game.fake_player(level, 100 + i, &format!("fake{i}"))
                                .unwrap(),
                        );
                    }
                    game.lan.as_mut().unwrap().hub.guests.update_all(|g| {
                        g.position = [0.5, 64.0, 0.5];
                        g.yaw = -90.0;
                    });
                    let target = zombie(game, 5000, [2.0, 64.0, 0.5]);
                    let stone = game
                        .pack
                        .assets
                        .registry
                        .default_state("minecraft:stone")
                        .unwrap();
                    let (action, expected) = match kind {
                        Kind::UseOn => (on_top([1, 63, 0]), ActionOutcome::Passed),
                        Kind::Attack => (PlayerAction::Attack { target }, ActionOutcome::Consumed),
                        Kind::BreakBlock => (
                            PlayerAction::BreakBlock { pos: [1, 63, 0] },
                            ActionOutcome::Consumed,
                        ),
                    };
                    let ticks = 200;
                    let start = std::time::Instant::now();
                    for _ in 0..ticks {
                        // The zombie never dies, and each break has a stone to break.
                        game.mobs[0].health = 20.0;
                        for &player in &players {
                            if let Kind::BreakBlock = kind {
                                game.world.set(1, 63, 0, stone).unwrap();
                            }
                            let outcome = game.player_perform_action(player, action);
                            assert_eq!(outcome, Ok(expected));
                        }
                    }
                    let elapsed = start.elapsed();
                    let per_tick = elapsed / ticks;
                    let per_action = elapsed / (ticks * players.len() as u32);
                    eprintln!(
                        "fake_action kind={kind:?} players={count} ns_per_action={}",
                        per_action.as_nanos()
                    );
                    println!(
                        "{kind:?}, {count} fakes: {per_tick:?} a tick, {per_action:?} an action"
                    );
                });
            }
        }
    }

    #[test]
    fn the_acting_mark_clears_on_a_panic_and_each_action_starts_unblocked() {
        let action = Arc::new(super::FakeAction::default());
        let unwound = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let _acting = Acting::start(&action);
            panic!("a mod's hook panics");
        }));
        assert!(unwound.is_err());
        assert!(!action.acting());
        {
            let acting = Acting::start(&action);
            action.block(FakeEffect::Sleep);
            action.block(FakeEffect::Menu);
            // The first effect stopped is the answer.
            assert_eq!(acting.blocked(), Some(FakeEffect::Sleep));
        }
        assert_eq!(Acting::start(&action).blocked(), None);
    }

    #[test]
    #[ignore = "daily"]
    fn a_fakes_action_leaves_the_per_action_state_as_it_was() {
        with_game(|game| {
            let (player, ..) = fake(game, Some("minecraft:oak_log"), 0);
            let before = super::super::Hit {
                pos: [7, 7, 7],
                face: [1, 0, 0],
                point: [7.0, 7.5, 7.5],
                inside: true,
            };
            game.forced_hit = Some(before);
            assert_eq!(
                game.player_perform_action(player, on_top([1, 63, 0])),
                Ok(ActionOutcome::Consumed)
            );
            let after = game.forced_hit.expect("the forced hit is put back");
            assert_eq!(
                (after.pos, after.face, after.point, after.inside),
                (before.pos, before.face, before.point, before.inside)
            );
            assert!(game.guest_use.is_none());
        });
    }

    #[test]
    #[ignore = "daily"]
    fn a_real_player_is_unaffected_at_every_effect_site() {
        with_game(|game| {
            let (_, _, real_conn) = fake(game, None, 0);
            for effect in [
                FakeEffect::Menu,
                FakeEffect::Sleep,
                FakeEffect::Ride,
                FakeEffect::ChangeDimension,
            ] {
                assert_eq!(
                    game.as_guest(real_conn, |g| g.fake_blocks(effect)),
                    Some(false)
                );
            }
            // A real guest's click on a chest is the vanilla click, nothing stopped.
            place(game, [1, 64, 0], "minecraft:chest");
            let gi = game
                .lan
                .as_ref()
                .unwrap()
                .hub
                .guests
                .iter()
                .position(|g| g.conn == real_conn)
                .unwrap();
            let hit = super::super::Hit {
                pos: [1, 64, 0],
                face: [0, 1, 0],
                point: [1.5, 65.0, 0.5],
                inside: false,
            };
            assert_eq!(
                game.guest_use_item_on(real_conn, gi, hit, Hand::Main),
                Ok(true)
            );
            assert_eq!(
                game.as_guest(real_conn, |g| g.native_may_board(99)),
                Some(true)
            );
        });
    }

    #[test]
    #[ignore = "daily"]
    fn a_mods_interaction_range_lets_a_player_act_on_a_far_block() {
        use horizon_core::position::BlockPos;

        struct RemoteReach;

        #[mod_api::__subscriptions]
        impl mod_api::Hooks for RemoteReach {
            fn block_interaction_range(
                &self,
                _: &dyn mod_api::LoopContext,
                event: &mut mod_api::BlockInteractionRangeEvent,
            ) {
                if event.pos == BlockPos::new(10, 63, 0) {
                    event.within = true;
                } else if event.pos == BlockPos::new(2, 63, 0) {
                    event.within = false;
                }
            }
        }

        crate::entry::install_client_hooks();
        with_game(|game| {
            let (player, fake_conn, _) = fake(game, Some("minecraft:oak_log"), 0);
            let far = [10, 63, 0];
            let beside = [10, 63, 1];
            let near = [2, 63, 0];
            place(game, far, "minecraft:stone");
            place(game, beside, "minecraft:stone");
            place(game, near, "minecraft:stone");

            // Without a mod, the far block is out of reach for both actions and menus.
            assert_eq!(
                game.player_perform_action(player, on_top(far)),
                Err(ActionRefused::OutOfReach)
            );
            {
                let host = game.lan.as_ref().unwrap();
                let guest = host.hub.guest(fake_conn).unwrap();
                assert!(!guest.within_interaction_range(&host.hub.loop_context, far, 4.0));
                assert!(guest.within_interaction_range(&host.hub.loop_context, near, 4.0));
            }

            // With a mod extending reach to `far` and refusing `near`:
            let mods = vec![mod_api::ModEntry::new(
                "remote_reach",
                Box::new(RemoteReach),
            )];
            mod_platform::testing::with_mods(mods.into(), || {
                {
                    let host = game.lan.as_ref().unwrap();
                    let guest = host.hub.guest(fake_conn).unwrap();
                    assert!(guest.within_interaction_range(&host.hub.loop_context, far, 4.0));
                    assert!(!guest.within_interaction_range(&host.hub.loop_context, beside, 4.0));
                    assert!(!guest.within_interaction_range(&host.hub.loop_context, near, 4.0));
                }
                assert_eq!(
                    game.player_perform_action(player, on_top(far)),
                    Ok(ActionOutcome::Consumed),
                    "mod allows using the far block"
                );
                let level = game.level(game.dim.id()).unwrap();
                assert_eq!(
                    game.level_block(level, [10, 64, 0])
                        .and_then(mod_api::__private::block_key_id),
                    Some("minecraft:oak_log")
                );
                assert_eq!(
                    game.player_perform_action(player, on_top(near)),
                    Err(ActionRefused::OutOfReach),
                    "mod refuses using the near block"
                );
                assert_eq!(
                    game.player_perform_action(player, PlayerAction::BreakBlock { pos: near }),
                    Err(ActionRefused::OutOfReach),
                    "mod refuses breaking the near block"
                );
                assert_eq!(
                    game.player_perform_action(player, PlayerAction::BreakBlock { pos: far }),
                    Ok(ActionOutcome::Consumed),
                    "mod allows breaking the far block"
                );
                assert_eq!(
                    game.level_block(level, far)
                        .and_then(mod_api::__private::block_key_id),
                    Some("minecraft:air")
                );
            });
        });
    }

    #[test]
    #[ignore = "daily"]
    fn fake_player_creation_continues_past_i32_max() {
        with_game(|game| {
            super::super::bossbars::audience_tests::add_real_and_fake(game);
            let level = game.level(game.dim.id()).unwrap();
            game.next_entity = i32::MAX as u32;

            let expected_id = (i32::MAX as u32) + 1;
            let player = game
                .fake_player(level, 3, "past_signed")
                .expect("fake player creation must succeed past i32::MAX");
            assert_eq!(player.entity().id(), expected_id);
            assert_eq!(game.next_entity, expected_id);

            let guest = game
                .lan
                .as_ref()
                .unwrap()
                .hub
                .guests
                .iter()
                .find(|g| g.uuid == 3)
                .expect("fake guest must be stored");
            assert_eq!(guest.entity_id, expected_id as i32);
            assert_eq!(game.fake_player(level, 3, "past_signed"), Some(player));
            assert!(game.player_remove_fake(player));

            game.next_entity = u32::MAX;
            assert_eq!(game.fake_player(level, 4, "overflow"), None);
        });
    }
}

#[cfg(test)]
mod player_rule_tests {
    use super::super::native_guest_turn_tests::with_guests;
    use super::*;

    /// The guests of `with_guests` are rows 0 and 1; both stand in the level in place.
    fn in_this_level(game: &mut Game<'_>) {
        let level = game.dim.id().to_owned();
        game.lan.as_mut().unwrap().hub.guests.update_all(|g| {
            g.dimension = level.as_str().into();
        });
    }

    fn at(dimension: &str, [x, y, z]: [i32; 3]) -> GlobalPos {
        GlobalPos::new(
            Identifier::parse(dimension).unwrap(),
            BlockPos::new(x, y, z),
        )
    }

    fn respawn(dimension: &str, pos: [i32; 3], yaw: f32, forced: bool) -> PlayerRespawnConfig {
        PlayerRespawnConfig {
            position: at(dimension, pos),
            yaw,
            forced,
        }
    }

    /// `/spawnpoint`'s write and `getRespawnConfig`'s read, on each player's own record.
    #[test]
    #[ignore = "daily"]
    fn a_respawn_point_is_read_and_written_in_the_players_own_record() {
        with_guests(|game| {
            let (a, b) = (game.player(12).unwrap(), game.player(13).unwrap());
            assert_eq!(a.respawn_config(&*game), Some(None), "none until set");

            // The yaw wraps as `RespawnData.of` does: 270 degrees is -90.
            let nether = "minecraft:the_nether";
            assert!(a.set_respawn_config(game, Some(respawn(nether, [1, 2, 3], 270.0, true))));
            assert_eq!(
                a.respawn_config(&*game),
                Some(Some(respawn(nether, [1, 2, 3], -90.0, true)))
            );
            assert_eq!(
                game.lan.as_ref().unwrap().hub.guests[0].respawn_elsewhere,
                Some((nether.into(), [1, 2, 3], -90.0, 0.0, true)),
                "the record a respawn reads"
            );
            assert_eq!(
                b.respawn_config(&*game),
                Some(None),
                "the other is untouched"
            );

            // The acting player reads the point swapped into place.
            let seen = game.as_guest(12, |game| a.respawn_config(&*game)).unwrap();
            assert_eq!(seen, Some(Some(respawn(nether, [1, 2, 3], -90.0, true))));

            // Refused writes change nothing: a dimension the game does not have, a yaw that is not a number.
            let nowhere = respawn("test:nowhere", [9, 9, 9], 0.0, false);
            assert!(!a.set_respawn_config(game, Some(nowhere)));
            let not_a_number = respawn(nether, [9, 9, 9], f32::NAN, false);
            assert!(!a.set_respawn_config(game, Some(not_a_number)));
            assert_eq!(
                a.respawn_config(&*game),
                Some(Some(respawn(nether, [1, 2, 3], -90.0, true)))
            );

            // None forgets it.
            assert!(a.set_respawn_config(game, None));
            assert_eq!(a.respawn_config(&*game), Some(None));
            assert_eq!(
                game.lan.as_ref().unwrap().hub.guests[0].respawn_elsewhere,
                None
            );
        });
    }

    /// The write goes through `spawn_point_change`, so a mod's `player_set_spawn` veto refuses it, as it does `/spawnpoint`.
    #[test]
    #[ignore = "daily"]
    fn a_mods_veto_refuses_the_respawn_write() {
        struct Veto;
        #[mod_api::__subscriptions]
        impl mod_api::Hooks for Veto {
            fn player_set_spawn(
                &self,
                _: &mut dyn mod_api::ServerHost,
                _: &mut mod_api::PlayerSetSpawnEvent,
            ) -> mod_api::Flow {
                mod_api::Flow::Cancel
            }
        }
        let mods = vec![mod_api::ModEntry::new("veto", Box::new(Veto))].into();
        mod_platform::testing::with_mods(mods, || {
            with_guests(|game| {
                let a = game.player(12).unwrap();
                let overworld = "minecraft:overworld";
                let config = respawn(overworld, [1, 2, 3], 0.0, false);
                assert!(!a.set_respawn_config(game, Some(config)));
                assert_eq!(a.respawn_config(&*game), Some(None));
            });
        });
    }

    /// The client's text-filtering option, as its `ClientInformation` said.
    #[test]
    #[ignore = "daily"]
    fn text_filtering_is_what_the_clients_information_said() {
        with_guests(|game| {
            let (a, b) = (game.player(12).unwrap(), game.player(13).unwrap());
            game.lan.as_mut().unwrap().hub.guests.update(0, |g| {
                g.info.text_filtering = true;
            });
            assert_eq!(a.text_filtering(&*game), Some(true));
            assert_eq!(b.text_filtering(&*game), Some(false));
            // A later `ClientInformation` replaces it.
            game.lan.as_mut().unwrap().hub.guests.update(0, |g| {
                g.info.text_filtering = false;
            });
            assert_eq!(a.text_filtering(&*game), Some(false));
        });
    }

    /// The sleep reads and the counter write, with the night skip's own counts as the oracle.
    #[test]
    #[ignore = "daily"]
    fn sleep_eligibility_and_the_timer_follow_the_players_state() {
        with_guests(|game| {
            in_this_level(game);
            let (a, b) = (game.player(12).unwrap(), game.player(13).unwrap());
            let (active, sleeping, deep) = game.sleep_counts();
            assert_eq!(a.sleep_timer(&*game), Some(0));
            assert_eq!(a.counts_for_sleep(&*game), Some(true));
            assert_eq!(a.sleep_ignored(&*game), Some(false));

            // A player in bed at 100 ticks is one of the deep sleepers the night waits for.
            game.lan.as_mut().unwrap().hub.guests.update(0, |g| {
                g.bed = Some([5, 64, 5]);
            });
            assert!(a.set_sleep_timer(game, 100));
            assert_eq!(a.sleep_timer(&*game), Some(100));
            assert_eq!(game.lan.as_ref().unwrap().hub.guests[0].sleep_timer, 100);
            assert_eq!(game.sleep_counts(), (active, sleeping + 1, deep + 1));
            // The wake-up fade's last value is allowed; one past it is not, and changes nothing.
            assert!(a.set_sleep_timer(game, 109));
            assert!(!a.set_sleep_timer(game, 110));
            assert_eq!(a.sleep_timer(&*game), Some(109));

            // Ignoring leaves an out-of-bed player out of the count, and an in-bed one in.
            assert!(b.set_sleep_ignored(game, true));
            assert_eq!(b.sleep_ignored(&*game), Some(true));
            assert_eq!(b.counts_for_sleep(&*game), Some(false));
            assert_eq!(game.sleep_counts().0, active - 1);
            assert!(a.set_sleep_ignored(game, true));
            assert_eq!(a.counts_for_sleep(&*game), Some(true), "in bed");
            game.lan
                .as_mut()
                .unwrap()
                .hub
                .guests
                .update(0, |g| g.bed = None);
            assert_eq!(a.counts_for_sleep(&*game), Some(false), "out of bed");
            assert!(a.set_sleep_ignored(game, false));
            assert!(b.set_sleep_ignored(game, false));
            assert_eq!(a.counts_for_sleep(&*game), Some(true));

            // A spectator is never counted.
            game.lan.as_mut().unwrap().hub.guests.update(1, |g| {
                g.game_mode = 3;
            });
            assert_eq!(b.counts_for_sleep(&*game), Some(false));

            // The acting player's state is the one in place.
            let seen = game
                .as_guest(12, |game| {
                    (a.sleep_timer(&*game), a.counts_for_sleep(&*game))
                })
                .unwrap();
            assert_eq!(seen, (Some(109), Some(true)));
        });
    }
}

// Dedicated network settings stay engine-private; never expose the forwarding secret.
#[allow(dead_code)]
impl Game<'_> {
    /// Whether the dedicated server runs in online mode (`online-mode` of server.properties):
    /// its players sign in with their accounts. None off a dedicated server and before it listens.
    /// API @API:server_settings@.
    pub(super) fn native_online_mode(&self) -> Option<bool> {
        Some(online_mode_of(&self.dedicated_lan()?.shared.config))
    }
    /// The port the dedicated server listens on: `server-port` of server.properties, or the
    /// `--port` it was started with. None off a dedicated server and before it listens.
    /// API @API:server_settings@.
    pub(super) fn native_server_port(&self) -> Option<u16> {
        Some(self.dedicated_lan()?.port)
    }
    /// How the dedicated server takes its players from a proxy: `"velocity"` when it signs the
    /// forwarded player information with `forwarding.secret` (offline mode behind Velocity),
    /// `"none"` when it doesn't; None off a dedicated server and before it listens. The secret
    /// itself is never returned. API @API:server_settings@.
    pub(super) fn native_proxy_forwarding(&self) -> Option<&'static str> {
        Some(proxy_forwarding_of(&self.dedicated_lan()?.shared.config))
    }
    /// The listening socket of a dedicated server; None on any other side and before it listens.
    fn dedicated_lan(&self) -> Option<&horizon_client::lan::Lan> {
        self.options.dedicated.as_ref()?;
        Some(&self.lan.as_ref()?.hub.lan)
    }
}

/// The online mode a dedicated server's network config carries: it has an
/// `OnlineMode` key (and so signs its logins) only in online mode.
fn online_mode_of(config: &horizon_client::lan::NetConfig) -> bool {
    config.online.is_some()
}

/// The proxy forwarding a dedicated server's network config carries: the secret
/// is set only offline behind a proxy (game/dedicated.rs `forwarding_secret`).
fn proxy_forwarding_of(config: &horizon_client::lan::NetConfig) -> &'static str {
    if config.forwarding_secret.is_some() {
        "velocity"
    } else {
        "none"
    }
}

/// Matches online players held by other regions against `selector` for a native mod command.
fn match_far_players_for_selector(
    hub: &horizon_client::lan::hub::Hub,
    epoch: mod_api::WorldEpoch,
    selector: &horizon_client::command::args::Selector,
    players: bool,
    local_uuids: &[u128],
) -> Vec<PlayerRef> {
    let to_ref = |uuid: u128, entity_id: u32| {
        mod_api::__private::game::player_ref(mod_api::EntityRef::new(epoch, entity_id), uuid)
    };
    if let Some(name) = &selector.player_name {
        if !local_uuids.is_empty() {
            return Vec::new();
        }
        let others = hub.roster_others_list();
        if let Some(entry) = others.iter().find(|e| {
            e.name.eq_ignore_ascii_case(name)
                || e.info
                    .name
                    .as_deref()
                    .is_some_and(|n| n.eq_ignore_ascii_case(name))
        }) {
            return vec![to_ref(entry.uuid, entry.entity_id)];
        }
        let bare = |s: &str| s.strip_prefix('~').unwrap_or(s).to_ascii_lowercase();
        let wanted = bare(name);
        if let Some(far) = hub.nicknames.iter().find_map(|(&uuid, nick)| {
            if bare(nick) == wanted {
                hub.far_player(uuid)
            } else {
                None
            }
        }) {
            return vec![to_ref(far.uuid, far.entity_id)];
        }
        return Vec::new();
    }
    if let Some(uuid) = selector.uuid {
        if !local_uuids.is_empty() {
            return Vec::new();
        }
        return hub
            .far_player(uuid)
            .map(|far| vec![to_ref(far.uuid, far.entity_id)])
            .unwrap_or_default();
    }
    if !players
        || selector.kind != 'a'
        || selector.sort != horizon_client::command::args::Sort::Arbitrary
        || selector.world_limited()
        || selector.token.is_some()
        || selector
            .types
            .iter()
            .any(|(ty, neg)| *neg || ty != "minecraft:player")
        || !selector.tags.is_empty()
        || selector.level.is_some()
        || selector.x_rotation.is_some()
        || selector.y_rotation.is_some()
        || !selector.scores.is_empty()
        || !selector.teams.is_empty()
        || !selector.nbt.is_empty()
        || !selector.advancements.is_empty()
        || !selector.predicates.is_empty()
    {
        return Vec::new();
    }
    let mut out = Vec::new();
    for e in hub.roster_others_list() {
        if local_uuids.contains(&e.uuid) {
            continue;
        }
        if !selector
            .names
            .iter()
            .all(|(want, negate)| (e.name == *want) != *negate)
        {
            continue;
        }
        if !selector.gamemodes.is_empty() {
            let Some(mode) = e.place.as_ref().map(|p| match p.game_mode {
                1 => "creative",
                2 => "adventure",
                3 => "spectator",
                _ => "survival",
            }) else {
                continue;
            };
            if !selector
                .gamemodes
                .iter()
                .all(|(want, negate)| (mode == want) != *negate)
            {
                continue;
            }
        }
        if selector.limit > 0 && local_uuids.len() + out.len() >= selector.limit {
            break;
        }
        out.push(to_ref(e.uuid, e.entity_id));
    }
    out
}

#[cfg(test)]
mod network_settings_tests {
    use super::*;
    #[test]
    #[ignore = "daily"]
    fn server_settings_follow_the_network_config() {
        use horizon_client::lan::{NetConfig, OnlineMode};
        let mut config = NetConfig::loopback(25565, String::new(), 20);
        // online-mode=false, no proxy: no key, no forwarding secret.
        assert!(!online_mode_of(&config));
        assert_eq!(proxy_forwarding_of(&config), "none");
        // online-mode=false behind Velocity: the secret is set.
        config.forwarding_secret = Some(b"secret".to_vec());
        assert!(!online_mode_of(&config));
        assert_eq!(proxy_forwarding_of(&config), "velocity");
        // online-mode=true: the server's key, and forwarding stays off.
        config.forwarding_secret = None;
        config.online = Some(std::sync::Arc::new(OnlineMode::generate(false).unwrap()));
        assert!(online_mode_of(&config));
        assert_eq!(proxy_forwarding_of(&config), "none");
    }

    #[test]
    fn far_player_selector_resolves_name_nickname_uuid_and_at_a() {
        use horizon_client::command::{Reader, Registries, args::Selector, selector};
        use horizon_client::lan::{
            Joined, Lan, NetConfig, PlayerSender,
            chunks::ChunkEncoder,
            data::SyncData,
            hub::{Hub, HubConfig},
        };
        use horizon_protocol::packets::configuration::ClientInformation;
        use horizon_world::native_load_context::{
            DataLoadOrigin, LoadContext, LoadInputs, LoopSide,
        };
        use std::sync::{atomic::AtomicI32, mpsc};

        let config = NetConfig {
            announce: false,
            listen: false,
            ..NetConfig::loopback(0, "FarSelectorTest".into(), 4)
        };
        let sync = Arc::new(SyncData::empty());
        let lan = Lan::start_with(sync.clone(), config).unwrap();
        let encoder = ChunkEncoder::new(
            [] as [(Arc<str>, bool); 0],
            &horizon_protocol::registry::Builtin::default(),
            &[],
            &[],
        );
        let hub_config = HubConfig {
            default_game_mode: 0,
            guest_commands: false,
            force_game_mode: false,
            hardcore: false,
            view_distance: 10,
            simulation_distance: 10,
            dimension: "minecraft:overworld".into(),
            allow_flight: false,
            seed: 0,
            max_players: 20,
            integrated: false,
            levels: Default::default(),
            level_seeds: Default::default(),
        };
        let loop_ctx = Arc::new(
            LoadContext::new(
                DataLoadOrigin::ServerDataLoad,
                Arc::new(LoadInputs::new(
                    Default::default(),
                    std::path::PathBuf::new(),
                )),
                [],
            )
            .loop_context(LoopSide::Server, []),
        );
        let mut region_a = Hub::new(lan, sync, encoder, hub_config, loop_ctx);
        let mk_guest = |conn: u32, uuid: u128, name: &str| {
            let (tx, _rx) = mpsc::channel();
            let mut g = Guest::new(
                Joined {
                    conn,
                    uuid,
                    name: name.into(),
                    properties: Vec::new(),
                    info: ClientInformation::new(8),
                    brand: "vanilla".into(),
                    sender: PlayerSender::new(tx, Arc::default()),
                    latency: Arc::new(AtomicI32::new(0)),
                    address: "127.0.0.1:25565".parse().unwrap(),
                    expected: false,
                },
                (100 + conn) as i32,
                [0.5, 64.0, 0.5],
                8,
            );
            g.placed = true;
            g.loaded = true;
            g
        };

        region_a.guests.push(mk_guest(1, 11, "Alice"));
        region_a.publish_roster();

        let mut region_b = region_a.region_shell();
        region_b.guests.push(mk_guest(2, 22, "Bob"));
        region_b.publish_roster();
        region_a.nicknames.insert(22, "~Bobby".into());

        let epoch = mod_api::WorldEpoch::new(1);

        // Name lookup (case-insensitive) finds Bob in Region B.
        let by_name = match_far_players_for_selector(
            &region_a,
            epoch,
            &Selector {
                player_name: Some("bob".into()),
                ..Selector::default()
            },
            true,
            &[],
        );
        assert_eq!(by_name.len(), 1);
        assert_eq!(by_name[0].uuid(), 22);
        assert_eq!(by_name[0].entity().id(), 102);

        // Nickname lookup finds Bob in Region B.
        let by_nick = match_far_players_for_selector(
            &region_a,
            epoch,
            &Selector {
                player_name: Some("bobby".into()),
                ..Selector::default()
            },
            true,
            &[],
        );
        assert_eq!(by_nick.len(), 1);
        assert_eq!(by_nick[0].uuid(), 22);

        // UUID lookup finds Bob in Region B.
        let by_uuid = match_far_players_for_selector(
            &region_a,
            epoch,
            &Selector {
                uuid: Some(22),
                ..Selector::default()
            },
            true,
            &[],
        );
        assert_eq!(by_uuid.len(), 1);
        assert_eq!(by_uuid[0].uuid(), 22);

        let reg = Registries::default();
        let parse_selector = |src: &str| {
            let mut reader = Reader::new(src);
            let parsed = selector::parse(&mut reader, &reg, true).unwrap();
            assert!(!reader.can_read());
            parsed
        };

        // Unbounded `@a` (parsed through the real selector parser, which populates
        // `types: [("minecraft:player", false)]`) includes Bob while skipping local Alice (UUID 11).
        let at_a =
            match_far_players_for_selector(&region_a, epoch, &parse_selector("@a"), true, &[11]);
        assert_eq!(at_a.len(), 1);
        assert_eq!(at_a[0].uuid(), 22);

        // Negated or non-player type filters must not match far players.
        let negated_player = match_far_players_for_selector(
            &region_a,
            epoch,
            &parse_selector("@a[type=!player]"),
            true,
            &[11],
        );
        assert!(negated_player.is_empty());

        let non_player = match_far_players_for_selector(
            &region_a,
            epoch,
            &parse_selector("@a[type=zombie]"),
            true,
            &[11],
        );
        assert!(non_player.is_empty());
    }
}
