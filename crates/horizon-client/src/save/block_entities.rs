use super::*;

/// Snapshot live block entities and custom names for a save batch without
/// mutating the world. Each map is visited once, retaining its iteration order
/// within each chunk (including repeated chunk coordinates in the input).
/// An empty batch skips both maps; one chunk uses the direct filter path.
pub fn chunks_with_block_entities<'a, N: std::hash::BuildHasher, E: std::hash::BuildHasher>(
    chunks: impl IntoIterator<Item = &'a Arc<Chunk>>,
    entities: &HashMap<(i32, i32, i32), crate::containers::BlockEntity, E>,
    names: &HashMap<(i32, i32, i32), Tag, N>,
) -> Vec<Chunk> {
    snapshot(chunks, entities, names, |_| None)
}
/// [`chunks_with_block_entities`] from the world's store, with the revision of
/// each block entity, so a `SaveDir` can reuse the tag it saved for one that has
/// not changed since.
pub fn chunks_with_revised_block_entities<'a, N: std::hash::BuildHasher>(
    chunks: impl IntoIterator<Item = &'a Arc<Chunk>>,
    entities: &crate::block_entities::BlockEntities,
    names: &HashMap<(i32, i32, i32), Tag, N>,
) -> Vec<Chunk> {
    let mut chunks = chunks.into_iter().peekable();
    let Some(chunk) = chunks.next() else {
        return Vec::new();
    };
    let revision = |p: &(i32, i32, i32)| entities.revision(p);
    if chunks.peek().is_none() {
        let mut positions = entities.in_chunk((chunk.x, chunk.z));
        // With at most one resident entry, the physical-column index can
        // preserve the global map's NBT list order without scanning it.
        // Taken entities are absent from both the index and the map.
        match (positions.next(), positions.next()) {
            (None, None) => return vec![snapshot_one(chunk, None, names, revision)],
            (Some(pos), None) => {
                if let Some(entry) = entities.get_key_value(pos) {
                    return vec![snapshot_one(chunk, Some(entry), names, revision)];
                }
            }
            _ => {}
        }
    }
    snapshot(
        std::iter::once(chunk).chain(chunks),
        entities,
        names,
        revision,
    )
}
fn snapshot_one<'a, N: std::hash::BuildHasher>(
    chunk: &Chunk,
    entries: impl IntoIterator<Item = (&'a (i32, i32, i32), &'a crate::containers::BlockEntity)>,
    names: &HashMap<(i32, i32, i32), Tag, N>,
    revision: impl Fn(&(i32, i32, i32)) -> Option<u64>,
) -> Chunk {
    let mut c = chunk.clone();
    let copies: Vec<_> = entries.into_iter().map(|(p, e)| (*p, e.clone())).collect();
    let revisions: Vec<_> = copies.iter().map(|(p, _)| revision(p)).collect();
    c.set_revised_block_entities(copies, revisions);
    c.block_names = names
        .iter()
        .filter(|(p, _)| p.0 >> 4 == c.x && p.2 >> 4 == c.z)
        .map(|(p, n)| (*p, n.clone()))
        .collect();
    c
}
pub(super) fn snapshot<'a, N: std::hash::BuildHasher, E: std::hash::BuildHasher>(
    chunks: impl IntoIterator<Item = &'a Arc<Chunk>>,
    entities: &HashMap<(i32, i32, i32), crate::containers::BlockEntity, E>,
    names: &HashMap<(i32, i32, i32), Tag, N>,
    revision: impl Fn(&(i32, i32, i32)) -> Option<u64>,
) -> Vec<Chunk> {
    let chunks: Vec<_> = chunks.into_iter().collect();
    if chunks.is_empty() {
        return Vec::new();
    }
    if let [chunk] = chunks.as_slice() {
        let entries = entities
            .iter()
            .filter(|(p, _)| p.0 >> 4 == chunk.x && p.2 >> 4 == chunk.z);
        return vec![snapshot_one(chunk, entries, names, revision)];
    }
    // Index only requested chunks, borrowing their entries so unsaved entities
    // are never cloned. Clone one chunk at a time for inventory cache locality.
    let mut grouped = crate::fast_hash::FxHashMap::<_, (Vec<_>, Vec<_>)>::default();
    grouped.reserve(chunks.len());
    for c in &chunks {
        grouped.entry((c.x, c.z)).or_default();
    }
    for (p, e) in entities {
        if let Some((entries, _)) = grouped.get_mut(&(p.0 >> 4, p.2 >> 4)) {
            entries.push((p, e));
        }
    }
    for (p, n) in names {
        if let Some((_, entries)) = grouped.get_mut(&(p.0 >> 4, p.2 >> 4)) {
            entries.push((p, n));
        }
    }
    chunks
        .into_iter()
        .map(|chunk| {
            let mut c = (**chunk).clone();
            let (entities, names) = &grouped[&(c.x, c.z)];
            let copies = entities.iter().map(|(p, e)| (**p, (*e).clone())).collect();
            c.set_revised_block_entities(copies, entities.iter().map(|(p, _)| revision(p)));
            c.block_names = names.iter().map(|(p, n)| (**p, (*n).clone())).collect();
            c
        })
        .collect()
}

