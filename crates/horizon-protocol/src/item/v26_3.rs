//! Component layout and nested-registry changes between 26.3 and 26.4.
//! `consumable.sound`, `equippable` sounds and `tooltip_display.split_lines`
//! gained optional/defaulted fields, and item, entity, block and sound ids moved.
//! Values are normalised to the pinned layout while an older server is read,
//! and back while an older client is written. The layouts follow
//! `DataComponents`, `Consumable.STREAM_CODEC`, `Equippable.STREAM_CODEC`,
//! `TooltipDisplay.STREAM_CODEC`, `TypedEntityData.streamCodec` and
//! `ByteBufCodecs.holderSet` in vanilla 26.4.
use super::{Component, Nested, component};
use crate::{
    Error, Result,
    adapter::ids,
    buf::{Reader, Writer},
};

/// The component's layout bridge, or `None` for a component it leaves alone.
/// `up` reads an older server into the pinned layout; otherwise the pinned
/// layout is written down to an older client.
fn bridge(kind: i32, r: &mut Reader, w: &mut Writer, up: bool) -> Option<Result<()>> {
    let quirks = if up {
        ids::quirks()
    } else {
        ids::quirks_written()
    };
    Some(match kind {
        component::CONSUMABLE if !quirks.components_before_1_21_2 => consumable(r, w, up),
        component::EQUIPPABLE if !quirks.components_before_1_21_6 => equippable(r, w, up),
        // Earlier instruments measure duration in ticks and have their own codec in v1_21_1.
        component::INSTRUMENT if !quirks.components_before_1_21_2 => instrument(r, w, up),
        component::JUKEBOX_PLAYABLE
            if !quirks.either_holders_and_tag_resistance && !quirks.components_before_1_21_5 =>
        {
            jukebox(r, w, up)
        }
        component::BLOCK_TRANSFORMER => r.varint().and_then(|id| {
            let registry = "minecraft:block_transformer";
            let mapped = if up {
                ids::synced_up(registry, id)
            } else {
                ids::synced_down(registry, id)
                    .ok_or_else(|| Error::new("block transformer absent from target registry"))?
            };
            w.varint(mapped);
            Ok(())
        }),
        component::BREAK_SOUND => sound(r, w),
        component::REPAIRABLE => item_set(r, w),
        component::MOB_VISIBILITY => entity_set(r, w).and_then(|()| {
            w.f32(r.f32()?);
            Ok(())
        }),
        component::ENTITY_DATA | component::BLOCK_ENTITY_DATA => typed_data(kind, r, w),
        component::BEES => bees(r, w),
        component::DEATH_PROTECTION => effects(r, w),
        component::PIERCING_WEAPON => piercing(r, w),
        component::KINETIC_WEAPON => kinetic(r, w),
        component::BLOCKS_ATTACKS => blocks_attacks(r, w),
        component::TOOL if !quirks.components_before_1_21_5 => tool(r, w),
        component::CAN_PLACE_ON | component::CAN_BREAK if !quirks.components_before_1_21_5 => {
            block_predicates(r, w)
        }
        _ => return None,
    })
}

pub(super) fn read(kind: i32, r: &mut Reader) -> Result<Option<Vec<u8>>> {
    if !ids::reading_older() {
        return Ok(None);
    }
    let mut w = Writer::new();
    match bridge(kind, r, &mut w, true) {
        Some(result) => {
            result?;
            Ok(Some(w.data))
        }
        None => Ok(None),
    }
}

/// The component rewritten for an older client: `None` when it is left as it
/// is, an error when the value has no form on that client's side (a sound or
/// holder it lacks). The pinned bytes must not be sent then: their layout differs.
pub(super) fn write(kind: i32, bytes: &[u8]) -> Option<Result<Vec<u8>>> {
    if !matches!(ids::active(), Some((_, ids::Way::Down))) {
        return None;
    }
    let mut r = Reader::new(bytes);
    let mut w = Writer::new();
    Some(bridge(kind, &mut r, &mut w, false)?.and_then(|()| {
        if r.remaining() == 0 {
            Ok(w.data)
        } else {
            Err(Error::new("trailing component data"))
        }
    }))
}

