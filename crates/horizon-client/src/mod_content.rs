//! Content mods in the resource root (docs/modpacks.md, registries 0.2).
//!
//! Every loader reads one resource root, and most of its block and item
//! tables are exports from vanilla indexed by block-state id or keyed by
//! name. A content mod's block copies a vanilla *template*. So the mods'
//! root is an overlay, like the resource-pack one:
//! - the base root linked, with the per-state and per-name tables
//!   rewritten: each mod block gets its template's rows appended (states
//!   after vanilla's, mods and blocks in id order) with names, translation
//!   keys and in-table state ids moved over, and the declared overrides
//!   applied;
//! - each mod's own `assets/` and `data/` files;
//! - additions to tags merged into the tag files and bundles.
//!
//! The loaders need no mod code, vanilla state ids never move, and with no
//! content mod the root is the base root itself.
use crate::Result;
#[cfg(test)]
use horizon_core::geometry::Axis;
use horizon_core::geometry::VoxelShape;
use horizon_core::nbt::Tag;
#[cfg(test)]
use horizon_core::nbt::{self, Compound, JavaString};
use horizon_items::content_namespaces::MARKER;
pub use horizon_items::content_namespaces::{namespaces, tag_namespaces};
use horizon_mod_package::content::{
    Block, BlockEntityType, Content, CreativeTab, EntityType, FluidLook, MenuType, MobEffect,
    Potion, Rarity, VanillaBlockShapes,
};
#[cfg(test)]
use horizon_mod_package::content::{BlockShapes, StateProperty, StateValues};
#[cfg(test)]
use horizon_mod_package::manifest::JarInputsError;
use horizon_mod_package::manifest::{JarRef, collect_jar_requirements};
use horizon_world::worldgen::overrides::mod_layer_file;
#[cfg(test)]
use horizon_world::worldgen::overrides::{DIMENSION_TYPES, MULTI_NOISE_PARAMETER_LISTS};
use std::{
    collections::{BTreeMap, BTreeSet},
    fmt, fs,
    path::{Path, PathBuf},
};

/// A content mod to put in the root: its id, its content, and the Java jars
/// it lists in manifest order — each an asset/data layer under the mod's own
/// files, its file found by hash in `jar_store` (modding book's manifest reference).
pub struct ContentMod {
    pub id: String,
    pub content: Content,
    pub jars: Vec<JarRef>,
}

/// Leaves out a mod with an item whose `crafting_remainder` names an item the mod does not have:
/// a file item that named a code-declared one the declaration check then refused. Left in, the
/// overlay would fail on it and no content mod at all would load. Returns what was left out.
pub fn drop_dangling_remainders(mods: &mut Vec<ContentMod>) -> Vec<String> {
    let mut dropped = Vec::new();
    mods.retain(|m| {
        // The mod's items and its blocks that have an item (`Content::read`'s own rule).
        let ids: BTreeSet<&str> = m
            .content
            .items
            .iter()
            .map(|i| i.id.as_str())
            .chain(
                m.content
                    .blocks
                    .iter()
                    .filter(|b| b.item)
                    .map(|b| b.id.as_str()),
            )
            .collect();
        let dangling = m.content.items.iter().find(|i| {
            i.crafting_remainder
                .as_deref()
                .is_some_and(|r| !r.starts_with("minecraft:") && !ids.contains(r))
        });
        if let Some(item) = dangling {
            dropped.push(format!(
                "mod {} content not loaded: {}: crafting_remainder {:?} is not one of its items",
                m.id,
                item.id,
                item.crafting_remainder.as_deref().unwrap_or_default()
            ));
        }
        dangling.is_none()
    });
    dropped
}

/// The mods' mob effects in registry order: by id, as items are. Their
/// network ids follow vanilla's in this order.
pub fn mob_effects(mods: &[ContentMod]) -> Vec<&MobEffect> {
    mob_effects_with_owners(mods)
        .into_iter()
        .map(|(_, effect)| effect)
        .collect()
}

/// The mods' mob effects in registry order alongside each effect's declaring mod id.
pub fn mob_effects_with_owners(mods: &[ContentMod]) -> Vec<(&str, &MobEffect)> {
    let mut effects: Vec<(&str, &MobEffect)> = mods
        .iter()
        .flat_map(|m| m.content.effects.iter().map(move |e| (m.id.as_str(), e)))
        .collect();
    effects.sort_by(|(_, a), (_, b)| a.id.cmp(&b.id));
    effects
}

