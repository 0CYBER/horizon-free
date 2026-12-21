//! The two component layouts changed in 1.21.6, from ItemAttributeModifiers.Entry.STREAM_CODEC
//! and Equippable.STREAM_CODEC. Raw values stored in a Stack always use the pinned layout.
use super::*;
use crate::Error;

pub(super) fn read(kind: i32, r: &mut Reader) -> Result<Option<Vec<u8>>> {
    if matches!(kind, component::CONSUMABLE | component::DEATH_PROTECTION)
        && matches!(ids::active(), Some((_, ids::Way::Up)))
    {
        // An older client writes the sounds and mob effects of its own registries and a teleport_randomly
        // effect without the directional_particles flag that 26.3 added.
        return consume_rewrite(kind, r, true).map(Some);
    }
    if matches!(
        kind,
        component::ENTITY_DATA
            | component::BUCKET_ENTITY_DATA
            | component::BLOCK_ENTITY_DATA
            | component::BEES
    ) && matches!(ids::active(), Some((_, ids::Way::Up)))
        && ids::quirks().components_before_1_21_5
    {
        // An older sender's embedded sign lines and custom names are JSON strings;
        // stored raw values are pinned, so they become components here (the mirror
        // of the down conversion, which would otherwise encode the string again).
        // Then 26.3's entity and block entity type ids, which this early return would skip.
        let up = entity_data_up(kind, r)?;
        return Ok(Some(
            super::v26_3::read(kind, &mut Reader::new(&up))?.unwrap_or(up),
        ));
    }
    if ids::quirks().components_before_1_21_6 {
        rewrite(kind, r, true)
    } else if kind == component::ATTRIBUTE_MODIFIERS && renumbers_attributes(ids::quirks()) {
        attribute_ids(r, true).map(Some)
    } else {
        Ok(None)
    }
}

pub(super) fn write(kind: i32, bytes: &[u8]) -> Result<Option<Vec<u8>>> {
    if kind == component::BLOCKS_ATTACKS
        && matches!(ids::active(), Some((ids, ids::Way::Down)) if ids.quirks.blocks_attacks_bypass_is_tag)
    {
        return super::skip::blocks_attacks_bypass(bytes, false).map(Some);
    }
    if kind == component::DAMAGE_RESISTANT
        && matches!(ids::active(), Some((ids, ids::Way::Down)) if !ids.quirks.either_holders_and_tag_resistance)
    {
        return renumber_damage_holder_set(&mut Reader::new(bytes)).map(Some);
    }
    if super::client_before_26_3()
        && matches!(kind, component::CONSUMABLE | component::DEATH_PROTECTION)
    {
        return consume_rewrite(kind, &mut Reader::new(bytes), false).map(Some);
    }
    if kind == component::REPAIRABLE && matches!(ids::active(), Some((_, ids::Way::Down))) {
        return renumber_item_holder_set(&mut Reader::new(bytes)).map(Some);
    }
    if matches!(ids::active(), Some((_, ids::Way::Down)))
        && matches!(
            kind,
            component::ENTITY_DATA
                | component::BLOCK_ENTITY_DATA
                | component::BEES
                | component::MOB_VISIBILITY
        )
    {
        return typed_entity_down(kind, &mut Reader::new(bytes)).map(Some);
    }
    if matches!(ids::active(), Some((_, ids::Way::Down)))
        && ids::quirks_written().components_before_1_21_5
    {
        // Bucket entity data carries no type id: only its text takes the
        // JSON-string form a pre-1.21.5 client reads. Sign text and
        // map-decoration names likewise take the older event spelling.
        let converted = match kind {
            component::BUCKET_ENTITY_DATA => entity_data_down(bytes, kind).ok(),
            component::SIGN_TEXT_FRONT | component::SIGN_TEXT_BACK => sign_text_down(bytes).ok(),
            component::MAP_DECORATIONS => map_decorations_down(bytes).ok(),
            _ => None,
        };
        if let Some(converted) = converted {
            return Ok(Some(converted));
        }
    }
    if matches!(ids::active(), Some((ids, ids::Way::Down)) if ids.quirks.components_before_1_21_6) {
        rewrite(kind, &mut Reader::new(bytes), false)
    } else if kind == component::ATTRIBUTE_MODIFIERS
        && matches!(ids::active(), Some((ids, ids::Way::Down)) if renumbers_attributes(ids.quirks))
    {
        attribute_ids(&mut Reader::new(bytes), false).map(Some)
    } else {
        Ok(None)
    }
}

/// Whether the release numbers attributes differently from the pinned registry: 1.21.6 to 1.21.11 and 26.1.x.
/// (Before 1.21.6 the components are rewritten whole, so those releases never reach this.)
fn renumbers_attributes(quirks: ids::Quirks) -> bool {
    quirks.either_holders_and_tag_resistance || quirks.attribute_ids_renumbered
}

/// Attribute modifiers in the pinned layout, each attribute's id renumbered the way the active direction says
/// (read from the 1.21.6 to 1.21.11 releases, which keep the pinned layout but number attributes their own way).
/// Everything after the id is the same on both sides, so it is copied as it is.
fn attribute_ids(r: &mut Reader, up: bool) -> Result<Vec<u8>> {
    let n = r.count(65536)?;
    let mut kept = 0;
    let mut body = Writer::new();
    for _ in 0..n {
        let attribute = ids::attribute(r.varint()?);
        let start = r.position();
        r.string(32767)?;
        r.f64()?;
        r.varint()?;
        r.varint()?;
        match r.varint()? {
            0 | 1 => {}
            2 => {
                r.nbt()?;
            }
            _ => return Err(Error::new("unknown attribute modifier display")),
        }
        if attribute < 0 {
            // An attribute the older client lacks: its id would lie past that client's registry and kick it, so the
            // modifier is left out. A client cannot send one it does not have.
            if up {
                return Err(Error::new("attribute absent from target registry"));
            }
            continue;
        }
        kept += 1;
        body.varint(attribute);
        body.bytes(r.since(start));
    }
    let mut w = Writer::new();
    w.varint(kept);
    w.bytes(&body.data);
    Ok(w.data)
}

