use super::*;
use horizon_protocol::chunk::{ChunkData, Paletted, Section as Wire, Strategy as Wiring};

/// A column of `state` with biome 1 everywhere, unlit.
fn packet(x: i32, state: i32) -> Box<C> {
    let section = Wire {
        non_empty: 4096,
        fluids: 0,
        states: Paletted::from_values(&[state; 4096], Wiring::Blocks, 16),
        biomes: Paletted::from_values(&[1; 64], Wiring::Biomes, 2),
    };
    let none = LightData {
        sky_mask: Vec::new(),
        block_mask: Vec::new(),
        empty_sky_mask: Vec::new(),
        empty_block_mask: Vec::new(),
        sky: Vec::new(),
        block: Vec::new(),
    };
    Box::new(C::LevelChunkWithLight(play::LevelChunkWithLight {
        x,
        z: -3,
        chunk: ChunkData {
            heightmaps: Vec::new(),
            buffer: ChunkData::from_sections(&vec![section; 24]),
            block_entities: Vec::new(),
        },
        light: none,
    }))
}

/// A 26.4 server sends a biome per block; a server through 26.3 one per quart cell, which the
/// adapter passes on as it came.
#[test]
fn biomes_come_per_block_from_26_4_and_per_quart_cell_before() {
    let overworld = DimensionType::vanilla("minecraft:overworld");
    let column = |biomes: Paletted| {
        let section = Wire {
            non_empty: 0,
            fluids: 0,
            states: Paletted::from_values(&[0; 4096], Wiring::Blocks, 16),
            biomes,
        };
        let C::LevelChunkWithLight(mut p) = *packet(0, 0) else {
            unreachable!()
        };
        p.chunk.buffer = ChunkData::from_sections(&vec![section; 24]);
        p
    };
    // Wire biome 2 (our 9) on the block x = 5, z = 6 of every layer, 1 (our 7) elsewhere.
    let blocks: Vec<i32> = (0..4096)
        .map(|i| {
            if i & 15 == 5 && i >> 4 & 15 == 6 {
                2
            } else {
                1
            }
        })
        .collect();
    let pinned = ChunkFormat::new(&overworld, vec![0, 7, 9], 2)
        .column(&column(Paletted::from_values(
            &blocks,
            Wiring::BlockBiomes,
            2,
        )))
        .unwrap();
    assert!(pinned.block_biomes());
    for y in [-64, 3, 300] {
        assert_eq!(pinned.biome(5, y, 6), 9);
        assert_eq!(pinned.biome(4, y, 6), 7);
        assert_eq!(pinned.biome(5, y, 7), 7);
    }
    // Wire biome 2 in quart cell (1, 0, 1) of every section: blocks 4..8 on x and z.
    let cells: Vec<i32> = (0..64).map(|q| if q & 15 == 5 { 2 } else { 1 }).collect();
    let older = ChunkFormat::new(&overworld, vec![0, 7, 9], 2)
        .with_noise_biomes(true)
        .column(&column(Paletted::from_values(&cells, Wiring::Biomes, 2)))
        .unwrap();
    assert!(!older.block_biomes());
    assert_eq!(older.biome(7, 0, 4), 9);
    assert_eq!(older.biome(8, 0, 4), 7);
}

#[test]
fn invalid_block_biome_indices_fall_back_per_cell() {
    let format = ChunkFormat::for_replay(vec![5, 7, 9]);
    let mut data = vec![2, 2, 1, 2];
    data.resize(4 + 1024, 0b00_00_10_01); // Indices 1, 2 (invalid), 0, 0 repeated.
    let mut r = Reader::new(&data);
    let biomes = format.decode_block_biomes(&mut r, true).unwrap().unwrap();
    assert!((0..4096).all(|i| biomes.get(i) == [9, 5, 7, 7][i % 4]));
}