/// The mods' potions in registry order, by id as effects are.
pub fn potions(mods: &[ContentMod]) -> Vec<&Potion> {
    let mut potions: Vec<&Potion> = mods.iter().flat_map(|m| &m.content.potions).collect();
    potions.sort_by(|a, b| a.id.cmp(&b.id));
    potions
}

/// The mods' fluids in registry order, by id as effects are. Each takes two
/// network ids after vanilla's, its source's then its flowing form's.
pub fn fluids(mods: &[ContentMod]) -> Vec<&FluidLook> {
    let mut fluids: Vec<&FluidLook> = mods.iter().flat_map(|m| &m.content.fluids).collect();
    fluids.sort_by(|a, b| a.id.cmp(&b.id));
    fluids
}

/// the mods' entity types in registry order, by id as effects are.
pub fn entity_types(mods: &[ContentMod]) -> Vec<&EntityType> {
    let mut types: Vec<&EntityType> = mods.iter().flat_map(|m| &m.content.entity_types).collect();
    types.sort_by(|a, b| a.id.cmp(&b.id));
    types
}

/// the mods' menu types in registry order, by id as effects are.
pub fn menu_types(mods: &[ContentMod]) -> Vec<&MenuType> {
    let mut menus: Vec<&MenuType> = mods.iter().flat_map(|m| &m.content.menu_types).collect();
    menus.sort_by(|a, b| a.id.cmp(&b.id));
    menus
}

/// every block a content mod gives a container menu, as `(block, menu)`.
pub fn block_menus(mods: &[ContentMod]) -> Vec<(String, String)> {
    mods.iter()
        .flat_map(|m| &m.content.blocks)
        .filter_map(|b| b.menu.clone().map(|menu| (b.id.clone(), menu)))
        .collect()
}

struct FluidLooks {
    by_id: BTreeMap<String, FluidLook>,
    // Ambiguous declarations cannot safely drain back to either source.
    by_bucket: BTreeMap<String, Option<String>>,
}

static FLUID_LOOKS: std::sync::RwLock<FluidLooks> = std::sync::RwLock::new(FluidLooks {
    by_id: BTreeMap::new(),
    by_bucket: BTreeMap::new(),
});

/// Remembers how the mods' fluids look (`data/<id>/horizon/fluid/`), for what the client draws.
pub fn set_fluid_looks(mods: &[ContentMod]) {
    let looks: BTreeMap<String, FluidLook> = mods
        .iter()
        .flat_map(|m| &m.content.fluids)
        .map(|f| (f.id.clone(), f.clone()))
        .collect();
    crate::fluid_models::set_world_looks(looks.values());
    let mut by_bucket = BTreeMap::new();
    for look in looks.values() {
        if let Some(item) = &look.bucket_item
            && !look.world.as_ref().is_some_and(|world| world.bucket)
        {
            by_bucket
                .entry(item.clone())
                .and_modify(|fluid| *fluid = None)
                .or_insert_with(|| Some(look.id.clone()));
        }
    }
    *FLUID_LOOKS.write().unwrap_or_else(|e| e.into_inner()) = FluidLooks {
        by_id: looks,
        by_bucket,
    };
}

/// Resolve a non-generated filled container to its unique declared source.
pub fn declared_bucket_fluid<T>(item: &str, resolve: impl FnOnce(&str) -> Option<T>) -> Option<T> {
    let looks = FLUID_LOOKS.read().unwrap_or_else(|e| e.into_inner());
    resolve(looks.by_bucket.get(item)?.as_deref()?)
}

