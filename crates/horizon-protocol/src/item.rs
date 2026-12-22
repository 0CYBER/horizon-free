//! Item stacks on the wire (ItemStack.OPTIONAL_STREAM_CODEC): a count, the
//! item's registry id and a data component patch, plus the hashed form the
//! client sends back in container clicks (HashedStack).
use crate::{
    Result,
    adapter::ids,
    buf::{Codec, Reader, Writer, pack_block_pos, unpack_block_pos, varint_size},
};
use horizon_core::nbt::Tag;
use std::borrow::Cow;
use std::sync::Arc;

#[doc(hidden)]
pub mod custom;
mod hash;
mod skip;
mod trim;
pub(crate) mod v1_20_3;
pub(crate) mod v1_20_5;
mod v1_21_1;
mod v1_21_4;
mod v1_21_5;
mod v26_3;
pub use trim::{TrimHolder, TrimMaterial, TrimPattern};

pub use hash::{Names, NoNames};

/// How deep values may sit inside one another while an item is decoded: stacks in a stack's components (a
/// bundle in a bundle, a use_remainder's use_remainder) and a mob effect's hidden effects. Those codecs
/// call each other with no limit of their own. In vanilla a payload nested past the stack ends in a
/// StackOverflowError, which the decoder turns into a disconnect; in Rust a stack overflow aborts the
/// process, so a single packet from a peer would end the game, or a whole server and all its players.
/// Real items stay far below it (a survival bundle holds bundles about 16 deep at most).
const MAX_NESTING: u32 = 64;

thread_local! {
    static NESTING: std::cell::Cell<u32> = const { std::cell::Cell::new(0) };
}

/// One level of [`MAX_NESTING`] while it lives. Counted per thread rather than in the [`Reader`], because a
/// delimited or rewritten component is read through a reader of its own.
struct Nested;
impl Nested {
    fn enter() -> Result<Self> {
        NESTING.with(|n| {
            let depth = n.get();
            if depth >= MAX_NESTING {
                return Err(crate::Error::new("item data nested too deeply"));
            }
            n.set(depth + 1);
            Ok(Nested)
        })
    }
}
impl Drop for Nested {
    fn drop(&mut self) {
        NESTING.with(|n| n.set(n.get() - 1));
    }
}

/// minecraft:data_component_type registry ids (26.4).
pub use crate::adapter::pinned_ids::data_component_type as component;

/// `EquipmentSlotGroup`'s serialized names by network id (`EquipmentSlotGroup.BY_ID`): the slot
/// group an [`component::ATTRIBUTE_MODIFIERS`] entry applies in.
pub const EQUIPMENT_SLOT_GROUPS: [&str; 11] = [
    "any", "mainhand", "offhand", "hand", "feet", "legs", "chest", "head", "armor", "body",
    "saddle",
];
/// `AttributeModifier.Operation`'s serialized names by network id (`Operation.BY_ID`).
pub const ATTRIBUTE_OPERATIONS: [&str; 3] =
    ["add_value", "add_multiplied_base", "add_multiplied_total"];

/// A written book's content (`WrittenBookContent.STREAM_CODEC`). The raw title
/// and pages are what a book shows; the filtered variants (`Filterable.filtered`,
/// which a server sends when chat filtering is on) are kept only so that the
/// component hashes as the server holds it.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct WrittenBook {
    pub title: String,
    pub title_filtered: Option<String>,
    pub author: String,
    pub generation: i32,
    /// Each page's text component.
    pub pages: Vec<Tag>,
    /// Each page's filtered variant: empty (none filtered) or one per page.
    pub pages_filtered: Vec<Option<Tag>>,
    pub resolved: bool,
}

/// The value of one patched data component. Components whose stream codec
/// Horizon does not implement make the whole stack (and packet) undecodable.
#[derive(Clone, Debug, PartialEq)]
pub enum Component {
    Int(i32),
    Unit,
    Bool(bool),
    Text(Tag),
    Nbt(Tag),
    Ident(String),
    Lore(Vec<Tag>),
    Enchantments(Vec<(i32, i32)>),
    AttackRange([f32; 6]),
    /// `PotionContents`: the potion's `minecraft:potion` id and the custom
    /// colour; the custom effects and name stay their encoded bytes.
    Potion {
        potion: Option<i32>,
        color: Option<i32>,
        rest: Vec<u8>,
    },
    Profile(Profile),
    CustomModelData {
        floats: Vec<f32>,
        flags: Vec<bool>,
        strings: Vec<String>,
        colors: Vec<i32>,
    },
    TooltipDisplay {
        split: bool,
        hide: bool,
        hidden: Vec<i32>,
    },
    /// `WritableBookContent`: the pages (raw text) and their filtered variants
    /// (empty, or one per page).
    WritableBook {
        pages: Vec<String>,
        filtered: Vec<Option<String>>,
    },
    WrittenBook(WrittenBook),
    /// `ChargedProjectiles`: a loaded crossbow's ammunition, as templates.
    Stacks(Vec<Stack>),
    /// `Fireworks`: flight duration and its explosions.
    Fireworks {
        flight: i32,
        explosions: Vec<FireworkExplosion>,
    },
    /// `FireworkExplosion` (a firework star).
    FireworkExplosion(FireworkExplosion),
    /// `LodestoneTracker`: the target's dimension and block, and whether it
    /// follows the lodestone.
    LodestoneTracker {
        target: Option<(String, [i32; 3])>,
        tracked: bool,
    },
    /// `ArmorTrim` naming its material and pattern by registry id (`trim_material`,
    /// `trim_pattern`); direct holders use [`Component::TrimDirect`].
    Trim {
        material: i32,
        pattern: i32,
    },
    /// ArmorTrim with a direct holder. Named-only trims keep `Trim` unchanged.
    TrimDirect {
        material: TrimHolder<TrimMaterial>,
        pattern: TrimHolder<TrimPattern>,
    },
    /// `SuspiciousStewEffects`: each entry's `minecraft:mob_effect` id and
    /// duration in ticks.
    StewEffects(Vec<(i32, i32)>),
    /// `InstrumentComponent` naming its instrument by `minecraft:instrument`
    /// registry id; a direct instrument stays [`Component::Raw`].
    Instrument(i32),
    /// `BannerPatternLayers`: each layer's `banner_pattern` registry id and
    /// its dye id (`DyeColor.getId`). A layer with a direct pattern has no
    /// registry name: that value stays [`Component::Raw`].
    BannerPatterns(Vec<(i32, i32)>),
    /// `painting/variant` naming its `painting_variant` by registry id; a
    /// direct variant stays [`Component::Raw`].
    PaintingVariant(i32),
    /// A component Horizon reads past without interpreting it: its encoded
    /// bytes, written back as they came.
    Raw(Vec<u8>),
}

/// `FireworkExplosion.STREAM_CODEC`: shape id, colors, fade colors, trail
/// and twinkle (FireworkExplosion.Shape's BY_ID order).
#[derive(Clone, Debug, PartialEq)]
pub struct FireworkExplosion {
    pub shape: i32,
    pub colors: Vec<i32>,
    pub fade: Vec<i32>,
    pub trail: bool,
    pub twinkle: bool,
}
impl FireworkExplosion {
    fn read(r: &mut Reader) -> Result<Self> {
        let ints = |r: &mut Reader| -> Result<Vec<i32>> { r.collect(1024, Reader::i32) };
        Ok(Self {
            shape: r.varint()?,
            colors: ints(r)?,
            fade: ints(r)?,
            trail: r.bool()?,
            twinkle: r.bool()?,
        })
    }
    fn write(&self, w: &mut Writer) {
        w.varint(self.shape);
        w.varint(self.colors.len() as i32);
        self.colors.iter().for_each(|c| w.i32(*c));
        w.varint(self.fade.len() as i32);
        self.fade.iter().for_each(|c| w.i32(*c));
        w.bool(self.trail);
        w.bool(self.twinkle);
    }
}

/// `n` elements read one at a time, reserving only a capped capacity up
/// front (see [`Reader::initial_capacity`]): a truncated packet claiming
/// many elements is refused as soon as its bytes run out, without first
/// allocating for all of them. A free function, not inline loops in
/// [`Component::read`], so the reading loop stays out of that recursive
/// function's debug frame (the nested-bundle stack tests measure it).
fn counted<T>(
    r: &mut Reader,
    n: usize,
    mut read: impl FnMut(&mut Reader) -> Result<T>,
) -> Result<Vec<T>> {
    let mut out = r.vec_for(n)?;
    for _ in 0..n {
        Reader::grow_charged(&mut out, n);
        out.push(read(r)?);
    }
    Ok(out)
}

/// `Filterable.streamCodec`: the raw value, then an optional filtered one.
fn filterable<T>(
    r: &mut Reader,
    value: impl Fn(&mut Reader) -> Result<T>,
) -> Result<(T, Option<T>)> {
    let raw = value(r)?;
    let filtered = if r.bool()? { Some(value(r)?) } else { None };
    Ok((raw, filtered))
}
/// The filtered variants of a list of pages, or none when no page has one.
fn filtered_variants<T>(pages: &mut Vec<(T, Option<T>)>) -> (Vec<T>, Vec<Option<T>>) {
    let any = pages.iter().any(|(_, f)| f.is_some());
    let (raw, filtered): (Vec<_>, Vec<_>) = pages.drain(..).unzip();
    (raw, if any { filtered } else { Vec::new() })
}

/// `ResolvableProfile`: an optional name and UUID and the profile's property
/// list, followed by `PlayerSkin.Patch`'s four optional textures.
#[derive(Clone, Debug, PartialEq)]
pub struct Profile {
    pub name: Option<String>,
    pub id: Option<u128>,
    pub properties: Vec<(String, String, Option<String>)>,
    pub skin: SkinPatch,
}
/// `PlayerSkin.Patch`: the optional body, cape and elytra texture ids and the
/// model type (`true` for slim).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct SkinPatch {
    pub body: Option<String>,
    pub cape: Option<String>,
    pub elytra: Option<String>,
    pub slim: Option<bool>,
}
impl SkinPatch {
    fn read(r: &mut Reader) -> Result<Self> {
        let texture = |r: &mut Reader| -> Result<Option<String>> {
            if r.bool()? {
                Ok(Some(r.string(32767)?))
            } else {
                Ok(None)
            }
        };
        let (body, cape, elytra) = (texture(r)?, texture(r)?, texture(r)?);
        let slim = if r.bool()? { Some(r.bool()?) } else { None };
        Ok(Self {
            body,
            cape,
            elytra,
            slim,
        })
    }
    fn write(&self, w: &mut Writer) {
        for texture in [&self.body, &self.cape, &self.elytra] {
            w.bool(texture.is_some());
            if let Some(texture) = texture {
                w.string(texture);
            }
        }
        w.bool(self.slim.is_some());
        if let Some(slim) = self.slim {
            w.bool(slim);
        }
    }
}
/// A text component written as-is, except for a client older than 1.21.5, whose click and
/// hover event spelling is 1.21.4's (`component_down`).
fn write_text_down(t: &Tag, w: &mut Writer) {
    if ids::quirks_written().components_before_1_21_5 {
        let mut t = t.clone();
        crate::adapter::client_session::text_down::component_down(&mut t);
        w.nbt(&t);
    } else {
        w.nbt(t);
    }
}

impl Component {
    /// The components that hold stacks, read here; every other one in [`Self::read_flat`]. This frame is on
    /// every nesting level of a stack, and a debug build reserves room for every local of every arm, so the
    /// long match stays off the recursion ([`MAX_NESTING`] levels must fit the network threads' stack).
    pub(crate) fn read(kind: i32, r: &mut Reader) -> Result<Self> {
        if kind == component::CONTAINER && ids::quirks().count_first_templates {
            return Ok(Self::Raw(read_legacy_container(r)?));
        }
        if matches!(
            kind,
            component::CHARGED_PROJECTILES | component::BUNDLE_CONTENTS
        ) {
            let n = r.count(1024)?;
            return Ok(Self::Stacks(
                (0..n).map(|_| Template::read(r)).collect::<Result<_>>()?,
            ));
        }
        // A block predicate's exact component matchers hold components, these among them.
        if matches!(kind, component::CAN_PLACE_ON | component::CAN_BREAK) {
            if let Some(bytes) = v1_21_5::read(kind, r)? {
                return Ok(Self::Raw(bytes));
            }
            let start = r.position();
            skip::component(kind, r)?;
            return Ok(Self::Raw(r.since(start).to_vec()));
        }
        Self::read_flat(kind, r)
    }

    #[inline(never)]
    fn read_flat(kind: i32, r: &mut Reader) -> Result<Self> {
        if kind == component::PROFILE && ids::quirks().optional_profile_fields {
            return read_optional_profile(r).map(Self::Profile);
        }
        if kind == component::BEES
            && matches!(ids::active(), Some((ids, ids::Way::Up)) if ids.quirks.bees_without_entity_type)
        {
            return read_untyped_bees(r).map(Self::Raw);
        }
        if (kind == component::ENTITY_DATA || kind == component::BLOCK_ENTITY_DATA)
            && let Some((active, ids::Way::Up)) = ids::active()
        {
            return typed_entity_data_up(kind, active, r).map(Self::Raw);
        }
        if let Some(bytes) = v1_21_5::read(kind, r)? {
            return Ok(Self::Raw(bytes));
        }
        Self::read_value(kind, r)
    }

    /// A component kept as its bytes, read past by its layout.
    fn read_raw(kind: i32, r: &mut Reader) -> Result<Self> {
        let start = r.position();
        skip::component(kind, r)?;
        Ok(Self::Raw(r.since(start).to_vec()))
    }