#[test]
fn replay_local_biomes_do_not_widen_consecutive_direct_sections() {
    // 257 local entries would need nine bits, but the recording uses seven.
    let mut map: Vec<u16> = (0..257).collect();
    map.swap(0, 64);
    let mut format = ChunkFormat::for_replay(map).with_noise_biomes(true);
    format.sections = 2;
    let sections = [0, 64].map(|base| {
        let ids: [i32; 64] = std::array::from_fn(|i| base + i as i32);
        let biomes = Paletted::from_values(&ids, Wiring::Biomes, 7);
        assert_eq!(biomes.bits, 7);
        Wire {
            non_empty: 4096,
            fluids: 0,
            states: Paletted::from_values(&[1; 4096], Wiring::Blocks, 16),
            biomes,
        }
    });
    let mut boxed = packet(0, 1);
    let C::LevelChunkWithLight(p) = &mut *boxed else {
        panic!("not a chunk packet");
    };
    p.chunk.buffer = ChunkData::from_sections(&sections);
    let chunk = format.column(p).unwrap();
    assert_eq!(chunk.sections[0].biomes.get(0), 64);
    assert_eq!(chunk.sections[0].biomes.get(63), 63);
    assert_eq!(chunk.sections[1].biomes.get(0), 0);
    assert_eq!(chunk.sections[1].biomes.get(63), 127);
}

#[test]
fn replay_local_block_biomes_do_not_widen_consecutive_direct_sections() {
    // Our 1025-entry mapping needs eleven bits, but the 26.4 wire uses nine.
    let mut map: Vec<u16> = (0..1025).collect();
    map.swap(0, 64);
    let mut format = ChunkFormat::for_replay(map);
    format.sections = 2;
    let sections = [0, 64].map(|base| {
        let ids: Vec<i32> = (0..4096).map(|i| base + i % 320).collect();
        let biomes = Paletted::from_values(&ids, Wiring::BlockBiomes, 9);
        assert_eq!(biomes.bits, 9);
        Wire {
            non_empty: 4096,
            fluids: 0,
            states: Paletted::from_values(&[1; 4096], Wiring::Blocks, 16),
            biomes,
        }
    });
    let mut boxed = packet(0, 1);
    let C::LevelChunkWithLight(p) = &mut *boxed else {
        panic!("not a chunk packet");
    };
    p.chunk.buffer = ChunkData::from_sections(&sections);
    let chunk = format.column(p).unwrap();
    assert!(chunk.block_biomes());
    assert_eq!(chunk.sections[0].biomes.get(0), 64);
    assert_eq!(chunk.sections[0].biomes.get(4095), 255);
    assert_eq!(chunk.sections[1].biomes.get(0), 0);
    assert_eq!(chunk.sections[1].biomes.get(4095), 319);
}