/// TypedEntityData and the bee/mob-visibility holder sets written for an
/// older client: their entity (or block entity) type ids in its numbering,
/// compounds and tick counts as stored. An occupant or type it lacks is
/// left out; a typed datum whose type it lacks refuses the whole value
/// (written as stored, as before).
fn typed_entity_down(kind: i32, r: &mut Reader) -> Result<Vec<u8>> {
    let mut w = Writer::new();
    match kind {
        component::ENTITY_DATA | component::BLOCK_ENTITY_DATA => {
            let ty = r.varint()?;
            let mapped = if kind == component::BLOCK_ENTITY_DATA {
                ids::block_entity_type(ty)
            } else {
                ids::entity_type(ty)
            };
            if mapped < 0 {
                return Err(Error::new("entity type absent from the client's registry"));
            }
            w.varint(mapped);
            let start = r.position();
            let mut tag = r.nbt()?;
            if ids::quirks_written().components_before_1_21_5 {
                // Pre-1.21.5 reads the embedded text as JSON strings.
                crate::adapter::client_session::text_down::block_entity_text_down(&mut tag);
                if !writable(&tag) {
                    return Err(Error::new("entity data too deep to write"));
                }
                w.nbt(&tag);
            } else {
                w.bytes(r.since(start));
            }
        }
        component::BEES => {
            let text_legacy = ids::quirks_written().components_before_1_21_5;
            let n = r.count(r.remaining())?;
            let mut entries: Vec<Vec<u8>> = r.vec_for(n)?;
            for _ in 0..n {
                let ty = ids::entity_type(r.varint()?);
                let start = r.position();
                let mut tag = r.nbt()?;
                let ticks1 = r.varint()?;
                let ticks2 = r.varint()?;
                if ty >= 0 {
                    let mut entry = Writer::new();
                    entry.varint(ty);
                    if text_legacy {
                        crate::adapter::client_session::text_down::block_entity_text_down(&mut tag);
                        if !writable(&tag) {
                            return Err(Error::new("bee entity data too deep to write"));
                        }
                        entry.nbt(&tag);
                        entry.varint(ticks1);
                        entry.varint(ticks2);
                    } else {
                        entry.bytes(r.since(start));
                    }
                    Reader::grow_charged(&mut entries, n);
                    r.charge(entry.data.len())?;
                    entries.push(entry.data);
                }
            }
            w.varint(entries.len() as i32);
            for entry in entries {
                w.bytes(&entry);
            }
        }
        component::MOB_VISIBILITY => {
            match r.varint()? {
                0 => {
                    w.varint(0);
                    w.string(&r.string(32767)?);
                }
                first => {
                    let n = usize::try_from(first)
                        .map_err(|_| Error::new("negative holder set size"))?
                        - 1;
                    if n > r.remaining() {
                        return Err(Error::new("holder set past the end"));
                    }
                    let types: Vec<i32> = (0..n)
                        .map(|_| r.varint().map(ids::entity_type))
                        .collect::<Result<Vec<_>>>()?
                        .into_iter()
                        .filter(|&ty| ty >= 0)
                        .collect();
                    w.varint(types.len() as i32 + 1);
                    for ty in types {
                        w.varint(ty);
                    }
                }
            }
            w.f32(r.f32()?);
        }
        _ => return Err(Error::new("not a typed entity datum")),
    }
    Ok(w.data)
}

/// A `HolderSet<DamageType>` value renumbered for this thread's direction:
/// its entries are damage types, a synchronised registry, read in the
/// sender's synced numbering, written in the pinned version's on the way
/// up and the older client's on the way down. A named tag passes through;
/// a type the client lacks becomes its generic stand-in, as `synced_down`
/// maps it.
fn renumber_damage_holder_set(r: &mut Reader) -> Result<Vec<u8>> {
    let mut w = Writer::new();
    match r.varint()? {
        0 => {
            w.varint(0);
            w.string(&r.string(32767)?);
        }
        first => {
            let n = usize::try_from(first).map_err(|_| Error::new("negative holder set size"))? - 1;
            if n > r.remaining() {
                return Err(Error::new("holder set past the end"));
            }
            let types: Vec<i32> = (0..n)
                .map(|_| {
                    r.varint()
                        .map(|id| ids::synced_down("minecraft:damage_type", id))
                })
                .collect::<Result<Vec<_>>>()?
                .into_iter()
                .flatten()
                .collect();
            w.varint(types.len() as i32 + 1);
            for dtype in types {
                w.varint(dtype);
            }
        }
    }
    Ok(w.data)
}

/// A `HolderSet<Item>` value renumbered for this thread's direction: read
/// in the sender's numbering, written in the pinned version's on the way
/// up and the older client's on the way down. A named tag passes through;
/// an item with no counterpart on the other side drops out of the set.
pub(super) fn renumber_item_holder_set(r: &mut Reader) -> Result<Vec<u8>> {
    let mut w = Writer::new();
    match r.varint()? {
        0 => {
            w.varint(0);
            w.string(&r.string(32767)?);
        }
        first => {
            let n = usize::try_from(first).map_err(|_| Error::new("negative holder set size"))? - 1;
            if n > r.remaining() {
                return Err(Error::new("holder set past the end"));
            }
            let items: Vec<i32> = (0..n)
                .map(|_| {
                    r.varint().map(|item| match ids::active() {
                        // Down keeps only direct counterparts: a stand-in would
                        // read as a repair material the pinned set does not name
                        // (recipe ingredients drop substitutes for the same reason).
                        Some((ids, ids::Way::Down)) => ids.item.down(item),
                        _ => Some(ids::item(item)).filter(|&mapped| mapped >= 0),
                    })
                })
                .collect::<Result<Vec<_>>>()?
                .into_iter()
                .flatten()
                .collect();
            w.varint(items.len() as i32 + 1);
            for item in items {
                w.varint(item);
            }
        }
    }
    Ok(w.data)
}