    #[inline(never)]
    fn read_value(kind: i32, r: &mut Reader) -> Result<Self> {
        use component::*;
        Ok(match kind {
            MAX_STACK_SIZE
            | MAX_DAMAGE
            | DAMAGE
            | RARITY
            | REPAIR_COST
            | MAP_ID
            | MAP_POST_PROCESSING
            | OMINOUS_BOTTLE_AMPLIFIER => Self::Int(r.varint()?),
            WRITABLE_BOOK_CONTENT => {
                let mut pages = r.collect(100, |r| filterable(r, |r| r.string(1024)))?;
                let (pages, filtered) = filtered_variants(&mut pages);
                Self::WritableBook { pages, filtered }
            }
            WRITTEN_BOOK_CONTENT => {
                let (title, title_filtered) = filterable(r, |r| r.string(32))?;
                let author = r.string(32767)?;
                let generation = r.varint()?;
                let n = r.count(r.remaining())?;
                let mut pages = counted(r, n, |r| filterable(r, |r| r.nbt()))?;
                let (pages, pages_filtered) = filtered_variants(&mut pages);
                Self::WrittenBook(WrittenBook {
                    title,
                    title_filtered,
                    author,
                    generation,
                    pages,
                    pages_filtered,
                    resolved: r.bool()?,
                })
            }
            DYED_COLOR => Self::Int(r.i32()?),
            UNBREAKABLE | CREATIVE_SLOT_LOCK => Self::Unit,
            ENCHANTMENT_GLINT_OVERRIDE => Self::Bool(r.bool()?),
            CUSTOM_NAME | ITEM_NAME => Self::Text(r.nbt()?),
            CUSTOM_DATA => Self::Nbt(r.nbt()?),
            // `item_model` and `tooltip_style` (which names the style's
            // `tooltip/<path>_background` and `_frame` sprites): an `Identifier`.
            ITEM_MODEL | TOOLTIP_STYLE => Self::Ident(r.string(32767)?),
            LORE => Self::Lore(r.collect(256, Reader::nbt)?),
            // SuspiciousStewEffects.Entry.STREAM_CODEC: MobEffect.STREAM_CODEC
            // (the registry id), then the duration, both varints.
            SUSPICIOUS_STEW_EFFECTS => {
                let n = r.count(r.remaining())?;
                Self::StewEffects(counted(r, n, |r| Ok((r.varint()?, r.varint()?)))?)
            }
            // An older client's enchantments in its own numbering are read as the pinned ones (ids::synced_up).
            ENCHANTMENTS | STORED_ENCHANTMENTS => {
                let n = r.count(r.remaining())?;
                Self::Enchantments(counted(r, n, |r| {
                    let e = ids::synced_up("minecraft:enchantment", r.varint()?);
                    Ok((e, r.varint()?))
                })?)
            }
            POTION_CONTENTS => {
                let potion = if r.bool()? { Some(r.varint()?) } else { None };
                let color = if r.bool()? { Some(r.i32()?) } else { None };
                let start = r.position();
                skip::potion_effects_and_name(r)?;
                // No custom effects and no name: an empty tail.
                let rest = match r.since(start) {
                    [0, 0] => Vec::new(),
                    bytes => bytes.to_vec(),
                };
                Self::Potion {
                    potion,
                    color,
                    rest,
                }
            }
            ATTACK_RANGE => {
                let mut values = [0.0f32; 6];
                for v in &mut values {
                    *v = r.f32()?;
                }
                Self::AttackRange(values)
            }
            PROFILE => {
                fn properties(r: &mut Reader) -> Result<Vec<(String, String, Option<String>)>> {
                    let n = r.count(1024)?;
                    let mut out = r.vec_for(n)?;
                    for _ in 0..n {
                        let name = r.string(32767)?;
                        let value = r.string(32767)?;
                        let signature = if r.bool()? {
                            Some(r.string(32767)?)
                        } else {
                            None
                        };
                        Reader::grow_charged(&mut out, n);
                        out.push((name, value, signature));
                    }
                    Ok(out)
                }
                // Either<GameProfile, Partial>: the partial form carries
                // optional fields, the resolved one a UUID, a name and the
                // properties.
                let (name, id, properties) = if r.u8()? == 0 {
                    let name = if r.bool()? { Some(r.string(64)?) } else { None };
                    let id = if r.bool()? { Some(r.uuid()?) } else { None };
                    (name, id, properties(r)?)
                } else {
                    let id = Some(r.uuid()?);
                    let name = Some(r.string(64)?);
                    (name, id, properties(r)?)
                };
                // PlayerSkin.Patch: three texture ids and the model type.
                Self::Profile(Profile {
                    name,
                    id,
                    properties,
                    skin: SkinPatch::read(r)?,
                })
            }
            CUSTOM_MODEL_DATA => {
                if ids::quirks().integer_custom_model_data {
                    return Ok(Self::CustomModelData {
                        floats: vec![r.varint()? as f32],
                        flags: Vec::new(),
                        strings: Vec::new(),
                        colors: Vec::new(),
                    });
                }
                let n = r.count(r.remaining())?;
                let floats = counted(r, n, |r| r.f32())?;
                let n = r.count(r.remaining())?;
                let flags = counted(r, n, |r| r.bool())?;
                let n = r.count(r.remaining())?;
                let strings = counted(r, n, |r| r.string(32767))?;
                let n = r.count(r.remaining())?;
                let colors = counted(r, n, |r| r.i32())?;
                Self::CustomModelData {
                    floats,
                    flags,
                    strings,
                    colors,
                }
            }
            TOOLTIP_DISPLAY => {
                let (split, hide) = if ids::active().is_some() {
                    (true, r.bool()?)
                } else {
                    (r.bool()?, r.bool()?)
                };
                let n = r.count(r.remaining())?;
                let mut hidden = r.vec_for(n)?;
                for _ in 0..n {
                    let raw = r.varint()?;
                    // An older server's numbering, and components the pinned version lacks hide nothing.
                    if ids::dropped_component(raw).is_none() {
                        Reader::grow_charged(&mut hidden, n);
                        hidden.push(ids::component(raw));
                    }
                }
                Self::TooltipDisplay {
                    split,
                    hide,
                    hidden,
                }
            }
            FIREWORKS => {
                let flight = r.varint()?;
                Self::Fireworks {
                    flight,
                    explosions: r.collect(256, FireworkExplosion::read)?,
                }
            }
            FIREWORK_EXPLOSION => Self::FireworkExplosion(FireworkExplosion::read(r)?),
            LODESTONE_TRACKER => {
                let target = if r.bool()? {
                    Some((r.string(32767)?, unpack_block_pos(r.i64()?)))
                } else {
                    None
                };
                Self::LodestoneTracker {
                    target,
                    tracked: r.bool()?,
                }
            }
            TRIM => {
                let material = TrimHolder::read(r, TrimMaterial::read)?;
                let pattern = TrimHolder::read(r, TrimPattern::read)?;
                match (material, pattern) {
                    (TrimHolder::Id(material), TrimHolder::Id(pattern)) => Self::Trim {
                        material: ids::synced_up("minecraft:trim_material", material),
                        pattern: ids::synced_up("minecraft:trim_pattern", pattern),
                    },
                    (material, pattern) => Self::TrimDirect { material, pattern },
                }
            }
            // InstrumentComponent.STREAM_CODEC: a holder, a reference's id plus one.
            // A direct instrument has no registry name: read past.
            INSTRUMENT => {
                let start = r.position();
                skip::component(INSTRUMENT, r)?;
                let bytes = r.since(start);
                let mut ids = Reader::new(bytes);
                match ids.varint() {
                    Ok(id @ 1..) if ids.remaining() == 0 => {
                        Self::Instrument(ids::synced_up("minecraft:instrument", id - 1))
                    }
                    _ => Self::Raw(bytes.to_vec()),
                }
            }
            // Holder<PaintingVariant>: a reference's id plus one, or 0 and
            // the variant itself (no registry name: read past).
            PAINTING_VARIANT => {
                let start = r.position();
                skip::component(PAINTING_VARIANT, r)?;
                let bytes = r.since(start);
                let mut ids = Reader::new(bytes);
                match ids.varint() {
                    Ok(id @ 1..) if ids.remaining() == 0 => {
                        Self::PaintingVariant(ids::synced_up("minecraft:painting_variant", id - 1))
                    }
                    _ => Self::Raw(bytes.to_vec()),
                }
            }
            // DyeColor.STREAM_CODEC: its id.
            BASE_COLOR => Self::Int(r.varint()?),
            // BannerPatternLayers.STREAM_CODEC: a list of a pattern holder (a
            // reference's id plus one, or 0 and the pattern itself) and a dye.
            BANNER_PATTERNS => {
                let start = r.position();
                skip::component(BANNER_PATTERNS, r)?;
                let bytes = r.since(start);
                match r.within_slice(bytes, |r| Ok(Self::banner_layers(r))) {
                    Ok(Some(layers)) => Self::BannerPatterns(layers),
                    _ => Self::Raw(bytes.to_vec()),
                }
            }
            other if custom::contains(other) => Self::Nbt(r.nbt()?),
            other => Self::read_raw(other, r)?,
        })
    }
    /// The layers of encoded `BannerPatternLayers` whose patterns are all
    /// registry references (`None` when one is direct), read from the packet's
    /// own reader (`within_slice`) so their storage charges its budget.
    fn banner_layers(r: &mut Reader) -> Option<Vec<(i32, i32)>> {
        let n = r.count(r.remaining() / 2).ok()?;
        let mut layers = r.vec_for(n).ok()?;
        for _ in 0..n {
            let pattern = r.varint().ok()?;
            let color = r.varint().ok()?;
            if pattern < 1 {
                return None;
            }
            Reader::grow_charged(&mut layers, n);
            layers.push((
                ids::synced_up("minecraft:banner_pattern", pattern - 1),
                color,
            ));
        }
        (r.remaining() == 0).then_some(layers)
    }
    pub(crate) fn write(&self, kind: i32, w: &mut Writer) {
        match self {
            Self::Raw(bytes) => {
                let legacy = raw_for_client(kind, bytes).ok().flatten();
                w.bytes(legacy.as_deref().unwrap_or(bytes));
            }
            // Nothing renumbered (a 26.3 client): written as they are, as the enchantments below.
            Self::BannerPatterns(layers) if !ids::synced_set() => {
                w.varint(layers.len() as i32);
                for (pattern, color) in layers {
                    w.varint(pattern + 1);
                    w.varint(*color);
                }
            }
            Self::BannerPatterns(layers) => {
                // A pattern an older client lacks is left out (ids::synced_down).
                let layers: Vec<(i32, i32)> = layers
                    .iter()
                    .filter_map(|(p, c)| {
                        ids::synced_down("minecraft:banner_pattern", *p).map(|p| (p, *c))
                    })
                    .collect();
                w.varint(layers.len() as i32);
                for (pattern, color) in layers {
                    w.varint(pattern + 1);
                    w.varint(color);
                }
            }
            Self::Trim { material, pattern } => {
                w.varint(ids::synced_down_or_first("minecraft:trim_material", *material) + 1);
                w.varint(ids::synced_down_or_first("minecraft:trim_pattern", *pattern) + 1);
            }
            Self::TrimDirect { material, pattern } => {
                if ids::quirks_written().trim_material_asset_group {
                    material.write(w, TrimMaterial::write_asset_group);
                } else {
                    material.write(w, TrimMaterial::write);
                }
                pattern.write(w, TrimPattern::write);
            }
            Self::Instrument(id) => {
                w.varint(ids::synced_down_or_first("minecraft:instrument", *id) + 1)
            }
            Self::PaintingVariant(id) => {
                w.varint(ids::synced_down_or_first("minecraft:painting_variant", *id) + 1)
            }
            Self::Int(v) if kind == component::DYED_COLOR => w.i32(*v),
            Self::Int(v) => w.varint(*v),
            Self::Unit => {}
            Self::Bool(v) => w.bool(*v),
            Self::Text(t) => write_text_down(t, w),
            Self::Nbt(t) => w.nbt(t),
            Self::Ident(s) => w.string(s),
            Self::Lore(lines) => {
                w.varint(lines.len() as i32);
                lines.iter().for_each(|l| write_text_down(l, w));
            }
            Self::Enchantments(list)
                if ids::synced_set()
                    && matches!(
                        kind,
                        component::ENCHANTMENTS | component::STORED_ENCHANTMENTS
                    ) =>
            {
                // An enchantment an older client lacks is left out (ids::synced_down).
                let list: Vec<(i32, i32)> = list
                    .iter()
                    .filter_map(|(e, l)| {
                        ids::synced_down("minecraft:enchantment", *e).map(|e| (e, *l))
                    })
                    .collect();
                w.varint(list.len() as i32);
                for (e, level) in list {
                    w.varint(e);
                    w.varint(level);
                }
            }
            Self::Enchantments(list) => {
                w.varint(list.len() as i32);
                for (e, level) in list {
                    w.varint(*e);
                    w.varint(*level);
                }
            }
            Self::StewEffects(list) => {
                // Written for an older client, an effect it lacks is left out (as mob-effect
                // packets drop it); shared effects keep their ids.
                let kept: Vec<&(i32, i32)> = match ids::active() {
                    Some((ids, ids::Way::Down)) => list
                        .iter()
                        .filter(|(e, _)| ids.mob_effect.down(*e).is_some())
                        .collect(),
                    _ => list.iter().collect(),
                };
                w.varint(kept.len() as i32);
                for (e, level) in kept {
                    w.varint(*e);
                    w.varint(*level);
                }
            }
            Self::AttackRange(values) => values.iter().for_each(|v| w.f32(*v)),
            Self::Potion {
                potion,
                color,
                rest,
            } => {
                w.bool(potion.is_some());
                if let Some(id) = potion {
                    w.varint(*id);
                }
                w.bool(color.is_some());
                if let Some(color) = color {
                    w.i32(*color);
                }
                // An empty tail is no custom effects and no name.
                if rest.is_empty() {
                    w.varint(0);
                    w.bool(false);
                } else if matches!(ids::active(), Some((_, ids::Way::Down))) {
                    // Written for an older client, custom effects it lacks drop out.
                    w.bytes(&potion_rest_down(rest).unwrap_or_else(|| rest.clone()));
                } else {
                    w.bytes(rest);
                }
            }
            Self::Profile(p) => {
                if matches!(ids::active(),Some((ids,ids::Way::Down)) if ids.quirks.optional_profile_fields)
                {
                    write_optional_profile(p, w);
                    return;
                }
                w.u8(0);
                w.bool(p.name.is_some());
                if let Some(name) = &p.name {
                    w.string(name);
                }
                w.bool(p.id.is_some());
                if let Some(id) = p.id {
                    w.uuid(id);
                }
                w.varint(p.properties.len() as i32);
                for (name, value, signature) in &p.properties {
                    w.string(name);
                    w.string(value);
                    w.bool(signature.is_some());
                    if let Some(signature) = signature {
                        w.string(signature);
                    }
                }
                p.skin.write(w);
            }
            Self::CustomModelData {
                floats,
                flags,
                strings,
                colors,
            } => {
                if matches!(ids::active(),Some((ids,ids::Way::Down)) if ids.quirks.integer_custom_model_data)
                {
                    w.varint(floats.first().copied().unwrap_or(0.0) as i32);
                    return;
                }
                w.varint(floats.len() as i32);
                floats.iter().for_each(|f| w.f32(*f));
                w.varint(flags.len() as i32);
                flags.iter().for_each(|f| w.bool(*f));
                w.varint(strings.len() as i32);
                strings.iter().for_each(|s| w.string(s));
                w.varint(colors.len() as i32);
                colors.iter().for_each(|c| w.i32(*c));
            }
            Self::TooltipDisplay {
                split,
                hide,
                hidden,
            } => {
                if ids::active().is_none() {
                    w.bool(*split);
                }
                w.bool(*hide);
                // Without the components an older client being written for lacks.
                let kept = || {
                    hidden
                        .iter()
                        .map(|h| ids::component(*h))
                        .filter(|h| *h >= 0)
                };
                w.varint(kept().count() as i32);
                kept().for_each(|h| w.varint(h));
            }
            Self::Stacks(stacks) => {
                w.varint(stacks.iter().filter(|s| sendable_template(s)).count() as i32);
                stacks
                    .iter()
                    .filter(|s| sendable_template(s))
                    .for_each(|s| Template::write(s, w));
            }
            Self::Fireworks { flight, explosions } => {
                w.varint(*flight);
                w.varint(explosions.len() as i32);
                explosions.iter().for_each(|e| e.write(w));
            }
            Self::FireworkExplosion(e) => e.write(w),
            Self::LodestoneTracker { target, tracked } => {
                w.bool(target.is_some());
                if let Some((dimension, pos)) = target {
                    w.string(dimension);
                    w.i64(pack_block_pos(*pos));
                }
                w.bool(*tracked);
            }
            Self::WritableBook { pages, filtered } => {
                w.varint(pages.len() as i32);
                for (i, page) in pages.iter().enumerate() {
                    w.string(page);
                    match filtered.get(i).and_then(Option::as_ref) {
                        Some(f) => {
                            w.bool(true);
                            w.string(f);
                        }
                        None => w.bool(false),
                    }
                }
            }
            Self::WrittenBook(b) => {
                w.string(&b.title);
                match &b.title_filtered {
                    Some(f) => {
                        w.bool(true);
                        w.string(f);
                    }
                    None => w.bool(false),
                }
                w.string(&b.author);
                w.varint(b.generation);
                w.varint(b.pages.len() as i32);
                for (i, page) in b.pages.iter().enumerate() {
                    write_text_down(page, w);
                    match b.pages_filtered.get(i).and_then(Option::as_ref) {
                        Some(f) => {
                            w.bool(true);
                            write_text_down(f, w);
                        }
                        None => w.bool(false),
                    }
                }
                w.bool(b.resolved);
            }
        }
    }
}

fn read_optional_profile(r: &mut Reader) -> Result<Profile> {
    let name = if r.bool()? { Some(r.string(16)?) } else { None };
    let id = if r.bool()? { Some(r.uuid()?) } else { None };
    let n = r.count(16)?;
    let mut properties = r.vec_for(n)?;
    for _ in 0..n {
        let name = r.string(64)?;
        let value = r.string(32767)?;
        let signature = if r.bool()? {
            Some(r.string(32767)?)
        } else {
            None
        };
        Reader::grow_charged(&mut properties, n);
        properties.push((name, value, signature));
    }
    Ok(Profile {
        name,
        id,
        properties,
        skin: SkinPatch::default(),
    })
}
fn write_optional_profile(p: &Profile, w: &mut Writer) {
    w.bool(p.name.is_some());
    if let Some(name) = &p.name {
        w.string(name);
    }
    w.bool(p.id.is_some());
    if let Some(id) = p.id {
        w.uuid(id);
    }
    w.varint(p.properties.len() as i32);
    for (name, value, signature) in &p.properties {
        w.string(name);
        w.string(value);
        w.bool(signature.is_some());
        if let Some(signature) = signature {
            w.string(signature);
        }
    }
}
fn read_legacy_container(r: &mut Reader) -> Result<Vec<u8>> {
    let n = r.count(256)?;
    let mut w = Writer::new();
    w.varint(n as i32);
    for _ in 0..n {
        let stack = Slot::read(r)?;
        w.bool(stack.is_some());
        if let Some(stack) = stack {
            let _pinned = ids::unrenumbered();
            Template::write(&stack, &mut w);
        }
    }
    Ok(w.data)
}
fn write_legacy_container(bytes: &[u8]) -> Result<Vec<u8>> {
    let mut r = Reader::new(bytes);
    let mut w = Writer::new();
    let n = r.count(256)?;
    w.varint(n as i32);
    for _ in 0..n {
        let stack = if r.bool()? {
            Some({
                let _pinned = ids::unrenumbered();
                Template::read(&mut r)?
            })
        } else {
            None
        };
        write_slot(stack.as_ref(), &mut w);
    }
    Ok(w.data)
}
/// Bees as a client before 1.21.9 writes them (a creative slot, a click), read into the pinned layout: each occupant
/// gets the entity type VarInt of a bee (a bee nest holds nothing else); its entity data (a compound) and the two
/// tick counts are kept as they are. A pre-1.21.5 sender's embedded custom names are JSON strings, normalized to
/// components like [`v1_21_5::read`] does for the typed layouts it can still read. The reverse of
/// [`write_untyped_bees`].
fn read_untyped_bees(r: &mut Reader) -> Result<Vec<u8>> {
    let mut w = Writer::new();
    let n = r.count(65536)?;
    w.varint(n as i32);
    for _ in 0..n {
        w.varint(crate::adapter::pinned_ids::entity_type::BEE);
        if ids::quirks().components_before_1_21_5 {
            let mut tag = r.nbt()?;
            crate::adapter::client_session::text_down::sign_text_up(&mut tag);
            w.nbt(&tag);
        } else {
            let start = r.position();
            r.nbt()?;
            w.bytes(r.since(start));
        }
        w.varint(r.varint()?);
        w.varint(r.varint()?);
    }
    Ok(w.data)
}

/// A pinned `entity_data`, `block_entity_data` or `bees` value with the name of each entity or block entity type put into
/// its compound as `id`, which is how a client before 1.21.9 reads them (`CustomData`: the compound's `id` is the type).
/// The type VarInts stay, for [`v1_21_5::write`] to renumber and for [`typed_entity_data_down`] and
/// [`write_untyped_bees`] to drop. A compound that already has an `id` keeps it. `None` for a client that reads the
/// type as a VarInt, for bytes that are not that layout and for a type without a name: the value then goes as it is.
fn with_type_names(kind: i32, bytes: &[u8]) -> Option<Vec<u8>> {
    use crate::adapter::pinned_ids::{block_entity_type, entity_type};
    if !ids::quirks_written().bees_without_entity_type {
        return None;
    }
    let names = if kind == component::BLOCK_ENTITY_DATA {
        block_entity_type::NAMES
    } else {
        entity_type::NAMES
    };
    let mut r = Reader::new(bytes);
    let mut w = Writer::new();
    let bees = kind == component::BEES;
    let count = if bees { r.count(65536).ok()? } else { 1 };
    if bees {
        w.varint(count as i32);
    }
    for _ in 0..count {
        let id = r.varint().ok()?;
        w.varint(id);
        let mut tag = r.nbt().ok()?;
        if tag.get("id").is_none()
            && let Tag::Compound(map) = &mut tag
        {
            let name = names.get(usize::try_from(id).ok()?)?;
            map.insert(
                horizon_core::nbt::JavaString::from("id"),
                Tag::String(horizon_core::nbt::JavaString::from(*name)),
            );
        }
        w.nbt(&tag);
        if bees {
            w.varint(r.varint().ok()?);
            w.varint(r.varint().ok()?);
        }
    }
    (r.remaining() == 0).then_some(w.data)
}

/// Bees for a client before 1.21.9: each occupant's entity type VarInt is left out, its entity data (a
/// compound) and the two tick counts are kept as they are.
fn write_untyped_bees(bytes: &[u8]) -> Result<Vec<u8>> {
    let mut r = Reader::new(bytes);
    let mut w = Writer::new();
    let n = r.count(65536)?;
    w.varint(n as i32);
    for _ in 0..n {
        r.varint()?;
        let start = r.position();
        r.nbt()?;
        w.bytes(r.since(start));
        w.varint(r.varint()?);
        w.varint(r.varint()?);
    }
    Ok(w.data)
}

/// entity_data and block_entity_data for an older client, after `v1_21_5::write` renumbered the type id to the
/// client's registry (and put the text in the older form). From 1.21.9 both are TypedEntityData: the id, then the
/// compound, so they stay as they are. Before 1.21.9 (`bees_without_entity_type`) the id is left out and the
/// compound stands alone. `None` keeps the value as it is.
fn typed_entity_data_down(bytes: &[u8]) -> Option<Vec<u8>> {
    let Some((active, ids::Way::Down)) = ids::active() else {
        return None;
    };
    if !active.quirks.bees_without_entity_type {
        return Some(bytes.to_vec());
    }
    let mut r = Reader::new(bytes);
    r.varint().ok()?;
    let start = r.position();
    r.nbt().ok()?;
    if r.remaining() != 0 {
        return None;
    }
    Some(r.since(start).to_vec())
}

/// entity_data and block_entity_data from an older client, the way back of [`typed_entity_data_down`]. From 1.21.9
/// the client's registry id comes first and is renumbered to the pinned one (a client's type that has no pinned
/// counterpart is refused). Before 1.21.9 the client sends a bare compound that names its type only as text, and
/// the engine has no table from such a name to a pinned id, so that is refused instead of misread as a type id.
fn typed_entity_data_up(kind: i32, active: &ids::Ids, r: &mut Reader) -> Result<Vec<u8>> {
    if active.quirks.bees_without_entity_type {
        return Err(crate::Error::new("entity data without a type id"));
    }
    let id = r.varint()?;
    let start = r.position();
    r.nbt()?;
    let id = if kind == component::BLOCK_ENTITY_DATA {
        active.block_entity_type.up(id)
    } else {
        active.entity_type.up(id)
    }
    .ok_or_else(|| crate::Error::new("entity data type absent from the pinned registry"))?;
    let mut w = Writer::new();
    w.varint(id);
    w.bytes(r.since(start));
    Ok(w.data)
}
/// A direct instrument (holder 0) before 26.3 has no durability_damage VarInt after its range: sound,
/// use duration, range, then the description. Written this way for 1.21.2 to 26.2 (`Way::Down`); 1.21.1
/// and older take `v1_21_1::write_instrument`.
fn write_instrument_down(bytes: &[u8]) -> Option<Vec<u8>> {
    // Only before 26.3: a 26.3 client reads the durability damage too.
    if !matches!(ids::active(), Some((ids, ids::Way::Down))
        if !ids.quirks.components_before_1_21_2 && ids.quirks.tag_slot_display_is_id)
    {
        return None;
    }
    let mut r = Reader::new(bytes);
    if r.varint().ok()? != 0 {
        return None;
    }
    skip::sound(&mut r).ok()?;
    r.f32().ok()?;
    r.f32().ok()?;
    let durability = r.position();
    r.varint().ok()?;
    let mut w = Writer::new();
    w.bytes(&bytes[..durability]);
    w.bytes(r.rest());
    Some(w.data)
}

/// Whether `damage_resistant` is being written down as a bare `TagKey` string (1.21.2–1.21.11).
fn bare_tag_resistance_down() -> bool {
    matches!(
        ids::active(),
        Some((ids, ids::Way::Down))
            if ids.quirks.either_holders_and_tag_resistance && !ids.quirks.components_before_1_21_2
    )
}

/// Whether an added component can be represented on the wire for the version currently being
/// written. Components the older client lacks (`ids::component < 0`) or whose pinned value has
/// no wire representation in that version (such as a direct-list `damage_resistant` HolderSet
/// for 1.21.2–1.21.11 bare-tag clients) are dropped before the patch count is written rather
/// than emitted verbatim.
pub(crate) fn sendable_added(kind: i32, c: &Component) -> bool {
    if ids::component(kind) < 0 {
        return false;
    }
    if kind == component::DAMAGE_RESISTANT && bare_tag_resistance_down() {
        return matches!(c, Component::Raw(bytes) if write_tag_resistance(bytes).is_ok());
    }
    true
}

/// A pinned damage_resistant naming a tag (a 0, then the tag) as a 1.21.2–1.21.11 client reads it:
/// the bare tag (TagKey.streamCodec). Direct-list holder sets have no bare-tag form and are dropped
/// by [`sendable_added`] before the patch is written.
fn write_tag_resistance(bytes: &[u8]) -> Result<Vec<u8>> {
    let mut r = Reader::new(bytes);
    if r.varint()? != 0 {
        return Err(crate::Error::new("damage resistance is not a tag"));
    }
    let tag = r.string(32767)?;
    if r.remaining() != 0 {
        return Err(crate::Error::new("damage resistance has trailing bytes"));
    }
    let mut w = Writer::new();
    w.string(&tag);
    Ok(w.data)
}

/// A component patch as `DelimitedSlot` writes it (both counts, then each
/// value behind its length), kept from a stack that was read so one nobody
/// edited goes back byte for byte. It is no part of a stack's equality.
#[derive(Clone, Debug, Default)]
pub struct WirePatch(pub Option<Arc<[u8]>>);
impl WirePatch {
    /// Whether a patch in this form sets component `kind`.
    pub fn adds(patch: &[u8], kind: i32) -> bool {
        let mut r = Reader::new(patch);
        let Ok(positive) = r.count(65536) else {
            return false;
        };
        if r.count(65536).is_err() {
            return false;
        }
        (0..positive).any(|_| {
            let Ok(k) = r.varint() else {
                return false;
            };
            let Ok(len) = r.count(r.remaining()) else {
                return false;
            };
            r.bytes(len).is_ok() && k == kind
        })
    }
}
/// The `negative` removed component types of a patch: an older server's component the pinned version
/// lacks ([`ids::dropped_component`]) is left out.
fn read_removed(r: &mut Reader, negative: usize) -> Result<Vec<i32>> {
    let mut removed = r.vec_for(negative)?;
    for _ in 0..negative {
        let raw = r.varint()?;
        if ids::dropped_component(raw).is_none() {
            Reader::grow_charged(&mut removed, negative);
            removed.push(ids::component(raw));
        }
    }
    Ok(removed)
}

/// An added component `raw` (the sender's id) and its value from `r`: its pinned id, the value, and the
/// value's bytes in the pinned layout. An older server's component the pinned version lacks is read past
/// (`None`), and one whose layout changed since that server's version is read in its layout.
pub(crate) fn read_added<'a>(
    raw: i32,
    r: &mut Reader<'a>,
) -> Result<Option<(i32, Component, std::borrow::Cow<'a, [u8]>)>> {
    // Every way a stack holds another passes through here.
    let _nested = Nested::enter()?;
    if let Some(name) = ids::dropped_component(raw) {
        skip_dropped(name, r)?;
        return Ok(None);
    }
    let kind = ids::component(raw);
    match older_layout(kind, r)? {
        Older::Dropped => Ok(None),
        Older::Rewritten(bytes) => {
            // Already in the pinned numbering.
            let _pinned = ids::pinned();
            let component = Component::read(kind, &mut Reader::new(&bytes))?;
            Ok(Some((kind, component, bytes.into())))
        }
        Older::Pinned => {
            let start = r.position();
            let component = Component::read(kind, r)?;
            Ok(Some((kind, component, r.since(start).into())))
        }
    }
}

