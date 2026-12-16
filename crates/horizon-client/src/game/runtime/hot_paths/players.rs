//! The server's player tick (`Game::tick_guests`) over 1, 16 and 64 guests of a LAN hub that
//! never listens: the move phase queues one recorded move per guest per tick, the inventory
//! phase ticks guests holding stacks and a long cooldown, and the interact phase drops a
//! diamond at every guest's feet each tick for the pickup path to take. A guest tick swaps
//! the guest's body into this game, validates what its moves did to fall distance and food,
//! ticks its items and cooldowns, digs and uses what its hand holds, and picks up what it
//! stands on; the checksum is where every guest ended, what it ate and what it carries.
use super::{super::Game, Recorder, world::FLOOR};
use horizon_client::{
    Result,
    items::ItemStack,
    lan::{
        Joined, NetConfig, PlayerSender,
        guest::{Guest, GuestMove},
        hub::HubConfig,
    },
    motion::PlayerMotion,
};
use horizon_core::geometry::Vec3;
use horizon_protocol::packets::configuration::ClientInformation;
use std::sync::{Arc, atomic::AtomicI32};

/// Ticks run before the measured ones, so one-time work (first body swaps) is done.
const WARMUP: u64 = 10;
/// Recorded move deltas, one queued move per guest per tick, cycling back to the start.
const DELTAS: [[f64; 3]; 4] = [
    [0.24, 0.0, 0.0],
    [0.0, 0.0, 0.24],
    [-0.24, 0.0, 0.0],
    [0.0, 0.0, -0.24],
];

