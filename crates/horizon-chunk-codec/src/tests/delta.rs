use super::*;

fn dense_chunk() -> Chunk {
    let mut chunk = chest_chunk();
    chunk.lit = true;
    chunk.light_loaded = true;
    let first = chunk.min_y();
    for index in 0..chunk.sections.len() as i32 {
        chunk.set(1, first + index * 16, 1, 1);
    }
    chunk
}

fn take_full(save: &PreparedSave) -> &[u8] {
    match &save.record {
        SaveRecord::Full(bytes) => bytes,
        SaveRecord::Delta(_) => panic!("expected a full record"),
    }
}

fn take_delta(save: &PreparedSave) -> &[u8] {
    match &save.record {
        SaveRecord::Delta(bytes) => bytes,
        SaveRecord::Full(_) => panic!("expected a delta record"),
    }
}

fn save_base(tracker: &mut DeltaCodec<'_>, chunk: &Chunk) -> Vec<u8> {
    let save = tracker.encode(chunk, None).unwrap();
    let base = take_full(&save).to_vec();
    tracker.confirm_durable(save);
    base
}

fn assert_export(expected: &Chunk, actual: &Chunk) {
    assert_eq!(nbt_bytes(&export(expected)), nbt_bytes(&export(actual)));
}

#[test]
fn repeated_full_and_delta_saves_keep_revised_block_entity_nbt() {
    let mut chunk = dense_chunk();
    let entities = std::mem::take(&mut chunk.block_entities);
    chunk.set_revised_block_entities(entities, [Some(1)]);
    let writer = ChunkCodec::new(context(), Codec::None).unwrap();
    let mut tracker = DeltaCodec::new(context(), Codec::None).unwrap();
    let base = save_base(&mut tracker, &chunk);
    for _ in 0..3 {
        let full_record = writer.encode_chunk(&chunk, None).unwrap();
        assert_export(&chunk, &full(&writer, &full_record));
        let delta = tracker.encode(&chunk, None).unwrap();
        let decoded = writer
            .decode_with_delta(&base, Some(take_delta(&delta)))
            .unwrap();
        assert_export(&chunk, &decoded);
        tracker.confirm_durable(delta);
    }
}

#[test]
fn delta_round_trip_replaces_blocks_biomes_light_and_rest() {
    let mut tracker = DeltaCodec::new(context(), Codec::None).unwrap();
    let reader = ChunkCodec::new(context(), Codec::default()).unwrap();
    let mut chunk = dense_chunk();
    let base = save_base(&mut tracker, &chunk);
    let first = chunk.min_y();
    chunk.set(3, first, 3, 1);
    let section = Arc::make_mut(&mut chunk.sections[9]);
    let plains = u32::from(context().biomes.id("minecraft:plains"));
    let desert = u32::from(context().biomes.id("minecraft:desert"));
    section.biomes.set(
        1,
        if section.biomes.get(1) == plains {
            desert
        } else {
            plains
        },
    );
    section.light = Light::Uniform(0x8f);
    let extras = Arc::make_mut(chunk.saved.as_mut().unwrap());
    extras.block_ticks[0].delay += 1;
    extras.fluid_ticks.clear();
    chunk.block_entities.clear();
    let save = tracker.encode(&chunk, None).unwrap();
    let delta = take_delta(&save);
    assert_eq!(&delta[54..57], &[1, 2, 0]);
    assert_ne!(&base[15..23], &[0; 8]);
    assert_eq!(&base[15..23], &delta[15..23]);
    let decoded = reader.decode_with_delta(&base, Some(delta)).unwrap();
    assert_eq!(decoded.sections[9].light.get(0), 0x8f);
    assert_export(&chunk, &decoded);
}

#[test]
fn latest_delta_is_cumulative_after_save_and_reload() {
    let mut tracker = DeltaCodec::new(context(), Codec::None).unwrap();
    let reader = ChunkCodec::new(context(), Codec::None).unwrap();
    let mut chunk = dense_chunk();
    let base = save_base(&mut tracker, &chunk);
    let first = chunk.min_y();
    chunk.set(3, first, 3, 1);
    let first_save = tracker.encode(&chunk, None).unwrap();
    let first_delta = take_delta(&first_save).to_vec();
    tracker.confirm_durable(first_save);
    chunk.set(3, first + 16, 3, 1);
    let next = tracker.encode(&chunk, None).unwrap();
    let latest = take_delta(&next);
    assert_eq!(latest[54], 3);
    assert_export(
        &chunk,
        &reader.decode_with_delta(&base, Some(latest)).unwrap(),
    );

    let mut tracker = DeltaCodec::new(context(), Codec::None).unwrap();
    let mut reloaded = tracker.decode_durable(&base, Some(&first_delta)).unwrap();
    reloaded.set(4, first + 32, 4, 1);
    let save = tracker.encode(&reloaded, None).unwrap();
    let latest = take_delta(&save);
    assert_eq!(latest[54], 5);
    assert_export(
        &reloaded,
        &reader.decode_with_delta(&base, Some(latest)).unwrap(),
    );
}

