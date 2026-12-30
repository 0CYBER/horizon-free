//! Item stacks on the wire (ItemStack.OPTIONAL_STREAM_CODEC): a count, the
//! item's registry id and a data component patch, plus the hashed form the
//! client sends back in container clicks (HashedStack).
use crate::adapter::stand_in;
use crate::{
    Result,
    adapter::{ids, pinned_ids::item::BARRIER},
    buf::{Codec, Reader, Writer, pack_block_pos, unpack_block_pos, varint_size},
};
use horizon_core::nbt::Tag;
use std::borrow::Cow;
use std::sync::Arc;

mod component_codec;
mod older;
use component_codec::{
    read_untyped_bees, typed_entity_data_down, typed_entity_data_up, with_type_names,
    write_legacy_container, write_untyped_bees,
};
use older::{either_holder, holder_set_len, older_layout, skip_dropped, write_holder_ids};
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
    // Pre-1.21.5 patches and merchant costs count their entries before writing each value.
    // Leave out a direct instrument if the client's registry lacks its sound.
    if kind == component::INSTRUMENT {
        return raw_bytes(kind, c).is_ok();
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

    /// Whether [`Self::decode`] of `patch` could add or remove one of `kinds`, read from the
    /// component ids alone. A caller that wants a component or two asks this first: decoding
    /// parses and allocates every value in the patch. A patch whose ids can't be read answers
    /// true, so decoding it decides.
    pub fn mentions(patch: &[u8], kinds: &[i32]) -> bool {
        fn scan(patch: &[u8], kinds: &[i32]) -> Result<bool> {
            let wanted =
                |raw| ids::dropped_component(raw).is_none() && kinds.contains(&ids::component(raw));
            let mut r = Reader::new(patch);
            let positive = r.count(65536)?;
            let negative = r.count(65536)?;
            for _ in 0..positive {
                if wanted(r.varint()?) {
                    return Ok(true);
                }
                let len = r.count(r.remaining())?;
                r.bytes(len)?;
            }
            for _ in 0..negative {
                if wanted(r.varint()?) {
                    return Ok(true);
                }
            }
            Ok(false)
        }
        scan(patch, kinds).unwrap_or(true)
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
        v1_20_3::write_stack(v.map(stand_in::mark).as_deref(), w);
        return;
    }
    if v1_21_1::writing() {
        v1_21_1::write_stack(v.map(stand_in::mark).as_deref(), w);
        return;
    }
    if v1_21_4::writing() {
        v1_21_4::write_stack(v.map(stand_in::mark).as_deref(), w);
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
    write_patch(&stand_in::mark(s), w);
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
    if either_holder(kind, quirks) {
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
                let side = if r.bool()? {
                    Some(read_pinned(&mut r)?)
                } else {
                    None
                };
                // A sherd the older side lacks leaves its side bare.
                sides.push(side.filter(sendable_template));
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
                Slot::write(&Some(never_empty(&stack).into_owned()), &mut w);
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
    let mut stack = read_stack_as_sent(r, delimited)?;
    if let Some(stack) = &mut stack {
        stand_in::restore(stack);
    }
    Ok(stack)
}

fn read_stack_as_sent(r: &mut Reader, delimited: bool) -> Result<Option<Stack>> {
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
            v1_20_3::write_stack(v.as_ref().map(stand_in::mark).as_deref(), w);
            return;
        }
        if v1_21_1::writing() {
            v1_21_1::write_stack(v.as_ref().map(stand_in::mark).as_deref(), w);
            return;
        }
        if v1_21_4::writing() {
            v1_21_4::write_stack(v.as_ref().map(stand_in::mark).as_deref(), w);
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
        let s = &*stand_in::mark(s);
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
        let mut stack = Stack {
            item,
            count,
            added,
            removed,
            wire: WirePatch::default(),
        };
        stand_in::restore(&mut stack);
        Ok(stack)
    }
    fn write(s: &Stack, w: &mut Writer) {
        let s = &*never_empty(s);
        if matches!(ids::active(),Some((ids,ids::Way::Down)) if ids.quirks.count_first_templates) {
            write_slot(Some(s), w);
            return;
        }
        w.varint(ids::item(s.item));
        w.varint(s.count);
        write_patch(&stand_in::mark(s), w);
    }
}

/// The stack to write where an older client takes no empty one and refuses an unknown item: a barrier of the
/// same count for an item it lacks.
pub(crate) fn never_empty(s: &Stack) -> Cow<'_, Stack> {
    match ids::active() {
        Some((_, ids::Way::Down)) if ids::item(s.item) < 0 => {
            Cow::Owned(Stack::new(BARRIER, s.count))
        }
        _ => Cow::Borrowed(s),
    }
}