/// An entity-data value from an older sender in the pinned form: its embedded sign
/// lines and custom names as components.
fn entity_data_up(kind: i32, r: &mut Reader) -> Result<Vec<u8>> {
    let mut w = Writer::new();
    if kind != component::BEES {
        if kind != component::BUCKET_ENTITY_DATA {
            w.varint(r.varint()?);
        }
        let mut tag = r.nbt()?;
        crate::adapter::client_session::text_down::sign_text_up(&mut tag);
        w.nbt(&tag);
        return Ok(w.data);
    }
    let n = r.count(r.remaining())?;
    w.varint(n as i32);
    for _ in 0..n {
        w.varint(r.varint()?);
        let mut tag = r.nbt()?;
        crate::adapter::client_session::text_down::sign_text_up(&mut tag);
        w.nbt(&tag);
        w.varint(r.varint()?);
        w.varint(r.varint()?);
    }
    Ok(w.data)
}

/// Whether `tag` serializes under the network writer's limits (a converted value that
/// does not is refused by the caller instead of becoming `End`).
fn writable(tag: &Tag) -> bool {
    horizon_core::nbt::write_network_into(
        tag,
        horizon_core::nbt::Limits::default(),
        &mut Vec::new(),
    )
    .is_ok()
}

/// An entity-data value for an older client: the embedded compound's text in the JSON-string
/// form it reads (with its type id copied, where the component carries one).
fn entity_data_down(bytes: &[u8], kind: i32) -> Result<Vec<u8>> {
    let mut r = Reader::new(bytes);
    let mut w = Writer::new();
    if kind != component::BUCKET_ENTITY_DATA {
        let ty = r.varint()?;
        let mapped = if kind == component::BLOCK_ENTITY_DATA {
            ids::block_entity_type(ty)
        } else {
            ids::entity_type(ty)
        };
        if mapped < 0 {
            return Err(Error::new("entity type absent from the client's registry"));
        }
        w.varint(mapped);
    }
    let mut tag = r.nbt()?;
    crate::adapter::client_session::text_down::block_entity_text_down(&mut tag);
    if !writable(&tag) {
        return Err(Error::new("entity data too deep to write"));
    }
    w.nbt(&tag);
    if r.remaining() != 0 {
        return Err(Error::new("trailing entity data bytes"));
    }
    Ok(w.data)
}

/// A consumable or death-protection value renumbered for the other side:
/// mob effects it lacks drop out of apply/remove lists; other effect
/// kinds pass through with their fields restated, and sounds are
/// renumbered (a sound written down that the client lacks stands in as
/// its first sound event instead of losing the whole component).
/// A consumable's sound holder: like `sound`, but a sound the older
/// client lacks stands in as its first sound event (down only), so the
/// component's filtered effects are not lost with the sound.
fn consume_sound(r: &mut Reader, w: &mut Writer, stand_in: bool) -> Result<()> {
    let holder = r.varint()?;
    if holder == 0 {
        w.varint(0);
        w.string(&r.string(32767)?);
        let fixed = r.bool()?;
        w.bool(fixed);
        if fixed {
            w.f32(r.f32()?);
        }
    } else {
        // 0 would say a direct sound follows: an event the other side lacks is refused
        // instead, except where `stand_in` (a consumable's sounds): there the other
        // side's first sound event stands in, so the rest of the component (its
        // filtered effects) is not lost with the sound.
        let mapped = match ids::active() {
            None => holder.checked_sub(1),
            Some((ids, ids::Way::Down)) => holder.checked_sub(1).and_then(|id| {
                ids::down_or_substitute(ids.sound_event, ids.substitutes.sound_event, id)
            }),
            Some((ids, ids::Way::Up)) => {
                holder.checked_sub(1).and_then(|id| ids.sound_event.up(id))
            }
        };
        match mapped {
            Some(id) => w.varint(id + 1),
            None if stand_in && matches!(ids::active(), Some((_, ids::Way::Down))) => {
                w.varint(1);
            }
            None => {
                return Err(Error::new(
                    "equip sound absent from the other side's registry",
                ));
            }
        }
    }
    Ok(())
}
fn consume_rewrite(kind: i32, r: &mut Reader, up: bool) -> Result<Vec<u8>> {
    let mut w = Writer::new();
    if kind == component::CONSUMABLE {
        w.f32(r.f32()?);
        w.varint(r.varint()?);
        // The pinned 26.4 sound is optional (absent: the default eating sound); an older
        // client writes it directly, so reading one writes the flag as present.
        if up {
            w.bool(true);
            consume_sound(r, &mut w, true)?;
        } else if r.bool()? {
            consume_sound(r, &mut w, true)?;
        } else {
            w.varint(0);
            w.string("minecraft:entity.generic.eat");
            w.bool(false);
        }
        w.bool(r.bool()?);
    }
    let n = r.count(r.remaining())?;
    let mut effects: Vec<Vec<u8>> = r.vec_for(n)?;
    for _ in 0..n {
        Reader::grow_charged(&mut effects, n);
        let effect = consume_effect_rewrite(r, up)?;
        r.charge(effect.len())?;
        effects.push(effect);
    }
    w.varint(effects.len() as i32);
    for effect in effects {
        w.bytes(&effect);
    }
    Ok(w.data)
}
fn remap_effect(id: i32, up: bool) -> Option<i32> {
    let (ids, _) = ids::active()?;
    if up {
        ids.mob_effect.up(id)
    } else {
        ids.mob_effect.down(id)
    }
}
fn consume_effect_rewrite(r: &mut Reader, up: bool) -> Result<Vec<u8>> {
    let mut w = Writer::new();
    match r.varint()? {
        // apply_effects: effects, probability.
        0 => {
            w.varint(0);
            let n = r.count(r.remaining())?;
            let mut entries: Vec<Vec<u8>> = r.vec_for(n)?;
            for _ in 0..n {
                Reader::grow_charged(&mut entries, n);
                let effect = r.varint()?;
                let start = r.position();
                effect_details_down(r)?;
                if let Some(mapped) = remap_effect(effect, up) {
                    let mut entry = Writer::new();
                    entry.varint(mapped);
                    entry.bytes(r.since(start));
                    r.charge(entry.data.len())?;
                    entries.push(entry.data);
                }
            }
            w.varint(entries.len() as i32);
            for entry in entries {
                w.bytes(&entry);
            }
            w.f32(r.f32()?);
        }
        // remove_effects: a mob effect holder set.
        1 => {
            w.varint(1);
            match r.varint()? {
                0 => {
                    w.varint(0);
                    w.string(&r.string(32767)?);
                }
                first => {
                    let n = usize::try_from(first)
                        .map_err(|_| Error::new("negative holder set size"))?
                        - 1;
                    if n > r.remaining() {
                        return Err(Error::new("holder set past the end"));
                    }
                    let types: Vec<i32> = (0..n)
                        .map(|_| r.varint().map(|id| remap_effect(id, up)))
                        .collect::<Result<Vec<_>>>()?
                        .into_iter()
                        .flatten()
                        .collect();
                    w.varint(types.len() as i32 + 1);
                    for ty in types {
                        w.varint(ty);
                    }
                }
            }
        }
        // clear_all_effects.
        2 => {
            w.varint(2);
        }
        // teleport_randomly: diameter, and directionalParticles from 26.3 on. Every older version lacks the
        // flag: it is left out when written for one, and comes back as true (the default) when read from one.
        3 => {
            w.varint(3);
            w.f32(r.f32()?);
            if up {
                w.bool(true);
            } else {
                r.bool()?;
            }
        }
        // play_sound.
        4 => {
            w.varint(4);
            consume_sound(r, &mut w, true)?;
        }
        other => return Err(Error::new(format!("unknown consume effect type {other}"))),
    }
    Ok(w.data)
}
fn effect_details_down(r: &mut Reader) -> Result<()> {
    let _nested = Nested::enter()?;
    r.varint()?;
    r.varint()?;
    r.bool()?;
    r.bool()?;
    r.bool()?;
    if r.bool()? {
        effect_details_down(r)?;
    }
    Ok(())
}
/// A sign text value for an older client: its message and filtered-message components in
/// 1.21.4's event spelling, the colour and glowing flag copied.
fn sign_text_down(bytes: &[u8]) -> Result<Vec<u8>> {
    fn messages(r: &mut Reader, w: &mut Writer) -> Result<()> {
        for _ in 0..4 {
            let mut line = r.nbt()?;
            crate::adapter::client_session::text_down::component_down(&mut line);
            w.nbt(&line);
        }
        Ok(())
    }
    let mut r = Reader::new(bytes);
    let mut w = Writer::new();
    messages(&mut r, &mut w)?;
    let filtered = r.bool()?;
    w.bool(filtered);
    if filtered {
        messages(&mut r, &mut w)?;
    }
    w.varint(r.varint()?);
    w.bool(r.bool()?);
    if r.remaining() != 0 {
        return Err(Error::new("trailing sign text bytes"));
    }
    Ok(w.data)
}

