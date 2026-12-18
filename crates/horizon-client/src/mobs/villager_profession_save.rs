//! Saved profession identity is independent of the active registry's slot order.
use crate::mobs::{Mob, Species, villager::ProfessionState};
use horizon_core::{identifier::Identifier, nbt::Tag};

/// `VillagerData`: type, profession and level.
pub fn villager_data(m: &Mob) -> Tag {
    Tag::compound([
        ("type", string(crate::mobs::villager_types::type_id(m))),
        ("profession", string(&m.extra.profession.id())),
        ("level", Tag::Int(m.extra.villager_level.max(1))),
    ])
}

/// A `VillagerData.CODEC` decode: absent fields take the codec defaults
/// (plains, none, 1). Ids are canonical (`namespace:path`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DecodedVillagerData {
    pub type_id: Option<String>,
    pub profession_id: Option<String>,
    pub level: i32,
}

/// One identifier field of the record (`type`/`profession`): the canonical
/// id when the tag is a well-formed identifier string, else `None`. Both
/// fields are `holderByNameCodec().fieldOf(...).orElseGet(default)` in
/// vanilla, and DFU's `orElseGet` result function replaces *any* error —
/// absent, mistyped, or an id its holder codec rejects — with the default
/// (plains resp. none), so a malformed field defaults on its own and its
/// siblings still apply. A well-formed id this build does not know still
/// decodes; `apply_villager_data` keeps it unresolved instead of failing,
/// as `ProfessionState::Unresolved` does and as a datapack-registered
/// holder would resolve in vanilla.
fn identifier_field(data: &Tag, key: &str) -> Option<String> {
    let Tag::String(s) = data.get(key)? else {
        return None;
    };
    let id = Identifier::parse(&s.to_string_lossy()).ok()?;
    (!id.path().is_empty()).then_some(id.to_string())
}

/// `VillagerData.CODEC` over a tag. The record fails as a whole only when
/// the tag is not a compound. Every field defaults on its own: `type` and
/// `profession` by their `orElseGet`, and `level` (an
/// `optionalAlwaysPresentFieldOf` INT) by the optional-field decode, which
/// replaces an absent or not-a-number level with 1 — never discarding its
/// siblings. The numeric reading is DFU's: any numeric tag narrows by
/// truncation, clamped below by the record constructor's max(1, level).
pub fn decode_villager_data(data: &Tag) -> Option<DecodedVillagerData> {
    if !matches!(data, Tag::Compound(_)) {
        return None;
    }
    let type_id = identifier_field(data, "type");
    let profession_id = identifier_field(data, "profession");
    let level = crate::save::number(data.get("level")).map_or(1, |n| (n as i32).max(1));
    Some(DecodedVillagerData {
        type_id,
        profession_id,
        level,
    })
}

/// Whether an entity tag's `VillagerData` decodes (the finalized test).
pub fn has_decoded_villager_data(tag: &Tag) -> bool {
    tag.get("VillagerData")
        .is_some_and(|data| decode_villager_data(data).is_some())
}

/// Apply a decoded record. A type among the built-ins takes its variant
/// slot; any other well-formed id is kept as a custom type identity and
/// written back by `villager_data`.
pub fn apply_villager_data(m: &mut Mob, decoded: &DecodedVillagerData) {
    use crate::mobs::villager_types::VillagerType;
    match decoded.type_id.as_deref() {
        None => VillagerType::Vanilla(0).apply(m),
        Some(id) => match VillagerType::vanilla(id) {
            Some(kind) => kind.apply(m),
            None => VillagerType::Custom(id.into()).apply(m),
        },
    }
    m.extra.profession = decoded
        .profession_id
        .as_deref()
        .map(ProfessionState::from_id)
        .unwrap_or_default();
    m.extra.villager_level = decoded.level;
}

impl super::ResolvedProfessions {
    /// Rebind a loaded villager or zombie villager without changing any trade state.
    pub fn resolve_loaded(&self, mob: &mut Mob) {
        if !matches!(mob.species(), Species::Villager | Species::ZombieVillager) {
            return;
        }
        match &mob.extra.profession {
            ProfessionState::Unresolved(name) => {
                if let Some(index) = self.resolve(name)
                    && let Some(state) = self.state(index)
                {
                    mob.extra.profession = state;
                }
            }
            ProfessionState::Registered { id: name, .. } => {
                mob.extra.profession = self
                    .resolve(name)
                    .and_then(|slot| self.state(slot))
                    .unwrap_or_else(|| ProfessionState::Unresolved(name.to_string()));
            }
            _ => {}
        }
    }
}

fn string(value: &str) -> Tag {
    Tag::String(value.into())
}
