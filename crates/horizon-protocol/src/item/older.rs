use super::*;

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

/// EitherHolder.streamCodec writes a flag before the holder until 26.1. Instruments only
/// gained this wrapper in 1.21.5, when InstrumentComponent replaced the plain holder.
pub(super) fn either_holder(kind: i32, quirks: ids::Quirks) -> bool {
    use component::*;
    if !quirks.either_holders_and_tag_resistance {
        return false;
    }
    match kind {
        JUKEBOX_PLAYABLE
        | PROVIDES_TRIM_MATERIAL
        | DAMAGE_TYPE
        | CHICKEN_VARIANT
        | ZOMBIE_NAUTILUS_VARIANT => true,
        INSTRUMENT => !quirks.components_before_1_21_5,
        _ => false,
    }
}

/// Reads the start of a component `kind` (a pinned id) whose layout changed since the version of the
/// server whose packet is read on this thread ([`ids::quirks`]).
pub(super) fn older_layout(kind: i32, r: &mut Reader) -> Result<Older> {
    use component::*;
    let quirks = ids::quirks();
    // Unwrap before converting the holder itself. A ResourceKey has no registry id here.
    if either_holder(kind, quirks) && !r.bool()? {
        r.string(32767)?;
        return Ok(Older::Dropped);
    }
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
            if let Some(n) = holder_set_len(r, &mut w)? {
                w.varint(n as i32 + 1);
                for _ in 0..n {
                    w.varint(ids::synced_up("minecraft:damage_type", r.varint()?));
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
            renumber_holder_set(r, &mut w, |id| {
                let ty = ids::entity_type(id);
                (ty >= 0).then_some(ty)
            })?;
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

/// Copy a named tag as-is, or return the number of direct registry IDs that follow.
/// The direct form writes one more than the count, so an empty set is distinct from a tag.
pub(super) fn holder_set_len(r: &mut Reader, w: &mut Writer) -> Result<Option<usize>> {
    let first = r.varint()?;
    if first == 0 {
        w.varint(0);
        w.string(&r.string(32767)?);
        return Ok(None);
    }
    let n = usize::try_from(first).map_err(|_| crate::Error::new("negative holder set size"))? - 1;
    if n > r.remaining() {
        return Err(crate::Error::new("holder set past the end"));
    }
    Ok(Some(n))
}

pub(super) fn write_holder_ids(w: &mut Writer, ids: Vec<i32>) {
    w.varint(ids.len() as i32 + 1);
    for id in ids {
        w.varint(id);
    }
}

/// Remap a direct set, charging its full input count even when some IDs drop out.
fn renumber_holder_set(
    r: &mut Reader,
    w: &mut Writer,
    map: impl Fn(i32) -> Option<i32>,
) -> Result<()> {
    if let Some(n) = holder_set_len(r, w)? {
        let mut ids = r.vec_for(n)?;
        for _ in 0..n {
            Reader::grow_charged(&mut ids, n);
            if let Some(id) = map(r.varint()?) {
                ids.push(id);
            }
        }
        write_holder_ids(w, ids);
    }
    Ok(())
}

/// A `HolderSet<Block>` value renumbered to the pinned numbering, written to `w` as it is read: a
/// named tag passes through, a block with no pinned counterpart drops out of the set.
fn renumber_block_holder_set(r: &mut Reader, w: &mut Writer) -> Result<()> {
    renumber_holder_set(r, w, |id| match ids::active() {
        Some((ids, ids::Way::Up)) => ids.block.up(id),
        _ => Some(id),
    })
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
pub(super) fn skip_dropped(name: &str, r: &mut Reader) -> Result<()> {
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
