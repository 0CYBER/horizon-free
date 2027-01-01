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

impl Game<'_> {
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
            return self.in_acting_player_level(f).is_some();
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
            return self.in_acting_player_level(f).is_some();
        }
        false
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

include!("native_server/fake_players.rs");
include!("native_server/player_state.rs");
include!("native_server/sidebar_messaging.rs");
include!("native_server/command_dispatch.rs");

#[cfg(test)]
#[path = "native_server/fake_action_tests.rs"]
pub(super) mod fake_action_tests;
#[cfg(test)]
#[path = "native_server/network_settings_tests.rs"]
mod network_settings_tests;
#[cfg(test)]
#[path = "native_server/player_rule_tests.rs"]
mod player_rule_tests;
#[cfg(test)]
#[path = "native_server/tests.rs"]
mod tests;
