use super::*;

#[test]
fn static_cache_matches_uncached_resolve_and_bypasses_dynamic_items() {
    let dir = tempfile::tempdir().unwrap();
    let r = build_static_cache_pack(dir.path(), "test:item/a", false, false);
    drop(dir);

    for item in ["test:widget", "test:composite", "test:morph"] {
        assert!(r.is_static_item(item), "{item} should be classified static");
        let plain = crate::items::ItemStack::new(item, 1);
        for display in DisplayContext::ALL {
            let uncached = r.resolve(&StackView::new(item, 1), display, None, None, 42, &NoEnv);
            let cached = r
                .resolve_static_stack(&plain, display)
                .expect("plain static stack hits cache");
            assert_states_bit_equal(&cached.state, &uncached, &format!("{item} {display:?}"));
            assert_eq!(cached.bounding_box, uncached.bounding_box());

            // Batched reader returns the exact same cached entry.
            let mut reader = r.static_cache_for(display).expect("no CIT");
            let batched = reader.get(item).expect("batched hit");
            assert_states_bit_equal(
                &batched.state,
                &uncached,
                &format!("batched {item} {display:?}"),
            );
            assert_eq!(batched.bounding_box, uncached.bounding_box());
        }
    }

    // Truly dynamic or env-dependent item definitions must never hit the static cache.
    for dynamic in [
        "minecraft:air",
        "test:compass",
        "test:clock",
        "test:bow",
        "test:potion",
        "test:bundle",
        "test:grass",
        "test:named_select",
        "test:nonexistent",
    ] {
        assert!(!r.is_static_item(dynamic), "{dynamic} must not be static");
        let stack = crate::items::ItemStack::new(dynamic, 1);
        assert!(
            r.resolve_static_stack(&stack, DisplayContext::Ground)
                .is_none()
        );
        let mut reader = r.static_cache_for(DisplayContext::Ground).unwrap();
        assert!(reader.get(dynamic).is_none());
    }

    // Plain-item `is_static_item` / `StaticDisplayCache::get` still exclude items with
    // prototype foil or component-driven models (those go through `resolve_static_stack`).
    for component_driven in [
        "test:foil_apple",
        "test:trimmed",
        "test:dyed",
        "test:cmd",
        "test:breakable",
    ] {
        assert!(
            !r.is_static_item(component_driven),
            "{component_driven} is not a plain-static item"
        );
        let mut reader = r.static_cache_for(DisplayContext::Ground).unwrap();
        assert!(reader.get(component_driven).is_none());
    }

    // Zero-count stacks must always bypass cache.
    let empty = crate::items::ItemStack::new("test:widget", 0);
    assert!(
        r.resolve_static_stack(&empty, DisplayContext::Ground)
            .is_none()
    );

    // `resolve_with_rule_into` reuses the scratch Vec capacity and produces identical output.
    let mut scratch = Vec::with_capacity(8);
    let cap_before = scratch.capacity();
    let reused = r.resolve_with_rule_into(
        &StackView::new("test:composite", 1),
        DisplayContext::Gui,
        None,
        None,
        0,
        &NoEnv,
        None,
        scratch,
    );
    let expected = r.resolve(
        &StackView::new("test:composite", 1),
        DisplayContext::Gui,
        None,
        None,
        0,
        &NoEnv,
    );
    assert_states_bit_equal(&reused, &expected, "resolve_with_rule_into");
    scratch = reused.layers;
    assert!(scratch.capacity() >= cap_before);
    assert!(
        r.dynamic_cache
            .iter()
            .all(|cache| cache.read().unwrap().is_empty()),
        "static items must bypass the dynamic resolved-state cache"
    );
}
#[test]
fn static_cache_invalidates_on_resource_pack_reload_and_cit() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();

    let v1 = build_static_cache_pack(root, "test:item/a", false, false);
    let v1_widget = v1
        .resolve_static("test:widget", DisplayContext::Ground)
        .expect("v1 widget static");
    assert_eq!(v1_widget.state.layers[0].particle, "test:item/a");
    assert!(v1.is_static_item("test:morph"));

    // Resource pack reload: swap `test:widget` model A -> B and turn `test:morph` dynamic.
    let v2 = build_static_cache_pack(root, "test:item/b", true, false);
    assert!(v2.generation() > v1.generation());
    let v2_widget = v2
        .resolve_static("test:widget", DisplayContext::Ground)
        .expect("v2 widget static");
    let v2_uncached = v2.resolve(
        &StackView::new("test:widget", 1),
        DisplayContext::Ground,
        None,
        None,
        0,
        &NoEnv,
    );
    assert_states_bit_equal(&v2_widget.state, &v2_uncached, "reloaded widget");
    assert_eq!(v2_widget.state.layers[0].particle, "test:item/b");
    assert!(!v2.is_static_item("test:morph"));
    assert!(
        v2.resolve_static("test:morph", DisplayContext::Ground)
            .is_none()
    );

    // Pack with CIT rules disables the static cache completely.
    let cit_pack = build_static_cache_pack(root, "test:item/a", false, true);
    drop(dir);
    assert!(cit_pack.cit.is_some());
    assert!(
        cit_pack
            .resolve_static("test:widget", DisplayContext::Ground)
            .is_none()
    );
    assert!(cit_pack.static_cache_for(DisplayContext::Ground).is_none());
}

