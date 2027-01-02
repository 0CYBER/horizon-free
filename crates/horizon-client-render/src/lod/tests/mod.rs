/// A far column's surface comes from the finest tile sampled over it, its
/// water and biome with it; where that tile's cell is empty or there is no
/// finer tile, the coarser one answers, and nothing answers where no tile
/// is sampled. West and north of the origin count as their own tiles.
#[test]
fn a_far_columns_surface_is_the_finest_tile_sampled_over_it() {
    let lake = Surface {
        height: 63,
        state: BlockStateId(5),
        water: Some((70, BlockStateId(9))),
        biome: 3,
    };
    let hills = Surface {
        height: 90,
        state: BlockStateId(1),
        water: None,
        biome: 7,
    };
    let column = |surface| Column {
        surface,
        spans: Spans::new(),
    };
    // A block-wide tile over x, z in -16..0, one cell of it holding the
    // lake at (-3, -14); a tile of 2-block cells over -32..0 all hills.
    let mut fine = vec![column(None); CELLS * CELLS];
    fine[2 * CELLS + 13] = column(Some(lake));
    let mut ready = FxHashMap::default();
    ready.insert(
        TileKey {
            x: -1,
            z: -1,
            level: 0,
        },
        Arc::new(TileColumns::from_columns(&fine)),
    );
    ready.insert(
        TileKey {
            x: -1,
            z: -1,
            level: 1,
        },
        Arc::new(TileColumns::filled(&column(Some(hills)))),
    );
    assert_eq!(surface_in(&ready, -3, -14), Some(lake));
    assert_eq!(
        surface_in(&ready, -4, -14),
        Some(hills),
        "the fine cell is empty"
    );
    assert_eq!(
        surface_in(&ready, -20, -5),
        Some(hills),
        "no fine tile there"
    );
    assert_eq!(surface_in(&ready, 5, 5), None, "nothing sampled east");
}

/// A spyglass or the zoom mod magnifies only what the narrowed view
/// covers, so `ZoomAim` asks for finer tiles there and nowhere else. Without
/// that cone the same request would reach the whole circle, which at the
/// measured quads a tile is gigabytes of vertices.
#[test]
fn a_zoomed_view_asks_for_finer_tiles_only_where_it_looks() {
    // Yaw 0, pitch 0 looks horizontally toward +z (`view_vector`), ten times
    // magnified.
    let aim = ZoomAim::new(0.0, 0.0, 7.0, 10.0).expect("a tenth of the field of view zooms");
    // Narrow spyglass FOV reaches the dynamic ceiling.
    assert_eq!(aim.boost, MAX_ZOOM_BOOST);
    let camera = [0, 64, 0];
    let tile = |x, z, level| TileKey { x, z, level };
    // Straight ahead, far enough that the direction decides it.
    assert!(aim.covers(tile(0, 8, 4), camera), "ahead");
    // Behind, beside, and the opposite diagonal: the zoom does not
    // magnify these, so they keep the plan they would have had.
    assert!(!aim.covers(tile(0, -9, 4), camera), "behind");
    assert!(!aim.covers(tile(8, 0, 4), camera), "beside");
    assert!(!aim.covers(tile(-9, -9, 4), camera), "diagonally behind");
    // A tile the camera stands in is in view whichever way it faces.
    assert!(aim.covers(tile(0, 0, 4), camera), "underfoot");
}

/// The 3D cone culls distant tiles strictly below or above the aimed ray
/// without dropping tiles that still intersect the cone's vertical span.
#[test]
fn the_3d_cone_culls_off_pitch_tiles_and_handles_poles() {
    let camera = [0, 64, 0];
    let tile = |x, z, level| TileKey { x, z, level };
    // Pitch -30 looks 30° above the horizon toward +z. A tile at level 4
    // spans 256 blocks (`z = 8` -> `2048..2304`), whose world top (y = 320,
    // +256 above camera) sits ~7° above the horizon — well below the cone.
    let sky = ZoomAim::new(0.0, -30.0, 7.0, 10.0).expect("zoomed");
    assert!(
        !sky.covers(tile(0, 8, 4), camera),
        "distant horizon tile is below an upward spyglass ray"
    );
    // A closer tile (`z = 1` -> `256..512`) still reaches y = 320, which
    // rises 26°–45° above the camera and therefore intersects the cone.
    assert!(
        sky.covers(tile(0, 1, 4), camera),
        "close tile reaches upward into the cone"
    );
    // Pitch +45 looks 45° downward toward +z: distant horizon tiles are
    // strictly above the downward cone.
    let ground = ZoomAim::new(0.0, 45.0, 7.0, 10.0).expect("zoomed");
    assert!(
        !ground.covers(tile(0, 8, 4), camera),
        "distant horizon tile is above a downward spyglass ray"
    );
    // Straight up and straight down (poles) handle `d_h == 0` cleanly.
    let up = ZoomAim::new(0.0, -90.0, 7.0, 10.0).expect("zoomed");
    let down = ZoomAim::new(0.0, 90.0, 7.0, 10.0).expect("zoomed");
    assert!(
        !up.covers(tile(0, 4, 4), camera),
        "far tile culled looking up"
    );
    assert!(
        !down.covers(tile(0, 4, 4), camera),
        "far tile culled looking down"
    );
    // Above world top (y = 500 > 320), looking straight up culls the tile
    // directly below, whereas looking straight down includes it.
    let high_camera = [0, 500, 0];
    assert!(
        !up.covers(tile(0, 0, 4), high_camera),
        "tile strictly below camera culled when looking straight up"
    );
    assert!(
        down.covers(tile(0, 0, 4), high_camera),
        "tile directly below camera covered when looking straight down"
    );
    // High altitude looking horizontally culls close ground below the cone
    // while keeping the distant horizon inside it.
    let horizon = ZoomAim::new(0.0, 0.0, 7.0, 10.0).expect("zoomed");
    let very_high = [0, 1000, 0];
    assert!(
        !horizon.covers(tile(0, 2, 4), very_high),
        "close ground below high-altitude horizontal ray is culled"
    );
    assert!(
        horizon.covers(tile(0, 20, 4), very_high),
        "distant horizon stays inside the high-altitude horizontal ray"
    );
}

/// Close/straddling tiles and world-border level-22 tiles never overflow
/// or drop out of coverage.
#[test]
fn covers_handles_straddling_and_world_border_tiles() {
    let aim = ZoomAim::new(0.0, 0.0, 7.0, 10.0).expect("zoomed");
    let tile = |x, z, level| TileKey { x, z, level };
    // Camera right on the corner edge of tile (0, 0, 4).
    assert!(aim.covers(tile(0, 0, 4), [0, 64, 0]));
    assert!(aim.covers(tile(0, 0, 4), [256, 64, 256]));
    // Tile directly ahead straddling the camera's X midline.
    assert!(aim.covers(tile(0, 1, 4), [128, 64, 255]));
    // Level-22 tiles outside the camera's own tile exercise the full i64
    // coordinate arithmetic without tripping the in-tile early return.
    let ahead_far = TileKey {
        x: 0,
        z: 1,
        level: MAX_LEVEL,
    };
    let behind_far = TileKey {
        x: 0,
        z: -1,
        level: MAX_LEVEL,
    };
    let edge_camera = [29_999_984, 64, 29_999_984];
    assert!(aim.covers(ahead_far, edge_camera));
    assert!(!aim.covers(behind_far, edge_camera));
    // Camera-Y quantization slack: a downward-aimed tile visible from
    // `y = 79` must stay covered when `camera_y` is floored to `64`.
    let down_slant = ZoomAim::new(0.0, 30.0, 7.0, 10.0).expect("zoomed");
    let grazed = tile(0, 22, 0);
    assert!(
        down_slant.covers(grazed, [0, 79, 0]),
        "grazed tile is inside downward cone from y=79"
    );
    assert!(
        down_slant.covers(grazed, [0, 64, 0]),
        "quantizing camera_y down to section floor must not drop covered tile"
    );
    // Degenerate zero direction vector yields dot 0 (not -1).
    assert_eq!(
        ZoomAim::max_dot_on_rect(10.0, 20.0, -5.0, 5.0, 0.0, 0.0),
        0.0
    );
    // Looking slightly up toward a close tile behind while near zenith.
    let near_up = ZoomAim::new(0.0, -85.0, 7.0, 10.0).expect("zoomed");
    assert!(near_up.covers(tile(0, -1, 0), [0, 64, 0]));
}

/// Moderate zooms stay conservative at `BASE_ZOOM_BOOST` while narrower
/// fields of view scale smoothly up to `MAX_ZOOM_BOOST`, never exceeding
/// the actual magnification.
#[test]
fn dynamic_boost_scales_only_for_narrow_fovs() {
    let boost = |fov, mag| ZoomAim::new(0.0, 0.0, fov, mag).map(|a| a.boost);
    assert_eq!(boost(70.0, 1.0), None);
    assert_eq!(boost(58.3, 1.2), None);
    assert_eq!(boost(46.7, 1.5), None);
    assert_eq!(boost(35.0, 2.0), Some(2));
    assert_eq!(boost(28.0, 2.5), Some(2));
    assert_eq!(boost(23.3, 3.0), Some(BASE_ZOOM_BOOST));
    // Wide FOV remains capped at BASE_ZOOM_BOOST even past 3× magnification.
    assert_eq!(boost(30.0, 3.5), Some(BASE_ZOOM_BOOST));
    assert_eq!(boost(22.1, 10.0), Some(BASE_ZOOM_BOOST));
    // Narrowing FOV unlocks higher boosts up to MAX_ZOOM_BOOST at exact
    // threshold boundaries.
    assert_eq!(boost(22.0, 10.0), Some(4));
    assert_eq!(boost(20.0, 3.5), Some(3));
    assert_eq!(boost(20.0, 4.0), Some(4));
    assert_eq!(boost(15.1, 10.0), Some(4));
    assert_eq!(boost(15.0, 10.0), Some(5));
    assert_eq!(boost(14.0, 5.0), Some(5));
    assert_eq!(boost(10.1, 10.0), Some(5));
    assert_eq!(boost(10.0, 10.0), Some(MAX_ZOOM_BOOST));
    assert_eq!(boost(7.0, 10.0), Some(MAX_ZOOM_BOOST));
    assert_eq!(boost(3.5, 20.0), Some(MAX_ZOOM_BOOST));
    // Never boosts beyond the actual magnification even at narrow FOV.
    assert_eq!(boost(7.0, 2.0), Some(2));
    assert_eq!(boost(7.0, 2.5), Some(2));
}

/// A zoom too slight to change which level a tile wants is not worth
/// rebuilding the quadtree for, and an unzoomed view must plan exactly as
/// it did before this feature.
#[test]
fn a_slight_zoom_does_not_replan() {
    assert_eq!(ZoomAim::new(0.0, 0.0, 70.0, 1.0), None, "not zoomed");
    assert_eq!(
        ZoomAim::new(0.0, 0.0, 60.0, 1.2),
        None,
        "a fifth is under one level"
    );
    assert!(
        ZoomAim::new(0.0, 0.0, 35.0, 2.0).is_some(),
        "twice is worth it"
    );
    // Nothing finite comes of a broken field of view or camera angle.
    assert_eq!(ZoomAim::new(0.0, 0.0, f32::NAN, 4.0), None);
    assert_eq!(ZoomAim::new(0.0, 0.0, 0.0, 4.0), None);
    assert_eq!(ZoomAim::new(0.0, 0.0, 70.0, f32::INFINITY), None);
    assert_eq!(ZoomAim::new(f32::NAN, 0.0, 7.0, 10.0), None);
    assert_eq!(ZoomAim::new(0.0, f32::INFINITY, 7.0, 10.0), None);
}

/// The cone turns with the player, and its yaw and pitch are rounded so
/// that a mouse-twitch does not rebuild the quadtree: two aims within the
/// rounding step compare equal, and `Lod::update` replans on that.
#[test]
fn the_cone_turns_and_rounds_with_the_view() {
    let camera = [0, 64, 0];
    let east = ZoomAim::new(-90.0, 0.0, 7.0, 10.0).expect("zoomed");
    let tile = |x, z| TileKey { x, z, level: 4 };
    // Yaw -90 looks toward +x.
    assert!(east.covers(tile(8, 0), camera), "ahead when facing +x");
    assert!(!east.covers(tile(0, 8), camera), "+z is no longer ahead");
    // Within the rounding step on yaw and pitch: the same aim, no replan.
    assert_eq!(
        ZoomAim::new(0.0, 0.0, 7.0, 10.0),
        ZoomAim::new(1.0, 1.0, 7.0, 10.0)
    );
    // Past the step on yaw or pitch: a different aim, so the cone follows.
    assert_ne!(
        ZoomAim::new(0.0, 0.0, 7.0, 10.0),
        ZoomAim::new(20.0, 0.0, 7.0, 10.0)
    );
    assert_ne!(
        ZoomAim::new(0.0, 0.0, 7.0, 10.0),
        ZoomAim::new(0.0, -20.0, 7.0, 10.0)
    );
    // Wraparound across ±180° stays identical.
    assert_eq!(
        ZoomAim::new(179.5, 0.0, 7.0, 10.0),
        ZoomAim::new(-179.5, 0.0, 7.0, 10.0)
    );
    // Spinning yaw at the poles yields the same aim, and out-of-range
    // pitches clamp cleanly to ±90°.
    assert_eq!(
        ZoomAim::new(0.0, -90.0, 7.0, 10.0),
        ZoomAim::new(137.0, -90.0, 7.0, 10.0)
    );
    assert_eq!(
        ZoomAim::new(0.0, -90.0, 7.0, 10.0),
        ZoomAim::new(0.0, -120.0, 7.0, 10.0)
    );
    assert_eq!(
        ZoomAim::new(0.0, 90.0, 7.0, 10.0),
        ZoomAim::new(0.0, 120.0, 7.0, 10.0)
    );
}

/// Inside the cone a tile splits further than it would unzoomed, and
/// outside it the plan is unchanged, tile for tile.
#[test]
fn the_plan_is_finer_ahead_and_untouched_behind() {
    let camera = [0, 0];
    let plain = Plan::with_previous(camera, 12, 256, &Plan::default(), 0, false, None);
    let zoomed = Plan::with_previous(
        camera,
        12,
        256,
        &Plan::default(),
        0,
        false,
        ZoomAim::new(0.0, 0.0, 7.0, 10.0).map(|aim| (aim, 64)),
    );
    let sky = Plan::with_previous(
        camera,
        12,
        256,
        &Plan::default(),
        0,
        false,
        ZoomAim::new(0.0, -90.0, 7.0, 10.0).map(|aim| (aim, 64)),
    );
    // Finer somewhere: the zoomed plan holds tiles the plain one split
    // no further, and looking straight up does not refine the horizon.
    assert!(
        zoomed.nodes.len() > plain.nodes.len(),
        "zoomed {} tiles, plain {}",
        zoomed.nodes.len(),
        plain.nodes.len()
    );
    assert_eq!(
        sky.nodes.len(),
        plain.nodes.len(),
        "looking straight up should leave distant tiles untouched"
    );
    // Behind the camera the two agree. Tiles there are the same level in
    // both, so every plain node well behind is still a node when zoomed.
    let behind = |key: &&TileKey| {
        let [_, _, oz] = key.origin();
        oz + key.size() < -1024
    };
    let plain_behind: std::collections::BTreeSet<_> =
        plain.nodes.iter().filter(behind).copied().collect();
    let zoomed_behind: std::collections::BTreeSet<_> =
        zoomed.nodes.iter().filter(behind).copied().collect();
    assert!(!plain_behind.is_empty(), "nothing behind to compare");
    assert_eq!(
        plain_behind, zoomed_behind,
        "the zoom changed the plan behind the player"
    );
}

use super::*;
use crate::{
    blocks::BlockFacts,
    chunk::{Chunk, MIN_Y, Section},
    mesher::TerrainVertex,
    streaming::LodSampler,
};

const ORIGIN: TileKey = TileKey {
    x: 0,
    z: 0,
    level: 0,
};
#[test]
fn retiring_fine_stand_ins_request_detail_before_their_gpu_meshes_can_retire() {
    let column = (12, 0);
    let fine = TileKey {
        x: 12,
        z: 0,
        level: 0,
    };
    let mut plan = Plan::default();
    Arc::make_mut(&mut plan.nodes).insert(fine);
    let ready: FxHashMap<TileKey, ()> = [(fine, ())].into_iter().collect();
    let retiring = [column].into_iter().collect();
    let mut masks = FxHashMap::default();
    // A covered stand-in is ready, but empty: ordinary sampling skips it,
    // and selection leaves it out of `active`. It cannot yet replace the
    // old full-detail column, even though the near world has unloaded it.
    assert!(!plan.replaces(column, &ready, |key| masks.get(&key)
        == Some(&[u64::MAX; 4])));
    assert_eq!(
        retiring_detail(&plan, &retiring, |_| false, &masks).collect::<Vec<_>>(),
        [fine]
    );
    // The existing RequestDetail -> apply_fine path marks complete detail;
    // only then may selection retire it and publish the new mesh cutout.
    masks.insert(fine, [u64::MAX; 4]);
    assert!(
        retiring_detail(&plan, &retiring, |_| false, &masks)
            .next()
            .is_none()
    );
    assert!(plan.replaces(column, &ready, |key| masks.get(&key)
        == Some(&[u64::MAX; 4])));
}
#[test]
fn retiring_detail_requests_only_planned_columns_still_missing_detail() {
    let fine = |x| TileKey { x, z: 0, level: 0 };
    let mut plan = Plan::default();
    Arc::make_mut(&mut plan.nodes).extend((0..4).map(fine));
    Arc::make_mut(&mut plan.nodes).insert(fine(5));
    let retiring = (0..5).map(|x| (x, 0)).collect();
    let masks = [
        (fine(2), [u64::MAX; 4]),
        (fine(3), [u64::MAX, u64::MAX, u64::MAX, u64::MAX - 1]),
    ]
    .into_iter()
    .collect();
    let mut requested: Vec<_> =
        retiring_detail(&plan, &retiring, |column| column == (1, 0), &masks).collect();
    requested.sort_unstable();
    // Complete detail needs no request, nor a column whose own summary
    // is on its way. An unplanned retiree and a planned column that is
    // not retiring must not consume the budget.
    assert_eq!(requested, [fine(0), fine(3)]);
}
/// A near chunk is summarized when it leaves the full-detail area, not
/// when it arrives: its column is asked for once, and until its summary
/// is applied it asks the source for no detail.
#[test]
fn leaving_columns_ask_for_their_summary_and_wait_for_it() {
    let mut lod = Lod::scheduler_for_test();
    assert!(!lod.summarizes_arrivals());
    let fine = TileKey {
        x: 1,
        z: 0,
        level: 0,
    };
    let other = TileKey {
        x: 3,
        z: 0,
        level: 0,
    };
    Arc::make_mut(&mut lod.plan.nodes).extend([fine, other]);
    lod.cover(Some([(1, 0), (2, 0)].into_iter().collect()));
    assert!(
        lod.take_summary_asks(OBSERVE_AHEAD).is_empty(),
        "arrivals ask nothing"
    );
    lod.cover(Some([(2, 0)].into_iter().collect()));
    assert!(lod.retiring.contains(&(1, 0)));
    assert!(lod.summary_on_its_way((1, 0)));
    assert_eq!(lod.take_summary_asks(OBSERVE_AHEAD), [(1, 0)]);
    assert!(
        lod.take_summary_asks(OBSERVE_AHEAD).is_empty(),
        "asked once"
    );
    // Taken but not resident: the source's detail is asked for instead.
    assert!(!lod.summary_on_its_way((1, 0)));
    // Observed (as `Lod::observe` counts it): no detail until it is applied.
    lod.summarizing.insert((1, 0), 1);
    assert!(lod.summary_on_its_way((1, 0)));
    lod.finish_observed(
        (1, 0),
        ReducedColumns::new(Arc::new(std::array::from_fn(|_| Column::default()))),
    );
    assert!(!lod.summary_on_its_way((1, 0)));
    assert_eq!(lod.detail_masks.get(&fine), Some(&[u64::MAX; 4]));
    // Back in the full-detail area before it was taken: nothing to ask.
    lod.cover(Some([(2, 0), (3, 0)].into_iter().collect()));
    lod.cover(Some([(2, 0)].into_iter().collect()));
    assert!(lod.summary_on_its_way((3, 0)));
    lod.cover(Some([(2, 0), (3, 0)].into_iter().collect()));
    assert!(lod.take_summary_asks(OBSERVE_AHEAD).is_empty());
}
fn no_block_facts() -> BlockFacts {
    BlockFacts {
        states: Default::default(),
        contacts: Default::default(),
        air: BlockStateId(0),
        woods: Default::default(),
        sign_texts: Default::default(),
        experience: Default::default(),
    }
}
/// A queued summary shares sections, not the chunk map's outer `Chunk`:
/// the next edit reaches the resident chunk without copy-on-write.
#[test]
fn observing_keeps_the_resident_chunk_uniquely_owned() {
    use crate::chunk_map::ChunkMap;

    let mut lod = Lod::scheduler_for_test();
    let facts = no_block_facts();
    let key = (1, 0);
    let mut chunks = ChunkMap::default();
    chunks.insert(key, Arc::new(Chunk::empty(key.0, key.1)));
    lod.observe(chunks.get(&key).unwrap(), &facts);
    assert!(
        chunks
            .mutate_chunk(key, |chunk| Arc::get_mut(chunk).is_some())
            .unwrap(),
        "the queued summary must not keep the outer chunk shared"
    );
}
/// The handoff is a snapshot: a later edit and the source chunk's drop do
/// not change what the queued worker would summarize.
#[test]
fn observed_snapshot_survives_source_changes_and_drop() {
    let mut lod = Lod::scheduler_for_test();
    let facts = no_block_facts();
    let key = (2, 3);
    let mut chunk = Chunk::empty(key.0, key.1);
    chunk.set(0, 70, 0, 1);
    lod.observe(&chunk, &facts);
    let snapshot = lod.shared.observed.lock().unwrap().remove(&key).unwrap();

    chunk.set(0, 70, 0, 2);
    drop(chunk);

    let kinds = [0, KEPT, KEPT];
    let columns = summarize_sections(snapshot.min_y, &snapshot.sections, &kinds);
    assert_eq!(columns[0].surface.unwrap().state, BlockStateId(1));
}
/// The worker releases its section snapshot before handing the summary to
/// the sampler, whose storage and reduction work can be slow.
#[test]
fn worker_releases_observed_snapshot_before_sampler_observed() {
    struct ReleaseCheck {
        section: std::sync::Weak<Section>,
        released: bool,
    }
    impl LodSampler for ReleaseCheck {
        fn observed(&mut self, _key: (i32, i32), _columns: &Arc<[Column; 256]>) {
            self.released = self.section.upgrade().is_none();
        }
        fn sample(&mut self, _x: i32, _z: i32) -> Option<Surface> {
            None
        }
    }

    let mut lod = Lod::scheduler_for_test();
    let facts = no_block_facts();
    let key = (8, 9);
    let mut chunk = Chunk::empty(key.0, key.1);
    chunk.set(0, 70, 0, 1);
    let section = chunk
        .sections
        .iter()
        .find(|section| section.blocks.bits() != 0)
        .unwrap();
    let section = Arc::downgrade(section);
    lod.observe(&chunk, &facts);
    drop(chunk);

    let mut sampler = ReleaseCheck {
        section,
        released: false,
    };
    Observation::prepare(&lod.shared, key)
        .unwrap()
        .finish(&mut sampler, key);
    assert!(sampler.released);
}
#[test]
fn far_columns_still_age_in_visit_order_when_samplers_finish_in_reverse() {
    let mut lod = Lod::scheduler_for_test();
    lod.shared.kinds.set(vec![0, KEPT, KEPT]).unwrap();
    let facts = no_block_facts();
    for x in 0..=OBSERVE_AHEAD as i32 {
        let mut chunk = Chunk::empty(x, 0);
        chunk.set(0, 70, 0, if x == 0 { 1 } else { 2 });
        lod.observe(&chunk, &facts);
    }

    // Two idle sampling threads take work. The newer column finishes first.
    let take = || {
        let Some(SampleJob::Observe(key, send)) =
            take_sample_job(&lod.shared, std::time::Duration::ZERO, || {
                panic!("idle sampler missed the unload backlog")
            })
        else {
            panic!("no column to summarize");
        };
        (send, Observation::prepare(&lod.shared, key).unwrap())
    };
    let (first, older) = take();
    let (second, newer) = take();
    second.send(newer).unwrap();
    first.send(older).unwrap();

    for _ in 0..2 {
        let Ok(Some(Job::Preparing(key, receive))) =
            take_worker_job(&lod.shared, true, std::time::Duration::ZERO, || false)
        else {
            panic!("lost a column");
        };
        lod.finish_observed(key, receive.try_recv().unwrap().reduced);
    }
    // On cache pressure the last column visited is the one kept.
    lod.trim_saved(1);
    assert_eq!(
        lod.saved[&(1, 0)].surface(0).unwrap().state,
        BlockStateId(2)
    );
}