#[test]
fn thresholds_replace_the_base() {
    let mut tracker = DeltaCodec::new(context(), Codec::None).unwrap();
    let mut chunk = dense_chunk();
    let base = save_base(&mut tracker, &chunk);
    let first = chunk.min_y();
    for index in 0..8 {
        chunk.set(3, first + index * 16, 3, 1);
    }
    let save = tracker.encode(&chunk, None).unwrap();
    assert_eq!(take_delta(&save)[54], 255);
    tracker.confirm_durable(save);
    chunk.set(3, first + 128, 3, 1);
    let save = tracker.encode(&chunk, None).unwrap();
    assert_ne!(&take_full(&save)[15..23], &base[15..23]);

    tracker.forget((chunk.x, chunk.z));
    let mut small = empty();
    save_base(&mut tracker, &small);
    small.set(3, first, 3, 1);
    take_full(&tracker.encode(&small, None).unwrap());
}

#[test]
fn empty_mask_updates_ticks_and_equal_new_arc_still_counts() {
    let mut tracker = DeltaCodec::new(context(), Codec::None).unwrap();
    let reader = ChunkCodec::new(context(), Codec::None).unwrap();
    let mut chunk = dense_chunk();
    let base = save_base(&mut tracker, &chunk);
    Arc::make_mut(chunk.saved.as_mut().unwrap())
        .block_ticks
        .clear();
    let save = tracker.encode(&chunk, None).unwrap();
    let delta = take_delta(&save);
    assert_eq!(&delta[54..57], &[0; 3]);
    assert_export(
        &chunk,
        &reader.decode_with_delta(&base, Some(delta)).unwrap(),
    );
    tracker.confirm_durable(save);
    chunk.sections[4] = Arc::new((*chunk.sections[4]).clone());
    let save = tracker.encode(&chunk, None).unwrap();
    assert_eq!(take_delta(&save)[54], 16);
    tracker.confirm_durable(save);
    chunk.lit = false;
    take_full(&tracker.encode(&chunk, None).unwrap());
}

#[test]
fn replacement_waits_for_its_own_sync_and_makes_old_delta_stale() {
    let mut tracker = DeltaCodec::new(context(), Codec::None).unwrap();
    let reader = ChunkCodec::new(context(), Codec::None).unwrap();
    let mut chunk = dense_chunk();
    let first = chunk.min_y();
    let old_base = save_base(&mut tracker, &chunk);
    chunk.set(3, first, 3, 1);
    let old = tracker.encode(&chunk, None).unwrap();
    let old_delta = take_delta(&old).to_vec();
    tracker.confirm_durable(old);
    let synced = chunk.clone();
    chunk.set(3, first, 3, 0);
    for index in 1..10 {
        chunk.set(3, first + index * 16, 3, 1);
    }
    let replacement = tracker.encode(&chunk, None).unwrap();
    let latest = tracker.encode(&chunk, None).unwrap();
    tracker.confirm_durable(replacement);
    let next = tracker.encode(&chunk, None).unwrap();
    tracker.confirm_durable(latest);
    let new_base = take_full(&next).to_vec();
    assert_export(
        &synced,
        &reader
            .decode_with_delta(&old_base, Some(&old_delta))
            .unwrap(),
    );
    assert_export(
        &chunk,
        &reader
            .decode_with_delta(&new_base, Some(&old_delta))
            .unwrap(),
    );
    tracker.confirm_durable(next);
    chunk.set(4, first, 4, 1);
    let save = tracker.encode(&chunk, None).unwrap();
    assert_export(
        &chunk,
        &reader
            .decode_with_delta(&new_base, Some(take_delta(&save)))
            .unwrap(),
    );
}

