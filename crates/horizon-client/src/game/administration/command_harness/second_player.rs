//! A second survival player for the command harness: a guest whose client is
//! the script. It joins, answers teleports, clicks and leaves through the
//! hub's own network events, as a connection thread hands them over, so a
//! mob's tick sees two players exactly as on an open world.
use super::*;
use horizon_client::lan::{Joined, NetEvent, Out, PlayerSender, hub::Hub, playerdata::uuid_ints};
use horizon_protocol::{
    buf::Reader,
    packets::{
        configuration::ClientInformation,
        play::{self, Clientbound, Serverbound},
    },
};
use std::sync::{Arc, atomic::AtomicI32, mpsc};

/// Above every connection the hub numbers itself.
const CONN: u32 = 0x7fff_0000;

/// What the server sent the second player, which no client reads.
pub(super) struct SecondPlayer {
    sent: mpsc::Receiver<Out>,
}

impl SecondPlayer {
    fn packets(&self) -> impl Iterator<Item = Clientbound> + '_ {
        self.sent
            .try_iter()
            .flat_map(|out| match out {
                Out::Packet(body) => vec![body],
                Out::Packets(bodies) => bodies,
                Out::Disconnect(_) => Vec::new(),
            })
            .filter_map(|body| {
                let mut reader = Reader::new(&body);
                let id = reader.varint().ok()?;
                Clientbound::decode(id, reader.rest()).ok()
            })
    }
}