/// Re-observing one column replaces the queued snapshot and keeps one
/// completion: the worker summarizes only the latest handoff once.
#[test]
fn reobserving_replaces_the_snapshot_without_queueing_twice() {
    let mut lod = Lod::scheduler_for_test();
    let facts = no_block_facts();
    let key = (4, 5);
    let mut first = Chunk::empty(key.0, key.1);
    first.set(0, 70, 0, 1);
    lod.observe(&first, &facts);
    let mut latest = Chunk::empty(key.0, key.1);
    latest.set(0, 70, 0, 2);
    lod.observe(&latest, &facts);

    assert_eq!(lod.summarizing[&key], 1);
    assert_eq!(lod.shared.jobs.lock().unwrap().len(), 1);
    let snapshot = lod.shared.observed.lock().unwrap().remove(&key).unwrap();
    let kinds = [0, KEPT, KEPT];
    let columns = summarize_sections(snapshot.min_y, &snapshot.sections, &kinds);
    assert_eq!(columns[0].surface.unwrap().state, BlockStateId(2));
}
/// A new observation while the worker already has one in flight queues a
/// second completion; both results must drain `summarizing` to zero.
#[test]
fn reobserving_while_summarizing_keeps_both_completions() {
    let mut lod = Lod::scheduler_for_test();
    let facts = no_block_facts();
    let key = (6, 7);
    let mut first = Chunk::empty(key.0, key.1);
    first.set(0, 70, 0, 1);
    lod.observe(&first, &facts);
    let first_snapshot = lod.shared.observed.lock().unwrap().remove(&key).unwrap();

    let mut latest = Chunk::empty(key.0, key.1);
    latest.set(0, 70, 0, 2);
    lod.observe(&latest, &facts);
    assert_eq!(lod.summarizing[&key], 2);
    assert_eq!(lod.shared.jobs.lock().unwrap().len(), 2);

    let kinds = [0, KEPT, KEPT];
    let first_columns = summarize_sections(first_snapshot.min_y, &first_snapshot.sections, &kinds);
    lod.finish_observed(key, ReducedColumns::new(first_columns));
    assert_eq!(lod.summarizing[&key], 1);

    let latest_snapshot = lod.shared.observed.lock().unwrap().remove(&key).unwrap();
    let latest_columns =
        summarize_sections(latest_snapshot.min_y, &latest_snapshot.sections, &kinds);
    lod.finish_observed(key, ReducedColumns::new(latest_columns));
    assert!(!lod.summarizing.contains_key(&key));
    assert_eq!(lod.observing(), 0);
}
/// Leaving the same column a second time after a replan discarded its fine
/// tile and detail mask still restores the cached summary into the new
/// covered stand-in, so retiring sections do not wait indefinitely.
#[test]
fn revisiting_a_column_across_a_replan_restores_its_cached_summary() {
    let mut lod = Lod::scheduler_for_test();
    let column = (1, 0);
    let fine = TileKey {
        x: 1,
        z: 0,
        level: 0,
    };
    let columns = |height| {
        ReducedColumns::new(Arc::new(std::array::from_fn(|_| {
            Column::from_surface(Some(Surface {
                height,
                state: BlockStateId(1),
                water: None,
                biome: 0,
            }))
        })))
    };
    // First visit: cover, leave, summarize, and retire cleanly.
    lod.replan([16, 0], 2, 32, 0, None);
    assert!(lod.plan.nodes.contains(&fine));
    lod.cover(Some([column].into_iter().collect()));
    lod.cover(Some(FxHashSet::default()));
    assert_eq!(lod.take_summary_asks(OBSERVE_AHEAD), [column]);
    lod.summarizing.insert(column, 1);
    lod.finish_observed(column, columns(70));
    let saved_arc = Arc::clone(&lod.saved[&column]);
    lod.prune_retiring();
    assert!(!lod.retiring.contains(&column));
    assert_eq!(lod.ready[&fine].surface(0).unwrap().height, 70);

    // Replan far away and back: the fine tile and its detail mask are
    // discarded while `saved` keeps the summary.
    lod.replan([10_000, 0], 2, 32, 0, None);
    assert!(!lod.ready.contains_key(&fine));
    assert!(!lod.detail_masks.contains_key(&fine));
    assert!(lod.saved.contains_key(&column));
    lod.replan([16, 0], 2, 32, 0, None);
    assert!(lod.plan.nodes.contains(&fine));

    // Second visit: entering coverage creates an empty stand-in without a
    // detail mask; leaving with the same unchanged terrain must reapply
    // the cached summary and allow retirement.
    lod.cover(Some([column].into_iter().collect()));
    assert!(lod.ready[&fine].surface(0).is_none());
    assert!(!lod.detail_masks.contains_key(&fine));
    lod.cover(Some(FxHashSet::default()));
    assert_eq!(lod.take_summary_asks(OBSERVE_AHEAD), [column]);
    lod.summarizing.insert(column, 1);
    lod.finish_observed(column, columns(70));
    assert!(Arc::ptr_eq(&lod.saved[&column], &saved_arc));
    assert_eq!(lod.detail_masks.get(&fine), Some(&[u64::MAX; 4]));
    assert_eq!(lod.ready[&fine].surface(0).unwrap().height, 70);
    lod.prune_retiring();
    assert!(!lod.retiring.contains(&column));
    assert!(!lod.covered.contains(&column));
}
/// Re-entering coverage leaves the previous detail mask intact; on the next
/// departure, `prune_retiring` must keep holding the column until its new
/// observed summary arrives instead of flashing the stale far silhouette.
#[test]
fn prune_retiring_waits_for_pending_summary_despite_existing_detail_mask() {
    let mut lod = Lod::scheduler_for_test();
    let column = (1, 0);
    let fine = TileKey {
        x: 1,
        z: 0,
        level: 0,
    };
    let columns = |height| {
        ReducedColumns::new(Arc::new(std::array::from_fn(|_| {
            Column::from_surface(Some(Surface {
                height,
                state: BlockStateId(1),
                water: None,
                biome: 0,
            }))
        })))
    };
    Arc::make_mut(&mut lod.plan.nodes).insert(fine);
    lod.cover(Some([column].into_iter().collect()));
    lod.cover(Some(FxHashSet::default()));
    assert_eq!(lod.take_summary_asks(OBSERVE_AHEAD), [column]);
    lod.summarizing.insert(column, 1);
    lod.finish_observed(column, columns(70));
    lod.prune_retiring();
    assert!(!lod.retiring.contains(&column));
    assert_eq!(lod.detail_masks.get(&fine), Some(&[u64::MAX; 4]));

    // Re-enter and depart after an edit: the old detail mask is still
    // complete, so retiring must wait for both the queued ask and the
    // in-flight observation before releasing the column.
    lod.cover(Some([column].into_iter().collect()));
    lod.cover(Some(FxHashSet::default()));
    lod.prune_retiring();
    assert!(lod.retiring.contains(&column), "waiting on summary ask");
    assert!(lod.covered.contains(&column));

    assert_eq!(lod.take_summary_asks(OBSERVE_AHEAD), [column]);
    lod.summarizing.insert(column, 1);
    lod.prune_retiring();
    assert!(
        lod.retiring.contains(&column),
        "waiting on in-flight summary"
    );
    assert!(lod.covered.contains(&column));

    lod.finish_observed(column, columns(95));
    lod.prune_retiring();
    assert!(!lod.retiring.contains(&column));
    assert!(!lod.covered.contains(&column));
    assert_eq!(lod.ready[&fine].surface(0).unwrap().height, 95);
}
/// Out-of-plan departing columns are not asked for summaries, and in-plan
/// asks drain within the caller's budget while deferred columns remain held
/// for subsequent ticks (and drop cleanly if a later replan removes them).
#[test]
fn summary_asks_filter_out_of_plan_columns_and_drain_within_budget() {
    let mut lod = Lod::scheduler_for_test();
    let fine = |x| TileKey { x, z: 0, level: 0 };
    let planned: Vec<(i32, i32)> = (0..10).map(|x| (x, 0)).collect();
    let out_of_plan = (20, 0);
    let too_coarse_tile = TileKey {
        x: 0,
        z: 1,
        level: 5,
    };
    let too_coarse_col = (0, 32);
    {
        let nodes = Arc::make_mut(&mut lod.plan.nodes);
        nodes.extend(planned.iter().map(|&(x, _)| fine(x)));
        nodes.insert(too_coarse_tile);
    }
    let all: FxHashSet<_> = planned
        .iter()
        .copied()
        .chain([out_of_plan, too_coarse_col])
        .collect();
    lod.cover(Some(all));
    lod.cover(Some(FxHashSet::default()));

    assert!(!lod.summary_on_its_way(out_of_plan));
    assert!(!lod.summary_on_its_way(too_coarse_col));
    for &col in &planned {
        assert!(lod.summary_on_its_way(col));
    }

    // First tick hands off at most `OBSERVE_AHEAD` columns; deferred ones
    // stay queued and held in `retiring` without falling back to detail.
    let first = lod.take_summary_asks(OBSERVE_AHEAD);
    assert_eq!(first.len(), OBSERVE_AHEAD);
    let first_set: FxHashSet<_> = first.iter().copied().collect();
    assert_eq!(first_set.len(), OBSERVE_AHEAD);
    let deferred: Vec<_> = planned
        .iter()
        .copied()
        .filter(|col| !first_set.contains(col))
        .collect();
    assert_eq!(deferred.len(), 2);
    for &col in &deferred {
        assert!(lod.summary_on_its_way(col));
    }
    lod.prune_retiring();
    for &col in &deferred {
        assert!(lod.retiring.contains(&col), "deferred column stays held");
    }
    assert!(
        retiring_detail(
            &lod.plan,
            &lod.retiring,
            |col| lod.summary_on_its_way(col),
            &lod.detail_masks,
        )
        .all(|key| !deferred.contains(&(key.x, key.z)))
    );

    // If one deferred column leaves the plan before the next tick, it is
    // skipped and only the still-planned column is handed off.
    Arc::make_mut(&mut lod.plan.nodes).remove(&fine(deferred[0].0));
    let second = lod.take_summary_asks(OBSERVE_AHEAD);
    assert_eq!(second, [deferred[1]]);
    assert!(lod.take_summary_asks(OBSERVE_AHEAD).is_empty());
    assert!(!lod.summary_on_its_way(deferred[0]));
}
/// A server's kept terrain is the summaries: every arriving chunk is
/// summarized as before, and nothing is asked when one leaves.
#[test]
fn sources_keeping_summaries_summarize_arrivals() {
    let mut lod = Lod::scheduler_for_test();
    lod.keeps_observed = true;
    assert!(lod.summarizes_arrivals());
    lod.cover(Some([(1, 0)].into_iter().collect()));
    lod.cover(Some(FxHashSet::default()));
    assert!(lod.take_summary_asks(OBSERVE_AHEAD).is_empty());
}
#[test]
fn reduced_far_detail_only_merges_tiles_away_from_the_near_terrain() {
    let leaves = |plan: &Plan| {
        plan.nodes
            .iter()
            .filter(|k| !plan.split.contains(k))
            .count()
    };
    for camera in [[0, 0], [100, -40]] {
        for distance in [64, 128, 512, 1024] {
            let full = Plan::new(camera, 12, distance);
            let reduced =
                Plan::with_previous(camera, 12, distance, &Plan::default(), 0, true, None);
            // Never finer than Full anywhere, and as fine next to the
            // full-detail area, whose edge the finest tiles match.
            assert!(reduced.split.is_subset(&full.split));
            assert_eq!(reduced.roots, full.roots);
            for key in reduced.nodes.iter().filter(|k| !reduced.split.contains(k)) {
                if key.distance(camera) < 12 * 16 + 16 {
                    assert_eq!(key.level, 0, "{key:?}");
                }
            }
            let (full, reduced) = (leaves(&full), leaves(&reduced));
            // At 64 chunks most tiles are the near area's finest, the
            // same in both: about half there, well under from 128.
            let bound = if distance == 64 { full * 21 / 20 } else { full };
            assert!(
                reduced * 2 < bound,
                "{reduced} of {full} tiles at {distance}"
            );
        }
    }
}
#[test]
fn far_plan_is_bounded_and_near_tiles_align_with_chunks() {
    for camera in [[0, 0], [-1, -17], [1023, -4097]] {
        for distance in [64, 256, 1024] {
            let plan = Plan::new(camera, 12, distance);
            assert!(plan.nodes.len() < 12000, "{} nodes", plan.nodes.len());
            assert!(plan.roots.iter().all(|key| key.level <= MAX_LEVEL));
            for key in plan.nodes.iter() {
                if !plan.split.contains(key) && key.distance(camera) < 12 * 16 {
                    assert_eq!(key.level, 0);
                }
            }
            let cells = plan
                .nodes
                .iter()
                .filter(|k| !plan.split.contains(k))
                .count();
            assert!(cells < 10000);
        }
    }
    assert_eq!(
        TileKey {
            x: -1,
            z: -2,
            level: 1
        }
        .origin(),
        [-32, 0, -64]
    );
}
#[test]
fn world_wide_plans_stay_small_and_cover_every_level() {
    // About 10 000 nodes at a corner of the world, 9 000 at its centre.
    const WORLD_PLAN_NODES: usize = 16_384;
    for (camera, elevation) in [
        ([0, 0], 0),
        ([115, 135], 49_000_000),
        ([-30_000_000, 29_999_000], 90),
    ] {
        let plan = Plan::with_previous(
            camera,
            12,
            MAX_CHUNKS,
            &Plan::default(),
            elevation,
            false,
            None,
        );
        let reduced = Plan::with_previous(
            camera,
            12,
            MAX_CHUNKS,
            &Plan::default(),
            elevation,
            true,
            None,
        );
        let top = plan.nodes.iter().map(|k| k.level).max().unwrap();
        assert_eq!(top, MAX_LEVEL, "{camera:?} y={elevation}: roots stop short");
        assert!(
            plan.nodes.len() < WORLD_PLAN_NODES,
            "{camera:?} y={elevation}: {} nodes",
            plan.nodes.len()
        );
        assert!(
            reduced.nodes.len() <= plan.nodes.len(),
            "{camera:?} y={elevation}: reduced has {} nodes, full {}",
            reduced.nodes.len(),
            plan.nodes.len()
        );
        // Every level from the finest planned one up to the roots has tiles.
        let finest = plan.nodes.iter().map(|k| k.level).min().unwrap();
        for level in finest..=MAX_LEVEL {
            assert!(
                plan.nodes.iter().any(|k| k.level == level),
                "{camera:?} y={elevation}: no level-{level} tile"
            );
        }
    }
}
#[test]
fn aerial_distance_avoids_unseen_full_detail_outside_the_near_area() {
    let ground = Plan::new([0, 0], 12, 1024);
    let high = Plan::with_previous([0, 0], 12, 1024, &Plan::default(), 1024, false, None);
    assert!(high.nodes.len() < ground.nodes.len());
    assert!(
        high.nodes.contains(&ORIGIN),
        "near full-detail footprint stays exact"
    );
    assert!(
        !high.nodes.contains(&TileKey {
            x: 20,
            z: 0,
            level: 0
        }),
        "far terrain viewed from high above needs distance-appropriate detail"
    );
}
#[test]
fn late_parent_keeps_ready_detail_and_only_fills_missing_children() {
    let parent = TileKey {
        x: -1,
        z: 0,
        level: 1,
    };
    let mut plan = Plan::default();
    plan.roots.push(parent);
    Arc::make_mut(&mut plan.nodes).insert(parent);
    Arc::make_mut(&mut plan.split).insert(parent);
    Arc::make_mut(&mut plan.nodes).extend(parent.children());
    let mut ready: FxHashMap<TileKey, Vec<Column>> = FxHashMap::default();
    ready.insert(parent, vec![]);
    ready.insert(parent.children()[0], vec![]);
    let mut selected = Vec::new();
    ready.remove(&parent);
    assert!(!plan.select(parent, &ready, &mut selected));
    assert_eq!(selected, [parent.children()[0]]);
    ready.insert(parent, vec![]);
    selected.clear();
    assert!(plan.select(parent, &ready, &mut selected));
    assert_eq!(selected, [parent.children()[0], parent]);
    for child in parent.children() {
        ready.insert(child, vec![]);
    }
    selected.clear();
    assert!(plan.select(parent, &ready, &mut selected));
    assert_eq!(selected, parent.children());
}
#[test]
fn a_shrunk_render_distance_keeps_columns_until_their_planned_tiles_are_ready() {
    // Render distance 64 under LOD 64: every tile inside it is a level-0
    // stand-in for a covered column, and only the roots are sampled.
    let camera = [8, 8];
    let before = Plan::new(camera, 64, 64);
    let after = Plan::with_previous(camera, 8, 64, &before, 0, false, None);
    let mut ready: FxHashMap<TileKey, ()> = before
        .nodes
        .iter()
        .filter(|key| key.level == 0 || before.roots.contains(key))
        .map(|&key| (key, ()))
        .collect();
    ready.retain(|key, _| after.nodes.contains(key));
    let contains = |key: &TileKey, (x, z): (i32, i32)| {
        let [ox, _, oz] = key.origin();
        (ox..ox + key.size()).contains(&(x * 16)) && (oz..oz + key.size()).contains(&(z * 16))
    };
    // 24 chunks out, now past the render distance: its planned tile was
    // split before, so never sampled. The ready root reaches the seam, so
    // it stands in for nothing: the column stays until its tile is in.
    let column = (24, 0);
    let mut selected = Vec::new();
    for &root in &after.roots {
        after.select(root, &ready, &mut selected);
    }
    assert!(!selected.iter().any(|key| contains(key, column)));
    assert!(!after.replaces(column, &ready, |_| true));
    let planned = TileKey {
        x: 12,
        z: 0,
        level: 1,
    };
    assert!(after.nodes.contains(&planned) && before.split.contains(&planned));
    ready.insert(planned, ());
    assert!(after.replaces(column, &ready, |_| true));
    // 12 chunks out, its level-0 tile is the stand-in until filled.
    assert!(!after.replaces((12, 0), &ready, |_| false));
    assert!(after.replaces((12, 0), &ready, |_| true));
    // Past the far terrain nothing waits.
    assert!(after.replaces((100, 0), &ready, |_| false));
}
#[test]
fn detail_survives_movement_across_a_split_threshold() {
    let before = Plan::new([0, 0], 2, 256);
    let after = Plan::with_previous([16, 0], 2, 256, &before, 0, false, None);
    let mut retained = 0;
    let range = i64::from(256 * 16);
    for key in before.split.iter() {
        if key.distance([16, 0]) < key.size() * 10 && key.reach([16, 0]) <= range * range {
            assert!(after.split.contains(key));
            retained += 1;
        }
    }
    assert!(retained > 100);
    assert!(after.nodes.len() < 16000);
}
#[test]
fn a_split_tile_stays_split_a_little_past_the_detail_ring() {
    // Detail 40 puts the ring of full detail at 656 blocks, past where
    // level 2 tiles split by their width (8 * 64 = 512): the ring alone
    // splits this one, 640 blocks away.
    let tile = TileKey {
        x: 10,
        z: 0,
        level: 2,
    };
    let before = Plan::new([0, 0], 40, 256);
    assert!(before.split.contains(&tile));
    // 670 blocks: past the ring, inside 5% of it.
    let held = Plan::with_previous([-30, 0], 40, 256, &before, 0, false, None);
    assert!(held.split.contains(&tile));
    // Not held without having been split: it was never in the ring.
    assert!(!Plan::new([-30, 0], 40, 256).split.contains(&tile));
    // 700 blocks: past the margin.
    let gone = Plan::with_previous([-60, 0], 40, 256, &before, 0, false, None);
    assert!(!gone.split.contains(&tile));
}
#[test]
fn reduced_material_votes_ignore_light_and_retain_exposure() {
    let mut columns: [Column; 256] = std::array::from_fn(|_| Column::default());
    for i in 0..16 {
        columns[(i / 4) * 16 + i % 4].spans.push(Span {
            min: 60,
            max: 64,
            state: BlockStateId(if i < 10 { 2 } else { 1 }),
            biome: 0,
            light: if i < 10 { (i as u16 + 6) << 4 } else { 0 },
        });
    }
    let coarse = Column::reduced(&columns, 0, 0, 4);
    assert_eq!(coarse.spans.len(), 1);
    assert_eq!(
        coarse.spans[0].state,
        BlockStateId(2),
        "majority grass must beat dark dirt"
    );
    assert_eq!(coarse.spans[0].light, 240, "retain sampled sky exposure");
    for column in &mut columns {
        for span in &mut column.spans {
            span.light = 0;
        }
    }
    assert_eq!(
        Column::reduced(&columns, 0, 0, 4).spans[0].light,
        0,
        "unlit caves stay unlit"
    );
    columns[0].spans[0].light = 7 << 12;
    assert_eq!(
        Column::reduced(&columns, 0, 0, 4).spans[0].light,
        7 << 12,
        "block light does not invent skylight"
    );
}
/// A snow layer is no span of its own: it marks the block it lies on, also
/// from the section above, and a cell where most columns have one.
#[test]
fn snow_layers_mark_the_top_block_and_mostly_snowy_cells() {
    let kinds = [AIR, KEPT, SNOW, KEPT | FLUID];
    let cell = |snowy: usize| {
        let mut chunk = Chunk::empty(0, 0);
        for i in 0..16 {
            chunk.set(i as i32 % 4, 79, i as i32 / 4, 1);
            if i < snowy {
                chunk.set(i as i32 % 4, 80, i as i32 / 4, 2);
            }
        }
        summarize(&chunk, &kinds)
    };
    let top = |column: &Column| {
        assert_eq!(column.spans.len(), 1);
        let span = column.spans[0];
        assert_eq!((span.min, span.max, span.state), (79, 80, BlockStateId(1)));
        span.light
    };
    let columns = cell(9);
    assert_eq!(top(&columns[0]), 0xf0 | SNOW_ON_TOP);
    assert_eq!(top(&columns[3 * 16 + 3]), 0xf0);
    assert_eq!(top(&Column::reduced(&columns, 0, 0, 4)), 0xf0 | SNOW_ON_TOP);
    assert_eq!(top(&Column::reduced(&cell(8), 0, 0, 4)), 0xf0);
}
#[test]
fn nearly_full_blocks_are_kept() {
    assert!(nearly_full("minecraft:powder_snow"));
    assert!(nearly_full("minecraft:dirt_path"));
    assert!(nearly_full("minecraft:oak_stairs"));
    assert!(nearly_full("minecraft:oak_fence"));
    assert!(!nearly_full("minecraft:wheat"));
}
#[test]
fn kelp_to_the_surface_is_drawn_as_water() {
    // 0 air, 1 stone, 2 water, 3 kelp (holds water, draws as none).
    let kinds = [AIR, KEPT, KEPT | FLUID, KEPT | FLUID | WATERY];
    let mut chunk = Chunk::empty(0, 0);
    for x in [3, 4] {
        for y in MIN_Y..40 {
            chunk.set(x, y, 3, 1);
        }
    }
    for y in 40..63 {
        chunk.set(3, y, 3, 3);
        chunk.set(4, y, 3, 2);
    }
    let water = water_source(&kinds);
    assert_eq!(water, Some(BlockStateId(2)));
    let kelp = Column::from_chunk(&chunk, &kinds, water, 3, 3);
    let sea = Column::from_chunk(&chunk, &kinds, water, 4, 3);
    assert_eq!(kelp.spans, sea.spans);
    assert_eq!(
        kelp.spans.last().map(|s| (s.min, s.max, s.state)),
        Some((40, 63, BlockStateId(2)))
    );
    assert_eq!(kelp.surface.unwrap().water, Some((63, BlockStateId(2))));
    assert_eq!(kelp.surface.unwrap().height, 40);
}
fn span(min: i16, max: i16, state: u32) -> Span {
    Span {
        min,
        max,
        state: BlockStateId(state),
        biome: 0,
        light: 240,
    }
}