impl Game<'_> {
    pub(super) fn hot_players(&mut self, recorder: &mut Recorder) -> Result<()> {
        for (count, ticks) in [(1, 40), (16, 40), (64, 40)] {
            let name = format!("server.player.move_{count}");
            if recorder.wants(&name) {
                self.hot_player_guests(count)?;
                for _ in 0..WARMUP {
                    self.queue_guest_moves(count);
                    self.tick_guests();
                }
                let before = self.hot_player_state();
                recorder.measure(&name, ticks * count, || {
                    for tick in 0..ticks {
                        self.queue_guest_moves_at(count, tick);
                        self.tick_guests();
                    }
                    self.hot_player_state()
                })?;
                if self.hot_player_state() == before {
                    return Err(format!("{name}: the ticks changed nothing").into());
                }
            }
        }
        for (count, ticks) in [(1, 40), (16, 40), (64, 40)] {
            let name = format!("server.player.inventory_{count}");
            if recorder.wants(&name) {
                self.hot_player_guests(count)?;
                for _ in 0..WARMUP {
                    self.tick_guests();
                }
                let before = self.hot_player_state();
                recorder.measure(&name, ticks * count, || {
                    for _ in 0..ticks {
                        self.tick_guests();
                    }
                    self.hot_player_state()
                })?;
                if self.hot_player_state() == before {
                    return Err(format!("{name}: the ticks changed nothing").into());
                }
            }
        }
        for (count, ticks) in [(1, 20), (16, 20), (64, 20)] {
            let name = format!("server.player.interact_{count}");
            if recorder.wants(&name) {
                self.hot_player_guests(count)?;
                for _ in 0..WARMUP {
                    self.drop_diamonds(count);
                    self.tick_guests();
                }
                let before = self.hot_player_state();
                recorder.measure(&name, ticks * count, || {
                    for _ in 0..ticks {
                        self.drop_diamonds(count);
                        self.tick_guests();
                    }
                    self.hot_player_state()
                })?;
                if self.hot_player_state() == before {
                    return Err(format!("{name}: the ticks changed nothing").into());
                }
            }
        }
        Ok(())
    }

    /// A fresh seeded floor with `count` guests standing on it in a spaced grid, each with
    /// its own motion body, some stacks and a long pearl cooldown. The hub never listens:
    /// no socket is bound and nothing is sent anywhere the guests' dead channels reject.
    fn hot_player_guests(&mut self, count: u64) -> Result<()> {
        self.hot_level(11, 2)?;
        self.options.dedicated = Some(Vec::new());
        let settings = crate::game::lan::LanSettings {
            port: 0,
            guest_commands: false,
            force_game_mode: false,
        };
        let mut net = NetConfig::lan(0, "PlayerBench".into(), 64);
        net.listen = false;
        let config = HubConfig {
            default_game_mode: 0,
            guest_commands: false,
            force_game_mode: false,
            hardcore: false,
            view_distance: 10,
            simulation_distance: 10,
            dimension: "minecraft:overworld".into(),
            allow_flight: false,
            seed: 0,
            max_players: 64,
            integrated: false,
            levels: Default::default(),
            level_seeds: Default::default(),
        };
        self.lan_host(settings, net, config)?;
        for index in 0..count {
            let conn = index as u32 + 1;
            let x = -14.0 + (index % 8) as f64 * 4.0;
            let z = -14.0 + (index / 8) as f64 * 4.0;
            let at = [x, f64::from(FLOOR + 1), z];
            let motion = PlayerMotion::new(
                self.motion,
                Vec3::new(at[0], at[1], at[2]),
            )
            .map_err(|e| format!("guest {conn}'s body: {e}"))?;
            let (tx, _rx) = std::sync::mpsc::channel();
            let mut guest = Guest::new(
                Joined {
                    conn,
                    uuid: u128::from(conn) + 10_000,
                    name: format!("bench{conn}"),
                    properties: Vec::new(),
                    info: ClientInformation::new(8),
                    brand: String::new(),
                    sender: PlayerSender::new(tx, Arc::default()),
                    latency: Arc::new(AtomicI32::new(0)),
                    address: "127.0.0.1:1".parse().unwrap(),
                    expected: false,
                },
                conn as i32 + 100,
                at,
                8,
            );
            guest.placed = true;
            guest.loaded = true;
            guest.motion = Some(Box::new(motion));
            guest.inventory[0] = Some(ItemStack::new("minecraft:diamond", 17));
            guest.inventory[5] = Some(ItemStack::new("minecraft:cooked_beef", 9));
            guest.inventory[4] = Some(ItemStack::new("minecraft:ender_pearl", 3));
            guest.carried = Some(ItemStack::new("minecraft:diamond", 3));
            let host = self.lan.as_mut().ok_or("the bench hub did not start")?;
            host.hub.guests.push(guest);
            host.play
                .entry(conn)
                .or_default()
                .cooldowns
                .add("minecraft:ender_pearl".into(), 10_000);
        }
        Ok(())
    }

    /// Queue this tick's recorded move for every guest, as the hub's packet drain does.
    fn queue_guest_moves(&mut self, count: u64) {
        self.queue_guest_moves_at(count, 0);
    }

    fn queue_guest_moves_at(&mut self, count: u64, tick: u64) {
        let Some(host) = self.lan.as_mut() else {
            return;
        };
        for index in 0..count as usize {
            let delta = DELTAS[(index + tick as usize) % DELTAS.len()];
            host.hub.guests.update(index, |guest| {
                let to = std::array::from_fn(|axis| guest.position[axis] + delta[axis]);
                guest.moves.push(GuestMove {
                    from: guest.position,
                    to,
                    on_ground: true,
                    horizontal_collision: false,
                    rests_on_ground: true,
                    boundary: None,
                });
                guest.moves_from_ground = true;
                guest.accept_move(to);
            });
        }
    }

    /// One diamond at every guest's feet, for the pickup the tick then takes.
    fn drop_diamonds(&mut self, count: u64) {
        let positions: Vec<[f64; 3]> = self
            .lan
            .as_ref()
            .map(|host| {
                host.hub
                    .guests
                    .iter()
                    .take(count as usize)
                    .map(|guest| {
                        let mut at = guest.position;
                        at[1] += 0.2;
                        at
                    })
                    .collect()
            })
            .unwrap_or_default();
        for at in positions {
            let _ = self.spawn_item(
                ItemStack::new("minecraft:diamond", 1),
                at,
                [0.0; 3],
                0,
            );
        }
    }

    /// What the ticks left: where every guest stands, its body's clock, food and stacks.
    fn hot_player_state(&self) -> Vec<(u64, u64, u64, i32, i32, Vec<u32>, u32)> {
        let Some(host) = self.lan.as_ref() else {
            return Vec::new();
        };
        host.hub
            .guests
            .iter()
            .map(|guest| {
                let ticks = guest
                    .motion
                    .as_ref()
                    .map_or(0, |motion| motion.health.tick_count);
                (
                    guest.position[0].to_bits(),
                    guest.position[1].to_bits(),
                    guest.position[2].to_bits(),
                    ticks,
                    guest.food,
                    guest
                        .inventory
                        .iter()
                        .map(|stack| stack.as_ref().map_or(0, |stack| stack.count))
                        .collect(),
                    guest.carried.as_ref().map_or(0, |stack| stack.count),
                )
            })
            .collect()
    }
}