/// Whether the side a template is written for has its item: the list, slot or pot side holding one it lacks
/// leaves it out.
fn sendable_template(s: &Stack) -> bool {
    ids::item(s.item) >= 0 || !matches!(ids::active(), Some((_, ids::Way::Down)))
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
use crate::retained::OwnedHeap;
impl OwnedHeap for Nested {
    fn owned_heap_bytes(&self) -> usize {
        let Self = self;
        0usize
    }
}
impl OwnedHeap for WrittenBook {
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
        OwnedHeap::owned_heap_bytes(title)
            .saturating_add(OwnedHeap::owned_heap_bytes(title_filtered))
            .saturating_add(OwnedHeap::owned_heap_bytes(author))
            .saturating_add(OwnedHeap::owned_heap_bytes(generation))
            .saturating_add(OwnedHeap::owned_heap_bytes(pages))
            .saturating_add(OwnedHeap::owned_heap_bytes(pages_filtered))
            .saturating_add(OwnedHeap::owned_heap_bytes(resolved))
    }
}
impl OwnedHeap for Component {
    fn owned_heap_bytes(&self) -> usize {
        match self {
            Self::Int(field_0) => OwnedHeap::owned_heap_bytes(field_0),
            Self::Unit => 0usize,
            Self::Bool(field_0) => OwnedHeap::owned_heap_bytes(field_0),
            Self::Text(field_0) => OwnedHeap::owned_heap_bytes(field_0),
            Self::Nbt(field_0) => OwnedHeap::owned_heap_bytes(field_0),
            Self::Ident(field_0) => OwnedHeap::owned_heap_bytes(field_0),
            Self::Lore(field_0) => OwnedHeap::owned_heap_bytes(field_0),
            Self::Enchantments(field_0) => OwnedHeap::owned_heap_bytes(field_0),
            Self::AttackRange(field_0) => OwnedHeap::owned_heap_bytes(field_0),
            Self::Potion {
                potion,
                color,
                rest,
            } => OwnedHeap::owned_heap_bytes(potion)
                .saturating_add(OwnedHeap::owned_heap_bytes(color))
                .saturating_add(OwnedHeap::owned_heap_bytes(rest)),
            Self::Profile(field_0) => OwnedHeap::owned_heap_bytes(field_0),
            Self::CustomModelData {
                floats,
                flags,
                strings,
                colors,
            } => OwnedHeap::owned_heap_bytes(floats)
                .saturating_add(OwnedHeap::owned_heap_bytes(flags))
                .saturating_add(OwnedHeap::owned_heap_bytes(strings))
                .saturating_add(OwnedHeap::owned_heap_bytes(colors)),
            Self::TooltipDisplay {
                split,
                hide,
                hidden,
            } => OwnedHeap::owned_heap_bytes(split)
                .saturating_add(OwnedHeap::owned_heap_bytes(hide))
                .saturating_add(OwnedHeap::owned_heap_bytes(hidden)),
            Self::WritableBook { pages, filtered } => OwnedHeap::owned_heap_bytes(pages)
                .saturating_add(OwnedHeap::owned_heap_bytes(filtered)),
            Self::WrittenBook(field_0) => OwnedHeap::owned_heap_bytes(field_0),
            Self::Stacks(field_0) => OwnedHeap::owned_heap_bytes(field_0),
            Self::Fireworks { flight, explosions } => OwnedHeap::owned_heap_bytes(flight)
                .saturating_add(OwnedHeap::owned_heap_bytes(explosions)),
            Self::FireworkExplosion(field_0) => OwnedHeap::owned_heap_bytes(field_0),
            Self::LodestoneTracker { target, tracked } => OwnedHeap::owned_heap_bytes(target)
                .saturating_add(OwnedHeap::owned_heap_bytes(tracked)),
            Self::Trim { material, pattern } => OwnedHeap::owned_heap_bytes(material)
                .saturating_add(OwnedHeap::owned_heap_bytes(pattern)),
            Self::TrimDirect { material, pattern } => OwnedHeap::owned_heap_bytes(material)
                .saturating_add(OwnedHeap::owned_heap_bytes(pattern)),
            Self::StewEffects(field_0) => OwnedHeap::owned_heap_bytes(field_0),
            Self::Instrument(field_0) => OwnedHeap::owned_heap_bytes(field_0),
            Self::BannerPatterns(field_0) => OwnedHeap::owned_heap_bytes(field_0),
            Self::PaintingVariant(field_0) => OwnedHeap::owned_heap_bytes(field_0),
            Self::Raw(field_0) => OwnedHeap::owned_heap_bytes(field_0),
        }
    }
}
impl OwnedHeap for FireworkExplosion {
    fn owned_heap_bytes(&self) -> usize {
        let Self {
            shape,
            colors,
            fade,
            trail,
            twinkle,
        } = self;
        OwnedHeap::owned_heap_bytes(shape)
            .saturating_add(OwnedHeap::owned_heap_bytes(colors))
            .saturating_add(OwnedHeap::owned_heap_bytes(fade))
            .saturating_add(OwnedHeap::owned_heap_bytes(trail))
            .saturating_add(OwnedHeap::owned_heap_bytes(twinkle))
    }
}
impl OwnedHeap for Profile {
    fn owned_heap_bytes(&self) -> usize {
        let Self {
            name,
            id,
            properties,
            skin,
        } = self;
        OwnedHeap::owned_heap_bytes(name)
            .saturating_add(OwnedHeap::owned_heap_bytes(id))
            .saturating_add(OwnedHeap::owned_heap_bytes(properties))
            .saturating_add(OwnedHeap::owned_heap_bytes(skin))
    }
}
impl OwnedHeap for SkinPatch {
    fn owned_heap_bytes(&self) -> usize {
        let Self {
            body,
            cape,
            elytra,
            slim,
        } = self;
        OwnedHeap::owned_heap_bytes(body)
            .saturating_add(OwnedHeap::owned_heap_bytes(cape))
            .saturating_add(OwnedHeap::owned_heap_bytes(elytra))
            .saturating_add(OwnedHeap::owned_heap_bytes(slim))
    }
}
impl OwnedHeap for WirePatch {
    fn owned_heap_bytes(&self) -> usize {
        let Self(field_0) = self;
        OwnedHeap::owned_heap_bytes(field_0)
    }
}
impl OwnedHeap for Older {
    fn owned_heap_bytes(&self) -> usize {
        match self {
            Self::Pinned => 0usize,
            Self::Dropped => 0usize,
            Self::Rewritten(field_0) => OwnedHeap::owned_heap_bytes(field_0),
        }
    }
}
impl OwnedHeap for Stack {
    fn owned_heap_bytes(&self) -> usize {
        let Self {
            item,
            count,
            added,
            removed,
            wire,
        } = self;
        OwnedHeap::owned_heap_bytes(item)
            .saturating_add(OwnedHeap::owned_heap_bytes(count))
            .saturating_add(OwnedHeap::owned_heap_bytes(added))
            .saturating_add(OwnedHeap::owned_heap_bytes(removed))
            .saturating_add(OwnedHeap::owned_heap_bytes(wire))
    }
}
impl OwnedHeap for Slot {
    fn owned_heap_bytes(&self) -> usize {
        let Self = self;
        0usize
    }
}
impl OwnedHeap for DelimitedSlot {
    fn owned_heap_bytes(&self) -> usize {
        let Self = self;
        0usize
    }
}
impl OwnedHeap for Template {
    fn owned_heap_bytes(&self) -> usize {
        let Self = self;
        0usize
    }
}
impl OwnedHeap for Hashed {
    fn owned_heap_bytes(&self) -> usize {
        let Self {
            item,
            count,
            added,
            removed,
        } = self;
        OwnedHeap::owned_heap_bytes(item)
            .saturating_add(OwnedHeap::owned_heap_bytes(count))
            .saturating_add(OwnedHeap::owned_heap_bytes(added))
            .saturating_add(OwnedHeap::owned_heap_bytes(removed))
    }
}
impl OwnedHeap for HashedSlot {
    fn owned_heap_bytes(&self) -> usize {
        let Self = self;
        0usize
    }
}
// End generated retained traversals.

#[cfg(test)]
mod tests;
