//! The native parity harness summons an entity for each `Glowing` value on an empty world and
//! reports shared flag 6 as a LAN host would send it.
use super::{Game, lan::LanSettings};
use horizon_client::{
    Result,
    chunk::Chunk,
    lan::{NetConfig, entity::States, hub::HubConfig},
};
use horizon_protocol::entity_data::Value;
use serde::Deserialize;
use std::{collections::HashSet, path::Path, sync::Arc};

#[derive(Deserialize)]
struct Case {
    kind: String,
    nbt: String,
}

impl Game<'_> {
    pub(super) fn run_glowing_tag_fixture(&mut self, directory: &Path) -> Result<()> {
        let cases: Vec<Case> =
            serde_json::from_str(&std::fs::read_to_string(directory.join("inputs.json"))?)?;
        self.build_registries();
        self.set_allow_commands(true);
        self.world
            .chunks
            .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
        self.reset_entity_residency();
        self.host_without_listening()?;
        // Each case's entity is the one its summon added: not every kind keeps a given UUID.
        let mut seen = HashSet::new();
        let mut output = Vec::with_capacity(cases.len());
        for case in &cases {
            let data = case.nbt.trim_start_matches('{').trim_end_matches('}');
            let command = format!("summon {} 0.5 64 0.5 {{NoGravity:1b,{data}}}", case.kind);
            if !self.run_command(&command) {
                return Err(format!("{command} failed").into());
            }
            let mut states = States::default();
            self.lan_object_states(&mut states, false, 0);
            self.lan_entity_uuids(&mut states);
            let added: Vec<_> = states
                .as_slice()
                .iter()
                .filter(|e| e.kind == case.kind && seen.insert(e.id))
                .collect();
            let [entity] = added[..] else {
                return Err(format!("{command} added {} entities", added.len()).into());
            };
            output.push(entity.meta.iter().any(|(id, _, value)| {
                *id == 0 && matches!(value, Value::Byte(f) if f & 0x40 != 0)
            }));
        }
        std::fs::write(directory.join("rust.json"), serde_json::to_vec(&output)?)?;
        Ok(())
    }

    /// The entity states come from a LAN host: one with no socket and no guests.
    fn host_without_listening(&mut self) -> Result<()> {
        let settings = LanSettings {
            port: 0,
            guest_commands: false,
            force_game_mode: false,
        };
        let net = NetConfig {
            listen: false,
            announce: false,
            lod_distance: 0,
            ..NetConfig::lan(0, String::new(), 2)
        };
        let config = HubConfig {
            default_game_mode: 0,
            guest_commands: false,
            force_game_mode: false,
            hardcore: false,
            view_distance: 2,
            simulation_distance: 2,
            dimension: self.dim.id().to_owned(),
            allow_flight: true,
            seed: 0,
            max_players: 1,
            integrated: true,
            levels: self.level_shapes.clone(),
            level_seeds: self.levels.runtime.seeds(),
        };
        self.lan_host(settings, net, config)?;
        Ok(())
    }
}
