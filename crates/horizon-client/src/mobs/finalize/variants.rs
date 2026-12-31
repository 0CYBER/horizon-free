//! Mob variant, sound-variant, pack-variant look, and biome villager-type tables.
use super::*;

/// `Parrot.Variant`'s names, in id order.
const PARROT_VARIANTS: [&str; 5] = ["red_blue", "blue", "green", "yellow_blue", "gray"];
/// `Rabbit.Variant`'s names for ids 0 to 5; `evil` is id 99.
const RABBIT_VARIANTS: [&str; 6] = ["brown", "white", "black", "white_splotched", "gold", "salt"];
/// `Fox.Variant`'s names, in id order.
const FOX_VARIANTS: [&str; 2] = ["red", "snow"];
/// The variant registry a species' `variant` indexes (the seven that call
/// `VariantUtils.selectVariantToSpawn`), and how many entries the game's own has:
/// an entry a pack or a mod adds takes an index after those.
fn variant_registry(s: Species) -> Option<(&'static str, usize)> {
    Some(match s {
        Species::Pig => ("pig_variant", 3),
        Species::Cow => ("cow_variant", 3),
        Species::Chicken => ("chicken_variant", 3),
        Species::Frog => ("frog_variant", 3),
        Species::Cat => ("cat_variant", super::super::tame::CAT_VARIANTS.len()),
        Species::Wolf => ("wolf_variant", super::super::tame::WOLF_VARIANTS.len()),
        Species::ZombieNautilus => (
            "zombie_nautilus_variant",
            super::super::nautilus::VARIANTS.len(),
        ),
        _ => return None,
    })
}
/// The sound variant registry a species' `sound_variant` indexes.
fn sound_registry(s: Species) -> Option<&'static str> {
    Some(match s {
        Species::Pig => "pig_sound_variant",
        Species::Cow => "cow_sound_variant",
        Species::Chicken => "chicken_sound_variant",
        Species::Cat => "cat_sound_variant",
        Species::Wolf => "wolf_sound_variant",
        _ => return None,
    })
}
/// Gives the entry `id` of the variant registry `dir` the index its mobs keep,
/// when it is none of the game's own entries (`pack_variants::add`). Whether the
/// entry has an index: false when its registry has no room left.
pub(super) fn add_variant_entry(dir: &'static str, id: &str) -> bool {
    let name = super::super::pack_variants::short(id);
    const SPECIES: [Species; 7] = [
        Species::Pig,
        Species::Cow,
        Species::Chicken,
        Species::Frog,
        Species::Cat,
        Species::Wolf,
        Species::ZombieNautilus,
    ];
    for s in SPECIES {
        if let Some((registry, builtin)) = variant_registry(s).filter(|(r, _)| *r == dir) {
            return builtin_variant_index(s, name).is_some()
                || super::super::pack_variants::add(
                    registry,
                    id,
                    |n| builtin_variant_index(s, n).is_some(),
                    256 - builtin,
                )
                .is_some();
        }
        if sound_registry(s) == Some(dir) {
            let builtin = sound_variants(s);
            return builtin.contains(&name)
                || super::super::pack_variants::add(
                    dir,
                    id,
                    |n| builtin.contains(&n),
                    256 - builtin.len(),
                )
                .is_some();
        }
    }
    true
}
/// [`variant_index`] of an entry a server's registry names: one the game does
/// not know yet (a pack's, sent with the registries) takes an index first.
pub fn add_variant(s: Species, name: &str) -> u8 {
    if let Some((registry, _)) = variant_registry(s) {
        add_variant_entry(registry, name);
    }
    variant_index(s, name)
}
/// [`sound_index`] of an entry a registry names, as [`add_variant`]: one the
/// game does not know yet takes an index first.
pub fn add_sound_index(s: Species, name: &str) -> Option<u8> {
    if let Some(registry) = sound_registry(s) {
        add_variant_entry(registry, name);
    }
    sound_index(s, name)
}
/// The index the game keeps for a variant registry entry: 0 (the default) for
/// a name the registry doesn't have.
pub fn variant_index(s: Species, name: &str) -> u8 {
    find_variant_index(s, name).unwrap_or(0)
}
/// [`find_variant_index`] of a name a save holds (`VariantUtils.readVariant`):
/// an entry a pack or a mod added counts only when the open world's registry
/// has it, though another world of this process gave it an index.
pub fn world_variant_index(s: Species, name: &str) -> Option<u8> {
    let i = find_variant_index(s, name)?;
    let (registry, builtin) = variant_registry(s)?;
    ((i as usize) < builtin || super::super::pack_variants::world_has(registry, name)).then_some(i)
}
/// [`sound_index`] of a name a save holds, as [`world_variant_index`].
pub fn world_sound_index(s: Species, name: &str) -> Option<u8> {
    let i = sound_index(s, name)?;
    ((i as usize) < sound_variants(s).len()
        || super::super::pack_variants::world_has(sound_registry(s)?, name))
    .then_some(i)
}
/// [`variant_index`], None for a name the registry doesn't have.
pub fn find_variant_index(s: Species, name: &str) -> Option<u8> {
    let name = super::super::pack_variants::short(name);
    if let Some(i) = builtin_variant_index(s, name) {
        return Some(i as u8);
    }
    let (registry, builtin) = variant_registry(s)?;
    super::super::pack_variants::added_index(registry, name).map(|i| (builtin + i) as u8)
}
/// The game's own index of a variant (`name` without the `minecraft:` namespace).
fn builtin_variant_index(s: Species, name: &str) -> Option<usize> {
    match s {
        Species::Cat => super::super::tame::CAT_VARIANTS
            .iter()
            .position(|v| *v == name),
        Species::Wolf => super::super::tame::WOLF_VARIANTS
            .iter()
            .position(|v| v.0 == name),
        // Rabbit.Variant and Parrot.Variant, in their registry order.
        Species::Rabbit => match name {
            "brown" => Some(0),
            "white" => Some(1),
            "black" => Some(2),
            "white_splotched" => Some(3),
            "gold" => Some(4),
            "salt" => Some(5),
            "evil" => Some(99),
            _ => None,
        },
        Species::Parrot => PARROT_VARIANTS.iter().position(|v| *v == name),
        Species::ZombieNautilus => super::super::nautilus::VARIANTS
            .iter()
            .position(|v| *v == name),
        // MushroomCow.Variant: red is the codec's default, brown the other.
        Species::Mooshroom => ["red", "brown"].iter().position(|v| *v == name),
        // Fox.Variant, read from a `minecraft:fox/variant` component; the save
        // keeps the same two names under `Type`.
        Species::Fox => FOX_VARIANTS.iter().position(|v| *v == name),
        // Axolotl.Variant and Salmon.Variant, read from their components.
        Species::Axolotl => crate::entity_nbt::AXOLOTL_VARIANTS
            .iter()
            .position(|v| *v == name),
        // Salmon.Variant.DEFAULT is medium.
        Species::Salmon => crate::entity_nbt::SALMON_SIZES
            .iter()
            .position(|v| *v == name)
            .or(Some(1)),
        // Horse.Variant and Llama.Variant, the coat colours their
        // `.../variant` components carry; a trader llama inherits the llama's.
        Species::Horse => super::super::equine::VARIANT_NAMES
            .iter()
            .position(|v| *v == name),
        Species::Llama | Species::TraderLlama => super::super::llama::VARIANTS
            .iter()
            .position(|v| *v == name),
        _ => ["temperate", "warm", "cold"]
            .iter()
            .position(|v| *v == name),
    }
}
/// The variant data component a mob reports (`Entity.get`, e.g.
/// `Wolf.get(DataComponents.WOLF_VARIANT)`): component id and registry entry.
pub fn variant_component(m: &Mob) -> Option<(&'static str, String)> {
    species_variant_component(m.species(), m.extra.variant)
}
/// [`variant_component`] of a species with the game's variant index: the
/// registry variants, and the enum ones `Parrot.get`, `Rabbit.get`, `Fox.get`,
/// `Axolotl.get` and `Salmon.get` answer.
pub fn species_variant_component(s: Species, variant: u8) -> Option<(&'static str, String)> {
    let component = match s {
        Species::Wolf => "minecraft:wolf/variant",
        Species::Cat => "minecraft:cat/variant",
        Species::Frog => "minecraft:frog/variant",
        Species::Parrot => "minecraft:parrot/variant",
        Species::Rabbit => "minecraft:rabbit/variant",
        Species::Fox => "minecraft:fox/variant",
        Species::Axolotl => "minecraft:axolotl/variant",
        Species::Salmon => "minecraft:salmon/size",
        Species::Pig => "minecraft:pig/variant",
        Species::Cow => "minecraft:cow/variant",
        Species::Mooshroom => "minecraft:mooshroom/variant",
        Species::Chicken => "minecraft:chicken/variant",
        Species::ZombieNautilus => "minecraft:zombie_nautilus/variant",
        Species::Horse => "minecraft:horse/variant",
        Species::Llama | Species::TraderLlama => "minecraft:llama/variant",
        _ => return None,
    };
    Some((
        component,
        super::super::pack_variants::qualified(variant_name(s, variant)),
    ))
}
/// Whether the mob's save keeps its variant under `variant` — the registry
/// id `VariantUtils.writeVariant` stores — rather than under its own key (a
/// fox's and a mooshroom's `Type`) or a packed int (a horse's and a llama's
/// `Variant`). Only these seven classes call `writeVariant`, so reporting the
/// component does not mean the save carries the name.
pub fn saves_variant_name(s: Species) -> bool {
    matches!(
        s,
        Species::Wolf
            | Species::Cat
            | Species::Frog
            | Species::Pig
            | Species::Cow
            | Species::Chicken
            | Species::ZombieNautilus
    )
}
/// The `*_sound_variant` registry of a species, in registry order.
pub fn sound_variants(s: Species) -> &'static [&'static str] {
    match s {
        Species::Pig => &["big", "classic", "mini"],
        Species::Cow => &["classic", "moody"],
        Species::Chicken => &["classic", "picky"],
        Species::Cat => &["classic", "royal"],
        Species::Wolf => &["angry", "big", "classic", "cute", "grumpy", "puglin", "sad"],
        _ => &[],
    }
}
/// The index the game keeps for a sound variant: the place in the game's own
/// [`sound_variants`], or after them for an entry a pack or a mod added.
pub fn sound_index(s: Species, name: &str) -> Option<u8> {
    let name = super::super::pack_variants::short(name);
    let builtin = sound_variants(s);
    if let Some(i) = builtin.iter().position(|v| *v == name) {
        return Some(i as u8);
    }
    let i = super::super::pack_variants::added_index(sound_registry(s)?, name)?;
    Some((builtin.len() + i) as u8)
}
/// `Registry.getRandom` of the open world's sound variant registry of a species
/// (`WolfSoundVariants.pickRandomSoundVariant`): one draw over all its entries,
/// as the game's index. The game's own entries before a world installs its own.
/// A completed draw whose entry has no index (the registry filled past what a
/// byte holds) is drawn as the species' default, as `pack_variants::add`
/// promises: the draw happened, so the answer is Some, never a second draw.
pub fn random_sound_variant(s: Species, random: &mut impl RandomSource) -> Option<u8> {
    let names = sound_registry(s).and_then(super::super::pack_variants::sound_names);
    let count = names.as_ref().map_or(sound_variants(s).len(), Vec::len);
    let i = random.next_int_bound(count as i32).ok()? as usize;
    match names {
        Some(names) => Some(picked_sound_index(s, &names[i])),
        None => Some(i as u8),
    }
}
/// The index of a completed sound-variant selection: its entry's, or the
/// species' `classic` (index 0 where a species has none) when the entry's
/// index is unrepresentable.
pub(super) fn picked_sound_index(s: Species, name: &str) -> u8 {
    sound_index(s, name).unwrap_or_else(|| {
        sound_variants(s)
            .iter()
            .position(|v| *v == "classic")
            .map_or(0, |i| i as u8)
    })
}
/// The sound variant entry at the game's index (without `minecraft:`).
pub fn sound_name(s: Species, index: u8) -> Option<&'static str> {
    let builtin = sound_variants(s);
    match builtin.get(index as usize) {
        Some(name) => Some(name),
        None => super::super::pack_variants::added_name(
            sound_registry(s)?,
            index as usize - builtin.len(),
        ),
    }
}
/// A sound of the mob's `*_sound_variant` set (`Pig.getSoundSet`,
/// `Wolf.getSoundSet`, `Cat.getSoundSet`, ...): `kind` is the sound's key
/// (`ambient`, `hurt`, `step`, `growl`, `purreow`...). Babies use the species'
/// baby set (cows have none); an adult's set is `entity.<species>.*` for
/// `classic` and `entity.<species>_<variant>.*` otherwise, except the
/// footsteps that every variant shares (not the cow's). None for a species
/// without sound variants.
pub fn variant_sound(m: &Mob, kind: &str) -> Option<&'static str> {
    use std::{collections::HashMap, sync::Mutex};
    let species = m.species();
    let name = match species {
        Species::Pig => "pig",
        Species::Cow => "cow",
        Species::Chicken => "chicken",
        Species::Wolf => "wolf",
        Species::Cat => "cat",
        _ => return None,
    };
    let variant = m
        .extra
        .sound_variant
        .and_then(|i| sound_name(species, i))
        .unwrap_or("classic");
    // A sound set a pack or a mod defines (`*SoundVariant`'s sound events).
    let packed = sound_registry(species)
        .and_then(|r| super::super::pack_variants::sound(r, variant, kind, m.is_baby()));
    let id = if let Some(id) = packed {
        id
    } else if m.is_baby() && species != Species::Cow {
        format!("entity.baby_{name}.{kind}")
    } else if variant == "classic" || (kind == "step" && species != Species::Cow) {
        format!("entity.{name}.{kind}")
    } else {
        format!("entity.{name}_{variant}.{kind}")
    };
    // A handful of ids in all: keep each one as a `&'static str`.
    static IDS: Mutex<Option<HashMap<String, &'static str>>> = Mutex::new(None);
    let mut ids = IDS.lock().ok()?;
    let ids = ids.get_or_insert_default();
    Some(
        *ids.entry(id)
            .or_insert_with_key(|k| Box::leak(k.clone().into_boxed_str())),
    )
}
/// The look its variant registry entry gives `m` (`PigRenderer.extractRenderState`
/// reads `entity.getVariant().value()`): the textures and model the server's
/// registry names for it, None before a server sent the registry or for a
/// species without one.
pub fn variant_look(m: &Mob) -> Option<super::super::pack_variants::VariantLook> {
    use super::super::pack_variants::VariantLook;
    type Cache = (u64, Vec<(Species, u8, Option<VariantLook>)>);
    // Drawing asks for every visible mob each frame, and the registries
    // change only when a server sends them: the answers per species and
    // index, kept until `pack_variants::generation` moves.
    thread_local! {
        static CACHE: std::cell::RefCell<Cache> = const { std::cell::RefCell::new((u64::MAX, Vec::new())) };
    }
    const KEPT: usize = 64;
    let species = m.species();
    variant_registry(species)?;
    let generation = super::super::pack_variants::generation();
    let key = (species, m.extra.variant);
    if let Some(found) = CACHE.with_borrow(|(at, kept)| {
        (*at == generation)
            .then(|| kept.iter().find(|e| (e.0, e.1) == key).map(|e| e.2))
            .flatten()
    }) {
        return found;
    }
    let look = uncached_variant_look(m);
    CACHE.with_borrow_mut(|(at, kept)| {
        if *at != generation {
            *at = generation;
            kept.clear();
        }
        if kept.len() < KEPT {
            kept.push((key.0, key.1, look));
        }
    });
    look
}
fn uncached_variant_look(m: &Mob) -> Option<super::super::pack_variants::VariantLook> {
    let (registry, builtin) = variant_registry(m.species())?;
    let i = m.extra.variant as usize;
    // Only an index the registry actually has (a builtin or an added entry)
    // resolves to a name; an out-of-range index names no entry, so it draws
    // with the fallback tables' clamp instead of the default entry's look.
    let name = if i < builtin {
        variant_name(m.species(), m.extra.variant)
    } else {
        super::super::pack_variants::added_name(registry, i - builtin)?
    };
    super::super::pack_variants::look(registry, name)
}
/// The registry name of the game's variant index.
pub fn variant_name(s: Species, index: u8) -> &'static str {
    let i = index as usize;
    // An entry a pack or a mod added: its name, with its namespace outside `minecraft`.
    if let Some((registry, builtin)) = variant_registry(s)
        && let Some(name) = i
            .checked_sub(builtin)
            .and_then(|i| super::super::pack_variants::added_name(registry, i))
    {
        return name;
    }
    match s {
        Species::Cat => super::super::tame::CAT_VARIANTS
            .get(i)
            .copied()
            .unwrap_or("black"),
        Species::Wolf => super::super::tame::WOLF_VARIANTS
            .get(i)
            .map_or("pale", |v| v.0),
        Species::ZombieNautilus => super::super::nautilus::VARIANTS
            .get(i)
            .copied()
            .unwrap_or("temperate"),
        Species::Mooshroom => ["red", "brown"].get(i).copied().unwrap_or("red"),
        Species::Parrot => PARROT_VARIANTS.get(i).copied().unwrap_or("red_blue"),
        Species::Rabbit if index == 99 => "evil",
        Species::Rabbit => RABBIT_VARIANTS.get(i).copied().unwrap_or("brown"),
        Species::Fox => FOX_VARIANTS.get(i).copied().unwrap_or("red"),
        Species::Axolotl => crate::entity_nbt::AXOLOTL_VARIANTS
            .get(i)
            .copied()
            .unwrap_or("lucy"),
        Species::Salmon => crate::entity_nbt::SALMON_SIZES
            .get(i)
            .copied()
            .unwrap_or("medium"),
        Species::Horse => super::super::equine::VARIANT_NAMES
            .get(i)
            .copied()
            .unwrap_or("white"),
        Species::Llama | Species::TraderLlama => super::super::llama::VARIANTS
            .get(i)
            .copied()
            .unwrap_or("creamy"),
        _ => ["temperate", "warm", "cold"]
            .get(i)
            .copied()
            .unwrap_or("temperate"),
    }
}
/// `VillagerType.BY_BIOME` (index into `render::VILLAGER_TYPES`: plains,
/// desert, jungle, savanna, snow, swamp, taiga); other biomes are plains.
pub const BIOME_VILLAGER_TYPES: &[(&str, u8)] = &[
    ("badlands", 1),
    ("desert", 1),
    ("eroded_badlands", 1),
    ("wooded_badlands", 1),
    ("bamboo_jungle", 2),
    ("jungle", 2),
    ("sparse_jungle", 2),
    ("savanna_plateau", 3),
    ("savanna", 3),
    ("windswept_savanna", 3),
    ("deep_frozen_ocean", 4),
    ("frozen_ocean", 4),
    ("frozen_river", 4),
    ("ice_spikes", 4),
    ("snowy_beach", 4),
    ("snowy_taiga", 4),
    ("snowy_plains", 4),
    ("grove", 4),
    ("snowy_slopes", 4),
    ("frozen_peaks", 4),
    ("jagged_peaks", 4),
    ("swamp", 5),
    ("mangrove_swamp", 5),
    ("old_growth_spruce_taiga", 6),
    ("old_growth_pine_taiga", 6),
    ("windswept_gravelly_hills", 6),
    ("windswept_hills", 6),
    ("taiga", 6),
    ("windswept_forest", 6),
];
/// `VillagerType.byBiome` over vanilla's table.
pub fn villager_type(biome: &str) -> u8 {
    let biome = biome.strip_prefix("minecraft:").unwrap_or(biome);
    BIOME_VILLAGER_TYPES
        .iter()
        .find(|(b, _)| *b == biome)
        .map_or(0, |(_, t)| *t)
}