/// A map-decorations value for an older client: each decoration's name component in
/// 1.21.4's event spelling, everything else copied.
fn map_decorations_down(bytes: &[u8]) -> Result<Vec<u8>> {
    let mut r = Reader::new(bytes);
    let mut tag = r.nbt()?;
    if r.remaining() != 0 {
        return Err(Error::new("trailing map decorations bytes"));
    }
    if let Tag::Compound(entries) = &mut tag {
        for entry in entries.values_mut() {
            if let Tag::Compound(entry) = entry
                && let Some(name) = entry.get_mut(&horizon_core::nbt::JavaString::from("name"))
            {
                crate::adapter::client_session::text_down::component_down(name);
            }
        }
    }
    // The whole map must still serialize: a name near the depth limit can pass its own
    // check yet push the enclosing compound over it, and `Writer::nbt` would silently
    // replace the map with `End` instead of failing.
    if horizon_core::nbt::write_network_into(
        &tag,
        horizon_core::nbt::Limits::default(),
        &mut Vec::new(),
    )
    .is_err()
    {
        return Err(Error::new("map decorations too deep to write"));
    }
    let mut w = Writer::new();
    w.nbt(&tag);
    Ok(w.data)
}

fn rewrite(kind: i32, r: &mut Reader, up: bool) -> Result<Option<Vec<u8>>> {
    let mut w = Writer::new();
    match kind {
        component::ATTRIBUTE_MODIFIERS => {
            let n = r.count(65536)?;
            let mut kept = 0;
            let mut body = Writer::new();
            for _ in 0..n {
                let attribute = r.varint()?;
                let mapped = match ids::active() {
                    Some((ids, ids::Way::Up)) => ids.attribute.up(attribute),
                    Some((ids, ids::Way::Down)) => ids.attribute.down(attribute),
                    None => Some(attribute),
                };
                let mut entry = Writer::new();
                entry.string(&r.string(32767)?);
                entry.f64(r.f64()?);
                entry.varint(r.varint()?);
                entry.varint(r.varint()?);
                if up {
                    entry.varint(0); // Display.Default, added in 1.21.6.
                } else {
                    match r.varint()? {
                        0 | 1 => {}
                        2 => {
                            r.nbt()?;
                        }
                        _ => return Err(Error::new("unknown attribute modifier display")),
                    }
                }
                match mapped {
                    Some(mapped) => {
                        kept += 1;
                        body.varint(mapped);
                        body.bytes(&entry.data);
                    }
                    // An attribute the older client lacks: its id would lie past that client's registry and kick it,
                    // so the modifier is left out. A client cannot send one it does not have.
                    None if !up => {}
                    None => return Err(Error::new("attribute absent from target registry")),
                }
            }
            w.varint(kept);
            w.bytes(&body.data);
        }
        component::EQUIPPABLE => {
            w.varint(r.varint()?);
            if up {
                w.bool(true);
                sound(r, &mut w)?;
            } else if r.bool()? {
                sound(r, &mut w)?;
            } else {
                direct_sound(&mut w, "minecraft:item.armor.equip_generic");
            }
            for _ in 0..2 {
                let present = r.bool()?;
                w.bool(present);
                if present {
                    w.string(&r.string(32767)?);
                }
            }
            let allowed = r.bool()?;
            w.bool(allowed);
            if allowed {
                let n = r.varint()?;
                if n == 0 {
                    w.varint(0);
                    w.string(&r.string(32767)?);
                } else {
                    let count = usize::try_from(n.wrapping_sub(1))
                        .map_err(|_| Error::new("negative holder set size"))?;
                    if count > r.remaining() {
                        return Err(Error::new("holder set past the end"));
                    }
                    let mut entities = Vec::with_capacity(r.initial_capacity(count));
                    for _ in 0..count {
                        Reader::grow_charged(&mut entities, count);
                        entities.push(ids::entity_type(r.varint()?));
                    }
                    let entities: Vec<_> = entities.into_iter().filter(|id| *id >= 0).collect();
                    w.varint(entities.len() as i32 + 1);
                    for entity in entities {
                        w.varint(entity);
                    }
                }
            }
            let before_5 =
                ids::active().is_some_and(|(ids, _)| ids.quirks.components_before_1_21_5);
            for _ in 0..3 {
                w.bool(r.bool()?);
            }
            if up && before_5 {
                w.bool(false);
            } else {
                let interact = r.bool()?;
                if !before_5 {
                    w.bool(interact);
                }
            }
            if up {
                w.bool(false); // Equippable's default canBeSheared.
                w.bool(true);
                w.varint(1000); // Pinned item.shears.snip (999) as a sound holder.
            } else {
                r.bool()?;
                // Older clients have no shearing fields: drop the sound, present or not.
                if r.bool()? {
                    skip_sound(r)?;
                }
            }
        }
        _ => return Ok(None),
    }
    Ok(Some(w.data))
}

