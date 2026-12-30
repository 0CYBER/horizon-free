use super::{
    ATTACHMENTS_KEY, BIOME_STRATEGY, BLOCK_BIOME_STRATEGY, BackendContext, BlockState, Chunk,
    HashSet, NamedTag, PalettedContainer, Result, Tag, block_strategy, decode_after_sections,
    decode_saved_column, decode_structure_refs, encode_rest, fluid_id, number,
};
use horizon_core::paletted::Strategy;
use std::collections::HashMap;

/// Offline full-chunk import must not treat discarded Anvil data as a successful decode.
/// Light is recomputable; Horizon relights chunks when needed.
pub fn decode_saved_full_strict(root: &NamedTag, context: &BackendContext<'_>) -> Result<Chunk> {
    let tag = &root.tag;
    let Some(Tag::List(sections)) = tag.get("sections") else {
        return Err("missing or invalid sections list".into());
    };
    if tag
        .get("Status")
        .is_some_and(|status| !matches!(status, Tag::String(_)))
    {
        return Err("invalid chunk Status".into());
    }
    if tag
        .get("LastUpdate")
        .is_some_and(|value| integer(Some(value)).is_none())
    {
        return Err("invalid LastUpdate".into());
    }
    if tag
        .get("entities")
        .is_some_and(|entities| !matches!(entities, Tag::List(list) if list.is_empty()))
    {
        return Err(
            "legacy inline entities must be moved by the world upgrader before conversion".into(),
        );
    }
    let block_biomes = number(tag.get("DataVersion")).is_some_and(|v| v >= 5116);
    let mut seen = HashSet::new();
    for section in sections {
        let y = integer(section.get("Y"))
            .and_then(|y| i8::try_from(y).ok())
            .ok_or("invalid section Y")?;
        if !seen.insert(y) {
            return Err(format!("duplicate section Y {y}").into());
        }
        let Tag::Compound(fields) = section else {
            return Err("invalid section compound".into());
        };
        for (key, value) in fields {
            let name = key.to_string_lossy();
            match name.as_str() {
                "Y" => (),
                "BlockLight" | "SkyLight" => {
                    if !matches!(value, Tag::ByteArray(layer) if layer.len() == 2048) {
                        return Err(format!("section Y {y}: invalid {name} layer").into());
                    }
                }
                "block_states" | "biomes" => {
                    let inside = context.shape.has_section(i32::from(y));
                    if name == "block_states" {
                        check_palette(value, block_strategy(), |entry| {
                            if let Tag::Compound(fields) = entry
                                && fields.keys().any(|key| {
                                    !matches!(key.to_string_lossy().as_str(), "id" | "properties")
                                })
                            {
                                return Err("unsupported block state field".into());
                            }
                            let state = BlockState::from_nbt(entry)?;
                            let id = context
                                .registry
                                .saved_state_id(entry)
                                .ok_or_else(|| format!("unknown block state {}", state.name))?;
                            if !inside
                                && Some(id) != context.registry.default_state("minecraft:air")
                            {
                                return Err("block state outside the dimension height".into());
                            }
                            let resolved =
                                context.registry.state(id).ok_or("missing block state")?;
                            if state
                                .properties
                                .iter()
                                .any(|(key, value)| resolved.properties.get(key) != Some(value))
                            {
                                return Err(format!(
                                    "unresolved properties for block state {}",
                                    state.name
                                )
                                .into());
                            }
                            Ok(id.0)
                        })
                    } else {
                        let strategies: &[Strategy] = if block_biomes {
                            &[BLOCK_BIOME_STRATEGY, BIOME_STRATEGY]
                        } else {
                            &[BIOME_STRATEGY]
                        };
                        check_palette_any(value, strategies, |entry| {
                            if !inside {
                                return Err("biome outside the dimension height".into());
                            }
                            let Tag::String(name) = entry else {
                                return Err("biome name is not a string".into());
                            };
                            let name = name.to_string()?;
                            if !context.biomes.contains(&name) {
                                return Err(format!("unknown biome {name}").into());
                            }
                            Ok(u32::from(context.biomes.id(&name)))
                        })
                    }
                    .map_err(|error| format!("section Y {y} {name}: {error}"))?;
                }
                _ => return Err(format!("section Y {y}: unsupported field {name}").into()),
            }
        }
    }
    // Saved items stay as they are: the check below takes no loss.
    let chunk =
        decode_saved_column(root, context, None).ok_or("could not decode full Anvil chunk")?;
    let tables = context.tables.ok_or("strict decode requires SaveTables")?;
    check_ticks(tag, "block_ticks", (chunk.x, chunk.z), |name| {
        tables.block_ids.contains_key(name)
    })?;
    check_ticks(tag, "fluid_ticks", (chunk.x, chunk.z), |name| {
        fluid_id(name).is_some()
    })?;
    if let Some(Tag::Compound(refs)) = tag.get("structures").and_then(|s| s.get("References"))
        && refs
            .values()
            .any(|value| matches!(value, Tag::LongArray(starts) if !starts.is_empty()))
        && refs
            .iter()
            .any(|(id, value)| id.to_string().is_err() || !matches!(value, Tag::LongArray(_)))
    {
        return Err("invalid structure reference would be discarded".into());
    }
    check_block_entities(tag, &chunk, context)?;
    Ok(chunk)
}

