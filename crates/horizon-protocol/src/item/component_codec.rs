use super::*;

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
                // Either<GameProfile, Partial>: the partial form carries
                // optional fields, the resolved one a UUID, a name and the
                // properties.
                let (name, id) = if r.u8()? == 0 {
                    let name = if r.bool()? { Some(r.string(64)?) } else { None };
                    let id = if r.bool()? { Some(r.uuid()?) } else { None };
                    (name, id)
                } else {
                    let id = Some(r.uuid()?);
                    let name = Some(r.string(64)?);
                    (name, id)
                };
                // PlayerSkin.Patch: three texture ids and the model type.
                Self::Profile(Profile {
                    name,
                    id,
                    properties: read_profile_properties(r, 1024, 32767)?,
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
            // Keep a direct instrument's bytes for the item's component codec.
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
                // A potion an older client lacks goes out as none.
                let potion = potion.and_then(ids::potion_down);
                w.bool(potion.is_some());
                if let Some(id) = potion {
                    w.varint(id);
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
                write_optional_profile(p, w);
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
                // A client names a bundle's item by its place in the list, so there one it lacks keeps its
                // place as a barrier. Loaded projectiles have no such places.
                let kept = || {
                    stacks
                        .iter()
                        .filter(|s| kind != component::CHARGED_PROJECTILES || sendable_template(s))
                };
                w.varint(kept().count() as i32);
                kept().for_each(|s| Template::write(s, w));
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

fn read_profile_properties(
    r: &mut Reader,
    count_limit: usize,
    name_limit: usize,
) -> Result<Vec<(String, String, Option<String>)>> {
    let n = r.count(count_limit)?;
    let mut out = r.vec_for(n)?;
    for _ in 0..n {
        let name = r.string(name_limit)?;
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

fn read_optional_profile(r: &mut Reader) -> Result<Profile> {
    let name = if r.bool()? { Some(r.string(16)?) } else { None };
    let id = if r.bool()? { Some(r.uuid()?) } else { None };
    Ok(Profile {
        name,
        id,
        properties: read_profile_properties(r, 16, 64)?,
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
pub(super) fn write_legacy_container(bytes: &[u8]) -> Result<Vec<u8>> {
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
pub(super) fn read_untyped_bees(r: &mut Reader) -> Result<Vec<u8>> {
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
pub(super) fn with_type_names(kind: i32, bytes: &[u8]) -> Option<Vec<u8>> {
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
pub(super) fn write_untyped_bees(bytes: &[u8]) -> Result<Vec<u8>> {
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
pub(super) fn typed_entity_data_down(bytes: &[u8]) -> Option<Vec<u8>> {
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
pub(super) fn typed_entity_data_up(
    kind: i32,
    active: &ids::Ids,
    r: &mut Reader,
) -> Result<Vec<u8>> {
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
