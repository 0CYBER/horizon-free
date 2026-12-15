//! Typed projection of gameplay facts. Scalar conversions deliberately retain Value's
//! permissive defaults; maps retain its last-key-wins behavior. Repeated geometry stays
//! borrowed until it is interned, rather than allocating a JSON tree for every state.
mod decode;
use crate::{json_file, level::GameplayStateSource};
pub use decode::Entry;
use decode::{Gameplay, Validate};
use std::{io, path::Path};

/// Read and validate the document while its raw geometry is still borrowed.
/// The client can overlap validation with building the block tables. A JSON
/// error takes precedence over any errors reported by the consumer.
pub fn with_states<T, E: From<io::Error>>(
    root: &Path,
    parallel: bool,
    consume: impl FnOnce(&[Entry<'_>]) -> Result<T, E>,
) -> Result<T, E> {
    let path = root.join("gameplay-facts.json");
    let bytes = json_file::read_bytes(&path)?;
    let validate = || json_file::parse::<Validate>(&path, &bytes).map(drop);
    let decode = || {
        let raw: Gameplay<'_> = json_file::parse(&path, &bytes)?;
        let entries = raw
            .states
            .0
            .ok_or_else(|| crate::compression::invalid("missing gameplay states"))?;
        consume(&entries)
    };
    if !parallel {
        validate()?;
        return decode();
    }
    std::thread::scope(|scope| {
        let validated = scope.spawn(validate);
        let decoded = decode();
        validated
            .join()
            .unwrap_or_else(|panic| std::panic::resume_unwind(panic))?;
        decoded
    })
}

impl GameplayStateSource for Entry<'_> {
    fn flag(&self, name: &str) -> bool {
        match name {
            "replaceable" => self.replaceable,
            "random_ticks" => self.random_ticks,
            "solid_render" => self.solid_render,
            "liquid" => self.liquid,
            "block_entity" => self.block_entity,
            "ignited_by_lava" => self.ignited_by_lava,
            "can_occlude" => self.can_occlude,
            "full_collision" => self.full_collision,
            "skylight_down" => self.skylight_down,
            "requires_tool" => self.requires_tool,
            "shape_occlusion" => self.shape_occlusion,
            _ => false,
        }
    }
    fn unsigned(&self, name: &str) -> u64 {
        match name {
            "emission" => self.emission.as_u64().unwrap_or(0),
            "dampening" => self.dampening.as_u64().unwrap_or(0),
            _ => 0,
        }
    }
    fn number(&self, name: &str) -> f64 {
        match name {
            "hardness" => self.hardness.as_f64().unwrap_or(0.0),
            _ => 0.0,
        }
    }
    fn text(&self, name: &str) -> &str {
        match name {
            "push" => self.push.as_deref().unwrap_or(""),
            _ => "",
        }
    }
    fn sound_number(&self, name: &str) -> f64 {
        match name {
            "volume" => self.sound.volume,
            "pitch" => self.sound.pitch,
            _ => 1.0,
        }
    }
    fn sound_id(&self, name: &str) -> &str {
        match name {
            "place" => self.sound.place.id.as_deref().unwrap_or(""),
            "break" => self.sound.on_break.id.as_deref().unwrap_or(""),
            "fall" => self.sound.fall.id.as_deref().unwrap_or(""),
            _ => "",
        }
    }
}

#[cfg(test)]
mod tests;