/// A crown that covers the cell fills it and keeps the lone trunk under
/// it; the same crown over one corner of a cell sixteen times wider
/// covers only 16 of its 256 columns, so it does not fill that cell, and
/// its trunk still stands.
#[test]
fn coarse_voxels_keep_a_crown_that_covers_the_cell_and_its_trunk() {
    let mut columns = std::array::from_fn(|_| Column {
        surface: None,
        spans: vec![span(0, 4, 1)].into(),
    });
    // One trunk column under a crown over the whole footprint.
    columns[0].spans.push(span(4, 12, 2));
    for z in 0..4 {
        for x in 0..4 {
            columns[z * 16 + x].spans.push(span(12, 14, 3));
        }
    }
    assert_eq!(
        Column::reduced(&columns, 0, 0, 4).spans,
        [span(0, 4, 1), span(4, 12, 2), span(12, 14, 3)]
    );
    assert_eq!(Column::reduced(&columns, 0, 0, 1), columns[0]);
    let reduced = ReducedColumns::new(Arc::new(columns));
    assert_eq!(
        reduced.get(0, 0, 4),
        [span(0, 4, 1), span(4, 12, 2), span(12, 14, 3)]
    );
    assert_eq!(reduced.get(4, 8, 4), [span(0, 4, 1)]);
    assert_eq!(
        reduced.get(0, 0, 16),
        [span(0, 4, 1), span(4, 12, 2)],
        "a crown over one corner of a 16-wide cell covers 16 of 256 columns: it does not fill the cell, and its trunk stays"
    );
}
/// A tree standing apart from its neighbours covers only a few columns of
/// a wide cell. Its floating crown must not fill the whole cell (that
/// joined a cherry grove into pink slabs); the lone trunk beneath it
/// stays, so a crown drawn at a finer width keeps its support.
#[test]
fn sparse_canopy_over_grass_does_not_fill_a_wide_footprint() {
    // 16x16 footprint, grass everywhere, one tree in its top-left cell:
    // trunk at (0, 0), leaves on 4 columns of the 16 there (and of the
    // 256 in the whole footprint): three over grass and one, at (2, 2),
    // over a void with no ground span at all. The crown is split into two
    // spans, as shaded leaves can be, so an upper layer cannot ride on
    // the lower; the void column must not count as rooted just because
    // its leaves are its lowest span.
    let mut columns: [Column; 256] = std::array::from_fn(|_| Column {
        surface: None,
        spans: vec![span(0, 4, 1)].into(),
    });
    columns[0].spans.push(span(4, 12, 2));
    for (x, z) in [(0, 0), (1, 0), (0, 1)] {
        let column = &mut columns[z * 16 + x];
        column.spans.push(span(12, 13, 3));
        column.spans.push(span(13, 14, 3));
    }
    columns[2 * 16 + 2].spans = vec![span(12, 13, 3), span(13, 14, 3)].into();
    assert_eq!(
        Column::reduced(&columns, 4, 0, 4).spans,
        [span(0, 4, 1)],
        "grass without a tree stays grass"
    );
    assert_eq!(
        Column::reduced(&columns, 0, 0, 4).spans,
        [span(0, 4, 1), span(4, 12, 2)],
        "4 leaf columns of 16 must not fill the cell; the lone trunk stays"
    );
    assert_eq!(
        Column::reduced(&columns, 0, 0, 16).spans,
        [span(0, 4, 1), span(4, 12, 2)],
        "4 leaf columns of 256 must not fill the cell; the lone trunk stays"
    );
}
/// A crown covering most of its cell still fills it, leaves and all; the
/// boundary is a strict majority of the footprint's columns.
#[test]
fn a_crown_covering_most_of_a_cell_keeps_its_leaves_and_trunk() {
    let mut columns: [Column; 256] = std::array::from_fn(|_| Column {
        surface: None,
        spans: vec![span(0, 4, 1)].into(),
    });
    columns[0].spans.push(span(4, 12, 2));
    // 9 of the cell's 16 columns hold leaves.
    for (x, z) in [
        (0, 0),
        (1, 0),
        (2, 0),
        (0, 1),
        (1, 1),
        (2, 1),
        (0, 2),
        (2, 2),
        (3, 3),
    ] {
        columns[z * 16 + x].spans.push(span(12, 14, 3));
    }
    assert_eq!(
        Column::reduced(&columns, 0, 0, 4).spans,
        [span(0, 4, 1), span(4, 12, 2), span(12, 14, 3)],
        "a crown on 9 columns of 16 fills the cell"
    );
    // 8 of 16 is half the cell, not most of it: only the trunk stays.
    columns[3 * 16 + 3].spans = vec![span(0, 4, 1)].into();
    assert_eq!(
        Column::reduced(&columns, 0, 0, 4).spans,
        [span(0, 4, 1), span(4, 12, 2)],
        "8 leaf columns of 16 are not a majority"
    );
}
/// Heights most of a cell does not hold still stand when they are joined
/// to the ground: a knoll's top three columns are drawn, as any terrain
/// was before, instead of being flattened to the majority height.
#[test]
fn sloped_ground_keeps_minority_peaks() {
    let mut columns: [Column; 256] = std::array::from_fn(|_| Column {
        surface: None,
        spans: vec![span(0, 4, 1)].into(),
    });
    for (x, z) in [(1, 1), (2, 1), (1, 2)] {
        columns[z * 16 + x].spans[0] = span(0, 8, 1);
    }
    assert_eq!(
        Column::reduced(&columns, 0, 0, 4).spans,
        [span(0, 8, 1)],
        "three high columns of sixteen still stand on the ground"
    );
}
/// A cave under a trunk does not unroot it: the trunk is a run above a
/// gap the rest of the footprint covers, so it is ground, and the crown on
/// it is rooted too. A majority crown fills the cell over its trunk; a
/// sparse crown is dropped, yet the lone trunk above the cave (one column
/// of 16) is still emitted, and no crown is left hanging.
#[test]
fn a_cave_under_a_trunk_keeps_the_trunk_and_its_majority_crown() {
    let floor = MIN_Y as i16;
    let mut columns: [Column; 256] = std::array::from_fn(|_| Column {
        surface: None,
        spans: vec![span(floor, 4, 1)].into(),
    });
    // The trunk column: ground, a cave at -10..-6, ground to the surface,
    // then the trunk.
    columns[0].spans = vec![span(floor, -10, 1), span(-6, 4, 1), span(4, 12, 2)].into();
    // 9 leaf columns of the 16, the trunk's own included: a majority.
    for (x, z) in [
        (0, 0),
        (1, 0),
        (2, 0),
        (0, 1),
        (1, 1),
        (2, 1),
        (0, 2),
        (1, 2),
        (3, 3),
    ] {
        columns[z * 16 + x].spans.push(span(12, 14, 3));
    }
    assert_eq!(
        Column::reduced(&columns, 0, 0, 4).spans,
        [span(floor, 4, 1), span(4, 12, 2), span(12, 14, 3)],
        "the trunk above a cave stays under its majority crown"
    );
    // 8 leaves: no majority crown; the trunk above the cave still stands.
    columns[3 * 16 + 3].spans = vec![span(floor, 4, 1)].into();
    assert_eq!(
        Column::reduced(&columns, 0, 0, 4).spans,
        [span(floor, 4, 1), span(4, 12, 2)],
        "a lone trunk above a cave is still emitted; the sparse crown is dropped"
    );
}
/// A cave that fills the whole footprint: every column has ground, the
/// cave air, then a roof. The roof run is most of the footprint at its own
/// start, so it is rooted; the trunk above it inherits that root and the
/// majority crown stands on it instead of hanging over a gap. A sparse
/// crown is dropped, and the rooted trunk still stands.
#[test]
fn a_cave_under_the_whole_footprint_keeps_the_roof_trunk_and_crown() {
    let floor = MIN_Y as i16;
    let mut columns: [Column; 256] = std::array::from_fn(|_| Column {
        surface: None,
        spans: vec![span(floor, -10, 1), span(-6, 4, 1)].into(),
    });
    columns[0].spans.push(span(4, 12, 2));
    for (x, z) in [
        (0, 0),
        (1, 0),
        (2, 0),
        (0, 1),
        (1, 1),
        (2, 1),
        (0, 2),
        (1, 2),
        (3, 3),
    ] {
        columns[z * 16 + x].spans.push(span(12, 14, 3));
    }
    assert_eq!(
        Column::reduced(&columns, 0, 0, 4).spans,
        [
            span(floor, -10, 1),
            span(-6, 4, 1),
            span(4, 12, 2),
            span(12, 14, 3)
        ],
        "a roof, trunk and majority crown over a footprint-wide cave"
    );
    // 8 leaves: no majority crown; the trunk over the roof still stands.
    columns[3 * 16 + 3].spans = vec![span(floor, -10, 1), span(-6, 4, 1)].into();
    assert_eq!(
        Column::reduced(&columns, 0, 0, 4).spans,
        [span(floor, -10, 1), span(-6, 4, 1), span(4, 12, 2)],
        "a sparse crown over a footprint-wide cave is dropped; the rooted trunk stands"
    );
}
/// Floating foliage at the same height as a rooted trunk used to outvote
/// the trunk: the height was neither most of the footprint nor mostly
/// rooted, so it was dropped and the trunk was cut into pieces around the
/// leaves. The rooted material is kept when nothing unrooted shares it; a
/// sparse floating crown on its own is still not drawn.
#[test]
fn floating_leaves_do_not_cut_a_rooted_trunk() {
    let mut columns: [Column; 256] = std::array::from_fn(|_| Column {
        surface: None,
        spans: vec![span(0, 4, 1)].into(),
    });
    // One trunk runs from the ground to 16; three other columns hold
    // leaves at 8..12, at the trunk's own height.
    columns[0].spans.push(span(4, 16, 2));
    for (x, z) in [(1, 1), (2, 1), (3, 1)] {
        columns[z * 16 + x].spans.push(span(8, 12, 3));
    }
    assert_eq!(
        Column::reduced(&columns, 0, 0, 4).spans,
        [span(0, 4, 1), span(4, 16, 2)],
        "the rooted trunk stays whole through the height its neighbours' leaves share"
    );
    // A rooted knoll top under the same floating leaves is kept too; the
    // leaves beside it are not.
    columns[0].spans = vec![span(0, 12, 1)].into();
    assert_eq!(
        Column::reduced(&columns, 0, 0, 4).spans,
        [span(0, 12, 1)],
        "the rooted top at the leaves' height is kept and the leaves are not"
    );
}
/// A floating island with an uneven bottom (the End's islands, an
/// overworld floating island): a terrace's first run starts above the
/// footprint's floor, but the footprint covers the gap under it, so the
/// terrace is rooted and its minority top stays drawn.
#[test]
fn a_floating_islands_terraces_stay_rooted() {
    let mut columns: [Column; 256] = std::array::from_fn(|_| Column {
        surface: None,
        spans: vec![span(50, 60, 1)].into(),
    });
    // Four columns rise higher and start higher (bottom 55).
    for (x, z) in [(0, 0), (1, 0), (0, 1), (1, 1)] {
        columns[z * 16 + x].spans = vec![span(55, 62, 1)].into();
    }
    // [50, 55) is covered by the 12 lower columns; [60, 62) is the
    // terrace top, held by the 4 high columns alone, rooted because the
    // footprint is solid at 54.
    assert_eq!(
        Column::reduced(&columns, 0, 0, 4).spans,
        [span(50, 62, 1)],
        "a higher terrace over the island's lower layers stays rooted"
    );
}
/// A run over open air is kept only when it covers most of the cell: an
/// overhang's underside is a gap the footprint does not cover, so a
/// minority overhang no longer paints the whole cell; a wide one still
/// does. (Before, one overhanging column filled the cell.)
#[test]
fn an_overhang_over_open_air_is_drawn_only_when_it_covers_the_cell() {
    let mut columns: [Column; 256] = std::array::from_fn(|_| Column {
        surface: None,
        spans: vec![span(0, 60, 1)].into(),
    });
    for (x, z) in [(0, 0), (1, 0), (2, 0), (0, 1), (1, 1)] {
        columns[z * 16 + x].spans.push(span(65, 70, 2));
    }
    assert_eq!(
        Column::reduced(&columns, 0, 0, 4).spans,
        [span(0, 60, 1)],
        "five overhanging columns of sixteen no longer fill the cell"
    );
    // Nine of sixteen do.
    for (x, z) in [(2, 1), (0, 2), (1, 2), (2, 2)] {
        columns[z * 16 + x].spans.push(span(65, 70, 2));
    }
    assert_eq!(
        Column::reduced(&columns, 0, 0, 4).spans,
        [span(0, 60, 1), span(65, 70, 2)],
        "a majority overhang still fills the cell"
    );
}
/// A crown wider than one cell covers several cells beside its trunk.
/// A cell whose share of the crown is most of it (9+ columns) draws that
/// part of the canopy, with or without the trunk in it: a 7x7 crown at
/// the corner of the 4x4 cell grid draws its trunk cell and the three
/// neighbouring cells as a 2x2-cell crown at crown height (the crown is
/// continuous there, and the trunk cell is one of the four). A cell the
/// crown only clips (8 of 16) stays grass, so a 6x6 crown is one cell wide.
#[test]
fn a_wide_crown_draws_its_majority_cells_and_not_the_cells_it_clips() {
    let mut columns: [Column; 256] = std::array::from_fn(|_| Column {
        surface: None,
        spans: vec![span(0, 4, 1)].into(),
    });
    columns[0].spans.push(span(4, 12, 2));
    // A 7x7 crown over columns 0..7 of the chunk. Its trunk cell (0, 0)
    // covers 16 columns, and the cell at (4, 0) covers 3x4 = 12.
    for z in 0..7 {
        for x in 0..7 {
            columns[z * 16 + x].spans.push(span(12, 14, 3));
        }
    }
    assert_eq!(
        Column::reduced(&columns, 0, 0, 4).spans,
        [span(0, 4, 1), span(4, 12, 2), span(12, 14, 3)],
        "the trunk cell of a 7x7 crown"
    );
    assert_eq!(
        Column::reduced(&columns, 4, 0, 4).spans,
        [span(0, 4, 1), span(12, 14, 3)],
        "the neighbouring majority canopy cell is drawn beside the trunk cell; no trunk here"
    );
    // Clip the crown to 6x6: the cell at (4, 0) takes 2x4 = 8 columns,
    // not most of it, and is grass; the trunk cell still covers it.
    for z in 0..7 {
        columns[z * 16 + 6].spans = vec![span(0, 4, 1)].into();
    }
    for x in 0..6 {
        columns[6 * 16 + x].spans = vec![span(0, 4, 1)].into();
    }
    assert_eq!(
        Column::reduced(&columns, 4, 0, 4).spans,
        [span(0, 4, 1)],
        "a 6x6 crown clips the neighbouring cell by 8 of 16 columns: grass"
    );
    assert_eq!(
        Column::reduced(&columns, 0, 0, 4).spans,
        [span(0, 4, 1), span(4, 12, 2), span(12, 14, 3)],
        "the trunk cell still has all 16 columns of the 6x6 crown"
    );
}
/// A chunk is reduced to the one cell width that reads it, when it does.
///
/// Reducing to all four widths up front cost 405 us of a far terrain
/// thread for every chunk the world sent, where at most one is read.
#[test]
fn a_chunk_is_reduced_only_to_the_width_that_reads_it() {
    let built = |reduced: &ReducedColumns| {
        reduced
            .levels
            .iter()
            .enumerate()
            .filter(|(_, level)| level.get().is_some())
            .map(|(level, _)| 2usize << level)
            .collect::<Vec<_>>()
    };
    let reduced = ReducedColumns::new(Arc::new(std::array::from_fn(|i| Column {
        surface: None,
        spans: vec![Span {
            min: 0,
            max: 4 + (i % 3) as i16,
            state: BlockStateId(1),
            biome: 0,
            light: 240,
        }]
        .into(),
    })));
    assert!(built(&reduced).is_empty(), "nothing is reduced unread");
    // A tile of full-detail cells reads the chunk's own columns.
    reduced.get(3, 5, 1);
    assert!(built(&reduced).is_empty());
    reduced.get(4, 8, 4);
    assert_eq!(built(&reduced), [4]);
    // Read again, and the reduction is the one already built.
    reduced.get(0, 0, 4);
    assert_eq!(built(&reduced), [4]);
    reduced.get(0, 0, 16);
    assert_eq!(built(&reduced), [4, 16]);
}
/// A summary past a frame's budget waits for a later frame rather than
/// being dropped, and no new detail is asked for while any waits.
///
/// Without the second part the backlog grew by a `DETAIL_REQUEST` every
/// 250 ms and never drained: a chunk whose summary is still waiting has
/// its detail mask clear, so it was asked for again and the cache
/// answered at once. That measured 0.5 FPS, `update` averaging 9.7 s.
#[test]
fn a_summary_past_the_budget_waits_and_holds_back_the_next_request() {
    let mut lod = Lod::scheduler_for_test();
    let chunk = (3, 5);
    let columns = || ReducedColumns::new(Arc::new(std::array::from_fn(|_| Column::default())));

    // Within budget and with nothing waiting, a summary applies at once.
    lod.take_summary(Summary::Observed(chunk, columns()), true);
    assert!(lod.detail_backlog.is_empty(), "applied, not deferred");
    assert!(lod.saved.contains_key(&chunk), "and it reached `saved`");

    // Past the budget it waits, and anything after it waits behind it so
    // a chunk's detail cannot overtake a chunk that arrived earlier.
    lod.take_summary(Summary::Observed((9, 9), columns()), false);
    lod.take_summary(Summary::Observed((10, 9), columns()), true);
    assert_eq!(
        lod.detail_backlog.len(),
        2,
        "the second waits behind the first"
    );
    assert!(!lod.saved.contains_key(&(9, 9)));

    // Nothing new is asked for while summaries wait, whatever the
    // request interval allows. Asserted on `detail_request_at`, which
    // `request_detail` records once it is past its guards: a test
    // scheduler has no active tile wanting detail, so `pending` would
    // stay false either way and prove nothing.
    let long_ago = std::time::Instant::now() - std::time::Duration::from_secs(10);
    lod.detail_request_at = long_ago;
    lod.detail_request_pending = false;
    lod.request_detail([0, 0]);
    assert_eq!(lod.detail_request_at, long_ago, "held back by the backlog");

    // A later frame applies what waited, in the order it arrived.
    while let Some(summary) = lod.detail_backlog.pop_front() {
        lod.apply_summary(summary);
    }
    assert!(lod.saved.contains_key(&(9, 9)), "nothing was dropped");
    assert!(lod.saved.contains_key(&(10, 9)));

    // Drained, requests resume.
    lod.detail_request_at = long_ago;
    lod.request_detail([0, 0]);
    assert!(
        lod.detail_request_at > long_ago,
        "asked once the backlog drained"
    );
}
/// `warm` builds exactly the levels asked for, off the render thread, and
/// `get` then finds them built.
#[test]
fn warming_builds_the_levels_asked_for_and_no_others() {
    let built = |reduced: &ReducedColumns| {
        reduced
            .levels
            .iter()
            .enumerate()
            .filter(|(_, level)| level.get().is_some())
            .map(|(level, _)| 2usize << level)
            .collect::<Vec<_>>()
    };
    let chunk = || {
        Arc::new(std::array::from_fn::<Column, 256, _>(|i| Column {
            surface: None,
            spans: vec![Span {
                min: 0,
                max: 4 + (i % 3) as i16,
                state: BlockStateId(1),
                biome: 0,
                light: 240,
            }]
            .into(),
        }))
    };
    // No bits: nothing is built, as before.
    assert!(built(&ReducedColumns::new(chunk()).warm(0)).is_empty());
    // Widths 2 and 8 are levels 0 and 2.
    let warmed = ReducedColumns::new(chunk()).warm(0b101);
    assert_eq!(built(&warmed), [2, 8]);
    // Reading a warmed width builds nothing more; an unwarmed one does.
    warmed.get(0, 0, 2);
    warmed.get(6, 6, 8);
    assert_eq!(built(&warmed), [2, 8], "already built");
    warmed.get(0, 0, 4);
    assert_eq!(built(&warmed), [2, 4, 8]);
    // Warming is the same reduction as reading would have made.
    let lazy = ReducedColumns::new(chunk());
    for (x, z, width) in [(0, 0, 2), (6, 6, 8), (4, 8, 4), (0, 0, 16)] {
        assert_eq!(
            warmed.get(x, z, width),
            lazy.get(x, z, width),
            "width {width} at {x},{z}"
        );
    }
}
/// Applying a chunk's detail records the cell widths it read, so the far
/// terrain thread reduces them before it sends the next chunk.
#[test]
fn applying_detail_records_the_widths_it_read() {
    let mut lod = Lod::scheduler_for_test();
    assert_eq!(lod.shared.detail_widths.load(Ordering::Relaxed), 0);
    let chunk = (0, 0);
    let columns = || ReducedColumns::new(Arc::new(std::array::from_fn(|_| Column::default())));
    // Only tiles in `ready` are read. A level-0 tile has cells one block
    // wide, which is the chunk's own columns: no reduction, no bit.
    lod.ready.insert(ORIGIN, TileColumns::empty());
    lod.apply_detail(chunk, &columns());
    assert_eq!(
        lod.shared.detail_widths.load(Ordering::Relaxed),
        0,
        "full-detail cells read the chunk itself"
    );
    // A level-2 tile has cells 4 blocks wide: reduction level 1.
    lod.ready.insert(
        TileKey {
            x: 0,
            z: 0,
            level: 2,
        },
        TileColumns::empty(),
    );
    lod.apply_detail(chunk, &columns());
    assert_eq!(lod.shared.detail_widths.load(Ordering::Relaxed), 0b10);
}
/// Detail read before a refresh over its chunk is dropped (asked
/// again); elsewhere, or read after, it is kept.
/// Out and home again: the tiles the trip let go come back, the coarsest
/// level first and a level once the meshes are in, without a sample job.
#[test]
fn a_return_takes_kept_tiles_back_coarse_first_instead_of_sampling() {
    let mut lod = Lod::scheduler_for_test();
    let filled = Arc::new(TileColumns::filled(&Column::from_surface(Some(Surface {
        height: 70,
        state: BlockStateId(1),
        water: None,
        biome: 0,
    }))));
    lod.replan([0, 0], 2, 64, 0, None);
    let home: Vec<_> = lod.plan.nodes.iter().copied().collect();
    for &key in &home {
        lod.ready.insert(key, filled.clone());
    }
    lod.replan([200_000, 0], 2, 64, 0, None);
    let left: Vec<_> = home
        .iter()
        .copied()
        .filter(|key| !lod.plan.nodes.contains(key))
        .collect();
    assert!(!left.is_empty() && left.iter().all(|key| !lod.ready.contains_key(key)));
    lod.replan([0, 0], 2, 64, 0, None);
    // Those at the seam with the near chunks are sampled fresh instead.
    let (wanted, seam): (Vec<_>, Vec<_>) = left
        .iter()
        .copied()
        .filter(|key| lod.plan.nodes.contains(key))
        .partition(|key| lod.plan.stands_in(*key));
    assert!(!wanted.is_empty() && !seam.is_empty());
    assert!(seam.iter().all(|key| !lod.kept.contains(key)));
    // Nothing else to sample: they are on their way back.
    lod.request_samples([0, 0]);
    assert!(wanted.iter().all(|key| !lod.pending.contains(key)));
    assert!(seam.iter().any(|key| lod.pending.contains(key)));
    let coarsest = wanted.iter().map(|key| key.level).max().unwrap();
    // Meshes outstanding: nothing comes back yet.
    lod.unmeshed
        .extend((0..=RETURN_BACKLOG as i32).map(|x| TileKey {
            x,
            z: 9_999,
            level: 0,
        }));
    lod.bring_back();
    assert!(wanted.iter().all(|key| !lod.ready.contains_key(key)));
    lod.unmeshed.clear();
    lod.bring_back();
    for key in &wanted {
        assert_eq!(
            lod.ready.contains_key(key),
            key.level == coarsest,
            "{key:?}"
        );
    }
    // Finer ones wait for the seam's samples.
    for _ in 0..64 {
        lod.bring_back();
    }
    assert!(
        !lod.returning.is_empty()
            && lod
                .returning
                .iter()
                .all(|key| key.level <= RETURN_FINE_LEVEL)
    );
    for key in &seam {
        lod.ready.insert(*key, filled.clone());
    }
    assert!(!lod.seam_open());
    while !lod.returning.is_empty() {
        lod.unmeshed.clear();
        lod.bring_back();
    }
    assert!(
        wanted
            .iter()
            .all(|key| lod.ready.get(key).is_some_and(|s| Arc::ptr_eq(s, &filled)))
    );
    assert!(lod.pending.iter().all(|key| seam.contains(key)));
}
#[test]
fn only_detail_a_later_refresh_covers_is_dropped() {
    let mut lod = Lod::scheduler_for_test();
    let asked = lod.refreshes;
    lod.refresh([0, 0, 64, 64], (1, 16));
    assert!(lod.refreshed_since((1, 1), asked));
    assert!(lod.refreshed_since((4, 0), asked), "a chunk around");
    assert!(!lod.refreshed_since((40, 40), asked), "elsewhere");
    assert!(!lod.refreshed_since((1, 1), lod.refreshes), "read after");
    for _ in 0..MAX_REFRESHED {
        lod.refresh([10_000, 10_000, 10_064, 10_064], (1, 16));
    }
    assert!(lod.refreshed_since((40, 40), asked), "too old to tell");
}
#[test]
fn refreshed_areas_forget_detail_but_seen_chunks() {
    let key = TileKey {
        x: 1,
        z: 0,
        level: 1,
    };
    assert!(key.overlaps([40, 0, 50, 1]) && !key.overlaps([64, 0, 80, 32]));
    // Only cells of the widths the new data is drawn in, a cell around.
    assert!(key.refreshed_by([64, 0, 80, 32], (1, 16)));
    assert!(!key.refreshed_by([65, 0, 80, 32], (1, 16)));
    assert!(!key.refreshed_by([40, 0, 50, 1], (25, i32::MAX)));
    let root = TileKey {
        x: 0,
        z: 0,
        level: MAX_LEVEL,
    };
    assert!(!root.refreshed_by([40, 0, 72, 32], (1, 16)));
    assert!(root.refreshed_by([0, 0, 800, 800], (25, i32::MAX)));
    // Level 1: 2 × 2 cells a chunk, chunks 2..4 × 0..2.
    let mut mask = [u64::MAX; 4];
    forget_detail(key, [48, 0, 64, 16], &mut mask, |_| false);
    let cleared: Vec<_> = (0..256)
        .filter(|i| mask[i / 64] & (1 << (i % 64)) == 0)
        .collect();
    assert_eq!(cleared.len(), 64);
    assert!(cleared.contains(&8) && cleared.contains(&(7 * 16 + 15)));
    let mut mask = [u64::MAX; 4];
    forget_detail(key, [0, 0, 1024, 1024], &mut mask, |chunk| chunk == (2, 1));
    assert_eq!(mask.iter().map(|m| m.count_ones()).sum::<u32>(), 64);
}
#[test]
fn tiles_sampled_without_a_kept_chunk_are_sampled_again() {
    let tile = |level: u8| {
        let size = 16 << level;
        TileKey {
            x: (3 * 16i32).div_euclid(size),
            z: (-5 * 16i32).div_euclid(size),
            level,
        }
    };
    let empty = TileColumns::empty;
    let filled = || {
        let column = Column {
            surface: None,
            spans: vec![Span {
                min: -64,
                max: 70,
                state: BlockStateId(1),
                biome: 0,
                light: 0,
            }]
            .into(),
        };
        Arc::new(TileColumns::filled(&column))
    };
    let mut ready = FxHashMap::default();
    let mut pending = FxHashSet::default();
    // Cells of a chunk or less take its detail; wider ones sampled empty
    // there are sampled again, and filled ones aren't.
    ready.insert(tile(2), empty());
    ready.insert(tile(5), empty());
    ready.insert(tile(6), filled());
    assert_eq!(resampled_over(&ready, &pending, (3, -5)), [tile(5)]);
    // Samples in flight may predate it: those that detail can't patch.
    pending.extend([tile(1), tile(2), tile(6), tile(7)]);
    assert_eq!(
        resampled_over(&ready, &pending, (3, -5)),
        [tile(1), tile(5), tile(6), tile(7)]
    );
    assert!(resampled_over(&ready, &FxHashSet::default(), (40, 40)).is_empty());
}
#[test]
#[ignore = "daily"]
fn far_block_leaves_show_the_trunk_only_through_cutouts() -> crate::Result<()> {
    use crate::mesher::OPAQUE_LAYER;
    let (context, _) = test_context()?;
    let draw = |worker: &mut mesh::Mesher, level, grid: &[Column]| {
        worker.mesh(
            TileKey { x: 0, z: 0, level },
            &grid.iter().map(|c| c.spans.as_slice()).collect::<Vec<_>>(),
            &FxHashSet::default(),
            None,
            &context,
            &Default::default(),
            &[],
        )
    };
    let mut grid = vec![Column::default(); 256];
    let block = |name: &str, y| Span {
        min: y,
        max: y + 1,
        state: context.assets.registry.default_state(name).unwrap(),
        biome: 0,
        light: 240,
    };
    grid[85].spans.push(block("minecraft:spruce_log", 70));
    grid[85].spans.push(block("minecraft:spruce_leaves", 71));
    grid[86].spans.push(block("minecraft:birch_leaves", 71));
    let mut worker = mesh::Mesher::default();
    let trunk = |m: &SectionMesh, max_x: f32| {
        m.solid.as_chunks::<4>().0.iter().any(|face| {
            face.iter()
                .all(|v| v.pos[1] == 71. && v.pos[0] <= max_x && v.layer & OPAQUE_LAYER != 0)
        })
    };
    let masked = |m: &SectionMesh| {
        m.solid.as_chunks::<4>().0.iter().any(|face| {
            face.iter()
                .all(|v| v.pos[1] == 72. && v.layer & OPAQUE_LAYER == 0)
        })
    };
    let solid = draw(&mut worker, 0, &grid);
    assert!(!masked(&solid) && !trunk(&solid, 6.));
    let solid_pair = draw(&mut worker, 1, &grid);
    assert!(!masked(&solid_pair) && !trunk(&solid_pair, 12.));
    worker.leaf_faces = mesh::LeafFaces::Shell;
    let fancy = draw(&mut worker, 0, &grid);
    assert!(masked(&fancy) && trunk(&fancy, 6.));
    assert!(fancy.translucent.is_empty());
    // No extra leaf-to-leaf quads between the adjacent crowns.
    assert_eq!(fancy.solid.len(), solid.solid.len() + 4);

    worker.leaf_faces = mesh::LeafFaces::All;
    let complete = draw(&mut worker, 0, &grid);
    assert_eq!(complete.solid.len(), fancy.solid.len() + 8);
    // With air beyond both leaves, Hidden must leave both shared
    // faces. A full block beyond the birch hides only the east face.
    worker.leaf_faces = mesh::LeafFaces::for_view(true, crate::graphics::LeafCullingMode::Hidden);
    let shared = |m: &SectionMesh| {
        m.solid
            .as_chunks::<4>()
            .0
            .iter()
            .filter(|face| face.iter().all(|v| v.pos[0] == 6. && v.pos[1] >= 71.))
            .count()
    };
    assert_eq!(shared(&draw(&mut worker, 0, &grid)), 2);
    grid[87].spans.push(block("minecraft:stone", 71));
    assert_eq!(shared(&draw(&mut worker, 0, &grid)), 1);
    grid[87].spans[0] = block("minecraft:glass", 71);
    assert_eq!(shared(&draw(&mut worker, 0, &grid)), 2);
    grid[87] = Column::default();
    worker.leaf_faces = mesh::LeafFaces::All;
    // At two blocks per cell the cutout still reveals the log, but
    // this is a single merged shell without any interior leaf walls.
    let pair = draw(&mut worker, 1, &grid);
    assert!(masked(&pair) && trunk(&pair, 12.));
    assert_eq!(pair.solid.len(), fancy.solid.len());
    let coarse = draw(&mut worker, 2, &grid);
    assert!(!masked(&coarse) && !trunk(&coarse, 24.));
    // Consecutive identical leaves share a span on disk. Both sides
    // of each internal layer are visible through the outer cutout.
    grid[85] = Column::default();
    grid[86] = Column::default();
    grid[85].spans.push(Span {
        max: 74,
        ..block("minecraft:spruce_leaves", 71)
    });
    let leaf_caps = |mesh: &SectionMesh, y| {
        mesh.solid
            .as_chunks::<4>()
            .0
            .iter()
            .filter(|q| q.iter().all(|v| v.pos[1] == y))
            .count()
    };
    let tall = draw(&mut worker, 0, &grid);
    let wide = draw(&mut worker, 1, &grid);
    for y in [72., 73.] {
        assert_eq!(leaf_caps(&tall, y), 2);
        assert_eq!(leaf_caps(&wide, y), 0);
    }
    // Snow covers the crown only. A merged span's inner faces
    // must still carry the leaf cutout, not another layer of snow.
    grid[85].spans[0].light |= SNOW_ON_TOP;
    let snowy = draw(&mut worker, 0, &grid);
    assert_eq!(
        snowy
            .solid
            .as_chunks::<4>()
            .0
            .iter()
            .filter(|face| face
                .iter()
                .all(|v| v.pos[1] == 72. && v.layer & OPAQUE_LAYER == 0))
            .count(),
        2
    );
    assert!(snowy.solid.as_chunks::<4>().0.iter().any(|face| {
        face.iter()
            .all(|v| v.pos[1] == 74. && v.layer & OPAQUE_LAYER != 0)
    }));
    grid[85].spans[0].light &= !SNOW_ON_TOP;
    worker.leaf_faces = mesh::LeafFaces::Shell;
    let shell = draw(&mut worker, 0, &grid);
    for y in [72., 73.] {
        assert_eq!(leaf_caps(&shell, y), 0);
    }
    grid[86].spans.push(block("minecraft:birch_leaves", 71));
    assert!(masked(&draw(&mut worker, 1, &grid)));
    assert!(masked(&draw(&mut worker, 0, &grid)));
    Ok(())
}