/// A recording without registry data still decodes its chunks' wire biome ids with the
/// game's network registry order, not with every id folded onto biome 0.
#[test]
fn a_replay_without_registry_data_maps_biomes_in_network_order() {
    use horizon_client::biome::Biomes;
    struct Scratch(std::path::PathBuf);
    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }
    let root = std::env::temp_dir().join(format!("horizon-replay-biomes-{}", std::process::id()));
    let _scratch = Scratch(root.clone());
    let maps = root.join("assets/minecraft/textures/colormap");
    let biome_dir = root.join("data/minecraft/worldgen/biome");
    std::fs::create_dir_all(&maps).unwrap();
    std::fs::create_dir_all(&biome_dir).unwrap();
    std::fs::create_dir_all(root.join("worldgen")).unwrap();
    std::fs::write(root.join("registries.json"), "{}").unwrap();
    std::fs::write(root.join("items.json"), "{}").unwrap();
    for name in ["grass", "foliage", "dry_foliage"] {
        let mut bytes = Vec::new();
        let mut encoder = png::Encoder::new(&mut bytes, 1, 1);
        encoder.set_color(png::ColorType::Rgb);
        encoder.set_depth(png::BitDepth::Eight);
        encoder
            .write_header()
            .unwrap()
            .write_image_data(&[1, 2, 3])
            .unwrap();
        std::fs::write(maps.join(format!("{name}.png")), bytes).unwrap();
    }
    std::fs::write(biome_dir.join("plains.json"), "{}").unwrap();
    // Content ids follow the built-ins in bare identifier order. The wire
    // sorts file paths including the extension, then breaks ties by namespace.
    std::fs::write(
        root.join("worldgen/biomes.json"),
        r#"{"z:a":"{}","demo:a.b":"{}","demo:a":"{}","demo:a-b":"{}"}"#,
    )
    .unwrap();
    let biomes = Biomes::load(&horizon_assets::resource_source::ResourceRoot::directory(
        root,
    ))
    .unwrap();
    // Vanilla 26.3 FileToIdConverter.json("worldgen/biome") and Identifier.compareTo.
    let wire = ["demo:a-b", "demo:a.b", "demo:a", "z:a", "minecraft:plains"];
    assert_eq!(biomes.registry_order(), wire);
    let format = ChunkFormat::for_replay(default_biome_map(&biomes));
    assert_eq!(
        [0, 1, 2, 3, 4].map(|id| format.map_biome(id)),
        [3, 4, 1, 2, 0]
    );
}

/// Hold a frame's real decoder results until the tick submits the bundled
/// column. A newer time update arrives during that wait, after capture.
#[test]
#[ignore = "daily"]
fn client_tick_retires_only_the_captured_packets_in_order() {
    use crate::game::native_entity_refs::tests::with_client_game;
    use horizon_client::net::Event;
    use std::time::Duration;

    let time = |game_time| {
        Event::Packet(Box::new(C::SetTime(play::SetTime {
            game_time,
            clocks: Vec::new(),
        })))
    };
    let fixture = std::env::var_os("HORIZON_INGRESS_FIXTURE").map(std::path::PathBuf::from);
    let chunk = |x, state| {
        let packet = packet(x, state);
        if let Some(dir) = &fixture {
            std::fs::write(dir.join(format!("column{state}")), packet.encode()).unwrap();
        }
        Event::Packet(packet)
    };
    let snapshot = |game: &Game<'_>| {
        // Compare the delivered time, before the running level advanced it one tick.
        (
            game.world.chunks[&(0, -3)].get(0, 0, 0),
            game.world.chunks[&(1, -3)].get(0, 0, 0),
            game.world.game_time - 1,
        )
    };
    with_client_game(|game| {
        game.init_remote_for_replay().unwrap();
        let remote = game.remote.as_mut().unwrap();
        let send = remote.session.ingress_for_test();
        let (release, held) = mpsc::channel();
        let done = std::mem::replace(&mut remote.decoder.retirement.get_mut().unwrap().done, held);

        send.send(chunk(0, 1)).unwrap();
        send.send(chunk(0, 2)).unwrap();
        game.poll_remote().unwrap();
        assert!(!game.world.chunks.contains_key(&(0, -3)));
        let bundle = [chunk(1, 3), time(42)];
        send.send(Event::Bundle(Box::new(bundle))).unwrap();
        send.send(time(77)).unwrap();

        let late = send.clone();
        let delivery = std::thread::spawn(move || {
            let mut results = (0..3)
                .map(|_| done.recv_timeout(Duration::from_secs(10)).unwrap())
                .collect::<Vec<_>>();
            results.sort_unstable_by_key(|result| std::cmp::Reverse(result.seq));
            late.send(time(300)).unwrap();
            for result in results {
                release.send(result).unwrap();
            }
        });
        game.client_tick_steps(1, None).unwrap();
        delivery.join().unwrap();
        let first = snapshot(game);
        assert_eq!(first, (2, 3, 77));
        assert_eq!(send.stats().queued_items, 1);

        game.client_tick_steps(1, None).unwrap();
        let second = snapshot(game);
        assert_eq!(second, (2, 3, 300));
        assert_eq!(send.stats().reserved_bytes, 0);
        if let Some(dir) = &fixture {
            let rows = [first, second].map(|(a, b, time)| format!("{a} {b} {time}\n"));
            std::fs::write(dir.join("rust.txt"), rows.concat()).unwrap();
        }
    });
}

