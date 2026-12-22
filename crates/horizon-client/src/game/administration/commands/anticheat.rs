//! `/anticheat top [minutes]` and `/anticheat alerts on|off`: the players the anticheat flagged
//! most lately, and a moderator's own switch for the `[AC]` lines in their chat.
use super::{Arg, Context, Game, R, Text, err};
use horizon_client::command::{Dispatcher, args::ArgType};
use std::time::Duration;

const DEFAULT_MINUTES: i32 = 15;
const MAX_MINUTES: i32 = 60;
const TOP_PLAYERS: usize = 10;

pub(in crate::game) fn register(tree: &mut Dispatcher, level: u8) {
    if tree.find("anticheat").is_some() {
        return;
    }
    let root = tree.literal(0, "anticheat");
    tree.requires(root, level);
    let top = tree.literal(root, "top");
    tree.executes(top, "anticheat.top");
    let minutes = tree.argument(
        top,
        "minutes",
        ArgType::Integer {
            min: 1,
            max: MAX_MINUTES,
        },
    );
    tree.executes(minutes, "anticheat.top");
    let alerts = tree.literal(root, "alerts");
    for (word, id) in [("on", "anticheat.alerts.on"), ("off", "anticheat.alerts.off")] {
        let node = tree.literal(alerts, word);
        tree.executes(node, id);
    }
}

impl Game<'_> {
    pub(super) fn cmd_anticheat(&mut self, id: &str, ctx: &Context) -> R<i32> {
        let unavailable = || err("command.unknown.command", &[]);
        let host = self.lan.as_ref().ok_or_else(unavailable)?;
        let level = host.hub.anticheat_command_level().ok_or_else(unavailable)?;
        if self.ui.registries.permission < level {
            return Err(unavailable());
        }
        // As `/antidupe`: a silent source gets no output, and only a guest or the console asks
        // (not rcon, a command block, a command-block cart or an entity).
        if self.command_source.is_some_and(|source| source.silent) {
            return Ok(0);
        }
        let from_console = !self.rcon_source
            && self.command_source.is_some_and(|source| {
                !source.origin_player && source.block.is_none() && source.cart.is_none()
            });
        if self.lan_acting.is_none() && !from_console {
            return Err(unavailable());
        }
        let ac = host.hub.anticheat.as_deref().ok_or_else(unavailable)?;
        if id == "anticheat.top" {
            let minutes = match ctx.get("minutes") {
                Some(Arg::Int(n)) => *n,
                _ => DEFAULT_MINUTES,
            };
            let lines = ac.top_flags(Duration::from_secs(minutes as u64 * 60), TOP_PLAYERS);
            if lines.is_empty() {
                self.system_message(Text::tr("horizon.anticheat.top.none", &[&minutes]));
                return Ok(0);
            }
            self.system_message(Text::tr("horizon.anticheat.top.header", &[&minutes]));
            for line in lines {
                self.system_message(Text::literal(line));
            }
            return Ok(1);
        }
        // The alert switch is per player: the console has no chat to quiet.
        let uuid = self
            .lan_acting
            .and_then(|conn| host.hub.guest(conn))
            .map(|g| g.uuid)
            .ok_or_else(unavailable)?;
        let on = id == "anticheat.alerts.on";
        ac.set_alerts_for(uuid, on);
        self.system_message(Text::tr(
            if on {
                "horizon.anticheat.alerts.on"
            } else {
                "horizon.anticheat.alerts.off"
            },
            &[],
        ));
        Ok(1)
    }
}
