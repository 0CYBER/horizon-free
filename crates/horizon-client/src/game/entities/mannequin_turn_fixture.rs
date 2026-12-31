//! How a mannequin's body follows the turns and moves a server sends:
//! `tools/test_mannequin_turn_parity.py` compares it with vanilla.
use super::Game;
use horizon_client::{Result, motion::PlayerMotion};
use horizon_core::geometry::Vec3;
use horizon_protocol::{
    connection::Pipe,
    packets::play::{self, Clientbound as C},
};
use serde::Deserialize;
use serde_json::json;
use std::path::Path;

/// The tick, the way in 1/4096 of a block, the packed yaw and pitch, the packed head yaw.
type Sent = (u32, Option<[i16; 3]>, Option<(i8, i8)>, Option<i8>);

#[derive(Deserialize)]
struct Turns {
    name: String,
    /// The packed yaw it is added with, its head's too.
    yaw: i8,
    ticks: u32,
    moves: Vec<Sent>,
}

const MANNEQUIN: i32 = 2;

impl Game<'_> {
    fn fixture_turns(&mut self, case: &Turns) -> Result<Vec<[String; 3]>> {
        let ids = vec![MANNEQUIN];
        self.handle_packet(C::RemoveEntities(play::RemoveEntities { ids }))?;
        let kinds = self
            .remote
            .as_ref()
            .unwrap()
            .builtin
            .get("minecraft:entity_type");
        let kind = kinds.and_then(|kinds| kinds.id("minecraft:mannequin"));
        self.handle_packet(C::AddEntity(play::AddEntity {
            id: MANNEQUIN,
            uuid: 2,
            kind: kind.ok_or("no mannequin in minecraft:entity_type")?,
            position: [1.5, 64.0, 2.5],
            velocity: [0.0; 3],
            pitch: 0,
            yaw: case.yaw,
            head_yaw: case.yaw,
            data: 0,
        }))?;
        let mut ticks = Vec::new();
        for tick in 0..case.ticks {
            for &(_, by, rotation, head) in case.moves.iter().filter(|m| m.0 == tick) {
                let moved = play::MoveEntity {
                    id: MANNEQUIN,
                    delta: by.map(play::VecDelta::Linear),
                    rotation,
                    on_ground: false,
                };
                match (by, rotation) {
                    (None, None) => {}
                    (None, _) => {
                        self.handle_packet(C::MoveEntityRot(play::MoveEntityRot(moved)))?
                    }
                    (_, None) => {
                        self.handle_packet(C::MoveEntityPos(play::MoveEntityPos(moved)))?
                    }
                    _ => self.handle_packet(C::MoveEntityPosRot(play::MoveEntityPosRot(moved)))?,
                }
                if let Some(head_yaw) = head {
                    let id = MANNEQUIN;
                    self.handle_packet(C::RotateHead(play::RotateHead { id, head_yaw }))?;
                }
            }
            self.tick_remote_entities(true);
            let mannequin = self.mobs.iter().find(|m| m.id == MANNEQUIN as u32);
            let m = mannequin.ok_or("the mannequin is gone")?;
            ticks.push([m.yaw, m.head_yaw, m.body_yaw].map(|v| format!("{:08x}", v.to_bits())));
        }
        Ok(ticks)
    }

    pub(super) fn run_mannequin_turn_fixture(&mut self, directory: &Path) -> Result<()> {
        let inputs: Vec<Turns> =
            serde_json::from_str(&std::fs::read_to_string(directory.join("inputs.json"))?)?;
        let (client, peer) = Pipe::pair();
        self.connect_local(client, "MannequinTurnFixture")?;
        let remote = self.remote.as_mut().unwrap();
        remote.entity_id = 1;
        remote.logged_in = true;
        self.player = Some(PlayerMotion::new(self.motion, Vec3::new(0.0, 100.0, 0.0))?);
        let mut rows = Vec::new();
        for case in &inputs {
            rows.push(json!({ "name": case.name, "ticks": self.fixture_turns(case)? }));
        }
        peer.shutdown();
        self.remote = None;
        std::fs::write(directory.join("rust.json"), serde_json::to_vec(&rows)?)?;
        Ok(())
    }
}