#[test]
#[ignore = "daily"]
fn slab_materials_survive_chunk_summaries_and_draw_far_faces() -> crate::Result<()> {
    let (context, facts) = test_context()?;
    let kinds = state_kinds(&facts);
    let mut chunk = Chunk::empty(0, 0);
    let mut mesher = mesh::Mesher::default();
    let mut materials = FxHashSet::default();
    // Real top, bottom, double and waterlogged states: a waterlogged slab
    // must keep its material rather than become a column of plain water.
    for (i, f) in facts.states.iter().enumerate() {
        if !f.name.ends_with("_slab") {
            continue;
        }
        materials.insert(f.name.as_ref());
        let state = BlockStateId(i as u32);
        chunk.set(3, 90, 3, state.0);
        let columns = summarize(&chunk, &kinds);
        let column = &columns[3 * 16 + 3];
        assert_eq!(column.spans.len(), 1, "{} state {i}", f.name);
        assert_eq!(column.spans[0].state, state, "{} state {i}", f.name);
        assert_eq!((column.spans[0].min, column.spans[0].max), (90, 91));
        assert_eq!(Column::reduced(&columns, 0, 0, 4).spans, column.spans);
        let mesh = mesher.mesh(
            ORIGIN,
            &columns
                .iter()
                .map(|c| c.spans.as_slice())
                .collect::<Vec<_>>(),
            &FxHashSet::default(),
            None,
            &context,
            &std::array::from_fn(|_| Vec::new()),
            &[],
        );
        // Like stairs, far slabs use the existing full-cell approximation.
        assert_eq!(mesh.solid.len(), 6 * 4, "{} state {i}", f.name);
        assert!(mesh.translucent.is_empty(), "{} state {i}", f.name);
    }
    for name in [
        "minecraft:smooth_stone_slab",
        "minecraft:oak_slab",
        "minecraft:cut_copper_slab",
    ] {
        assert!(materials.contains(name), "missing fixture {name}");
    }
    Ok(())
}
/// Snow on a far block changes its top face alone: a snow block's, in the
/// place and light of the bare block's.
#[test]
#[ignore = "daily"]
fn far_snow_covers_the_top_face_alone() -> crate::Result<()> {
    let (context, facts) = test_context()?;
    let kinds = state_kinds(&facts);
    let state = |name| context.assets.registry.default_state(name).unwrap().0;
    let mesh = |block, over| {
        let mut chunk = Chunk::empty(0, 0);
        chunk.set(3, 90, 3, state(block));
        chunk.set(3, 91, 3, state(over));
        let columns = summarize(&chunk, &kinds);
        let columns: Vec<_> = columns.iter().map(|c| c.spans.as_slice()).collect();
        let edges = std::array::from_fn(|_| Vec::new());
        let covered = FxHashSet::default();
        let mut mesher = mesh::Mesher::default();
        let mesh = mesher.mesh(ORIGIN, &columns, &covered, None, &context, &edges, &[]);
        let (mut tops, mut sides) = (Vec::new(), Vec::new());
        for quad in mesh.solid.as_chunks::<4>().0 {
            let top = quad.iter().all(|v| v.pos[1] == 91.0);
            let faces = if top { &mut tops } else { &mut sides };
            faces.push(bytemuck::cast_slice::<_, u8>(quad).to_vec());
        }
        (tops, sides)
    };
    let (air, snow) = ("minecraft:air", "minecraft:snow");
    let white = mesh("minecraft:snow_block", air).0;
    assert_eq!(white.len(), 1);
    for block in ["minecraft:stone", "minecraft:spruce_leaves"] {
        let (bare_top, bare_sides) = mesh(block, air);
        let (top, sides) = mesh(block, snow);
        assert_ne!(top, bare_top, "{block}");
        assert_eq!(top, white, "{block}");
        assert_eq!(sides, bare_sides, "{block}");
    }
    Ok(())
}
/// A far face gives off its block's light level in its vertex, as the section mesher's
/// faces do (`MaterialInput.emission`, read from the vertex): the block state's, a fluid's
/// own, none for one that gives no light; the same with quad looks or without.
#[test]
#[ignore = "daily"]
fn far_faces_give_off_their_blocks_light_level() -> crate::Result<()> {
    let (context, facts) = test_context()?;
    let kinds = state_kinds(&facts);
    let registry = &context.assets.registry;
    let state = |name: &str, properties: &[(&str, &str)]| {
        let mut state = registry
            .state(registry.default_state(name).unwrap())
            .unwrap()
            .clone();
        for (key, value) in properties {
            state.properties.insert((*key).into(), (*value).into());
        }
        registry.id(&state).unwrap().0
    };
    let blocks: [(&str, &[(&str, &str)], u32); 10] = [
        ("minecraft:glowstone", &[], 15),
        ("minecraft:jack_o_lantern", &[], 15),
        ("minecraft:redstone_lamp", &[("lit", "true")], 15),
        ("minecraft:redstone_lamp", &[], 0),
        ("minecraft:crying_obsidian", &[], 10),
        ("minecraft:magma_block", &[], 3),
        ("minecraft:shroomlight", &[], 15),
        ("minecraft:stone", &[], 0),
        ("minecraft:lava", &[], 15),
        ("minecraft:water", &[], 0),
    ];
    for (name, properties, level) in blocks {
        let mut chunk = Chunk::empty(0, 0);
        chunk.set(3, 90, 3, state(name, properties));
        let columns = summarize(&chunk, &kinds);
        let meshes = [0, 1].map(|looks| {
            let mut mesher = mesh::Mesher::default();
            mesher.looks = looks;
            mesher.mesh(
                ORIGIN,
                &columns
                    .iter()
                    .map(|c| c.spans.as_slice())
                    .collect::<Vec<_>>(),
                &FxHashSet::default(),
                None,
                &context,
                &std::array::from_fn(|_| Vec::new()),
                &[],
            )
        });
        for (looks, mesh) in meshes.iter().enumerate() {
            let vertices: Vec<&TerrainVertex> =
                mesh.solid.iter().chain(&mesh.translucent).collect();
            assert!(!vertices.is_empty(), "{name} {properties:?}");
            let levels: FxHashSet<u32> = vertices.iter().map(|v| 15 - (v.color >> 28)).collect();
            assert_eq!(
                levels,
                [level].into_iter().collect(),
                "{name} {properties:?}, looks {looks}"
            );
        }
        let bytes = |v: &[TerrainVertex]| bytemuck::cast_slice::<_, u8>(v).to_vec();
        assert_eq!(bytes(&meshes[0].solid), bytes(&meshes[1].solid), "{name}");
        assert_eq!(
            bytes(&meshes[0].translucent),
            bytes(&meshes[1].translucent),
            "{name}"
        );
        // A `shaders/` pack's far faces have main's alpha from before the level and the fluid
        // flag: the same faces, the tier in the low nibble and 0xF in the high one, or on a
        // fluid 8 plus the face (main's `fluid_face`; with looks, for each quad's face).
        let mut mesher = mesh::Mesher::default();
        mesher.shader_pack = true;
        mesher.looks = 1;
        let old = mesher.mesh(
            ORIGIN,
            &columns
                .iter()
                .map(|c| c.spans.as_slice())
                .collect::<Vec<_>>(),
            &FxHashSet::default(),
            None,
            &context,
            &std::array::from_fn(|_| Vec::new()),
            &[],
        );
        let fluid = name.ends_with("lava") || name.ends_with("water");
        let quads = |m: &crate::mesher::SectionMesh| -> Vec<([TerrainVertex; 4], u32)> {
            let solid = m.solid.as_chunks::<4>().0.iter().zip(&m.solid_looks);
            let translucent = m.translucent.as_chunks::<4>().0.iter();
            solid
                .chain(translucent.zip(&m.translucent_looks))
                .map(|(q, l)| (*q, l.0[0] >> 27 & 7))
                .collect()
        };
        let (now, then) = (quads(&meshes[1]), quads(&old));
        assert_eq!(now.len(), then.len(), "{name}");
        for ((now, _), (then, face)) in now.into_iter().zip(then) {
            let want = now.map(|v| TerrainVertex {
                color: match fluid {
                    false => v.color | 0xF800_0000,
                    true => v.color & 0x07FF_FFFF | (0x8 | face) << 28 | 0x0800_0000,
                },
                ..v
            });
            assert_eq!(
                bytes(&want),
                bytes(&then),
                "{name} {properties:?}, face {face}"
            );
        }
    }
    Ok(())
}
#[test]
#[ignore = "daily"]
fn real_mesh_clips_near_chunks_and_preserves_water_and_edited_surfaces() -> crate::Result<()> {
    use crate::testgen::TestTerrain;
    let (context, facts) = test_context()?;
    let assets = Arc::clone(&context.assets);
    let biomes = Arc::clone(&context.biomes);
    let source = Arc::new(TestTerrain::new(&assets.registry, &biomes)?);
    let stone = assets.registry.default_state("minecraft:stone").unwrap();
    let water = assets.registry.default_state("minecraft:water").unwrap();
    // A shallow stream and falling water over a source have different
    // exposed heights. Both retain the flow sprite on their walls.
    let kinds = state_kinds(&facts);
    let still = context.render.sprite_layers["minecraft:block/water_still"] as u16;
    let flow = context.render.sprite_layers["minecraft:block/water_flow"] as u16;
    let mut stream = Chunk::empty(0, 0);
    stream.set(7, 93, 3, stone.0);
    stream.set(7, 94, 3, water.0);
    let mut state = assets.registry.state(water).unwrap().clone();
    for (level, amount) in [("7", 1.), ("8", 8.)] {
        state.properties.insert("level".into(), level.into());
        stream.set(7, 95, 3, assets.registry.id(&state).unwrap().0);
        let columns = summarize(&stream, &kinds);
        let mesh = mesh::Mesher::default().mesh(
            ORIGIN,
            &columns
                .iter()
                .map(|c| c.spans.as_slice())
                .collect::<Vec<_>>(),
            &FxHashSet::default(),
            None,
            &context,
            &Default::default(),
            &[],
        );
        let mut cap = false;
        let mut wall = false;
        for q in mesh.translucent.as_chunks::<4>().0 {
            let horizontal = q.iter().all(|v| v.pos[1] == q[0].pos[1]);
            assert!(
                q.iter()
                    .all(|v| v.layer == if horizontal { still } else { flow })
            );
            if horizontal {
                assert!((q[0].pos[1] - (95. + amount / 9. - 0.001)).abs() < 0.00001);
                cap = true;
            } else {
                wall = true;
            }
        }
        assert!(cap && wall);
    }
    let mut lod = Lod::new(source, context);
    let key = TileKey {
        x: -1,
        z: -1,
        level: 5,
    };
    lod.ready.insert(
        key,
        Arc::new(TileColumns::filled(&Column::from_surface(Some(Surface {
            height: 70,
            state: stone,
            water: Some((80, water)),
            biome: biomes.id("minecraft:plains"),
        })))),
    );
    // A chunk covers only one quarter of this parent's 32² cell. Both
    // opaque terrain and water must leave precisely that 16² footprint.
    // Only active tiles enter the mesher snapshot, even when samples are ready.
    lod.active.insert(key);
    Arc::make_mut(&mut lod.covered).insert((-1, -2));
    lod.covered_bounds = Some([-16, -32, 0, -16]);
    let mesh = lod.mesh(key);
    lod.active.remove(&key);
    let top_area = |vertices: &[TerrainVertex], y: f32| {
        vertices
            .as_chunks::<4>()
            .0
            .iter()
            .filter(|quad| quad.iter().all(|v| (v.pos[1] - y).abs() < 0.001))
            .map(|quad| {
                let a = glam::Vec3::from(quad[0].pos);
                let b = glam::Vec3::from(quad[1].pos);
                let c = glam::Vec3::from(quad[2].pos);
                let normal = (b - a).cross(c - a);
                assert!(normal.y > 0.0, "surface must face the camera from above");
                let center = (a + c) * 0.5;
                let [ox, _, oz] = key.origin();
                let chunk = (
                    ((center.x as i32) + ox).div_euclid(16),
                    ((center.z as i32) + oz).div_euclid(16),
                );
                assert!(
                    !lod.covered.contains(&chunk),
                    "LOD overlaps a full-detail chunk"
                );
                normal.y
            })
            .sum::<f32>()
    };
    let expected = (key.size() * key.size() - 16 * 16) as f32;
    assert_eq!(top_area(&mesh.solid, 70.0), expected);
    assert_eq!(
        top_area(&mesh.translucent, 79.0 + 8.0 / 9.0 - 0.001),
        expected
    );
    assert!(mesh.translucent.iter().all(|v| v.light == 240));
    let side = |axis: usize, plane: f32, low: f32, high: f32| {
        let other = if axis == 0 { 2 } else { 0 };
        mesh.solid
            .as_chunks::<4>()
            .0
            .iter()
            .filter(|quad| {
                quad.iter().all(|v| v.pos[axis] == plane)
                    && quad.iter().map(|v| v.pos[1]).fold(f32::INFINITY, f32::min) == MIN_Y as f32
                    && quad
                        .iter()
                        .map(|v| v.pos[1])
                        .fold(f32::NEG_INFINITY, f32::max)
                        == 70.0
                    && quad
                        .iter()
                        .map(|v| v.pos[other])
                        .fold(f32::INFINITY, f32::min)
                        == low
                    && quad
                        .iter()
                        .map(|v| v.pos[other])
                        .fold(f32::NEG_INFINITY, f32::max)
                        == high
            })
            .map(move |quad| {
                let a = glam::Vec3::from(quad[0].pos);
                (glam::Vec3::from(quad[1].pos) - a).cross(glam::Vec3::from(quad[2].pos) - a)[axis]
            })
            .collect::<Vec<_>>()
    };
    // The two exposed edges face the missing full-detail chunk and seal
    // the height mismatch all the way down. Shared subpieces add no walls.
    let east_cut = side(0, 496.0, 480.0, 496.0);
    assert_eq!(east_cut.len(), 1);
    assert!(east_cut[0] > 0.0);
    let north_cut = side(2, 496.0, 496.0, 512.0);
    assert_eq!(north_cut.len(), 1);
    assert!(north_cut[0] < 0.0);
    assert!(side(0, 496.0, 496.0, 512.0).is_empty());

    // Block edits do not refresh Chunk.heights; observation must scan the
    // actual blocks, including builds above the old heightmap. The worker
    // summarizes the chunk; its result is kept on receipt.
    let receive_observed = |lod: &mut Lod| {
        let Done::Observed(key, columns) = lod
            .results
            .recv_timeout(std::time::Duration::from_secs(5))
            .unwrap()
        else {
            panic!("expected the observed chunk's summary");
        };
        lod.finish_observed(key, columns);
    };
    let mut chunk = Chunk::empty(-1, -1);
    chunk.set(0, 120, 0, stone.0);
    chunk.set(4, 54, 4, stone.0);
    for y in 55..64 {
        chunk.set(4, y, 4, water.0);
    }
    // Chorus is thin and non-solid but must survive the visit summary.
    let end_stone = assets
        .registry
        .default_state("minecraft:end_stone")
        .unwrap();
    let chorus = assets
        .registry
        .default_state("minecraft:chorus_plant")
        .unwrap();
    let flower = assets
        .registry
        .default_state("minecraft:chorus_flower")
        .unwrap();
    chunk.set(8, 70, 8, end_stone.0);
    chunk.set(8, 71, 8, chorus.0);
    chunk.set(8, 72, 8, chorus.0);
    chunk.set(8, 73, 8, flower.0);
    // Kelp to the surface is water; powder snow and a waterlogged stair
    // are kept as themselves.
    let state = |name: &str| assets.registry.default_state(name).unwrap();
    let (kelp, powder_snow) = (state("minecraft:kelp"), state("minecraft:powder_snow"));
    let stair = facts
        .states
        .iter()
        .position(|f| &*f.name == "minecraft:oak_stairs" && f.waterlogged)
        .map(|i| BlockStateId(i as u32))
        .unwrap();
    chunk.set(2, 54, 2, stone.0);
    for y in 55..64 {
        chunk.set(2, y, 2, kelp.0);
    }
    chunk.set(6, 90, 6, stone.0);
    chunk.set(6, 91, 6, powder_snow.0);
    chunk.set(10, 54, 10, stone.0);
    chunk.set(10, 55, 10, stair.0);
    lod.observe(&chunk, &facts);
    receive_observed(&mut lod);
    let observed = &lod.saved[&(-1, -1)];
    assert_eq!(observed.surface(0).unwrap().height, 121);
    assert_eq!(observed.surface(0).unwrap().state, stone);
    assert_eq!(observed.surface(68).unwrap().height, 55);
    assert_eq!(observed.surface(68).unwrap().water, Some((64, water)));
    let chorus_idx = 8 * 16 + 8;
    assert_eq!(observed.surface(chorus_idx).unwrap().state, flower);
    assert_eq!(
        observed
            .spans(chorus_idx)
            .iter()
            .map(|span| (span.min, span.max, span.state))
            .collect::<Vec<_>>(),
        vec![(70, 71, end_stone), (71, 73, chorus), (73, 74, flower)]
    );
    let kelp_idx = 2 * 16 + 2;
    assert_eq!(observed.surface(kelp_idx).unwrap().height, 55);
    assert_eq!(observed.surface(kelp_idx).unwrap().water, Some((64, water)));
    assert_eq!(observed.surface(6 * 16 + 6).unwrap().state, powder_snow);
    assert_eq!(observed.surface(6 * 16 + 6).unwrap().height, 92);
    assert_eq!(observed.surface(10 * 16 + 10).unwrap().state, stair);

    let fine = TileKey {
        x: -1,
        z: -1,
        level: 0,
    };
    lod.ready.insert(fine, TileColumns::empty());
    lod.finish_detail(
        (-1, -1),
        ReducedColumns::from_tile(TileColumns::empty()),
        true,
    );
    assert_eq!(
        lod.ready[&fine].surface(0).unwrap().height,
        121,
        "late seed generation cannot overwrite a visited build"
    );
    assert_eq!(lod.detail_masks[&fine], [u64::MAX; 4]);
    Arc::make_mut(&mut lod.plan.nodes).insert(fine);
    lod.pending.insert(fine);
    lod.finish_sample(fine, vec![Column::default(); 256]);
    assert_eq!(
        lod.ready[&fine].surface(0).unwrap().height,
        121,
        "a late coarse sampling job cannot erase completed detail"
    );
    assert_eq!(lod.detail_masks[&fine], [u64::MAX; 4]);
    Arc::make_mut(&mut lod.plan.nodes).remove(&fine);

    // The worker's summary comes with the reusable pyramid; a newer
    // observation replaces both, and an unchanged one changes nothing.
    assert!(Arc::ptr_eq(
        &lod.reduced[&(-1, -1)].columns,
        &lod.saved[&(-1, -1)]
    ));
    let reduced_spans = |lod: &Lod| {
        lod.snapshot()
            .visited_source(-16, -16, 2)
            .unwrap()
            .cell()
            .map(|span| (span.min, span.max, span.state))
            .collect::<Vec<_>>()
    };
    // Reduction keeps a run on the footprint's floor: this single-column
    // build is the only span in the cell, rooted as its lowest span, so it
    // survives the cached four-block reduction.
    assert_eq!(reduced_spans(&lod), vec![(120, 121, stone)]);
    let old = lod.saved[&(-1, -1)].clone();
    lod.observe(&chunk, &facts);
    receive_observed(&mut lod);
    assert!(Arc::ptr_eq(&lod.saved[&(-1, -1)], &old));
    // A 3x3 platform above it: most of the 4x4 footprint at that height,
    // so the four-block reduction keeps it as well; a lone floating block
    // there is neither a majority nor rooted and is now dropped.
    for z in 0..3 {
        for x in 0..3 {
            chunk.set(x, 130, z, stone.0);
        }
    }
    lod.observe(&chunk, &facts);
    receive_observed(&mut lod);
    assert_eq!(lod.ready[&fine].surface(0).unwrap().height, 131);
    assert!(Arc::ptr_eq(
        &lod.reduced[&(-1, -1)].columns,
        &lod.saved[&(-1, -1)]
    ));
    assert_eq!(
        reduced_spans(&lod),
        vec![(120, 121, stone), (130, 131, stone)]
    );
    // A seed reduction arriving after the edit cannot restore old data.
    lod.finish_detail((-1, -1), ReducedColumns::from_tile(old), true);
    assert_eq!(lod.ready[&fine].surface(0).unwrap().height, 131);
    assert_eq!(
        reduced_spans(&lod),
        vec![(120, 121, stone), (130, 131, stone)]
    );

    // Exercise the actual worker/update seam: a parent stays displayed
    // until all four child meshes have arrived, possibly over several updates.
    let camera = [-256.0, 100.0, -256.0];
    lod.area = Some(([-16, -16], 2, 64, 0, false, None));
    lod.plan.roots = vec![key];
    Arc::make_mut(&mut lod.plan.nodes).insert(key);
    // As a replan does (`update` only selects after a change).
    lod.reselect = true;
    let await_meshes = |lod: &mut Lod, count: usize| {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        let mut uploaded = Vec::new();
        loop {
            uploaded.extend(lod.update(camera, 2, 64, None, None));
            if uploaded.len() >= count {
                return uploaded;
            }
            assert!(
                lod.removed().is_empty(),
                "retired before replacement meshes"
            );
            assert!(std::time::Instant::now() < deadline, "mesh worker stalled");
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
    };
    let uploaded = await_meshes(&mut lod, 1);
    assert_eq!(uploaded.len(), 1);
    assert_eq!(uploaded[0].0, key);
    assert!(lod.active.contains(&key));
    Arc::make_mut(&mut lod.plan.split).insert(key);
    for child in key.children() {
        Arc::make_mut(&mut lod.plan.nodes).insert(child);
        lod.ready.insert(child, lod.ready[&key].clone());
    }
    lod.reselect = true;
    let uploaded = await_meshes(&mut lod, 4);
    assert_eq!(uploaded.len(), 4);
    assert!(
        key.children()
            .iter()
            .all(|child| lod.active.contains(child))
    );
    assert_eq!(lod.removed(), [key]);

    let covered_fine = TileKey {
        x: -1,
        z: -2,
        level: 0,
    };
    lod.plan = Plan::default();
    lod.plan.roots.push(covered_fine);
    Arc::make_mut(&mut lod.plan.nodes).insert(covered_fine);
    lod.ready.insert(covered_fine, TileColumns::empty());
    Arc::make_mut(&mut lod.covered).insert((-1, -2));
    lod.reselect = true;
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    loop {
        lod.update(camera, 2, 64, None, None);
        if lod.outstanding_meshes == 0 && lod.active.is_empty() {
            break;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "covered normal chunk remained an active LOD mask"
        );
        std::thread::sleep(std::time::Duration::from_millis(1));
    }
    assert_eq!(lod.progress(), (1, 1));

    // Keep one sample outstanding, as on ordinary frames. Completing just
    // one job at a time must still let both loading queues make progress.
    lod.shared.stop.store(true, Ordering::Relaxed);
    lod.shared.wake.notify_all();
    lod.thread.take().unwrap().join().unwrap();
    while lod.results.try_recv().is_ok() {}
    lod.shared.jobs.lock().unwrap().clear();
    lod.plan = Plan::new([-256, -256], 2, 64);
    let parent = TileKey {
        x: -2,
        z: -2,
        level: 3,
    };
    lod.plan.roots = vec![parent];
    lod.ready.clear();
    lod.ready.insert(parent, TileColumns::empty());
    lod.active = [parent].into_iter().collect();
    lod.sync_sample(parent);
    lod.sample_jobs = SAMPLE_JOBS;
    lod.pending = (0..SAMPLE_JOBS - 1)
        .map(|i| TileKey {
            x: 999 + i as i32,
            z: 999,
            level: 0,
        })
        .collect();
    lod.detail_request_pending = true;
    lod.wanted_stale = true;
    lod.update(camera, 2, 64, Some(FxHashSet::default()), None);
    let Some(Job::Sample(nearby)) = lod.shared.jobs.lock().unwrap().pop_front() else {
        panic!("nearby detail was not scheduled");
    };
    assert_eq!(nearby.level, 0);
    assert_eq!(
        nearby.distance([-256, -256]),
        0,
        "the nearest tiles load first"
    );
    lod.finish_sample(nearby, vec![Column::default(); 256]);
    lod.update(camera, 2, 64, Some(FxHashSet::default()), None);
    let Some(Job::Sample(next)) = lod.shared.jobs.lock().unwrap().pop_front() else {
        panic!("the next ring was not scheduled");
    };
    assert!(
        !lod.plan.split.contains(&next) && next.distance([-256, -256]) <= 64,
        "the next nearest final tile, never a coarse one under it: {next:?}"
    );
    lod.shared.jobs.lock().unwrap().clear();
    let near = TileKey {
        x: -4,
        z: -4,
        level: 2,
    };
    let far = TileKey {
        x: 0,
        z: 0,
        level: 6,
    };
    lod.plan = Plan::default();
    lod.plan.roots = vec![near, far];
    lod.ready.clear();
    for parent in [near, far] {
        Arc::make_mut(&mut lod.plan.nodes).insert(parent);
        Arc::make_mut(&mut lod.plan.split).insert(parent);
        Arc::make_mut(&mut lod.plan.nodes).extend(parent.children());
        lod.ready.insert(parent, TileColumns::empty());
    }
    lod.active = [near, far].into_iter().collect();
    lod.wanted_stale = true;
    lod.shared.jobs.lock().unwrap().clear();
    lod.sample_jobs = SAMPLE_JOBS;
    lod.pending = (0..SAMPLE_JOBS - 1)
        .map(|i| TileKey {
            x: 999 + i as i32,
            z: 999,
            level: 0,
        })
        .collect();
    lod.update(camera, 2, 64, Some(FxHashSet::default()), None);
    let Some(Job::Sample(first)) = lod.shared.jobs.lock().unwrap().pop_front() else {
        panic!("no final tile scheduled")
    };
    assert_eq!(
        (first.level, first.parent()),
        (1, near),
        "the nearest parent's final tiles come first"
    );
    lod.shared.jobs.lock().unwrap().clear();
    lod.active = (0..DETAIL_REQUEST as i32 + 8)
        .map(|x| TileKey { x, z: 0, level: 0 })
        .collect();
    Arc::make_mut(&mut lod.plan.split).clear();
    lod.detail_masks.clear();
    lod.covered = Arc::new([(0, 0)].into_iter().collect());
    lod.full = (*lod.covered).clone();
    lod.detail_request_pending = false;
    lod.detail_request_at = std::time::Instant::now() - std::time::Duration::from_secs(1);
    lod.request_detail([0, 0]);
    let Some(Job::RequestDetail { chunks, .. }) = lod.shared.jobs.lock().unwrap().pop_front()
    else {
        panic!("detail batch was not requested");
    };
    assert_eq!(
        chunks,
        (1..=DETAIL_REQUEST as i32)
            .map(|x| (x, 0))
            .collect::<Vec<_>>(),
        "one unfinished fine tile must not starve neighbouring requests"
    );

    // The extra sampling threads' slots open once the near terrain is in.
    lod.small = false;
    lod.sample_jobs = SAMPLE_JOBS + 3;
    lod.plan = Plan::new([-256, -256], 2, 64);
    lod.ready.clear();
    lod.active.clear();
    lod.pending.clear();
    lod.shared.jobs.lock().unwrap().clear();
    let queued = |lod: &mut Lod, near_loading: bool| {
        lod.set_near_loading(near_loading);
        lod.shared.jobs.lock().unwrap().clear();
        lod.pending.clear();
        lod.wanted_stale = true;
        lod.update([-256., 64., -256.], 2, 64, Some(FxHashSet::default()), None);
        let jobs = lod.shared.jobs.lock().unwrap();
        jobs.iter()
            .filter(|job| matches!(job, Job::Sample(_)))
            .count()
    };
    assert_eq!(queued(&mut lod, true), SAMPLE_JOBS);
    assert_eq!(queued(&mut lod, false), SAMPLE_JOBS + 3);
    Ok(())
}

#[test]
fn far_cells_past_render_distance_12_start_one_block_wide() {
    // Leaves' cells: 1 block to 256 blocks out, 2 to 512 (Full); Reduced
    // keeps 1 to the near terrain's edge and 2 to 256.
    for (reduced, [one, two]) in [(false, [256, 512]), (true, [208, 256])] {
        let plan = Plan::with_previous([8, 8], 12, 128, &Plan::default(), 0, reduced, None);
        for key in plan.nodes.iter().filter(|key| !plan.split.contains(key)) {
            let distance = key.distance([8, 8]);
            if distance < one {
                assert_eq!(key.size() / 16, 1, "{key:?} reduced {reduced}");
            } else if distance < two {
                assert!(key.size() / 16 <= 2, "{key:?} reduced {reduced}");
            }
        }
    }
}
#[test]
fn a_source_that_waits_for_a_server_gets_a_thread_for_each_request_whatever_the_cores() {
    // Without a request, the machine's cores decide.
    assert_eq!(sampler_threads(4, None), 1);
    assert_eq!(sampler_threads(12, None), 8);
    // A server letting 32 requests wait gets 32 threads on a 2-core laptop
    // and on a 64-core desktop, and a queue for them all.
    for cores in [1, 2, 4, 8, 12, 64] {
        assert_eq!(sampler_threads(cores, Some(32)), 32, "{cores} cores");
        assert!(queued_samples(cores, Some(32)) >= 32 * 2, "{cores} cores");
    }
    // A machine's own sampling keeps its queue.
    assert_eq!(queued_samples(12, None), 8 * QUEUED_PER_SAMPLER);
}

#[test]
fn a_far_thread_cap_bounds_a_pool_and_leaves_it_a_thread() {
    assert_eq!(
        [None, Some(2), Some(16), Some(0)].map(|c| capped(8, c)),
        [8, 2, 8, 1]
    );
}

#[test]
fn extra_sampling_threads_only_on_large_machines() {
    // Small machines are unchanged: a quarter of their cores, never more
    // than three, so the near chunks and the frame keep theirs.
    assert_eq!([1, 2, 4].map(sampling_threads), [1, 1, 1]);
    // From eight, two thirds rather than half, still capped at eight.
    assert_eq!([8, 11, 12].map(sampling_threads), [5, 7, 8]);
    assert_eq!([16, 64].map(sampling_threads), [8, 8]);
    assert_eq!([2, 8, 12, 16].map(meshing_threads), [1, 2, 3, 7]);
    // From four cores up the two pools together leave one for the frame
    // and the ticks. Below that both clamp to one and there is nothing
    // to spare, which is the existing behaviour.
    for cores in [4usize, 8, 11, 12, 16, 64] {
        assert!(
            sampling_threads(cores) + meshing_threads(cores) < cores,
            "{cores} cores leaves nothing for the frame"
        );
    }
}

/// Review point 3 on #4747: a result from a batch that is no longer the
/// newest still fills the frame when it is newer than what the tile shows,
/// and the tile keeps waiting for the job that is still pending. Accepting
/// only the newest revision threw every older result away — and re-marking
/// a tile happens again before its mesh arrives on a busy frontier, so no
/// result was ever accepted and the tile's removal stayed blocked.
#[test]
fn a_result_newer_than_the_shown_one_is_kept_while_a_newer_one_is_pending() {
    let mut lod = Lod::scheduler_for_test();
    let key = ORIGIN;
    lod.active.insert(key);
    // Two marks: the second revision is what the tile is waiting for.
    lod.mark_mesh(key);
    let older = *lod.mesh_version.get(&key).unwrap();
    lod.mark_mesh(key);
    let newest = *lod.mesh_version.get(&key).unwrap();
    assert!(newest > older);
    let mut meshes = Vec::new();

    // The older batch's result arrives while the newer job is pending.
    lod.accept_mesh(key, older, SectionMesh::default(), false, &mut meshes);
    assert_eq!(meshes.len(), 1, "an older result newer than shown is used");
    assert_eq!(lod.shown_version.get(&key), Some(&older));
    assert!(lod.meshed.contains(&key));
    // Still waiting: the pending job owns the tile, so it stays unmeshed
    // and keeps being dispatched.
    assert!(lod.unmeshed.contains(&key), "the pending job still owns it");

    // A result older than what is shown is not drawn again.
    lod.accept_mesh(key, older, SectionMesh::default(), false, &mut meshes);
    assert_eq!(meshes.len(), 1, "the same revision is not redrawn");

    // The newest settles the tile.
    lod.accept_mesh(key, newest, SectionMesh::default(), false, &mut meshes);
    assert_eq!(meshes.len(), 2);
    assert_eq!(lod.shown_version.get(&key), Some(&newest));
    assert!(
        !lod.unmeshed.contains(&key),
        "the newest revision settles it"
    );

    // A canceled result, and one for a tile that left the view, are dropped
    // however new they are.
    lod.mark_mesh(key);
    let next = *lod.mesh_version.get(&key).unwrap();
    lod.accept_mesh(key, next, SectionMesh::default(), true, &mut meshes);
    assert_eq!(meshes.len(), 2, "a canceled result is dropped");
    lod.active.remove(&key);
    lod.accept_mesh(key, next + 1, SectionMesh::default(), false, &mut meshes);
    assert_eq!(meshes.len(), 2, "a tile that left the view is dropped");
}

/// A neighbour inside the plan that is not drawn yet is unknown, not
/// empty, and its arrival remeshes the tile that faced it. One past the
/// planned range is still empty.
#[test]
fn a_planned_neighbor_that_is_not_ready_is_unknown_not_empty() {
    let mut lod = Lod::scheduler_for_test();
    let a = ORIGIN;
    let b = TileKey {
        x: 1,
        z: 0,
        level: 0,
    };
    lod.plan = Plan::default();
    lod.plan.roots = vec![a, b];
    Arc::make_mut(&mut lod.plan.nodes).extend([a, b]);
    lod.finish_sample(a, vec![Column::default(); CELLS * CELLS]);
    assert!(lod.active.contains(&a));
    let sides = |lod: &Lod| {
        let input = lod.snapshot().mesh_input(a, Vec::new());
        [0, 1].map(|side| {
            input.neighbors[side]
                .iter()
                .map(|edge| (edge.unknown, matches!(edge.column, ColumnSource::Tile(..))))
                .collect::<Vec<_>>()
        })
    };
    let [west, east] = sides(&lod);
    assert!(west.iter().all(|&edge| edge == (false, false)), "range end");
    assert!(east.iter().all(|&edge| edge == (true, false)), "planned");

    // Its arrival draws the neighbour and remeshes the tile facing it.
    lod.dirty.clear();
    lod.finish_sample(b, vec![Column::default(); CELLS * CELLS]);
    assert!(lod.dirty.contains_key(&a), "the tile facing it is remeshed");
    let [_, east] = sides(&lod);
    assert!(east.iter().all(|&edge| edge == (false, true)), "drawn");

    // Past a split tile's out-of-range child there is nothing to wait for.
    let parent = TileKey {
        x: 4,
        z: 4,
        level: 1,
    };
    Arc::make_mut(&mut lod.plan.nodes).insert(parent);
    Arc::make_mut(&mut lod.plan.split).insert(parent);
    Arc::make_mut(&mut lod.plan.nodes).extend(parent.children().into_iter().take(3));
    let snapshot = lod.snapshot();
    let [x, _, z] = parent.origin();
    assert!(snapshot.planned_leaf(x + 1, z + 1), "a planned leaf");
    assert!(!snapshot.planned_leaf(x + 17, z + 17), "no child planned");
    assert!(!snapshot.planned_leaf(x - 40, z), "outside the plan");
}

#[test]
fn a_planned_neighbor_leaving_the_range_unready_remeshes_the_tile_that_waited() {
    let mut lod = Lod::scheduler_for_test();
    let a = ORIGIN;
    let b = TileKey {
        x: 1,
        z: 0,
        level: 0,
    };
    lod.plan = Plan::default();
    lod.plan.roots = vec![a, b];
    Arc::make_mut(&mut lod.plan.nodes).extend([a, b]);
    lod.finish_sample(a, vec![Column::default(); CELLS * CELLS]);
    lod.dirty.clear();
    // A range of one chunk around (-10, 0) keeps `a` and drops `b`.
    lod.replan([-10, 0], 0, 1, 0, None);
    assert!(lod.plan.nodes.contains(&a) && !lod.plan.nodes.contains(&b));
    assert!(lod.dirty.contains_key(&a), "its east wall is drawn now");
}

#[test]
fn observed_fine_columns_replace_active_mesh_samples() {
    let mut lod = Lod::scheduler_for_test();
    let key = ORIGIN;
    Arc::make_mut(&mut lod.plan.nodes).insert(key);
    lod.finish_sample(key, samples(70));
    let previous = lod.mesh_samples.clone();

    let observed = Arc::new(TileColumns::from_columns(&samples(80)));
    lod.apply_fine((0, 0), &observed);

    assert_eq!(previous.get(&key).unwrap().spans(0)[0].max, 70);
    assert_eq!(lod.mesh_samples.get(&key).unwrap().spans(0)[0].max, 80);
}

/// A world entry's first near load lasts until the near terrain has
/// stayed in for `FIRST_LOAD_SETTLE`; later loads don't count, nor a load
/// that starts long after far terrain was made.
#[test]
fn the_first_near_load_lasts_until_it_settles() {
    let t0 = std::time::Instant::now();
    let at = |ms: u64| t0 + std::time::Duration::from_millis(ms);
    let steps = |states: &[(bool, u64)]| {
        states
            .iter()
            .fold(FirstLoad::Waiting(t0), |state, &(loading, ms)| {
                state.step(loading, at(ms))
            })
    };
    assert!(!steps(&[(false, 500)]).holding());
    assert!(steps(&[(false, 500), (true, 1000)]).holding());
    // A gap shorter than the settle time keeps holding, and starts over.
    assert!(
        steps(&[
            (true, 0),
            (false, 100),
            (false, 900),
            (true, 1000),
            (false, 1100),
            (false, 2000)
        ])
        .holding()
    );
    assert_eq!(
        steps(&[(true, 0), (false, 100), (false, 1100)]),
        FirstLoad::Over
    );
    // Over for good: the next load (the player walking on) holds nothing.
    assert_eq!(
        steps(&[(true, 0), (false, 100), (false, 1100), (true, 1200)]),
        FirstLoad::Over
    );
    // Made with the near terrain in: no first load to wait for.
    assert_eq!(steps(&[(false, 2000), (true, 2100)]), FirstLoad::Over);
    // A load that never settles stops holding at `FIRST_LOAD_MAX`.
    let max = FIRST_LOAD_MAX.as_millis() as u64;
    assert!(steps(&[(true, 0), (true, max - 1)]).holding());
    assert_eq!(steps(&[(true, 0), (true, max)]), FirstLoad::Over);
}
/// The two-second start deadline must expire before `Waiting -> Loading`,
/// regardless of which frame crosses `FIRST_LOAD_START`.
#[test]
fn waiting_deadline_expires_before_activating_on_late_loading() {
    let t0 = std::time::Instant::now();
    let at = |ms: u64| t0 + std::time::Duration::from_millis(ms);
    let run = |states: &[(bool, u64)]| {
        states
            .iter()
            .fold(FirstLoad::Waiting(t0), |state, &(loading, ms)| {
                state.step(loading, at(ms))
            })
    };
    assert_eq!(run(&[(false, 1900), (true, 2100)]), FirstLoad::Over);
    assert_eq!(run(&[(false, 1900), (true, 2000)]), FirstLoad::Over);
    assert!(run(&[(false, 1900), (true, 1999)]).holding());
}
/// A rebuilt or newly-toggled `Lod` starts unarmed so near-section rebuilds
/// (e.g. shader pack changes) do not trigger a first-load hold; only
/// explicit world-entry arming activates it.
#[test]
fn unarmed_lod_does_not_hold_on_rebuild_until_armed() {
    let mut lod = Lod::scheduler_for_test();
    let keys = [0, 1].map(|x| TileKey { x, z: 0, level: 0 });
    lod.small = false;
    for key in keys {
        lod.active.insert(key);
        lod.ready.insert(key, TileColumns::empty());
        lod.sync_sample(key);
        lod.mark_mesh(key);
    }
    // Unarmed rebuild (shader pack change / LOD toggle): near loading does
    // not limit far terrain, so all dirty tiles dispatch at once.
    lod.set_near_loading(true);
    assert!(!lod.limited());
    lod.dispatch_meshes([0, 0]);
    assert_eq!(lod.shared.mesh_jobs.lock().unwrap().len(), 2);

    // Armed on world entry: near loading activates the one-at-a-time hold.
    lod.shared.mesh_jobs.lock().unwrap().clear();
    lod.outstanding_meshes = 0;
    for key in keys {
        lod.mark_mesh(key);
    }
    lod.arm_first_load();
    lod.set_near_loading(true);
    assert!(lod.limited());
    lod.dispatch_meshes([0, 0]);
    assert_eq!(lod.shared.mesh_jobs.lock().unwrap().len(), 1);
}
/// A drawn tile that only chunk detail changed waits before it is meshed
/// again; any other change to it, or a tile not drawn yet, does not.
#[test]
fn detail_alone_remeshes_a_drawn_tile_only_after_a_wait() {
    let mut lod = Lod::scheduler_for_test();
    let key = TileKey {
        x: 0,
        z: 0,
        level: 1,
    };
    lod.active.insert(key);
    lod.ready.insert(key, TileColumns::empty());
    lod.sync_sample(key);
    let jobs = |lod: &mut Lod| {
        lod.dispatch_meshes([0, 0]);
        std::mem::take(&mut *lod.shared.mesh_jobs.lock().unwrap()).len()
    };
    let detail = |lod: &mut Lod, height, arriving| {
        let column = Column::from_surface(Some(Surface {
            height,
            state: BlockStateId(1),
            water: None,
            biome: 0,
        }));
        let columns = ReducedColumns::new(Arc::new(std::array::from_fn(|_| column.clone())));
        lod.finish_detail((0, 0), columns, arriving);
    };
    lod.mark_mesh(key);
    assert_eq!(jobs(&mut lod), 1);
    // Not drawn yet: detail meshes it at once.
    detail(&mut lod, 70, true);
    assert_eq!(jobs(&mut lod), 1);
    lod.shown_version.insert(key, 0);
    detail(&mut lod, 71, true);
    assert_eq!(jobs(&mut lod), 0);
    std::thread::sleep(REFINE_REMESH);
    assert_eq!(jobs(&mut lod), 1);
    detail(&mut lod, 72, true);
    assert_eq!(jobs(&mut lod), 0);
    // An observed edit goes at once, and takes the waiting detail with it.
    detail(&mut lod, 73, false);
    assert_eq!(jobs(&mut lod), 1);
}
/// Inside an active zoom cone, `request_detail` asks for aimed tiles ahead
/// of closer or equal-distance peripheral tiles while keeping deterministic
/// distance+key order within each group and across `DETAIL_REQUEST` cuts.
#[test]
fn request_detail_prioritizes_zoom_cone_tiles() {
    let camera = [8, 8];
    let camera_y = 64;
    let camera3 = [camera[0], camera_y, camera[1]];
    let aim = ZoomAim::new(0.0, 0.0, 7.0, 10.0).expect("a tenth of the field of view zooms");
    let tile = |x, z, level| TileKey { x, z, level };
    let mut lod = Lod::scheduler_for_test();
    Arc::make_mut(&mut lod.plan.split).clear();
    lod.plan.aim = Some((aim, camera_y));
    lod.detail_request_pending = false;
    lod.detail_request_at = std::time::Instant::now() - std::time::Duration::from_secs(1);

    // Aimed tiles are farther from `camera` than every peripheral tile.
    let aimed_near = tile(0, 8, 0);
    let aimed_tie_west = tile(-1, 10, 0);
    let aimed_tie_east = tile(1, 10, 0);
    let periph_near = tile(0, -1, 0);
    let periph_tie_west = tile(-1, -2, 0);
    let periph_tie_east = tile(1, -2, 0);
    for key in [
        aimed_near,
        aimed_tie_west,
        aimed_tie_east,
        periph_near,
        periph_tie_west,
        periph_tie_east,
    ] {
        let expected_aimed = key.z > 0;
        assert_eq!(aim.covers(key, camera3), expected_aimed, "{key:?}");
        lod.active.insert(key);
    }
    lod.request_detail(camera);
    let Some(Job::RequestDetail { chunks, .. }) = lod.shared.jobs.lock().unwrap().pop_front()
    else {
        panic!("detail batch was not requested");
    };
    assert_eq!(
        chunks,
        vec![(0, 8), (-1, 10), (1, 10), (0, -1), (-1, -2), (1, -2)],
        "aimed tiles come first, then deterministic distance+key order within each group"
    );

    // Saturation case: 500 farther aimed chunks plus 16 closer peripheral
    // chunks from one level-2 tile must keep all 500 aimed chunks after
    // truncating to `DETAIL_REQUEST`.
    lod.active.clear();
    lod.detail_masks.clear();
    lod.detail_request_pending = false;
    lod.detail_request_at = std::time::Instant::now() - std::time::Duration::from_secs(1);
    for z in 10..510 {
        lod.active.insert(tile(0, z, 0));
    }
    let periph_coarse = tile(0, -2, 2);
    assert!(!aim.covers(periph_coarse, camera3));
    lod.active.insert(periph_coarse);
    lod.request_detail(camera);
    let Some(Job::RequestDetail { chunks, .. }) = lod.shared.jobs.lock().unwrap().pop_front()
    else {
        panic!("saturated detail batch was not requested");
    };
    assert_eq!(chunks.len(), DETAIL_REQUEST);
    assert_eq!(
        chunks[..500],
        (10..510).map(|z| (0, z)).collect::<Vec<_>>(),
        "closer peripheral chunks must not evict aimed chunks"
    );
    assert!(
        chunks[500..].iter().all(|&(_, z)| z < 0),
        "remaining slots fill with peripheral chunks"
    );
}
/// An active `ZoomAim` skips `REFINE_REMESH` for tiles inside the cone
/// while preserving the cooldown for peripheral tiles and after zoom ends.
#[test]
fn zoom_aim_bypasses_refine_remesh_only_inside_active_cone() {
    let camera = [0, 0];
    let camera_y = 64;
    let camera3 = [camera[0], camera_y, camera[1]];
    let aim = ZoomAim::new(0.0, 0.0, 7.0, 10.0).expect("a tenth of the field of view zooms");
    let aimed = TileKey {
        x: 0,
        z: 8,
        level: 1,
    };
    let peripheral = TileKey {
        x: 0,
        z: -9,
        level: 1,
    };
    assert!(aim.covers(aimed, camera3));
    assert!(!aim.covers(peripheral, camera3));

    let mut lod = Lod::scheduler_for_test();
    for key in [aimed, peripheral] {
        lod.active.insert(key);
        lod.ready.insert(key, TileColumns::empty());
        lod.sync_sample(key);
        lod.mark_mesh(key);
    }
    let dispatch = |lod: &mut Lod| {
        lod.dispatch_meshes(camera);
        let dispatched = std::mem::take(&mut *lod.shared.mesh_jobs.lock().unwrap())
            .into_iter()
            .map(|queued| queued.job.key)
            .collect::<Vec<_>>();
        lod.outstanding_meshes = 0;
        dispatched
    };
    let detail = |lod: &mut Lod, chunk, height| {
        let column = Column::from_surface(Some(Surface {
            height,
            state: BlockStateId(1),
            water: None,
            biome: 0,
        }));
        let columns = ReducedColumns::new(Arc::new(std::array::from_fn(|_| column.clone())));
        lod.finish_detail(chunk, columns, true);
    };
    // First dispatch records both tiles in `recent_meshes`.
    assert_eq!(dispatch(&mut lod).len(), 2);
    lod.shown_version.insert(aimed, 0);
    lod.shown_version.insert(peripheral, 1);

    // With `aim == None`, both tiles obey `REFINE_REMESH`.
    detail(&mut lod, (0, 16), 71);
    detail(&mut lod, (0, -18), 71);
    assert!(lod.waits_to_remesh(&aimed, camera));
    assert!(lod.waits_to_remesh(&peripheral, camera));
    assert!(dispatch(&mut lod).is_empty());

    // Activating `aim` releases the aimed tile immediately while keeping
    // the peripheral tile throttled.
    lod.plan.aim = Some((aim, camera_y));
    assert!(!lod.waits_to_remesh(&aimed, camera));
    assert!(lod.waits_to_remesh(&peripheral, camera));
    assert_eq!(dispatch(&mut lod), vec![aimed]);

    // Subsequent arriving detail inside the cone also bypasses the wait.
    detail(&mut lod, (0, 16), 72);
    assert_eq!(dispatch(&mut lod), vec![aimed]);
    assert!(lod.dirty.contains_key(&peripheral));

    // Releasing zoom restores the cooldown for the aimed tile because its
    // recent mesh timestamp was still recorded while zoomed.
    lod.plan.aim = None;
    detail(&mut lod, (0, 16), 73);
    assert!(lod.waits_to_remesh(&aimed, camera));
    assert!(dispatch(&mut lod).is_empty());
}
/// Neither the cutout nor the removal of a replaced tile waits for a drawn
/// tile's later detail: the mesh sent before it covers the same ground.
#[test]
fn detail_that_waits_holds_back_no_cutout_and_no_removal() {
    let mut lod = Lod::scheduler_for_test();
    let key = TileKey {
        x: 0,
        z: 0,
        level: 1,
    };
    lod.active.insert(key);
    lod.ready.insert(key, TileColumns::empty());
    lod.sync_sample(key);
    lod.shown_version.insert(key, 0);
    lod.next_version = 1;
    let detail = |lod: &mut Lod, height| {
        let column = Column::from_surface(Some(Surface {
            height,
            state: BlockStateId(1),
            water: None,
            biome: 0,
        }));
        let columns = ReducedColumns::new(Arc::new(std::array::from_fn(|_| column.clone())));
        lod.finish_detail((0, 0), columns, true);
    };
    // The tile's footprint changes: the cutout and the removal wait for its mesh.
    lod.mark_mesh(key);
    let sent = lod.mesh_version[&key];
    lod.cutout_pending = Some(Arc::new([(1, 2)].into_iter().collect()));
    lod.cutout_waiting.insert(key);
    lod.removed_pending.insert(key.children()[0]);
    lod.dispatch_meshes([0, 0]);
    // Detail arrives while that mesh is on its way.
    detail(&mut lod, 70);
    lod.release_removed();
    lod.publish_cutout_if_ready();
    assert!(lod.removed().is_empty() && lod.take_cutout().is_none());
    lod.accept_mesh(key, sent, SectionMesh::default(), false, &mut Vec::new());
    // More detail once it is shown changes nothing either.
    detail(&mut lod, 71);
    lod.release_removed();
    lod.publish_cutout_if_ready();
    assert_eq!(lod.removed(), [key.children()[0]]);
    assert!(lod.take_cutout().is_some());
    assert!(lod.dirty.contains_key(&key), "the detail is still meshed");
    // A cutout of other columns does not start to wait for it.
    lod.cover(Some([(900, 900)].into_iter().collect()));
    lod.publish_cutout_if_ready();
    assert!(lod.take_cutout().is_some());
}
/// Through the first load a larger machine meshes one far tile at a
/// time, the nearest first whatever its level, and none while a sample
/// is in flight; once the load is over, every dirty tile goes at once.
#[test]
fn the_first_load_meshes_one_far_tile_at_a_time_nearest_first() {
    let mut lod = Lod::scheduler_for_test();
    let fine = |x| TileKey { x, z: 0, level: 0 };
    // 64 blocks away, 144 away, and a coarse tile 256 away that the
    // screen-space priority (`MeshQueued::priority`) would put first.
    let (near, far) = (fine(4), fine(9));
    let coarse = TileKey {
        x: 2,
        z: 0,
        level: 3,
    };
    for key in [near, far, coarse] {
        lod.active.insert(key);
        lod.ready.insert(key, TileColumns::empty());
        lod.sync_sample(key);
        lod.mark_mesh(key);
    }
    lod.small = false;
    lod.first_load = FirstLoad::Waiting(std::time::Instant::now());
    lod.set_near_loading(true);
    assert!(lod.limited() && !lod.held());
    let take = |lod: &mut Lod| -> Vec<TileKey> {
        let mut jobs = lod.shared.mesh_jobs.lock().unwrap();
        let keys = jobs.drain().map(|queued| queued.job.key).collect();
        drop(jobs);
        lod.outstanding_meshes = 0;
        keys
    };
    lod.dispatch_meshes([0, 0]);
    lod.dispatch_meshes([0, 0]);
    assert_eq!(take(&mut lod), [near], "one at a time, the nearest");
    lod.pending.insert(fine(30));
    lod.dispatch_meshes([0, 0]);
    assert!(take(&mut lod).is_empty(), "a sample is in flight");
    lod.pending.clear();
    lod.dispatch_meshes([0, 0]);
    assert_eq!(take(&mut lod), [far]);

    // Over: the rest at once.
    lod.first_load = FirstLoad::Over;
    lod.set_near_loading(true);
    lod.dispatch_meshes([0, 0]);
    assert_eq!(take(&mut lod), [coarse]);
}

/// Small machines hold far meshing while the near terrain loads, and
/// only then, first load or not.
#[test]
fn far_meshing_holds_while_small_machine_near_terrain_loads() {
    let mut lod = Lod::scheduler_for_test();
    let keys = [0, 1].map(|x| TileKey { x, z: 0, level: 0 });
    lod.small = true;
    lod.first_load = FirstLoad::Waiting(std::time::Instant::now());
    for key in keys {
        lod.active.insert(key);
        lod.ready.insert(key, TileColumns::empty());
        lod.sync_sample(key);
        lod.mark_mesh(key);
    }
    lod.set_near_loading(true);
    assert!(lod.held() && !lod.limited());
    lod.dispatch_meshes([0, 0]);
    assert!(lod.shared.mesh_jobs.lock().unwrap().is_empty());

    // The first load is still settling, but a small machine isn't limited.
    lod.set_near_loading(false);
    assert!(lod.first_load.holding() && !lod.limited());
    lod.dispatch_meshes([0, 0]);
    assert_eq!(lod.shared.mesh_jobs.lock().unwrap().len(), 2);
}

#[test]
fn queued_samples_follow_the_view_and_make_way_for_the_near_terrain() {
    let mut lod = Lod::scheduler_for_test();
    lod.small = true;
    lod.sample_jobs = 16;
    let queued = |lod: &Lod| -> Vec<TileKey> {
        let jobs = lod.shared.jobs.lock().unwrap();
        jobs.iter()
            .filter_map(|job| match job {
                Job::Sample(key) => Some(*key),
                _ => None,
            })
            .collect()
    };
    let observing = |lod: &Lod| {
        let jobs = lod.shared.jobs.lock().unwrap();
        jobs.iter().any(|job| matches!(job, Job::Observe((5, 5))))
    };
    let pending = |lod: &Lod| -> Vec<TileKey> {
        let mut keys: Vec<_> = lod.pending.iter().copied().collect();
        keys.sort();
        keys
    };
    let sorted = |mut keys: Vec<TileKey>| {
        keys.sort();
        keys
    };
    let none = || Some(FxHashSet::default());
    lod.update([8., 64., 8.], 2, 64, none(), None);
    let before = queued(&lod);
    assert_eq!(before.len(), 16, "a full queue once the near terrain is in");
    lod.shared
        .jobs
        .lock()
        .unwrap()
        .push_back(Job::Observe((5, 5)));

    // A chunk's move: the tiles still planned keep their place in line.
    lod.update([24., 64., 8.], 2, 64, none(), None);
    let moved = queued(&lod);
    let kept: Vec<_> = before
        .iter()
        .copied()
        .filter(|key| lod.plan.nodes.contains(key))
        .collect();
    assert!(!kept.is_empty());
    assert_eq!(moved[..kept.len()], kept[..]);
    assert_eq!(moved.len(), 16);
    assert!(observing(&lod), "only sample jobs are dropped");

    // A teleport: none of the old view's tiles is sampled any more.
    lod.update([100_000., 64., 100_000.], 2, 64, none(), None);
    let after = queued(&lod);
    assert_eq!(after.len(), 16);
    assert!(after.iter().all(|key| !moved.contains(key)));
    assert!(after.iter().all(|key| lod.plan.nodes.contains(key)));
    assert_eq!(
        pending(&lod),
        sorted(after.clone()),
        "dropped jobs free their slots"
    );

    // New chunks load nearby: the queue gives way at once, not after it
    // drained, and the dropped tiles come back, best first, once they are in.
    lod.set_near_loading(true);
    assert!(queued(&lod).is_empty());
    assert!(lod.pending.is_empty());
    assert!(observing(&lod));
    lod.set_near_loading(false);
    lod.update([100_000., 64., 100_000.], 2, 64, none(), None);
    assert_eq!(queued(&lod), after);

    // Larger machines keep the first `SAMPLE_JOBS` of the queue.
    lod.small = false;
    lod.set_near_loading(true);
    assert_eq!(queued(&lod), after[..SAMPLE_JOBS]);
    assert_eq!(pending(&lod), sorted(after[..SAMPLE_JOBS].to_vec()));
    let first = take_sample_job(&lod.shared, std::time::Duration::ZERO, || {
        panic!("the older observation blocked the next tile")
    });
    assert!(matches!(first, Some(SampleJob::Tile(key)) if key == after[0]));
}

#[test]
fn detail_progress_counts_the_columns_that_take_generated_detail() {
    let mut lod = Lod::scheduler_for_test();
    let tile = |x, level| TileKey { x, z: 0, level };
    let (fine, covered, coarse, split) = (tile(0, 0), tile(1, 0), tile(1, 3), tile(1, 2));
    lod.active = [fine, covered, coarse, split].into_iter().collect();
    Arc::make_mut(&mut lod.covered).insert((1, 0));
    Arc::make_mut(&mut lod.plan.split).insert(split);
    lod.detail_masks.insert(fine, [u64::MAX, 1, 0, 0]);
    lod.detail_masks.insert(coarse, [u64::MAX; 4]);
    // Only the fine tile: the covered one is the near chunk's, the split
    // one stands in for finer tiles and the coarse one is past the detail.
    assert_eq!(lod.detail_progress(), (256, 65));
}

/// Drives the scheduler by hand: every sample the new incremental path
/// produces must select exactly the tiles `Plan::select` selects, after
/// every single sample, and across camera moves and distance changes.
#[test]
fn marking_a_tile_dirties_fallback_ancestors_and_touching_neighbors_only() {
    let mut lod = Lod::scheduler_for_test();
    let key = ORIGIN;
    let parent = key.parent();
    let grand = parent.parent();
    let west = TileKey {
        x: -1,
        z: 0,
        level: 2,
    };
    let near = TileKey {
        x: -1,
        z: 0,
        level: 1,
    };
    let far = TileKey {
        x: -1,
        z: 1,
        level: 1,
    };
    let near_child = TileKey {
        x: -1,
        z: 0,
        level: 0,
    };
    let behind_child = TileKey {
        x: -2,
        z: 0,
        level: 0,
    };
    let far_child = TileKey {
        x: -1,
        z: 2,
        level: 0,
    };
    Arc::make_mut(&mut lod.plan.nodes).extend([
        key,
        parent,
        grand,
        west,
        near,
        far,
        near_child,
        behind_child,
        far_child,
    ]);
    Arc::make_mut(&mut lod.plan.split).extend([parent, grand, west, near, far]);
    lod.active
        .extend([key, grand, near_child, behind_child, far_child]);
    lod.mark_selection_changed(key);
    let dirty: FxHashSet<_> = lod.dirty.keys().copied().collect();
    assert!(dirty.contains(&key), "the tile itself");
    assert!(dirty.contains(&grand), "the active fallback ancestor");
    assert!(dirty.contains(&near_child), "the neighbor across the side");
    assert!(
        !dirty.contains(&far_child),
        "a neighbor child beyond the changed interval"
    );
    assert!(
        !dirty.contains(&behind_child),
        "a neighbor child behind the shared face"
    );
    assert!(!dirty.contains(&near) && !dirty.contains(&west));
    // New column data does not move footprints: no fallback ancestor.
    lod.dirty.clear();
    lod.mark_data_changed(key, ALL_SIDES);
    let dirty: FxHashSet<_> = lod.dirty.keys().copied().collect();
    assert!(dirty.contains(&key));
    assert!(dirty.contains(&near_child), "edge columns still change");
    assert!(
        !dirty.contains(&grand),
        "a fallback ancestor's clipping did not"
    );
    // Only the changed border reaches the neighbour across it: a change
    // inside the tile, or on its east side, leaves the west neighbour's
    // mesh as it was.
    for (sides, west_dirty) in [(0b0000, false), (0b1110, false), (0b0001, true)] {
        lod.dirty.clear();
        lod.mark_data_changed(key, sides);
        let dirty: FxHashSet<_> = lod.dirty.keys().copied().collect();
        assert!(dirty.contains(&key), "the tile itself, sides {sides:04b}");
        assert_eq!(dirty.contains(&near_child), west_dirty, "sides {sides:04b}");
    }
}

#[test]
fn border_sides_name_the_footprint_sides_a_cell_touches() {
    assert_eq!(border_sides(0), 0b0101, "north-west corner");
    assert_eq!(border_sides(CELLS - 1), 0b0110, "north-east corner");
    assert_eq!(
        border_sides(CELLS * (CELLS - 1)),
        0b1001,
        "south-west corner"
    );
    assert_eq!(border_sides(CELLS * CELLS - 1), 0b1010, "south-east corner");
    assert_eq!(border_sides(5 * CELLS), 0b0001, "west edge");
    assert_eq!(border_sides(7 * CELLS + 7), 0, "interior");
    let all = (0..CELLS * CELLS).fold(0, |sides, index| sides | border_sides(index));
    assert_eq!(all, ALL_SIDES);
}

#[test]
fn only_children_on_the_shared_face_are_walked() {
    let west = TileKey {
        x: -1,
        z: 0,
        level: 1,
    };
    assert!(Lod::side_flush(
        TileKey {
            x: -1,
            z: 0,
            level: 0
        },
        0,
        west
    ));
    assert!(!Lod::side_flush(
        TileKey {
            x: -2,
            z: 0,
            level: 0
        },
        0,
        west
    ));
    let east = TileKey {
        x: 1,
        z: 0,
        level: 1,
    };
    assert!(Lod::side_flush(
        TileKey {
            x: 2,
            z: 0,
            level: 0
        },
        1,
        east
    ));
    assert!(!Lod::side_flush(
        TileKey {
            x: 3,
            z: 0,
            level: 0
        },
        1,
        east
    ));
    let north = TileKey {
        x: 0,
        z: -1,
        level: 1,
    };
    assert!(Lod::side_flush(
        TileKey {
            x: 0,
            z: -1,
            level: 0
        },
        2,
        north
    ));
    assert!(!Lod::side_flush(
        TileKey {
            x: 0,
            z: -2,
            level: 0
        },
        2,
        north
    ));
    let south = TileKey {
        x: 0,
        z: 1,
        level: 1,
    };
    assert!(Lod::side_flush(
        TileKey {
            x: 0,
            z: 2,
            level: 0
        },
        3,
        south
    ));
    assert!(!Lod::side_flush(
        TileKey {
            x: 0,
            z: 3,
            level: 0
        },
        3,
        south
    ));
}

#[test]
fn a_cutout_wait_follows_a_retired_tile_to_its_children() {
    let mut lod = Lod::scheduler_for_test();
    let parent = TileKey {
        x: 0,
        z: 0,
        level: 1,
    };
    let child = parent.children()[0];
    Arc::make_mut(&mut lod.plan.nodes).insert(parent);
    Arc::make_mut(&mut lod.plan.split).insert(parent);
    Arc::make_mut(&mut lod.plan.nodes).insert(child);
    lod.active.insert(child);
    lod.unmeshed.insert(child);
    lod.cutout_pending = Some(Arc::new([(0, 0)].into_iter().collect()));
    lod.cutout_waiting.insert(parent);
    lod.transfer_cutout_wait(parent);
    assert!(!lod.cutout_waiting.contains(&parent));
    assert!(lod.cutout_waiting.contains(&child));
    lod.publish_cutout_if_ready();
    assert!(lod.take_cutout().is_none());
    lod.cutout_waiting.remove(&child);
    lod.publish_cutout_if_ready();
    assert!(lod.take_cutout().is_some());
    // A level-0 waiter has no children to hand the wait to.
    let fine = TileKey {
        x: 5,
        z: 5,
        level: 0,
    };
    lod.cutout_pending = Some(Arc::new([(5, 5)].into_iter().collect()));
    lod.cutout_waiting.insert(fine);
    lod.transfer_cutout_wait(fine);
    assert!(!lod.cutout_waiting.contains(&fine));
    lod.publish_cutout_if_ready();
    assert!(lod.take_cutout().is_some());
}

#[test]
fn cutout_keeps_a_returning_column_when_its_neighbour_retires() {
    let mut lod = Lod::scheduler_for_test();
    let (a, b, c) = ((-1, 0), (0, 0), (1, 0));
    Arc::make_mut(&mut lod.plan.nodes).insert(TileKey {
        x: a.0,
        z: a.1,
        level: 0,
    });
    lod.cover(Some([a, b].into_iter().collect()));
    lod.cover(Some([b, c].into_iter().collect()));
    lod.publish_cutout_if_ready();
    assert_eq!(lod.take_cutout(), Some([a, b, c].into_iter().collect()));

    // A returns while its summary is pending. Only B may leave now.
    lod.prune_retiring();
    lod.cover(Some([a, c].into_iter().collect()));
    lod.publish_cutout_if_ready();
    assert_eq!(lod.take_cutout(), None);
    lod.prune_retiring();
    lod.publish_cutout_if_ready();
    assert_eq!(lod.take_cutout(), Some([a, c].into_iter().collect()));
}

#[test]
fn a_cutout_waits_for_the_tiles_it_affected() {
    let mut lod = Lod::scheduler_for_test();
    let tile = ORIGIN;
    lod.cutout_pending = Some(Arc::new([(1, 2)].into_iter().collect()));
    lod.cutout_waiting.insert(tile);
    lod.publish_cutout_if_ready();
    assert!(lod.take_cutout().is_none(), "cutout before its replacement");
    // A later, unrelated mesh does not stand in for the affected tile.
    lod.meshed.insert(TileKey {
        x: 8,
        z: 8,
        level: 0,
    });
    lod.publish_cutout_if_ready();
    assert!(lod.take_cutout().is_none());
    lod.cutout_waiting.remove(&tile);
    lod.publish_cutout_if_ready();
    assert_eq!(lod.take_cutout(), Some([(1, 2)].into_iter().collect()));
    // A second change unions tiles still waiting from the first.
    lod.cutout_pending = Some(Arc::new([(3, 4)].into_iter().collect()));
    lod.cutout_waiting.insert(tile);
    lod.cutout_waiting.remove(&tile);
    lod.publish_cutout_if_ready();
    assert_eq!(lod.take_cutout(), Some([(3, 4)].into_iter().collect()));
}

/// A saved summary is not detail: a covered empty stand-in must not let
/// the cutout release the full-detail columns under it.
#[test]
fn a_saved_summary_does_not_release_an_unfilled_stand_in() {
    let mut lod = Lod::scheduler_for_test();
    let key = TileKey {
        x: 3,
        z: -2,
        level: 0,
    };
    Arc::make_mut(&mut lod.plan.nodes).insert(key);
    lod.ready.insert(key, TileColumns::empty());
    lod.saved.insert((3, -2), TileColumns::empty());
    lod.retiring.insert((3, -2));
    Arc::make_mut(&mut lod.covered).insert((3, -2));
    lod.prune_retiring();
    assert!(lod.retiring.contains(&(3, -2)), "released without detail");
    assert!(lod.covered.contains(&(3, -2)));
    lod.detail_masks.insert(key, [u64::MAX; 4]);
    lod.prune_retiring();
    assert!(!lod.retiring.contains(&(3, -2)));
    assert!(!lod.covered.contains(&(3, -2)));
}

/// Completing a subtree must not remesh every tile inside it: only a
/// tile's own active transition changes the meshes below it.
#[test]
fn completing_an_undrawn_subtree_marks_no_descendants() {
    let mut lod = Lod::scheduler_for_test();
    let parent = TileKey {
        x: 0,
        z: 0,
        level: 1,
    };
    let children = parent.children();
    Arc::make_mut(&mut lod.plan.nodes).insert(parent);
    Arc::make_mut(&mut lod.plan.split).insert(parent);
    lod.active.extend(children);
    for child in children {
        Arc::make_mut(&mut lod.plan.nodes).insert(child);
        lod.ready.insert(child, TileColumns::empty());
        lod.complete.insert(child, true);
    }
    lod.complete.insert(parent, false);
    lod.dirty.clear();
    lod.refresh_path(parent);
    assert!(lod.dirty.is_empty(), "completion remeshed descendants");
    assert!(lod.complete[&parent]);
    assert!(!lod.active.contains(&parent));
}

/// A larger render distance moves the seam out over tiles already drawn (#31925): the
/// ground there stays until the finer tiles are in, not a ring of nothing.
#[test]
fn a_grown_render_distance_keeps_drawn_tiles_until_their_children_are_meshed() {
    let column = (20, 0);
    let sample = || vec![Column::default(); CELLS * CELLS];
    let accept = |lod: &mut Lod, key| {
        let version = lod.mesh_version[&key];
        lod.accept_mesh(key, version, SectionMesh::default(), false, &mut Vec::new());
    };
    // The tile over `column` at render distance 12, `drawn` or only sampled, once the
    // distance is 24.
    let grown = |drawn: bool| {
        let mut lod = Lod::scheduler_for_test();
        lod.update([0., 100., 0.], 12, 64, None, None);
        let tile = lod.plan.planned_leaf(column).unwrap();
        assert!(tile.level > 0);
        lod.finish_sample(tile, sample());
        if drawn {
            accept(&mut lod, tile);
        }
        lod.update([0., 100., 0.], 24, 64, None, None);
        assert!(lod.plan.split.contains(&tile) && !lod.plan.stands_in(tile));
        (lod, tile)
    };
    let (mut lod, tile) = grown(true);
    assert!(lod.active.contains(&tile), "dropped before its children");
    assert!(lod.removed().is_empty());
    let children = tile.children();
    assert!(children.iter().all(|key| !lod.plan.split.contains(key)));
    for child in children {
        assert!(lod.active.contains(&tile), "dropped with a child missing");
        lod.finish_sample(child, sample());
    }
    assert!(!lod.active.contains(&tile), "its children are all in");
    for child in children {
        lod.release_removed();
        assert!(lod.removed().is_empty(), "released before {child:?}'s mesh");
        accept(&mut lod, child);
    }
    lod.release_removed();
    assert_eq!(lod.removed(), [tile]);
    // One not drawn yet still waits for its children: no broad boxes at the seam.
    let (lod, tile) = grown(false);
    assert!(!lod.active.contains(&tile));
}

#[test]
fn seam_keeps_drawn_children_until_the_unsampled_parent_is_meshed() {
    let mut lod = Lod::scheduler_for_test();
    lod.set_reduced_detail(true);
    let parent = TileKey {
        x: 0,
        z: 9,
        level: 1,
    };
    let children = parent.children();
    let step = |lod: &mut Lod, z| {
        lod.update([16., 100., z], 16, 64, None, None);
    };
    let sample = || vec![Column::default(); CELLS * CELLS];
    let accept = |lod: &mut Lod, key| {
        let mut meshes = Vec::new();
        lod.accept_mesh(
            key,
            lod.mesh_version[&key],
            SectionMesh::default(),
            false,
            &mut meshes,
        );
        assert_eq!(meshes.len(), 1);
    };

    // The parent is 271 blocks away, inside the fine ring. It has
    // never been sampled as a backdrop because it is at the seam.
    step(&mut lod, 17.);
    assert!(lod.plan.split.contains(&parent));
    assert!(!lod.plan.stands_in(parent));
    for child in children {
        lod.finish_sample(child, sample());
    }
    for child in children {
        accept(&mut lod, child);
    }

    // At 288 blocks the fine ring lets go. Reverse direction before
    // the new leaf arrives, then cross the boundary once more.
    step(&mut lod, 0.);
    assert_eq!(lod.plan.planned_leaf((0, 18)), Some(parent));
    assert!(!lod.ready.contains_key(&parent));
    assert!(lod.removed().is_empty(), "released before sampling");
    step(&mut lod, -256.);
    assert_eq!(lod.plan.planned_leaf((0, 18)), Some(parent.parent()));
    assert!(!lod.plan.nodes.contains(&parent));
    assert!(
        lod.removed().is_empty(),
        "released after a second coarsening"
    );
    step(&mut lod, 17.);
    assert!(lod.removed().is_empty(), "released during reversal");
    step(&mut lod, 0.);
    assert!(lod.removed().is_empty());
    lod.finish_sample(parent, sample());
    lod.release_removed();
    assert!(lod.removed().is_empty(), "released before meshing");
    accept(&mut lod, parent);
    lod.release_removed();
    let removed: FxHashSet<_> = lod.removed().into_iter().collect();
    assert_eq!(removed, children.into_iter().collect::<FxHashSet<_>>());
    assert!(!lod.has_pending_removals());
}

#[test]
fn unsampled_parent_does_not_pin_failed_remote_or_out_of_range_tiles() {
    struct Remote;
    impl LodSource for Remote {
        fn sampler(self: Arc<Self>) -> Box<dyn LodSampler> {
            unreachable!("scheduler test runs without workers")
        }
        fn waiting_samplers(&self) -> Option<usize> {
            Some(1)
        }
    }
    let mut lod = Lod::scheduler_for_test();
    lod.set_reduced_detail(true);
    let parent = TileKey {
        x: 0,
        z: 9,
        level: 1,
    };
    let child = parent.children()[2];
    let release = |lod: &mut Lod| {
        lod.removed_pending.insert(child);
        lod.release_removed();
        assert_eq!(lod.removed(), [child]);
    };
    lod.update([16., 100., 0.], 16, 64, None, None);
    assert_eq!(lod.plan.planned_leaf((0, 19)), Some(parent));
    lod.finish_sample(parent, Vec::new());
    release(&mut lod);
    lod.retry.clear();
    lod.keeps_observed = true;
    release(&mut lod);
    lod.keeps_observed = false;
    lod.source = Some(Arc::new(Remote));
    release(&mut lod);
    lod.source = None;
    // Only the near half of the parent is still inside 18 chunks.
    lod.update([16., 100., 0.], 16, 18, None, None);
    assert_eq!(lod.plan.planned_leaf((0, 18)), Some(parent));
    release(&mut lod);
}

#[test]
fn removals_wait_for_every_overlapping_replacement_mesh() {
    let mut lod = Lod::scheduler_for_test();
    let parent = TileKey {
        x: 0,
        z: 0,
        level: 1,
    };
    let child = ORIGIN;
    lod.active.insert(child);
    lod.unmeshed.insert(child);
    lod.removed_pending.insert(parent);
    assert!(lod.has_pending_removals());
    lod.release_removed();
    assert!(
        lod.removed().is_empty(),
        "removed before the replacement was meshed"
    );
    assert!(
        lod.has_pending_removals(),
        "blocked removal must keep pending-removals gate active"
    );
    lod.meshed.insert(child);
    lod.unmeshed.remove(&child);
    lod.release_removed();
    assert!(
        lod.has_pending_removals(),
        "undrained removed list still counts as pending until taken"
    );
    assert_eq!(lod.removed(), [parent]);
    assert!(!lod.has_pending_removals());
    // Out of range: nothing overlaps it, so it may fade out at once.
    let gone = TileKey {
        x: 100,
        z: 100,
        level: 3,
    };
    lod.removed_pending.insert(gone);
    lod.release_removed();
    assert_eq!(lod.removed(), [gone]);
}

#[test]
fn incremental_selection_matches_plan_select_after_every_sample() {
    let mut lod = Lod::scheduler_for_test();
    let column = Column::from_surface(Some(Surface {
        height: 64,
        state: BlockStateId(1),
        water: None,
        biome: 0,
    }));
    let columns = vec![column; CELLS * CELLS];
    let mut camera = [0.0, 80.0, 0.0];
    let finish_queued = |lod: &mut Lod| {
        let mut keys = Vec::new();
        {
            let mut jobs = lod.shared.jobs.lock().unwrap();
            let mut i = 0;
            while i < jobs.len() {
                if matches!(jobs[i], Job::Sample(_)) {
                    let Some(Job::Sample(key)) = jobs.remove(i) else {
                        unreachable!()
                    };
                    keys.push(key);
                } else {
                    i += 1;
                }
            }
        }
        for key in &keys {
            lod.finish_sample(*key, columns.clone());
        }
        !keys.is_empty()
    };
    let check = |lod: &Lod| {
        let mut expected = Vec::new();
        for &root in &lod.plan.roots {
            lod.plan.select(root, &lod.ready, &mut expected);
        }
        expected.retain(|key| key.level != 0 || !lod.covered.contains(&(key.x, key.z)));
        let expected: FxHashSet<_> = expected.into_iter().collect();
        assert_eq!(lod.active, expected);
    };
    for _ in 0..2 {
        for _ in 0..4000 {
            lod.update(camera, 2, 64, Some(FxHashSet::default()), None);
            check(&lod);
            if !finish_queued(&mut lod) {
                break;
            }
        }
        let (desired, sampled) = lod.progress();
        assert_eq!((desired, sampled), (desired, desired), "all leaves sampled");
        check(&lod);
        // Move a chunk: retained samples stay selected, new ones join.
        camera[0] += 16.0;
        lod.update(camera, 2, 64, Some(FxHashSet::default()), None);
        check(&lod);
    }
    // A covered level-0 stand-in completes its parent but is not drawn.
    lod.update(camera, 2, 64, Some([(0, 0)].into_iter().collect()), None);
    check(&lod);
    assert!(lod.ready.contains_key(&ORIGIN));
    assert!(!lod.active.contains(&ORIGIN));
    // Shrinking the distance retires tiles and reports them once.
    lod.update(camera, 0, 32, Some(FxHashSet::default()), None);
    check(&lod);
    let _ = lod.removed();
}
/// The prepared resources' far-terrain worker context and block facts.
fn test_context() -> crate::Result<(Arc<WorkerContext>, BlockFacts)> {
    use crate::{assets::Assets, biome::Biomes, light::LightTables, mesher::MeshTables};
    let root = std::path::PathBuf::from(
        std::env::var_os("HORIZON_TEST_RESOURCES").expect("HORIZON_TEST_RESOURCES"),
    );
    let assets = Arc::new(Assets::load(&root)?);
    let resource_root = crate::resource_source::ResourceRoot::directory(root.clone());
    let render = Arc::new(assets.reload(&resource_root)?);
    let facts = BlockFacts::load(&root, &assets.registry)?;
    let biomes = Arc::new(Biomes::load(&resource_root)?);
    let tables = Arc::new(MeshTables::new(
        &assets,
        &render,
        &facts,
        crate::models::load_visibility(&root, &assets.registry)?,
        None,
    )?);
    let context = Arc::new(WorkerContext {
        light: Arc::new(LightTables::load(&root, &assets.registry, &facts)?),
        tables,
        assets,
        render,
        biomes,
        hidden_states: Arc::from([]),
        part_tables: Default::default(),
    });
    Ok((context, facts))
}
/// A server's far terrain (`server_terrain`) in a scratch folder, and a
/// chunk of stone at y 70 to observe.
struct ServerLod {
    lod: Lod,
    facts: BlockFacts,
    stone: BlockStateId,
    dir: std::path::PathBuf,
}
impl ServerLod {
    fn new(name: &str) -> crate::Result<Self> {
        Self::with(name, |dir| {
            crate::server_terrain::ServerTerrain::new(dir.into())
        })
    }
    fn with(
        name: &str,
        source: impl FnOnce(&std::path::Path) -> Arc<dyn LodSource>,
    ) -> crate::Result<Self> {
        let (context, facts) = test_context()?;
        let stone = context
            .assets
            .registry
            .default_state("minecraft:stone")
            .unwrap();
        let dir = std::env::temp_dir().join(format!("horizon-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        Ok(Self {
            lod: Lod::new(source(&dir), context),
            facts,
            stone,
            dir,
        })
    }
    fn observe(&mut self, x: i32, z: i32) {
        let mut chunk = Chunk::empty(x, z);
        for i in 0..256 {
            chunk.set(i % 16, 70, i / 16, self.stone.0);
        }
        self.lod.observe(&chunk, &self.facts);
    }
    /// Updates until nothing is left to sample, summarize or mesh (`settle`:
    /// for a while), or only a few times.
    fn run(
        &mut self,
        camera: [f64; 3],
        detail: i32,
        distance: u32,
        covered: &FxHashSet<(i32, i32)>,
        settle: bool,
    ) {
        let lod = &mut self.lod;
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(120);
        let mut covered = Some(covered.clone());
        let mut quiet = 0;
        while quiet < if settle { 50 } else { 3 } {
            lod.update(camera, detail, distance, covered.take(), None);
            lod.removed();
            // Every tile sampled, but those waiting for their data.
            let unsampled = lod.plan.nodes.iter().any(|key| {
                !lod.plan.split.contains(key)
                    && !lod.ready.contains_key(key)
                    && !lod.retry.contains_key(key)
            });
            let idle = lod.pending.is_empty()
                && lod.outstanding_meshes == 0
                && lod.dirty.is_empty()
                && lod.observing() == 0
                && lod
                    .shared
                    .jobs
                    .lock()
                    .unwrap()
                    .iter()
                    .all(|job| matches!(job, Job::RequestDetail { .. }))
                && !unsampled;
            quiet = if idle { quiet + 1 } else { 0 };
            assert!(
                std::time::Instant::now() < deadline,
                "far terrain never settled: {} pending, {} meshing, {} observing, {} jobs, {} unsampled, {} waiting",
                lod.pending.len(),
                lod.outstanding_meshes,
                lod.observing(),
                lod.shared.jobs.lock().unwrap().len(),
                lod.plan
                    .nodes
                    .iter()
                    .filter(|key| !lod.plan.split.contains(key)
                        && !lod.ready.contains_key(key)
                        && !lod.retry.contains_key(key))
                    .count(),
                lod.retry.len(),
            );
            std::thread::sleep(std::time::Duration::from_millis(2));
        }
    }
    /// The chunks of `chunks` the active tiles don't draw as observed:
    /// the visited column or the tile's sample there, at the chunk's middle.
    fn missing(&self, chunks: impl Iterator<Item = (i32, i32)>) -> Vec<(i32, i32)> {
        chunks
            .filter(|&chunk| {
                self.drawn(chunk)
                    .is_none_or(|spans| spans.last().is_none_or(|s| s.max != 71))
            })
            .collect()
    }
    /// The spans the active tiles draw at a chunk's middle.
    fn drawn(&self, (cx, cz): (i32, i32)) -> Option<Vec<Span>> {
        let lod = &self.lod;
        let snapshot = lod.snapshot();
        let drawn = |x: i32, z: i32| {
            let key = lod.active.iter().copied().find(|key| {
                let [ox, _, oz] = key.origin();
                (ox..ox + key.size()).contains(&x) && (oz..oz + key.size()).contains(&z)
            })?;
            let stride = key.size() / CELLS as i32;
            let [ox, _, oz] = key.origin();
            let (cx, cz) = ((x - ox) / stride, (z - oz) / stride);
            let (wx, wz) = (ox + cx * stride, oz + cz * stride);
            Some(match snapshot.visited_source(wx, wz, stride) {
                Some(source) => source.cell().collect(),
                None => lod.ready[&key]
                    .spans((cz * CELLS as i32 + cx) as usize)
                    .to_vec(),
            })
        };
        drawn(cx * 16 + 8, cz * 16 + 8)
    }
}
impl Drop for ServerLod {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}
#[test]
#[ignore = "daily"]
fn chunks_a_server_dropped_stay_drawn_as_far_terrain() -> crate::Result<()> {
    let mut far = ServerLod::new("lod-dropped")?;
    // A server's view distance of 10 (it sends a ring more), drawn to a
    // render distance of 32 (`streaming.radius`, the covered area).
    let (view, detail, distance) = (10, 32, 64);
    let mut resident = FxHashSet::default();
    let mut dropped = FxHashSet::default();
    // The player flies east past some 1800 chunks: more than `MAX_SAVED`.
    let end = 60;
    for step in 0..=end {
        let center = (step, 0);
        let now: FxHashSet<_> = (-view..=view)
            .flat_map(|dz| (-view..=view).map(move |dx| (center.0 + dx, center.1 + dz)))
            .collect();
        for &(x, z) in now.difference(&resident) {
            far.observe(x, z);
        }
        for &(x, z) in resident.difference(&now) {
            // `forget_remote_chunk`: the last of it, for far terrain.
            far.observe(x, z);
            dropped.insert((x, z));
        }
        resident = now;
        let covered = resident
            .iter()
            .copied()
            .filter(|&(x, z)| crate::streaming::in_view_distance(center, detail, x, z))
            .collect();
        let camera = [f64::from(center.0 * 16 + 8), 100.0, 8.0];
        far.run(camera, detail, distance, &covered, step == end);
    }
    // Those within the LOD distance of where the player is now.
    let near = |&(x, z): &(i32, i32)| (x - end).pow(2) + z * z < (distance as i32 - 4).pow(2);
    let missing = far.missing(dropped.iter().copied().filter(near));
    assert!(
        missing.is_empty(),
        "{} dropped chunks aren't drawn, as {:?}",
        missing.len(),
        &missing[..missing.len().min(8)]
    );
    Ok(())
}
#[test]
#[ignore = "daily"]
fn far_cells_sampled_before_their_chunks_were_kept_fill_in() -> crate::Result<()> {
    let mut far = ServerLod::new("lod-late")?;
    // Seen from 5000 blocks: cells of 32 blocks and wider over them.
    let camera = [-5000.0, 100.0, 8.0];
    let (detail, distance) = (10, 512);
    let none = FxHashSet::default();
    // Every tile sampled while nothing is kept, then 32 × 32 chunks are.
    far.run(camera, detail, distance, &none, true);
    let chunks: Vec<_> = (0..32).flat_map(|z| (0..32).map(move |x| (x, z))).collect();
    assert_eq!(far.missing(chunks.iter().copied()).len(), chunks.len());
    for &(x, z) in &chunks {
        far.observe(x, z);
    }
    far.run(camera, detail, distance, &none, true);
    let missing = far.missing(chunks.iter().copied());
    assert!(
        missing.is_empty(),
        "{} kept chunks aren't drawn",
        missing.len()
    );
    Ok(())
}
/// The sample jobs `request_samples` queues now, taken off the queue.
fn queued(lod: &mut Lod) -> Vec<TileKey> {
    lod.request_samples([0, 0]);
    let mut jobs = lod.shared.jobs.lock().unwrap();
    jobs.drain(..)
        .filter_map(|job| match job {
            Job::Sample(key) => Some(key),
            _ => None,
        })
        .collect()
}
fn samples(top: i16) -> Vec<Column> {
    let mut column = Column::default();
    column.spans.push(Span {
        min: -64,
        max: top,
        state: BlockStateId(1),
        biome: 0,
        light: 0,
    });
    vec![column; CELLS * CELLS]
}
const AREA: [i32; 4] = [0, 0, 128, 128];
const ALL: (i32, i32) = (1, i32::MAX);

/// A tile refreshed while its sample is in flight is sampled once more:
/// that sample read the old data. Samples equal to the drawn ones mesh
/// nothing.
#[test]
fn refreshed_tiles_are_sampled_again_and_only_meshed_when_changed() {
    let mut lod = Lod::scheduler_for_test();
    let key = TileKey {
        x: 0,
        z: 0,
        level: 3,
    };
    Arc::make_mut(&mut lod.plan.nodes).insert(key);
    lod.active.insert(key);
    lod.ready
        .insert(key, Arc::new(TileColumns::from_columns(&samples(70))));
    assert!(queued(&mut lod).is_empty());
    lod.refresh(AREA, ALL);
    assert_eq!(queued(&mut lod), [key]);
    lod.refresh(AREA, ALL);
    lod.finish_sample(key, samples(80));
    assert!(lod.stale.contains(&key), "refreshed again meanwhile");
    assert!(lod.dirty.contains_key(&key), "new samples are meshed");
    assert_eq!(queued(&mut lod), [key]);
    lod.dirty.clear();
    lod.finish_sample(key, samples(80));
    assert!(!lod.stale.contains(&key));
    assert!(lod.dirty.is_empty(), "the same samples mesh nothing");
    assert!(queued(&mut lod).is_empty());
    // Data drawn in other cell widths leaves it alone.
    lod.refresh(AREA, (17, 24));
    assert!(queued(&mut lod).is_empty());
}

/// With a source that keeps what it observes (a server's chunks), a wide
/// tile sampled empty where a chunk is now kept is sampled again.
#[test]
fn kept_chunks_resample_the_wide_tiles_over_them() {
    let mut lod = Lod::scheduler_for_test();
    lod.keeps_observed = true;
    let key = TileKey {
        x: 0,
        z: 0,
        level: 5,
    };
    Arc::make_mut(&mut lod.plan.nodes).insert(key);
    lod.ready.insert(key, TileColumns::empty());
    let column = samples(70).swap_remove(0);
    let columns: Arc<[Column; 256]> = Arc::new(std::array::from_fn(|_| column.clone()));
    lod.finish_observed((1, 1), ReducedColumns::new(columns));
    assert!(lod.stale.contains(&key));
    assert_eq!(queued(&mut lod), [key]);
}

#[test]
fn changing_far_detail_samples_tiles_again() {
    for level in [0, 1, 2, 3, 5] {
        let mut lod = Lod::scheduler_for_test();
        let key = TileKey { x: 0, z: 0, level };
        Arc::make_mut(&mut lod.plan.nodes).insert(key);
        lod.active.insert(key);
        lod.ready
            .insert(key, Arc::new(TileColumns::from_columns(&samples(70))));
        assert!(
            queued(&mut lod).is_empty(),
            "level {level}: sampled tile is not asked again"
        );
        lod.set_reduced_detail(true);
        assert!(
            lod.ready.contains_key(&key),
            "level {level}: old samples stay"
        );
        assert_eq!(queued(&mut lod), [key], "level {level}: not sampled again");
        lod.finish_sample(key, samples(70));
        lod.set_reduced_detail(true);
        assert!(queued(&mut lod).is_empty(), "level {level}: same value");
        lod.set_reduced_detail(false);
        assert_eq!(
            queued(&mut lod),
            [key],
            "level {level}: not sampled again on the way back"
        );
    }
}
#[test]
fn tile_columns_preserve_spans_surface_and_shrink_heap_bytes() {
    let columns: Vec<Column> = (0..CELLS * CELLS)
        .map(|i| {
            if i.is_multiple_of(7) {
                return Column::default();
            }
            let height = 60 + (i % 40) as i32;
            let surface = Surface {
                height,
                state: BlockStateId(1 + (i % 5) as u32),
                water: i.is_multiple_of(3).then_some((height + 4, BlockStateId(9))),
                biome: (i % 17) as u16,
            };
            let mut col = Column::from_surface(Some(surface));
            col.spans.push(Span {
                min: height as i16 + 10,
                max: height as i16 + 14,
                state: BlockStateId(7),
                biome: surface.biome,
                light: 240,
            });
            col
        })
        .collect();
    let tile = TileColumns::from_columns(&columns);
    assert_eq!(tile.len(), CELLS * CELLS);
    for (i, col) in columns.iter().enumerate() {
        assert_eq!(tile.spans(i), col.spans.as_slice(), "spans at {i}");
        assert_eq!(tile.surface(i), col.surface, "surface at {i}");
        assert_eq!(
            tile.is_empty_column(i),
            *col == Column::default(),
            "empty at {i}"
        );
    }
    assert!(
        tile.heap_bytes() < std::mem::size_of_val(columns.as_slice()) / 2,
        "compact tile ({} B) should be less than half of Vec<Column> ({} B)",
        tile.heap_bytes(),
        std::mem::size_of_val(columns.as_slice())
    );

    // Mixed fluid states (water + lava) in one tile stay lossless.
    let mut mixed = vec![Column::default(); CELLS * CELLS];
    let water_col = Surface {
        height: 60,
        state: BlockStateId(1),
        water: Some((64, BlockStateId(9))),
        biome: 2,
    };
    let lava_col = Surface {
        height: 30,
        state: BlockStateId(2),
        water: Some((35, BlockStateId(11))),
        biome: 8,
    };
    mixed[1] = Column::from_surface(Some(water_col));
    mixed[2] = Column::from_surface(Some(lava_col));
    let mixed_tile = TileColumns::from_columns(&mixed);
    assert_eq!(mixed_tile.surface(0), None);
    assert_eq!(mixed_tile.surface(1), Some(water_col));
    assert_eq!(mixed_tile.surface(2), Some(lava_col));

    // Heights outside i16 fall back to i32 surface storage losslessly.
    let mut extreme = vec![Column::default(); CELLS * CELLS];
    let tall = Surface {
        height: 100_000,
        state: BlockStateId(42),
        water: Some((100_005, BlockStateId(9))),
        biome: 12,
    };
    extreme[5] = Column::from_surface(Some(tall));
    let extreme_tile = TileColumns::from_columns(&extreme);
    assert_eq!(extreme_tile.surface(5), Some(tall));
    assert_eq!(extreme_tile.surface(0), None);
}

#[test]
fn newly_ready_coarse_tile_finishes_with_observed_detail() {
    let mut lod = Lod::scheduler_for_test();
    let columns = |height| {
        ReducedColumns::new(Arc::new(std::array::from_fn(|_| {
            Column::from_surface(Some(Surface {
                height,
                state: BlockStateId(1),
                water: None,
                biome: 0,
            }))
        })))
    };
    // A visited chunk was edited before the tile covering it came into view.
    lod.finish_observed((0, 0), columns(90));
    let coarse = ORIGIN.parent();
    Arc::make_mut(&mut lod.plan.nodes).insert(coarse);
    lod.ready.insert(coarse, TileColumns::empty());
    lod.active.insert(coarse);

    let ago = std::time::Instant::now() - std::time::Duration::from_secs(1);
    lod.detail_request_at = ago;
    lod.request_detail([0, 0]);
    let Some(Job::RequestDetail { chunks, .. }) = lod.shared.jobs.lock().unwrap().pop_front()
    else {
        panic!("the other three chunks still need the source");
    };
    // The source only has the older terrain. A late reply for the visited
    // chunk must not replace the observation either.
    lod.detail_request_pending = false;
    for &chunk in &chunks {
        lod.finish_detail(chunk, columns(70), true);
    }
    while let Some(summary) = lod.detail_backlog.pop_front() {
        lod.apply_summary(summary);
    }
    lod.finish_detail((0, 0), columns(70), true);
    assert_eq!(lod.detail_progress(), (256, 256));
    assert_eq!(lod.ready[&coarse].spans(0).last().unwrap().max, 90);
    assert_eq!(lod.ready[&coarse].spans(255).last().unwrap().max, 70);
    assert_eq!(chunks.len(), 3);

    lod.detail_request_at = ago;
    lod.request_detail([0, 0]);
    assert!(lod.shared.jobs.lock().unwrap().is_empty());
    assert!(lod.detail_backlog.is_empty());
}

/// Reconverting the same raw observed chunk `Arc` (as `ServerTerrain` does
/// when a coarse tile becomes ready later) still updates the coarse tile's
/// detail bits, while a stale differing response is still rejected.
#[test]
fn finish_detail_recognizes_reconverted_raw_arc_and_rejects_stale() {
    let mut lod = Lod::scheduler_for_test();
    let chunk = (0, 0);
    let raw_v1: Arc<[Column; 256]> = Arc::new(std::array::from_fn(|_| {
        Column::from_surface(Some(Surface {
            height: 70,
            state: BlockStateId(1),
            water: None,
            biome: 0,
        }))
    }));
    // Observe the chunk before the level-2 tile is in `ready`.
    lod.finish_observed(chunk, ReducedColumns::new(Arc::clone(&raw_v1)));
    let coarse = TileKey {
        x: 0,
        z: 0,
        level: 2,
    };
    Arc::make_mut(&mut lod.plan.nodes).insert(coarse);
    lod.ready.insert(coarse, TileColumns::empty());
    assert!(!lod.detail_masks.contains_key(&coarse));

    // Same raw Arc converted a second time must still refine the coarse
    // tile and set its detail bits, sharing the canonical `saved` Arc.
    lod.finish_detail(chunk, ReducedColumns::new(Arc::clone(&raw_v1)), true);
    let mask = lod
        .detail_masks
        .get(&coarse)
        .expect("coarse detail mask should be populated");
    for z in 0..4usize {
        for x in 0..4usize {
            let index = z * 16 + x;
            assert_ne!(
                mask[index / 64] & (1 << (index % 64)),
                0,
                "coarse cell {index} detail bit should be set"
            );
            assert_eq!(
                lod.ready[&coarse].spans(index).last().map(|s| s.max),
                Some(70)
            );
        }
    }
    assert!(Arc::ptr_eq(
        &lod.reduced[&chunk].columns,
        &lod.saved[&chunk]
    ));

    // A newer observation supersedes `raw_v1`; delivering stale `raw_v1`
    // afterwards must not overwrite level 0 or populate a newly-ready
    // level-3 tile's coarse detail bits.
    let fine = ORIGIN;
    Arc::make_mut(&mut lod.plan.nodes).insert(fine);
    lod.ready.insert(fine, TileColumns::empty());
    let raw_v2: Arc<[Column; 256]> = Arc::new(std::array::from_fn(|_| {
        Column::from_surface(Some(Surface {
            height: 90,
            state: BlockStateId(2),
            water: None,
            biome: 0,
        }))
    }));
    lod.finish_observed(chunk, ReducedColumns::new(Arc::clone(&raw_v2)));
    let wider = TileKey {
        x: 0,
        z: 0,
        level: 3,
    };
    Arc::make_mut(&mut lod.plan.nodes).insert(wider);
    lod.ready.insert(wider, TileColumns::empty());

    lod.finish_detail(chunk, ReducedColumns::new(Arc::clone(&raw_v1)), true);
    assert!(
        !lod.detail_masks.contains_key(&wider),
        "stale response must not mark newly-ready coarse bits"
    );
    assert!(lod.ready[&wider].spans(0).is_empty());
    assert_eq!(lod.ready[&fine].surface(0).unwrap().height, 90);
}

/// Single-cell detail updates (level 4) patch an unshared tile in place
/// without rebuilding all 256 cells, and copy only when a mesh snapshot
/// shares the tile.
#[test]
fn apply_detail_patches_unshared_single_cell_in_place_and_preserves_shared_snapshot() {
    let mut lod = Lod::scheduler_for_test();
    let key = TileKey {
        x: 0,
        z: 0,
        level: 4,
    };
    let initial_surface = Surface {
        height: 70,
        state: BlockStateId(1),
        water: None,
        biome: 3,
    };
    let initial = Column::from_surface(Some(initial_surface));
    Arc::make_mut(&mut lod.plan.nodes).insert(key);
    lod.active.insert(key);
    lod.ready
        .insert(key, Arc::new(TileColumns::filled(&initial)));
    lod.sync_sample(key);

    let chunk = (2, 3);
    let cell = 3 * 16 + 2;
    let ptr_before = Arc::as_ptr(&lod.ready[&key]);

    let two_span_col = Column {
        surface: None,
        spans: vec![
            Span {
                min: 0,
                max: 40,
                state: BlockStateId(1),
                biome: 0,
                light: 240,
            },
            Span {
                min: 60,
                max: 80,
                state: BlockStateId(2),
                biome: 0,
                light: 240,
            },
        ]
        .into(),
    };
    let reduced_two = ReducedColumns::new(Arc::new(std::array::from_fn(|_| two_span_col.clone())));
    let reduced_empty = ReducedColumns::new(Arc::new(std::array::from_fn(|_| Column::default())));

    // Unshared: grow cell from 1 span to 2 spans in place.
    lod.apply_detail(chunk, &reduced_two);
    assert_eq!(Arc::as_ptr(&lod.ready[&key]), ptr_before);
    assert!(
        lod.mesh_samples
            .get(&key)
            .is_some_and(|s| Arc::ptr_eq(s, &lod.ready[&key]))
    );
    assert_eq!(lod.ready[&key].spans(cell), two_span_col.spans.as_slice());
    assert_eq!(lod.ready[&key].surface(cell), None);
    assert_eq!(lod.ready[&key].spans(cell - 1), initial.spans.as_slice());
    assert_eq!(lod.ready[&key].surface(cell - 1), Some(initial_surface));
    assert_eq!(lod.ready[&key].spans(cell + 1), initial.spans.as_slice());
    assert_eq!(lod.ready[&key].surface(cell + 1), Some(initial_surface));

    // Unshared: shrink cell from 2 spans to 0 spans in place.
    lod.apply_detail(chunk, &reduced_empty);
    assert_eq!(Arc::as_ptr(&lod.ready[&key]), ptr_before);
    assert!(lod.ready[&key].spans(cell).is_empty());
    assert_eq!(lod.ready[&key].spans(cell + 1), initial.spans.as_slice());
    assert_eq!(lod.ready[&key].surface(cell + 1), Some(initial_surface));

    // Shared with a mesh snapshot: must copy rather than mutate in place.
    let snapshot = lod.mesh_samples.clone();
    lod.apply_detail(chunk, &reduced_two);
    assert_ne!(Arc::as_ptr(&lod.ready[&key]), ptr_before);
    assert!(snapshot.get(&key).unwrap().spans(cell).is_empty());
    assert_eq!(lod.ready[&key].spans(cell), two_span_col.spans.as_slice());
    assert!(
        lod.mesh_samples
            .get(&key)
            .is_some_and(|s| Arc::ptr_eq(s, &lod.ready[&key]))
    );
}

#[test]
fn sharded_chunks_cow_isolates_snapshots_and_evicts_empty_shards() {
    let mut live: ShardedChunks<Arc<TileColumns>> = ShardedChunks::default();
    let a = Arc::new(TileColumns::from_columns(&[]));
    let b = Arc::new(TileColumns::from_columns(&[]));
    let c = Arc::new(TileColumns::from_columns(&[]));

    // Place keys in distinct 8x8 shards across positive and negative quadrants.
    assert!(live.insert((0, 0), a.clone()).is_none());
    assert!(live.insert((1, 2), a.clone()).is_none());
    assert!(live.insert((-9, -1), b.clone()).is_none());
    assert!(live.insert((16, 16), c.clone()).is_none());
    assert!(live.insert((32, -16), a.clone()).is_none());
    assert_eq!(live.len(), 5);
    assert_eq!(live.shards.len(), 4);

    let snap = live.clone();
    // Removing an absent key in a shared shard must not copy that shard.
    let shard_key = ShardedChunks::<Arc<TileColumns>>::shard_of((32, -16));
    let untouched_ptr = Arc::as_ptr(&live.shards[&shard_key]);
    assert!(live.remove(&(33, -16)).is_none());
    assert_eq!(
        Arc::as_ptr(&live.shards[&shard_key]),
        untouched_ptr,
        "absent remove must not clone shared shard"
    );

    // Overwrite one key, insert in another shard, and empty a third shard.
    assert!(live.insert((0, 0), c.clone()).is_some());
    assert_eq!(live.len(), 5);
    assert!(live.insert((17, 17), b.clone()).is_none());
    assert_eq!(live.len(), 6);
    assert!(live.remove(&(-9, -1)).is_some());
    assert_eq!(live.len(), 5);
    assert!(
        !live
            .shards
            .contains_key(&ShardedChunks::<Arc<TileColumns>>::shard_of((-9, -1))),
        "empty shard must be removed"
    );

    // Snapshot remains completely isolated; untouched shards still share Arcs.
    assert_eq!(snap.len(), 5);
    assert!(Arc::ptr_eq(&snap[&(0, 0)], &a));
    assert!(Arc::ptr_eq(&live[&(0, 0)], &c));
    assert!(snap.contains_key(&(-9, -1)));
    assert!(!live.contains_key(&(-9, -1)));
    assert!(!snap.contains_key(&(17, 17)));
    assert!(Arc::ptr_eq(&live[&(17, 17)], &b));
    assert!(Arc::ptr_eq(
        &snap.shards[&shard_key],
        &live.shards[&shard_key],
    ));
}

#[test]
fn dispatch_meshes_shares_arc_snapshots_and_retries_on_lock_contention() {
    let mut lod = Lod::scheduler_for_test();
    let k0 = ORIGIN;
    let k1 = TileKey {
        x: 1,
        z: 0,
        level: 0,
    };
    let parent = TileKey {
        x: 0,
        z: 0,
        level: 1,
    };
    Arc::make_mut(&mut lod.plan.nodes).extend([parent, k0, k1]);
    Arc::make_mut(&mut lod.plan.split).insert(parent);
    lod.cover(Some([(5, 5), (2, -1)].into_iter().collect()));
    assert!(
        lod.cutout_pending
            .as_ref()
            .is_some_and(|pending| Arc::ptr_eq(pending, &lod.covered)),
        "the pending cutout should share the covered snapshot"
    );

    let visited_tile = TileColumns::empty();
    let visited_reduced = Arc::new(ReducedColumns::from_tile(visited_tile.clone()));
    lod.saved.insert((3, 4), visited_tile.clone());
    lod.reduced.insert((3, 4), visited_reduced.clone());

    for key in [k0, k1] {
        lod.active.insert(key);
        lod.ready.insert(key, TileColumns::empty());
        lod.sync_sample(key);
        lod.mark_mesh(key);
    }

    // Contended lock: dispatch returns without blocking or dropping dirty tiles.
    {
        let shared = Arc::clone(&lod.shared);
        let _busy = shared.mesh_jobs.lock().unwrap();
        lod.dispatch_meshes([0, 0]);
        assert_eq!(lod.dirty.len(), 2);
        assert_eq!(lod.outstanding_meshes, 0);
        assert!(lod.mesh_cancel.is_empty());
    }

    // Uncontended: jobs are pushed with O(1) Arc-shared snapshot maps/sets.
    lod.dispatch_meshes([0, 0]);
    assert!(lod.dirty.is_empty());
    assert_eq!(lod.outstanding_meshes, 2);
    assert_eq!(lod.mesh_cancel.len(), 2);

    let queued: Vec<_> = {
        let mut heap = lod.shared.mesh_jobs.lock().unwrap();
        std::iter::from_fn(|| heap.pop()).collect()
    };
    assert_eq!(queued.len(), 2);
    let job = &queued[0].job;
    assert!(Arc::ptr_eq(&job.snapshot.nodes, &lod.plan.nodes));
    assert!(Arc::ptr_eq(&job.snapshot.split, &lod.plan.split));
    assert!(Arc::ptr_eq(&job.covered, &lod.covered));
    assert!(Arc::ptr_eq(
        job.snapshot.saved.get(&(3, 4)).unwrap(),
        &visited_tile
    ));
    assert!(Arc::ptr_eq(
        job.snapshot.reduced.get(&(3, 4)).unwrap(),
        &visited_reduced
    ));

    // Subsequent live mutations must not affect the in-flight job's snapshot.
    lod.saved.remove(&(3, 4));
    let mut full = lod.full.clone();
    full.insert((9, 9));
    lod.cover(Some(full));
    assert!(job.snapshot.saved.contains_key(&(3, 4)));
    assert!(!job.covered.contains(&(9, 9)));
    assert!(lod.covered.contains(&(9, 9)));

    // Cutout publishing unwraps or clones cleanly to the exact FxHashSet.
    lod.cutout_waiting.clear();
    lod.publish_cutout_if_ready();
    assert_eq!(lod.take_cutout(), Some((*lod.covered).clone()));
}

#[test]
fn request_detail_defers_without_blocking_when_jobs_lock_is_busy() {
    let mut lod = Lod::scheduler_for_test();
    let key = TileKey {
        x: 2,
        z: 3,
        level: 0,
    };
    lod.active.insert(key);
    let old_at = std::time::Instant::now() - std::time::Duration::from_secs(1);
    lod.detail_request_at = old_at;

    // While the worker holds `shared.jobs`, `request_detail` must not block,
    // must not wedge `detail_request_pending`, and must not reset the 250 ms timer.
    {
        let shared = Arc::clone(&lod.shared);
        let _busy = shared.jobs.lock().unwrap();
        lod.request_detail([0, 0]);
        assert!(!lod.detail_request_pending);
        assert_eq!(lod.detail_request_at, old_at);
    }

    // Next frame once free: immediately enqueues `Job::RequestDetail`.
    lod.request_detail([0, 0]);
    assert!(lod.detail_request_pending);
    assert!(lod.detail_request_at > old_at);
    let queued = lod.shared.jobs.lock().unwrap().pop_front();
    assert!(matches!(queued, Some(Job::RequestDetail { chunks, .. }) if chunks == vec![(2, 3)]));
}

#[test]
fn tile_overlaps_covered_matches_linear_scan_across_levels_and_bounds() {
    let naive = |key: TileKey, covered: &FxHashSet<(i32, i32)>| {
        let [ox, _, oz] = key.origin();
        let size = key.size();
        covered.iter().any(|&(cx, cz)| {
            let x = cx * 16;
            let z = cz * 16;
            x < ox + size && x + 16 > ox && z < oz + size && z + 16 > oz
        })
    };
    let bounds_of = |covered: &FxHashSet<(i32, i32)>| {
        covered.iter().fold(None::<[i32; 4]>, |bounds, &(x, z)| {
            Some(match bounds {
                None => [x * 16, z * 16, (x + 1) * 16, (z + 1) * 16],
                Some([x0, z0, x1, z1]) => [
                    x0.min(x * 16),
                    z0.min(z * 16),
                    x1.max((x + 1) * 16),
                    z1.max((z + 1) * 16),
                ],
            })
        })
    };
    let cases: Vec<FxHashSet<(i32, i32)>> = vec![
        FxHashSet::default(),
        [(-1, -1)].into_iter().collect(),
        [(-5, 3), (4, -2)].into_iter().collect(),
        (-3..=3)
            .flat_map(|x| (-3..=3).map(move |z| (x, z)))
            .filter(|(x, z)| ((x + z) & 1) == 0)
            .collect(),
        [(-20, -20), (20, 20)].into_iter().collect(),
    ];
    for covered in cases {
        let bounds = bounds_of(&covered);
        for level in 0..=5u8 {
            for x in -8..=8 {
                for z in -8..=8 {
                    let key = TileKey { x, z, level };
                    let expected = naive(key, &covered);
                    assert_eq!(
                        tile_overlaps_covered(key, &covered, bounds),
                        expected,
                        "bounds mismatch for {key:?}"
                    );
                    assert_eq!(
                        tile_overlaps_covered(key, &covered, None),
                        expected,
                        "no-bounds mismatch for {key:?}"
                    );
                }
            }
        }
    }
}

#[test]
fn lod_worker_sort_and_pack_matches_full_sort_solid_without_meshlets() {
    use crate::mesher::{OPAQUE_LAYER, QuadLook, TerrainVertex};
    let quad = |positions: [[f32; 3]; 4], layer: u16, color: u32| {
        positions.map(|pos| TerrainVertex::tiled(pos, [0.0, 0.0], layer, color, 0xF0F0))
    };
    let build = || {
        let mut solid = Vec::new();
        solid.extend(quad(
            [
                [0.0, 64.0, 0.0],
                [0.0, 64.0, 16.0],
                [16.0, 64.0, 16.0],
                [16.0, 64.0, 0.0],
            ],
            OPAQUE_LAYER | 2,
            0xFF22_8833,
        ));
        solid.extend(quad(
            [
                [16.0, 48.0, 0.0],
                [16.0, 64.0, 0.0],
                [16.0, 64.0, 16.0],
                [16.0, 48.0, 16.0],
            ],
            OPAQUE_LAYER | 5,
            0xFF77_6655,
        ));
        solid.extend(quad(
            [
                [0.0, 48.0, 16.0],
                [0.0, 64.0, 16.0],
                [16.0, 64.0, 16.0],
                [16.0, 48.0, 16.0],
            ],
            7,
            0xFF44_AA44,
        ));
        let translucent = quad(
            [
                [0.0, 62.0, 0.0],
                [0.0, 62.0, 16.0],
                [16.0, 62.0, 16.0],
                [16.0, 62.0, 0.0],
            ],
            9,
            0x8033_55EE,
        )
        .to_vec();
        SectionMesh {
            solid,
            translucent,
            solid_looks: vec![QuadLook([10, 20]), QuadLook([30, 40]), QuadLook([50, 60])],
            ..Default::default()
        }
    };

    let mut reference = build();
    reference.sort_solid();
    packed::lay_out(&mut reference);

    let mut fast = build();
    fast.sort_solid_for_lod();
    packed::lay_out(&mut fast);

    assert_eq!(
        bytemuck::cast_slice::<TerrainVertex, u32>(&fast.solid),
        bytemuck::cast_slice::<TerrainVertex, u32>(&reference.solid),
    );
    assert_eq!(
        bytemuck::cast_slice::<TerrainVertex, u32>(&fast.translucent),
        bytemuck::cast_slice::<TerrainVertex, u32>(&reference.translucent),
    );
    assert_eq!(fast.sides, reference.sides);
    assert_eq!(fast.bounds, reference.bounds);
    assert_eq!(fast.packed, reference.packed);
    assert_eq!(fast.packed_far, reference.packed_far);
    assert_eq!(fast.solid_looks, reference.solid_looks);
    assert!(fast.meshlets.is_empty());
    assert_eq!(fast.meshlets.capacity(), 0);
}

fn reference_summarize(chunk: &Chunk, kinds: &[u8]) -> [Column; 256] {
    let water = water_source(kinds);
    std::array::from_fn(|i| {
        Column::from_chunk(chunk, kinds, water, (i & 15) as i32, (i >> 4) as i32)
    })
}

fn assert_summarize_matches_reference(chunk: &Chunk, kinds: &[u8], label: &str) {
    let actual = summarize(chunk, kinds);
    let expected = reference_summarize(chunk, kinds);
    for col in 0..256 {
        assert_eq!(
            actual[col],
            expected[col],
            "{label}: mismatch at column ({}, {})",
            col & 15,
            col >> 4
        );
    }
}

#[test]
fn summarize_matches_column_from_chunk_across_chunk_shapes() {
    use crate::chunk::{BIOME_STRATEGY, ColumnLayout, Light, block_strategy};
    use horizon_core::paletted::PalettedContainer;

    // 0: air, 1: non-kept grass/cave_air, 2: stone, 3: deepslate,
    // 4: water, 5: kelp (watery), 6: seagrass (watery),
    // 7: glowstone (emit 15), 8: lava (fluid + emit 15),
    // 9: magma (emit 3), 10: non-kept torch (emit 14).
    let kinds = [
        AIR,
        0,
        KEPT,
        KEPT,
        KEPT | FLUID,
        KEPT | FLUID | WATERY,
        KEPT | FLUID | WATERY,
        KEPT | (15 << 4),
        KEPT | FLUID | (15 << 4),
        KEPT | (3 << 4),
        14 << 4,
    ];

    let sky_light = |block: u8, salt: usize| {
        let arr: [u8; 4096] =
            std::array::from_fn(|i| ((((i * 7 + salt) & 15) as u8) << 4) | (block & 15));
        let light = Light::from_slice(&arr);
        assert!(matches!(light, Light::Sky(..)));
        light
    };
    let block_light = |sky: u8, salt: usize| {
        let arr: [u8; 4096] =
            std::array::from_fn(|i| ((sky & 15) << 4) | (((i * 11 + salt) & 15) as u8));
        let light = Light::from_slice(&arr);
        assert!(matches!(light, Light::Block(..)));
        light
    };
    let full_light = |salt: usize| {
        let arr: [u8; 4096] = std::array::from_fn(|i| {
            ((((i * 5 + salt) & 15) as u8) << 4) | (((i * 13 + (i >> 4) + salt) & 15) as u8)
        });
        let light = Light::from_slice(&arr);
        assert!(matches!(light, Light::Full(_)));
        light
    };

    // 1. Empty zero-section chunk & all-air chunk.
    let mut zero_sections = Chunk::empty(0, 0);
    zero_sections.sections.clear();
    assert_summarize_matches_reference(&zero_sections, &kinds, "zero sections");
    assert_summarize_matches_reference(&Chunk::empty(0, 0), &kinds, "all-air chunk");

    // 2. Multi-section chunk exercising every fast path & boundary transition:
    //    - sy 0: uniform stone, Light::Uniform(0x00) at bottom boundary (below = 0x00)
    //    - sy 1: uniform glowstone (emit 15), Light::Uniform(0x00), next to Light::Uniform(0x07)
    //    - sy 2: uniform deepslate, Light::Uniform(0x07), mixed biomes (4 quart-Y bands)
    //    - sy 3: uncompacted uniform stone (List palette with stale air) + Light::Sky
    //    - sy 4: uniform stone + Light::Uniform(0x23) between Light::Sky and Light::Block
    //    - sy 5: subterranean cave + emitting blocks + Light::Block (border/corner 7-neighbor)
    //    - sy 6: ocean section of water + kelp + seagrass ONLY (all_same -> uniform kept!)
    //    - sy 7: uncompacted uniform air (List palette with stale stone) + Light::Full
    //    - sy 8: non-kept multi-block palette (air + grass + torch) + Light::Full
    //    - sy 9: bridge over water + mixed surface + out-of-range block IDs + Light::Full
    //    - sy 10: Palette::Global (>256 distinct states) + Light::Uniform(0x92)
    //    - sy 11: Palette::Global (>256 distinct states) + Light::Full
    //    - sy 12: uncompacted uniform Palette::Global + Light::Uniform(0x41)
    //    - sy 13: uniform stone at top of chunk (above = 0xF0!) with Light::Uniform(0x00)
    let layout = ColumnLayout::new(-64, 14 * 16).unwrap();
    let mut sections = Vec::with_capacity(14);

    // sy 0
    sections.push(Section {
        blocks: PalettedContainer::new(block_strategy(), 2),
        biomes: PalettedContainer::new(BIOME_STRATEGY, 1),
        light: Light::Uniform(0x00),
    });
    // sy 1: uniform glowstone (emission 15 masks neighbor block light 7)
    sections.push(Section {
        blocks: PalettedContainer::new(block_strategy(), 7),
        biomes: PalettedContainer::new(BIOME_STRATEGY, 2),
        light: Light::Uniform(0x00),
    });
    // sy 2: uniform deepslate with 4 quart-Y biomes and non-uniform above boundary
    let mixed_biomes = PalettedContainer::from_values(
        BIOME_STRATEGY,
        &std::array::from_fn::<u32, 64, _>(|i| {
            ((i >> 4) * 3 + (i & 3) + ((i >> 2) & 3) * 2) as u32
        }),
    );
    sections.push(Section {
        blocks: PalettedContainer::new(block_strategy(), 3),
        biomes: mixed_biomes.clone(),
        light: Light::Uniform(0x07),
    });
    // sy 3: uncompacted uniform stone (bits > 0, stale air) + Light::Sky
    let mut uncompacted_stone = PalettedContainer::new(block_strategy(), 2);
    uncompacted_stone.set(0, 0);
    uncompacted_stone.set(0, 2);
    assert!(uncompacted_stone.bits() > 0 && uncompacted_stone.uniform() == Some(2));
    let mut uncompacted_biome = PalettedContainer::new(BIOME_STRATEGY, 5);
    uncompacted_biome.set(0, 9);
    uncompacted_biome.set(0, 5);
    assert!(uncompacted_biome.bits() > 0 && uncompacted_biome.uniform() == Some(5));
    sections.push(Section {
        blocks: uncompacted_stone,
        biomes: uncompacted_biome,
        light: sky_light(2, 3),
    });
    // sy 4: uniform stone + Light::Uniform(0x23) between Sky below and Block above
    sections.push(Section {
        blocks: PalettedContainer::new(block_strategy(), 2),
        biomes: PalettedContainer::new(BIOME_STRATEGY, 4),
        light: Light::Uniform(0x23),
    });
    // sy 5: subterranean caves + magma/lava/glowstone + borders/corners + Light::Block
    let cave_blocks: [u32; 4096] = std::array::from_fn(|i| {
        let x = i & 15;
        let z = (i >> 4) & 15;
        let y = i >> 8;
        if x == 0 || x == 15 || z == 0 || z == 15 {
            if (x + y + z).is_multiple_of(3) { 2 } else { 0 }
        } else if y == 0 || y == 15 {
            if (x + z).is_multiple_of(2) { 9 } else { 8 }
        } else if (x * 3 + y * 5 + z * 7).is_multiple_of(4) {
            7
        } else {
            0
        }
    });
    sections.push(Section {
        blocks: Section::from_blocks(&cave_blocks),
        biomes: mixed_biomes.clone(),
        light: block_light(4, 5),
    });
    // sy 6: ocean section of ONLY water + kelp + seagrass (collapses to uniform water!)
    let ocean_blocks: [u32; 4096] = std::array::from_fn(|i| match i % 3 {
        0 => 4,
        1 => 5,
        _ => 6,
    });
    sections.push(Section {
        blocks: Section::from_blocks(&ocean_blocks),
        biomes: mixed_biomes.clone(),
        light: sky_light(0, 6),
    });
    // sy 7: uncompacted uniform air (stale stone in list palette) + Light::Full
    let mut uncompacted_air = PalettedContainer::new(block_strategy(), 0);
    uncompacted_air.set(0, 2);
    uncompacted_air.set(0, 0);
    assert!(uncompacted_air.bits() > 0 && uncompacted_air.uniform() == Some(0));
    sections.push(Section {
        blocks: uncompacted_air,
        biomes: PalettedContainer::new(BIOME_STRATEGY, 6),
        light: full_light(7),
    });
    // sy 8: non-kept multi-block list palette (air + grass + torch)
    let nonkept_blocks: [u32; 4096] = std::array::from_fn(|i| match i % 3 {
        0 => 0,
        1 => 1,
        _ => 10,
    });
    sections.push(Section {
        blocks: Section::from_blocks(&nonkept_blocks),
        biomes: PalettedContainer::new(BIOME_STRATEGY, 7),
        light: full_light(8),
    });
    // sy 9: bridge over water + kelp + out-of-range block states (>= kinds.len())
    let surface_blocks: [u32; 4096] = std::array::from_fn(|i| {
        let x = i & 15;
        let z = (i >> 4) & 15;
        let y = i >> 8;
        if y < 6 {
            if x < 8 { 4 } else { 5 }
        } else if y == 10 && (4..12).contains(&x) && (4..12).contains(&z) {
            2
        } else if y == 12 && x == 0 && z == 15 {
            999
        } else {
            0
        }
    });
    sections.push(Section {
        blocks: Section::from_blocks(&surface_blocks),
        biomes: mixed_biomes.clone(),
        light: full_light(9),
    });
    // sy 10: Palette::Global (>256 distinct states) + Light::Uniform(0x92)
    let mut global_a = PalettedContainer::new(block_strategy(), 0);
    for i in 0..4096usize {
        let state = if i < 300 {
            i as u32
        } else {
            (i % (kinds.len() + 3)) as u32
        };
        global_a.set(i, state);
    }
    assert!(global_a.is_global());
    sections.push(Section {
        blocks: global_a,
        biomes: mixed_biomes.clone(),
        light: Light::Uniform(0x92),
    });
    // sy 11: Palette::Global + Light::Full
    let mut global_b = PalettedContainer::new(block_strategy(), 0);
    for i in 0..4096usize {
        let state = if i < 280 {
            (i + 5) as u32
        } else {
            ((i * 3) % (kinds.len() + 2)) as u32
        };
        global_b.set(i, state);
    }
    assert!(global_b.is_global());
    sections.push(Section {
        blocks: global_b,
        biomes: mixed_biomes,
        light: full_light(11),
    });
    // sy 12: uncompacted uniform Palette::Global (all entries overwritten to stone)
    let mut global_uniform = PalettedContainer::new(block_strategy(), 0);
    for i in 0..280u32 {
        global_uniform.set(i as usize, i);
    }
    assert!(global_uniform.is_global());
    for i in 0..4096usize {
        global_uniform.set(i, 2);
    }
    assert!(global_uniform.is_global() && global_uniform.uniform() == Some(2));
    sections.push(Section {
        blocks: global_uniform,
        biomes: PalettedContainer::new(BIOME_STRATEGY, 11),
        light: Light::Uniform(0x41),
    });
    // sy 13: top section uniform stone with Light::Uniform(0x00) -> above = 0xF0 lights dy = 15
    sections.push(Section {
        blocks: PalettedContainer::new(block_strategy(), 2),
        biomes: PalettedContainer::new(BIOME_STRATEGY, 12),
        light: Light::Uniform(0x00),
    });

    let chunk = Chunk::from_sections(0, 0, layout, &mut sections);
    assert_summarize_matches_reference(&chunk, &kinds, "all fast paths and boundaries");

    // 3. Fluid-only chunk (water + lava stacked, no solid below) with different kinds tables.
    let fluid_layout = ColumnLayout::new(0, 32).unwrap();
    let mut fluid_sections =
        vec![
            Section {
                blocks: Section::from_blocks(&std::array::from_fn(|i| {
                    let y = i >> 8;
                    if y < 6 {
                        8
                    } else if y < 12 {
                        5
                    } else {
                        4
                    }
                })),
                biomes: PalettedContainer::from_values(
                    BIOME_STRATEGY,
                    &std::array::from_fn::<u32, 64, _>(|i| (i + 10) as u32),
                ),
                light: sky_light(3, 13),
            },
            Section {
                blocks: Section::from_blocks(&std::array::from_fn(|i| {
                    if (i >> 8) < 5 { 4 } else { 0 }
                })),
                biomes: PalettedContainer::from_values(
                    BIOME_STRATEGY,
                    &std::array::from_fn::<u32, 64, _>(|i| (i + 80) as u32),
                ),
                light: Light::Uniform(0xF5),
            },
        ];
    let fluid_chunk = Chunk::from_sections(0, 0, fluid_layout, &mut fluid_sections);
    assert_summarize_matches_reference(&fluid_chunk, &kinds, "fluid-only standard kinds");

    // Weird kinds: state 0 is KEPT, no water_source (lava has emission), AIR at index 3.
    let weird_kinds = [
        KEPT | (5 << 4),
        KEPT | FLUID | WATERY,
        KEPT | FLUID | (15 << 4),
        AIR,
        0,
    ];
    assert_eq!(water_source(&weird_kinds), None);
    assert_summarize_matches_reference(&fluid_chunk, &weird_kinds, "state 0 kept, no water");

    // No AIR bit at all in kinds table: the fluid-only surface falls back to state 0.
    let mut no_air_kinds = kinds;
    no_air_kinds[0] = 0;
    assert_summarize_matches_reference(&fluid_chunk, &no_air_kinds, "fluid-only no AIR bit");
    let surface = summarize(&fluid_chunk, &no_air_kinds)[0].surface;
    assert_eq!(
        surface.map(|s| (s.height, s.state, s.water)),
        Some((0, BlockStateId(0), Some((21, BlockStateId(4))))),
        "a fluid-only column keeps its water surface without an AIR state"
    );

    // Empty kinds table.
    assert_summarize_matches_reference(&chunk, &[], "empty kinds table");

    // 4. Custom layouts: extreme single-section (-2032, 16) where sy == 0 AND sy == last,
    //    plus extended Overworld (-128, 448).
    let single_layout = ColumnLayout::new(-2032, 16).unwrap();
    let mut single_sections = vec![Section {
        blocks: PalettedContainer::new(block_strategy(), 2),
        biomes: PalettedContainer::new(BIOME_STRATEGY, 17),
        light: Light::Uniform(0xF5),
    }];
    let single_chunk = Chunk::from_sections(0, 0, single_layout, &mut single_sections);
    assert_summarize_matches_reference(&single_chunk, &kinds, "single section -2032/16");

    let tall_layout = ColumnLayout::new(-128, 448).unwrap();
    let mut tall_chunk = Chunk::with_layout(0, 0, tall_layout);
    for x in 0..16 {
        for z in 0..16 {
            tall_chunk.set(x, -128, z, 3);
            tall_chunk.set(x, 0, z, 4);
            tall_chunk.set(x, 319, z, 7);
        }
    }
    assert_summarize_matches_reference(&tall_chunk, &kinds, "tall layout -128/448");
}

#[test]
fn summarize_randomized_differential_fuzz() {
    use crate::chunk::{BIOME_STRATEGY, ColumnLayout, Light, block_strategy};
    use horizon_core::paletted::PalettedContainer;

    let mut seed = 0x9E37_79B9_7F4A_7C15u64;
    let mut next = || {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        seed
    };

    let kinds_tables: [&[u8]; 3] = [
        &[
            AIR,
            0,
            KEPT,
            KEPT,
            KEPT | FLUID,
            KEPT | FLUID | WATERY,
            KEPT | (15 << 4),
            KEPT | FLUID | (15 << 4),
            12 << 4,
        ],
        &[KEPT | (4 << 4), KEPT | FLUID | WATERY, AIR, 0],
        &[0, KEPT | FLUID, KEPT | FLUID | WATERY],
    ];
    let layouts = [
        ColumnLayout::new(-64, 64).unwrap(),
        ColumnLayout::new(0, 80).unwrap(),
        ColumnLayout::new(-128, 48).unwrap(),
    ];

    for (t_idx, &kinds) in kinds_tables.iter().enumerate() {
        let n = kinds.len() as u32;
        for trial in 0..6usize {
            let layout = layouts[(t_idx + trial) % layouts.len()];
            let mut sections = Vec::with_capacity(layout.sections());
            for _ in 0..layout.sections() {
                let blocks = match next() % 7 {
                    0 => PalettedContainer::new(block_strategy(), (next() as u32) % (n + 2)),
                    1 => {
                        let base = (next() as u32) % (n + 1);
                        let stale = (base + 1) % (n + 1);
                        let mut c = PalettedContainer::new(block_strategy(), base);
                        c.set(0, stale);
                        c.set(0, base);
                        c
                    }
                    2 => {
                        // Palette::Global section.
                        let mut c = PalettedContainer::new(block_strategy(), 0);
                        for i in 0..270u32 {
                            c.set(i as usize, i);
                        }
                        for i in 270..4096usize {
                            c.set(i, (next() as u32) % (n + 3));
                        }
                        c
                    }
                    _ => {
                        let vals: [u32; 4096] = std::array::from_fn(|_| (next() as u32) % (n + 2));
                        Section::from_blocks(&vals)
                    }
                };
                let biomes = match next() % 4 {
                    0 => PalettedContainer::new(BIOME_STRATEGY, (next() as u32) % 32),
                    1 => {
                        let b = (next() as u32) % 32;
                        let mut c = PalettedContainer::new(BIOME_STRATEGY, b);
                        c.set(0, (b + 1) % 32);
                        c.set(0, b);
                        c
                    }
                    2 => {
                        let vals: [u32; 64] = std::array::from_fn(|_| (next() as u32) % 6);
                        PalettedContainer::from_values(BIOME_STRATEGY, &vals)
                    }
                    _ => {
                        // >8 distinct biomes -> Palette::Global for biomes.
                        let vals: [u32; 64] = std::array::from_fn(|i| (i as u32) % 16);
                        PalettedContainer::from_values(BIOME_STRATEGY, &vals)
                    }
                };
                let light = match next() % 4 {
                    0 => Light::Uniform((next() & 0xFF) as u8),
                    1 => {
                        let blk = (next() & 15) as u8;
                        let arr: [u8; 4096] =
                            std::array::from_fn(|_| (((next() & 15) as u8) << 4) | blk);
                        Light::from_slice(&arr)
                    }
                    2 => {
                        let sky = ((next() & 15) as u8) << 4;
                        let arr: [u8; 4096] = std::array::from_fn(|_| sky | ((next() & 15) as u8));
                        Light::from_slice(&arr)
                    }
                    _ => {
                        let arr: [u8; 4096] = std::array::from_fn(|_| (next() & 0xFF) as u8);
                        Light::from_slice(&arr)
                    }
                };
                sections.push(Section {
                    blocks,
                    biomes,
                    light,
                });
            }
            let chunk = Chunk::from_sections(0, 0, layout, &mut sections);
            assert_summarize_matches_reference(
                &chunk,
                kinds,
                &format!("fuzz table={t_idx} trial={trial}"),
            );
        }
    }
}

/// A far-terrain worker collecting its heap on a wait timeout drops the queue
/// lock first, so `Lod::observe` on the render thread does not wait on the
/// collection, and re-checks the queue after collecting (#19332).
#[test]
fn worker_wait_collects_outside_the_job_queue_locks() {
    let lod = Lod::scheduler_for_test();
    let shared = &lod.shared;
    let poll = std::time::Duration::from_millis(1);
    let key = TileKey {
        x: 3,
        z: -4,
        level: 0,
    };

    let mut mesh_releases = 0;
    shared.mesh_held.store(true, Ordering::Relaxed);
    let got_mesh = take_mesh_job(shared, poll, || {
        mesh_releases += 1;
        if mesh_releases == 1 {
            assert!(
                shared.mesh_jobs.try_lock().is_ok(),
                "mesh_jobs must be unlocked while release runs during mesh_held"
            );
            shared.mesh_held.store(false, Ordering::Relaxed);
        } else {
            let mut queue = shared
                .mesh_jobs
                .try_lock()
                .expect("mesh_jobs must be unlocked while release runs on idle wait");
            queue.push(MeshQueued {
                priority: 0,
                order: 0,
                job: MeshJob {
                    key,
                    version: 7,
                    snapshot: Arc::new(lod.snapshot()),
                    finer: Vec::new(),
                    covered: Arc::default(),
                    bounds: None,
                    canceled: Arc::new(AtomicBool::new(false)),
                },
            });
        }
        true
    })
    .expect("re-checking mesh_jobs after release finds the queued job");
    assert_eq!((got_mesh.key, got_mesh.version, mesh_releases), (key, 7, 2));

    let sample = take_sample_job(shared, poll, || {
        let mut queue = shared
            .jobs
            .try_lock()
            .expect("jobs must be unlocked while a sampler collects");
        queue.push_back(Job::Sample(key));
        true
    });
    assert!(matches!(sample, Some(SampleJob::Tile(tile)) if tile == key));

    let observed = take_worker_job(shared, true, poll, || {
        let mut queue = shared
            .jobs
            .try_lock()
            .expect("jobs must be unlocked while the coordinator collects");
        queue.push_back(Job::Observe((5, -6)));
        true
    });
    assert!(matches!(observed, Ok(Some(Job::Observe((5, -6))))));
}

/// A sampler rests once, after the whole poll without a job.
#[test]
fn a_sampler_rests_once_when_its_thread_stays_idle() {
    struct Rests(usize);
    impl LodSampler for Rests {
        fn sample(&mut self, _x: i32, _z: i32) -> Option<Surface> {
            None
        }
        fn rest(&mut self) {
            self.0 += 1;
        }
    }
    let mut sampler = Rests(0);
    let now = std::time::Instant::now();
    let mut idle = Some(now);
    rest_when_idle(&mut idle, &mut sampler);
    assert_eq!((sampler.0, idle), (0, Some(now)), "a job may come yet");

    idle = Some(now.checked_sub(horizon_threads::RELEASE_POLL).unwrap());
    rest_when_idle(&mut idle, &mut sampler);
    rest_when_idle(&mut idle, &mut sampler);
    assert_eq!((sampler.0, idle), (1, None));
}

/// Gaps, a span at the lowest height there is, empty columns, and more looks than a run can
/// number come back as they were, also after one cell is replaced.
#[test]
fn packed_tiles_give_their_spans_back() {
    let span = |min, max, state| Span {
        min,
        max,
        state: BlockStateId(state),
        biome: (state % 3) as u16,
        light: 240,
    };
    let few = |i: usize| match i % 4 {
        0 => Vec::new(),
        1 => vec![span(i16::MIN, -64, 1), span(-64, i as i16, 2)],
        2 => vec![span(-64, -60, 1), span(-50, -40, 1), span(-40, 70, 3)],
        _ => (0..40).map(|n| span(n * 4, n * 4 + 3, n as u32)).collect(),
    };
    let many = |i: usize| {
        let state = |n| (i * 300 + n) as u32;
        (0..300)
            .map(|n| span(n as i16, n as i16 + 1, state(n)))
            .collect()
    };
    let cells: [&dyn Fn(usize) -> Vec<Span>; 2] = [&few, &many];
    for cell in cells {
        let mut tile = TileColumns::from_cells(256, |i| (cell(i).into_iter(), None));
        assert!((0..256).all(|i| tile.spans(i) == cell(i)));
        for (at, new) in [(0, 3), (255, 1), (7, 4), (255, 7)] {
            let new = many(new);
            let other = TileColumns::from_cells(1, |_| (new.iter().copied(), None));
            let before: Vec<_> = (0..256).map(|i| tile.spans(i)).collect();
            tile.patch_cell_no_surface(at, other.cell(0));
            assert!((0..256).all(|i| tile.spans(i) == if i == at { &new } else { &before[i] }[..]));
            // Numbered in another order, and the same tile.
            let fresh = TileColumns::from_cells(256, |i| (tile.cell(i), None));
            assert!(tile == fresh);
        }
    }
}

/// A cell edited over and over, each time to a look its tile never had, does not fill the tile
/// with looks that are gone.
#[test]
fn a_tile_edited_often_drops_the_looks_it_lost() {
    let cell = |state| {
        std::iter::once(Span {
            min: 0,
            max: 64,
            state: BlockStateId(state),
            biome: 0,
            light: 240,
        })
    };
    let mut tile = TileColumns::from_cells(256, |_| (cell(0), None));
    let fresh = tile.heap_bytes();
    for state in 1..5000 {
        let new = TileColumns::from_cells(1, |_| (cell(state), None));
        tile.patch_cell_no_surface(9, new.cell(0));
        assert!(tile.spans(9) == new.spans(0) && tile.spans(8)[0].state == BlockStateId(0));
    }
    assert!(tile.heap_bytes() < fresh + 16 * 1024);
}
