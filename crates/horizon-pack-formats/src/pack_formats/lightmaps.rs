//! OptiFine and Polytone lightmap pictures on the renderer's light palette hook.

use horizon_client_render::{
    environment::Sky, hud, pack_hooks::Lightmaps, resource_source::ResourceSource,
};
use horizon_optifine::lightmap::{Lightmaps as Pictures, Slot};
use std::cell::Cell;
use std::sync::Arc;

/// Bound the bytes read per picture and across all lightmap candidates in a pack.
const MAX_FILE: u64 = 16 << 20;
const MAX_TOTAL: u64 = 64 << 20;

/// Pack lightmap pictures as the renderer's light palettes. Both the trait and the picture type
/// are other crates', so this crate's own type carries the implementation (the orphan rule).
struct PackLightmaps(Pictures);

fn slot_index(slot: Slot) -> usize {
    match slot {
        Slot::Overworld => 0,
        Slot::Nether => 1,
        Slot::End => 2,
        Slot::Rain => 3,
        Slot::Thunder => 4,
    }
}

fn optifine_name(slot: Slot) -> &'static str {
    match slot {
        Slot::Overworld => "world0",
        Slot::Nether => "world-1",
        Slot::End => "world1",
        Slot::Rain => "world0_rain",
        Slot::Thunder => "world0_thunder",
    }
}

/// Classify `assets/<namespace>/polytone/lightmaps/<stem>.png` into a lightmap slot and
/// precedence key `(non_minecraft_namespace, stem_rank)`. Lower keys win.
fn parse_polytone_path(path: &str) -> Option<(Slot, bool, u8)> {
    let rest = path.strip_prefix("assets/")?;
    let (namespace, rest) = rest.split_once('/')?;
    let stem = rest
        .strip_prefix("polytone/lightmaps/")?
        .strip_suffix(".png")?;
    // A bare stem targets `<namespace>:<stem>`, so it only addresses vanilla dimensions under
    // `minecraft`; other namespaces must use the cross-namespace `minecraft/<name>` form.
    if !stem.contains('/') && namespace != "minecraft" {
        return None;
    }
    let (slot, rank) = match stem {
        "overworld" => (Slot::Overworld, 0),
        "minecraft/overworld" => (Slot::Overworld, 1),
        "world0" => (Slot::Overworld, 2),
        "overworld_rain" => (Slot::Rain, 0),
        "minecraft/overworld_rain" => (Slot::Rain, 1),
        "world0_rain" => (Slot::Rain, 2),
        "overworld_thunder" => (Slot::Thunder, 0),
        "minecraft/overworld_thunder" => (Slot::Thunder, 1),
        "world0_thunder" => (Slot::Thunder, 2),
        "the_nether" => (Slot::Nether, 0),
        "minecraft/the_nether" => (Slot::Nether, 1),
        "nether" => (Slot::Nether, 2),
        "world-1" => (Slot::Nether, 3),
        "the_end" => (Slot::End, 0),
        "minecraft/the_end" => (Slot::End, 1),
        "end" => (Slot::End, 2),
        "world1" => (Slot::End, 3),
        _ => return None,
    };
    Some((slot, namespace != "minecraft", rank))
}

fn polytone_candidates(root: &ResourceSource) -> [Vec<String>; 5] {
    let mut ranked: [Vec<(bool, u8, String)>; 5] = std::array::from_fn(|_| Vec::new());
    for path in root.list_under("assets", &["polytone/lightmaps"]) {
        if let Some((slot, non_minecraft, rank)) = parse_polytone_path(&path) {
            ranked[slot_index(slot)].push((non_minecraft, rank, path));
        }
    }
    ranked.map(|mut list| {
        list.sort();
        list.into_iter().map(|(_, _, path)| path).collect()
    })
}

fn decode_png(bytes: &[u8]) -> Option<(u32, u32, Vec<u8>)> {
    // Bound both dimensions before allocating the decoder's output buffer.
    let (width, height) = hud::png_bytes_size(bytes)?;
    if width == 0 || width > hud::MAX_ATLAS_SIZE || !matches!(height, 32 | 64) {
        return None;
    }
    let (width, height, rgba) = hud::decode_bytes(bytes).ok()?;
    if width == 0
        || !matches!(height, 32 | 64)
        || rgba.len() as u64 != u64::from(width) * u64::from(height) * 4
    {
        return None;
    }
    Some((width, height, rgba))
}

pub(super) fn load(root: &ResourceSource) -> Option<Arc<dyn Lightmaps>> {
    let polytone = polytone_candidates(root);
    let left = Cell::new(MAX_TOTAL);
    let read_picture = |path: &str| {
        if !root.contains(path) {
            return None;
        }
        let max = MAX_FILE.min(left.get());
        if max == 0 {
            return None;
        }
        match root.read_limited(path, max) {
            Ok(bytes) => {
                left.set(left.get() - bytes.len() as u64);
                decode_png(&bytes)
            }
            Err(e) => {
                if e.kind() != std::io::ErrorKind::NotFound {
                    left.set(left.get().saturating_sub(max + 1));
                    log::warn!("lightmap {path}: {e}");
                }
                None
            }
        }
    };
    let pictures = Pictures::from_slots(|slot| {
        let name = optifine_name(slot);
        polytone[slot_index(slot)]
            .iter()
            .map(String::as_str)
            .find_map(&read_picture)
            .or_else(|| {
                ["optifine", "mcpatcher"].into_iter().find_map(|dir| {
                    let path = format!("assets/minecraft/{dir}/lightmap/{name}.png");
                    read_picture(&path)
                })
            })
    })?;
    Some(Arc::new(PackLightmaps(pictures)))
}

impl Lightmaps for PackLightmaps {
    fn columns(&self, sky: &Sky, flicker: f32, night_vision: bool) -> Option<[[f32; 3]; 32]> {
        // The 26.3 day timeline's sky light factor runs from 0.24 at night to 1 at noon.
        let daylight = (sky.sky_light_factor - 0.24) / 0.76;
        self.0.columns(
            sky.lightmap_world,
            sky.lightmap_weather,
            daylight,
            sky.lightning_flash,
            flicker,
            night_vision,
        )
    }
}