/// Registers the world fluids the mods declare and how fluids react, before any block table is
/// read from the root.
/// Returns their registry names, source and flowing, for the fluid keys.
pub fn register_world_fluids(
    mods: &[ContentMod],
) -> std::result::Result<Vec<String>, horizon_world::fluid::ModFluidRegistrationError> {
    let mut names = Vec::new();
    for look in mods.iter().flat_map(|m| &m.content.fluids) {
        let Some(world) = &look.world else { continue };
        let flowing_id = look.flowing_id();
        names.push(look.id.clone());
        names.push(flowing_id.clone());
        horizon_world::fluid::register_mod_fluid(horizon_world::fluid::ModFluidType {
            id: look.id.clone(),
            flowing_id,
            bucket: look.bucket_id(),
            rules: horizon_world::fluid::ModFluidRules {
                tick_delay: world.tick_delay,
                drop_off: world.drop_off,
                slope_find_distance: world.slope_find_distance,
                converts_to_source: world.source_conversion,
            },
            entities: fluid_declarations::entity_rules(world),
        })?;
    }
    fluid_declarations::set_fluid_interactions(mods);
    Ok(names)
}

#[path = "mod_content_fluid_declarations.rs"]
mod fluid_declarations;
pub use fluid_declarations::{accept_world_fluids, native_world_bucket};

/// How the fluid `id` looks, when a mod declares it.
pub fn fluid_look(id: &str) -> Option<FluidLook> {
    FLUID_LOOKS
        .read()
        .unwrap_or_else(|e| e.into_inner())
        .by_id
        .get(id)
        .cloned()
}

/// A snapshot of every declared fluid look, for a published resource generation: the
/// geometry built for a pack keeps this copy, so a later reload's staging (which rewrites
/// [`FLUID_LOOKS`] before the new pack is published, and is not rolled back when a reload
/// listener fails) cannot pair staged appearances with the still-active atlas.
pub fn fluid_looks_snapshot() -> BTreeMap<String, FluidLook> {
    FLUID_LOOKS
        .read()
        .unwrap_or_else(|e| e.into_inner())
        .by_id
        .clone()
}

/// A content farmland declaration names a block absent from the loaded registry.
#[derive(Debug)]
pub struct UnknownBaseBlock {
    /// The farmland declaration.
    pub block: String,
    /// The missing base ID.
    pub base: String,
}
impl std::fmt::Display for UnknownBaseBlock {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}: base_block {} is not a block", self.block, self.base)
    }
}
impl std::error::Error for UnknownBaseBlock {}

/// One content mod's declarations refused the content root (an unknown
/// template or sound block, ...): the root can load without that mod.
#[derive(Debug)]
pub struct ContentModRefused {
    /// The mod whose declarations were refused.
    pub id: String,
    /// Why, as the declaration's check said it.
    pub error: Box<dyn std::error::Error>,
}
impl std::fmt::Display for ContentModRefused {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.error.fmt(f)
    }
}
impl std::error::Error for ContentModRefused {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        Some(&*self.error)
    }
}

/// A native block entity declaration uses vanilla's reserved namespace.
#[derive(Debug)]
pub struct ReservedBlockEntityNamespace {
    /// The refused type's registry ID.
    pub kind: String,
}
impl fmt::Display for ReservedBlockEntityNamespace {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "block entity type {} cannot use the minecraft namespace",
            self.kind
        )
    }
}
impl std::error::Error for ReservedBlockEntityNamespace {}

/// A block ID resolved against the complete content and vanilla registry.
struct KnownBlock<'a>(&'a str);

/// The template class's rule for downward skylight through a declared outline.
#[derive(Clone, Copy)]
enum SkylightRule {
    Shape,
    Fluid,
    Template,
}