#[test]
fn static_cache_concurrent_cold_and_warm_reads_are_consistent() {
    let dir = tempfile::tempdir().unwrap();
    let renderer = Arc::new(build_static_cache_pack(
        dir.path(),
        "test:item/a",
        false,
        false,
    ));
    drop(dir);

    let handles: Vec<_> = (0..8)
        .map(|t| {
            let r = Arc::clone(&renderer);
            std::thread::spawn(move || {
                let display = DisplayContext::ALL[t % DisplayContext::COUNT];
                let direct = r.resolve_static("test:composite", display).unwrap();
                let mut batch = r.static_cache_for(display).unwrap();
                let via_batch = batch.get("test:composite").unwrap();
                let uncached = r.resolve(
                    &StackView::new("test:composite", 1),
                    display,
                    None,
                    None,
                    t as i32,
                    &NoEnv,
                );
                assert_states_bit_equal(&direct.state, &uncached, "concurrent direct");
                assert_states_bit_equal(&via_batch.state, &uncached, "concurrent batch");
                (display, direct)
            })
        })
        .collect();
    let results: Vec<_> = handles.into_iter().map(|h| h.join().unwrap()).collect();
    for (display, cached) in &results {
        let again = renderer.resolve_static("test:composite", *display).unwrap();
        assert!(
            Arc::ptr_eq(cached, &again),
            "concurrent cache lookups share the same Arc for {display:?}"
        );
    }
}