/// `SimpleBitStorage` longs for one heightmap of the Overworld dimension (384 high,
/// 9 bits, 7 values a long) holding `height` in every column, values offset from -64.
fn packed_heightmap(height: i32) -> Vec<i64> {
    let mut longs = vec![0i64; 37];
    for i in 0..256 {
        longs[i / 7] |= i64::from(height + 64) << ((i % 7) * 9);
    }
    longs
}

/// `LevelChunk.replaceWithPacketData`: the packet's heightmaps stand on the adopted
/// column over the sections' own heights (its sections are state 1 throughout, so the
/// derived surface would be 320), a write above them moves them by `Heightmap.update`,
/// and a heightmap of the wrong length is dropped for a primed one.
#[test]
fn packet_heightmaps_are_installed_on_adoption() {
    let overworld = DimensionType::vanilla("minecraft:overworld");
    let format = ChunkFormat::new(&overworld, vec![0, 7, 9], 2);
    let mut boxed = packet(0, 1);
    let C::LevelChunkWithLight(p) = &mut *boxed else {
        panic!("not a chunk packet");
    };
    p.chunk.heightmaps = vec![(1, packed_heightmap(100)), (4, packed_heightmap(90))];
    let mut chunk = format.column(p).unwrap();
    assert_eq!(chunk.world_surface(5, 5, |v| v == 0), 100);
    assert_eq!(chunk.motion_blocking(5, 5, |v| v != 0), 90);

    // Air above both heights moves neither; a counting block there raises both to 151.
    chunk.set(5, 150, 5, 0);
    assert_eq!(chunk.world_surface(5, 5, |v| v == 0), 100);
    assert_eq!(chunk.motion_blocking(5, 5, |v| v != 0), 90);
    chunk.set(5, 150, 5, 1);
    assert_eq!(chunk.world_surface(5, 5, |v| v == 0), 151);
    assert_eq!(chunk.motion_blocking(5, 5, |v| v != 0), 151);

    let mut boxed = packet(0, 1);
    let C::LevelChunkWithLight(p) = &mut *boxed else {
        panic!("not a chunk packet");
    };
    p.chunk.heightmaps = vec![(1, vec![7])];
    let chunk = format.column(p).unwrap();
    assert_eq!(chunk.world_surface(5, 5, |v| v == 0), 320);
}

/// Columns come back one per packet, in the order the packets went in,
/// as the frame would have decoded them itself.
#[test]
fn the_decoder_returns_columns_in_order() {
    let overworld = DimensionType::vanilla("minecraft:overworld");
    let format = Arc::new(ChunkFormat::new(&overworld, vec![0, 7, 9], 2));
    let decoder = ChunkDecoder::new();
    for x in 0..20 {
        assert!(decoder.submit(format.clone(), packet(x, 1 + x)).is_none());
    }
    for x in 0..20 {
        let Next::Ready((packet, column)) = decoder.next(Ingress::Tick) else {
            panic!("the decoder stopped");
        };
        let C::LevelChunkWithLight(p) = *packet else {
            panic!("not a chunk packet");
        };
        let (column, direct) = (column.result.unwrap(), format.column(&p).unwrap());
        assert_eq!((column.x, column.z), (x, -3));
        for (cx, y, cz) in [(0, -64, 0), (5, 70, 9), (15, 319, 15)] {
            assert_eq!(column.get(cx, y, cz), 1 + x as u32);
            assert_eq!(column.get(cx, y, cz), direct.get(cx, y, cz));
            // Wire biome 1 is our biome 7.
            assert_eq!(column.biome(cx, y, cz), 7);
        }
    }
    assert!(matches!(decoder.next(Ingress::Frame), Next::Decoding));
}

