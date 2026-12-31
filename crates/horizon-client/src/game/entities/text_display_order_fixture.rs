//! The order a frame draws what blends of several text displays in:
//! `tools/test_text_display_order_parity.py` compares it with vanilla.
use super::Game;
use horizon_client::{Result, motion::PlayerMotion};
use horizon_core::{geometry::Vec3, nbt::Tag};
use horizon_protocol::{
    connection::Pipe,
    entity_data::{Value, serializer},
    packets::play::{self, Clientbound as C},
};
use serde::Deserialize;
use serde_json::json;
use std::path::Path;

#[derive(Deserialize)]
struct Scene {
    name: String,
    displays: Vec<Shown>,
}

#[derive(Deserialize)]
struct Shown {
    /// From the camera.
    position: [f64; 3],
    /// Packed.
    yaw: i8,
    scale: Vec<f32>,
    text: String,
    /// 0xRRGGBB.
    color: u32,
    background: i32,
    opacity: i8,
}

const CAMERA: glam::DVec3 = glam::DVec3::new(0.0, 64.0, 0.0);

impl Game<'_> {
    fn fixture_text_order(&mut self, scene: &Scene) -> Result<Vec<String>> {
        let shown: Vec<i32> = self.text_displays.keys().copied().collect();
        self.handle_packet(C::RemoveEntities(play::RemoveEntities { ids: shown }))?;
        let kinds = self
            .remote
            .as_ref()
            .unwrap()
            .builtin
            .get("minecraft:entity_type");
        let kind = kinds.and_then(|kinds| kinds.id("minecraft:text_display"));
        let kind = kind.ok_or("no text_display in minecraft:entity_type")?;
        for (id, display) in (10..).zip(&scene.displays) {
            self.handle_packet(C::AddEntity(play::AddEntity {
                id,
                uuid: id as u128,
                kind,
                position: (CAMERA + glam::DVec3::from(display.position)).to_array(),
                velocity: [0.0; 3],
                pitch: 0,
                yaw: display.yaw,
                head_yaw: 0,
                data: 0,
            }))?;
            let mut text = horizon_core::nbt::Compound::default();
            text.insert("text".into(), Tag::String(display.text.as_str().into()));
            let color = format!("#{:06X}", display.color);
            text.insert("color".into(), Tag::String(color.as_str().into()));
            let values = vec![
                (
                    12,
                    serializer::VECTOR3,
                    Value::Floats(display.scale.clone()),
                ),
                (23, serializer::COMPONENT, Value::Text(Tag::Compound(text))),
                (25, serializer::INT, Value::Int(display.background)),
                (26, serializer::BYTE, Value::Byte(display.opacity)),
            ];
            self.handle_packet(C::SetEntityData(play::SetEntityData { id, values }))?;
        }
        self.tick_remote_entities(true);
        let mut out = Vec::new();
        self.text_display_geometry(CAMERA, 1.0, &mut out, &mut Vec::new());
        let colors = out.iter().step_by(4).map(|quad| quad.color.to_le_bytes());
        // Opaque text is drawn before all of it, in both.
        Ok((colors.filter(|c| c[3] != 255))
            .map(|[r, g, b, a]| format!("{a:02x}{r:02x}{g:02x}{b:02x}"))
            .collect())
    }

    pub(super) fn run_text_display_order_fixture(&mut self, directory: &Path) -> Result<()> {
        let inputs: Vec<Scene> =
            serde_json::from_str(&std::fs::read_to_string(directory.join("inputs.json"))?)?;
        let (client, peer) = Pipe::pair();
        self.connect_local(client, "TextDisplayOrderFixture")?;
        let remote = self.remote.as_mut().unwrap();
        remote.entity_id = 1;
        remote.logged_in = true;
        self.player = Some(PlayerMotion::new(self.motion, Vec3::new(0.0, 100.0, 0.0))?);
        let mut rows = Vec::new();
        for scene in &inputs {
            rows.push(json!({ "name": scene.name, "colors": self.fixture_text_order(scene)? }));
        }
        peer.shutdown();
        self.remote = None;
        std::fs::write(directory.join("rust.json"), serde_json::to_vec(&rows)?)?;
        Ok(())
    }
}