fn consumable(r: &mut Reader, w: &mut Writer, up: bool) -> Result<()> {
    w.f32(r.f32()?);
    w.varint(r.varint()?);
    required_on_26_3_sound(r, w, up)?;
    w.bool(r.bool()?);
    let n = r.count(r.remaining())?;
    w.varint(n as i32);
    for _ in 0..n {
        consume_effect(r, w)?;
    }
    Ok(())
}

fn equippable(r: &mut Reader, w: &mut Writer, up: bool) -> Result<()> {
    w.varint(r.varint()?);
    required_on_26_3_sound(r, w, up)?;
    optional_ident(r, w)?;
    optional_ident(r, w)?;
    if r.bool()? {
        w.bool(true);
        entity_set(r, w)?;
    } else {
        w.bool(false);
    }
    for _ in 0..5 {
        w.bool(r.bool()?);
    }
    required_on_26_3_sound(r, w, up)?;
    Ok(())
}

fn instrument(r: &mut Reader, w: &mut Writer, up: bool) -> Result<()> {
    match r.varint()? {
        0 => {
            w.varint(0);
            sound(r, w)?;
            w.f32(r.f32()?);
            w.f32(r.f32()?);
            // Instrument.DIRECT_STREAM_CODEC gained durability_damage in 26.3.
            if !super::older_than_26_3() {
                w.varint(r.varint()?);
            } else if up {
                w.varint(0);
            } else {
                r.varint()?;
            }
            w.nbt(&r.nbt()?);
        }
        id @ 1.. => {
            let mapped = if up {
                ids::synced_up("minecraft:instrument", id - 1)
            } else {
                ids::synced_down("minecraft:instrument", id - 1).unwrap_or(-1)
            };
            if mapped < 0 {
                return Err(Error::new(
                    "instrument absent from the other side's registry",
                ));
            }
            w.varint(mapped + 1);
        }
        _ => return Err(Error::new("negative instrument holder")),
    }
    Ok(())
}

fn jukebox(r: &mut Reader, w: &mut Writer, up: bool) -> Result<()> {
    match r.varint()? {
        0 => {
            w.varint(0);
            sound(r, w)?;
            w.nbt(&r.nbt()?);
            w.f32(r.f32()?);
            w.varint(r.varint()?);
        }
        id => {
            let mapped = if up {
                ids::synced_up("minecraft:jukebox_song", id - 1)
            } else {
                ids::synced_down("minecraft:jukebox_song", id - 1).unwrap_or(-1)
            };
            if mapped < 0 {
                return Err(Error::new(
                    "jukebox song absent from the other side's registry",
                ));
            }
            w.varint(mapped + 1);
        }
    }
    Ok(())
}

/// One holder set on the wire: a tag name, or ids. `map` rewrites each id;
/// a negative result drops the entry (`HolderSet` on both sides keeps only
/// what the other registry knows).
fn holder_set(r: &mut Reader, w: &mut Writer, map: impl Fn(i32) -> i32) -> Result<()> {
    match r.varint()? {
        0 => {
            w.varint(0);
            w.string(&r.string(32767)?);
        }
        n => {
            let count = usize::try_from(n).map_err(|_| Error::new("negative holder set size"))? - 1;
            if count > r.remaining() {
                return Err(Error::new("holder set past the end"));
            }
            let mut kept = r.vec_for(count)?;
            for _ in 0..count {
                let id = map(r.varint()?);
                if id >= 0 {
                    Reader::grow_charged(&mut kept, count);
                    kept.push(id);
                }
            }
            w.varint(kept.len() as i32 + 1);
            for id in kept {
                w.varint(id);
            }
        }
    }
    Ok(())
}

fn item_set(r: &mut Reader, w: &mut Writer) -> Result<()> {
    holder_set(r, w, ids::item)
}