#[test]
fn queued_column_is_reused_across_equivalent_level_formats() {
    let overworld = DimensionType::vanilla("minecraft:overworld");
    let submitted = Arc::new(ChunkFormat::new(&overworld, vec![0, 7, 9], 2));
    let equivalent = Arc::new(submitted.with_dimension(&overworld));
    let remapped = Arc::new(ChunkFormat::new(&overworld, vec![0, 11, 9], 2));
    let states: [i32; 4096] = std::array::from_fn(|i| (i & 3) as i32 + 1);
    let section = Wire {
        non_empty: 4096,
        fluids: 0,
        states: Paletted::from_values(&states, Wiring::Blocks, 16),
        biomes: Paletted::from_values(&[1; 4096], Wiring::BlockBiomes, 2),
    };
    let buffer = ChunkData::from_sections(&vec![section; 24]);
    let decoder = ChunkDecoder::new();
    let cases = [
        (&equivalent, false, 7, true),
        (&remapped, false, 11, false),
        (&equivalent, true, 7, false),
    ];
    for (x, (format, stale_generation, biome, reuse)) in cases.into_iter().enumerate() {
        let mut queued = packet(x as i32, 1);
        let C::LevelChunkWithLight(p) = &mut *queued else {
            unreachable!()
        };
        p.chunk.buffer = buffer.clone();
        assert!(decoder.submit(submitted.clone(), queued).is_none());
        let Next::Ready((packet, decoded)) = decoder.next(Ingress::Tick) else {
            panic!("the decoder stopped");
        };
        let C::LevelChunkWithLight(p) = *packet else {
            panic!("not a chunk packet");
        };
        assert!(decoded.submitted_with(&submitted));
        assert!(!decoded.submitted_with(&equivalent));
        // These nonuniform sections do not enter the shared uniform pool.
        let worker_section = decoded.result.as_ref().unwrap().sections[0].clone();
        let generation = decoded.generation.wrapping_add(u64::from(stale_generation));
        let adopted = decoded.into_column(format, generation, &p).unwrap();
        assert_eq!(Arc::ptr_eq(&adopted.sections[0], &worker_section), reuse);
        assert_eq!(adopted.get(1, -64, 0), 2);
        assert_eq!(adopted.biome(1, -64, 0), biome);
    }
}

/// Large bursts of chunk packets (e.g. 128 columns arriving together)
/// decode concurrently and retire in strict sequential FIFO order.
#[test]
fn the_decoder_handles_large_bursts_in_strict_fifo() {
    let overworld = DimensionType::vanilla("minecraft:overworld");
    let format = Arc::new(ChunkFormat::new(&overworld, vec![0, 7, 9], 2));
    let decoder = ChunkDecoder::new();
    for x in 0..128 {
        assert!(decoder.submit(format.clone(), packet(x, 1 + x)).is_none());
    }
    for x in 0..128 {
        let Next::Ready((packet, column)) = decoder.next(Ingress::Tick) else {
            panic!("the decoder stopped");
        };
        let C::LevelChunkWithLight(p) = *packet else {
            panic!("not a chunk packet");
        };
        assert_eq!(p.x, x);
        let column = column.result.unwrap();
        assert_eq!((column.x, column.z), (x, -3));
    }
    assert!(matches!(decoder.next(Ingress::Frame), Next::Decoding));
}

