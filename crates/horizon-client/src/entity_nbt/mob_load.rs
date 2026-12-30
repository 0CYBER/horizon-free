//! Mob NBT entry points: decode the position once before construction.
use super::*;

pub(super) enum Load<'a> {
    Saved,
    Spawn,
    Reload(&'a Mob),
    Remote,
}

impl Load<'_> {
    pub(super) fn bases(&self) -> crate::living_attributes::BaseSource {
        use crate::living_attributes::BaseSource;
        match self {
            Self::Spawn | Self::Reload(_) => BaseSource::Live,
            Self::Saved | Self::Remote => BaseSource::Saved,
        }
    }

    pub(super) fn base(&self, m: &Mob, id: &str, base: f64) -> f64 {
        match self.bases() {
            crate::living_attributes::BaseSource::Live => base,
            crate::living_attributes::BaseSource::Saved => {
                m.kind.attribute_bounds.loaded_base(id, base)
            }
        }
    }
}

/// The mob a saved compound describes. `registry` is what reads a field holding
/// a block state (an enderman's `carriedBlockState`); without one, such a field
/// is left out, as it was before it was modelled.
pub fn mob_from_nbt(
    tag: &Tag,
    types: &HashMap<String, Arc<MobType>>,
    id: u32,
    registry: Option<&BlockRegistry>,
) -> Option<Mob> {
    let position = loaded_mob_position(tag);
    let random = crate::mobs::entity_random(id, position);
    mob_from_nbt_at(tag, types, id, registry, random, position, Load::Saved)
}

/// `EntityDataAccessor.setData` loads a compound into the existing entity.
/// The living attributes must already be present when the load clamps Health.
pub fn reload_mob_from_nbt(
    tag: &Tag,
    types: &HashMap<String, Arc<MobType>>,
    resident: &Mob,
    registry: Option<&BlockRegistry>,
) -> Option<Mob> {
    let position = loaded_mob_position(tag);
    let random = crate::mobs::entity_random(resident.id, position);
    mob_from_nbt_at(
        tag,
        types,
        resident.id,
        registry,
        random,
        position,
        Load::Reload(resident),
    )
}

/// `mob_from_nbt` for a mob that is only drawn (a screen's entity): built as a client's copy is
/// (`Mob::new_remote`), so no mod part's `register_goals` or behaviour registration runs.
pub fn mob_from_nbt_remote(
    tag: &Tag,
    types: &HashMap<String, Arc<MobType>>,
    id: u32,
    registry: Option<&BlockRegistry>,
) -> Option<Mob> {
    let position = loaded_mob_position(tag);
    let random = crate::mobs::entity_random(id, position);
    mob_from_nbt_at(tag, types, id, registry, random, position, Load::Remote)
}

fn loaded_mob_position(tag: &Tag) -> Vec3 {
    // Entity.load: an absent or undecodable Pos uses Vec3.ZERO.
    position(tag).unwrap_or(Vec3::ZERO)
}

/// `mob_from_nbt` for a mob with its own random given (`Mob::with_random`).
pub fn mob_from_nbt_with_random(
    tag: &Tag,
    types: &HashMap<String, Arc<MobType>>,
    id: u32,
    registry: Option<&BlockRegistry>,
    random: horizon_core::random::EntityRandom,
) -> Option<Mob> {
    let position = loaded_mob_position(tag);
    mob_from_nbt_at(tag, types, id, registry, random, position, Load::Saved)
}

/// A newly added mob, including a summon with explicit attributes. No
/// earlier world's attribute bounds apply to this compound.
pub fn spawned_mob_from_nbt(
    tag: &Tag,
    types: &HashMap<String, Arc<MobType>>,
    id: u32,
    registry: Option<&BlockRegistry>,
    random: horizon_core::random::EntityRandom,
) -> Option<Mob> {
    let position = loaded_mob_position(tag);
    mob_from_nbt_at(tag, types, id, registry, random, position, Load::Spawn)
}