/// A block being added: its declaration and where its states go.
struct NewBlock<'a> {
    decl: &'a Block,
    base_block: Option<KnownBlock<'a>>,
    rename: Rename,
    /// The template's item, if it has one.
    item: Option<String>,
    shapes: Option<Vec<VoxelShape>>,
    collision_shapes: Option<Vec<VoxelShape>>,
    /// Whether each shaped state contains fluid, including intrinsic template fluids.
    has_fluid: Vec<bool>,
    skylight: SkylightRule,
    custom_dampening: bool,
    context_shapes: BTreeMap<String, Vec<VoxelShape>>,
    state_light: Option<Vec<u8>>,
    default: u32,
    /// The declared state properties' combinations, every property at its
    /// default first (one empty combination when the block declares none):
    /// the block's states are its template's states times these.
    combos: Vec<Vec<(String, String)>>,
    /// Each state's template state offset and combination index, in registry order
    /// (`state_order`).
    order: Vec<(u32, u32)>,
    /// The primary block whose item places this block on a wall, which makes that item
    /// this block's too (`StandingAndWallBlockItem.registerBlocks`).
    wall_of: Option<String>,
    /// Template solidity-forcing flags from `worldgen/blocks/block-properties.nbt`.
    force_solid_on: bool,
    force_solid_off: bool,
    /// Block declared a boolean `waterlogged` property in `state_properties`.
    declared_waterlogged: bool,
}
impl NewBlock<'_> {
    /// Overrides the template's renamed item for `Block.asItem` and default pick-block.
    fn item_row(&self) -> Option<&str> {
        self.wall_of
            .as_deref()
            .or(self.decl.block_item.as_deref())
            .or_else(|| (!self.decl.item).then_some("minecraft:air"))
    }

    /// Template states and declared combinations in registry order.
    fn state_combinations(&self) -> impl Iterator<Item = (u32, &[(String, String)])> {
        let start = self.rename.states.start;
        self.order
            .iter()
            .map(move |&(state, combo)| (start + state, self.combos[combo as usize].as_slice()))
    }
}
/// An item being added (declared, or a block's).
struct NewItem {
    rename: Rename,
    own_item_name: bool,
    max_stack_size: Option<u8>,
    rarity: Option<Rarity>,
    components: Vec<(String, J)>,
    crafting_remainder: Option<String>,
    block: Option<String>,
    arm_pose: Option<horizon_mod_package::content::ArmPose>,
    shrink_after_ticks: Option<std::num::NonZeroU16>,
    /// Explicit standing/wall placement: wall block, attachment direction, hanging sign.
    wall_pair: Option<(String, &'static str, bool)>,
    /// Own mod block id for a generated `BlockItem`, so `block-behaviours.json`
    /// points `fields.block` at the mod block even when cloning a template with
    /// a shared item.
    generated_block: Option<String>,
    template: Option<String>,
}

#[path = "mod_content_lang.rs"]
mod lang_names;

struct Plan<'a> {
    blocks: Vec<NewBlock<'a>>,
    items: Vec<NewItem>,
    /// Every vanilla item id, including items omitted from the search tab.
    vanilla_items: BTreeSet<String>,
    effects: Vec<&'a MobEffect>,
    potions: Vec<&'a Potion>,
    fluids: Vec<&'a FluidLook>,
    entity_types: Vec<&'a EntityType>,
    block_entity_types: Vec<&'a BlockEntityType>,
    block_entity_factories: BTreeMap<&'a str, &'a str>,
    menu_types: Vec<&'a MenuType>,
    /// The mods' entity-context shapes for vanilla states (`vanilla_block_shapes`).
    vanilla_contexts: VanillaContexts,
    /// The mods' vanilla block shapes and creative tab stacks left out, one line each.
    warnings: Vec<String>,
    /// Vanilla's state count (the tables' length before).
    states: usize,
    /// Each vanilla block's default state.
    defaults: BTreeMap<String, u32>,
    /// The gameplay rows' sound objects, by block, for `sounds` overrides.
    sounds: BTreeMap<String, J>,
    /// The mods' creative tabs, in display order, without the stacks that cannot be shown.
    tabs: Vec<CreativeTab>,
    /// The mods' English names of their items and blocks (`item.<ns>.<path>`,
    /// `block.<ns>.<path>`), for the search tab.
    names: BTreeMap<String, String>,
    /// Resolved `suspicious_stew_effects` declared by mod blocks, keyed by block id.
    stew_effects: BTreeMap<String, Vec<(String, i32)>>,
}

/// Freeze the component types native mods register, from network id `first`, for the wire
/// codec and for the item patch decoder alike. Recipes decode component patches as their
/// content loads, so both must know the names before any content is read.
pub fn install_components(
    first: i32,
    names: Vec<String>,
) -> std::result::Result<(), horizon_protocol::item::custom::InstallError> {
    horizon_protocol::item::custom::install(first, names)?;
    horizon_items::item_data::component_values::register_native_component_types(
        horizon_protocol::item::custom::entries().map(|(_, name)| name),
    );
    Ok(())
}

/// Component types present in the vanilla item table.
pub fn known_components(base: &Path) -> Result<BTreeSet<String>> {
    let path = base.join("items.json");
    if !path.exists() {
        return Ok(BTreeSet::new());
    }
    Ok(component_types(&read_json(&path)?))
}