/// `ready_run` stops once the caller's count is reached: a bundle asks
/// only for its own chunks, not for everything decoded behind them.
#[test]
fn ready_run_stops_at_the_required_count() {
    let overworld = DimensionType::vanilla("minecraft:overworld");
    let format = Arc::new(ChunkFormat::new(&overworld, vec![0, 7, 9], 2));
    let decoder = ChunkDecoder::new();
    assert_eq!(decoder.ready_run(0, Ingress::Tick), 0);
    for x in 0..4 {
        assert!(decoder.submit(format.clone(), packet(x, 1 + x)).is_none());
    }
    assert_eq!(decoder.ready_run(4, Ingress::Tick), 4);
    assert_eq!(decoder.ready_run(0, Ingress::Frame), 0);
    assert_eq!(decoder.ready_run(1, Ingress::Frame), 1);
    assert_eq!(decoder.ready_run(2, Ingress::Frame), 2);
    assert_eq!(decoder.ready_run(4, Ingress::Frame), 4);
    assert_eq!(decoder.ready_run(5, Ingress::Frame), 4);
}

/// `LevelChunk.replaceBiomes`: the packet's containers go to the
/// dimension's sections (y 0 to 255 in the Nether), mapped to our biome
/// table; the blocks stay, and the sections outside the dimension take
/// its nearest biomes as a chunk packet's do.
#[test]
fn chunks_biomes_replace_a_columns_biomes() {
    let nether = DimensionType::vanilla("minecraft:the_nether");
    let format = ChunkFormat::new(&nether, vec![0, 7, 9], 2);
    let mut chunk = Chunk::empty(2, -3);
    chunk.set(3, 70, 4, 5);
    // Wire biome 1 everywhere, with 2 in the lowest and the highest cells.
    let containers: Vec<Paletted> = (0..nether.sections())
        .map(|i| {
            let mut cells = [1; 4096];
            if i == 0 {
                cells[0] = 2;
            }
            if i == nether.sections() - 1 {
                cells[4095] = 2;
            }
            Paletted::from_values(&cells, Wiring::BlockBiomes, 2)
        })
        .collect();
    let data = play::ChunkBiomeData::from_biomes([2, -3], &containers);
    format.replace_biomes(&mut chunk, &data).unwrap();
    assert_eq!(chunk.get(3, 70, 4), 5);
    assert_eq!(chunk.biome(8, 70, 8), 7);
    assert_eq!(chunk.biome(0, 0, 0), 9);
    assert_eq!(chunk.biome(4, 0, 0), 7);
    assert_eq!(chunk.biome(15, 255, 15), 9);
    // Below and above the Nether: its bottom and top cell layers.
    assert_eq!(chunk.biome(0, -64, 0), 9);
    assert_eq!(chunk.biome(15, 319, 15), 9);
    assert_eq!(chunk.biome(0, 319, 0), 7);
    // A buffer short of the dimension's sections changes nothing.
    let short = play::ChunkBiomeData::from_biomes([2, -3], &containers[..3]);
    let mut other = Chunk::empty(2, -3);
    assert!(format.replace_biomes(&mut other, &short).is_err());
    assert_eq!(other.biome(8, 70, 8), 0);
}