/// How [`older_layout`] found a component of an older server.
enum Older {
    /// What is left of it reads as the pinned version's.
    Pinned,
    /// Read past: the pinned version can't hold it.
    Dropped,
    /// Read, and written again in the pinned layout.
    Rewritten(Vec<u8>),
}

/// `minecraft:brick` (26.4): an older pot's undecorated side.
const BRICK: i32 = 1166;

/// A newer server's four optional pot sides, rewritten with their items' pinned ids. Kept out of
/// [`older_layout`]: that frame is on every nesting level of a stack, and a debug build reserves room for
/// every local of every arm.
#[inline(never)]
fn pot_templates(r: &mut Reader, w: &mut Writer) -> Result<()> {
    for _ in 0..4 {
        let side = if r.bool()? {
            Some(Template::read(r)?)
        } else {
            None
        };
        w.bool(side.is_some());
        if let Some(side) = side {
            let _pinned = ids::pinned();
            Template::write(&side, w);
        }
    }
    Ok(())
}

/// Reads the start of a component `kind` (a pinned id) whose layout changed since the version of the
/// server whose packet is read on this thread ([`ids::quirks`]).
fn older_layout(kind: i32, r: &mut Reader) -> Result<Older> {
    use component::*;
    let quirks = ids::quirks();
    // An older server's typed entity data and holder sets (below) renumber and drop what the pinned
    // registries lack; the 26.3 bridge, which refuses it, is for the layouts of the rest.
    let renumbered_below = older_than_26_3()
        && matches!(
            kind,
            REPAIRABLE | ENTITY_DATA | BLOCK_ENTITY_DATA | BEES | MOB_VISIBILITY
        );
    if !renumbered_below && let Some(bytes) = v26_3::read(kind, r)? {
        return Ok(Older::Rewritten(bytes));
    }
    Ok(match kind {
        // EitherHolder.streamCodec: ByteBufCodecs.either(the holder, its ResourceKey), a flag set for the
        // holder, which then reads as the pinned one does. A key names an entry of the server's registry
        // that the pinned holder can't point to without its numbering.
        DAMAGE_TYPE
        | INSTRUMENT
        | PROVIDES_TRIM_MATERIAL
        | JUKEBOX_PLAYABLE
        | CHICKEN_VARIANT
        | ZOMBIE_NAUTILUS_VARIANT
            if quirks.either_holders_and_tag_resistance =>
        {
            if r.bool()? {
                Older::Pinned
            } else {
                r.string(32767)?;
                Older::Dropped
            }
        }
        // TagKey.streamCodec: the tag's id. A HolderSet names a tag behind a 0. provides_banner_patterns
        // is a bare tag too until 26.1 (1.21.5 to 1.21.11 clients).
        DAMAGE_RESISTANT | PROVIDES_BANNER_PATTERNS if quirks.either_holders_and_tag_resistance => {
            let tag = r.string(32767)?;
            let mut w = Writer::new();
            w.varint(0);
            w.string(&tag);
            Older::Rewritten(w.data)
        }
        // DamageResistant in the pinned HolderSet layout (26.1 and 26.2; older sends a bare tag, above):
        // its entries are damage types — a synchronised registry, not blocks — and take their pinned
        // synced ids here.
        DAMAGE_RESISTANT if ids::reading_older() => {
            let mut w = Writer::new();
            match r.varint()? {
                0 => {
                    w.varint(0);
                    w.string(&r.string(32767)?);
                }
                first => {
                    let n = usize::try_from(first)
                        .map_err(|_| crate::Error::new("negative holder set size"))?
                        - 1;
                    if n > r.remaining() {
                        return Err(crate::Error::new("holder set past the end"));
                    }
                    w.varint(first);
                    for _ in 0..n {
                        w.varint(ids::synced_up("minecraft:damage_type", r.varint()?));
                    }
                }
            }
            Older::Rewritten(w.data)
        }
        // Repairable: a HolderSet<Item> kept as its bytes and sent on as
        // they are, so its items take their pinned ids here.
        REPAIRABLE if ids::reading_older() => {
            Older::Rewritten(v1_21_5::renumber_item_holder_set(r)?)
        }
        // BlocksAttacks.bypassedBy: a bare tag, not the pinned HolderSet (1.21.5 to 1.21.11). The whole
        // component is read in that layout and written again in the pinned one.
        BLOCKS_ATTACKS if quirks.blocks_attacks_bypass_is_tag => {
            let start = r.position();
            skip::blocks_attacks_tag(r)?;
            Older::Rewritten(skip::blocks_attacks_bypass(r.since(start), true)?)
        }
        // PotDecorations holds items on every side. 26.2 and older sent a list of
        // item ids with brick for none; newer releases send four optional templates.
        // Always rebuild it so nested item ids are normalised while an older server is read.
        POT_DECORATIONS if quirks.pot_decorations_are_items || ids::reading_older() => {
            let mut w = Writer::new();
            if quirks.pot_decorations_are_items {
                let n = r.count(4)?;
                let items = (0..n)
                    .map(|_| r.varint().map(ids::item))
                    .collect::<Result<Vec<_>>>()?;
                for side in 0..4 {
                    match items.get(side).filter(|&&item| item != BRICK) {
                        Some(&item) => {
                            w.bool(true);
                            w.varint(item);
                            w.varint(1);
                            w.varint(0);
                            w.varint(0);
                        }
                        None => w.bool(false),
                    }
                }
            } else {
                pot_templates(r, &mut w)?;
            }
            Older::Rewritten(w.data)
        }
        // Before 1.21.9 these are bare compounds without the type VarInt (`bees_without_entity_type`):
        // read the way a direct client's are, not as a typed value.
        ENTITY_DATA | BLOCK_ENTITY_DATA
            if ids::reading_older() && quirks.bees_without_entity_type =>
        {
            match ids::active() {
                Some((active, _)) => Older::Rewritten(typed_entity_data_up(kind, active, r)?),
                None => Older::Pinned,
            }
        }
        BEES if ids::reading_older() && quirks.bees_without_entity_type => {
            Older::Rewritten(read_untyped_bees(r)?)
        }
        // TypedEntityData (entity_data, block_entity_data): the type id takes its pinned
        // numbering; the bundled compound passes through byte-identical.
        ENTITY_DATA if ids::reading_older() => {
            let ty = ids::entity_type(r.varint()?);
            let start = r.position();
            r.nbt()?;
            if ty < 0 {
                Older::Dropped
            } else {
                let mut w = Writer::new();
                w.varint(ty);
                w.bytes(r.since(start));
                Older::Rewritten(w.data)
            }
        }
        BLOCK_ENTITY_DATA if ids::reading_older() => {
            let ty = ids::block_entity_type(r.varint()?);
            let start = r.position();
            r.nbt()?;
            if ty < 0 {
                Older::Dropped
            } else {
                let mut w = Writer::new();
                w.varint(ty);
                w.bytes(r.since(start));
                Older::Rewritten(w.data)
            }
        }
        // Bees: each occupant's entity type takes its pinned numbering (an occupant with
        // none is left out); its data and tick counts pass through byte-identical.
        BEES if ids::reading_older() => {
            let n = r.count(r.remaining())?;
            let mut entries: Vec<Vec<u8>> = r.vec_for(n)?;
            for _ in 0..n {
                Reader::grow_charged(&mut entries, n);
                let ty = ids::entity_type(r.varint()?);
                let start = r.position();
                r.nbt()?;
                r.varint()?;
                r.varint()?;
                if ty >= 0 {
                    let mut entry = Writer::new();
                    entry.varint(ty);
                    entry.bytes(r.since(start));
                    r.charge(entry.data.len())?;
                    entries.push(entry.data);
                }
            }
            let mut w = Writer::new();
            w.varint(entries.len() as i32);
            for entry in entries {
                w.bytes(&entry);
            }
            Older::Rewritten(w.data)
        }
        // MobVisibility: its entity-type holder set takes pinned ids (types with none drop
        // out); the visibility passes through.
        MOB_VISIBILITY if ids::reading_older() => {
            let mut w = Writer::new();
            match r.varint()? {
                0 => {
                    w.varint(0);
                    w.string(&r.string(32767)?);
                }
                first => {
                    let n = usize::try_from(first)
                        .map_err(|_| crate::Error::new("negative holder set size"))?
                        - 1;
                    if n > r.remaining() {
                        return Err(crate::Error::new("holder set past the end"));
                    }
                    let mut types: Vec<i32> = r.vec_for(n)?;
                    for _ in 0..n {
                        Reader::grow_charged(&mut types, n);
                        let ty = ids::entity_type(r.varint()?);
                        if ty >= 0 {
                            types.push(ty);
                        }
                    }
                    w.varint(types.len() as i32 + 1);
                    for ty in types {
                        w.varint(ty);
                    }
                }
            }
            w.f32(r.f32()?);
            Older::Rewritten(w.data)
        }
        // Adventure predicates and tool rules: their block holder sets are kept as these bytes, so
        // their blocks (and partial matchers' component types) take their pinned ids here
        // (properties and NBT pass through).
        CAN_PLACE_ON | CAN_BREAK
            if ids::reading_older() && !ids::quirks().components_before_1_21_5 =>
        {
            let n = r.count(r.remaining())?;
            let mut w = Writer::new();
            w.varint(n as i32);
            for _ in 0..n {
                rewrite_block_predicate(r, &mut w)?;
            }
            Older::Rewritten(w.data)
        }
        TOOL if ids::reading_older() && !ids::quirks().components_before_1_21_5 => {
            let n = r.count(r.remaining())?;
            let mut w = Writer::new();
            w.varint(n as i32);
            for _ in 0..n {
                renumber_block_holder_set(r, &mut w)?;
                if r.bool()? {
                    w.bool(true);
                    w.f32(r.f32()?);
                } else {
                    w.bool(false);
                }
                if r.bool()? {
                    w.bool(true);
                    w.bool(r.bool()?);
                } else {
                    w.bool(false);
                }
            }
            w.f32(r.f32()?);
            w.varint(r.varint()?);
            w.bool(r.bool()?);
            Older::Rewritten(w.data)
        }
        // A value holding item stacks is kept as its bytes and sent on as they are: written again, its
        // items take their pinned ids and layout.
        USE_REMAINDER | SULFUR_CUBE_CONTENT if ids::reading_older() => {
            let stack = if quirks.stacks_in_components {
                Slot::read(r)?.ok_or_else(|| crate::Error::new("an empty use_remainder"))?
            } else {
                Template::read(r)?
            };
            let mut w = Writer::new();
            let _pinned = ids::pinned();
            Template::write(&stack, &mut w);
            Older::Rewritten(w.data)
        }
        // ItemContainerContents: up to 256 slots, each an optional template (ItemStack.OPTIONAL_STREAM_CODEC
        // before 26.1).
        CONTAINER if ids::reading_older() => {
            let n = r.count(256)?;
            let slots = (0..n)
                .map(|_| {
                    if quirks.stacks_in_components {
                        Slot::read(r)
                    } else if r.bool()? {
                        Template::read(r).map(Some)
                    } else {
                        Ok(None)
                    }
                })
                .collect::<Result<Vec<_>>>()?;
            let mut w = Writer::new();
            let _pinned = ids::pinned();
            w.varint(n as i32);
            for slot in &slots {
                w.bool(slot.is_some());
                if let Some(stack) = slot {
                    Template::write(stack, &mut w);
                }
            }
            Older::Rewritten(w.data)
        }
        _ => Older::Pinned,
    })
}

/// A `HolderSet<Block>` value renumbered to the pinned numbering, written to `w` as it is read: a
/// named tag passes through, a block with no pinned counterpart drops out of the set.
fn renumber_block_holder_set(r: &mut Reader, w: &mut Writer) -> Result<()> {
    match r.varint()? {
        0 => {
            w.varint(0);
            w.string(&r.string(32767)?);
        }
        first => {
            let n = usize::try_from(first)
                .map_err(|_| crate::Error::new("negative holder set size"))?
                - 1;
            if n > r.remaining() {
                return Err(crate::Error::new("holder set past the end"));
            }
            let mut blocks: Vec<i32> = r.vec_for(n)?;
            for _ in 0..n {
                Reader::grow_charged(&mut blocks, n);
                let id = r.varint()?;
                let mapped = match ids::active() {
                    Some((ids, ids::Way::Up)) => ids.block.up(id),
                    _ => Some(id),
                };
                if let Some(block) = mapped {
                    blocks.push(block);
                }
            }
            w.varint(blocks.len() as i32 + 1);
            for block in blocks {
                w.varint(block);
            }
        }
    }
    Ok(())
}

/// One adventure-mode predicate (`BlockPredicate`) rewritten with pinned block ids: the blocks
/// holder set renumbered, properties and NBT copied byte-identical, exact matchers read through
/// `read_added` (a matcher for a component the pinned version dropped is left out), and partial
/// matchers' component-type ids renumbered to the pinned numbering (their NBT payload copied
/// byte-identical; a matcher for a dropped component is left out). Predicate-type ids have no
/// remap table, so they pass through unchanged.
fn rewrite_block_predicate(r: &mut Reader, w: &mut Writer) -> Result<()> {
    if r.bool()? {
        w.bool(true);
        renumber_block_holder_set(r, w)?;
    } else {
        w.bool(false);
    }
    let start = r.position();
    skip::block_properties_and_nbt(r)?;
    w.bytes(r.since(start));
    let n = r.count(r.remaining())?;
    let mut entries: Vec<(i32, Vec<u8>)> = r.vec_for(n)?;
    for _ in 0..n {
        Reader::grow_charged(&mut entries, n);
        // Both guards stay: `read_added`'s frame alone overflows the network
        // stack before the depth limit on deeply nested matchers (CI
        // overflowed at one level per matcher; two levels refuse cleanly).
        let _nested = Nested::enter()?;
        let raw = r.varint()?;
        if let Some((kind, value, _bytes)) = read_added(raw, r)? {
            // Serialize the normalized value: read_added's bytes are the
            // sender's where the pinned layout gained fields (a pre-1.21.6
            // attribute modifier gains its Display.Default here).
            let mut bytes = Writer::new();
            {
                let _pinned = ids::pinned();
                write_value(kind, &value, &mut bytes);
            }
            let bytes = bytes.data;
            r.charge(bytes.len())?;
            entries.push((kind, bytes));
        }
    }
    w.varint(entries.len() as i32);
    for (kind, bytes) in entries {
        w.varint(kind);
        w.bytes(&bytes);
    }
    // Partial matchers: a predicate type (true) or a component type (false), then the
    // predicate as NBT. Component-type ids keep the sender's numbering in pinned Raw
    // bytes and are read back as pinned ids by the hasher, so renumber them like exact
    // matchers (dropping ones the pinned version lacks) while copying the NBT.
    let n = r.count(r.remaining())?;
    let mut partials: Vec<(bool, i32, Vec<u8>)> = r.vec_for(n)?;
    for _ in 0..n {
        Reader::grow_charged(&mut partials, n);
        let is_predicate = r.bool()?;
        let raw = r.varint()?;
        let tag_start = r.position();
        r.nbt()?;
        if is_predicate {
            let bytes = r.since(tag_start).to_vec();
            r.charge(bytes.len())?;
            partials.push((true, raw, bytes));
        } else if ids::dropped_component(raw).is_none() {
            let kind = ids::component(raw);
            if kind >= 0 {
                let bytes = r.since(tag_start).to_vec();
                r.charge(bytes.len())?;
                partials.push((false, kind, bytes));
            }
        }
    }
    w.varint(partials.len() as i32);
    for (is_predicate, kind, bytes) in partials {
        w.bool(is_predicate);
        w.varint(kind);
        w.bytes(&bytes);
    }
    Ok(())
}

/// Reads past the value of `name`, a data component an older server sent that the pinned version lacks
/// ([`ids::dropped_component`]), as that server writes it.
fn skip_dropped(name: &str, r: &mut Reader) -> Result<()> {
    match name {
        // MapItemColor.STREAM_CODEC: ByteBufCodecs.INT.
        "minecraft:map_color" => r.i32().map(drop),
        // SwingAnimation.STREAM_CODEC: SwingAnimationType's id, then the duration, both VAR_INT.
        "minecraft:swing_animation" => {
            r.varint()?;
            r.varint().map(drop)
        }
        _ => Err(crate::Error::new(format!(
            "{name}: a component the pinned version no longer has"
        ))),
    }
}

impl WirePatch {
    /// The components and removals a patch in this form holds, read as
    /// [`DelimitedSlot`] does.
    pub fn decode(patch: &[u8]) -> Result<(Vec<(i32, Component)>, Vec<i32>)> {
        let mut r = Reader::new(patch);
        let positive = r.count(65536)?;
        let negative = r.count(65536)?;
        let mut added = r.vec_for(positive)?;
        for _ in 0..positive {
            let raw = r.varint()?;
            let len = r.count(r.remaining())?;
            if let Some((kind, component, _)) = r.within(len, |r| read_added(raw, r))? {
                Reader::grow_charged(&mut added, positive);
                added.push((kind, component));
            }
        }
        Ok((added, read_removed(&mut r, negative)?))
    }
}
impl PartialEq for WirePatch {
    fn eq(&self, _: &Self) -> bool {
        true
    }
}

/// A non-empty item stack.
#[derive(Clone, Debug)]
pub struct Stack {
    pub item: i32,
    pub count: i32,
    pub added: Vec<(i32, Component)>,
    pub removed: Vec<i32>,
    /// The patch as it was read; [`DelimitedSlot`] writes it in place of
    /// `added` and `removed` when set. Only for a stack nobody has edited.
    pub wire: WirePatch,
}
/// The derive's equality, but `removed` element by element: `Vec`'s is a
/// `memcmp`, which on two empty lists (nearly every stack, compared each tick
/// it is tracked) costs AVX-512 CPUs a suppressed fault each time.
impl PartialEq for Stack {
    fn eq(&self, other: &Self) -> bool {
        let Self {
            item,
            count,
            added,
            removed,
            wire,
        } = self;
        *item == other.item
            && *count == other.count
            && *added == other.added
            && removed.iter().eq(&other.removed)
            && *wire == other.wire
    }
}
impl Stack {
    pub fn new(item: i32, count: i32) -> Self {
        Self {
            item,
            count,
            added: Vec::new(),
            removed: Vec::new(),
            wire: WirePatch::default(),
        }
    }
    pub fn component(&self, kind: i32) -> Option<&Component> {
        self.added.iter().find(|(k, _)| *k == kind).map(|(_, c)| c)
    }
    pub fn damage(&self) -> i32 {
        match self.component(component::DAMAGE) {
            Some(Component::Int(d)) => *d,
            _ => 0,
        }
    }
}
/// ItemStack.OPTIONAL_STREAM_CODEC: `None` is the empty stack (count 0).
pub struct Slot;
impl Codec<Option<Stack>> for Slot {
    fn read(r: &mut Reader) -> Result<Option<Stack>> {
        read_stack(r, false)
    }
    fn write(v: &Option<Stack>, w: &mut Writer) {
        write_slot(v.as_ref(), w);
    }
}
fn write_slot(v: Option<&Stack>, w: &mut Writer) {
    if v1_20_3::writing() {
        v1_20_3::write_stack(v, w);
        return;
    }
    if v1_21_1::writing() {
        v1_21_1::write_stack(v, w);
        return;
    }
    if v1_21_4::writing() {
        v1_21_4::write_stack(v, w);
        return;
    }
    // An item an older client has no stand-in for reaches it as nothing.
    let item = v.map_or(-1, |s| ids::item(s.item));
    let Some(s) = v.filter(|_| item >= 0) else {
        w.varint(0);
        return;
    };
    w.varint(s.count);
    w.varint(item);
    write_patch(s, w);
}

/// A component value as the version being written for reads it. Values kept as their pinned bytes that hold
/// items (a pot's sides, a container's slots, a use remainder) are read again and written with that
/// version's item ids, and a pot's sides as 26.2's item ids when it reads them so
/// ([`ids::Quirks::pot_decorations_are_items`]). Written as they are when nothing is renumbered.
/// Whether a client through 1.21.4 reads a show-in-tooltip Boolean after this component's value (a stack writes it
/// itself). A trade cost's components are written bare, so they add it (true: shown) themselves.
pub(crate) fn has_tooltip_flag(kind: i32) -> bool {
    matches!(ids::active(), Some((ids, ids::Way::Down)) if ids.quirks.components_before_1_21_5)
        && v1_21_4::TOOLTIP_FLAGS.contains(&kind)
}

/// A `PotionContents` tail (custom effects, then the custom name) rewritten for an older
/// client: effects with no counterpart there drop out (their hidden-effect details carry
/// no ids); the name passes through. `None` when the tail does not parse as written.
fn potion_rest_down(rest: &[u8]) -> Option<Vec<u8>> {
    fn details(r: &mut Reader) -> Option<()> {
        let _nested = Nested::enter().ok()?;
        r.varint().ok()?;
        r.varint().ok()?;
        r.bool().ok()?;
        r.bool().ok()?;
        r.bool().ok()?;
        if r.bool().ok()? {
            details(r)?;
        }
        Some(())
    }
    let (down, _) = ids::active()?;
    let mut r = Reader::new(rest);
    let n = r.count(rest.len()).ok()?;
    let mut entries: Vec<Vec<u8>> = r.vec_for(n).ok()?;
    for _ in 0..n {
        Reader::grow_charged(&mut entries, n);
        let effect = r.varint().ok()?;
        let start = r.position();
        details(&mut r)?;
        if let Some(mapped) = down.mob_effect.down(effect) {
            let mut entry = Writer::new();
            entry.varint(mapped);
            entry.bytes(r.since(start));
            r.charge(entry.data.len()).ok()?;
            entries.push(entry.data);
        }
    }
    let start = r.position();
    if r.bool().ok()? {
        r.string(32767).ok()?;
    }
    if r.remaining() != 0 {
        return None;
    }
    let mut w = Writer::new();
    w.varint(entries.len() as i32);
    for entry in entries {
        w.bytes(&entry);
    }
    w.bytes(r.since(start));
    Some(w.data)
}

pub(crate) fn write_value(kind: i32, c: &Component, w: &mut Writer) {
    write_prepared(kind, c, None, w);
}