#[test]
fn static_cache_cold_lookup_while_batch_guard_live_falls_back_without_deadlock() {
    let dir = tempfile::tempdir().unwrap();
    let r = build_static_cache_pack(dir.path(), "test:item/a", false, false);

    let display = DisplayContext::Ground;
    let expected_widget = r.resolve(
        &StackView::new("test:widget", 1),
        display,
        None,
        None,
        0,
        &NoEnv,
    );
    let expected_composite = r.resolve(
        &StackView::new("test:composite", 1),
        display,
        None,
        None,
        0,
        &NoEnv,
    );
    let expected_morph = r.resolve(
        &StackView::new("test:morph", 1),
        display,
        None,
        None,
        0,
        &NoEnv,
    );

    // Hold a live batch read guard for `display` on the current thread while both lookup paths
    // perform cold misses for that same display.
    let mut live_guard = r.static_cache_for(display).expect("no CIT");

    // 1. Direct public `resolve_static` (and `resolve_static_stack`) cold miss while
    //    `live_guard` is held on the same thread must fall back to the built item immediately.
    let direct_busy = r
        .resolve_static("test:widget", display)
        .expect("busy direct cold lookup falls back to built item");
    assert_states_bit_equal(&direct_busy.state, &expected_widget, "busy direct widget");
    assert_eq!(direct_busy.bounding_box, expected_widget.bounding_box());

    let stack_busy = r
        .resolve_static_stack(&crate::items::ItemStack::new("test:widget", 1), display)
        .expect("busy stack cold lookup falls back to built item");
    assert_states_bit_equal(&stack_busy.state, &expected_widget, "busy stack widget");
    assert_eq!(stack_busy.bounding_box, expected_widget.bounding_box());

    // 2. A second `StaticDisplayCache` batch guard on the same thread hitting a cold item must
    //    also fall back to the built item without blocking on `live_guard`, and `live_guard`
    //    itself hitting a cold item while `other_guard` is live must likewise not deadlock.
    let mut other_guard = r.static_cache_for(display).expect("second batch guard");
    {
        let batch_busy = other_guard
            .get("test:composite")
            .expect("busy batch cold lookup falls back to built item");
        assert_states_bit_equal(
            &batch_busy.state,
            &expected_composite,
            "busy batch composite",
        );
        assert_eq!(batch_busy.bounding_box, expected_composite.bounding_box());
    }
    {
        let live_busy = live_guard
            .get("test:morph")
            .expect("live batch cold lookup with sibling guard falls back to built item");
        assert_states_bit_equal(&live_busy.state, &expected_morph, "busy live morph");
        assert_eq!(live_busy.bounding_box, expected_morph.bounding_box());
    }
    drop(other_guard);
    drop(live_guard);

    // 3. Once the live batch guards are dropped, subsequent lookups populate the cache and
    //    return the shared `Arc` across both lookup paths.
    let cached_widget = r
        .resolve_static("test:widget", display)
        .expect("widget populates cache once guards drop");
    let cached_widget_again = r
        .resolve_static("test:widget", display)
        .expect("widget hits populated cache");
    assert!(
        !Arc::ptr_eq(&direct_busy, &cached_widget),
        "busy cold lookup did not populate cache while read guard was live"
    );
    assert!(
        Arc::ptr_eq(&cached_widget, &cached_widget_again),
        "subsequent direct lookups share the populated cache Arc"
    );
    assert_states_bit_equal(
        &cached_widget.state,
        &expected_widget,
        "populated direct widget",
    );

    let mut fresh_batch = r.static_cache_for(display).expect("fresh batch guard");
    let batch_composite_ptr = {
        let batch_composite = fresh_batch
            .get("test:composite")
            .expect("composite populates cache via batch guard");
        assert_states_bit_equal(
            &batch_composite.state,
            &expected_composite,
            "populated batch composite",
        );
        std::ptr::from_ref(batch_composite)
    };
    let direct_composite = r
        .resolve_static("test:composite", display)
        .expect("direct lookup hits entry populated by batch guard");
    assert!(
        std::ptr::eq(batch_composite_ptr, Arc::as_ptr(&direct_composite)),
        "batch guard and direct lookup share the exact cached Arc"
    );
    let direct_composite_again = r
        .resolve_static("test:composite", display)
        .expect("second direct lookup hits cache");
    assert!(
        Arc::ptr_eq(&direct_composite, &direct_composite_again),
        "repeated direct lookups share the exact cached Arc"
    );
    let batch_widget = fresh_batch
        .get("test:widget")
        .expect("batch lookup hits widget populated by direct lookup");
    assert!(
        std::ptr::eq(
            std::ptr::from_ref(batch_widget),
            Arc::as_ptr(&cached_widget)
        ),
        "batch lookup shares the exact cached widget Arc"
    );
    drop(fresh_batch);

    // 4. Holding a write lock on the display slot must also cause both lookup paths (and
    //    opening a batch guard) to fall back to the built item without deadlocking, and the
    //    batch guard must acquire the read lock once the writer drops.
    let write_guard = r.static_cache[display.index()].write().unwrap();
    let write_busy_cold = r
        .resolve_static("test:morph", display)
        .expect("write-busy cold direct lookup falls back");
    assert_states_bit_equal(&write_busy_cold.state, &expected_morph, "write-busy morph");
    let write_busy_warm = r
        .resolve_static("test:widget", display)
        .expect("write-busy warm direct lookup falls back");
    assert_states_bit_equal(
        &write_busy_warm.state,
        &expected_widget,
        "write-busy widget",
    );
    let mut write_busy_batch = r.static_cache_for(display).expect("no CIT");
    {
        let batch_write_busy = write_busy_batch
            .get("test:morph")
            .expect("write-busy batch lookup falls back");
        assert_states_bit_equal(
            &batch_write_busy.state,
            &expected_morph,
            "write-busy batch morph",
        );
    }
    drop(write_guard);
    let recovered_widget = write_busy_batch
        .get("test:widget")
        .expect("batch guard re-acquires read lock after writer drops");
    assert!(
        std::ptr::eq(
            std::ptr::from_ref(recovered_widget),
            Arc::as_ptr(&cached_widget)
        ),
        "recovered batch guard hits shared cached Arc"
    );
}

