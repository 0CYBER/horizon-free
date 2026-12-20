//! Headless passenger-order regression through the real remote client paths.
use super::{Game, Keys, boats::Boat};
use horizon_client::{Result, held::Source, motion::PlayerMotion};
use horizon_core::geometry::Vec3;
use horizon_protocol::{connection::Pipe, packets::play::Serverbound};
use serde::Deserialize;
use serde_json::json;
use std::path::Path;
use winit::keyboard::KeyCode;

#[derive(Deserialize)]
struct Case {
    name: String,
    first: Vec<bool>,
    velocity: [f64; 3],
    spin: f32,
    keys: [bool; 4],
    event: i8,
}
impl Game<'_> {
    fn passenger_packet_fixture(&mut self, directory: &Path) -> Result<()> {
        use horizon_protocol::packets::play::{self, Clientbound as C};
        let at = [0.0, 100.0, 0.0];
        self.spawn_entity(4, 4, "minecraft:armor_stand", at, [0.0; 3]);
        self.spawn_entity(5, 5, "minecraft:happy_ghast", at, [0.0; 3]);
        let mut seat = |vehicle, passengers| {
            self.handle_packet(C::SetPassengers(play::SetPassengers {
                vehicle,
                passengers,
            }))
        };
        seat(3, vec![2])?;
        seat(999, vec![2])?;
        let after_unknown = self.boats[0].listed_passengers.clone();
        self.handle_packet(C::SetPassengers(play::SetPassengers {
            vehicle: 3,
            passengers: vec![999, 4, 4],
        }))?;
        let after_rejected = self.boats[0].listed_passengers.clone();
        let ejected = self.remote.as_ref().unwrap().entities[&2].vehicle.is_none();
        for (vehicle, passengers) in [(5, vec![1, 2]), (1, vec![3])] {
            self.handle_packet(C::SetPassengers(play::SetPassengers {
                vehicle,
                passengers,
            }))?;
        }
        // No Login ran, so the level the client last heard is unset: name it, or the
        // same-level respawn below reads as a dimension change and clears every mob.
        self.remote.as_mut().unwrap().heard_level = Some("minecraft:overworld".into());
        self.handle_packet(C::Respawn(play::Respawn {
            spawn: play::SpawnInfo {
                dimension_type: 0,
                dimension: "minecraft:overworld".into(),
                game_type: 0,
                previous_game_type: None,
                flat: false,
                last_death: None,
                portal_cooldown: 0,
                sea_level: 63,
            },
            keep: 0,
        }))?;
        let remote = self.remote.as_ref().unwrap();
        let ghast = self.mobs.iter().find(|mob| mob.id == 5).unwrap();
        let trace = json!({
            "unknown": after_unknown,
            "replacement": after_rejected,
            "ejected": ejected,
            "detached": self.riding.is_none() && !remote.passenger_vehicles.contains_key(&1),
            "carried_detached": remote.entities[&3].vehicle.is_none(),
            "remaining": remote.entities[&2].vehicle,
            "unrelated": remote.entities[&4].vehicle,
            "ghast_timeout": ghast.extra.counter,
            "dismount": remote.ghast_dismount.is_some(),
        });
        std::fs::write(
            directory.join("rust-packets.json"),
            serde_json::to_vec(&trace)?,
        )?;
        Ok(())
    }

    pub(super) fn run_boat_rider_fixture(&mut self, directory: &Path) -> Result<()> {
        let cases: Vec<Case> =
            serde_json::from_str(&std::fs::read_to_string(directory.join("inputs.json"))?)?;
        let (client, peer) = Pipe::pair();
        self.connect_local(client, "BoatSeatFixture")?;
        let remote = self.remote.as_mut().unwrap();
        remote.entity_id = 1;
        // The level the fixture's Respawn re-enters, so it keeps the level and its mobs as a
        // same-dimension Respawn does (`handleRespawn`); no Login was heard to say so.
        remote.heard_level = Some("minecraft:overworld".into());
        self.player = Some(PlayerMotion::new(self.motion, Vec3::new(0.0, 100.0, 0.0))?);
        self.spawn_entity(2, 2, "minecraft:armor_stand", [0.0, 100.0, 0.0], [0.0; 3]);
        self.spawn_entity(3, 3, "minecraft:oak_boat", [0.0, 100.0, 0.0], [0.0; 3]);

        let mut output = Vec::new();
        for case in cases {
            self.boats.clear();
            let mut b = Boat::new(3, "oak".into(), Vec3::new(0.0, 100.0, 0.0), 0.0);
            let [x, y, z] = case.velocity;
            b.velocity = Vec3::new(x, y, z);
            b.delta_rotation = case.spin;
            self.keys.release_source(Source::Agent);
            for (key, held) in [KeyCode::KeyA, KeyCode::KeyD, KeyCode::KeyW, KeyCode::KeyS]
                .into_iter()
                .zip(case.keys)
            {
                if held {
                    self.keys.press(key, Source::Agent);
                }
            }
            self.boats.push(b);
            let mut steps = Vec::new();
            for first in case.first {
                self.remote_set_passengers(3, if first { &[1, 2] } else { &[2, 1] });
                let mut accepts_server_moves = false;
                self.tick_remote_objects(
                    |_, p| {
                        accepts_server_moves = true;
                        p
                    },
                    |_, yaw| yaw,
                    |_| false,
                );
                self.remote_ride(
                    Keys {
                        left: case.keys[0],
                        right: case.keys[1],
                        forward: case.keys[2],
                        backward: case.keys[3],
                        ..Keys::default()
                    },
                    7,
                )?;
                let packets = self.remote_vehicle_packets();
                if case.event != 0 {
                    self.remote_boat_event(3, case.event);
                }
                let boat = &self.boats[0];
                steps.push(json!({
                    "controlled": self.remote.as_ref().unwrap().first_passenger,
                    "accepts_server_moves": accepts_server_moves,
                    "hands_busy": self.hands_busy(),
                    "moves": packets.iter().filter(|p| matches!(p, Serverbound::MoveVehicle(_))).count(),
                    "paddles": packets.iter().filter(|p| matches!(p, Serverbound::PaddleBoat(_))).count(),
                    "spin": format!("{:08x}", boat.delta_rotation.to_bits()),
                    "velocity": boat.velocity.components().map(|v| format!("{:016x}", v.to_bits())),
                }));
            }
            output.push(json!({"name": case.name, "steps": steps}));
        }
        self.passenger_packet_fixture(directory)?;
        peer.shutdown();
        self.remote = None;
        std::fs::write(directory.join("rust.json"), serde_json::to_vec(&output)?)?;
        Ok(())
    }
}