fn integer(tag: Option<&Tag>) -> Option<i64> {
    match tag? {
        Tag::Byte(_) | Tag::Short(_) | Tag::Int(_) | Tag::Long(_) => number(tag),
        _ => None,
    }
}

fn check_palette(
    container: &Tag,
    strategy: Strategy,
    resolve: impl Fn(&Tag) -> Result<u32>,
) -> Result<()> {
    check_palette_any(container, &[strategy], resolve)
}

fn check_palette_any(
    container: &Tag,
    strategies: &[Strategy],
    resolve: impl Fn(&Tag) -> Result<u32>,
) -> Result<()> {
    let Some(Tag::List(palette)) = container.get("palette") else {
        return Err("missing or invalid palette list".into());
    };
    let max_entries = strategies
        .iter()
        .map(|strategy| strategy.entries())
        .max()
        .unwrap_or(0);
    if palette.len() > max_entries {
        return Err("palette has more entries than the section".into());
    }
    let data = match container.get("data") {
        Some(Tag::LongArray(data)) if palette.len() != 1 || data.is_empty() => {
            Some(data.iter().map(|&word| word as u64).collect::<Vec<_>>())
        }
        None => None,
        _ => return Err("invalid packed data".into()),
    };
    if let Tag::Compound(fields) = container
        && fields
            .keys()
            .any(|key| !matches!(key.to_string_lossy().as_str(), "palette" | "data"))
    {
        return Err("unsupported palette container field".into());
    }
    let palette = palette.iter().map(resolve).collect::<Result<Vec<_>>>()?;
    let mut first_error = None;
    for &strategy in strategies {
        if palette.len() > strategy.entries() {
            first_error
                .get_or_insert_with(|| "palette has more entries than the section".to_string());
            continue;
        }
        match PalettedContainer::from_packed(strategy, palette.clone(), data.as_deref()) {
            Ok(_) => return Ok(()),
            Err(error) => {
                first_error.get_or_insert_with(|| format!("invalid packed data: {error}"));
            }
        }
    }
    Err(first_error
        .unwrap_or_else(|| "invalid packed data".to_string())
        .into())
}

fn check_ticks(
    tag: &Tag,
    key: &str,
    chunk: (i32, i32),
    known: impl Fn(&str) -> bool,
) -> Result<()> {
    let Some(list) = tag.get(key) else {
        return Ok(());
    };
    let Tag::List(list) = list else {
        return Err(format!("invalid {key} list").into());
    };
    for (index, tick) in list.iter().enumerate() {
        let kind =
            super::text(tick.get("i")).ok_or_else(|| format!("{key}[{index}]: missing tick id"))?;
        if !known(&kind) {
            return Err(format!("{key}[{index}]: unknown tick id {kind}").into());
        }
        let int = |field| integer(tick.get(field)).and_then(|value| i32::try_from(value).ok());
        let (Some(x), Some(_), Some(z)) = (int("x"), int("y"), int("z")) else {
            return Err(format!("{key}[{index}]: invalid tick position").into());
        };
        if (x >> 4, z >> 4) != chunk {
            return Err(format!("{key}[{index}]: tick outside its chunk").into());
        }
        if tick.get("t").is_some() && int("t").is_none()
            || tick.get("p").is_some() && !int("p").is_some_and(|p| (-3..=3).contains(&p))
        {
            return Err(format!("{key}[{index}]: invalid tick delay or priority").into());
        }
        if let Tag::Compound(fields) = tick
            && fields.keys().any(|key| {
                !matches!(
                    key.to_string_lossy().as_str(),
                    "i" | "x" | "y" | "z" | "t" | "p"
                )
            })
        {
            return Err(format!("{key}[{index}]: unsupported tick field").into());
        }
    }
    Ok(())
}