fn typed_data(kind: i32, r: &mut Reader, w: &mut Writer) -> Result<()> {
    let raw = r.varint()?;
    let id = if kind == component::ENTITY_DATA {
        ids::entity_type(raw)
    } else {
        match ids::active() {
            Some((ids, ids::Way::Up)) => ids.block_entity_type.up(raw).unwrap_or(-1),
            Some((ids, ids::Way::Down)) => ids.block_entity_type.down(raw).unwrap_or(-1),
            None => raw,
        }
    };
    if id < 0 {
        return Err(Error::new(
            "entity type absent from the other side's registry",
        ));
    }
    w.varint(id);
    w.nbt(&r.nbt()?);
    Ok(())
}

/// The outer vector is already charged. Keeping a translated entry also
/// keeps its spare capacity until the collection is written out.
fn keep_entry(
    r: &mut Reader,
    entries: &mut Vec<Vec<u8>>,
    count: usize,
    bytes: Vec<u8>,
) -> Result<()> {
    r.charge(bytes.capacity())?;
    Reader::grow_charged(entries, count);
    entries.push(bytes);
    Ok(())
}

fn bees(r: &mut Reader, w: &mut Writer) -> Result<()> {
    let n = r.count(r.remaining())?;
    let mut occupants = r.vec_for(n)?;
    for _ in 0..n {
        let mut occupant = Writer::new();
        typed_data(component::ENTITY_DATA, r, &mut occupant)?;
        occupant.varint(r.varint()?);
        occupant.varint(r.varint()?);
        keep_entry(r, &mut occupants, n, occupant.data)?;
    }
    w.varint(occupants.len() as i32);
    for occupant in occupants {
        w.bytes(&occupant);
    }
    Ok(())
}

fn effects(r: &mut Reader, w: &mut Writer) -> Result<()> {
    let n = r.count(r.remaining())?;
    w.varint(n as i32);
    for _ in 0..n {
        consume_effect(r, w)?;
    }
    Ok(())
}

fn piercing(r: &mut Reader, w: &mut Writer) -> Result<()> {
    w.bool(r.bool()?);
    w.bool(r.bool()?);
    optional_sound(r, w)?;
    optional_sound(r, w)
}

fn kinetic(r: &mut Reader, w: &mut Writer) -> Result<()> {
    w.varint(r.varint()?);
    w.varint(r.varint()?);
    for _ in 0..3 {
        if r.bool()? {
            w.bool(true);
            w.varint(r.varint()?);
            w.f32(r.f32()?);
            w.f32(r.f32()?);
        } else {
            w.bool(false);
        }
    }
    w.f32(r.f32()?);
    w.f32(r.f32()?);
    optional_sound(r, w)?;
    optional_sound(r, w)
}

fn blocks_attacks(r: &mut Reader, w: &mut Writer) -> Result<()> {
    w.f32(r.f32()?);
    w.f32(r.f32()?);
    let n = r.count(r.remaining())?;
    w.varint(n as i32);
    for _ in 0..n {
        w.f32(r.f32()?);
        if r.bool()? {
            w.bool(true);
            damage_set(r, w)?;
        } else {
            w.bool(false);
        }
        w.f32(r.f32()?);
        w.f32(r.f32()?);
    }
    w.f32(r.f32()?);
    w.f32(r.f32()?);
    w.f32(r.f32()?);
    if r.bool()? {
        w.bool(true);
        damage_set(r, w)?;
    } else {
        w.bool(false);
    }
    optional_sound(r, w)?;
    optional_sound(r, w)
}

fn damage_set(r: &mut Reader, w: &mut Writer) -> Result<()> {
    // Damage type ids are unchanged between 26.3 and 26.4.
    holder_set(r, w, |id| id)
}

fn optional_sound(r: &mut Reader, w: &mut Writer) -> Result<()> {
    if r.bool()? {
        w.bool(true);
        sound(r, w)
    } else {
        w.bool(false);
        Ok(())
    }
}