fn component_types(map: &J) -> BTreeSet<String> {
    match map {
        J::Obj(entries) => entries
            .iter()
            .filter_map(|(_, v)| match v {
                J::Obj(c) => Some(c.iter().map(|(k, _)| k.clone())),
                _ => None,
            })
            .flatten()
            .collect(),
        _ => BTreeSet::new(),
    }
}

/// Code declarations, joined to their manifest owner. Each owner's namespaces
/// validate together, independent of namespace order, with all-or-nothing refusal.
/// Unknown namespaces become synthetic content-only mods. Checked as files are
/// ([`horizon_mod_package::Content::declare`], [`accept_mod`]).
pub fn accept_declared(
    mods: &mut Vec<ContentMod>,
    blocks: &[horizon_mod_package::content::Block],
    items: &[horizon_mod_package::content::Item],
    types: &[BlockEntityType],
    known: &BTreeSet<String>,
) -> Vec<String> {
    let owners: BTreeMap<_, _> = mods
        .iter()
        .flat_map(|m| {
            m.content
                .namespaces
                .iter()
                .map(|ns| (ns.clone(), m.id.clone()))
        })
        .collect();
    let owner = |id: &str| {
        let ns = id.split_once(':').map_or("", |(ns, _)| ns);
        owners.get(ns).cloned().unwrap_or_else(|| ns.to_owned())
    };
    let mut by_owner: BTreeMap<String, (Vec<_>, Vec<_>)> = Default::default();
    for block in blocks {
        by_owner
            .entry(owner(&block.id))
            .or_default()
            .0
            .push(block.clone());
    }
    for item in items {
        by_owner
            .entry(owner(&item.id))
            .or_default()
            .1
            .push(item.clone());
    }
    for kind in types {
        by_owner.entry(owner(&kind.id)).or_default();
    }
    let mut errors = Vec::new();
    for (id, (blocks, items)) in by_owner {
        let types = types.iter().filter(|t| owner(&t.id) == id).cloned();
        let result = match mods.iter().position(|m| m.id == id) {
            Some(i) => {
                let mut content = horizon_mod_package::Content::declared(&mods[i].id);
                content.namespaces.clone_from(&mods[i].content.namespaces);
                content.blocks.clone_from(&mods[i].content.blocks);
                content.items.clone_from(&mods[i].content.items);
                content
                    .declare(&blocks, &items)
                    .and_then(|()| {
                        let mut added = horizon_mod_package::Content::declared(&id);
                        added.blocks.clone_from(&blocks);
                        added.items.clone_from(&items);
                        validate_components(&added, known).map_err(|e| e.to_string())
                    })
                    .map(|()| {
                        mods[i].content.blocks.extend(blocks);
                        mods[i].content.items.extend(items);
                        mods[i].content.block_entity_types.extend(types);
                    })
            }
            None => {
                let mut content = horizon_mod_package::Content::declared(&id);
                content.declare(&blocks, &items).and_then(|()| {
                    content.block_entity_types.extend(types);
                    let candidate = ContentMod {
                        id: id.clone(),
                        content,
                        jars: Vec::new(),
                    };
                    accept_mod(mods, candidate, known).map_err(|e| e.to_string())
                })
            }
        };
        if let Err(e) = result {
            errors.push(format!("native blocks and items of {id}: {e}"));
        }
    }
    errors
}

/// Adds the vanilla block shapes mods declare in code (`vanilla_block_shapes`) to each
/// declaring mod's content, checked as files are; a mod with no content yet gets content of
/// its own. Returns the refusals, one per mod: that mod's code declarations are all left out.
pub fn accept_vanilla_shapes(
    mods: &mut Vec<ContentMod>,
    shapes: &[(&str, VanillaBlockShapes)],
) -> Vec<String> {
    let mut by_mod: BTreeMap<&str, Vec<VanillaBlockShapes>> = BTreeMap::new();
    for (id, shape) in shapes {
        by_mod.entry(id).or_default().push(shape.clone());
    }
    let mut errors = Vec::new();
    for (id, shapes) in by_mod {
        let result = match mods.iter_mut().find(|m| m.id == id) {
            Some(m) => m.content.declare_vanilla_shapes(&shapes),
            None => {
                let mut content = horizon_mod_package::Content::declared(id);
                content.declare_vanilla_shapes(&shapes).map(|()| {
                    mods.push(ContentMod {
                        id: id.to_owned(),
                        content,
                        jars: Vec::new(),
                    })
                })
            }
        };
        if let Err(e) = result {
            errors.push(format!("vanilla block shapes of {id}: {e}"));
        }
    }
    errors
}

