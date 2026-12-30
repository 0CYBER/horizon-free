//! Face sprite pickers native mods register (`register_face_sprite_pickers`): connected textures a
//! mod picks per position (Create's `ConnectedTextureBehaviour`). Resolved per state when the mesh
//! tables build, so a block no picker names meshes as before, and the faces of one it names that
//! draw one of the picker's sprites ask the mod, on the meshing workers, which sprite they draw.
use super::{MeshTables, Tints, mod_tint::Region};
use crate::connected::TileLayer;
use horizon_assets::model::Direction as D;
use horizon_core::geometry::Direction;
use horizon_world::registry::{BlockRegistry, BlockStateId};
use mod_api::{
    __private::render_registrations::{self as render, RegisteredPicker},
    FaceSpritePickerRegistration, PickedFace, SpritePick,
};
use std::{cell::RefCell, collections::BTreeMap};

/// Sets the native mods' face sprite pickers, once, before the resources first load; each later
/// resource load puts their sprites in the block atlas and [`MeshTables::new`] applies them. False
/// when already set.
pub fn register_face_sprite_pickers(registrations: Vec<FaceSpritePickerRegistration>) -> bool {
    render::register_face_sprite_pickers(registrations)
}

/// Whether any mod picker is registered, so the game prepares the block values its faces read.
pub fn has_face_sprite_pickers() -> bool {
    !registered().is_empty()
}

/// The block atlas sprites the registered pickers name, for the resource load to insert.
pub(crate) fn face_sprite_picker_sprites() -> impl Iterator<Item = &'static str> + Clone {
    registered()
        .iter()
        .flat_map(|picker| picker.sprites.iter().map(String::as_str))
}

/// What [`register_face_sprite_pickers`] set; none before.
pub(super) fn registered() -> &'static [RegisteredPicker] {
    render::face_sprite_pickers().unwrap_or(&[])
}

/// One registration, its sprites as one resource load placed them.
struct Slot {
    picker: &'static RegisteredPicker,
    /// The layers of its sprites and their indices, sorted by layer: a face drawing one asks it.
    originals: Box<[(u16, u32)]>,
    /// Its sprites' layers, by index; none for a sprite the atlas lacks.
    targets: Box<[Option<u16>]>,
}

/// The states mods pick face sprites for, and their pickers.
#[derive(Default)]
pub(super) struct FacePickers {
    /// By state: 1 + its slot, 0 for none. Empty while no picker names a block.
    by_state: Vec<u16>,
    slots: Vec<Slot>,
}

impl FacePickers {
    /// The pickers of `registered` over the states of `registry`, their sprites at
    /// `sprite_layers`: the last registration naming a block wins. A block no state has is logged
    /// and skipped.
    pub(super) fn new(
        registry: &BlockRegistry,
        sprite_layers: &BTreeMap<String, u32>,
        registered: &'static [RegisteredPicker],
    ) -> Self {
        let mut by_block = BTreeMap::new();
        let mut slots = Vec::new();
        for picker in registered.iter().take(usize::from(u16::MAX - 1)) {
            let targets: Box<[Option<u16>]> = picker
                .sprites
                .iter()
                .map(|name| {
                    sprite_layers
                        .get(name)
                        .and_then(|&layer| u16::try_from(layer).ok())
                })
                .collect();
            let mut originals: Vec<(u16, u32)> = targets
                .iter()
                .enumerate()
                .filter_map(|(index, layer)| Some(((*layer)?, index as u32)))
                .collect();
            // Each sprite keeps a layer of its own (`Sprites::keep_apart`); one listed twice, or a
            // missing one standing on the missing texture, shares it, and the first listed answers.
            originals.sort_by_key(|&(layer, _)| layer);
            let slot = slots.len() as u16 + 1;
            slots.push(Slot {
                picker,
                originals: originals.into(),
                targets,
            });
            for block in &picker.blocks {
                by_block.insert(block.as_str(), slot);
            }
        }
        let mut found = std::collections::BTreeSet::new();
        let mut by_state = Vec::new();
        for id in 0..registry.len() as u32 {
            let Some(state) = registry.state(BlockStateId(id)) else {
                continue;
            };
            let Some(&slot) = by_block.get(state.name.as_str()) else {
                continue;
            };
            found.insert(state.name.as_str());
            if by_state.is_empty() {
                by_state = vec![0; registry.len()];
            }
            by_state[id as usize] = slot;
        }
        for block in by_block.keys().filter(|b| !found.contains(*b)) {
            log::warn!("Horizon: a face sprite picker names {block}, which no block is");
        }
        Self { by_state, slots }
    }

    /// No picker names any block: faces never ask.
    pub(super) fn is_empty(&self) -> bool {
        self.by_state.is_empty()
    }

    /// The sprite and the rectangle of it a face of state `id` drawing sprite `layer`, facing
    /// `side`, at block `world` draws instead, as its picker answers; none to keep the face. Only a
    /// face drawing one of its picker's sprites asks it.
    pub(super) fn pick(
        &self,
        tables: &MeshTables,
        tints: &mut Tints<'_>,
        (id, layer): (u32, u16),
        side: D,
        world: [i32; 3],
        nether: bool,
    ) -> Option<(TileLayer, [f32; 4])> {
        let slot = usize::from(*self.by_state.get(id as usize)?).checked_sub(1)?;
        let slot = &self.slots[slot];
        let first = slot.originals.partition_point(|&(l, _)| l < layer);
        let &(found, sprite) = slot.originals.get(first)?;
        if found != layer || slot.picker.failed() {
            return None;
        }
        let values = tables.mod_tints.values();
        let state = &values.states[id as usize];
        let face = PickedFace::new(
            state,
            values.metadata.as_ref(),
            world,
            direction(side),
            sprite,
        );
        let region = Region {
            tables,
            tints: RefCell::new(tints),
            nether,
        };
        let picked = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            slot.picker.callback().pick(&face, &region)
        }));
        let (sprite, uv) = match picked {
            Ok(SpritePick::Keep) => return None,
            Ok(SpritePick::Sprite { sprite, uv }) => (sprite, uv),
            // A case the mesher does not draw.
            Ok(_) => return None,
            Err(_) => {
                if slot.picker.mark_failed() {
                    log::warn!("Horizon: a face sprite picker panicked; it is asked no more");
                }
                return None;
            }
        };
        let target = slot.targets.get(sprite as usize).copied().flatten();
        let inside = uv.iter().all(|c| (0.0..=1.0).contains(c));
        match target {
            Some(layer) if inside => Some((
                TileLayer::Layer {
                    layer,
                    // The face's own pass; its sprite may have clear texels.
                    translucent: false,
                    opaque: false,
                },
                uv,
            )),
            _ => {
                if slot.picker.mark_refused() {
                    log::warn!(
                        "Horizon: a face sprite picker picked sprite {sprite} at {uv:?}, which its \
                         {} sprites lack; the face keeps its own",
                        slot.targets.len()
                    );
                }
                None
            }
        }
    }
}

/// `uv`, a point within a face's sprite, squeezed into the rectangle `[u0, v0, u1, v1]`.
pub(super) fn squeeze([u, v]: [f32; 2], [u0, v0, u1, v1]: [f32; 4]) -> [f32; 2] {
    [u0 + u * (u1 - u0), v0 + v * (v1 - v0)]
}

fn direction(side: D) -> Direction {
    match side {
        D::Down => Direction::Down,
        D::Up => Direction::Up,
        D::North => Direction::North,
        D::South => Direction::South,
        D::West => Direction::West,
        D::East => Direction::East,
    }
}