/// [`write_value`] with a raw value's bytes for the client already worked out ([`raw_bytes`]), so a value is
/// converted once however many places use it.
fn write_prepared(kind: i32, c: &Component, raw: Option<&[u8]>, w: &mut Writer) {
    use component::*;
    let quirks = ids::quirks_written();
    let renumbered = matches!(ids::active(), Some((_, ids::Way::Down)));
    let held = match kind {
        POT_DECORATIONS | USE_REMAINDER | SULFUR_CUBE_CONTENT => true,
        // Before 26.1 these hold ItemStacks, written by another codec.
        CONTAINER => !quirks.stacks_in_components,
        // Before 26.1 a bare tag (see older_layout), without the HolderSet's 0.
        PROVIDES_BANNER_PATTERNS => quirks.either_holders_and_tag_resistance,
        _ => false,
    };
    // These are EitherHolders until 26.1 (the codecs go through EitherHolder.streamCodec in the 1.21.4, 1.21.5,
    // 1.21.8, 1.21.10 and 1.21.11 client jars): a flag set for the holder, which is what the pinned value is.
    // An instrument is a plain holder until 1.21.4 (its InstrumentComponent wrapper is 1.21.5's).
    let either = match kind {
        JUKEBOX_PLAYABLE
        | PROVIDES_TRIM_MATERIAL
        | DAMAGE_TYPE
        | CHICKEN_VARIANT
        | ZOMBIE_NAUTILUS_VARIANT => true,
        INSTRUMENT => !quirks.components_before_1_21_5,
        _ => false,
    };
    if renumbered && either && quirks.either_holders_and_tag_resistance {
        w.bool(true);
    }
    // A direct TrimMaterial is a MaterialAssetGroup for these clients, as the trim component's is
    // (`Component::TrimDirect`): the 26.3 palette form fails their decoder.
    if kind == PROVIDES_TRIM_MATERIAL
        && renumbered
        && quirks.trim_material_asset_group
        && let Component::Raw(bytes) = c
        && let Some(material) = direct_trim_material(bytes)
    {
        w.varint(0);
        material.write_asset_group(w);
        return;
    }
    // Before 1.21.2 a potion has no custom name, which the generic writer below adds (see v1_21_1::write_potion).
    if kind == POTION_CONTENTS && v1_21_1::writing() {
        let mut potion = Writer::new();
        if v1_21_1::write_potion(c, &mut potion).is_ok() {
            w.bytes(&potion.data);
            return;
        }
    }
    if !renumbered || !held {
        return match raw {
            Some(bytes) => w.bytes(bytes),
            None => c.write(kind, w),
        };
    }
    let pinned = {
        let _pinned = ids::pinned();
        let mut b = Writer::new();
        c.write(kind, &mut b);
        b.data
    };
    match value_down(kind, quirks, &pinned) {
        Ok(bytes) => w.bytes(&bytes),
        Err(_) => w.bytes(&pinned),
    }
}

/// The material of a pinned `provides_trim_material` holder that is direct (a 0, the palette id, the description);
/// None for a registry id or anything longer.
fn direct_trim_material(bytes: &[u8]) -> Option<TrimMaterial> {
    let mut r = Reader::new(bytes);
    if r.varint().ok()? != 0 {
        return None;
    }
    let material = TrimMaterial::read(&mut r).ok()?;
    (r.remaining() == 0).then_some(material)
}

/// A stack template as the pinned version wrote it.
fn read_pinned(r: &mut Reader) -> Result<Stack> {
    let _pinned = ids::pinned();
    Template::read(r)
}

/// The pinned bytes of an item-holding component (see [`write_value`]) in the numbering written now.
fn value_down(kind: i32, quirks: ids::Quirks, pinned: &[u8]) -> Result<Vec<u8>> {
    use component::*;
    let mut r = Reader::new(pinned);
    let mut w = Writer::new();
    match kind {
        // Back, left, right, front: each an optional template of one item.
        POT_DECORATIONS => {
            let mut sides = Vec::with_capacity(4);
            for _ in 0..4 {
                sides.push(if r.bool()? {
                    Some(read_pinned(&mut r)?)
                } else {
                    None
                });
            }
            if quirks.pot_decorations_are_items {
                // ByteBufCodecs.registry(ITEM).apply(list(4)): a brick for an undecorated side.
                w.varint(4);
                for side in &sides {
                    w.varint(ids::item(side.as_ref().map_or(BRICK, |s| s.item)));
                }
            } else {
                for side in &sides {
                    w.bool(side.is_some());
                    if let Some(s) = side {
                        Template::write(s, &mut w);
                    }
                }
            }
        }
        CONTAINER => {
            let n = r.count(256)?;
            w.varint(n as i32);
            for _ in 0..n {
                let slot = r.bool()?;
                let stack = if slot {
                    Some(read_pinned(&mut r)?)
                } else {
                    None
                };
                // A stack the older side lacks leaves its slot empty.
                let stack = stack.filter(sendable_template);
                w.bool(stack.is_some());
                if let Some(s) = &stack {
                    Template::write(s, &mut w);
                }
            }
        }
        // Only held (see write_value) before 26.1: the tag's id, without the HolderSet's 0 in front.
        PROVIDES_BANNER_PATTERNS => {
            if r.varint()? != 0 {
                return Err(crate::Error::new("provides_banner_patterns is not a tag"));
            }
            w.string(&r.string(32767)?);
        }
        _ => {
            let stack = read_pinned(&mut r)?;
            if quirks.stacks_in_components {
                Slot::write(&Some(stack), &mut w);
            } else {
                Template::write(&stack, &mut w);
            }
        }
    }
    Ok(w.data)
}

/// A stack's components, without those an older client being written for lacks.
/// A raw component's bytes for the client being written: `Ok(None)` when they
/// go as they are, an error when the value has no form on its side.
/// Whether the version on the other side of the wire (the client written for, the server read from) is
/// older than 26.3.
pub(super) fn older_than_26_3() -> bool {
    matches!(ids::active(), Some((ids, _)) if ids.quirks.tag_slot_display_is_id)
}

/// Whether the client being written for is older than 26.3 (so it also lacks what 26.3 added).
pub(super) fn client_before_26_3() -> bool {
    matches!(ids::active(), Some((ids, ids::Way::Down)) if ids.quirks.tag_slot_display_is_id)
}

fn raw_for_client(kind: i32, bytes: &[u8]) -> Result<Option<Vec<u8>>> {
    if kind == component::CONTAINER
        && matches!(ids::active(), Some((ids, ids::Way::Down)) if ids.quirks.count_first_templates)
    {
        return Ok(write_legacy_container(bytes).ok());
    }
    if kind == component::BEES
        && matches!(ids::active(), Some((ids, ids::Way::Down)) if ids.quirks.bees_without_entity_type)
    {
        // A pre-1.21.5 client also reads the occupants' text as JSON strings: convert first (the
        // pinned type VarInts are still there), then leave those VarInts out.
        let named = with_type_names(kind, bytes);
        let source = named.as_deref().unwrap_or(bytes);
        let converted = match v1_21_5::write(kind, source)? {
            Some(converted) => converted,
            None => source.to_vec(),
        };
        return write_untyped_bees(&converted).map(Some);
    }
    if (kind == component::ENTITY_DATA || kind == component::BLOCK_ENTITY_DATA)
        && matches!(ids::active(), Some((ids, ids::Way::Down)) if ids.quirks.bees_without_entity_type)
    {
        // The type is renumbered (and the pre-1.21.5 text converted) first; before 1.21.9 the
        // client reads no type at all, so a type its registry lacks is no reason to keep it.
        let named = with_type_names(kind, bytes);
        let source = named.as_deref().unwrap_or(bytes);
        return Ok(match v1_21_5::write(kind, source)? {
            Some(converted) => typed_entity_data_down(&converted),
            None => typed_entity_data_down(source),
        });
    }
    if kind == component::DAMAGE_RESISTANT && bare_tag_resistance_down() {
        // A direct-list holder set has no bare-tag form: an error, so it is left out.
        return write_tag_resistance(bytes).map(Some);
    }
    if kind == component::INSTRUMENT
        && let Some(bytes) = write_instrument_down(bytes)
    {
        return Ok(Some(bytes));
    }
    if let Some(bytes) = v1_21_5::write(kind, bytes)? {
        return Ok(Some(bytes));
    }
    v26_3::write(kind, bytes).transpose()
}

/// The bytes raw component `c` goes out as for the client being written (what [`Component::write`] writes for
/// it), `None` for any other component; an error when the value has no form on the client's side.
fn raw_bytes(kind: i32, c: &Component) -> Result<Option<Cow<'_, [u8]>>> {
    let Component::Raw(bytes) = c else {
        return Ok(None);
    };
    Ok(Some(match raw_for_client(kind, bytes)? {
        Some(converted) => Cow::Owned(converted),
        None => Cow::Borrowed(bytes.as_slice()),
    }))
}

/// The added components that can be written for the client, each with its raw bytes ([`raw_bytes`]): the id
/// exists there, and for an older client a raw value converts (one that doesn't is left out of the patch).
/// Each value is converted once and the result written: converting a 1.21.8 container writes its stacks'
/// patches, so converting once per check multiplied the work with every nesting level.
fn prepared(s: &Stack) -> Vec<(i32, &Component, Option<Cow<'_, [u8]>>)> {
    let down = matches!(ids::active(), Some((_, ids::Way::Down)));
    s.added
        .iter()
        .filter(|(kind, _)| ids::component(*kind) >= 0)
        .filter_map(|(kind, c)| match raw_bytes(*kind, c) {
            Ok(raw) => Some((*kind, c, raw)),
            Err(_) if down => None,
            Err(_) => Some((*kind, c, None)),
        })
        .collect()
}

fn write_patch(s: &Stack, w: &mut Writer) {
    let has = |kind: i32| ids::component(kind) >= 0;
    let added = prepared(s);
    w.varint(added.len() as i32);
    w.varint(s.removed.iter().filter(|k| has(**k)).count() as i32);
    for (kind, c, raw) in &added {
        w.varint(ids::component(*kind));
        write_prepared(*kind, c, raw.as_deref(), w);
    }
    for kind in s.removed.iter().filter(|k| has(**k)) {
        w.varint(ids::component(*kind));
    }
}

/// A stack of either optional codec: with `delimited` each component value
/// has a length in front (DataComponentPatch.DELIMITED_STREAM_CODEC). The
/// patch is also kept, in the delimited form, for [`Stack::wire`].
fn read_stack(r: &mut Reader, delimited: bool) -> Result<Option<Stack>> {
    if v1_20_3::reading() {
        return v1_20_3::read_stack(r);
    }
    if v1_21_1::reading() {
        return v1_21_1::read_stack(r);
    }
    if v1_21_4::reading() {
        return v1_21_4::read_stack(r);
    }
    let count = r.varint()?;
    if count <= 0 {
        return Ok(None);
    }
    let item = ids::item(r.varint()?);
    let positive = r.count(65536)?;
    let negative = r.count(65536)?;
    let mut added = r.vec_for(positive)?;
    let mut values = r.vec_for(positive)?;
    for _ in 0..positive {
        let raw = r.varint()?;
        let read = if delimited {
            let len = r.count(r.remaining())?;
            r.within(len, |component_reader| {
                let read = read_added(raw, component_reader)?;
                if read
                    .as_ref()
                    .is_some_and(|(kind, ..)| custom::contains(*kind))
                    && component_reader.remaining() != 0
                {
                    return Err(crate::Error::new("trailing custom component data"));
                }
                Ok(read)
            })?
        } else {
            read_added(raw, r)?
        };
        if let Some((kind, component, value)) = read {
            Reader::grow_charged(&mut values, positive);
            Reader::grow_charged(&mut added, positive);
            values.push(value);
            added.push((kind, component));
        }
    }
    let removed = read_removed(r, negative)?;
    // The wire patch is kept only when it is non-empty and no adapter is
    // renumbering (adapter bytes may still contain older ids; the patch is
    // rebuilt from normalized values): build it, at its exact size, only then.
    let wire = if (!added.is_empty() || !removed.is_empty()) && ids::active().is_none() {
        let capacity = varint_size(added.len() as i32)
            + varint_size(removed.len() as i32)
            + added
                .iter()
                .zip(&values)
                .map(|((kind, _), value)| {
                    varint_size(*kind) + varint_size(value.len() as i32) + value.len()
                })
                .sum::<usize>()
            + removed.iter().map(|kind| varint_size(*kind)).sum::<usize>();
        let mut patch = Writer {
            data: Vec::with_capacity(capacity),
            large_nbt: Vec::new(),
        };
        patch.varint(added.len() as i32);
        patch.varint(removed.len() as i32);
        for ((kind, _), value) in added.iter().zip(&values) {
            patch.varint(*kind);
            patch.byte_array(value);
        }
        removed.iter().for_each(|kind| patch.varint(*kind));
        Some(patch.data.into())
    } else {
        None
    };
    Ok(Some(Stack {
        item,
        count,
        added,
        removed,
        wire: WirePatch(wire),
    }))
}

/// ItemStack.OPTIONAL_UNTRUSTED_STREAM_CODEC (`SetCreativeModeSlot`): as [`Slot`],
/// but every component value goes behind its byte length
/// (DataComponentPatch.DELIMITED_STREAM_CODEC), so a server skips what it can't read.
pub struct DelimitedSlot;
impl Codec<Option<Stack>> for DelimitedSlot {
    fn read(r: &mut Reader) -> Result<Option<Stack>> {
        read_stack(r, true)
    }
    fn write(v: &Option<Stack>, w: &mut Writer) {
        if v1_20_3::writing() {
            v1_20_3::write_stack(v.as_ref(), w);
            return;
        }
        if v1_21_1::writing() {
            v1_21_1::write_stack(v.as_ref(), w);
            return;
        }
        if v1_21_4::writing() {
            v1_21_4::write_stack(v.as_ref(), w);
            return;
        }
        // What the other side lacks (-1) is left out, as `write_slot` does: an item as an empty slot,
        // a component dropped from the patch.
        let item = v.as_ref().map_or(-1, |s| ids::item(s.item));
        let Some(s) = v.as_ref().filter(|_| item >= 0) else {
            w.varint(0);
            return;
        };
        w.varint(s.count);
        w.varint(item);
        // The patch as read holds the pinned version's component ids: written again from the values when
        // they are being renumbered.
        if let Some(patch) = &s.wire.0
            && ids::active().is_none()
        {
            w.bytes(patch);
            return;
        }
        let has = |kind: i32| ids::component(kind) >= 0;
        let added = prepared(s);
        let removed: Vec<_> = s.removed.iter().filter(|k| has(**k)).collect();
        w.varint(added.len() as i32);
        w.varint(removed.len() as i32);
        for (kind, c, raw) in &added {
            w.varint(ids::component(*kind));
            let mut value = Writer::new();
            write_prepared(*kind, c, raw.as_deref(), &mut value);
            w.byte_array(&value.data);
        }
        for kind in removed {
            w.varint(ids::component(*kind));
        }
    }
}

/// ItemStackTemplate.STREAM_CODEC: the item, the count, then the patch.
pub struct Template;
impl Codec<Stack> for Template {
    fn read(r: &mut Reader) -> Result<Stack> {
        if ids::quirks().count_first_templates {
            return read_stack(r, false)?.ok_or_else(|| crate::Error::new("empty item template"));
        }
        let item = ids::item(r.varint()?);
        let count = r.varint()?;
        let positive = r.count(65536)?;
        let negative = r.count(65536)?;
        let mut added = r.vec_for(positive)?;
        for _ in 0..positive {
            let raw = r.varint()?;
            if let Some((kind, component, _)) = read_added(raw, r)? {
                Reader::grow_charged(&mut added, positive);
                added.push((kind, component));
            }
        }
        let removed = read_removed(r, negative)?;
        Ok(Stack {
            item,
            count,
            added,
            removed,
            wire: WirePatch::default(),
        })
    }
    fn write(s: &Stack, w: &mut Writer) {
        if matches!(ids::active(),Some((ids,ids::Way::Down)) if ids.quirks.count_first_templates) {
            write_slot(Some(s), w);
            return;
        }
        w.varint(ids::item(s.item));
        w.varint(s.count);
        write_patch(s, w);
    }
}

/// Whether a template is written for the side it is written for: an item that side lacks has no empty
/// form (a slot has one), so the list or slot holding it leaves the stack out. Where a count comes first
/// (`write_slot`) the empty stack is written as before.
fn sendable_template(s: &Stack) -> bool {
    match ids::active() {
        Some((old, ids::Way::Down)) => old.quirks.count_first_templates || ids::item(s.item) >= 0,
        _ => true,
    }
}

/// HashedStack: what the client believes a slot holds. Component values are
/// sent as hashes ([`Hashed::create`]).
#[derive(Clone, Debug, PartialEq)]
pub struct Hashed {
    pub item: i32,
    pub count: i32,
    pub added: Vec<(i32, i32)>,
    pub removed: Vec<i32>,
}
impl Hashed {
    /// The stack hashed without registry names: only components that hold no
    /// registry id get a hash (see [`Hashed::create`]).
    pub fn of(stack: &Stack) -> Self {
        Self::create(stack, &NoNames)
    }
}
pub struct HashedSlot;
impl Codec<Option<Hashed>> for HashedSlot {
    fn read(r: &mut Reader) -> Result<Option<Hashed>> {
        if !r.bool()? {
            return Ok(None);
        }
        // An older client's own item and component ids, as every other stack reader maps them.
        let item = ids::item(r.varint()?);
        let count = r.varint()?;
        let n = r.count(256)?;
        let added = (0..n)
            .map(|_| Ok((ids::component(r.varint()?), r.i32()?)))
            .collect::<Result<_>>()?;
        let n = r.count(256)?;
        let removed = (0..n)
            .map(|_| r.varint().map(ids::component))
            .collect::<Result<_>>()?;
        Ok(Some(Hashed {
            item,
            count,
            added,
            removed,
        }))
    }
    fn write(v: &Option<Hashed>, w: &mut Writer) {
        // As in `DelimitedSlot::write`: an item the other side lacks as no stack, its components left out.
        let item = v.as_ref().map_or(-1, |h| ids::item(h.item));
        let Some(h) = v.as_ref().filter(|_| item >= 0) else {
            w.bool(false);
            return;
        };
        w.bool(true);
        w.varint(item);
        w.varint(h.count);
        let added: Vec<(i32, i32)> = h
            .added
            .iter()
            .map(|(k, hash)| (ids::component(*k), *hash))
            .filter(|(k, _)| *k >= 0)
            .collect();
        w.varint(added.len() as i32);
        for (k, hash) in added {
            w.varint(k);
            w.i32(hash);
        }
        let removed: Vec<i32> = h
            .removed
            .iter()
            .map(|k| ids::component(*k))
            .filter(|k| *k >= 0)
            .collect();
        w.varint(removed.len() as i32);
        for k in removed {
            w.varint(k);
        }
    }
}