#[test]
fn cluster_poses_stack_matches_cluster_poses_with_depth_bit_for_bit() {
    let pose = Mat4::from_translation(Vec3::new(1.25, -0.5, 3.75)) * Mat4::from_rotation_y(1.2);
    for depth in [0.03125f32, 0.0625, 0.0626, 0.25, 0.5] {
        for seed in [0i64, 187, 42_424] {
            for amount in 0..=MAX_CLUSTER_COPIES as u32 {
                let expected = cluster_poses_with_depth(pose, amount, seed, depth);
                let (buf, len) = cluster_poses_stack(pose, amount, seed, depth);
                assert_eq!(
                    len,
                    expected.len(),
                    "depth={depth} seed={seed} amount={amount}"
                );
                for (i, (a, e)) in buf[..len].iter().zip(&expected).enumerate() {
                    assert_eq!(
                        a.to_cols_array().map(f32::to_bits),
                        e.to_cols_array().map(f32::to_bits),
                        "depth={depth} seed={seed} amount={amount} copy={i}"
                    );
                }
            }
        }
    }
}

#[test]
fn submit_skinned_and_poses_reflect_in_place_sprite_rect_mutation() {
    use crate::gfx::entity_skin::{SkinFrame, expand};
    use crate::mobs::skin::{Skin, SkinModels};
    let dir = tempfile::tempdir().unwrap();
    let r = build_static_cache_pack(dir.path(), "test:item/a", false, false);

    let mut sprites = HashMap::from([
        (
            "test:item/a".to_owned(),
            Rect {
                u0: 0.0,
                v0: 0.0,
                u1: 0.25,
                v1: 0.25,
                w: 16,
                h: 16,
            },
        ),
        (
            "test:item/b".to_owned(),
            Rect {
                u0: 0.25,
                v0: 0.25,
                u1: 0.5,
                v1: 0.5,
                w: 16,
                h: 16,
            },
        ),
    ]);
    let map_addr = std::ptr::from_ref(&sprites) as usize;
    let map_len = sprites.len();

    let base_pose = Mat4::from_translation(Vec3::new(0.5, 1.25, -2.0)) * Mat4::from_rotation_y(0.9);
    let (pose_buf, pose_len) = cluster_poses_stack(base_pose, 5, 187, 0.25);
    let poses = &pose_buf[..pose_len];
    let lights = Some(crate::block_entity_render::diffuse_lights(false));
    let sink_args = (0x00F0_00F0, lights, 0);
    let mut models = SkinModels::default();
    let mut frame = SkinFrame::default();

    let check_item = |item: &str,
                      sprites: &HashMap<String, Rect>,
                      expected_rects: &[[f32; 4]],
                      models: &mut SkinModels,
                      frame: &mut SkinFrame|
     -> Vec<[f32; 2]> {
        let cached = r.resolve_static(item, DisplayContext::Ground).unwrap();
        let mut cpu_cluster = Vec::new();
        for &pose in poses {
            let mut sink = WorldSink {
                out: &mut cpu_cluster,
                light: 0x00F0_00F0,
                lights,
                glint: None,
                tier: 0,
                core: Default::default(),
            };
            cached.state.submit(&r, sprites, &NoHost, pose, &mut sink);
        }

        // Batched cluster path (`submit_skinned_poses`).
        frame.clear_draws();
        let bounds_poses = {
            let mut skin = Skin::new(models, frame);
            assert!(
                cached
                    .state
                    .submit_skinned_poses(&r, sprites, poses, sink_args, &mut skin)
            );
            skin.bounds
        };
        let frame_ref: &SkinFrame = frame;
        let job_rects: Vec<[f32; 4]> = frame_ref.jobs.iter().map(|j| j.rect).collect();
        assert!(!job_rects.is_empty(), "{item}: expected skinned jobs");
        for (i, rect) in job_rects.iter().enumerate() {
            assert_eq!(
                *rect,
                expected_rects[i % expected_rects.len()],
                "{item}: job {i} rect"
            );
        }
        let gpu_poses = expand(&frame_ref.new_model, frame_ref);
        assert_eq!(gpu_poses.len(), cpu_cluster.len(), "{item} poses len");
        for (i, (g, c)) in gpu_poses.iter().zip(&cpu_cluster).enumerate() {
            assert_eq!(
                bytemuck::bytes_of(g),
                bytemuck::bytes_of(c),
                "{item} poses vert {i}"
            );
        }

        // Exercise the reader used by frames and dropped stacks. A
        // culled first draw can lose its slot to another tinted layer.
        frame.clear_draws();
        let bounds_instances = {
            use crate::gfx::entity_skin::expand_outline;
            let mut skin = Skin::new(models, frame);
            let mut plan = cached.state.skin_plan(&r, sprites, &mut skin).unwrap();
            let start = skin.frame.mark();
            plan.emit_instances(&poses[..1], sink_args, &mut skin);
            let mut discarded = skin.frame.parts[0];
            discarded.normal[0] = f32::from_bits(discarded.normal[0].to_bits() ^ 1);
            skin.frame.truncate(start);
            skin.frame.parts.push(discarded);
            skin.bounds = None;
            plan.emit_instances(poses, sink_args, &mut skin);
            if plan.layers.len() == 1 && plan.runs.len() == 1 {
                assert_eq!(skin.frame.parts.len(), 2);
                assert!(skin.frame.jobs.iter().all(|job| job.part == 1));
            }
            skin.frame.outline_since(0, 0xFFFEDCBA);
            let body = expand(&skin.frame.new_model, skin.frame);
            let outline = expand_outline(&skin.frame.new_model, skin.frame);
            assert_eq!(body.len(), cpu_cluster.len());
            assert_eq!(outline.len(), body.len());
            for ((posed, edge), cpu) in body.iter().zip(&outline).zip(&cpu_cluster) {
                assert_eq!(bytemuck::bytes_of(posed), bytemuck::bytes_of(cpu));
                assert_eq!(edge.pos, posed.pos);
                assert_eq!(edge.color, 0xFFFEDCBA);
                assert_eq!(edge.normal, [0; 4]);
            }
            skin.bounds
        };
        assert_eq!(bounds_instances, bounds_poses);

        // Single-pose path (`submit_skinned`) across every pose in the cluster.
        frame.clear_draws();
        let bounds_single = {
            let mut skin = Skin::new(models, frame);
            for &pose in poses {
                assert!(
                    cached
                        .state
                        .submit_skinned(&r, sprites, pose, sink_args, &mut skin)
                );
            }
            skin.bounds
        };
        assert_eq!(bounds_poses, bounds_single, "{item}: bounds match");
        let frame_ref: &SkinFrame = frame;
        let gpu_single = expand(&frame_ref.new_model, frame_ref);
        assert_eq!(gpu_single.len(), cpu_cluster.len(), "{item} single len");
        for (i, (g, c)) in gpu_single.iter().zip(&cpu_cluster).enumerate() {
            assert_eq!(
                bytemuck::bytes_of(g),
                bytemuck::bytes_of(c),
                "{item} single vert {i}"
            );
        }
        gpu_poses.iter().map(|v| v.uv).collect()
    };

    let widget_uvs_before = check_item(
        "test:widget",
        &sprites,
        &[[0.0, 0.0, 0.25, 0.25]],
        &mut models,
        &mut frame,
    );
    let composite_uvs_before = check_item(
        "test:composite",
        &sprites,
        &[[0.0, 0.0, 0.25, 0.25], [0.25, 0.25, 0.5, 0.5]],
        &mut models,
        &mut frame,
    );

    // Mutate both sprite rects IN PLACE inside the same HashMap (identical address and len).
    *sprites.get_mut("test:item/a").unwrap() = Rect {
        u0: 0.5,
        v0: 0.125,
        u1: 0.75,
        v1: 0.375,
        w: 16,
        h: 16,
    };
    *sprites.get_mut("test:item/b").unwrap() = Rect {
        u0: 0.75,
        v0: 0.625,
        u1: 1.0,
        v1: 0.875,
        w: 16,
        h: 16,
    };
    assert_eq!(std::ptr::from_ref(&sprites) as usize, map_addr);
    assert_eq!(sprites.len(), map_len);

    let widget_uvs_after = check_item(
        "test:widget",
        &sprites,
        &[[0.5, 0.125, 0.75, 0.375]],
        &mut models,
        &mut frame,
    );
    let composite_uvs_after = check_item(
        "test:composite",
        &sprites,
        &[[0.5, 0.125, 0.75, 0.375], [0.75, 0.625, 1.0, 0.875]],
        &mut models,
        &mut frame,
    );
    assert_ne!(widget_uvs_before, widget_uvs_after);
    assert_ne!(composite_uvs_before, composite_uvs_after);

    // Replacing a sprite with `MISSING_SPRITE` fallback and mutating it in place also stays live.
    sprites.remove("test:item/a");
    sprites.insert(
        crate::hud::MISSING_SPRITE.to_owned(),
        Rect {
            u0: 0.1,
            v0: 0.2,
            u1: 0.3,
            v1: 0.4,
            w: 16,
            h: 16,
        },
    );
    let missing_uvs_before = check_item(
        "test:widget",
        &sprites,
        &[[0.1, 0.2, 0.3, 0.4]],
        &mut models,
        &mut frame,
    );
    *sprites.get_mut(crate::hud::MISSING_SPRITE).unwrap() = Rect {
        u0: 0.6,
        v0: 0.7,
        u1: 0.8,
        v1: 0.9,
        w: 16,
        h: 16,
    };
    let missing_uvs_after = check_item(
        "test:widget",
        &sprites,
        &[[0.6, 0.7, 0.8, 0.9]],
        &mut models,
        &mut frame,
    );
    assert_ne!(missing_uvs_before, missing_uvs_after);
}