#[test]
fn wrong_tables_missing_base_and_damaged_deltas_are_errors() {
    let mut tracker = DeltaCodec::new(context(), Codec::None).unwrap();
    let reader = ChunkCodec::new(context(), Codec::None).unwrap();
    let mut chunk = dense_chunk();
    let base = save_base(&mut tracker, &chunk);
    chunk.set(3, chunk.min_y(), 3, 1);
    let save = tracker.encode(&chunk, None).unwrap();
    let delta = take_delta(&save);
    assert_error(&reader, delta, "requires a full base");
    assert!(reader.decode_with_delta(&[], Some(delta)).is_err());
    assert!(reader.decode_with_delta(&base, Some(&base)).is_err());
    for offset in [11, 30, 38, 46] {
        let mut wrong = delta.to_vec();
        wrong[offset] ^= 1;
        signed(&mut wrong);
        let error = reader.decode_with_delta(&base, Some(&wrong)).err().unwrap();
        assert!(error.to_string().contains("ID tables differ"));
    }
    for length in [0, 1, 54, delta.len() / 2, delta.len() - 1] {
        assert!(
            reader
                .decode_with_delta(&base, Some(&delta[..length]))
                .is_err()
        );
    }
    let mut damaged = delta.to_vec();
    damaged[54] ^= 2;
    assert!(reader.decode_with_delta(&base, Some(&damaged)).is_err());
    signed(&mut damaged);
    assert!(reader.decode_with_delta(&base, Some(&damaged)).is_err());
}

#[test]
fn durable_load_cannot_replace_a_pending_full_write() {
    let mut tracker = DeltaCodec::new(context(), Codec::None).unwrap();
    let chunk = dense_chunk();
    let base = save_base(&mut tracker, &chunk);
    let mut replacement = chunk;
    replacement.lit = false;
    let pending = tracker.encode(&replacement, None).unwrap();
    take_full(&pending);

    tracker.decode_durable(&base, None).unwrap();
    tracker.confirm_durable(pending);
    replacement.set(3, replacement.min_y(), 3, 1);
    take_full(&tracker.encode(&replacement, None).unwrap());
}

#[test]
fn another_tracker_cannot_confirm_a_pending_base() {
    let mut tracker = DeltaCodec::new(context(), Codec::None).unwrap();
    let mut other = DeltaCodec::new(context(), Codec::None).unwrap();
    let chunk = dense_chunk();
    take_full(&tracker.encode(&chunk, None).unwrap());
    tracker.confirm_durable(other.encode(&chunk, None).unwrap());
    take_full(&tracker.encode(&chunk, None).unwrap());
}

#[test]
fn load_between_planning_and_encoding_invalidates_the_reservation() {
    let mut tracker = DeltaCodec::new(context(), Codec::None).unwrap();
    let chunk = dense_chunk();
    let base = save_base(&mut tracker, &chunk);
    let mut replacement = chunk.clone();
    replacement.lit = false;
    let plan = tracker.plan(&replacement, None);

    tracker.decode_durable(&base, None).unwrap();
    let prepared = plan.encode().unwrap();
    take_full(&prepared);
    tracker.confirm_durable(prepared);
    take_full(&tracker.encode(&replacement, None).unwrap());
}

#[test]
fn load_during_a_delta_plan_makes_the_next_save_full() {
    let mut tracker = DeltaCodec::new(context(), Codec::None).unwrap();
    let mut chunk = dense_chunk();
    let base = save_base(&mut tracker, &chunk);
    chunk.set(3, chunk.min_y(), 3, 1);
    let plan = tracker.plan(&chunk, None);

    tracker.decode_durable(&base, None).unwrap();
    let prepared = plan.encode().unwrap();
    take_delta(&prepared);
    tracker.confirm_durable(prepared);
    chunk.set(3, chunk.min_y() + 16, 3, 1);
    take_full(&tracker.encode(&chunk, None).unwrap());
}

#[test]
fn forget_between_planning_and_confirming_drops_the_reservation() {
    let mut tracker = DeltaCodec::new(context(), Codec::None).unwrap();
    let mut chunk = dense_chunk();
    save_base(&mut tracker, &chunk);
    chunk.set(3, chunk.min_y(), 3, 1);
    let plan = tracker.plan(&chunk, None);

    tracker.forget((chunk.x, chunk.z));
    let prepared = plan.encode().unwrap();
    take_delta(&prepared);
    tracker.confirm_durable(prepared);
    chunk.set(3, chunk.min_y() + 16, 3, 1);
    take_full(&tracker.encode(&chunk, None).unwrap());
}