/// Check and accept one mod without disturbing previously accepted mods.
pub fn accept_mod(
    mods: &mut Vec<ContentMod>,
    candidate: ContentMod,
    known: &BTreeSet<String>,
) -> Result<()> {
    validate_components(&candidate.content, known)?;
    let own = (
        candidate.id.as_str(),
        candidate.content.namespaces.as_slice(),
    );
    if let Some(error) = mods
        .iter()
        .find_map(|c| horizon_mod_package::content::clash((&c.id, &c.content.namespaces), own))
    {
        return Err(error.into());
    }
    for rule in &candidate.content.fluid_interactions {
        for m in mods.iter() {
            let mut declared = m.content.fluid_interactions.iter();
            if let Some(e) = declared.find_map(|other| rule.clash(other)) {
                return Err(format!("{e}, first by {}", m.id).into());
            }
        }
    }
    mods.push(candidate);
    Ok(())
}

fn validate_components(
    content: &horizon_mod_package::Content,
    known: &BTreeSet<String>,
) -> Result<()> {
    for (id, components) in content.items.iter().map(|i| (&i.id, &i.components)).chain(
        content
            .blocks
            .iter()
            .filter(|b| b.item)
            .map(|b| (&b.id, &b.components)),
    ) {
        let patch = component_patch(id, components)?;
        patch_components(&mut J::Obj(Vec::new()), &patch, known)
            .map_err(|e| format!("{id}: {e}"))?;
    }
    Ok(())
}

/// The components `Item.use` starts another use for, which an item with `shrink_after_ticks`
/// cannot also have.
const USE_COMPONENTS: [&str; 4] = [
    "minecraft:consumable",
    "minecraft:equippable",
    "minecraft:blocks_attacks",
    "minecraft:kinetic_weapon",
];

/// Why a creative tab cannot show a stack with `components`; `timed` when its item has
/// `shrink_after_ticks`. A stack may carry any type the game has, more than an item's own entry.
fn tab_stack_error(components: Option<&Tag>, timed: bool) -> Option<String> {
    let Some(Tag::Compound(components)) = components else {
        return None;
    };
    components.iter().find_map(|(key, value)| {
        let key = key.to_string_lossy();
        let kind = key.strip_prefix('!').unwrap_or(&key);
        let custom = horizon_protocol::item::custom::id(kind).is_some();
        if !custom && !horizon_client_core::DATA_COMPONENT_TYPES.contains(&kind) {
            return Some(format!("{kind} is not a known component type"));
        }
        if kind != key {
            return None;
        }
        if custom {
            return horizon_core::nbt::validate_component_value(value)
                .err()
                .map(|e| format!("component {key}: {e}"));
        }
        let worn_only =
            kind == "minecraft:equippable" && value.get("swappable") == Some(&Tag::Byte(0));
        (timed && USE_COMPONENTS.contains(&kind) && !worn_only)
            .then(|| format!("{kind} is a second use beside the item's shrink_after_ticks"))
    })
}

/// An item's component patch on its entry; `known` holds every type a vanilla item has, so typos fail.
/// A type no vanilla item has by default but the engine decodes (`minecraft:unbreakable`,
/// `minecraft:dyed_color`, `minecraft:base_color`...) is a real vanilla type and counts too.
fn patch_components(
    entry: &mut J,
    patch: &[(String, J)],
    known: &BTreeSet<String>,
) -> std::result::Result<(), String> {
    for (key, value) in patch {
        let kind = key.strip_prefix('!').unwrap_or(key);
        if !known.contains(kind)
            && !horizon_command::item::DECODED_COMPONENTS.contains(&kind)
            && horizon_protocol::item::custom::id(kind).is_none()
        {
            return Err(format!("{kind} is not a known component type"));
        }
        if kind == key {
            entry.set(key, value.clone());
        } else {
            entry.remove(kind);
        }
    }
    Ok(())
}