#[test]
fn public_api_layer_render_particle_and_stored_item_fields_preserved() {
    use crate::mobs::skin::{ItemRun, StoredItem};
    let baked = Arc::new(BakedItemModel {
        quads: Vec::new(),
        uses_block_light: false,
        particle: horizon_assets::model::Material {
            sprite: "test:item/a".to_owned(),
            force_translucent: false,
        },
        transforms: Default::default(),
    });
    let layer = LayerRender {
        geometry: LayerGeometry::Quads(baked),
        tints: Vec::new(),
        nested: false,
        foil: FoilType::None,
        matrix: Mat4::IDENTITY,
        particle: String::from("test:item/a"),
        uses_block_light: false,
        extents: Arc::new(Vec::new()),
    };
    let particle_ref: &String = &layer.particle;
    assert_eq!(particle_ref.as_str(), "test:item/a");
    let particle_owned: String = layer.particle;
    assert_eq!(particle_owned, "test:item/a");

    let stored = StoredItem {
        runs: vec![ItemRun {
            first: 0,
            count: 4,
            quad: 0,
            tint_index: -1,
        }],
        bounds: (Vec3::ZERO, Vec3::ONE),
    };
    let StoredItem { runs, bounds } = stored;
    assert_eq!(runs.len(), 1);
    assert_eq!(bounds, (Vec3::ZERO, Vec3::ONE));
}

