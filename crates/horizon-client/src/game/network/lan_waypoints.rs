//! The locator bar of the players on a served world (lan/waypoints.rs): what
//! each player looks like to their level's waypoint manager this tick, and
//! the mobs of the level in play (`ServerLevel` tracks every
//! `WaypointTransmitter` with a transmit range, not only players).
use super::{Game, commands::Target};
use horizon_client::{
    items::ItemStack,
    lan::waypoints::{self, HIDING_HEADS, PLAYER_RANGE},
};

/// `waypoint_transmit_range`: hidden by crouching, invisibility or a head worn,
/// else the player's attribute value (`/attribute ... waypoint_transmit_range
/// base set 300` limits how far the locator bar shows them), `PLAYER_RANGE`
/// when the body has no such attribute.
fn transmit_range(
    crouching: bool,
    invisible: bool,
    head: Option<&ItemStack>,
    attribute: Option<f64>,
) -> f64 {
    let hiding_head = head.is_some_and(|s| HIDING_HEADS.contains(&&*s.item));
    if crouching || invisible || hiding_head {
        0.0
    } else {
        attribute.map_or(PLAYER_RANGE, |v| v.max(0.0))
    }
}

/// A guest's computed `waypoint_transmit_range` and `waypoint_receive_range`
/// (`LivingEntity.getAttributeValue`), `None` each without a body or the
/// attribute. The values are a function of the body's attributes alone, so they are kept
/// with the attributes' revision (it changes with every write to them) and read again only
/// when it differs: this ran for every player every tick, two lookups each.
fn guest_waypoint_attributes(g: &horizon_client::lan::guest::Guest) -> [Option<f64>; 2] {
    let Some(m) = g.motion.as_deref() else {
        return [None, None];
    };
    let revision = m.attributes.revision();
    if let Some((at, ranges)) = g.waypoint_ranges.get()
        && at == revision
    {
        return ranges;
    }
    let ranges = [
        m.attribute_value("minecraft:waypoint_transmit_range"),
        m.attribute_value("minecraft:waypoint_receive_range"),
    ];
    g.waypoint_ranges.set(Some((revision, ranges)));
    ranges
}