/// A declared component patch, as the overlay's JSON.
fn component_patch(
    id: &str,
    components: &BTreeMap<String, serde_json::Value>,
) -> Result<Vec<(String, J)>> {
    components
        .iter()
        .map(|(key, value)| {
            if !key.starts_with('!') && horizon_protocol::item::custom::id(key).is_some() {
                let tag = horizon_client_core::scoreboard::json_to_tag(value);
                horizon_core::nbt::validate_component_value(&tag)
                    .map_err(|error| format!("{id}: component {key}: {error}"))?;
            }
            Ok((
                key.clone(),
                serde_json::from_value(value.clone()).map_err(|error| format!("{id}: {error}"))?,
            ))
        })
        .collect()
}

fn read_json(path: &Path) -> Result<J> {
    Ok(serde_json::from_slice(&fs::read(path)?).map_err(|e| format!("{}: {e}", path.display()))?)
}

impl Plan<'_> {
    /// `entity-types.json` with a row for each mod type: its template's, so its
    /// category remains the template's (spawners and `reg.entity_types`), and so do
    /// its size and eyes unless it declares a box, with `template`, attachments and
    /// attribute bases (`MobTypes` makes the mob from it). Template values stay raw text: rewriting a float
    /// such as a zombie's `movement_speed` can come back one ulp off.
    fn entity_types_json(&self, bytes: &[u8]) -> std::result::Result<Vec<u8>, String> {
        use serde_json::value::RawValue;
        let rows: BTreeMap<String, Box<RawValue>> =
            serde_json::from_slice(bytes).map_err(|e| e.to_string())?;
        let mut out = bytes.trim_ascii_end().to_vec();
        if out.pop() != Some(b'}') {
            return Err("not an object".into());
        }
        let mut empty = rows.is_empty();
        for t in &self.entity_types {
            if rows.contains_key(&t.id) {
                continue;
            }
            let Some(row) = rows.get(&t.template) else {
                continue;
            };
            if !std::mem::take(&mut empty) {
                out.push(b',');
            }
            out.extend(serde_json::to_vec(&t.id).map_err(|e| e.to_string())?);
            out.push(b':');
            out.extend(mod_entity_row(row, t)?);
        }
        out.push(b'}');
        Ok(out)
    }

    /// `attributes.json` with the default attribute supplier of each living
    /// content type (horizon-rust/horizon#32017). The live attribute map reads
    /// this table, not the type's spawn fields in `entity-types.json`.
    fn entity_attribute_rows(&self, doc: &mut J) -> Result<()> {
        let rows = doc.at("entities").ok_or("attributes.json: no entities")?;
        if !matches!(rows, J::Obj(_)) {
            return Err("attributes.json: entities is not an object".into());
        }
        for t in self.entity_types.iter().filter(|t| t.is_living()) {
            if rows.get(&t.id).is_some() {
                continue;
            }
            let mut row = rows
                .get(&t.template)
                .filter(|row| matches!(row, J::Obj(_)))
                .cloned()
                .ok_or_else(|| format!("{}: no attribute supplier for {}", t.id, t.template))?;
            for (id, value) in &t.attributes {
                // The export stores the exact double bits, not JSON numbers.
                let base = row.get_mut(id).ok_or_else(|| {
                    format!("{}: attribute {id} is not one of {}'s", t.id, t.template)
                })?;
                *base = J::Str(format!("{:016x}", value.to_bits()));
            }
            rows.set(&t.id, row);
        }
        Ok(())
    }

    /// Which of the base's generated tables this plan changes. A table left
    /// out keeps the base root's link instead of being parsed and written.
    fn table_mask(&self, base: &Path) -> Result<TableMask> {
        let mut mask = TableMask::default();
        let blocks = !self.blocks.is_empty();
        if blocks {
            for name in [
                "facts.json",
                "gameplay-facts.json",
                "block-behaviours.json",
                "model-states.json",
                "render-definitions.json",
                "landing-definitions.json",
                "registries.json",
                "command-registries.json",
                "mob-data.json",
                "worldgen/block_flags.json",
                "worldgen/blocks/structure-blocks.json",
                "worldgen/blocks/survival-rules.json",
                "worldgen/blocks/survival-extra-definitions.json",
                "worldgen/blocks/placement-definitions.json",
                "occlusion.nbt",
                "cached-collision.nbt",
                "movement-properties.nbt",
                "worldgen/blocks/block-properties.nbt",
                "worldgen/blocks/cached-support.nbt",
                "worldgen/blocks/cached-collision.nbt",
            ] {
                mask.insert(name);
            }
        }
        // Block items generated for blocks are in `items`; a block that only
        // validates an existing `block_item`/`pick_item` still needs the table.
        if blocks
            && self
                .blocks
                .iter()
                .any(|b| b.decl.block_item.is_some() || b.decl.pick_item.is_some())
        {
            mask.insert("items.json");
        }
        if !blocks && !self.items.is_empty() && items_touch_behaviours(base, &self.items) {
            mask.insert("block-behaviours.json");
        }
        if !self.items.is_empty() {
            for name in [
                "items.json",
                "registries.json",
                "creative-inventory.json",
                "command-registries.json",
            ] {
                mask.insert(name);
            }
        }
        if !self.tabs.is_empty() {
            mask.insert("creative-inventory.json");
        }
        if !self.effects.is_empty() || !self.potions.is_empty() || !self.fluids.is_empty() {
            mask.insert("registries.json");
            mask.insert("command-registries.json");
        }
        if !self.block_entity_types.is_empty() || !self.menu_types.is_empty() {
            mask.insert("registries.json");
        }
        if !self.entity_types.is_empty() {
            mask.insert("entity-types.json");
            mask.insert("registries.json");
            mask.insert("command-registries.json");
        }
        if self.entity_types.iter().any(|t| t.is_living()) {
            mask.insert("attributes.json");
        }
        if !self.vanilla_contexts.is_empty() {
            for name in [
                "occlusion.nbt",
                "cached-collision.nbt",
                "worldgen/blocks/block-properties.nbt",
                "worldgen/blocks/cached-support.nbt",
                "worldgen/blocks/cached-collision.nbt",
            ] {
                mask.insert(name);
            }
        }
        Ok(mask)
    }
}