#[test]
fn dynamic_model_cache_reuses_unchanged_state_and_updates_on_model_change() {
    let dir = tempfile::tempdir().unwrap();
    let mut r = build_static_cache_pack(dir.path(), "test:item/a", false, false);
    r.set_cache_capacity(2);
    let stack = StackView::new("test:bow", 1);
    let geometry = |state: &ItemRenderState| match &state.layers[0].geometry {
        LayerGeometry::Quads(model) => Arc::as_ptr(model),
        _ => panic!("bow model has quads"),
    };
    let mut owner = OwnerState::default();
    let first = r.resolve(
        &stack,
        DisplayContext::Ground,
        Some(&owner),
        None,
        7,
        &NoEnv,
    );

    // Evict the baked model while `first` keeps its allocation alive. A later hit must come
    // from the resolved-state cache, not from baked_entry_with sharing the same Arc.
    let epoch_before = r.baked_epoch();
    for i in 0..3 {
        let _ = r.bake(&format!("test:churn_model_{i}"));
    }
    assert!(
        r.baked_epoch() > epoch_before,
        "test setup must evict the baked model"
    );

    let scratch = Vec::with_capacity(8);
    let cap_before = scratch.capacity();
    let hit = r.resolve_with_rule_into(
        &stack,
        DisplayContext::Ground,
        Some(&owner),
        None,
        7,
        &NoEnv,
        None,
        scratch,
    );
    assert!(
        hit.layers.capacity() >= cap_before,
        "a dynamic-cache hit must preserve the caller's layers allocation"
    );
    assert_states_bit_equal(&first, &hit, "dynamic cache hit after baked eviction");

    owner.using_this_item = true;
    let changed = r.resolve(
        &stack,
        DisplayContext::Ground,
        Some(&owner),
        None,
        7,
        &NoEnv,
    );
    assert_ne!(
        geometry(&first),
        geometry(&changed),
        "changing the selected dynamic model must replace the cached state"
    );
    owner.using_this_item = false;
    let back = r.resolve(
        &stack,
        DisplayContext::Ground,
        Some(&owner),
        None,
        7,
        &NoEnv,
    );
    assert_eq!(
        geometry(&first),
        geometry(&back),
        "the previous dynamic state is reused"
    );
}