fn direct_sound(w: &mut Writer, id: &str) {
    w.varint(0);
    w.string(id);
    w.bool(false);
}

/// A sound holder that isn't written on: read past, whatever the other side has.
fn skip_sound(r: &mut Reader) -> Result<()> {
    if r.varint()? == 0 {
        r.string(32767)?;
        if r.bool()? {
            r.f32()?;
        }
    }
    Ok(())
}

fn sound(r: &mut Reader, w: &mut Writer) -> Result<()> {
    let holder = r.varint()?;
    if holder == 0 {
        w.varint(0);
        w.string(&r.string(32767)?);
        let fixed = r.bool()?;
        w.bool(fixed);
        if fixed {
            w.f32(r.f32()?);
        }
    } else {
        // 0 would say a direct sound follows: an event the other side lacks is refused instead.
        let id = holder
            .checked_sub(1)
            .map(ids::sound_event)
            .filter(|id| *id >= 0)
            .ok_or_else(|| Error::new("equip sound absent from the other side's registry"))?;
        w.varint(id + 1);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::adapter::{ServerVersion, ids::Way};

    #[test]
    fn an_equip_sound_the_other_side_lacks_is_refused_not_written_as_direct() {
        let _down = ids::renumbering(ServerVersion::V1_21_5.ids().unwrap(), Way::Down);
        let missing = (0..4000).find(|&id| ids::sound_event(id) < 0).unwrap();
        let mut w = Writer::new();
        w.varint(missing + 1);
        let mut out = Writer::new();
        assert!(sound(&mut Reader::new(&w.data), &mut out).is_err());
        // A sound it has is written in its id.
        let known = (0..4000).find(|&id| ids::sound_event(id) >= 0).unwrap();
        let mut w = Writer::new();
        w.varint(known + 1);
        let mut out = Writer::new();
        sound(&mut Reader::new(&w.data), &mut out).unwrap();
        assert_eq!(
            Reader::new(&out.data).varint().unwrap(),
            ids::sound_event(known) + 1
        );
    }

    #[test]
    fn an_unavailable_equip_sound_drops_the_component_from_the_wire() {
        let _down = ids::renumbering(ServerVersion::V1_21_5.ids().unwrap(), Way::Down);
        let mut stack = Stack::new(1, 1);
        // Chest, present sound holder 261 + 1, no asset, overlay or entity set.
        stack.added.push((
            component::EQUIPPABLE,
            Component::Raw(bytes("04018602000000010101000000")),
        ));
        let mut w = Writer::new();
        Slot::write(&Some(stack), &mut w);
        assert_eq!(w.data, [1, 1, 0, 0]);
    }

    /// From 1.21.6 the pinned layout is kept, but attribute ids are the older release's: attack damage is 3 in
    /// 26.3 and 2 in 1.21.11, where 3 is attack knockback. Only that id changes; the rest is copied both ways.
    #[test]
    fn attribute_ids_are_renumbered_from_1_21_6_and_the_rest_is_copied() {
        // One modifier: attack damage, id "minecraft:test", amount 2.5, add_value, any slot, default display.
        let pinned = bytes(concat!(
            "01",
            "03",
            "0e",
            "6d696e6563726166743a74657374",
            "4004000000000000",
            "000000"
        ));
        let old = bytes(concat!(
            "01",
            "02",
            "0e",
            "6d696e6563726166743a74657374",
            "4004000000000000",
            "000000"
        ));
        {
            let _down = ids::renumbering(ServerVersion::V1_21_11.ids().unwrap(), Way::Down);
            assert_eq!(
                write(component::ATTRIBUTE_MODIFIERS, &pinned).unwrap(),
                Some(old.clone())
            );
        }
        {
            let _up = ids::renumbering(ServerVersion::V1_21_11.ids().unwrap(), Way::Up);
            let read_back = read(component::ATTRIBUTE_MODIFIERS, &mut Reader::new(&old)).unwrap();
            assert_eq!(read_back, Some(pinned));
        }
    }

    /// 26.1 numbers attributes as 1.21.11 does (attack damage 2, pinned 3), so its modifiers are renumbered the same
    /// way both ways. 26.2 has the pinned numbering, so its bytes are left as they are.
    #[test]
    fn attribute_ids_are_renumbered_for_26_1_and_not_for_26_2() {
        // The same one modifier as above: attack damage (pinned 3), id "minecraft:test", amount 2.5, add_value.
        let pinned = bytes(concat!(
            "01",
            "03",
            "0e",
            "6d696e6563726166743a74657374",
            "4004000000000000",
            "000000"
        ));
        let old = bytes(concat!(
            "01",
            "02",
            "0e",
            "6d696e6563726166743a74657374",
            "4004000000000000",
            "000000"
        ));
        {
            let _down = ids::renumbering(ServerVersion::V26_1.ids().unwrap(), Way::Down);
            assert_eq!(
                write(component::ATTRIBUTE_MODIFIERS, &pinned).unwrap(),
                Some(old.clone())
            );
        }
        {
            let _up = ids::renumbering(ServerVersion::V26_1.ids().unwrap(), Way::Up);
            let read_back = read(component::ATTRIBUTE_MODIFIERS, &mut Reader::new(&old)).unwrap();
            assert_eq!(read_back, Some(pinned.clone()));
        }
        {
            let _down = ids::renumbering(ServerVersion::V26_2.ids().unwrap(), Way::Down);
            assert_eq!(
                write(component::ATTRIBUTE_MODIFIERS, &pinned).unwrap(),
                None
            );
        }
    }

    /// An attribute the older client lacks (pinned 0, `air_drag_modifier`, is in no release before 26.2) is left out
    /// of the list, and the modifiers around it keep their renumbered ids; the count shrinks with it.
    #[test]
    fn modifiers_of_attributes_the_client_lacks_are_left_out_from_1_21_6() {
        let entry = |attribute: &str| {
            format!("{attribute}0e6d696e6563726166743a746573744004000000000000000000")
        };
        let pinned = bytes(&format!("02{}{}", entry("00"), entry("03")));
        let old = bytes(&format!("01{}", entry("02")));
        for version in [ServerVersion::V1_21_11, ServerVersion::V26_1] {
            let _down = ids::renumbering(version.ids().unwrap(), Way::Down);
            assert_eq!(
                write(component::ATTRIBUTE_MODIFIERS, &pinned).unwrap(),
                Some(old.clone())
            );
        }
    }

    fn styled_click() -> Tag {
        Tag::compound([
            ("text", Tag::String("x".into())),
            (
                "click_event",
                Tag::compound([
                    ("action", Tag::String("run_command".into())),
                    ("command", Tag::String("/say hi".into())),
                ]),
            ),
        ])
    }

    /// Sign text messages (and their filtered variants) take the older event spelling
    /// when the raw value is written down.
    #[test]
    fn sign_text_takes_the_older_event_spelling_when_written_down() {
        let mut raw = Writer::new();
        raw.nbt(&styled_click());
        for _ in 0..3 {
            raw.nbt(&Tag::String("plain".into()));
        }
        raw.bool(true);
        raw.nbt(&styled_click());
        for _ in 0..3 {
            raw.nbt(&Tag::String("plain".into()));
        }
        raw.varint(12345);
        raw.bool(true);
        let mut w = Writer::new();
        {
            let _down = ids::renumbering(ServerVersion::V1_21_4.ids().unwrap(), Way::Down);
            Component::Raw(raw.data).write(component::SIGN_TEXT_FRONT, &mut w);
        }
        let written = String::from_utf8_lossy(&w.data);
        assert!(written.contains("clickEvent"), "{written}");
        assert!(!written.contains("click_event"), "{written}");
        // The shape survives: four messages, the filtered flag and four more, colour, glowing.
        let mut r = Reader::new(&w.data);
        r.nbt().unwrap();
        for _ in 0..3 {
            r.nbt().unwrap();
        }
        assert!(r.bool().unwrap());
        r.nbt().unwrap();
        for _ in 0..3 {
            r.nbt().unwrap();
        }
        assert_eq!(r.varint().unwrap(), 12345);
        assert!(r.bool().unwrap());
        assert_eq!(r.remaining(), 0);
    }

    /// A map decoration's name takes the older event spelling when the raw value is
    /// written down; other fields are copied.
    #[test]
    fn a_map_decoration_name_takes_the_older_event_spelling_when_written_down() {
        let mut raw = Writer::new();
        raw.nbt(&Tag::compound([(
            "marker",
            Tag::compound([
                ("type", Tag::String("minecraft:player".into())),
                ("x", Tag::Byte(1)),
                ("name", styled_click()),
            ]),
        )]));
        let mut w = Writer::new();
        {
            let _down = ids::renumbering(ServerVersion::V1_21_4.ids().unwrap(), Way::Down);
            Component::Raw(raw.data).write(component::MAP_DECORATIONS, &mut w);
        }
        let written = String::from_utf8_lossy(&w.data);
        assert!(written.contains("clickEvent"), "{written}");
        assert!(!written.contains("click_event"), "{written}");
        assert!(written.contains("minecraft:player"), "{written}");
    }

    /// An entity-data compound's CustomName takes the JSON-string form (with the older
    /// event spelling) when the raw value is written down.
    #[test]
    fn entity_data_custom_name_takes_the_json_form_when_written_down() {
        for (kind, typed) in [
            (component::ENTITY_DATA, true),
            (component::BLOCK_ENTITY_DATA, true),
            (component::BUCKET_ENTITY_DATA, false),
        ] {
            let mut raw = Writer::new();
            if typed {
                // 26.4's block entity 54 has no 1.21.4 counterpart; 7 has one.
                raw.varint(if kind == component::BLOCK_ENTITY_DATA {
                    7
                } else {
                    54
                });
            }
            raw.nbt(&Tag::compound([("CustomName", styled_click())]));
            let mut w = Writer::new();
            {
                let _down = ids::renumbering(ServerVersion::V1_21_4.ids().unwrap(), Way::Down);
                Component::Raw(raw.data).write(kind, &mut w);
            }
            let mut r = Reader::new(&w.data);
            let tag = r.nbt().unwrap();
            let Tag::String(json) = tag.get("CustomName").unwrap() else {
                panic!("a JSON string CustomName for kind {kind}: {tag:?}");
            };
            assert!(
                json.to_string_lossy().contains("clickEvent"),
                "kind {kind}: {json:?}"
            );
            assert_eq!(r.remaining(), 0, "kind {kind}");
        }
    }

    /// A bee's entity-data CustomName takes the JSON-string form when written down.
    #[test]
    fn a_bees_custom_name_takes_the_json_form_when_written_down() {
        let mut raw = Writer::new();
        raw.varint(1);
        raw.varint(9);
        raw.nbt(&Tag::compound([("CustomName", styled_click())]));
        raw.varint(600);
        raw.varint(0);
        let mut w = Writer::new();
        {
            let _down = ids::renumbering(ServerVersion::V1_21_4.ids().unwrap(), Way::Down);
            Component::Raw(raw.data).write(component::BEES, &mut w);
        }
        let mut r = Reader::new(&w.data);
        assert_eq!(r.varint().unwrap(), 1);
        // Before 1.21.9 the occupant's entity type VarInt (9 here) is not written.
        let tag = r.nbt().unwrap();
        let Tag::String(json) = tag.get("CustomName").unwrap() else {
            panic!("a JSON string CustomName: {tag:?}");
        };
        assert!(json.to_string_lossy().contains("clickEvent"), "{json:?}");
        assert_eq!(r.varint().unwrap(), 600);
        assert_eq!(r.varint().unwrap(), 0);
        assert_eq!(r.remaining(), 0);
    }

    /// A legacy entity-data CustomName (a JSON string) is normalized to a component on
    /// read, so writing it down again encodes it once, not twice.
    #[test]
    fn a_legacy_custom_name_is_normalized_on_read_not_double_encoded_on_write() {
        let mut legacy = Writer::new();
        legacy.varint(1);
        legacy.nbt(&Tag::compound([(
            "CustomName",
            Tag::String("{\"text\":\"Bob\"}".into()),
        )]));
        legacy.varint(600);
        legacy.varint(0);
        let pinned = {
            let _up = ids::renumbering(ServerVersion::V1_21_4.ids().unwrap(), Way::Up);
            match Component::read(component::BEES, &mut Reader::new(&legacy.data)).unwrap() {
                Component::Raw(bytes) => bytes,
                _ => panic!("bees read raw"),
            }
        };
        let mut r = Reader::new(&pinned);
        assert_eq!(r.varint().unwrap(), 1);
        assert_eq!(
            r.varint().unwrap(),
            crate::adapter::pinned_ids::entity_type::BEE,
            "the bee type a pre-1.21.9 sender does not send is put back"
        );
        let tag = r.nbt().unwrap();
        assert_eq!(
            tag.get("CustomName"),
            Some(&Tag::String("Bob".into())),
            "normalized to the pinned component form: {tag:?}"
        );
        assert_eq!(r.varint().unwrap(), 600);
        assert_eq!(r.varint().unwrap(), 0);
        assert_eq!(r.remaining(), 0);
        let mut w = Writer::new();
        {
            let _down = ids::renumbering(ServerVersion::V1_21_4.ids().unwrap(), Way::Down);
            Component::Raw(pinned).write(component::BEES, &mut w);
        }
        let mut r = Reader::new(&w.data);
        assert_eq!(r.varint().unwrap(), 1);
        let tag = r.nbt().unwrap();
        assert_eq!(
            tag.get("CustomName"),
            Some(&Tag::String("\"Bob\"".into())),
            "encoded once, as a JSON string: {tag:?}"
        );
        assert_eq!(r.varint().unwrap(), 600);
        assert_eq!(r.varint().unwrap(), 0);
        assert_eq!(r.remaining(), 0);
    }

    /// From 1.21.5 the embedded text is a component already: a literal name that merely
    /// looks like JSON keeps its quotation marks (no normalization).
    #[test]
    fn a_1_21_5_literal_quoted_name_is_not_parsed_as_json() {
        let mut sender = Writer::new();
        sender.varint(1);
        sender.nbt(&Tag::compound([(
            "CustomName",
            Tag::String("\"Bob\"".into()),
        )]));
        sender.varint(600);
        sender.varint(0);
        let read = {
            let _up = ids::renumbering(ServerVersion::V1_21_5.ids().unwrap(), Way::Up);
            Component::read(component::BEES, &mut Reader::new(&sender.data)).unwrap()
        };
        let Component::Raw(bytes) = read else {
            panic!("bees read raw");
        };
        let mut r = Reader::new(&bytes);
        assert_eq!(r.varint().unwrap(), 1);
        assert_eq!(
            r.varint().unwrap(),
            crate::adapter::pinned_ids::entity_type::BEE
        );
        assert_eq!(
            r.nbt().unwrap().get("CustomName"),
            Some(&Tag::String("\"Bob\"".into()))
        );
        assert_eq!(r.varint().unwrap(), 600);
        assert_eq!(r.varint().unwrap(), 0);
        assert_eq!(r.remaining(), 0);
    }

    fn bytes(hex: &str) -> Vec<u8> {
        (0..hex.len())
            .step_by(2)
            .map(|i| u8::from_str_radix(&hex[i..i + 2], 16).unwrap())
            .collect()
    }

    #[test]
    fn mob_visibility_down_takes_the_clients_entity_ids() {
        use crate::adapter::{
            ServerVersion,
            ids::{self, Way},
        };
        let _down = ids::renumbering(ServerVersion::V26_2.ids().unwrap(), Way::Down);
        // Holder [zombie 156 pinned] + visibility 0.5 -> [151] for the 26.2 client.
        let mut stored = Writer::new();
        stored.varint(2);
        stored.varint(156);
        stored.f32(0.5);
        let down =
            typed_entity_down(component::MOB_VISIBILITY, &mut Reader::new(&stored.data)).unwrap();
        let mut want = Writer::new();
        want.varint(2);
        want.varint(151);
        want.f32(0.5);
        assert_eq!(down, want.data);
        // Tag form passes through.
        let mut tagged = Writer::new();
        tagged.varint(0);
        tagged.string("minecraft:bypasses_armor");
        tagged.f32(0.25);
        assert_eq!(
            typed_entity_down(component::MOB_VISIBILITY, &mut Reader::new(&tagged.data)).unwrap(),
            tagged.data
        );
    }

    #[test]
    fn a_shield_bypass_is_a_bare_tag_for_1_21_8_and_a_holder_set_in_the_pinned_layout() {
        // BlocksAttacks of a shield: 0.25 s, cooldown scale 1.0, no damage reductions, item damage
        // 1.0 / 0.0 / 1.0, bypassedBy #minecraft:bypasses_shield (a named HolderSet: 0, then the tag),
        // no block or disable sound.
        let pinned = bytes(concat!(
            "3e800000",
            "3f800000",
            "00",
            "3f800000",
            "00000000",
            "3f800000",
            "01",
            "00",
            "19",
            "6d696e6563726166743a62797061737365735f736869656c64",
            "00",
            "00",
        ));
        let older = bytes(concat!(
            "3e800000",
            "3f800000",
            "00",
            "3f800000",
            "00000000",
            "3f800000",
            "01",
            "19",
            "6d696e6563726166743a62797061737365735f736869656c64",
            "00",
            "00",
        ));
        assert_eq!(skip::blocks_attacks_bypass(&pinned, false).unwrap(), older);
        assert_eq!(skip::blocks_attacks_bypass(&older, true).unwrap(), pinned);
    }

    #[test]
    fn vanilla_1_21_5_component_stacks_match_the_pinned_oracle_and_go_back() {
        // Independent ItemStack.OPTIONAL_STREAM_CODEC output from vanilla 1.21.5 and 26.3.
        // Covers multiple modifiers, bare/list/direct-sound equippables and a following damage value.
        for (label, old, pinned) in [
            (
                "attributes",
                "01f80601000d02020b6d696e6563726166743a783ff80000000000000001150b6d696e6563726166743a793fd00000000000000200",
                "01a40801001002030b6d696e6563726166743a783ff80000000000000001001a0b6d696e6563726166743a793fd0000000000000020000",
            ),
            (
                "equip_bare",
                "01f80601001c034700000001010100",
                "01a40801002003470000000101010000a80b",
            ),
            (
                "equip_list",
                "01f80601001c0448010e6d696e6563726166743a676f6c64011a6d696e6563726166743a6d6973632f70756d706b696e626c757201035e900100000001",
                "01a4080100200448010e6d696e6563726166743a676f6c64011a6d696e6563726166743a6d6973632f70756d706b696e626c75720103659a010000000100a80b",
            ),
            (
                "equip_direct",
                "01f80601001c04000e6d696e6563726166743a74657374014080000000000001010100",
                "01a40801002004000e6d696e6563726166743a7465737401408000000000000101010000a80b",
            ),
            (
                "combined",
                "01f80603000d01000b6d696e6563726166743a7a4008000000000000000003111c034700000001010100",
                "01a40803001001010b6d696e6563726166743a7a400800000000000000000003112003470000000101010000a80b",
            ),
            (
                "profile",
                "01f80601003d010b486f72697a6f6e576972650000",
                "01a40801004800010b486f72697a6f6e57697265000000000000",
            ),
            (
                "container",
                "01f80601004206030100000000000002fa020000",
                "01a40801004d0601010300000000000001d903020000",
            ),
        ] {
            let old = bytes(old);
            let pinned = bytes(pinned);
            let mut r = Reader::new(&old);
            let stack = {
                let _up = ids::renumbering(ServerVersion::V1_21_5.ids().unwrap(), Way::Up);
                Slot::read(&mut r).unwrap()
            };
            assert_eq!(r.remaining(), 0, "{label}");
            let mut expected = {
                let _up = ids::renumbering(ServerVersion::V26_3.ids().unwrap(), Way::Up);
                Slot::read(&mut Reader::new(&pinned)).unwrap()
            };
            let mut actual = stack.clone();
            actual
                .as_mut()
                .unwrap()
                .added
                .sort_by_key(|(kind, _)| *kind);
            expected
                .as_mut()
                .unwrap()
                .added
                .sort_by_key(|(kind, _)| *kind);
            assert_eq!(actual, expected, "{label}");
            let mut w = Writer::new();
            {
                let _down = ids::renumbering(ServerVersion::V1_21_5.ids().unwrap(), Way::Down);
                Slot::write(&stack, &mut w);
            }
            assert_eq!(w.data, old, "{label}");
            // The cached delimited patch must also contain normalized values.
            let mut w = Writer::new();
            DelimitedSlot::write(&stack, &mut w);
            let read_back = DelimitedSlot::read(&mut Reader::new(&w.data)).unwrap();
            assert_eq!(read_back, stack, "{label}");
        }
    }

    /// A modifier naming an attribute the older client lacks is left out (1.21.4 has no air_drag_modifier, pinned 0);
    /// the others are renumbered (attack damage: pinned 3, 2 there) and lose the display VarInt 1.21.6 added.
    #[test]
    fn modifiers_of_attributes_the_client_lacks_are_left_out_before_1_21_6() {
        let entry = "0e6d696e6563726166743a746573744004000000000000";
        let pinned = bytes(&format!("0200{entry}00000003{entry}000000"));
        let expected = bytes(&format!("0102{entry}0000"));
        let _down = ids::renumbering(ServerVersion::V1_21_4.ids().unwrap(), Way::Down);
        assert_eq!(
            write(component::ATTRIBUTE_MODIFIERS, &pinned).unwrap(),
            Some(expected)
        );
    }
}