fn finish_durable_load(
    tracker: &mut DeltaCodec<'_>,
    position: (i32, i32),
    base: &[u8],
) -> BackendChunk {
    let load = DurableLoad::decode(&tracker.codec(), position, base, None).unwrap();
    tracker.finish_load(load)
}

#[test]
fn durable_native_load_seeds_a_delta() {
    let chunk = dense_chunk();
    let position = (chunk.x, chunk.z);
    let base = save_base(
        &mut DeltaCodec::new(context(), Codec::None).unwrap(),
        &chunk,
    );
    let mut tracker = DeltaCodec::new(context(), Codec::None).unwrap();
    let BackendChunk::Chunk(mut loaded) = finish_durable_load(&mut tracker, position, &base) else {
        panic!("expected a native chunk");
    };
    loaded.set(3, loaded.min_y(), 3, 1);
    take_delta(&tracker.encode(&loaded, None).unwrap());
}

#[test]
fn durable_native_load_rejects_a_mismatched_store_key() {
    let mut tracker = DeltaCodec::new(context(), Codec::None).unwrap();
    let chunk = dense_chunk();
    let base = save_base(&mut tracker, &chunk);
    let result = DurableLoad::decode(&tracker.codec(), (chunk.x + 1, chunk.z), &base, None);
    assert!(matches!(result, Err(error) if error.kind() == std::io::ErrorKind::InvalidData));
}

#[test]
fn durable_nbt_load_forgets_a_native_baseline() {
    let mut tracker = DeltaCodec::new(context(), Codec::None).unwrap();
    let mut chunk = dense_chunk();
    let position = (chunk.x, chunk.z);
    save_base(&mut tracker, &chunk);
    let record = encode_tag(&export(&chunk), Codec::None).unwrap();
    let BackendChunk::Tag(tag) = finish_durable_load(&mut tracker, position, &record) else {
        panic!("expected an NBT record");
    };
    assert_eq!(nbt_bytes(&tag), nbt_bytes(&export(&chunk)));
    chunk.set(3, chunk.min_y(), 3, 1);
    take_full(&tracker.encode(&chunk, None).unwrap());
}

#[test]
fn durable_nbt_load_during_a_plan_keeps_the_reservation_invalid() {
    let mut tracker = DeltaCodec::new(context(), Codec::None).unwrap();
    let mut chunk = dense_chunk();
    let position = (chunk.x, chunk.z);
    save_base(&mut tracker, &chunk);
    chunk.set(3, chunk.min_y(), 3, 1);
    let plan = tracker.plan(&chunk, None);

    let record = encode_tag(&export(&chunk), Codec::None).unwrap();
    finish_durable_load(&mut tracker, position, &record);
    let prepared = plan.encode().unwrap();
    take_delta(&prepared);
    tracker.confirm_durable(prepared);
    take_full(&tracker.encode(&chunk, None).unwrap());
}

#[test]
fn durable_load_during_a_plan_invalidates_the_reservation() {
    let mut tracker = DeltaCodec::new(context(), Codec::None).unwrap();
    let chunk = dense_chunk();
    let position = (chunk.x, chunk.z);
    let base = save_base(&mut tracker, &chunk);
    let mut replacement = chunk.clone();
    replacement.lit = false;
    let plan = tracker.plan(&replacement, None);

    finish_durable_load(&mut tracker, position, &base);
    let prepared = plan.encode().unwrap();
    take_full(&prepared);
    tracker.confirm_durable(prepared);
    take_full(&tracker.encode(&replacement, None).unwrap());
}

#[test]
fn plans_encode_independently_and_confirm_against_their_own_positions() {
    let mut tracker = DeltaCodec::new(context(), Codec::None).unwrap();
    let first = dense_chunk();
    let mut second = first.clone();
    second.x += 1;
    let mut edited = first.clone();
    let base = save_base(&mut tracker, &first);
    edited.set(3, edited.min_y(), 3, 1);

    let delta_plan = tracker.plan(&edited, None);
    let full_plan = tracker.plan(&second, None);
    let full = full_plan.encode().unwrap();
    let delta = delta_plan.encode().unwrap();
    let codec = ChunkCodec::new(context(), Codec::None).unwrap();
    let (decoded, _, _) = codec
        .decode_native(&base, Some(take_delta(&delta)))
        .unwrap();
    assert_export(&edited, &decoded);
    take_full(&full);
    tracker.confirm_durable(delta);
    tracker.confirm_durable(full);
    take_delta(&tracker.encode(&edited, None).unwrap());
    take_delta(&tracker.encode(&second, None).unwrap());
}