/// Whether a mod block entity is temporarily out of the world for its tick.
pub fn block_entity_placeholder(entity: &crate::containers::BlockEntity) -> bool {
    matches!(entity, crate::containers::BlockEntity::Mod(m) if m.id().is_empty())
}

/// The block entity type ID for the block it sits in (a chest-like container
/// is a chest, trapped chest or barrel).
pub fn block_entity_id<'a>(e: &'a crate::containers::BlockEntity, block: &'a str) -> &'a str {
    let block = crate::block_entity_types::factory_block(block);
    match (e, block) {
        (
            crate::containers::BlockEntity::Chest(_),
            "minecraft:trapped_chest"
            | "minecraft:barrel"
            | "minecraft:dropper"
            | "minecraft:ender_chest",
        ) => block,
        (crate::containers::BlockEntity::Chest(_), b)
            if crate::containers::is_shulker_box_block(b) =>
        {
            "minecraft:shulker_box"
        }
        _ => e.id(),
    }
}
/// `block_entity_nbt::overlay`, then a container that now holds items loses its
/// loot table (vanilla clears it when the loot is generated into the container).
/// Fields vanilla computes while loading take the current value instead of the
/// loaded tag's: a trial spawner's normalised configs, a lectern's clamped
/// `Page` (written only with a book), and a beacon's `Levels` (never loaded, so
/// 0 until its tick recomputes the pyramid).
pub(super) fn merge_block_entity(original: &Tag, loaded: &Tag, current: &Tag) -> Tag {
    let mut merged = crate::block_entity_nbt::overlay(original, loaded, current);
    let has_items = matches!(current.get("Items"), Some(Tag::List(items)) if !items.is_empty());
    if has_items && let Tag::Compound(map) = &mut merged {
        PendingContainerLoot::clear_tags(map);
    }
    let computed: &[&str] = match crate::block_entity_nbt::id(current).as_deref() {
        Some("minecraft:trial_spawner") => &["normal_config", "ominous_config"],
        Some("minecraft:lectern") => &["Page"],
        Some("minecraft:beacon") => &["Levels"],
        // Both models now encode [] for an empty mod container, but an older
        // save may have omitted the field. Don't restore that omission.
        Some(id)
            if !id.starts_with("minecraft:")
                && matches!(current.get("Items"), Some(Tag::List(items)) if items.is_empty()) =>
        {
            &["Items"]
        }
        _ => &[],
    };
    if let Tag::Compound(map) = &mut merged {
        for key in computed {
            match current.get(key) {
                Some(value) => {
                    map.insert((*key).into(), value.clone());
                }
                None => {
                    map.remove(&(*key).into());
                }
            }
        }
    }
    merged
}
/// `BlockDataAccessor.getData` (`BlockEntity.saveWithFullMetadata`): the tag
/// `data get block` shows and `data merge block` changes, without the
/// chunk-only `keepPacked`, and with the fields Horizon keeps outside its
/// model: a container's `lock` (`LockCode`), from the tag it was loaded or set
/// with.
pub fn block_entity_data(
    p: (i32, i32, i32),
    e: &crate::containers::BlockEntity,
    block: &str,
    lock: Option<&Tag>,
) -> Tag {
    let mut tag = block_entity_encode::encode(p, e, block);
    if let Tag::Compound(map) = &mut tag {
        map.remove(&"keepPacked".into());
        if let Some(lock) = lock {
            map.insert("lock".into(), lock.clone());
        }
    }
    tag
}
/// Decode command NBT with the live item and data-component registries.
pub fn normalize_block_entity_components(
    tag: &mut Tag,
    registry: &horizon_client_core::registries::Registries,
) {
    let items = if registry.items.is_empty() {
        registry.ids("minecraft:item")
    } else {
        &registry.items
    };
    let tags = registry.tags("minecraft:item");
    normalize_block_entity_component_map(
        tag,
        Some(registry),
        &|registry_id, id| {
            if registry_id == "minecraft:item" {
                return match id.strip_prefix('#') {
                    Some(tag) => tags.iter().any(|id| id == tag),
                    None => items.is_empty() || items.iter().any(|item| item == id),
                };
            }
            // Command registries carry the world's active enchantment IDs.
            if registry_id == "minecraft:enchantment"
                && !id.starts_with('#')
                && !registry.enchantments.is_empty()
            {
                return registry
                    .enchantments
                    .iter()
                    .any(|enchantment| enchantment == id);
            }
            known_block_entity_holder(Some(registry), registry_id, id)
        },
        |id, value| {
            if !id.starts_with("minecraft:") {
                return true;
            }
            match horizon_command::item::decoded_component_value(id, value, registry) {
                Ok(decoded) => {
                    *value = decoded;
                    true
                }
                Err(_) => false,
            }
        },
    );
}