impl Game<'_> {
    fn harness_hub(&mut self) -> Result<&mut Hub> {
        Ok(&mut self.lan.as_mut().ok_or("second player: no hub")?.hub)
    }

    fn second_event(&mut self, event: NetEvent) -> Result<()> {
        let sent = self.harness_hub()?.lan.shared.events.send(event);
        sent.map_err(|_| "second player: the hub refused an event".into())
    }

    fn second_packet(&mut self, packet: Serverbound) -> Result<()> {
        self.second_event(NetEvent::Packet(CONN, Box::new(packet), 0))
    }

    /// The connection of the script's player `name`.
    fn harness_conn(&mut self, name: &str) -> Result<u32> {
        let guest = self.harness_hub()?.guests.iter().find(|g| g.name == name);
        Ok(guest.ok_or("second player: no such player")?.conn)
    }

    /// Answer the second player's teleport, as its client does at once.
    fn second_accept_teleport(&mut self) -> Result<()> {
        let guest = self.harness_hub()?.guest(CONN);
        if let Some((id, at)) = guest.and_then(|g| g.awaiting_teleport) {
            let [x, y, z] = at;
            let (yaw, pitch) = guest.map_or((0.0, 0.0), |g| (g.yaw, g.pitch));
            self.second_packet(Serverbound::AcceptTeleportation(
                play::AcceptTeleportation {
                    id,
                    x,
                    y,
                    z,
                    yaw,
                    pitch,
                },
            ))?;
        }
        Ok(())
    }

    /// `PlayerList.placeNewPlayer`, on connection-only passes: the level does
    /// not tick while the second player joins.
    pub(super) fn second_join(&mut self, deadline: Instant) -> Result<SecondPlayer> {
        let (tx, sent) = mpsc::channel();
        self.second_event(NetEvent::Joined(Box::new(Joined {
            conn: CONN,
            uuid: horizon_protocol::crypto::offline_uuid("Second"),
            name: "Second".into(),
            properties: Vec::new(),
            info: ClientInformation::new(2),
            brand: "vanilla".into(),
            sender: PlayerSender::new(tx, Arc::default()),
            latency: Arc::new(AtomicI32::new(0)),
            address: "127.0.0.1:25565".parse()?,
            expected: false,
        })))?;
        self.second_enter(deadline)?;
        Ok(SecondPlayer { sent })
    }

    /// The dead second player's Respawn button.
    pub(super) fn second_respawn(&mut self, deadline: Instant) -> Result<()> {
        if !self.harness_hub()?.guest(CONN).is_some_and(|g| g.dead) {
            return Err("second player: respawn of a player who lives".into());
        }
        self.second_packet(Serverbound::ClientCommand(play::ClientCommand {
            action: 0,
        }))?;
        self.second_enter(deadline)
    }

    /// Connection-only passes until the second player stands in the world:
    /// its client answers the teleport and says it has loaded.
    fn second_enter(&mut self, deadline: Instant) -> Result<()> {
        loop {
            self.tick_server(true)?;
            self.second_accept_teleport()?;
            let guest = self.harness_hub()?.guest(CONN);
            if let Some(g) = guest.filter(|g| g.placed && !g.dead) {
                if g.loaded && g.load_timeout == 0 && g.awaiting_teleport.is_none() {
                    return Ok(());
                }
                self.second_packet(Serverbound::PlayerLoaded(horizon_protocol::packets::Empty))?;
            }
            if Instant::now() > deadline {
                return Err("second player: never entered the world".into());
            }
            std::thread::sleep(Duration::from_millis(2));
        }
    }

    /// The connection ended (`ServerGamePacketListenerImpl.onDisconnect`).
    pub(super) fn second_leave(&mut self) -> Result<()> {
        self.second_event(NetEvent::Left(CONN, "left".into()))?;
        self.tick_server(true)?;
        if self.harness_hub()?.guest(CONN).is_some() {
            return Err("second player: still in the world after leaving".into());
        }
        Ok(())
    }

    /// Server ticks with both players' clients answering teleports.
    pub(super) fn players_tick(&mut self, ticks: u64, deadline: Instant) -> Result<()> {
        self.players_accept_teleports(deadline)?;
        // The answer goes in before a tick, never after the last one: the next
        // operation would send it again.
        for _ in 0..ticks {
            self.second_accept_teleport()?;
            self.tick_server(false)?;
        }
        Ok(())
    }

    fn players_accept_teleports(&mut self, deadline: Instant) -> Result<()> {
        self.second_accept_teleport()?;
        self.harness_accept_teleport(deadline)?;
        while self
            .harness_hub()?
            .guest(CONN)
            .is_some_and(|g| g.awaiting_teleport.is_some())
        {
            self.tick_server(true)?;
            // A teleport sent again since (`updateAwaitingTeleport`) has a new id.
            self.second_accept_teleport()?;
            if Instant::now() > deadline {
                return Err("second player: never accepted its teleport".into());
            }
        }
        Ok(())
    }

    /// A player's Attack or Interact packet on a live entity.
    pub(super) fn player_click(&mut self, op: &Value, deadline: Instant) -> Result<()> {
        self.players_accept_teleports(deadline)?;
        let conn = self.harness_conn(op["player"].as_str().unwrap_or("Player"))?;
        let uuid = op_uuid(op)?;
        let attack = op["click"] == "attack";
        let hub = self.harness_hub()?;
        let level = hub.guest(conn).map(|g| g.dimension);
        let level = level.ok_or("player click: no such player")?;
        let mut here = hub.guests.iter().filter(|g| g.dimension == level);
        let player = here.find(|g| g.uuid == uuid).map(|g| g.entity_id);
        self.in_guest_level(level, |g, _| {
            let id = player.or_else(|| {
                let id = crate::game::native_entities::target_id(g.target_by_uuid(uuid)?)?;
                Some(id as i32)
            })?;
            g.lan_guest_packet(
                conn,
                if attack {
                    Serverbound::Attack(play::Attack { id })
                } else {
                    Serverbound::Interact(play::Interact {
                        id,
                        hand: 0,
                        location: [0.0; 3],
                        secondary: false,
                    })
                },
            );
            Some(())
        })
        .ok_or_else(|| "player click: no such entity".into())
    }

    /// `Level.gameEvent(GameEvent.STEP, position, Context.of(player))`: the
    /// step of a player whose client walks, which neither engine's harness
    /// player does.
    pub(super) fn player_step(&mut self, op: &Value, deadline: Instant) -> Result<()> {
        self.players_accept_teleports(deadline)?;
        let conn = self.harness_conn(op["player"].as_str().unwrap_or("Player"))?;
        self.as_guest_in_own_level(conn, |g| {
            let p = g.player.as_ref()?.position;
            let context = g.who_context(Some(horizon_client::mobs::Who::Player), None);
            g.post_game_event("minecraft:step", [p.x, p.y, p.z], context);
            Some(())
        })
        .flatten()
        .ok_or_else(|| "player step: no such player".into())
    }

    /// The names of the sounds the second player was sent since the last
    /// look, those that contain `filter`. With `detail`, each one's place,
    /// category, volume and pitch too; an entity's sound has no place.
    pub(super) fn second_sounds(&mut self, second: &SecondPlayer, op: &Value) -> Result<Value> {
        let filter = op["filter"].as_str().unwrap_or("");
        let detail = op["detail"] == true;
        let hub = self.harness_hub()?;
        let sounds: Vec<Value> = second
            .packets()
            .filter_map(|packet| match packet {
                Clientbound::Sound(p) => {
                    let at = [p.x, p.y, p.z].map(|eighths| f64::from(eighths) / 8.0);
                    Some((p.sound, json!([at, p.source, p.volume, p.pitch])))
                }
                Clientbound::SoundEntity(p) => {
                    Some((p.sound, json!([null, p.source, p.volume, p.pitch])))
                }
                _ => None,
            })
            .filter_map(|((id, inline), rest)| {
                let name = match inline {
                    Some((name, _)) => Some(name),
                    None => hub
                        .registry_name("minecraft:sound_event", id)
                        .map(str::to_owned),
                };
                Some((name?, rest))
            })
            .filter(|(name, _)| name.contains(filter))
            .map(|(name, rest)| {
                if detail {
                    json!([name, rest])
                } else {
                    json!(name)
                }
            })
            .collect();
        Ok(state_record("second_sounds", op, json!(sounds)))
    }

    /// The warden's `DISTURBANCE_LOCATION`, which no command reads.
    pub(super) fn warden_disturbance(&mut self, op: &Value) -> Result<Value> {
        let uuid = uuid_ints(op_uuid(op)?);
        let at = self.in_owner_level(|g| -> Result<_> {
            let id = g.persist.uuids.iter().find(|(_, u)| **u == uuid);
            let id = *id.ok_or("warden disturbance: no such mob")?.0;
            let mob = g.mobs.iter().find(|m| m.id == id);
            let warden = mob.and_then(|m| m.extra.warden.as_ref());
            let warden = warden.ok_or("warden disturbance: not a warden")?;
            Ok(warden.brain.mem.disturbance_location.value())
        })?;
        let at = at.map_or_else(|| json!("none"), |at| json!(at));
        Ok(state_record("warden_disturbance", op, at))
    }

    /// Whom `Mob.getTarget` names: a player, `another mob`, or `nobody`.
    pub(super) fn mob_target_name(&mut self, op: &Value) -> Result<Value> {
        use horizon_client::mobs::{Who, ai::brain_target};
        let uuid = uuid_ints(op_uuid(op)?);
        let name = self.in_owner_level(|g| -> Result<_> {
            let id = g.persist.uuids.iter().find(|(_, u)| **u == uuid);
            let mob = id.and_then(|(id, _)| g.mobs.iter().find(|m| m.id == *id));
            let Some(mob) = mob else {
                return Ok("no such mob".to_owned());
            };
            Ok(match brain_target(mob).unwrap_or(mob.ai.target) {
                None => "nobody".into(),
                Some(Who::Mob(_)) => "another mob".into(),
                Some(Who::Player) => {
                    let host = g.lan.as_ref().ok_or("mob target: no hub")?;
                    let conn = host.mob_players.get(&mob.id);
                    let guest = conn.and_then(|conn| host.hub.guest(*conn));
                    guest.map_or_else(|| "a player nobody is bound to".into(), |g| g.name.clone())
                }
            })
        })?;
        Ok(state_record("mob_target", op, json!(name)))
    }
}

fn op_uuid(op: &Value) -> Result<u128> {
    let uuid = op["uuid"].as_str().ok_or("command harness: missing UUID")?;
    Ok(u128::from_str_radix(&uuid.replace('-', ""), 16)?)
}

fn state_record(name: &str, op: &Value, state: Value) -> Value {
    let label = op["label"].as_str().unwrap_or("");
    json!({"cmd": format!("#{name} {label}"), "messages": [], "results": [], "state": state})
}