#[test]
fn decoder_recovers_after_truncated_packet_and_preserves_fifo_order() {
    let overworld = DimensionType::vanilla("minecraft:overworld");
    let format = Arc::new(ChunkFormat::new(&overworld, vec![0, 7, 9], 2));
    let mixed_states: [i32; 4096] = std::array::from_fn(|i| (i & 3) as i32);
    let mixed_section = Wire {
        non_empty: 3072,
        fluids: 0,
        states: Paletted::from_values(&mixed_states, Wiring::Blocks, 16),
        biomes: Paletted::from_values(&[1; 64], Wiring::Biomes, 2),
    };
    let truncated = Box::new(C::LevelChunkWithLight(play::LevelChunkWithLight {
        x: 1,
        z: -3,
        chunk: ChunkData {
            heightmaps: Vec::new(),
            // Only 4 of 24 sections so column_with_scratch populates scratch.sections before failing.
            buffer: ChunkData::from_sections(&vec![mixed_section; 4]),
            block_entities: Vec::new(),
        },
        light: LightData {
            sky_mask: Vec::new(),
            block_mask: Vec::new(),
            empty_sky_mask: Vec::new(),
            empty_block_mask: Vec::new(),
            sky: Vec::new(),
            block: Vec::new(),
        },
    }));

    let decoder = ChunkDecoder::new();
    assert!(decoder.submit(format.clone(), packet(0, 1)).is_none());
    assert!(decoder.submit(format.clone(), truncated).is_none());
    assert!(decoder.submit(format.clone(), packet(2, 3)).is_none());

    let mut results = Vec::new();
    for _ in 0..3 {
        let Next::Ready((pkt, col)) = decoder.next(Ingress::Tick) else {
            panic!("the decoder stopped");
        };
        let C::LevelChunkWithLight(p) = *pkt else {
            panic!("not a chunk packet");
        };
        results.push((p.x, col.result));
    }
    assert_eq!(results[0].0, 0);
    assert_eq!(results[0].1.as_ref().unwrap().get(0, 0, 0), 1);
    assert_eq!(results[1].0, 1);
    assert!(results[1].1.is_err());
    assert_eq!(results[2].0, 2);
    assert_eq!(results[2].1.as_ref().unwrap().get(0, 0, 0), 3);

    // Borrowed light_slices matches the owned mod-point ChunkFormat::light layers.
    let light = LightData {
        sky_mask: vec![0b0000_0010],
        block_mask: vec![0b0000_0100],
        empty_sky_mask: vec![0b0000_0100],
        empty_block_mask: vec![0b0000_0010],
        sky: vec![vec![0x5A; 2048]],
        block: vec![vec![0x3C; 2048]],
    };
    let (owned, _) = format.light(&light);
    let borrowed = format.light_slices(&light);
    assert_eq!(owned.len(), borrowed.len());
    for (a, b) in owned.iter().zip(&borrowed) {
        assert_eq!(a.0.as_deref(), b.0);
        assert_eq!(a.1.as_deref(), b.1);
    }
}

#[test]
fn idle_decoder_worker_releases_scratch_and_heap_on_release_everywhere() {
    use std::time::{Duration, Instant};

    let overworld = DimensionType::vanilla("minecraft:overworld");
    let format = Arc::new(ChunkFormat::new(&overworld, vec![0, 7, 9], 2));
    let observed = Arc::new((Mutex::new(Vec::<usize>::new()), Condvar::new()));
    let hook_state = Arc::clone(&observed);
    let decoder = ChunkDecoder::with_poll(
        Duration::from_millis(10),
        Some(Arc::new(move |scratch_cap| {
            let mut caps = hook_state.0.lock().unwrap();
            caps.push(scratch_cap);
            hook_state.1.notify_all();
        })),
    );
    let workers = decoder.workers_alive.load(Ordering::Relaxed);
    assert!(workers > 0);

    for x in 0..workers as i32 {
        assert!(decoder.submit(format.clone(), packet(x, 1 + x)).is_none());
    }
    for _ in 0..workers {
        assert!(matches!(decoder.next(Ingress::Tick), Next::Ready(_)));
    }

    // Clear any earlier release ask noticed while decoding, then ask while idle.
    std::thread::sleep(Duration::from_millis(30));
    observed.0.lock().unwrap().clear();

    horizon_threads::release_everywhere();

    let deadline = Instant::now() + Duration::from_secs(2);
    let mut caps = observed.0.lock().unwrap();
    while caps.len() < workers {
        let remaining = deadline.saturating_duration_since(Instant::now());
        assert!(
            !remaining.is_zero(),
            "idle ChunkDecoder workers did not answer release_everywhere in time ({}/{})",
            caps.len(),
            workers
        );
        let (next, _) = observed.1.wait_timeout(caps, remaining).unwrap();
        caps = next;
    }
    assert!(caps.iter().all(|&cap| cap == 0));
}