pub(super) fn normalize_block_entity_component_map(
    tag: &mut Tag,
    registry: Option<&horizon_client_core::registries::Registries>,
    known_holder: &dyn Fn(&str, &str) -> bool,
    mut decode_value: impl FnMut(&str, &mut Tag) -> bool,
) {
    // Most saved block entities carry no components map; the `Tag::get` check
    // reuses a thread-local key, so the allocating key below is built only
    // when the mutable lookup can succeed.
    if tag.get("components").is_none() {
        return;
    }
    let Tag::Compound(tag) = tag else { return };
    let Some(input) = tag.get_mut(&"components".into()) else {
        return;
    };
    let component_types = registry.map_or(&[][..], |registry| {
        registry.ids("minecraft:data_component_type")
    });
    let mut components = crate::block_entity_nbt::stored_components(
        Some(input),
        known_holder,
        component_types,
        &|source, input| valid_block_entity_nbt_source(source, input, registry),
    );
    components.retain(|key, value| {
        let id = key.to_string_lossy();
        known_block_entity_holder(registry, "minecraft:data_component_type", &id)
            && decode_value(&id, value)
    });
    *input = Tag::Compound(components);
}

pub(super) fn valid_block_entity_nbt_source(
    source: &str,
    input: &str,
    registry: Option<&horizon_client_core::registries::Registries>,
) -> bool {
    use horizon_command::{ArgType, Reader};
    let empty_registry;
    let registry = match registry {
        Some(registry) => registry,
        None => {
            empty_registry = horizon_client_core::registries::Registries::default();
            &empty_registry
        }
    };
    let mut reader = Reader::new(input);
    let valid = match source {
        "block" => ArgType::BlockPos.parse(&mut reader, registry).is_ok(),
        "entity" => horizon_command::selector::parse(&mut reader, registry, true).is_ok(),
        _ => false,
    };
    valid && !reader.can_read()
}

pub(super) fn known_block_entity_holder(
    registry: Option<&horizon_client_core::registries::Registries>,
    registry_id: &str,
    id: &str,
) -> bool {
    let Some(registry) = registry else {
        return true;
    };
    match registry_id {
        "minecraft:data_component_type" => {
            registry.persistent_components.is_empty()
                || registry
                    .persistent_components
                    .iter()
                    .any(|component| component == id)
                || horizon_protocol::item::custom::id(id).is_some()
        }
        "minecraft:attribute" | "minecraft:mob_effect" | "minecraft:potion"
            if id.starts_with("minecraft:") =>
        {
            let ids = registry.ids(registry_id);
            ids.is_empty() || ids.iter().any(|known| known == id)
        }
        // Dynamic registries and tags can include world-pack entries beyond the export.
        _ => true,
    }
}

