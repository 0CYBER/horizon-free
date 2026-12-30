//! Where a client seats a display on what it rides, and how the display eases to the moves it is
//! sent: `tools/test_display_motion_parity.py` compares both with vanilla.
use super::Game;
use horizon_client::{Result, motion::PlayerMotion};
use horizon_core::geometry::Vec3;
use horizon_protocol::{
    connection::Pipe,
    entity_data::{Value, serializer},
    packets::play::{self, Clientbound as C},
};
use serde::Deserialize;
use serde_json::json;
use std::path::Path;

#[derive(Deserialize)]
struct Inputs {
    seats: Vec<Seat>,
    moves: Vec<Moves>,
}

#[derive(Deserialize)]
struct Seat {
    name: String,
    vehicle: String,
    /// `Interaction.DATA_HEIGHT_ID`.
    height: Option<f32>,
    /// `ArmorStand.DATA_CLIENT_FLAGS`.
    flags: Option<i8>,
    /// `minecraft:scale`.
    scale: Option<f64>,
}

#[derive(Deserialize)]
struct Moves {
    name: String,
    /// On an armor stand.
    rides: bool,
    /// `Display.DATA_POS_ROT_INTERPOLATION_DURATION_ID`.
    duration: i32,
    ticks: u32,
    /// The tick, the way in 1/4096 of a block, the packed yaw and pitch.
    moves: Vec<(u32, Option<[i16; 3]>, Option<(i8, i8)>)>,
}

const VEHICLE: i32 = 2;
const DISPLAY: i32 = 3;

fn bits(at: glam::DVec3) -> [String; 3] {
    at.to_array().map(|v| format!("{:016x}", v.to_bits()))
}

impl Game<'_> {
    /// The protocol id the server's registries give `name`.
    fn fixture_id(&self, registry: &str, name: &str) -> Result<i32> {
        let remote = self.remote.as_ref();
        (remote.and_then(|r| r.builtin.get(registry)?.id(name)))
            .ok_or_else(|| format!("no {name} in {registry}").into())
    }

    fn fixture_entity(&mut self, id: i32, kind: &str) -> Result<()> {
        let kind = self.fixture_id("minecraft:entity_type", kind)?;
        self.handle_packet(C::AddEntity(play::AddEntity {
            id,
            uuid: id as u128,
            kind,
            position: [1.5, 64.0, 2.5],
            velocity: [0.0; 3],
            pitch: 0,
            yaw: 0,
            head_yaw: 0,
            data: 0,
        }))
    }

    fn fixture_data(&mut self, id: i32, value: (u8, i32, Value)) -> Result<()> {
        let values = vec![value];
        self.handle_packet(C::SetEntityData(play::SetEntityData { id, values }))
    }

    /// A new display, on a new `vehicle` if there is one.
    fn fixture_display(&mut self, vehicle: Option<&str>) -> Result<()> {
        let ids = vec![DISPLAY, VEHICLE];
        self.handle_packet(C::RemoveEntities(play::RemoveEntities { ids }))?;
        self.fixture_entity(DISPLAY, "minecraft:item_display")?;
        let Some(vehicle) = vehicle else {
            return Ok(());
        };
        self.fixture_entity(VEHICLE, vehicle)?;
        self.handle_packet(C::SetPassengers(play::SetPassengers {
            vehicle: VEHICLE,
            passengers: vec![DISPLAY],
        }))
    }

    fn fixture_seat(&mut self, case: &Seat) -> Result<glam::DVec3> {
        self.fixture_display(Some(&case.vehicle))?;
        if let Some(height) = case.height {
            self.fixture_data(VEHICLE, (9, serializer::FLOAT, Value::Float(height)))?;
        }
        if let Some(flags) = case.flags {
            self.fixture_data(VEHICLE, (15, serializer::BYTE, Value::Byte(flags)))?;
        }
        if let Some(base) = case.scale {
            let attribute = self.fixture_id("minecraft:attribute", "minecraft:scale")?;
            self.handle_packet(C::UpdateAttributes(play::UpdateAttributes {
                id: VEHICLE,
                values: vec![play::AttributeSnapshot {
                    attribute,
                    base,
                    modifiers: Vec::new(),
                }],
            }))?;
        }
        self.position_riders();
        Ok(self.text_displays[&DISPLAY].position())
    }

    fn fixture_moves(&mut self, case: &Moves) -> Result<Vec<serde_json::Value>> {
        self.fixture_display(case.rides.then_some("minecraft:armor_stand"))?;
        let duration = Value::Int(case.duration);
        self.fixture_data(DISPLAY, (10, serializer::INT, duration))?;
        let mut ticks = Vec::new();
        for tick in 0..case.ticks {
            for &(_, by, rotation) in case.moves.iter().filter(|m| m.0 == tick) {
                let moved = play::MoveEntity {
                    id: DISPLAY,
                    delta: by.map(play::VecDelta::Linear),
                    rotation,
                    on_ground: false,
                };
                self.handle_packet(match (by, rotation) {
                    (None, _) => C::MoveEntityRot(play::MoveEntityRot(moved)),
                    (_, None) => C::MoveEntityPos(play::MoveEntityPos(moved)),
                    _ => C::MoveEntityPosRot(play::MoveEntityPosRot(moved)),
                })?;
            }
            self.tick_remote_entities(true);
            self.position_riders();
            let display = &self.text_displays[&DISPLAY];
            let [yaw, pitch] = display
                .tick_rotation()
                .map(|v| format!("{:08x}", v.to_bits()));
            ticks.push(json!({
                "yaw": yaw,
                "pitch": pitch,
                "position": bits(display.position()),
            }));
        }
        Ok(ticks)
    }

    pub(super) fn run_display_motion_fixture(&mut self, directory: &Path) -> Result<()> {
        let inputs: Inputs =
            serde_json::from_str(&std::fs::read_to_string(directory.join("inputs.json"))?)?;
        let (client, peer) = Pipe::pair();
        self.connect_local(client, "DisplayMotionFixture")?;
        let remote = self.remote.as_mut().unwrap();
        remote.entity_id = 1;
        remote.logged_in = true;
        self.player = Some(PlayerMotion::new(self.motion, Vec3::new(0.0, 100.0, 0.0))?);

        let mut seats = Vec::new();
        for case in &inputs.seats {
            let position = bits(self.fixture_seat(case)?);
            seats.push(json!({ "name": case.name, "position": position }));
        }
        let mut moves = Vec::new();
        for case in &inputs.moves {
            moves.push(json!({ "name": case.name, "ticks": self.fixture_moves(case)? }));
        }
        peer.shutdown();
        self.remote = None;
        let output = json!({ "seats": seats, "moves": moves });
        std::fs::write(directory.join("rust.json"), serde_json::to_vec(&output)?)?;
        Ok(())
    }
}