#[test]
fn tag_read_requires_a_matching_base_for_native_deltas() {
    let mut tracker = DeltaCodec::new(context(), Codec::None).unwrap();
    let mut chunk = dense_chunk();
    let base = save_base(&mut tracker, &chunk);
    chunk.block_entities.clear();
    let save = tracker.encode(&chunk, None).unwrap();
    let delta = take_delta(&save);
    assert!(read_tag(delta).is_err());
    let updated = read_tag_with_delta(&base, Some(delta)).unwrap();
    assert_eq!(updated.tag.get("block_entities"), Some(&Tag::List(vec![])));
    let original = nbt_bytes(&read_tag(&base).unwrap());
    assert_ne!(nbt_bytes(&updated), original);

    let mut stale = delta.to_vec();
    let stale_stamp = if delta[15..23] == 1u64.to_le_bytes() {
        2u64
    } else {
        1u64
    };
    stale[15..23].copy_from_slice(&stale_stamp.to_le_bytes());
    signed(&mut stale);
    assert_eq!(
        nbt_bytes(&read_tag_with_delta(&base, Some(&stale)).unwrap()),
        original
    );
    for offset in [3, 30, 38, 46] {
        let mut wrong = delta.to_vec();
        wrong[offset] ^= 1;
        signed(&mut wrong);
        assert!(read_tag_with_delta(&base, Some(&wrong)).is_err());
    }
}

#[test]
fn tracker_bounds_baselines_with_shared_sections() {
    let mut tracker = DeltaCodec::new(context(), Codec::None).unwrap();
    let mut chunk = dense_chunk();
    let shared = Arc::clone(&chunk.sections[0]);
    for position in 0..=16_384 {
        chunk.x = position;
        let save = tracker.encode(&chunk, None).unwrap();
        take_full(&save);
        tracker.confirm_durable(save);
    }
    tracker.sweep();
    assert_eq!(Arc::weak_count(&shared), 16_384);
}

#[test]
fn durable_load_can_seed_a_delta_only_after_evicted_writes_drain() {
    use crate::delta::MAX_TRACKED_POSITIONS;

    let mut tracker = DeltaCodec::new(context(), Codec::None).unwrap();
    let chunk = dense_chunk();
    let position = (chunk.x, chunk.z);
    let base = save_base(&mut tracker, &chunk);
    tracker.forget(position);

    let mut filler = empty();
    let mut pending = Vec::new();
    for offset in 1..=MAX_TRACKED_POSITIONS as i32 + 1 {
        filler.x = position.0 + offset;
        pending.push(tracker.encode(&filler, None).unwrap());
    }

    let loaded = tracker.decode_durable(&base, None).unwrap();
    let save = tracker.encode(&loaded, None).unwrap();
    let replacement = take_full(&save).to_vec();
    tracker.confirm_durable(save);
    tracker.forget(position);

    for save in pending {
        tracker.confirm_durable(save);
    }
    tracker.writes_drained();
    let mut loaded = tracker.decode_durable(&replacement, None).unwrap();
    loaded.set(3, loaded.min_y(), 3, 1);
    take_delta(&tracker.encode(&loaded, None).unwrap());
}

#[test]
fn forget_invalidates_failed_writes() {
    let mut tracker = DeltaCodec::new(context(), Codec::None).unwrap();
    let mut chunk = dense_chunk();
    save_base(&mut tracker, &chunk);
    assert_eq!(Arc::strong_count(&chunk.sections[1]), 1);
    chunk.set(3, chunk.min_y(), 3, 1);
    let unsynced = tracker.encode(&chunk, None).unwrap();
    take_delta(&unsynced);
    tracker.forget((chunk.x, chunk.z));
    tracker.confirm_durable(unsynced);
    save_base(&mut tracker, &chunk);
}

#[test]
fn sweep_discards_a_baseline_with_no_live_sections() {
    let mut tracker = DeltaCodec::new(context(), Codec::None).unwrap();
    let chunk = dense_chunk();
    save_base(&mut tracker, &chunk);
    assert_eq!(tracker.tracked_positions(), 1);
    let weak = Arc::downgrade(&chunk.sections[0]);
    drop(chunk);
    assert!(weak.upgrade().is_none());

    tracker.sweep();
    assert_eq!(tracker.tracked_positions(), 0);
}