/// Add the explicit component map to a tag encoded from the live model.
pub fn write_stored_block_entity_components(
    tag: &mut Tag,
    e: &crate::containers::BlockEntity,
    source: Option<&Tag>,
) {
    use crate::containers::BlockEntity;
    if matches!(
        e,
        BlockEntity::Banner(_) | BlockEntity::CopperGolemStatue(_) | BlockEntity::Mod(_)
    ) {
        return;
    }
    if let Some(source) = source
        && source.get("id") == tag.get("id")
        && let Some(components @ Tag::Compound(_)) = source.get("components")
        && let Tag::Compound(map) = tag
    {
        map.insert("components".into(), components.clone());
    }
}
/// `BlockEntity.saveWithFullMetadata` for a modelled entity: the model's
/// fields plus what Horizon keeps only in the tag it was loaded with (the
/// `components` a type stores, a container's `lock`, other unmodelled keys),
/// merged the way a chunk save merges them. `source` is that loaded tag,
/// `custom_name` is `BaseContainerBlockEntity.name` and `lock` is its
/// `LockCode`; the result omits the chunk-only `keepPacked`.
pub fn full_block_entity_data(
    p: (i32, i32, i32),
    e: &crate::containers::BlockEntity,
    block: &str,
    source: Option<&Tag>,
    custom_name: Option<&Tag>,
    lock: Option<&Tag>,
) -> Tag {
    let mut current = block_entity_data(p, e, block, lock);
    if let Some(name) = custom_name
        && let Tag::Compound(map) = &mut current
    {
        map.insert("CustomName".into(), name.clone());
    }
    let merged = match source {
        Some(original)
            if crate::block_entity_nbt::id(original) == crate::block_entity_nbt::id(&current) =>
        {
            let loaded = decode_block_entity(original).map_or_else(
                || current.clone(),
                |(q, e)| {
                    let mut loaded = block_entity_encode::encode(q, &e, block);
                    if !matches!(
                        e,
                        crate::containers::BlockEntity::Banner(_)
                            | crate::containers::BlockEntity::Sign(_)
                            | crate::containers::BlockEntity::Mod(_)
                    ) && let Some(name) = original
                        .get("CustomName")
                        .and_then(crate::block_entity_nbt::component)
                        && let Tag::Compound(map) = &mut loaded
                    {
                        // BaseContainerBlockEntity.loadAdditional: the
                        // external name is also part of the loaded model. Its
                        // removal must win over the source overlay.
                        map.insert("CustomName".into(), name);
                    }
                    loaded
                },
            );
            merge_block_entity(original, &loaded, &current)
        }
        _ => current,
    };
    let mut saved = crate::block_entity_nbt::canonical(&merged).unwrap_or(merged);
    if let Tag::Compound(map) = &mut saved {
        map.remove(&"keepPacked".into());
    }
    saved
}
/// `BannerBlockEntity.loadAdditional` (and the `components` a block entity keeps).
pub fn decode_banner(tag: &Tag) -> crate::containers::Banner {
    crate::containers::Banner {
        layers: crate::banner::layers_from_nbt(tag.get("patterns")),
        // `parseCustomNameSafe`: the component codec keeps a name's style.
        name: tag.get("CustomName").and_then(nbt_component),
        components: match tag.get("components") {
            Some(Tag::Compound(c)) => c.clone(),
            _ => Compound::new(),
        },
    }
}
/// `TheEndGatewayBlockEntity.loadAdditional`.
pub fn decode_end_gateway(tag: &Tag) -> crate::containers::EndGateway {
    crate::containers::EndGateway {
        age: number(tag.get("Age")).unwrap_or(0),
        exit_portal: tag
            .get("exit_portal")
            .and_then(crate::block_entity_nbt::gateway_exit),
        exact_teleport: crate::entity_nbt::flag(tag, "ExactTeleport"),
    }
}
/// A mod's block entity: its compound without `id` and the position, and
/// its `Items` as slots (`ContainerHelper.loadAllItems`; the game sizes them
/// to the block's container when it uses them). `Items` that are not an item
/// list saved exactly so stay the mod's own.
pub(super) fn decode_mod_block_entity(
    id: String,
    tag: &Tag,
) -> Option<crate::containers::ModBlockEntity> {
    let Tag::Compound(map) = tag else {
        return None;
    };
    let mut nbt = map.clone();
    for key in ["id", "x", "y", "z"] {
        nbt.remove(&key.into());
    }
    // The shapes it published for its block live beside its data, never in it. Only a
    // well-formed record is taken: anything else under the key stays the mod's own.
    let shapes_key = crate::containers::SHAPES_KEY.into();
    let shapes = match nbt.get(&shapes_key) {
        Some(Tag::Compound(tag)) => {
            crate::containers::PublishedShapes::from_tag(tag).map(std::sync::Arc::new)
        }
        _ => None,
    };
    if shapes.is_some() {
        nbt.remove(&shapes_key);
    }
    // `Slot` is a byte: 256 slots at most.
    let items_key = "Items".into();
    let mut items = decode_items(nbt.get(&items_key), 256);
    let encoded = encode_items(&items);
    let equivalent = nbt.get(&items_key).is_some_and(|original| {
        if original == &encoded {
            return true;
        }
        let mut original = original.clone();
        let mut encoded = encoded;
        strip_provenance(&mut original);
        strip_provenance(&mut encoded);
        original == encoded
    });
    if equivalent {
        nbt.remove(&"Items".into());
        while items.last().is_some_and(Option::is_none) {
            items.pop();
        }
    } else {
        items.clear();
        if let Some(items) = nbt.get_mut(&items_key) {
            strip_provenance(items);
        }
    }
    let mut entity = crate::containers::ModBlockEntity::new(
        id,
        crate::containers::ModBlockEntityFields {
            nbt,
            items,
            data: Vec::new(),
        },
    );
    entity.set_shapes(shapes);
    Some(entity)
}
/// Whether a compound key is `key_text`, compared unit-wise so a walk over a
/// saved tag allocates no key string per entry.
pub(super) fn key_is(key: &JavaString, key_text: &str) -> bool {
    if key_text.is_ascii() {
        key.0.len() == key_text.len()
            && key
                .0
                .iter()
                .zip(key_text.bytes())
                .all(|(&unit, byte)| unit == u16::from(byte))
    } else {
        key.0.iter().copied().eq(key_text.encode_utf16())
    }
}
// The raw block-entity overlay can reach /data and chunk packets.
#[doc(hidden)]
pub fn strip_provenance(tag: &mut Tag) {
    // The id check reads through `Tag::get`, which reuses a thread-local key,
    // and the removal retains rather than building the stack-id key string.
    if matches!(tag.get("id"), Some(Tag::String(_)))
        && let Tag::Compound(map) = tag
    {
        map.retain(|key, _| !key_is(key, horizon_items::item_nbt::STACK_ID_NBT_KEY));
    }
    match tag {
        Tag::Compound(map) => {
            for (key, value) in map {
                if !key_is(key, "minecraft:custom_data") {
                    strip_provenance(value);
                }
            }
        }
        Tag::List(items) => items.iter_mut().for_each(strip_provenance),
        _ => {}
    }
}