/// Decode stored native rest NBT, checking block entities against the original tags.
pub fn decode_rest_strict(
    root: &NamedTag,
    chunk: &mut Chunk,
    context: &BackendContext<'_>,
) -> Result<()> {
    decode_structure_refs(&root.tag, chunk);
    // Saved items stay as they are: the check below takes no loss.
    decode_after_sections(root, chunk, context.registry, context.tables, None);
    check_block_entities(&root.tag, chunk, context)
}

fn check_block_entities(tag: &Tag, chunk: &Chunk, context: &BackendContext<'_>) -> Result<()> {
    let Some(entities) = tag.get("block_entities") else {
        return Ok(());
    };
    let Tag::List(entities) = entities else {
        return Err("invalid block_entities list".into());
    };
    if entities.is_empty() {
        return Ok(());
    }
    let exported = encode_rest(
        chunk,
        context.registry,
        context.biomes,
        context.tables,
        context.shape,
    );
    let Some(Tag::List(saved)) = exported.tag.get("block_entities") else {
        return Err("could not export block_entities".into());
    };
    let position = |entity: &Tag| {
        let int = |field| integer(entity.get(field)).and_then(|value| i32::try_from(value).ok());
        Some((int("x")?, int("y")?, int("z")?))
    };
    let mut saved_by_pos = HashMap::with_capacity(saved.len());
    for entity in saved {
        let pos = position(entity).ok_or("invalid exported block entity position")?;
        if saved_by_pos.insert(pos, entity).is_some() {
            return Err(format!("duplicate exported block entity at {pos:?}").into());
        }
    }
    let mut seen = HashSet::new();
    for entity in entities {
        let id = super::text(entity.get("id")).ok_or("missing block entity id")?;
        let pos =
            position(entity).ok_or_else(|| format!("invalid block entity position for {id}"))?;
        if !seen.insert(pos) {
            return Err(format!("duplicate block entity {id} at {pos:?}").into());
        }
        let saved = saved_by_pos.remove(&pos);
        if saved.is_none()
            && id.starts_with("minecraft:")
            && crate::block_entity_nbt::is_known_type(&id)
            && matches!(entity.get("keepPacked"), None | Some(Tag::Byte(0)))
            && (pos.0 >> 4, pos.2 >> 4) == (chunk.x, chunk.z)
            && context.shape.has_section(pos.1 >> 4)
            && matches!(entity, Tag::Compound(fields) if fields.iter().all(|(key, value)| {
                match key.to_string_lossy().as_str() {
                    "id" | "x" | "y" | "z" | "keepPacked" => true,
                    "Items" => matches!(value, Tag::List(items) if items.is_empty()),
                    "components" | ATTACHMENTS_KEY => matches!(value, Tag::Compound(map) if map.is_empty()),
                    _ => false,
                }
            }))
        {
            let state = chunk.block(pos.0 & 15, pos.1, pos.2 & 15);
            if let Some(block) = context.registry.state(state)
                && !crate::block_entity_types::valid(&block.name, &id).unwrap_or_else(|| {
                    context
                        .tables
                        .and_then(|tables| tables.block_entity.get(state.0 as usize))
                        .copied()
                        .unwrap_or(true)
                })
            {
                continue;
            }
        }
        let mut canonical = crate::block_entity_nbt::canonical(entity);
        if let Some(Tag::Compound(fields)) = &mut canonical {
            for key in [ATTACHMENTS_KEY, "horizon:stack_limit"] {
                if let Some(value) = entity.get(key)
                    && !(key == ATTACHMENTS_KEY
                        && matches!(value, Tag::Compound(map) if map.is_empty()))
                {
                    fields.insert(key.into(), value.clone());
                }
            }
        }
        if saved != Some(canonical.as_ref().unwrap_or(entity)) {
            return Err(
                format!("block entity {id} at {pos:?} would change or be discarded").into(),
            );
        }
    }
    if !saved_by_pos.is_empty() {
        return Err("unexpected exported block entity".into());
    }
    Ok(())
}