// Generated retained-allocation traversals; regenerate with protocol-retained-gen.
impl crate::retained::OwnedHeap for Nested {
    fn owned_heap_bytes(&self) -> usize {
        let Self = self;
        0usize
    }
}
impl crate::retained::OwnedHeap for WrittenBook {
    fn owned_heap_bytes(&self) -> usize {
        let Self {
            title,
            title_filtered,
            author,
            generation,
            pages,
            pages_filtered,
            resolved,
        } = self;
        0usize
            .saturating_add(crate::retained::OwnedHeap::owned_heap_bytes(title))
            .saturating_add(crate::retained::OwnedHeap::owned_heap_bytes(title_filtered))
            .saturating_add(crate::retained::OwnedHeap::owned_heap_bytes(author))
            .saturating_add(crate::retained::OwnedHeap::owned_heap_bytes(generation))
            .saturating_add(crate::retained::OwnedHeap::owned_heap_bytes(pages))
            .saturating_add(crate::retained::OwnedHeap::owned_heap_bytes(pages_filtered))
            .saturating_add(crate::retained::OwnedHeap::owned_heap_bytes(resolved))
    }
}
impl crate::retained::OwnedHeap for Component {
    fn owned_heap_bytes(&self) -> usize {
        match self {
            Self::Int(field_0) => {
                0usize.saturating_add(crate::retained::OwnedHeap::owned_heap_bytes(field_0))
            }
            Self::Unit => 0usize,
            Self::Bool(field_0) => {
                0usize.saturating_add(crate::retained::OwnedHeap::owned_heap_bytes(field_0))
            }
            Self::Text(field_0) => {
                0usize.saturating_add(crate::retained::OwnedHeap::owned_heap_bytes(field_0))
            }
            Self::Nbt(field_0) => {
                0usize.saturating_add(crate::retained::OwnedHeap::owned_heap_bytes(field_0))
            }
            Self::Ident(field_0) => {
                0usize.saturating_add(crate::retained::OwnedHeap::owned_heap_bytes(field_0))
            }
            Self::Lore(field_0) => {
                0usize.saturating_add(crate::retained::OwnedHeap::owned_heap_bytes(field_0))
            }
            Self::Enchantments(field_0) => {
                0usize.saturating_add(crate::retained::OwnedHeap::owned_heap_bytes(field_0))
            }
            Self::AttackRange(field_0) => {
                0usize.saturating_add(crate::retained::OwnedHeap::owned_heap_bytes(field_0))
            }
            Self::Potion {
                potion,
                color,
                rest,
            } => 0usize
                .saturating_add(crate::retained::OwnedHeap::owned_heap_bytes(potion))
                .saturating_add(crate::retained::OwnedHeap::owned_heap_bytes(color))
                .saturating_add(crate::retained::OwnedHeap::owned_heap_bytes(rest)),
            Self::Profile(field_0) => {
                0usize.saturating_add(crate::retained::OwnedHeap::owned_heap_bytes(field_0))
            }
            Self::CustomModelData {
                floats,
                flags,
                strings,
                colors,
            } => 0usize
                .saturating_add(crate::retained::OwnedHeap::owned_heap_bytes(floats))
                .saturating_add(crate::retained::OwnedHeap::owned_heap_bytes(flags))
                .saturating_add(crate::retained::OwnedHeap::owned_heap_bytes(strings))
                .saturating_add(crate::retained::OwnedHeap::owned_heap_bytes(colors)),
            Self::TooltipDisplay {
                split,
                hide,
                hidden,
            } => 0usize
                .saturating_add(crate::retained::OwnedHeap::owned_heap_bytes(split))
                .saturating_add(crate::retained::OwnedHeap::owned_heap_bytes(hide))
                .saturating_add(crate::retained::OwnedHeap::owned_heap_bytes(hidden)),
            Self::WritableBook { pages, filtered } => 0usize
                .saturating_add(crate::retained::OwnedHeap::owned_heap_bytes(pages))
                .saturating_add(crate::retained::OwnedHeap::owned_heap_bytes(filtered)),
            Self::WrittenBook(field_0) => {
                0usize.saturating_add(crate::retained::OwnedHeap::owned_heap_bytes(field_0))
            }
            Self::Stacks(field_0) => {
                0usize.saturating_add(crate::retained::OwnedHeap::owned_heap_bytes(field_0))
            }
            Self::Fireworks { flight, explosions } => 0usize
                .saturating_add(crate::retained::OwnedHeap::owned_heap_bytes(flight))
                .saturating_add(crate::retained::OwnedHeap::owned_heap_bytes(explosions)),
            Self::FireworkExplosion(field_0) => {
                0usize.saturating_add(crate::retained::OwnedHeap::owned_heap_bytes(field_0))
            }
            Self::LodestoneTracker { target, tracked } => 0usize
                .saturating_add(crate::retained::OwnedHeap::owned_heap_bytes(target))
                .saturating_add(crate::retained::OwnedHeap::owned_heap_bytes(tracked)),
            Self::Trim { material, pattern } => 0usize
                .saturating_add(crate::retained::OwnedHeap::owned_heap_bytes(material))
                .saturating_add(crate::retained::OwnedHeap::owned_heap_bytes(pattern)),
            Self::TrimDirect { material, pattern } => 0usize
                .saturating_add(crate::retained::OwnedHeap::owned_heap_bytes(material))
                .saturating_add(crate::retained::OwnedHeap::owned_heap_bytes(pattern)),
            Self::StewEffects(field_0) => {
                0usize.saturating_add(crate::retained::OwnedHeap::owned_heap_bytes(field_0))
            }
            Self::Instrument(field_0) => {
                0usize.saturating_add(crate::retained::OwnedHeap::owned_heap_bytes(field_0))
            }
            Self::BannerPatterns(field_0) => {
                0usize.saturating_add(crate::retained::OwnedHeap::owned_heap_bytes(field_0))
            }
            Self::PaintingVariant(field_0) => {
                0usize.saturating_add(crate::retained::OwnedHeap::owned_heap_bytes(field_0))
            }
            Self::Raw(field_0) => {
                0usize.saturating_add(crate::retained::OwnedHeap::owned_heap_bytes(field_0))
            }
        }
    }
}
impl crate::retained::OwnedHeap for FireworkExplosion {
    fn owned_heap_bytes(&self) -> usize {
        let Self {
            shape,
            colors,
            fade,
            trail,
            twinkle,
        } = self;
        0usize
            .saturating_add(crate::retained::OwnedHeap::owned_heap_bytes(shape))
            .saturating_add(crate::retained::OwnedHeap::owned_heap_bytes(colors))
            .saturating_add(crate::retained::OwnedHeap::owned_heap_bytes(fade))
            .saturating_add(crate::retained::OwnedHeap::owned_heap_bytes(trail))
            .saturating_add(crate::retained::OwnedHeap::owned_heap_bytes(twinkle))
    }
}
impl crate::retained::OwnedHeap for Profile {
    fn owned_heap_bytes(&self) -> usize {
        let Self {
            name,
            id,
            properties,
            skin,
        } = self;
        0usize
            .saturating_add(crate::retained::OwnedHeap::owned_heap_bytes(name))
            .saturating_add(crate::retained::OwnedHeap::owned_heap_bytes(id))
            .saturating_add(crate::retained::OwnedHeap::owned_heap_bytes(properties))
            .saturating_add(crate::retained::OwnedHeap::owned_heap_bytes(skin))
    }
}
impl crate::retained::OwnedHeap for SkinPatch {
    fn owned_heap_bytes(&self) -> usize {
        let Self {
            body,
            cape,
            elytra,
            slim,
        } = self;
        0usize
            .saturating_add(crate::retained::OwnedHeap::owned_heap_bytes(body))
            .saturating_add(crate::retained::OwnedHeap::owned_heap_bytes(cape))
            .saturating_add(crate::retained::OwnedHeap::owned_heap_bytes(elytra))
            .saturating_add(crate::retained::OwnedHeap::owned_heap_bytes(slim))
    }
}
impl crate::retained::OwnedHeap for WirePatch {
    fn owned_heap_bytes(&self) -> usize {
        let Self(field_0) = self;
        0usize.saturating_add(crate::retained::OwnedHeap::owned_heap_bytes(field_0))
    }
}
impl crate::retained::OwnedHeap for Older {
    fn owned_heap_bytes(&self) -> usize {
        match self {
            Self::Pinned => 0usize,
            Self::Dropped => 0usize,
            Self::Rewritten(field_0) => {
                0usize.saturating_add(crate::retained::OwnedHeap::owned_heap_bytes(field_0))
            }
        }
    }
}
impl crate::retained::OwnedHeap for Stack {
    fn owned_heap_bytes(&self) -> usize {
        let Self {
            item,
            count,
            added,
            removed,
            wire,
        } = self;
        0usize
            .saturating_add(crate::retained::OwnedHeap::owned_heap_bytes(item))
            .saturating_add(crate::retained::OwnedHeap::owned_heap_bytes(count))
            .saturating_add(crate::retained::OwnedHeap::owned_heap_bytes(added))
            .saturating_add(crate::retained::OwnedHeap::owned_heap_bytes(removed))
            .saturating_add(crate::retained::OwnedHeap::owned_heap_bytes(wire))
    }
}
impl crate::retained::OwnedHeap for Slot {
    fn owned_heap_bytes(&self) -> usize {
        let Self = self;
        0usize
    }
}
impl crate::retained::OwnedHeap for DelimitedSlot {
    fn owned_heap_bytes(&self) -> usize {
        let Self = self;
        0usize
    }
}
impl crate::retained::OwnedHeap for Template {
    fn owned_heap_bytes(&self) -> usize {
        let Self = self;
        0usize
    }
}
impl crate::retained::OwnedHeap for Hashed {
    fn owned_heap_bytes(&self) -> usize {
        let Self {
            item,
            count,
            added,
            removed,
        } = self;
        0usize
            .saturating_add(crate::retained::OwnedHeap::owned_heap_bytes(item))
            .saturating_add(crate::retained::OwnedHeap::owned_heap_bytes(count))
            .saturating_add(crate::retained::OwnedHeap::owned_heap_bytes(added))
            .saturating_add(crate::retained::OwnedHeap::owned_heap_bytes(removed))
    }
}
impl crate::retained::OwnedHeap for HashedSlot {
    fn owned_heap_bytes(&self) -> usize {
        let Self = self;
        0usize
    }
}
// End generated retained traversals.

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hashed_stacks_go_to_an_older_side_and_back_in_its_ids() {
        use crate::adapter::{ServerVersion, ids::Way};
        let old = ServerVersion::V1_21_5.ids().unwrap();
        // An item whose id moved since 1.21.5.
        let moved = {
            let _down = ids::renumbering(old, Way::Down);
            (1..2000)
                .find(|&id| ids::item(id) >= 0 && ids::item(id) != id)
                .unwrap()
        };
        let hashed = Some(Hashed {
            item: moved,
            count: 3,
            added: Vec::new(),
            removed: Vec::new(),
        });
        let mut w = Writer::new();
        {
            let _down = ids::renumbering(old, Way::Down);
            HashedSlot::write(&hashed, &mut w);
        }
        let _up = ids::renumbering(old, Way::Up);
        assert_eq!(HashedSlot::read(&mut Reader::new(&w.data)).unwrap(), hashed);
    }

    /// A stack's text (custom name, lore, written-book pages) takes the <=1.21.4 event
    /// spelling when written down, and keeps the pinned spelling for a pinned client.
    #[test]
    fn item_text_takes_the_older_event_spelling_when_written_down() {
        use crate::adapter::{
            ServerVersion,
            ids::{self, Way},
        };
        let click = Tag::compound([
            ("text", Tag::String("x".into())),
            (
                "click_event",
                Tag::compound([
                    ("action", Tag::String("run_command".into())),
                    ("command", Tag::String("/say hi".into())),
                ]),
            ),
        ]);
        let mut stack = Stack::new(1, 1);
        stack.added = vec![
            (component::CUSTOM_NAME, Component::Text(click.clone())),
            (component::LORE, Component::Lore(vec![click.clone()])),
            (
                component::WRITTEN_BOOK_CONTENT,
                Component::WrittenBook(WrittenBook {
                    title: "t".into(),
                    title_filtered: None,
                    author: "a".into(),
                    generation: 0,
                    pages: vec![click],
                    pages_filtered: vec![None],
                    resolved: true,
                }),
            ),
        ];
        let mut wire = Writer::new();
        {
            let _down = ids::renumbering(ServerVersion::V1_21_4.ids().unwrap(), Way::Down);
            Template::write(&stack, &mut wire);
        }
        let written = String::from_utf8_lossy(&wire.data);
        assert!(written.contains("clickEvent"), "{written}");
        assert!(!written.contains("click_event"), "{written}");
        let mut pinned = Writer::new();
        Template::write(&stack, &mut pinned);
        let written = String::from_utf8_lossy(&pinned.data);
        assert!(written.contains("click_event"), "{written}");
    }

    #[test]
    fn an_older_servers_repairable_items_take_pinned_ids_and_back() {
        use crate::adapter::{
            ServerVersion,
            ids::{self, Way},
        };
        let old = ServerVersion::V1_21_11.ids().unwrap();
        // A HolderSet<Item> in 1.21.11 ids: emerald 899 (1036 pinned), stone 1.
        let mut stored = Writer::new();
        stored.varint(3);
        stored.varint(899);
        stored.varint(1);
        let mut stack = Stack::new(1, 1);
        stack
            .added
            .push((component::REPAIRABLE, Component::Raw(stored.data)));
        let mut wire = Writer::new();
        Template::write(&stack, &mut wire);
        let pinned = {
            let _up = ids::renumbering(old, Way::Up);
            Template::read(&mut Reader::new(&wire.data)).unwrap()
        };
        let mut want = Writer::new();
        want.varint(3);
        want.varint(1036);
        want.varint(1);
        assert_eq!(
            pinned.added,
            vec![(component::REPAIRABLE, Component::Raw(want.data))]
        );
        // Back down for the older client, and up again: the same pinned set.
        let mut wire = Writer::new();
        {
            let _down = ids::renumbering(old, Way::Down);
            Template::write(&pinned, &mut wire);
        }
        let _up = ids::renumbering(old, Way::Up);
        let back = Template::read(&mut Reader::new(&wire.data)).unwrap();
        assert_eq!(back.added, pinned.added);
    }

    #[test]
    fn repairable_down_write_keeps_only_direct_counterparts() {
        use crate::adapter::{
            ServerVersion,
            ids::{self, Way},
        };
        let old = ServerVersion::V1_21_11.ids().unwrap();
        // Pinned 278 has no 1.21.11 counterpart (its stand-in is 817, 687 there):
        // written down, it drops out instead of becoming a repair material.
        let mut stored = Writer::new();
        stored.varint(3); // two entries
        stored.varint(278);
        stored.varint(817);
        let mut stack = Stack::new(1, 1);
        stack
            .added
            .push((component::REPAIRABLE, Component::Raw(stored.data)));
        let mut wire = Writer::new();
        {
            let _down = ids::renumbering(old, Way::Down);
            Template::write(&stack, &mut wire);
        }
        let read = Template::read(&mut Reader::new(&wire.data)).unwrap();
        let mut want = Writer::new();
        want.varint(2); // one entry left
        want.varint(687);
        assert_eq!(
            read.added,
            vec![(component::REPAIRABLE, Component::Raw(want.data))]
        );
    }

    #[test]
    fn an_older_servers_damage_resistant_types_take_pinned_ids_and_back() {
        use crate::adapter::{
            ServerVersion,
            ids::{self, Way},
        };
        use std::sync::Arc;
        // Damage types are a synchronised registry: this fake maps pinned 5 to the
        // client's 7, and pinned 999 to its generic stand-in (0) downward, as the
        // real synced maps do.
        struct DamageTypes;
        impl ids::SyncedIds for DamageTypes {
            fn down(&self, registry: &str, id: i32) -> Option<i32> {
                match (registry, id) {
                    ("minecraft:damage_type", 5) => Some(7),
                    ("minecraft:damage_type", 999) => Some(0),
                    _ => Some(id),
                }
            }
            fn up(&self, registry: &str, id: i32) -> i32 {
                match (registry, id) {
                    ("minecraft:damage_type", 7) => 5,
                    _ => id,
                }
            }
        }
        let synced: Arc<dyn ids::SyncedIds> = Arc::new(DamageTypes);
        let old = ServerVersion::V26_2.ids().unwrap();
        // A HolderSet<DamageType> in 26.2 synced ids: type 7 there is pinned 5.
        let mut stored = Writer::new();
        stored.varint(2);
        stored.varint(7);
        let mut stack = Stack::new(1, 1);
        stack
            .added
            .push((component::DAMAGE_RESISTANT, Component::Raw(stored.data)));
        let mut wire = Writer::new();
        Template::write(&stack, &mut wire);
        let pinned = {
            let _up = ids::renumbering(old, Way::Up);
            let _reading = ids::synced_reading(synced.clone());
            Template::read(&mut Reader::new(&wire.data)).unwrap()
        };
        let mut want = Writer::new();
        want.varint(2);
        want.varint(5);
        assert_eq!(
            pinned.added,
            vec![(component::DAMAGE_RESISTANT, Component::Raw(want.data))]
        );
        // Back down for the older client, and up again. A pinned type it lacks (999)
        // becomes its generic stand-in (0) on the way down, as the real synced maps
        // do, instead of dropping out of the set.
        let mut with_missing = pinned.clone();
        with_missing.added[0].1 = {
            let mut set = Writer::new();
            set.varint(3);
            set.varint(5);
            set.varint(999);
            Component::Raw(set.data)
        };
        let mut wire = Writer::new();
        {
            let _down = ids::renumbering(old, Way::Down);
            let _writing = ids::synced(synced.clone());
            Template::write(&with_missing, &mut wire);
        }
        let back = {
            let _up = ids::renumbering(old, Way::Up);
            let _reading = ids::synced_reading(synced.clone());
            Template::read(&mut Reader::new(&wire.data)).unwrap()
        };
        let mut want_back = Writer::new();
        want_back.varint(3);
        want_back.varint(5);
        want_back.varint(0);
        assert_eq!(
            back.added,
            vec![(component::DAMAGE_RESISTANT, Component::Raw(want_back.data))]
        );
        // The tag form passes through both ways unchanged.
        let mut tagged = Stack::new(1, 1);
        let mut tagset = Writer::new();
        tagset.varint(0);
        tagset.string("minecraft:bypasses_armor");
        tagged
            .added
            .push((component::DAMAGE_RESISTANT, Component::Raw(tagset.data)));
        let mut wire = Writer::new();
        Template::write(&tagged, &mut wire);
        let up = {
            let _up = ids::renumbering(old, Way::Up);
            let _reading = ids::synced_reading(synced.clone());
            Template::read(&mut Reader::new(&wire.data)).unwrap()
        };
        assert_eq!(up.added, tagged.added);
        let mut wire = Writer::new();
        {
            let _down = ids::renumbering(old, Way::Down);
            let _writing = ids::synced(synced.clone());
            Template::write(&up, &mut wire);
        }
        let _up = ids::renumbering(old, Way::Up);
        let _reading = ids::synced_reading(synced);
        let back = Template::read(&mut Reader::new(&wire.data)).unwrap();
        assert_eq!(back.added, tagged.added);
    }

    #[test]
    fn potion_custom_effects_written_down_drop_the_pinned_only_effect() {
        use crate::adapter::{
            ServerVersion,
            ids::{self, Way},
        };
        let old = ServerVersion::V1_21_8.ids().unwrap();
        fn details(w: &mut Writer) {
            w.varint(0);
            w.varint(100);
            w.bool(false);
            w.bool(false);
            w.bool(false);
            w.bool(false);
        }
        let mut rest = Writer::new();
        rest.varint(2);
        rest.varint(5);
        details(&mut rest);
        rest.varint(39);
        details(&mut rest);
        rest.bool(false); // no custom name
        let mut stack = Stack::new(1, 1);
        stack.added.push((
            component::POTION_CONTENTS,
            Component::Potion {
                potion: None,
                color: None,
                rest: rest.data,
            },
        ));
        let mut wire = Writer::new();
        {
            let _down = ids::renumbering(old, Way::Down);
            Template::write(&stack, &mut wire);
        }
        let back = {
            let _up = ids::renumbering(old, Way::Up);
            Template::read(&mut Reader::new(&wire.data)).unwrap()
        };
        let mut want_rest = Writer::new();
        want_rest.varint(1);
        want_rest.varint(5);
        details(&mut want_rest);
        want_rest.bool(false);
        assert_eq!(
            back.added,
            vec![(
                component::POTION_CONTENTS,
                Component::Potion {
                    potion: None,
                    color: None,
                    rest: want_rest.data,
                }
            )]
        );
    }

    #[test]
    fn an_older_servers_typed_entity_data_takes_pinned_ids_and_back() {
        use crate::adapter::{
            ServerVersion,
            ids::{self, Way},
        };
        let old = ServerVersion::V1_21_11.ids().unwrap();
        // 1.21.11 wire bytes: block_entity_data kind 58 (62 pinned) over chest (26 there,
        // 25 pinned), entity_data kind 56 (60 pinned) over a zombie (150 there, 154 pinned),
        // bees kind 75 (79 pinned) with a zombie occupant.
        let mut bed = Writer::new();
        bed.varint(26);
        bed.bytes(&[0]);
        let mut ed = Writer::new();
        ed.varint(150);
        ed.bytes(&[0]);
        let mut bees = Writer::new();
        bees.varint(1);
        bees.varint(150);
        bees.bytes(&[0]);
        bees.varint(10);
        bees.varint(20);
        let mut stack = Stack::new(1, 1);
        let mut unknown = Writer::new();
        unknown.varint(99999);
        unknown.bytes(&[0]);
        stack.added = vec![
            (58, Component::Raw(bed.data)),
            (56, Component::Raw(ed.data)),
            (75, Component::Raw(bees.data)),
            // An entity type with no pinned counterpart: the datum drops out whole.
            (56, Component::Raw(unknown.data)),
        ];
        let mut wire = Writer::new();
        Template::write(&stack, &mut wire);
        let pinned = {
            let _up = ids::renumbering(old, Way::Up);
            Template::read(&mut Reader::new(&wire.data)).unwrap()
        };
        let mut want_bed = Writer::new();
        want_bed.varint(25);
        want_bed.bytes(&[0]);
        let mut want_ed = Writer::new();
        want_ed.varint(156);
        want_ed.bytes(&[0]);
        let mut want_bees = Writer::new();
        want_bees.varint(1);
        want_bees.varint(156);
        want_bees.bytes(&[0]);
        want_bees.varint(10);
        want_bees.varint(20);
        assert_eq!(
            pinned.added,
            vec![
                (component::BLOCK_ENTITY_DATA, Component::Raw(want_bed.data)),
                (component::ENTITY_DATA, Component::Raw(want_ed.data)),
                (component::BEES, Component::Raw(want_bees.data)),
            ]
        );
        // Back down for the older client, and up again: the same pinned data.
        let mut wire = Writer::new();
        {
            let _down = ids::renumbering(old, Way::Down);
            Template::write(&pinned, &mut wire);
        }
        let _up = ids::renumbering(old, Way::Up);
        let back = Template::read(&mut Reader::new(&wire.data)).unwrap();
        assert_eq!(back.added, pinned.added);
    }

    #[test]
    fn an_older_servers_predicate_blocks_take_pinned_ids() {
        use crate::adapter::{
            ServerVersion,
            ids::{self, Way},
        };
        let old = ServerVersion::V1_21_11.ids().unwrap();
        // can_place_on with bamboo_planks (23 in 1.21.11, 24 pinned) as its only block.
        let mut place = Writer::new();
        place.varint(1); // one predicate
        place.bool(true);
        place.varint(2);
        place.varint(23);
        place.bool(false); // no properties
        place.bool(false); // no NBT
        place.varint(0); // no exact matchers
        place.varint(0); // no partial matchers
        // tool with one rule over the same block.
        let mut tool = Writer::new();
        tool.varint(1);
        tool.varint(2);
        tool.varint(23);
        tool.bool(false); // no speed
        tool.bool(true);
        tool.bool(true); // correct for drops
        tool.f32(1.0);
        tool.varint(1);
        tool.bool(true);
        let mut stack = Stack::new(1, 1);
        stack
            .added
            .push((component::CAN_PLACE_ON, Component::Raw(place.data.clone())));
        stack
            .added
            .push((component::TOOL, Component::Raw(tool.data)));
        let mut wire = Writer::new();
        Template::write(&stack, &mut wire);
        let _up = ids::renumbering(old, Way::Up);
        let read = Template::read(&mut Reader::new(&wire.data)).unwrap();
        let mut want_place = Writer::new();
        want_place.varint(1);
        want_place.bool(true);
        want_place.varint(2);
        want_place.varint(24);
        want_place.bool(false);
        want_place.bool(false);
        want_place.varint(0);
        want_place.varint(0);
        assert_eq!(
            read.added[0],
            (component::CAN_PLACE_ON, Component::Raw(want_place.data))
        );
        let mut want_tool = Writer::new();
        want_tool.varint(1);
        want_tool.varint(2);
        want_tool.varint(24);
        want_tool.bool(false);
        want_tool.bool(true);
        want_tool.bool(true);
        want_tool.f32(1.0);
        want_tool.varint(1);
        want_tool.bool(true);
        assert_eq!(
            read.added[1],
            (component::TOOL, Component::Raw(want_tool.data))
        );
    }

    #[test]
    fn mob_visibility_holders_take_pinned_entity_ids() {
        use crate::adapter::{
            ServerVersion,
            ids::{self, Way},
        };
        let old = ServerVersion::V26_2.ids().unwrap();
        let _up = ids::renumbering(old, Way::Up);
        // Holder [zombie 151 in 26.2, 156 pinned] + visibility 0.5.
        let mut stored = Writer::new();
        stored.varint(2);
        stored.varint(151);
        stored.f32(0.5);
        let rewritten = match older_layout(
            component::MOB_VISIBILITY,
            &mut Reader::new(&stored.data),
        )
        .unwrap()
        {
            Older::Rewritten(bytes) => bytes,
            _ => panic!("expected a rewrite"),
        };
        let mut want = Writer::new();
        want.varint(2);
        want.varint(156);
        want.f32(0.5);
        assert_eq!(rewritten, want.data);
        // Tag form passes through.
        let mut tagged = Writer::new();
        tagged.varint(0);
        tagged.string("minecraft:bypasses_armor");
        tagged.f32(0.25);
        let rewritten = match older_layout(
            component::MOB_VISIBILITY,
            &mut Reader::new(&tagged.data),
        )
        .unwrap()
        {
            Older::Rewritten(bytes) => bytes,
            _ => panic!("expected a rewrite"),
        };
        assert_eq!(rewritten, tagged.data);
    }

    #[test]
    fn an_older_servers_partial_matchers_take_pinned_component_ids() {
        use crate::adapter::{
            ServerVersion,
            ids::{self, Way},
        };
        let old = ServerVersion::V1_21_11.ids().unwrap();
        // can_place_on with one predicate and three partial matchers: dyed_color
        // (42 in 1.21.11, 48 pinned), a predicate-type entry (0, unchanged), and
        // map_color (43 in 1.21.11, dropped by the pinned version).
        let mut place = Writer::new();
        place.varint(1); // one predicate
        place.bool(false); // no blocks holder set
        place.bool(false); // no properties
        place.bool(false); // no NBT
        place.varint(0); // no exact matchers
        place.varint(3); // three partial matchers
        place.bool(false);
        place.varint(42);
        place.nbt(&Tag::Compound(Default::default()));
        place.bool(true);
        place.varint(0);
        place.nbt(&Tag::Compound(Default::default()));
        place.bool(false);
        place.varint(43);
        place.nbt(&Tag::Compound(Default::default()));
        let mut stack = Stack::new(1, 1);
        stack
            .added
            .push((component::CAN_PLACE_ON, Component::Raw(place.data)));
        let mut wire = Writer::new();
        Template::write(&stack, &mut wire);
        let _up = ids::renumbering(old, Way::Up);
        let read = Template::read(&mut Reader::new(&wire.data)).unwrap();
        let mut want = Writer::new();
        want.varint(1);
        want.bool(false);
        want.bool(false);
        want.bool(false);
        want.varint(0);
        want.varint(2); // the dropped map_color matcher is left out
        want.bool(false);
        want.varint(48);
        want.nbt(&Tag::Compound(Default::default()));
        want.bool(true);
        want.varint(0);
        want.nbt(&Tag::Compound(Default::default()));
        assert_eq!(
            read.added[0],
            (component::CAN_PLACE_ON, Component::Raw(want.data))
        );
    }

    #[test]
    fn stew_effects_written_down_drop_the_pinned_only_effect() {
        use crate::adapter::{
            ServerVersion,
            ids::{self, Way},
        };
        let old = ServerVersion::V1_21_8.ids().unwrap();
        let mut stack = Stack::new(1, 1);
        stack.added.push((
            component::SUSPICIOUS_STEW_EFFECTS,
            Component::StewEffects(vec![(5, 100), (39, 200)]),
        ));
        let mut wire = Writer::new();
        {
            let _down = ids::renumbering(old, Way::Down);
            Template::write(&stack, &mut wire);
        }
        let back = {
            let _up = ids::renumbering(old, Way::Up);
            Template::read(&mut Reader::new(&wire.data)).unwrap()
        };
        assert_eq!(
            back.added,
            vec![(
                component::SUSPICIOUS_STEW_EFFECTS,
                Component::StewEffects(vec![(5, 100)])
            )]
        );
    }

    #[test]
    fn consumable_effects_written_down_drop_the_pinned_only_effect() {
        use crate::adapter::{
            ServerVersion,
            ids::{self, Way},
        };
        let old = ServerVersion::V1_21_8.ids().unwrap();
        fn details(w: &mut Writer) {
            w.varint(0);
            w.varint(100);
            w.bool(false);
            w.bool(false);
            w.bool(false);
            w.bool(false);
        }
        fn apply_effects(w: &mut Writer, effects: &[(i32, i32)]) {
            w.varint(0);
            w.varint(effects.len() as i32);
            for &(effect, _) in effects {
                w.varint(effect);
                details(w);
            }
            w.f32(0.5);
        }
        // Consumable: 1s, eat animation (0), sound holder 1 (id 0), particles on,
        // apply [(5), (39)] at 0.5 and remove {39, 5}.
        let mut consumable = Writer::new();
        consumable.f32(1.0);
        consumable.varint(0);
        consumable.bool(true);
        consumable.varint(1);
        consumable.bool(true);
        consumable.varint(2);
        apply_effects(&mut consumable, &[(5, 0), (39, 0)]);
        consumable.varint(1);
        consumable.varint(3);
        consumable.varint(39);
        consumable.varint(5);
        // Death protection: apply [(39)] at 0.5.
        let mut death = Writer::new();
        death.varint(1);
        apply_effects(&mut death, &[(39, 0)]);
        let mut stack = Stack::new(1, 1);
        stack.added = vec![
            (component::CONSUMABLE, Component::Raw(consumable.data)),
            (component::DEATH_PROTECTION, Component::Raw(death.data)),
        ];
        let mut wire = Writer::new();
        {
            let _down = ids::renumbering(old, Way::Down);
            Template::write(&stack, &mut wire);
        }
        let back = {
            let _up = ids::renumbering(old, Way::Up);
            Template::read(&mut Reader::new(&wire.data)).unwrap()
        };
        let mut want_consumable = Writer::new();
        want_consumable.f32(1.0);
        want_consumable.varint(0);
        want_consumable.bool(true);
        want_consumable.varint(1);
        want_consumable.bool(true);
        want_consumable.varint(2);
        apply_effects(&mut want_consumable, &[(5, 0)]);
        want_consumable.varint(1);
        want_consumable.varint(2);
        want_consumable.varint(5);
        let mut want_death = Writer::new();
        want_death.varint(1);
        apply_effects(&mut want_death, &[]);
        assert_eq!(
            back.added,
            vec![
                (component::CONSUMABLE, Component::Raw(want_consumable.data)),
                (component::DEATH_PROTECTION, Component::Raw(want_death.data)),
            ]
        );
    }

    #[test]
    fn an_older_servers_exact_matchers_read_with_pinned_kinds() {
        use crate::adapter::{
            ServerVersion,
            ids::{self, Way},
        };
        // Exact list: 1.21.11's dyed_color (42 there, 47 pinned) with its i32
        // colour, then custom_data (0 in both) with an empty NBT; the partial
        // list is empty. Read as pinned kinds, 42 would be the varint-shaped
        // additional_trade_cost and the list would desync.
        let mut bytes = vec![2, 42];
        bytes.extend_from_slice(&0x1122_3344i32.to_be_bytes());
        bytes.extend_from_slice(&[0, 0, 0]);
        let _up = ids::renumbering(ServerVersion::V1_21_11.ids().unwrap(), Way::Up);
        let mut r = Reader::new(&bytes);
        skip::component_matchers(&mut r).unwrap();
        assert_eq!(r.remaining(), 0);
    }

    #[test]
    fn an_item_the_older_side_lacks_goes_as_no_stack_not_as_minus_one() {
        use crate::adapter::{ServerVersion, ids::Way};
        let old = ServerVersion::V1_21_5.ids().unwrap();
        let _down = ids::renumbering(old, Way::Down);
        let missing = (1..3000)
            .find(|&id| ids::item(id) < 0)
            .expect("an item 1.21.5 lacks");
        let hashed = Some(Hashed {
            item: missing,
            count: 1,
            added: Vec::new(),
            removed: Vec::new(),
        });
        let mut w = Writer::new();
        HashedSlot::write(&hashed, &mut w);
        assert_eq!(w.data, [0]);
    }

    /// Before 26.3 teleport_randomly has no directional_particles flag: a consumable written for an older
    /// client loses the last byte of that effect (1.21.8 read a float and then a stray bool and kicked).
    #[test]
    fn teleport_randomly_has_no_flag_for_older_clients() {
        use crate::adapter::{ServerVersion, ids::Way};
        // consumeSeconds 1.0, animation EAT, sound present as holder 0, particles, one effect:
        // teleport_randomly 16.0, flag true.
        let pinned: [u8; 15] = [0x3f, 0x80, 0, 0, 1, 1, 1, 1, 1, 3, 0x41, 0x80, 0, 0, 1];
        let written = |version: Option<ServerVersion>| {
            let _down = version.map(|v| ids::renumbering(v.ids().unwrap(), Way::Down));
            let mut w = Writer::new();
            Component::Raw(pinned.to_vec()).write(component::CONSUMABLE, &mut w);
            w.data
        };
        assert_eq!(written(None), pinned);
        let older: [u8; 13] = [0x3f, 0x80, 0, 0, 1, 1, 1, 1, 3, 0x41, 0x80, 0, 0];
        assert_eq!(written(Some(ServerVersion::V1_21_8)), older);
        assert_eq!(written(Some(ServerVersion::V26_2)), older);
    }
    /// A death protection carries the same effect list: written for an older client it loses the teleport flag,
    /// and read from an older client the flag comes back.
    #[test]
    fn a_death_protection_converts_its_teleport_flag_like_a_consumable() {
        use crate::adapter::{ServerVersion, ids::Way};
        // Two effects: teleport_randomly 16.0 with the flag, then clear_all_effects.
        let pinned: [u8; 8] = [2, 3, 0x41, 0x80, 0, 0, 1, 2];
        let older: [u8; 7] = [2, 3, 0x41, 0x80, 0, 0, 2];
        let mut w = Writer::new();
        {
            let _down = ids::renumbering(ServerVersion::V1_21_8.ids().unwrap(), Way::Down);
            Component::Raw(pinned.to_vec()).write(component::DEATH_PROTECTION, &mut w);
        }
        assert_eq!(w.data, older);
        let _up = ids::renumbering(ServerVersion::V1_21_8.ids().unwrap(), Way::Up);
        let mut r = Reader::new(&older);
        let read = Component::read(component::DEATH_PROTECTION, &mut r).unwrap();
        assert_eq!(r.remaining(), 0);
        assert!(matches!(read, Component::Raw(b) if b == pinned));
    }
    /// An older client writes teleport_randomly without the flag: reading its slot adds the flag (true).
    #[test]
    fn teleport_randomly_from_an_older_client_gets_the_flag() {
        use crate::adapter::{ServerVersion, ids::Way};
        let older: [u8; 13] = [0x3f, 0x80, 0, 0, 1, 1, 1, 1, 3, 0x41, 0x80, 0, 0];
        let pinned: [u8; 15] = [0x3f, 0x80, 0, 0, 1, 1, 1, 1, 1, 3, 0x41, 0x80, 0, 0, 1];
        for version in [ServerVersion::V1_21_8, ServerVersion::V26_2] {
            let _up = ids::renumbering(version.ids().unwrap(), Way::Up);
            let mut r = Reader::new(&older);
            let read = Component::read(component::CONSUMABLE, &mut r).unwrap();
            assert_eq!(r.remaining(), 0);
            assert!(matches!(read, Component::Raw(b) if b == pinned));
        }
    }

    #[test]
    fn stacks_the_older_side_lacks_are_left_out_of_a_bundle() {
        use crate::adapter::{ServerVersion, ids::Way};
        let _down = ids::renumbering(ServerVersion::V26_1.ids().unwrap(), Way::Down);
        // Pinned 38 is sulfur, which 26.1 has no id for; pinned 1 is stone, which it has as 1.
        let stacks = Component::Stacks(vec![Stack::new(38, 1), Stack::new(1, 2)]);
        let mut w = Writer::new();
        stacks.write(component::BUNDLE_CONTENTS, &mut w);
        // The count of the stacks left, then stone as an ItemStackTemplate: item, count, no components.
        assert_eq!(w.data, [1, 1, 2, 0, 0]);
    }
    use crate::text::literal;

    fn round<T: PartialEq + std::fmt::Debug, C: Codec<T>>(v: T) {
        let mut w = Writer::new();
        C::write(&v, &mut w);
        let mut r = Reader::new(&w.data);
        assert_eq!(C::read(&mut r).unwrap(), v);
        assert_eq!(r.remaining(), 0);
    }

    /// A stack holding bundles `depth` deep, each the only stack in the one around it.
    fn nested_bundles(depth: usize) -> Vec<u8> {
        // count (or item) 1, item (or count) 1, one added component, none removed: bundle_contents, one stack.
        let level = [1, 1, 1, 0, component::BUNDLE_CONTENTS as u8, 1];
        let mut bytes = level.repeat(depth);
        bytes.extend([1, 1, 0, 0]);
        bytes
    }

    /// The stack network threads get: 2 MiB. The debug builds of Windows and of ARM64 targets have
    /// frames larger than that budget allows for `MAX_NESTING` levels (their release builds fit, as
    /// x86-64 Linux's builds do), so there it gets 4 MiB.
    const NETWORK_STACK: usize =
        if cfg!(all(any(windows, target_arch = "aarch64"), debug_assertions)) {
            4
        } else {
            2
        } << 20;

    /// Runs `f` on a thread with the network threads' stack.
    fn on_network_stack<T: Send + 'static>(f: impl FnOnce() -> T + Send + 'static) -> T {
        std::thread::Builder::new()
            .stack_size(NETWORK_STACK)
            .spawn(f)
            .unwrap()
            .join()
            .unwrap()
    }

    /// Decodes `bytes` as a slot on a thread with the network threads' stack.
    fn read_on_network_stack(bytes: Vec<u8>) -> Result<Option<Stack>> {
        on_network_stack(move || Slot::read(&mut Reader::new(&bytes)))
    }

    #[test]
    fn items_nested_without_end_are_refused_instead_of_overflowing_the_stack() {
        // About 1.2 MB, under the 2 MiB frame cap: without a limit this aborts the process.
        assert!(read_on_network_stack(nested_bundles(200_000)).is_err());
        // A potion whose effect hides an effect that hides another, 200,000 times over.
        let mut potion = vec![1, 1, 1, 0, component::POTION_CONTENTS as u8, 0, 0, 1, 5];
        potion.extend([0, 1, 0, 0, 0, 1].repeat(200_000));
        potion.extend([0, 1, 0, 0, 0, 0, 0]);
        assert!(read_on_network_stack(potion).is_err());
        // A can_break predicate whose exact component matcher holds another can_break, 200,000 deep.
        let mut predicate = vec![1, 1, 1, 0, component::CAN_BREAK as u8];
        predicate.extend([1, 0, 0, 0, 1, component::CAN_BREAK as u8].repeat(200_000));
        predicate.extend([0]);
        assert!(read_on_network_stack(predicate).is_err());
    }

    /// Twenty shulker boxes each holding the next reach a 1.21.8 client in one pass; converting each level's
    /// container once per check (three times) took about 3^20 conversions, a stall for a tiny item.
    #[test]
    fn nested_containers_reach_a_1_21_8_client_without_repeated_conversion() {
        let mut stack = Stack::new(1, 1);
        for _ in 0..20 {
            let mut slots = Writer::new();
            slots.varint(1);
            slots.bool(true);
            Template::write(&stack, &mut slots);
            stack = Stack::new(1, 1);
            stack
                .added
                .push((component::CONTAINER, Component::Raw(slots.data)));
        }
        let (written, depth) = on_network_stack(move || {
            let ids = crate::adapter::ServerVersion::V1_21_8.ids().unwrap();
            let written = {
                let _down = ids::renumbering(ids, ids::Way::Down);
                let mut w = Writer::new();
                Slot::write(&Some(stack), &mut w);
                w.data
            };
            let _up = ids::renumbering(ids, ids::Way::Up);
            let mut r = Reader::new(&written);
            let mut stack = Slot::read(&mut r).unwrap().unwrap();
            assert_eq!(r.remaining(), 0);
            let mut depth = 0;
            while let Some(Component::Raw(slots)) = stack.component(component::CONTAINER) {
                let mut r = Reader::new(slots);
                assert_eq!(r.count(256).unwrap(), 1);
                assert!(r.bool().unwrap());
                let inner = {
                    let _pinned = ids::unrenumbered();
                    Template::read(&mut r).unwrap()
                };
                stack = inner;
                depth += 1;
            }
            (written.len(), depth)
        });
        assert!(written > 0);
        assert_eq!(depth, 20);
    }

    #[test]
    fn deeply_nested_bundles_still_decode() {
        let bytes = nested_bundles(MAX_NESTING as usize);
        let mut stack = read_on_network_stack(bytes.clone()).unwrap().unwrap();
        let mut depth = 0;
        while let Some(Component::Stacks(inner)) = stack.component(component::BUNDLE_CONTENTS) {
            stack = inner[0].clone();
            depth += 1;
        }
        assert_eq!(depth, MAX_NESTING);
        // A refused stack leaves nothing counted behind on its thread.
        on_network_stack(move || {
            assert!(
                Slot::read(&mut Reader::new(&nested_bundles(MAX_NESTING as usize + 1))).is_err()
            );
            assert!(Slot::read(&mut Reader::new(&bytes)).unwrap().is_some());
        });
    }

    #[test]
    fn a_wire_patch_tells_what_it_adds() {
        // Two added components (damage 3, then can_break's bytes as read)
        // and one removed.
        let mut w = Writer::new();
        w.varint(2);
        w.varint(1);
        w.varint(component::DAMAGE);
        w.byte_array(&[3]);
        w.varint(component::CAN_BREAK);
        w.byte_array(&[1, 0, 0, 0, 0, 0]);
        w.varint(component::ENCHANTMENTS);
        assert!(WirePatch::adds(&w.data, component::DAMAGE));
        assert!(WirePatch::adds(&w.data, component::CAN_BREAK));
        assert!(!WirePatch::adds(&w.data, component::ENCHANTMENTS));
        assert!(!WirePatch::adds(&[], component::CAN_BREAK));
    }

    #[test]
    fn potion_contents_round_trip() {
        let mut arrow = Stack::new(7, 3);
        arrow.added.push((
            component::POTION_CONTENTS,
            Component::Potion {
                potion: Some(31),
                color: None,
                rest: Vec::new(),
            },
        ));
        round::<Option<Stack>, Slot>(Some(arrow));
        // A custom colour, one custom effect (speed II for 600 ticks, shown,
        // no hidden effect) and a custom name survive as they came.
        let mut w = Writer::new();
        w.bool(false);
        w.bool(true);
        w.i32(0x00FF_8800);
        w.varint(1);
        for v in [1, 1, 600] {
            w.varint(v);
        }
        for b in [false, true, true, false] {
            w.bool(b);
        }
        w.bool(true);
        w.string("Tea");
        let mut r = Reader::new(&w.data);
        let read = Component::read(component::POTION_CONTENTS, &mut r).unwrap();
        assert_eq!(r.remaining(), 0);
        let Component::Potion {
            potion,
            color,
            rest,
        } = &read
        else {
            panic!("{read:?}");
        };
        assert_eq!((*potion, *color), (None, Some(0x00FF_8800)));
        assert!(!rest.is_empty());
        let mut again = Writer::new();
        read.write(component::POTION_CONTENTS, &mut again);
        assert_eq!(again.data, w.data);
    }

    #[test]
    fn tooltip_style_reads_as_an_identifier() {
        let mut w = Writer::new();
        w.string("sunfall:rare");
        let mut r = Reader::new(&w.data);
        let read = Component::read(component::TOOLTIP_STYLE, &mut r).unwrap();
        assert_eq!(read, Component::Ident("sunfall:rare".into()));
        assert_eq!(r.remaining(), 0);
        let mut again = Writer::new();
        read.write(component::TOOLTIP_STYLE, &mut again);
        assert_eq!(again.data, w.data);
    }

    #[test]
    fn stacks_round_trip() {
        round::<Option<Stack>, Slot>(None);
        round::<Option<Stack>, Slot>(Some(Stack::new(42, 64)));
        let mut sword = Stack::new(900, 1);
        sword.added.push((component::DAMAGE, Component::Int(17)));
        sword.added.push((
            component::CUSTOM_NAME,
            Component::Text(literal("Excalibur")),
        ));
        sword.added.push((
            component::ENCHANTMENTS,
            Component::Enchantments(vec![(5, 3), (12, 1)]),
        ));
        sword
            .added
            .push((component::DYED_COLOR, Component::Int(-6265536)));
        sword.added.push((
            component::LORE,
            Component::Lore(vec![literal("a"), literal("b")]),
        ));
        sword.removed.push(component::REPAIR_COST);
        let mut book = Stack::new(1100, 1);
        book.added.push((
            component::WRITTEN_BOOK_CONTENT,
            Component::WrittenBook(WrittenBook {
                title: "Notes".into(),
                author: "Guest".into(),
                generation: 1,
                pages: vec![literal("one"), literal("two")],
                pages_filtered: vec![None, Some(literal("2"))],
                title_filtered: Some("N".into()),
                resolved: true,
            }),
        ));
        book.added
            .push((component::MAP_POST_PROCESSING, Component::Int(1)));
        round::<Option<Stack>, Slot>(Some(book));
        // OminousBottleAmplifier.STREAM_CODEC: a VarInt.
        let mut bottle = Stack::new(1200, 1);
        bottle
            .added
            .push((component::OMINOUS_BOTTLE_AMPLIFIER, Component::Int(3)));
        let mut w = Writer::new();
        Slot::write(&Some(bottle.clone()), &mut w);
        assert_eq!(
            w.data,
            [
                1,
                0xb0,
                0x09,
                1,
                0,
                component::OMINOUS_BOTTLE_AMPLIFIER as u8,
                3
            ]
        );
        round::<Option<Stack>, Slot>(Some(bottle));
        let mut quill = Stack::new(1099, 1);
        quill.added.push((
            component::WRITABLE_BOOK_CONTENT,
            Component::WritableBook {
                pages: vec!["a".into(), String::new()],
                filtered: vec![None, Some("b".into())],
            },
        ));
        round::<Option<Stack>, Slot>(Some(quill));
        assert_eq!(sword.damage(), 17);
        round::<Option<Stack>, Slot>(Some(sword.clone()));
        round::<Option<Hashed>, HashedSlot>(Some(Hashed::of(&sword)));
        round::<Option<Hashed>, HashedSlot>(None);
    }

    #[test]
    fn fireworks_components_round_trip() {
        let mut rocket = Stack::new(42, 1);
        rocket.added.push((
            component::FIREWORKS,
            Component::Fireworks {
                flight: 3,
                explosions: vec![
                    FireworkExplosion {
                        shape: 4,
                        colors: vec![0xff0000, 0x00ff00],
                        fade: vec![0x0000ff],
                        trail: true,
                        twinkle: false,
                    },
                    FireworkExplosion {
                        shape: 0,
                        colors: vec![],
                        fade: vec![],
                        trail: false,
                        twinkle: true,
                    },
                ],
            },
        ));
        rocket.added.push((
            component::FIREWORK_EXPLOSION,
            Component::FireworkExplosion(FireworkExplosion {
                shape: 2,
                colors: vec![7],
                fade: vec![],
                trail: false,
                twinkle: false,
            }),
        ));
        round::<Option<Stack>, Slot>(Some(rocket));
    }

    #[test]
    fn charged_projectiles_are_item_stack_templates() {
        // A crossbow (id 7) loaded with one arrow (id 9): ChargedProjectiles
        // is a list of ItemStackTemplate, the item before the count.
        let bytes = [
            1,
            7,
            1,
            0,
            component::CHARGED_PROJECTILES as u8,
            1,
            9,
            1,
            0,
            0,
        ];
        let stack = Slot::read(&mut Reader::new(&bytes)).unwrap().unwrap();
        assert_eq!(
            stack.component(component::CHARGED_PROJECTILES),
            Some(&Component::Stacks(vec![Stack::new(9, 1)]))
        );
        let mut w = Writer::new();
        Slot::write(&Some(stack), &mut w);
        assert_eq!(w.data, bytes);
    }

    #[test]
    fn bundle_contents_are_item_stack_templates() {
        // A bundle (id 7) holding 32 of item 9: BundleContents is a list of
        // ItemStackTemplate, as ChargedProjectiles is.
        let bytes = [1, 7, 1, 0, component::BUNDLE_CONTENTS as u8, 1, 9, 32, 0, 0];
        let stack = Slot::read(&mut Reader::new(&bytes)).unwrap().unwrap();
        assert_eq!(
            stack.component(component::BUNDLE_CONTENTS),
            Some(&Component::Stacks(vec![Stack::new(9, 32)]))
        );
        let mut w = Writer::new();
        Slot::write(&Some(stack), &mut w);
        assert_eq!(w.data, bytes);
    }

    #[test]
    fn filtered_book_pages_are_read_and_kept() {
        // A writable book with one page "hi" and its filtered "**".
        let bytes = [
            1,
            7,
            1,
            0,
            component::WRITABLE_BOOK_CONTENT as u8,
            1,
            2,
            b'h',
            b'i',
            1,
            2,
            b'*',
            b'*',
        ];
        let stack = Slot::read(&mut Reader::new(&bytes)).unwrap().unwrap();
        assert_eq!(
            stack.component(component::WRITABLE_BOOK_CONTENT),
            Some(&Component::WritableBook {
                pages: vec!["hi".into()],
                filtered: vec![Some("**".into())],
            })
        );
    }

    #[test]
    fn empty_stack_is_a_zero_count() {
        let mut w = Writer::new();
        Slot::write(&None, &mut w);
        assert_eq!(w.data, [0]);
        let mut w = Writer::new();
        Slot::write(&Some(Stack::new(1, 2)), &mut w);
        assert_eq!(w.data, [2, 1, 0, 0]);
    }

    #[test]
    fn unknown_components_are_errors() {
        // 123 is past DataComponents' last id (cushion/color, 122).
        let bytes = [1, 5, 1, 0, 123];
        assert!(Slot::read(&mut Reader::new(&bytes)).is_err());
    }

    #[test]
    fn attack_range_and_profiles_round_trip() {
        let mut sword = Stack::new(900, 1);
        sword.added.push((
            component::ATTACK_RANGE,
            Component::AttackRange([0.0, 3.0, 0.0, 4.0, 0.1, 1.0]),
        ));
        sword.added.push((
            component::PROFILE,
            Component::Profile(Profile {
                name: Some("Player53470".into()),
                id: Some(0x7a5d_6a1a_30d7_4187_88c5_efe9_1201_8922),
                properties: vec![("textures".into(), "dGV4dHVyZXM=".into(), None)],
                skin: SkinPatch {
                    body: Some("minecraft:entity/player/wide/steve".into()),
                    cape: None,
                    elytra: None,
                    slim: Some(true),
                },
            }),
        ));
        round::<Option<Stack>, Slot>(Some(sword));
    }

    #[test]
    fn a_partial_profile_decodes_from_the_wire() {
        // count 1, item 1, one added component of kind 73 (profile): a partial
        // profile with an empty name, a UUID, one unsigned texture property
        // and an empty skin patch.
        let uuid = [
            0x7a, 0x5d, 0x6a, 0x1a, 0x30, 0xd7, 0x41, 0x87, 0x88, 0xc5, 0xef, 0xe9, 0x12, 0x01,
            0x89, 0x22,
        ];
        let mut bytes = vec![1, 1, 1, 0, component::PROFILE as u8, 0, 1, 0, 1];
        bytes.extend_from_slice(&uuid);
        bytes.extend_from_slice(&[1, 8]);
        bytes.extend_from_slice(b"textures");
        bytes.extend_from_slice(&[1, b'x', 0, 0, 0, 0, 0]);
        let mut r = Reader::new(&bytes);
        let stack = Slot::read(&mut r).unwrap().unwrap();
        assert_eq!(r.remaining(), 0);
        let Some(Component::Profile(profile)) = stack.component(component::PROFILE) else {
            panic!("the profile component did not decode");
        };
        assert_eq!(profile.name.as_deref(), Some(""));
        assert_eq!(profile.id, Some(0x7a5d_6a1a_30d7_4187_88c5_efe9_1201_8922));
        assert_eq!(
            profile.properties,
            [("textures".to_owned(), "x".to_owned(), None)]
        );
    }

    #[test]
    fn direct_trim_decodes_complete_official_inventory_stack_payload() {
        // Slot portion of a vanilla 26.4 ClientboundContainerSetSlotPacket.
        let hex = "01d4080200000a0300046b6565700000011c003b000e6d696e6563726166743a676f6c6408000f496e6c696e65206d6174657269616c000f6d696e6563726166743a636f61737408000e496e6c696e65207061747465726e00";
        let bytes: Vec<u8> = (0..hex.len())
            .step_by(2)
            .map(|i| u8::from_str_radix(&hex[i..i + 2], 16).unwrap())
            .collect();
        let mut reader = Reader::new(&bytes);
        let stack = Slot::read(&mut reader).unwrap();
        assert_eq!(reader.remaining(), 0);
        let component = stack.as_ref().unwrap().component(component::TRIM).unwrap();
        assert_eq!(
            component,
            &Component::TrimDirect {
                material: TrimHolder::Direct(TrimMaterial {
                    palette_id: "minecraft:gold".into(),
                    description: Tag::String("Inline material".into()),
                }),
                pattern: TrimHolder::Direct(TrimPattern {
                    asset_id: "minecraft:coast".into(),
                    description: Tag::String("Inline pattern".into()),
                    decal: false,
                }),
            }
        );
        let mut writer = Writer::new();
        Slot::write(&stack, &mut writer);
        assert_eq!(writer.data, bytes);
        // Existing direct HashOps path is reused unchanged.
        let mut raw = Writer::new();
        component.write(component::TRIM, &mut raw);
        let code = component.code(component::TRIM, &NoNames);
        assert!(code.is_some());
        assert_eq!(
            code,
            Component::Raw(raw.data).code(component::TRIM, &NoNames)
        );
    }

    #[test]
    fn direct_trim_material_before_26_3_is_an_asset_group() {
        // 1.21.6 TrimMaterial.STREAM_CODEC: MaterialAssetGroup (base suffix "gold", then the override map
        // with one entry keyed by minecraft:gold -> "gold_darker"), then the description as network NBT.
        let material = TrimMaterial {
            palette_id: "minecraft:gold".into(),
            description: Tag::String("Inline material".into()),
        };
        let mut writer = Writer::new();
        material.write_asset_group(&mut writer);
        assert_eq!(
            writer.data,
            &b"\x04gold\x01\x0eminecraft:gold\x0bgold_darker\x08\x00\x0fInline material"[..]
        );
    }

    #[test]
    fn a_direct_provides_trim_material_is_an_asset_group_for_1_21_5_to_26_2() {
        use crate::adapter::{ServerVersion, ids::Way};
        let mut pinned = Writer::new();
        pinned.varint(0);
        TrimMaterial {
            palette_id: "minecraft:gold".into(),
            description: Tag::String("Inline material".into()),
        }
        .write(&mut pinned);
        let written = |version: ServerVersion| {
            let mut stack = Stack::new(1035, 1);
            stack.added = vec![(
                component::PROVIDES_TRIM_MATERIAL,
                Component::Raw(pinned.data.clone()),
            )];
            let mut w = Writer::new();
            let _down = ids::renumbering(version.ids().unwrap(), Way::Down);
            Slot::write(&Some(stack), &mut w);
            w.data
        };
        let contains = |bytes: &[u8], needle: &[u8]| {
            bytes.windows(needle.len()).any(|window| window == needle)
        };
        for version in [
            ServerVersion::V1_21_5,
            ServerVersion::V1_21_11,
            ServerVersion::V26_2,
        ] {
            let bytes = written(version);
            assert!(
                contains(
                    &bytes,
                    b"\x00\x04gold\x01\x0eminecraft:gold\x0bgold_darker\x08\x00\x0fInline material"
                ),
                "{version:?}"
            );
            assert!(!contains(
                &bytes,
                b"\x0eminecraft:gold\x08\x00\x0fInline material"
            ));
        }
        // 1.21.4 has no asset group (the quirk is off): the change leaves its bytes as they were, not pinned here.
        assert!(!contains(
            &written(ServerVersion::V1_21_4),
            b"\x04gold\x01\x0eminecraft:gold\x0bgold_darker"
        ));
        // A registry id stays an id.
        assert_eq!(direct_trim_material(&[7]), None);
    }

    #[test]
    fn a_palette_id_without_a_namespace_gets_its_darker_variant() {
        let mut bare = Writer::new();
        TrimMaterial {
            palette_id: "gold".into(),
            description: Tag::String("Inline material".into()),
        }
        .write_asset_group(&mut bare);
        assert_eq!(
            bare.data,
            &b"\x04gold\x01\x0eminecraft:gold\x0bgold_darker\x08\x00\x0fInline material"[..]
        );
    }

    #[test]
    fn direct_trim_material_is_dispatched_through_slot_write_per_version() {
        use crate::adapter::{ServerVersion, ids::Way};
        let written = |version: ServerVersion, palette_id: &str| {
            let mut stack = Stack::new(1035, 1);
            stack.added = vec![(
                component::TRIM,
                Component::TrimDirect {
                    material: TrimHolder::Direct(TrimMaterial {
                        palette_id: palette_id.into(),
                        description: Tag::String("Inline material".into()),
                    }),
                    pattern: TrimHolder::Direct(TrimPattern {
                        asset_id: "minecraft:coast".into(),
                        description: Tag::String("Inline pattern".into()),
                        decal: false,
                    }),
                },
            )];
            let mut w = Writer::new();
            let _down = ids::renumbering(version.ids().unwrap(), Way::Down);
            Slot::write(&Some(stack), &mut w);
            w.data
        };
        let contains = |bytes: &[u8], needle: &[u8]| {
            bytes.windows(needle.len()).any(|window| window == needle)
        };
        // Gold is an asset group through the version-aware writer, not the pinned palette form.
        let gold = written(ServerVersion::V1_21_5, "minecraft:gold");
        assert!(contains(
            &gold,
            b"\x04gold\x01\x0eminecraft:gold\x0bgold_darker"
        ));
        assert!(!contains(
            &gold,
            b"\x0eminecraft:gold\x08\x00\x0fInline material"
        ));
        // Copper has no darker override before 1.21.10, and does from 1.21.10 on.
        let copper_older = written(ServerVersion::V1_21_8, "minecraft:copper");
        assert!(contains(&copper_older, b"\x06copper\x00"));
        assert!(!contains(&copper_older, b"copper_darker"));
        let copper_newer = written(ServerVersion::V1_21_11, "minecraft:copper");
        assert!(contains(
            &copper_newer,
            b"\x06copper\x01\x10minecraft:copper\x0dcopper_darker"
        ));
        // A palette without a darker variant stays an empty override map.
        let resin = written(ServerVersion::V1_21_11, "minecraft:resin");
        assert!(contains(&resin, b"\x05resin\x00"));
        assert!(!contains(&resin, b"resin_darker"));
        // 1.21.4 keeps the pinned palette layout through the component writer.
        let mut palette = Writer::new();
        let _down = ids::renumbering(ServerVersion::V1_21_4.ids().unwrap(), Way::Down);
        Component::TrimDirect {
            material: TrimHolder::Direct(TrimMaterial {
                palette_id: "minecraft:gold".into(),
                description: Tag::String("Inline material".into()),
            }),
            pattern: TrimHolder::Direct(TrimPattern {
                asset_id: "minecraft:coast".into(),
                description: Tag::String("Inline pattern".into()),
                decal: false,
            }),
        }
        .write(component::TRIM, &mut palette);
        assert!(contains(
            &palette.data,
            b"\x00\x0eminecraft:gold\x08\x00\x0fInline material"
        ));
    }

    #[test]
    fn components_read_past_keep_their_bytes() {
        use crate::adapter::{ServerVersion, ids::Way};
        // Vanilla 26.3's encoding (tools/test_item_wire_parity.py) of a chestplate's
        // armour trim (decoded: both holders are references), a banner's patterns
        // (one direct), a pot's sherds and a stew's effects: one server's
        // inventory, recipe book and advancements had them.
        for (hex, kind) in [
            ("01bd0801003a0502", 58),
            ("01890b01004a02200e000b6d696e6563726166743a7801790b", 74),
            ("01880301004c01f60801000001be0c0100000001d30c010000", 76),
            ("01a408010037020f6412a001", 55),
            // A goat horn's instrument by reference (InstrumentComponent's holder).
            ("01bd0801003f02", 63),
        ] {
            let bytes: Vec<u8> = (0..hex.len())
                .step_by(2)
                .map(|i| u8::from_str_radix(&hex[i..i + 2], 16).unwrap())
                .collect();
            let (stack, pinned_kind) = {
                let _up = ids::renumbering(ServerVersion::V26_3.ids().unwrap(), Way::Up);
                let mut r = Reader::new(&bytes);
                let stack = Slot::read(&mut r).unwrap();
                assert_eq!(r.remaining(), 0, "component {kind}");
                (stack, ids::component(kind))
            };
            let expected = |c: &Component| match pinned_kind {
                component::TRIM => {
                    *c == Component::Trim {
                        material: 4,
                        pattern: 1,
                    }
                }
                // night_vision for 100 ticks, poison for the default 160.
                component::SUSPICIOUS_STEW_EFFECTS => {
                    *c == Component::StewEffects(vec![(15, 100), (18, 160)])
                }
                component::INSTRUMENT => *c == Component::Instrument(1),
                _ => matches!(c, Component::Raw(_)),
            };
            assert!(
                stack
                    .as_ref()
                    .and_then(|s| s.component(pinned_kind))
                    .is_some_and(expected)
            );
            let mut w = Writer::new();
            {
                let _down = ids::renumbering(ServerVersion::V26_3.ids().unwrap(), Way::Down);
                Slot::write(&stack, &mut w);
            }
            assert_eq!(w.data, bytes, "component {kind}");
        }
    }

    #[test]
    fn banner_layers_charge_the_packets_budget_not_a_fresh_one() {
        // 100 layers of (pattern reference 1, colour 0).
        let mut w = Writer::new();
        w.varint(100);
        for _ in 0..100 {
            w.varint(1);
            w.varint(0);
        }
        let read = |r: &mut Reader| Component::read(component::BANNER_PATTERNS, r).unwrap();
        let mut fresh = Reader::new(&w.data);
        assert!(
            matches!(read(&mut fresh), Component::BannerPatterns(layers) if layers.len() == 100)
        );
        // With less than the layers' storage left in the packet's budget, the layers are
        // not decoded into a fresh allowance: the component keeps its raw bytes instead.
        let mut spent = Reader::new(&w.data);
        spent.charge(crate::buf::MAX_PACKET_HEAP - 100).unwrap();
        assert!(
            matches!(read(&mut spent), Component::Raw(_)),
            "banner layers decoded past the packet's remaining budget"
        );
    }

    #[test]
    fn negative_holder_ids_and_holder_set_sizes_are_refused() {
        // Vanilla 26.3's ByteBufCodecs.holder looks a nonzero id up with
        // `byIdOrThrow(id - 1)`, and holderSet sizes its list with `new ArrayList(size)`:
        // neither takes a negative value. `1` is a valid value at the same place.
        let slot = |kind: i32, component: &[u8]| {
            // Count 1, item 1, one added component, none removed.
            let mut w = Writer::new();
            for v in [1, 1, 1, 0, kind] {
                w.varint(v);
            }
            w.data.extend_from_slice(component);
            let mut r = Reader::new(&w.data);
            Slot::read(&mut r).map(|stack| (stack, r.remaining()))
        };
        for (value, valid) in [(1, true), (-1, false), (i32::MIN, false)] {
            let mut v = Writer::new();
            v.varint(value);
            // kinetic_weapon: default fields, then a sound holder (`value`) and no hit sound.
            let mut kinetic = vec![10, 0, 0, 0, 0, 0, 0, 0, 0, 0x3f, 0x80, 0, 0, 1];
            kinetic.extend_from_slice(&v.data);
            kinetic.push(0);
            // can_break: one predicate whose blocks are a holder set (`value`, an empty
            // list when 1), with no properties, NBT or component matchers.
            let mut can_break = vec![1, 1];
            can_break.extend_from_slice(&v.data);
            can_break.extend([0, 0, 0, 0]);
            for (kind, bytes) in [(39, kinetic), (component::CAN_BREAK, can_break)] {
                let read = slot(kind, &bytes);
                if valid {
                    assert!(
                        matches!(read, Ok((Some(_), 0))),
                        "component {kind}: {read:?}"
                    );
                } else {
                    assert!(read.is_err(), "component {kind} with {value}: {read:?}");
                }
            }
        }
    }

    #[test]
    fn painting_variants_decode_by_reference() {
        // Holder<PaintingVariant>: a reference (its id plus one) is typed; a
        // direct variant (0, width, height, asset id, no title, no author)
        // is read past. Both encode back to the same bytes.
        let asset = b"minecraft:x";
        let mut direct = vec![
            1u8,
            7,
            1,
            0,
            component::PAINTING_VARIANT as u8,
            0,
            2,
            1,
            asset.len() as u8,
        ];
        direct.extend_from_slice(asset);
        direct.extend_from_slice(&[0, 0]);
        for (bytes, expected) in [
            (
                vec![1u8, 7, 1, 0, component::PAINTING_VARIANT as u8, 5],
                Some(Component::PaintingVariant(4)),
            ),
            (direct, None),
        ] {
            let mut r = Reader::new(&bytes);
            let stack = Slot::read(&mut r).unwrap();
            assert_eq!(r.remaining(), 0);
            let c = stack
                .as_ref()
                .and_then(|s| s.component(component::PAINTING_VARIANT))
                .unwrap();
            match &expected {
                Some(e) => assert_eq!(c, e),
                None => assert!(matches!(c, Component::Raw(_))),
            }
            let mut w = Writer::new();
            Slot::write(&stack, &mut w);
            assert_eq!(w.data, bytes);
        }
    }

    /// Until 26.1 damage_type, instrument (from 1.21.5), provides_trim_material, chicken/variant and
    /// zombie_nautilus/variant are EitherHolders: a flag set for the holder goes before the pinned holder.
    #[test]
    fn either_holder_components_are_written_with_their_flag_for_older_clients() {
        use crate::adapter::{ServerVersion, ids::Way};
        let written = |version: ServerVersion, added: Vec<(i32, Component)>| {
            let mut stack = Stack::new(1035, 1); // minecraft:diamond
            stack.added = added;
            let mut w = Writer::new();
            let _down = ids::renumbering(version.ids().unwrap(), Way::Down);
            Slot::write(&Some(stack), &mut w);
            w.data
        };
        let raw = |v: u8| Component::Raw(vec![v]);
        // diamond is 898 in 1.21.11 (0x82 0x07); damage_type 8 and zombie_nautilus/variant 94.
        assert_eq!(
            written(
                ServerVersion::V1_21_11,
                vec![
                    (component::DAMAGE_TYPE, raw(5)),
                    (component::ZOMBIE_NAUTILUS_VARIANT, raw(4)),
                ]
            ),
            [1, 0x82, 0x07, 2, 0, 8, 1, 5, 94, 1, 4]
        );
        // 1.21.5: diamond 845 (0xcd 0x06); instrument 52, provides_trim_material 53, chicken/variant 86
        assert_eq!(
            written(
                ServerVersion::V1_21_5,
                vec![
                    (component::INSTRUMENT, Component::Instrument(2)),
                    (component::PROVIDES_TRIM_MATERIAL, raw(6)),
                    (component::CHICKEN_VARIANT, raw(7)),
                ]
            ),
            [1, 0xcd, 0x06, 3, 0, 52, 1, 3, 53, 1, 6, 86, 1, 7]
        );
        // 1.21.4's instrument is a plain holder: diamond 836 (0xc4 0x06), instrument 50
        assert_eq!(
            written(
                ServerVersion::V1_21_4,
                vec![(component::INSTRUMENT, Component::Instrument(2))]
            ),
            [1, 0xc4, 0x06, 1, 0, 50, 3]
        );
        // 26.2 reads the pinned holders as they are: diamond 926 (0x9e 0x07), damage_type 8
        assert_eq!(
            written(ServerVersion::V26_2, vec![(component::DAMAGE_TYPE, raw(5))]),
            [1, 0x9e, 0x07, 1, 0, 8, 5]
        );
    }

    #[test]
    fn bees_lose_the_entity_type_before_1_21_9() {
        use crate::adapter::{ServerVersion, ids::Way};
        // Two occupants, each: entity type, an empty compound, ticks in hive, minimum ticks.
        let pinned = Component::Raw(vec![2, 5, 0x0a, 0, 100, 10, 1, 0x0a, 0, 0, 0]);
        let mut w = Writer::new();
        pinned.write(component::BEES, &mut w);
        assert_eq!(w.data, [2, 5, 0x0a, 0, 100, 10, 1, 0x0a, 0, 0, 0]);
        // 1.21.8 holds CustomData: the entity type is not there, it is the compound's `id`.
        let mut w = Writer::new();
        {
            let _down = ids::renumbering(ServerVersion::V1_21_8.ids().unwrap(), Way::Down);
            pinned.write(component::BEES, &mut w);
        }
        let mut r = Reader::new(&w.data);
        assert_eq!(r.count(65536).unwrap(), 2);
        for (name, ticks) in [("armor_stand", (100, 10)), ("acacia_chest_boat", (0, 0))] {
            let occupant = r.nbt().unwrap();
            assert_eq!(
                occupant.get("id"),
                Some(&Tag::String(format!("minecraft:{name}").as_str().into()))
            );
            assert_eq!((r.varint().unwrap(), r.varint().unwrap()), ticks);
        }
        assert_eq!(r.remaining(), 0);
        // 1.21.10 holds TypedEntityData: the type stays.
        let mut w = Writer::new();
        {
            let _down = ids::renumbering(ServerVersion::V1_21_10.ids().unwrap(), Way::Down);
            pinned.write(component::BEES, &mut w);
        }
        assert_eq!(w.data, [2, 5, 0x0a, 0, 100, 10, 1, 0x0a, 0, 0, 0]);
    }

    /// A client before 1.21.9 writes bees without the entity type: reading its creative slot puts a bee's type back.
    #[test]
    fn bees_from_a_client_before_1_21_9_get_the_bee_type() {
        use crate::adapter::{ServerVersion, ids::Way};
        let older = [2, 0x0a, 0, 100, 10, 0x0a, 0, 0, 0];
        let read = |version: ServerVersion| {
            let _up = ids::renumbering(version.ids().unwrap(), Way::Up);
            Component::read(component::BEES, &mut Reader::new(&older)).unwrap()
        };
        // Pinned bee is 11; the two compounds, ticks in hive and minimum ticks stay.
        let expected = vec![2, 11, 0x0a, 0, 100, 10, 11, 0x0a, 0, 0, 0];
        assert!(matches!(read(ServerVersion::V1_21_8), Component::Raw(b) if b == expected));
        assert!(matches!(read(ServerVersion::V1_20_6), Component::Raw(b) if b == expected));
    }

    #[test]
    fn entity_data_and_block_entity_data_follow_the_older_layout() {
        use crate::adapter::{ServerVersion, ids::Way};
        // The pinned pig and an empty compound; 1.21.10 numbers the pig differently.
        let pig = crate::adapter::pinned_ids::entity_type::PIG as u8;
        let pig_1_21_10 = {
            let _down = ids::renumbering(ServerVersion::V1_21_10.ids().unwrap(), Way::Down);
            ids::entity_type(i32::from(pig)) as u8
        };
        let pinned = Component::Raw(vec![pig, 0x0a, 0]);
        let mut w = Writer::new();
        pinned.write(component::ENTITY_DATA, &mut w);
        assert_eq!(w.data, [pig, 0x0a, 0]);
        // 1.21.8 holds CustomData: the type id is not there, it is the compound's `id`.
        let mut w = Writer::new();
        {
            let _down = ids::renumbering(ServerVersion::V1_21_8.ids().unwrap(), Way::Down);
            pinned.write(component::ENTITY_DATA, &mut w);
        }
        let tag = Reader::new(&w.data).nbt().unwrap();
        assert_eq!(tag.get("id"), Some(&Tag::String("minecraft:pig".into())));
        // A compound that names its own `id` keeps it, and a block entity's type is named from its own registry.
        let mut named = Writer::new();
        named.varint(i32::from(pig));
        named.nbt(&Tag::compound([(
            "id",
            Tag::String("minecraft:cow".into()),
        )]));
        let mut w = Writer::new();
        {
            let _down = ids::renumbering(ServerVersion::V1_21_8.ids().unwrap(), Way::Down);
            Component::Raw(named.data).write(component::ENTITY_DATA, &mut w);
        }
        let tag = Reader::new(&w.data).nbt().unwrap();
        assert_eq!(tag.get("id"), Some(&Tag::String("minecraft:cow".into())));
        let mut w = Writer::new();
        {
            let _down = ids::renumbering(ServerVersion::V1_21_8.ids().unwrap(), Way::Down);
            Component::Raw(vec![0x21, 0x0a, 0]).write(component::BLOCK_ENTITY_DATA, &mut w);
        }
        let tag = Reader::new(&w.data).nbt().unwrap();
        assert_eq!(
            tag.get("id"),
            Some(&Tag::String("minecraft:beehive".into()))
        );
        // 1.21.10 holds TypedEntityData: the pig has its own id there.
        let mut w = Writer::new();
        {
            let _down = ids::renumbering(ServerVersion::V1_21_10.ids().unwrap(), Way::Down);
            pinned.write(component::ENTITY_DATA, &mut w);
        }
        assert_eq!(w.data, [pig_1_21_10, 0x0a, 0]);
        // A beehive is block entity type 33 in 26.3 and 34 in 1.21.10.
        let hive = Component::Raw(vec![0x21, 0x0a, 0]);
        let mut w = Writer::new();
        {
            let _down = ids::renumbering(ServerVersion::V1_21_10.ids().unwrap(), Way::Down);
            hive.write(component::BLOCK_ENTITY_DATA, &mut w);
        }
        assert_eq!(w.data, [0x22, 0x0a, 0]);
        // Entity type 33 (a cushion) is not in 1.21.10: the value is kept as it is.
        let cushion = Component::Raw(vec![0x21, 0x0a, 0]);
        let mut w = Writer::new();
        {
            let _down = ids::renumbering(ServerVersion::V1_21_10.ids().unwrap(), Way::Down);
            cushion.write(component::ENTITY_DATA, &mut w);
        }
        assert_eq!(w.data, [0x21, 0x0a, 0]);
    }

    /// The slot path (`older_layout`) reads a pre-1.21.9 client's bare entity data and bees as bare compounds too,
    /// not as a type VarInt followed by one: the bee gets its type back, a bare entity data is refused.
    #[test]
    fn older_layout_reads_bare_compounds_before_1_21_9() {
        use crate::adapter::{ServerVersion, ids::Way};
        let _up = ids::renumbering(ServerVersion::V1_21_8.ids().unwrap(), Way::Up);
        let bees = [1, 0x0a, 0, 100, 10];
        let Ok(Older::Rewritten(bytes)) = older_layout(component::BEES, &mut Reader::new(&bees))
        else {
            panic!("bare bees are rewritten");
        };
        let bee = crate::adapter::pinned_ids::entity_type::BEE as u8;
        assert_eq!(bytes, [1, bee, 0x0a, 0, 100, 10]);
        assert!(older_layout(component::ENTITY_DATA, &mut Reader::new(&[0x0a, 0])).is_err());
    }

    /// The way back: a 1.21.10 client's pig (97) and beehive (34) are the pinned 101 and 33, once, not twice.
    /// A client before 1.21.9 sends a bare compound, which is refused instead of read as a type id.
    #[test]
    fn entity_data_and_block_entity_data_from_a_client_are_renumbered_once() {
        use crate::adapter::{ServerVersion, ids::Way};
        let pig = crate::adapter::pinned_ids::entity_type::PIG as u8;
        let pig_1_21_10 = {
            let _down = ids::renumbering(ServerVersion::V1_21_10.ids().unwrap(), Way::Down);
            ids::entity_type(i32::from(pig)) as u8
        };
        let read = |version: ServerVersion, kind: i32, bytes: &[u8]| {
            let _up = ids::renumbering(version.ids().unwrap(), Way::Up);
            Component::read(kind, &mut Reader::new(bytes))
        };
        assert!(matches!(
            read(ServerVersion::V1_21_10, component::ENTITY_DATA, &[pig_1_21_10, 0x0a, 0]),
            Ok(Component::Raw(b)) if b == [pig, 0x0a, 0]
        ));
        assert!(matches!(
            read(ServerVersion::V1_21_10, component::BLOCK_ENTITY_DATA, &[0x22, 0x0a, 0]),
            Ok(Component::Raw(b)) if b == [0x21, 0x0a, 0]
        ));
        assert!(read(ServerVersion::V1_21_8, component::ENTITY_DATA, &[0x0a, 0]).is_err());
    }

    /// The pinned damage_resistant is a holder set: a 0, then the tag. A 1.21.11 client reads the bare tag.
    #[test]
    fn damage_resistant_tags_are_bare_for_1_21_11() {
        use crate::adapter::{ServerVersion, ids::Way};
        let _down = ids::renumbering(ServerVersion::V1_21_11.ids().unwrap(), Way::Down);
        let mut pinned: Vec<u8> = vec![0, 17];
        pinned.extend(b"minecraft:is_fire");
        // Pinned 1035 is diamond (898 = 0x82 0x07) in 1.21.11.
        let mut diamond = Stack::new(1035, 1);
        diamond.added = vec![(component::DAMAGE_RESISTANT, Component::Raw(pinned))];
        let mut w = Writer::new();
        Slot::write(&Some(diamond), &mut w);
        let resistant_id = ids::component(component::DAMAGE_RESISTANT) as u8;
        let mut bare = vec![1, 0x82, 0x07, 1, 0, resistant_id, 17];
        bare.extend(b"minecraft:is_fire");
        assert_eq!(w.data, bare);
    }

    /// For 1.21.2–1.21.11 bare-tag clients, tag-form `damage_resistant` strips the HolderSet 0
    /// and round-trips, while direct-list HolderSets (and trailing-byte values) are dropped from
    /// Slot, DelimitedSlot, Template, and merchant costs instead of emitting malformed bytes.
    #[test]
    fn damage_resistant_down_roundtrips_tags_and_drops_direct_holder_sets_before_26_1() {
        use crate::adapter::{ServerVersion, ids::Way};
        use crate::packets::play::{NetCost, NetOffer, Offers};

        let mut pinned_tag: Vec<u8> = vec![0, 17];
        pinned_tag.extend(b"minecraft:is_fire");
        let mut trailing_tag = pinned_tag.clone();
        trailing_tag.push(0x01);

        // Tag-form round-trips through Slot and DelimitedSlot across the whole 1.21.2–1.21.11 range.
        for version in [
            ServerVersion::V1_21_11,
            ServerVersion::V1_21_5,
            ServerVersion::V1_21_4,
            ServerVersion::V1_21_3,
        ] {
            let old = version.ids().unwrap();
            let mut stack = Stack::new(1, 1);
            stack.added = vec![
                (
                    component::DAMAGE_RESISTANT,
                    Component::Raw(pinned_tag.clone()),
                ),
                (component::DAMAGE, Component::Int(7)),
            ];
            let mut slot_wire = Writer::new();
            let mut delimited_wire = Writer::new();
            let resistant_id = {
                let _down = ids::renumbering(old, Way::Down);
                Slot::write(&Some(stack.clone()), &mut slot_wire);
                DelimitedSlot::write(&Some(stack.clone()), &mut delimited_wire);
                ids::component(component::DAMAGE_RESISTANT) as u8
            };
            // Exact bare tag bytes (no leading HolderSet 0) right after the component kind id.
            let mut expected_prefix = vec![1, 1, 2, 0, resistant_id, 17];
            expected_prefix.extend(b"minecraft:is_fire");
            assert!(
                slot_wire.data.starts_with(&expected_prefix),
                "{version:?}: slot wire did not write bare tag"
            );
            {
                let _up = ids::renumbering(old, Way::Up);
                let mut r = Reader::new(&slot_wire.data);
                let back = Slot::read(&mut r).unwrap().unwrap();
                assert_eq!(r.remaining(), 0, "{version:?}: slot trailing bytes");
                assert_eq!(back.added, stack.added, "{version:?}: slot round-trip");

                let mut r = Reader::new(&delimited_wire.data);
                let back = DelimitedSlot::read(&mut r).unwrap().unwrap();
                assert_eq!(r.remaining(), 0, "{version:?}: delimited trailing bytes");
                assert_eq!(back.added, stack.added, "{version:?}: delimited round-trip");
            }
        }

        // Direct-list HolderSets (e.g. [2, 5] for one damage type, [1] for empty direct set)
        // and malformed trailing bytes are dropped so sibling components stay synchronized.
        for bad in [vec![2, 5], vec![1], trailing_tag] {
            for version in [
                ServerVersion::V1_21_11,
                ServerVersion::V1_21_5,
                ServerVersion::V1_21_4,
                ServerVersion::V1_21_3,
            ] {
                let old = version.ids().unwrap();
                let mut stack = Stack::new(1, 1);
                stack.added = vec![
                    (component::DAMAGE_RESISTANT, Component::Raw(bad.clone())),
                    (component::DAMAGE, Component::Int(7)),
                ];
                let expected_added = vec![(component::DAMAGE, Component::Int(7))];

                let mut slot_wire = Writer::new();
                let mut delimited_wire = Writer::new();
                let mut template_wire = Writer::new();
                {
                    let _down = ids::renumbering(old, Way::Down);
                    Slot::write(&Some(stack.clone()), &mut slot_wire);
                    DelimitedSlot::write(&Some(stack.clone()), &mut delimited_wire);
                    Template::write(&stack, &mut template_wire);
                }
                let _up = ids::renumbering(old, Way::Up);
                let mut r = Reader::new(&slot_wire.data);
                let back = Slot::read(&mut r).unwrap().unwrap();
                assert_eq!(r.remaining(), 0, "{version:?} bad={bad:?}: slot desync");
                assert_eq!(back.added, expected_added);

                let mut r = Reader::new(&delimited_wire.data);
                let back = DelimitedSlot::read(&mut r).unwrap().unwrap();
                assert_eq!(
                    r.remaining(),
                    0,
                    "{version:?} bad={bad:?}: delimited desync"
                );
                assert_eq!(back.added, expected_added);

                let mut r = Reader::new(&template_wire.data);
                let back = Template::read(&mut r).unwrap();
                assert_eq!(r.remaining(), 0, "{version:?} bad={bad:?}: template desync");
                assert_eq!(back.added, expected_added);
            }
        }

        // Merchant trade costs follow the same bare-tag / direct-set-drop rules.
        let v1_21_11 = ServerVersion::V1_21_11.ids().unwrap();
        let offer = NetOffer {
            cost_a: NetCost {
                item: 1,
                count: 1,
                components: vec![
                    (component::DAMAGE_RESISTANT, Component::Raw(vec![2, 5])),
                    (component::DAMAGE, Component::Int(3)),
                ],
            },
            result: Stack::new(1, 1),
            cost_b: Some(NetCost {
                item: 1,
                count: 1,
                components: vec![(
                    component::DAMAGE_RESISTANT,
                    Component::Raw(pinned_tag.clone()),
                )],
            }),
            out_of_stock: false,
            uses: 0,
            max_uses: 10,
            xp: 1,
            special_price: 0,
            price_multiplier: 0.0,
            demand: 0,
        };
        let mut offers_wire = Writer::new();
        let offers = vec![offer];
        {
            let _down = ids::renumbering(v1_21_11, Way::Down);
            Offers::write(&offers, &mut offers_wire);
        }
        {
            let _up = ids::renumbering(v1_21_11, Way::Up);
            let mut r = Reader::new(&offers_wire.data);
            let offers = Offers::read(&mut r).unwrap();
            assert_eq!(r.remaining(), 0);
            assert_eq!(
                offers[0].cost_a.components,
                vec![(component::DAMAGE, Component::Int(3))]
            );
            assert_eq!(
                offers[0].cost_b.as_ref().unwrap().components,
                vec![(component::DAMAGE_RESISTANT, Component::Raw(pinned_tag))]
            );
        }

        // 26.2 and pinned 26.3 keep direct-list HolderSets intact.
        let mut direct_stack = Stack::new(1, 1);
        direct_stack.added = vec![(component::DAMAGE_RESISTANT, Component::Raw(vec![2, 5]))];
        for ids_opt in [None, ServerVersion::V26_2.ids()] {
            let mut w = Writer::new();
            {
                let _down = ids_opt.map(|old| ids::renumbering(old, Way::Down));
                Slot::write(&Some(direct_stack.clone()), &mut w);
            }
            let _up = ids_opt.map(|old| ids::renumbering(old, Way::Up));
            let mut r = Reader::new(&w.data);
            let back = Slot::read(&mut r).unwrap().unwrap();
            assert_eq!(r.remaining(), 0);
            assert_eq!(back.added, direct_stack.added);
        }
    }

    /// A direct instrument's durability_damage VarInt is 26.3's alone: an older side gets the bytes without it.
    #[test]
    fn a_direct_instrument_has_no_durability_before_26_3() {
        use crate::adapter::{ServerVersion, ids::Way};
        // Holder 0, sound "minecraft:x" with no fixed range, use duration 1.0, range 16.0, durability 2
        // (26.3 only), an empty description.
        let sound = b"minecraft:x";
        let mut pinned = vec![0, 0, sound.len() as u8];
        pinned.extend_from_slice(sound);
        let mut old = pinned.clone();
        pinned.extend_from_slice(&[0, 0x3f, 0x80, 0, 0, 0x41, 0x80, 0, 0, 2, 8, 0, 0]);
        old.extend_from_slice(&[0, 0x3f, 0x80, 0, 0, 0x41, 0x80, 0, 0, 8, 0, 0]);
        let raw = Component::Raw(pinned.clone());
        let mut w = Writer::new();
        {
            let _down = ids::renumbering(ServerVersion::V26_2.ids().unwrap(), Way::Down);
            raw.write(component::INSTRUMENT, &mut w);
        }
        assert_eq!(w.data, old);
        // The pinned side keeps its bytes.
        let mut w = Writer::new();
        raw.write(component::INSTRUMENT, &mut w);
        assert_eq!(w.data, pinned);
    }

    /// Until 26.1 provides_banner_patterns is a bare TagKey, not a HolderSet with a 0 in front: a 1.21.5
    /// client read the HolderSet form as a tag id. Diamond 845 (0xcd 0x06), the tag as raw id 56.
    #[test]
    fn banner_pattern_tags_are_bare_for_1_21_5() {
        use crate::adapter::{ServerVersion, ids::Way};
        let version = ServerVersion::V1_21_5;
        let tag = vec![0, 3, b'a', b':', b'b'];
        let mut stack = Stack::new(1035, 1);
        stack.added = vec![(
            component::PROVIDES_BANNER_PATTERNS,
            Component::Raw(tag.clone()),
        )];
        let mut w = Writer::new();
        {
            let _down = ids::renumbering(version.ids().unwrap(), Way::Down);
            Slot::write(&Some(stack), &mut w);
        }
        assert_eq!(w.data, [1, 0xcd, 0x06, 1, 0, 56, 3, b'a', b':', b'b']);
        let _up = ids::renumbering(version.ids().unwrap(), Way::Up);
        let read = Slot::read(&mut Reader::new(&w.data)).unwrap().unwrap();
        assert_eq!(
            read.component(component::PROVIDES_BANNER_PATTERNS),
            Some(&Component::Raw(tag))
        );
    }

    /// Until 26.1 every stack nested in a component is ItemStack.STREAM_CODEC, the count before the item
    /// (a 1.21.11 client threw "Invalid tag id" on bundle_contents and container written item-first).
    #[test]
    fn stacks_nested_in_components_are_count_first_for_1_21_11() {
        use crate::adapter::{ServerVersion, ids::Way};
        let version = ServerVersion::V1_21_11;
        let _down = ids::renumbering(version.ids().unwrap(), Way::Down);
        // Pinned 1035 is diamond (898 = 0x82 0x07) in 1.21.11.
        let inner = Stack::new(1035, 32);
        let mut bundle = Stack::new(1035, 1);
        bundle.added = vec![(
            component::BUNDLE_CONTENTS,
            Component::Stacks(vec![inner.clone()]),
        )];
        let mut w = Writer::new();
        Slot::write(&Some(bundle), &mut w);
        let bundle_id = ids::component(component::BUNDLE_CONTENTS) as u8;
        assert_eq!(
            w.data,
            [1, 0x82, 0x07, 1, 0, bundle_id, 1, 32, 0x82, 0x07, 0, 0]
        );
        // A container: a count, then each slot an optional stack (0 for none).
        let mut chest = Stack::new(1035, 1);
        chest.added = vec![(
            component::CONTAINER,
            Component::Raw({
                let mut raw = Writer::new();
                let _pinned = ids::unrenumbered();
                raw.varint(2);
                raw.bool(false);
                raw.bool(true);
                Template::write(&inner, &mut raw);
                raw.data
            }),
        )];
        let mut w = Writer::new();
        Slot::write(&Some(chest), &mut w);
        let container_id = ids::component(component::CONTAINER) as u8;
        assert_eq!(
            w.data,
            [
                1,
                0x82,
                0x07,
                1,
                0,
                container_id,
                2,
                0,
                32,
                0x82,
                0x07,
                0,
                0
            ]
        );
    }
}