pub fn decode_block_entity(tag: &Tag) -> Option<((i32, i32, i32), crate::containers::BlockEntity)> {
    use crate::containers::BlockEntity;
    let int = |k: &str| tag.get(k).and_then(crate::nbt_path::int_value); // getIntOr
    let id = text(tag.get("id"))?;
    let pos = (int("x")?, int("y")?, int("z")?);
    if id.contains(':') && !id.starts_with("minecraft:") {
        return Some((
            pos,
            BlockEntity::Mod(Box::new(decode_mod_block_entity(id, tag)?)),
        ));
    }
    if id == "minecraft:end_gateway" {
        return Some((pos, BlockEntity::EndGateway(decode_end_gateway(tag))));
    }
    if id == "minecraft:jukebox" {
        let record = tag.get("RecordItem").and_then(item_from_nbt);
        let clock = number(tag.get("ticks_since_song_started"));
        // `JukeboxBlockEntity.loadAdditional` -> `setSongWithoutPlaying`: only a
        // saved clock brings a song back, and it comes back without playing.
        let clocked = record.is_some() && clock.is_some();
        return Some((
            pos,
            BlockEntity::Jukebox(crate::containers::Jukebox {
                items: [record],
                ticks: clock.unwrap_or(0),
                song_clock_present: clocked,
                playing: clocked,
                loaded_clock: clocked,
                playlist_slot: int("playlist_position"),
            }),
        ));
    }
    if id == "minecraft:creaking_heart" {
        let heart = crate::containers::CreakingHeart {
            creaking: uuid_from_tag(tag.get("creaking")).map(|uuid| (None, uuid)),
            ..Default::default()
        };
        return Some((pos, BlockEntity::CreakingHeart(Box::new(heart))));
    }
    if id == "minecraft:lectern" {
        // `LecternBlockEntity.loadAdditional`: the page is
        // `LecternBlockEntity.getPageInRange(Page)` =
        // `Math.clamp(Page, 0, Math.max(getPageCount(book) - 1, 0))`, so a
        // stored page before the book's first page or past its last comes
        // back as the page the block holds. No book, or a book with no
        // pages, counts 0 pages: the maximum is then 0, and the page is 0.
        let book = tag.get("Book").and_then(item_from_nbt);
        let count = book.as_ref().map_or(0, crate::menu::book_pages) as i32;
        let lectern = crate::containers::Lectern {
            book,
            page: int("Page").unwrap_or(0).max(0).min((count - 1).max(0)),
        };
        return Some((pos, BlockEntity::Lectern(lectern)));
    }
    if id == "minecraft:banner" {
        return Some((pos, BlockEntity::Banner(decode_banner(tag))));
    }
    if id == "minecraft:beacon" {
        let beacon = crate::containers::Beacon {
            // BeaconBlockEntity.loadAdditional never reads `Levels`: updateBase sets them.
            primary: text(tag.get("primary_effect")),
            secondary: text(tag.get("secondary_effect")),
            last_check_y: i32::MIN / 2,
            ..Default::default()
        };
        return Some((pos, BlockEntity::Beacon(Box::new(beacon))));
    }
    // A skull's block entity id is not its block's name (every head block).
    if id == "minecraft:skull" {
        return Some((
            pos,
            BlockEntity::Skull(crate::containers::Skull::new(
                tag.get("profile").cloned(),
                text(tag.get("note_block_sound")),
                tag.get("custom_name")
                    .and_then(crate::block_entity_nbt::component),
            )),
        ));
    }
    // A spawner's block entity id is not its block's name.
    let block = match id.as_str() {
        "minecraft:mob_spawner" => "minecraft:spawner",
        other => other,
    };
    let mut entity = BlockEntity::for_block(block)?;
    match &mut entity {
        BlockEntity::Chest(items) => {
            // Randomizable containers reset their inventory, then load Items only
            // when tryLoadLootTable did not read a valid loot-table key.
            let has_table = text(tag.get("LootTable"))
                .and_then(|id| horizon_client_core::identifier::normalize_id(&id))
                .is_some();
            if !has_table {
                *items = decode_items(tag.get("Items"), items.len());
            }
        }
        BlockEntity::Furnace(f) => {
            let mut items = decode_items(tag.get("Items"), 3);
            f.items = [items[0].take(), items[1].take(), items[2].take()];
            f.lit_remaining = int("lit_time_remaining").unwrap_or(0);
            f.lit_total = int("lit_total_time").unwrap_or(0);
            f.cooking_timer = int("cooking_time_spent").unwrap_or(0);
            f.cooking_total = int("cooking_total_time").unwrap_or(0);
            if let Some(speed) = float(tag.get("speed_multiplier")) {
                f.speed = speed as f32;
            }
            // A save without it owes nothing: the field is newer than some worlds.
            if let Some(Tag::Compound(used)) = tag.get("RecipesUsed") {
                for (id, count) in used {
                    let count = match count {
                        Tag::Int(n) => *n,
                        _ => continue,
                    };
                    // Saves from before the key was namespaced hold both forms of an id.
                    *f.recipes_used
                        .entry(crate::containers::recipe_used_key(&id.to_string_lossy()))
                        .or_insert(0) += count.max(0) as u32;
                }
            }
        }
        BlockEntity::Brewing(b) => {
            let mut items = decode_items(tag.get("Items"), 5);
            b.items = [
                items[0].take(),
                items[1].take(),
                items[2].take(),
                items[3].take(),
                items[4].take(),
            ];
            b.brew_time = int("BrewTime").unwrap_or(0);
            b.total_brew_time = int("total_brew_time").unwrap_or(400);
            if b.brew_time > 0 {
                b.ingredient = b.items[3].as_ref().map(|s| s.item.clone());
            }
            b.fuel = int("Fuel").unwrap_or(0);
            b.total_fuel = int("total_fuel").unwrap_or(20);
            b.speed = float(tag.get("speed_multiplier")).map_or(1.0, |v| v as f32);
        }
        BlockEntity::Brushable(b) => {
            b.loot_table = tag.get("LootTable").cloned();
            b.table_seed_tag = tag.get("LootTableSeed").cloned();
            b.item = if b.loot_table.is_none() {
                tag.get("item").and_then(item_from_nbt)
            } else {
                None
            };
            b.hit_direction = int("hit_direction").filter(|v| (0..=5).contains(v));
        }
        BlockEntity::Sign(sign) => sign.decode(tag),
        BlockEntity::Sculk(s) => s.load(tag),
        BlockEntity::Shelf(shelf) => {
            for (slot, item) in decode_items(tag.get("Items"), 3).into_iter().enumerate() {
                shelf.items[slot] = item;
            }
            shelf.align_to_bottom = int("align_items_to_bottom").unwrap_or(0) != 0;
        }
        // ChiseledBookShelfBlockEntity.loadAdditional.
        BlockEntity::ChiseledBookshelf(b) => {
            for (slot, item) in decode_items(tag.get("Items"), 6).into_iter().enumerate() {
                b.items[slot] = item;
            }
            b.last_slot = int("last_interacted_slot").unwrap_or(-1);
        }
        // CampfireBlockEntity.loadAdditional: missing time arrays stay zeros.
        BlockEntity::Campfire(c) => {
            for (slot, item) in decode_items(tag.get("Items"), 4).into_iter().enumerate() {
                c.items[slot] = item;
            }
            let ints = |key: &str| match tag.get(key) {
                Some(Tag::IntArray(v)) => std::array::from_fn(|i| v.get(i).copied().unwrap_or(0)),
                _ => [0; 4],
            };
            c.progress = ints("CookingTimes");
            c.total = ints("CookingTotalTimes");
        }
        BlockEntity::Crafter(c) => {
            for (slot, item) in decode_items(tag.get("Items"), 9).into_iter().enumerate() {
                c.items[slot] = item;
            }
            if let Some(Tag::IntArray(slots)) = tag.get("disabled_slots") {
                for &slot in slots {
                    if (0..9).contains(&slot) && c.items[slot as usize].is_none() {
                        c.disabled[slot as usize] = true;
                    }
                }
            }
            c.triggered = int("triggered").unwrap_or(0);
            c.state_triggered = None;
            c.crafting_ticks = int("crafting_ticks_remaining").unwrap_or(0);
        }
        // PotentSulfurBlockEntity.loadAdditional.
        BlockEntity::PotentSulfur(sulfur) => {
            if let Some(countdown) = int("countdown") {
                sulfur.waiting_countdown = countdown;
            }
        }
        BlockEntity::Jukebox(_)
        | BlockEntity::Beacon(_)
        | BlockEntity::Lectern(_)
        | BlockEntity::Banner(_)
        | BlockEntity::CreakingHeart(_)
        | BlockEntity::EndGateway(_)
        | BlockEntity::Skull(_)
        | BlockEntity::DaylightDetector
        | BlockEntity::Bell
        | BlockEntity::EndPortal
        | BlockEntity::EnchantingTable
        | BlockEntity::Mod(_) => {}
        // ConduitBlockEntity.loadAdditional: EntityReference.read through
        // UUIDUtil.CODEC, an int array of four.
        BlockEntity::Conduit(target) => {
            *target = match tag.get("Target") {
                Some(Tag::IntArray(v)) if v.len() == 4 => Some([v[0], v[1], v[2], v[3]]),
                _ => None,
            };
        }
        // `BlockEntity.loadAdditional`: the components the block entity keeps.
        BlockEntity::CopperGolemStatue(components) => {
            *components = match tag.get("components") {
                Some(Tag::Compound(c)) => c.clone(),
                _ => Compound::new(),
            };
        }
        BlockEntity::Spawner(s) => **s = crate::mobs::spawner::Spawner::load(tag),
        BlockEntity::TrialSpawner(s) => **s = crate::mobs::trial_spawner::TrialSpawner::load(tag),
        BlockEntity::Vault(v) => **v = crate::vault::Vault::load(tag),
        BlockEntity::Beehive(h) => **h = crate::beehive::Beehive::from_nbt(tag),
        BlockEntity::CommandBlock(c) => **c = crate::command_block::CommandBlock::load(tag),
        BlockEntity::StructureBlock(b) => **b = crate::structure_block::StructureBlock::load(tag),
        BlockEntity::TestBlock(b) => **b = crate::test_block::TestBlock::load(tag),
        BlockEntity::TestInstanceBlock(b) => b.load(tag),
        // The state is not known here (Game::decode_block_entity_at applies it).
        BlockEntity::JigsawBlock(b) => {
            **b = crate::jigsaw_block::JigsawBlock::load(
                tag,
                crate::jigsaw_block::JointType::Rollable,
            )
        }
    }
    Some((pos, entity))
}