mod block_rules;
mod data_repair;
/// Content entity rows preserve template numbers and carry sound selections.
mod entity_sounds;
mod light_rows;
use entity_sounds::mod_entity_row;

#[path = "mod_content_biomes.rs"]
pub mod biomes;
#[path = "mod_content_carvers.rs"]
mod carver_registry;
#[path = "mod_content_structures.rs"]
mod structures;

mod json_shapes;
mod load_conditions;
mod old_names;
mod overlay;
mod plan_build;
mod plan_emit;
mod root_check;
mod root_lifetime;
mod worldgen;

pub use load_conditions::{VANILLA_ENTRIES, build_with_conditions, resource_root_with_conditions};
pub use old_names::with_new_names;
pub use overlay::{
    BLOCK_ENTITY_TYPES, build, check_jars, live_switch, resolved_resources, resource_root,
};
pub use root_check::discard_if_named;
pub use root_lifetime::{RootHold, retain_root};
pub use worldgen::{MAX_STATES, biome_modifiers_over_packs};

#[cfg(test)]
use json_shapes::state_order;
use json_shapes::{
    J, Rename, VanillaContexts, block_order, combinations, encode_shape, resolve_shapes,
    resolve_state_values, set_nbt_properties, set_state_properties, shape_edges, shape_key,
    vanilla_contexts,
};
use load_conditions::{TagLayers, TagMerge, merge_tag, tag_list};
#[cfg(test)]
use overlay::link_file;
use overlay::{
    GENERATED_FILES, JAR_INPUTS, KEEP_ROOTS, Known, Overlay, ROOT_NAME, STAMP, WARNINGS,
    load_layers, out_path, stamp, table_jobs, tables, used_path,
};
use root_lifetime::prune_roots;
use worldgen::{
    Addition, BIOME_TAGS, BIOMES, CARVERS, COMMAND_REGISTRIES, DENSITIES, JSON_TABLES, MODIFIERS,
    NBT_TABLES, NOISES, PLACED_FEATURES, SavedModifiers, TAG_BUNDLES, TERRAIN_KINDS, TableMask,
    Terrain, apply_additions, decodable_densities, ignored_worldgen, items_touch_behaviours,
    mod_layer_entry, modifier_entities, modifier_tags, place_in_biomes, readable_terrain,
    terrain_owner, worldgen_entry,
};

#[cfg(test)]
#[path = "mod_content_tests.rs"]
mod tests;