impl Game<'_> {
    /// Each level's `ServerWaypointManager` ticked with the players in that
    /// level: a player who changes level leaves the old one's manager
    /// (`ServerLevel.removePlayerImmediately`: untracked for everyone there)
    /// and joins the new one's (`addDuringTeleport`).
    pub(super) fn lan_update_waypoints(&mut self) {
        let Some(host) = self.lan.as_mut() else {
            return;
        };
        let mut players: Vec<(&str, waypoints::Player)> = Vec::new();
        let mut respawned = Vec::new();
        for g in host
            .hub
            .guests
            .iter()
            .filter(|g| g.placed && g.participates_online())
        {
            let [transmit, receive] = guest_waypoint_attributes(g);
            // PlayerList.respawn makes a new ServerPlayer.
            if g.dead {
                host.waypoint_dead.insert(g.uuid);
            } else if host.waypoint_dead.remove(&g.uuid) {
                respawned.push(g.uuid);
            }
            // Player.updatePlayerPose: the shift key crouches unless flying.
            let crouching = g.sneaking && !g.abilities.flying && !g.fall_flying && !g.sleeping;
            players.push((
                &g.dimension,
                waypoints::Player {
                    uuid: g.uuid,
                    conn: Some(g.conn),
                    position: g.position,
                    spectator: g.spectator(),
                    transmit_range: transmit_range(
                        crouching,
                        g.effects.get("invisibility").is_some(),
                        g.armor[0].as_ref(),
                        transmit,
                    ),
                    receive_range: receive.map_or(PLAYER_RANGE, |v| v.max(0.0)),
                    ranges_known: transmit.is_some() && receive.is_some(),
                    first_tick: g.ticks == 0,
                    view_distance: g.view_distance,
                    team: self.score.board.players_team(&g.name).map(|team| {
                        (
                            team.name.clone(),
                            team.color.as_deref().and_then(waypoints::team_rgb),
                        )
                    }),
                    icon: g.waypoint_icon.clone(),
                },
            ));
        }
        // The level in play's mobs: a transmitter with no connection of its
        // own (it receives nothing) while its transmit range is over 0, as
        // `ServerLevel.EntityCallbacks` tracks it and an attribute write
        // (`/attribute`, a mod) untracks it again. Only this level's mobs
        // are in play here; other levels' are not loaded.
        const RANGE: &str = "minecraft:waypoint_transmit_range";
        let level = self.dim.id();
        // LiveAttributes revisions name a map state across all mobs. The
        // slot is only a hint: a move or replacement costs at most a miss.
        let silent = host.silent_mob_revisions.entry(self.dim).or_default();
        silent.resize(self.mobs.len(), 0);
        horizon_core::room::vec(silent, self.mobs.len());
        for (m, silent_at) in self.mobs.iter().zip(silent) {
            if m.removed {
                continue;
            }
            if let Some(live) = m.extra.live.built() {
                if *silent_at != 0
                    && *silent_at == live.revision()
                    && std::sync::Arc::ptr_eq(live.catalog(), &self.motion.attributes)
                {
                    continue;
                }
            } else if m.extra.armor_attributes.is_none()
                && m.kind.attributes.get(RANGE).copied().unwrap_or(0.0) <= 0.0
                && !m.extra.live.unbuilt_names(RANGE)
            {
                continue;
            }
            *silent_at = 0;
            if m.is_invisible()
                || m.extra
                    .effects
                    .iter()
                    .any(|e| e.id == "minecraft:invisibility")
            {
                continue;
            }
            let transmit =
                horizon_client::mobs::armor::waypoint_transmit_range(m, &self.motion.attributes);
            if transmit <= 0.0 {
                // The read can build the map. Only remember a range it owns:
                // neither the type nor the armor fallback has this revision.
                if let Some(live) = m.extra.live.built()
                    && live
                        .value_of(RANGE, horizon_world::attribute_map::ValueKind::Base)
                        .is_ok()
                {
                    *silent_at = live.revision();
                }
                continue;
            }
            let Some(uuid4) = self.persist.uuid_of(m.id) else {
                continue;
            };
            let uuid = uuid4
                .iter()
                .fold(0u128, |acc, &i| acc << 32 | u128::from(i as u32));
            players.push((
                level,
                waypoints::Player {
                    uuid,
                    conn: None,
                    position: [m.position.x, m.position.y, m.position.z],
                    spectator: false,
                    transmit_range: transmit,
                    receive_range: 0.0,
                    ranges_known: true,
                    first_tick: m.first_tick,
                    view_distance: 0,
                    team: self
                        .score
                        .board
                        .players_team(&horizon_client::save::uuid_text(uuid4))
                        .map(|team| {
                            (
                                team.name.clone(),
                                team.color.as_deref().and_then(waypoints::team_rgb),
                            )
                        }),
                    // `/waypoint modify` and a mod's writes, kept by mob id.
                    icon: if self.cmds.waypoint_icons.is_empty() {
                        waypoints::Icon::default()
                    } else {
                        self.cmds
                            .waypoint_icons
                            .get(&Target::Mob(m.id))
                            .cloned()
                            .unwrap_or_default()
                    },
                },
            ));
        }
        host.waypoint_dead
            .retain(|uuid| players.iter().any(|(_, p)| p.uuid == *uuid));
        let locator_bar = self
            .ui
            .rules
            .bool_at(horizon_client::gamerules::vanilla::LOCATOR_BAR);
        let mut levels: Vec<String> = host.waypoints.keys().cloned().collect();
        for (level, _) in &players {
            if !levels.iter().any(|l| l == level) {
                levels.push((*level).to_owned());
            }
        }
        levels.sort();
        // One level (the usual): hand over the players without cloning them.
        let only_level = levels.len() == 1;
        let mut out = Vec::new();
        for level in levels {
            let (here, away): (Vec<waypoints::Player>, Vec<(u128, u32)>) = if only_level {
                let here = std::mem::take(&mut players)
                    .into_iter()
                    .map(|(_, p)| p)
                    .collect();
                (here, Vec::new())
            } else {
                let here = players
                    .iter()
                    .filter(|(l, _)| *l == level)
                    .map(|(_, p)| p.clone())
                    .collect();
                let away = players
                    .iter()
                    .filter(|(l, _)| *l != level)
                    .filter_map(|(_, p)| Some((p.uuid, p.conn?)))
                    .collect();
                (here, away)
            };
            let manager = host.waypoints.entry(level.clone()).or_default();
            out.extend(manager.tick_level(&here, &away, &respawned, locator_bar));
            // Nobody left in the level: nothing to remember there.
            if here.is_empty() {
                host.waypoints.remove(&level);
            }
        }
        // Each receiver's packets are together: the guest is found once and its connection
        // locked once for the run, the packets in the order they were made.
        let mut rest = &out[..];
        while let Some(&(conn, _)) = rest.first() {
            let run = rest.iter().take_while(|(c, _)| *c == conn).count();
            if let Some(g) = host.hub.guest(conn) {
                g.send_waypoints(&rest[..run]);
            }
            rest = &rest[run..];
        }
    }
}