fn tool(r: &mut Reader, w: &mut Writer) -> Result<()> {
    let n = r.count(r.remaining())?;
    w.varint(n as i32);
    for _ in 0..n {
        block_set(r, w)?;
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
    Ok(())
}

fn block_set(r: &mut Reader, w: &mut Writer) -> Result<()> {
    holder_set(r, w, |id| match ids::active() {
        Some((ids, ids::Way::Up)) => ids.block.up(id).unwrap_or(-1),
        Some((ids, ids::Way::Down)) => ids.block.down(id).unwrap_or(-1),
        None => id,
    })
}

fn block_predicates(r: &mut Reader, w: &mut Writer) -> Result<()> {
    let n = r.count(r.remaining())?;
    let mut predicates = r.vec_for(n)?;
    for _ in 0..n {
        let mut predicate = Writer::new();
        if r.bool()? {
            predicate.bool(true);
            block_set(r, &mut predicate)?;
        } else {
            predicate.bool(false);
        }
        block_properties_and_nbt(r, &mut predicate)?;
        let exact_count = r.count(r.remaining())?;
        let mut exact = r.vec_for(exact_count)?;
        let up = ids::reading_older();
        for _ in 0..exact_count {
            if up {
                if let Some((kind, value, _)) = super::read_added(r.varint()?, r)? {
                    let mut component = Writer::new();
                    component.varint(kind);
                    // Typed values may still have the older wire layout in the input slice.
                    let _pinned = ids::pinned();
                    value.write(kind, &mut component);
                    keep_entry(r, &mut exact, exact_count, component.data)?;
                }
            } else {
                let raw = r.varint()?;
                let component_value = {
                    let _pinned = ids::pinned();
                    Component::read(raw, r)?
                };
                let old = ids::component(raw);
                if old >= 0 {
                    // A value with no form on the client's side fails the whole predicate (and so the
                    // component holding it), rather than going out in the pinned layout.
                    let converted = super::raw_bytes(raw, &component_value)?;
                    let mut component = Writer::new();
                    component.varint(old);
                    super::write_prepared(
                        raw,
                        &component_value,
                        converted.as_deref(),
                        &mut component,
                    );
                    keep_entry(r, &mut exact, exact_count, component.data)?;
                }
            }
        }
        predicate.varint(exact.len() as i32);
        for component in exact {
            predicate.bytes(&component);
        }
        let partial_count = r.count(r.remaining())?;
        // A matcher whose component the other side lacks drops out (it cannot match there).
        let mut partials = Writer::new();
        let mut kept = 0;
        for _ in 0..partial_count {
            let predicate_type = r.bool()?;
            let raw = r.varint()?;
            let tag = r.nbt()?;
            let mapped = if predicate_type {
                raw
            } else {
                ids::component(raw)
            };
            if mapped < 0 {
                if super::older_than_26_3() {
                    continue;
                }
                return Err(Error::new("unmapped partial predicate component"));
            }
            partials.bool(predicate_type);
            partials.varint(mapped);
            partials.nbt(&tag);
            kept += 1;
        }
        predicate.varint(kept);
        predicate.bytes(&partials.data);
        keep_entry(r, &mut predicates, n, predicate.data)?;
    }
    w.varint(predicates.len() as i32);
    for predicate in predicates {
        w.bytes(&predicate);
    }
    Ok(())
}

fn block_properties_and_nbt(r: &mut Reader, w: &mut Writer) -> Result<()> {
    if r.bool()? {
        w.bool(true);
        let n = r.count(r.remaining())?;
        w.varint(n as i32);
        for _ in 0..n {
            w.string(&r.string(32767)?);
            if r.bool()? {
                w.bool(true);
                w.string(&r.string(32767)?);
            } else {
                w.bool(false);
                if r.bool()? {
                    w.bool(true);
                    w.string(&r.string(32767)?);
                } else {
                    w.bool(false);
                }
                if r.bool()? {
                    w.bool(true);
                    w.string(&r.string(32767)?);
                } else {
                    w.bool(false);
                }
            }
        }
    } else {
        w.bool(false);
    }
    if r.bool()? {
        w.bool(true);
        w.nbt(&r.nbt()?);
    } else {
        w.bool(false);
    }
    Ok(())
}

fn optional_ident(r: &mut Reader, w: &mut Writer) -> Result<()> {
    if r.bool()? {
        w.bool(true);
        w.string(&r.string(32767)?);
    } else {
        w.bool(false);
    }
    Ok(())
}

fn direct_sound(w: &mut Writer, id: &str) {
    w.varint(0);
    w.string(id);
    w.bool(false);
}

/// A sound 26.4 made optional and 26.3 requires. No sound goes down as vanilla's silent event, and
/// that event sent back up (a creative client returning the item) is no sound again.
fn required_on_26_3_sound(r: &mut Reader, w: &mut Writer, up: bool) -> Result<()> {
    const SILENT: &str = "minecraft:intentionally_empty";
    if !up {
        return if r.bool()? {
            sound(r, w)
        } else {
            direct_sound(w, SILENT);
            Ok(())
        };
    }
    let (mut read, mut silent) = (Writer::new(), Writer::new());
    sound(r, &mut read)?;
    direct_sound(&mut silent, SILENT);
    if read.data == silent.data {
        w.bool(false);
    } else {
        w.bool(true);
        w.bytes(&read.data);
    }
    Ok(())
}

fn sound(r: &mut Reader, w: &mut Writer) -> Result<()> {
    match r.varint()? {
        0 => {
            w.varint(0);
            w.string(&r.string(32767)?);
            if r.bool()? {
                w.bool(true);
                w.f32(r.f32()?);
            } else {
                w.bool(false);
            }
        }
        id @ 1.. => {
            let mapped = ids::sound_event(id - 1);
            if mapped < 0 {
                return Err(Error::new("sound absent from the other side's registry"));
            }
            w.varint(mapped + 1);
        }
        _ => return Err(Error::new("negative sound holder")),
    }
    Ok(())
}

fn entity_set(r: &mut Reader, w: &mut Writer) -> Result<()> {
    holder_set(r, w, ids::entity_type)
}

fn consume_effect(r: &mut Reader, w: &mut Writer) -> Result<()> {
    match r.varint()? {
        0 => {
            w.varint(0);
            let n = r.count(r.remaining())?;
            let mut effects = r.vec_for(n)?;
            for _ in 0..n {
                let mut effect = Writer::new();
                mob_effect(r, &mut effect)?;
                if !effect.data.is_empty() {
                    keep_entry(r, &mut effects, n, effect.data)?;
                }
            }
            w.varint(effects.len() as i32);
            for effect in effects {
                w.bytes(&effect);
            }
            w.f32(r.f32()?);
        }
        1 => {
            w.varint(1);
            effect_set(r, w)?;
        }
        2 => w.varint(2),
        3 => {
            w.varint(3);
            w.f32(r.f32()?);
            w.bool(r.bool()?);
        }
        4 => {
            w.varint(4);
            sound(r, w)?;
        }
        other => return Err(Error::new(format!("unknown consume effect type {other}"))),
    }
    Ok(())
}

fn mob_effect(r: &mut Reader, w: &mut Writer) -> Result<()> {
    let id = map_effect(r.varint()?);
    if id >= 0 {
        w.varint(id);
        effect_details(r, w)?;
    } else {
        effect_details(r, &mut Writer::new())?;
    }
    Ok(())
}

fn effect_details(r: &mut Reader, w: &mut Writer) -> Result<()> {
    let _nested = Nested::enter()?;
    w.varint(r.varint()?);
    w.varint(r.varint()?);
    w.bool(r.bool()?);
    w.bool(r.bool()?);
    w.bool(r.bool()?);
    if r.bool()? {
        w.bool(true);
        effect_details(r, w)?;
    } else {
        w.bool(false);
    }
    Ok(())
}

fn effect_set(r: &mut Reader, w: &mut Writer) -> Result<()> {
    holder_set(r, w, map_effect)
}

fn map_effect(id: i32) -> i32 {
    let Some((ids, way)) = ids::active() else {
        return id;
    };
    match way {
        ids::Way::Up => ids.mob_effect.up(id).unwrap_or(-1),
        ids::Way::Down => ids.mob_effect.down(id).unwrap_or(-1),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::adapter::ServerVersion;
    use crate::item::read_added;

    fn bytes(hex: &str) -> Vec<u8> {
        (0..hex.len())
            .step_by(2)
            .map(|i| u8::from_str_radix(&hex[i..i + 2], 16).unwrap())
            .collect()
    }

    fn write_horn(version: ServerVersion, instrument: &str) -> Vec<u8> {
        use crate::{
            buf::Codec,
            item::{Slot, Stack},
        };
        let mut horn = Stack::new(1530, 1);
        horn.added
            .push((component::INSTRUMENT, Component::Raw(bytes(instrument))));
        let mut w = Writer::new();
        let _down = ids::renumbering(version.ids().unwrap(), ids::Way::Down);
        Slot::write(&Some(horn), &mut w);
        w.data
    }

    #[test]
    fn direct_instruments_use_the_peers_sound_registry_before_26_3() {
        use crate::{buf::Codec, item::Slot};
        // entity.cow.ambient is 315 pinned, 450 in 26.2, 369 in 1.21.5 and 367 in 1.21.4.
        // Only 1.21.5 of these three wraps the instrument in an EitherHolder.
        let pinned = "00bc023f40000042400000030800034d6f6f"; // 0.75 s, 48 blocks, 3 damage, "Moo"
        for (version, wire) in [
            (
                ServerVersion::V26_2,
                "01e70a01003d00c3033f400000424000000800034d6f6f",
            ),
            (
                ServerVersion::V1_21_5,
                "01f3090100340100f2023f400000424000000800034d6f6f",
            ),
            (
                ServerVersion::V1_21_4,
                "01e80901003200f0023f400000424000000800034d6f6f",
            ),
        ] {
            let wire = bytes(wire);
            assert_eq!(write_horn(version, pinned), wire, "{version:?}");
            // An older stack comes back with the pinned sound and zero durability damage.
            let _up = ids::renumbering(version.ids().unwrap(), ids::Way::Up);
            let mut r = Reader::new(&wire);
            let horn = Slot::read(&mut r).unwrap().unwrap();
            assert_eq!(r.remaining(), 0, "{version:?}");
            assert_eq!(
                horn.component(component::INSTRUMENT),
                Some(&Component::Raw(bytes(
                    "00bc023f40000042400000000800034d6f6f"
                ))),
                "{version:?}"
            );
        }
    }

    #[test]
    fn a_direct_instrument_whose_sound_the_client_lacks_is_left_out_of_the_patch() {
        // Neither the regular patch writer nor the pre-1.21.5 writer can send
        // entity.chicken_picky.step (261). The horn itself still goes through.
        let pinned = "0086023f40000042400000030800034d6f6f";
        assert_eq!(
            write_horn(ServerVersion::V26_2, pinned),
            bytes("01e70a0000")
        );
        assert_eq!(
            write_horn(ServerVersion::V1_21_4, pinned),
            bytes("01e8090000")
        );
    }

    fn normalise(kind: i32, old: &[u8]) -> (i32, Vec<u8>) {
        let mut r = Reader::new(old);
        let _up = ids::renumbering(ServerVersion::V26_3.ids().unwrap(), ids::Way::Up);
        let (kind, _, value) = read_added(kind, &mut r).unwrap().unwrap();
        assert_eq!(r.remaining(), 0);
        (kind, value.into_owned())
    }

    #[test]
    fn optional_sounds_are_normalised_and_written_back_as_26_3_requires() {
        for (kind, old, pinned) in [
            (
                component::CONSUMABLE,
                "3fcccccd01bf050100",
                "3fcccccd0101f5030100",
            ),
            (
                component::EQUIPPABLE,
                "00470000000101010000a80b",
                "000133000000010101000001e807",
            ),
        ] {
            let old = bytes(old);
            let (kind, value) = normalise(kind, &old);
            assert_eq!(value, bytes(pinned));
            let mut w = Writer::new();
            {
                let _down = ids::renumbering(ServerVersion::V26_3.ids().unwrap(), ids::Way::Down);
                crate::item::write_value(kind, &Component::Raw(value), &mut w);
            }
            assert_eq!(w.data, old);
        }
    }

    #[test]
    fn a_silent_item_is_silent_on_26_3_and_stays_silent_when_it_comes_back() {
        // 1.6 seconds, eating, no sound, particles, no effects.
        let pinned = bytes("3fcccccd01000100");
        let mut w = Writer::new();
        {
            let _down = ids::renumbering(ServerVersion::V26_3.ids().unwrap(), ids::Way::Down);
            crate::item::write_value(
                component::CONSUMABLE,
                &Component::Raw(pinned.clone()),
                &mut w,
            );
        }
        let mut old = Writer::new();
        old.f32(1.6);
        old.varint(1);
        old.varint(0);
        old.string("minecraft:intentionally_empty");
        old.bool(false);
        old.bool(true);
        old.varint(0);
        assert_eq!(w.data, old.data);
        assert_eq!(normalise(component::CONSUMABLE, &old.data).1, pinned);
    }

    #[test]
    fn a_consumable_whose_sound_26_3_lacks_is_left_out_of_the_patch() {
        use crate::buf::Codec;
        let _down = ids::renumbering(ServerVersion::V26_3.ids().unwrap(), ids::Way::Down);
        let absent = (0..4096)
            .find(|id| ids::sound_event(*id) < 0)
            .expect("26.4 adds sounds 26.3 lacks");
        let mut consumable = Writer::new();
        consumable.f32(1.6);
        consumable.varint(1);
        consumable.bool(true);
        consumable.varint(absent + 1);
        consumable.bool(true);
        consumable.varint(0);
        let mut stack = crate::item::Stack::new(1, 3);
        stack
            .added
            .push((component::CONSUMABLE, Component::Raw(consumable.data)));
        let mut w = Writer::new();
        crate::item::Slot::write(&Some(stack), &mut w);
        // Count 3, the item, and an empty patch: the 26.4 bytes would be misread as 26.3's required sound.
        let mut expected = Writer::new();
        expected.varint(3);
        expected.varint(ids::item(1));
        expected.varint(0);
        expected.varint(0);
        assert_eq!(w.data, expected.data);
    }

    /// The same consumable inside a block predicate's exact matcher fails the whole `can_break`, which is left
    /// out too, rather than going out with the 26.4 bytes 26.3 misreads.
    #[test]
    fn a_can_break_matching_a_consumable_whose_sound_26_3_lacks_is_left_out_of_the_patch() {
        use crate::buf::Codec;
        let _down = ids::renumbering(ServerVersion::V26_3.ids().unwrap(), ids::Way::Down);
        let absent = (0..4096)
            .find(|id| ids::sound_event(*id) < 0)
            .expect("26.4 adds sounds 26.3 lacks");
        let mut can_break = Writer::new();
        can_break.varint(1);
        can_break.bool(false); // any block
        can_break.bool(false); // no state properties
        can_break.bool(false); // no nbt
        can_break.varint(1);
        can_break.varint(component::CONSUMABLE);
        can_break.f32(1.6);
        can_break.varint(1);
        can_break.bool(true);
        can_break.varint(absent + 1);
        can_break.bool(true);
        can_break.varint(0);
        can_break.varint(0); // no partial matchers
        let mut stack = crate::item::Stack::new(1, 3);
        stack
            .added
            .push((component::CAN_BREAK, Component::Raw(can_break.data)));
        let mut w = Writer::new();
        crate::item::Slot::write(&Some(stack), &mut w);
        let mut expected = Writer::new();
        expected.varint(3);
        expected.varint(ids::item(1));
        expected.varint(0);
        expected.varint(0);
        assert_eq!(w.data, expected.data);
    }

    #[test]
    fn translated_collections_share_the_packet_heap_budget() {
        let _up = ids::renumbering(ServerVersion::V26_3.ids().unwrap(), ids::Way::Up);
        for (kind, old, left) in [
            (component::REPAIRABLE, "02fa07", 0),      // one holder
            (component::BEES, "01650a000305", 0),      // one occupant
            (component::CAN_BREAK, "010000000000", 0), // one predicate
            // Room for the outer predicate and its bytes, but not a second list.
            (
                component::CAN_BREAK,
                "010000000112000000",
                size_of::<Vec<u8>>() + 10,
            ),
            // Apply one mob effect, then a separate case removing one effect by id.
            (
                component::DEATH_PROTECTION,
                "010001010000000000003f800000",
                0,
            ),
            (component::DEATH_PROTECTION, "01010201", 0),
        ] {
            let data = bytes(old);
            let mut fresh = Reader::new(&data);
            assert!(read(kind, &mut fresh).unwrap().is_some(), "{old}");
            assert_eq!(fresh.remaining(), 0, "{old}");
            let mut spent = Reader::new(&data);
            spent.charge(crate::buf::MAX_PACKET_HEAP - left).unwrap();
            assert!(read(kind, &mut spent).is_err(), "{old}");
        }
    }

    #[test]
    fn a_retained_entry_must_fit_including_its_spare_capacity() {
        let mut reader = Reader::new(&[]);
        let mut entries = reader.vec_for(1).unwrap();
        reader
            .charge(crate::buf::MAX_PACKET_HEAP - size_of::<Vec<u8>>() - 16)
            .unwrap();
        let mut entry = Vec::with_capacity(64);
        entry.push(1);
        assert!(keep_entry(&mut reader, &mut entries, 1, entry).is_err());
        assert!(entries.is_empty());
        keep_entry(&mut reader, &mut entries, 1, vec![1]).unwrap();
        assert_eq!(entries, [vec![1]]);
    }

    #[test]
    fn translated_holder_counts_reject_the_most_negative_varint() {
        let _up = ids::renumbering(ServerVersion::V26_3.ids().unwrap(), ids::Way::Up);
        let mut count = Writer::new();
        count.varint(i32::MIN);
        assert!(read(component::REPAIRABLE, &mut Reader::new(&count.data)).is_err());
    }

    #[test]
    fn an_exact_tooltip_matcher_gains_the_pinned_split_flag() {
        let old = bytes("010000000112000000");
        let (_, pinned) = normalise(component::CAN_BREAK, &old);
        assert_eq!(pinned, bytes("01000000011201000000"));
        let _down = ids::renumbering(ServerVersion::V26_3.ids().unwrap(), ids::Way::Down);
        assert_eq!(write(component::CAN_BREAK, &pinned).unwrap().unwrap(), old);
    }

    #[test]
    fn a_partial_dispense_behavior_matcher_cannot_be_sent_to_26_3() {
        let _down = ids::renumbering(ServerVersion::V26_3.ids().unwrap(), ids::Way::Down);
        // One predicate, no exact matchers, component 45 with an empty compound.
        let pinned = bytes("010000000001002d0a00");
        assert!(write(component::CAN_BREAK, &pinned).unwrap().is_err());
    }

    #[test]
    fn nested_registry_ids_are_normalised_before_hashing_or_saving() {
        let mut entity = Writer::new();
        entity.varint(101); // 26.3 pig
        entity.nbt(&horizon_core::nbt::Tag::compound([(
            "NoAI",
            horizon_core::nbt::Tag::Byte(1),
        )]));
        let mut bees = Writer::new();
        bees.varint(1);
        bees.bytes(&entity.data);
        bees.varint(3);
        bees.varint(5);
        let mut instrument = Writer::new();
        instrument.varint(0); // direct holder
        instrument.varint(703); // 26.3 entity.generic.eat, as a sound holder
        instrument.f32(1.0);
        instrument.f32(64.0);
        instrument.varint(3);
        instrument.nbt(&horizon_core::nbt::Tag::compound([(
            "text",
            horizon_core::nbt::Tag::String("Horn".into()),
        )]));
        for (kind, old) in [
            (component::REPAIRABLE, bytes("02fa07")),
            (60, entity.data),                         // entity_data
            (79, bees.data),                           // bees
            (63, instrument.data),                     // instrument
            (76, bytes("01f60801000000000101020000")), // pot_decorations
        ] {
            let (kind, value) = normalise(kind, &old);
            let mut w = Writer::new();
            {
                let _down = ids::renumbering(ServerVersion::V26_3.ids().unwrap(), ids::Way::Down);
                crate::item::write_value(kind, &Component::Raw(value), &mut w);
            }
            assert_eq!(w.data, old, "component {kind}");
        }
    }
}
