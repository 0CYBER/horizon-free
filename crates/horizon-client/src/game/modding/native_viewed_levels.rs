//! A client mod's reads of the levels the server opened for viewing (arismoko/horizon#3981, gap 10), as Immersive
//! Portals' `ClientWorldLoader.getWorld(dim)` hands out the far `ClientLevel`: on a client,
//! `host.level(dim)` also names each level the server keeps open on `horizon:levels`, and
//! `block_state`, `clip`, `collision_boxes` and `has_collisions` read its world (`viewed_worlds`),
//! as do the reads built on `level_block_state`: `block`, `block_property` and the both-sided
//! fluid reads (`fluid_shape`, `fluid_height`, `fluid_height_for_camera`,
//! `fluid_can_be_replaced_with`), and the chunk reads (`chunk`, `level_loaded_chunks`,
//! `chunk_sections`, `chunk_heightmap`, `chunk_sections_with_block`) and a mod block entity's
//! handle (`block_entity`, `block_entity_identity`). A read never writes and
//! never loads a column: a column the
//! world does not hold is None. The handle answers None from the server's close of the level,
//! and from a Login, a Respawn or a new configuration phase, which drop every viewed world. A
//! `LevelRef` names a level and the client level's epoch, not one open of the view: a close and
//! a later open within the same epoch make the old handle read again, while a Login, a
//! reconfiguration or a Respawn into another level starts a new epoch, so the old handle stays
//! stale and a mod asks `host.level` again (a same-level Respawn keeps the epoch). Writes,
//! server-only reads, the other reads and the entity reads (until step 9d) refuse it.
use super::Game;
use horizon_client::world::World;
use mod_api::{DimensionKey, LevelRef};

/// Whether `pos` in `world` sees the sky (`BlockAndLightGetter.canSeeSky`): the published sky
/// light is full (15). Always false in dimensions without a sky layer; in skylit dimensions
/// `World::light` gives full sky above the allocated column and where no column is resident.
/// Never loads chunks.
pub(super) fn world_can_see_sky(world: &World, pos: [i32; 3]) -> bool {
    world.shape.sky_light && (world.light(pos[0], pos[1], pos[2]) >> 4) >= 15
}

impl Game<'_> {
    /// On a client, the key of the level `dimension` names: the one it shows, or one the server
    /// opened for viewing while that view is open. None before login.
    pub(super) fn client_level_key(&self, dimension: &str) -> Option<DimensionKey> {
        let remote = self.remote.as_ref().filter(|r| r.logged_in)?;
        if remote.level == dimension {
            return Some(remote.level_key);
        }
        remote.viewed.key_of(dimension)
    }
    /// On a client, the world a handle names now: the player's own, or a viewed level's while
    /// the server keeps it open. None before login, for a stale handle and for any other level.
    pub(super) fn client_view_world(&self, level: LevelRef) -> Option<&World> {
        let remote = self.remote.as_ref().filter(|r| r.logged_in)?;
        if self.native_lifecycle.epoch() != Some(level.epoch()) {
            return None;
        }
        if level.dimension() == remote.level_key {
            return Some(&self.world);
        }
        remote.viewed.world_of(level.dimension())
    }
    /// On a client, the handle the player's own level answers to now (its key and the client
    /// level's epoch): what a world view naming a level is compared with, resolved with the
    /// same rules as `client_view_world`. None before login.
    fn client_own_level(&self) -> Option<LevelRef> {
        let remote = self.remote.as_ref().filter(|r| r.logged_in)?;
        Some(LevelRef::new(
            self.native_lifecycle.epoch()?,
            remote.level_key,
        ))
    }
    /// The frusta of the frame's camera `[fov_degrees, yaw, pitch]` and its world views, which are
    /// asked for here: each view's level handle is resolved once, first, against the player's own.
    pub(in crate::game) fn world_view_frustum(
        &mut self,
        camera: glam::DVec3,
        [fov_degrees, yaw, pitch]: [f32; 3],
        bob: glam::Mat4,
        depth_far: f32,
    ) -> Option<horizon_client::gfx::JoinedFrusta> {
        let own_level = self.client_own_level();
        let renderer = self.renderer.as_mut()?;
        renderer.set_world_view_own_level(own_level);
        Some(renderer.camera_frustum(camera, fov_degrees, yaw, pitch, bob, depth_far))
    }
    /// The world `block_state` and `clip` read: on a server an open level, in place or parked
    /// (`native_level_world`), on a client `client_view_world`.
    pub(super) fn native_level_view_world(&self, level: LevelRef) -> Option<&World> {
        if self.is_logical_server() {
            self.native_level_world(level)
        } else {
            self.client_view_world(level)
        }
    }
}

#[cfg(test)]
mod tests {
    use crate::game::{
        Game,
        api_values::TryIntoApi,
        viewed_worlds::tests::{client, close, column, layered, open, run, spawn},
    };
    use horizon_protocol::packets::play::{self, Clientbound as C};
    use horizon_world::registry::BlockStateId;
    use mod_api::{
        BlockFace, BlockState, BlockUpdateFlags, ClipBlock, ClipError, ClipFluid, ClipOutcome,
        CollisionContext, Host, LevelRef, LevelWriteError,
    };

    const NETHER: &str = "minecraft:the_nether";
    /// The distinguishing block of 9c's fixture: air in the viewed Nether, stone in the
    /// player's own Overworld.
    const POCKET: [i32; 3] = [3, 70, 5];

    fn set(pos: [i32; 3], state: u32) -> C {
        C::BlockUpdate(play::BlockUpdate {
            pos,
            state: state as i32,
        })
    }

    /// A client in the Overworld whose own column (0, 0) is air with stone at `POCKET`, and
    /// which views the Nether (level 1): its column (0, 0) stone below y 80 and air above, with
    /// air at `POCKET`.
    fn viewing(game: &mut Game) -> (LevelRef, LevelRef) {
        game.handle_packet(layered(0, 0, 0)).unwrap();
        game.handle_packet(set(POCKET, 1)).unwrap();
        game.handle_packet(open(1, NETHER)).unwrap();
        game.handle_packet(run(1, &[layered(0, 0, 9), set(POCKET, 0)]))
            .unwrap();
        let own = game.level("minecraft:overworld").unwrap();
        let viewed = game.level(NETHER).unwrap();
        (own, viewed)
    }

    /// The block at `pos` through the handle, as its state id: 0 air, 1 stone.
    fn state(host: &dyn Host, level: LevelRef, pos: [i32; 3]) -> Option<u32> {
        let read = level.block_state(host, pos)?;
        Some(
            [0, 1]
                .into_iter()
                .find(|&id| api(id) == read)
                .expect("air or stone"),
        )
    }

    fn api(id: u32) -> BlockState {
        BlockStateId(id).try_into_api().unwrap()
    }

    /// A client reads the light of the level it shows and of a level it views. Each column's
    /// section is painted with a different packed light (sky in the high nibble, block in the low).
    #[test]
    #[ignore = "daily"]
    fn a_client_reads_the_light_of_the_level_it_shows_and_of_one_it_views() {
        use horizon_client::chunk::Light;
        use mod_api::LightLayer;
        use std::sync::Arc;

        fn paint(world: &mut horizon_client::world::World, y: i32, packed: u8) {
            let chunk = Arc::make_mut(world.chunks.get_mut(&(0, 0)).expect("column"));
            let index = chunk.section_index(y).expect("section");
            Arc::make_mut(&mut chunk.sections[index]).light = Light::Uniform(packed);
        }

        let mut resources = None;
        let mut game = client(&mut resources);
        let (own, viewed) = viewing(&mut game);
        paint(&mut game.world, POCKET[1], 0xC5);
        paint(
            &mut game
                .remote
                .as_mut()
                .unwrap()
                .viewed
                .get_mut(1)
                .unwrap()
                .world,
            POCKET[1],
            0x3A,
        );
        assert_eq!(
            game.level_brightness(own, LightLayer::Sky, POCKET),
            Some(12)
        );
        assert_eq!(
            game.level_brightness(own, LightLayer::Block, POCKET),
            Some(5)
        );
        assert_eq!(
            game.level_brightness(viewed, LightLayer::Sky, POCKET),
            Some(3)
        );
        assert_eq!(
            game.level_brightness(viewed, LightLayer::Block, POCKET),
            Some(10)
        );
        assert_eq!(
            game.level_brightness(own, LightLayer::Sky, [16, POCKET[1], 5]),
            None
        );
    }

    /// A client reads block face support and sky visibility from both `LevelRef` (own and viewed)
    /// and `LevelHost` (its own level) without loading chunks.
    #[test]
    #[ignore = "daily"]
    fn a_client_reads_block_face_sturdy_and_can_see_sky() {
        if std::env::var_os("HORIZON_TEST_RESOURCES").is_none() {
            return;
        }
        use horizon_client::block_entity_anim::{Shulker, ShulkerStatus};
        use horizon_client::chunk::Light;
        use mod_api::{LevelHost as _, SupportType, WorldEpoch};
        use std::sync::Arc;

        fn paint(world: &mut horizon_client::world::World, y: i32, packed: u8) {
            let chunk = Arc::make_mut(world.chunks.get_mut(&(0, 0)).expect("column"));
            let index = chunk.section_index(y).expect("section");
            Arc::make_mut(&mut chunk.sections[index]).light = Light::Uniform(packed);
        }

        let mut resources = None;
        let mut game = client(&mut resources);
        let (own, viewed) = viewing(&mut game);

        // Cached face support: stone at POCKET in own, air at POCKET in viewed, stone at [3, 71, 5] in viewed.
        assert_eq!(
            own.block_face_sturdy(&game, POCKET, BlockFace::Up, SupportType::Full),
            Some(true)
        );
        assert_eq!(
            viewed.block_face_sturdy(&game, POCKET, BlockFace::Up, SupportType::Full),
            Some(false)
        );
        assert_eq!(
            viewed.block_face_sturdy(&game, [3, 71, 5], BlockFace::Up, SupportType::Full),
            Some(true)
        );
        // A deferred client block notice overrides the player's own level state without
        // affecting viewed levels.
        game.client_block_notice
            .set(Some((POCKET, BlockStateId(0))));
        assert_eq!(
            own.block_face_sturdy(&game, POCKET, BlockFace::Up, SupportType::Full),
            Some(false)
        );
        game.client_block_notice
            .set(Some(([3, 71, 5], BlockStateId(1))));
        assert_eq!(
            own.block_face_sturdy(&game, [3, 71, 5], BlockFace::Up, SupportType::Full),
            Some(true)
        );
        game.client_block_notice
            .set(Some(([3, 71, 5], BlockStateId(0))));
        assert_eq!(
            viewed.block_face_sturdy(&game, [3, 71, 5], BlockFace::Up, SupportType::Full),
            Some(true)
        );
        game.client_block_notice.set(None);
        assert_eq!(
            own.block_face_sturdy(&game, [16, POCKET[1], 5], BlockFace::Up, SupportType::Full),
            None
        );
        assert_eq!(
            viewed.block_face_sturdy(&game, [16, POCKET[1], 5], BlockFace::Up, SupportType::Full),
            None
        );
        assert_eq!(
            own.block_face_sturdy(&game, [3, 10000, 5], BlockFace::Up, SupportType::Full),
            None
        );

        // Dynamic face support on a client: shulker box closed vs open.
        let shulker = game
            .pack
            .assets
            .registry
            .default_state("minecraft:shulker_box")
            .unwrap();
        game.world
            .set(POCKET[0], POCKET[1], POCKET[2], shulker)
            .unwrap();
        assert_eq!(
            own.block_face_sturdy(&game, POCKET, BlockFace::Up, SupportType::Full),
            Some(true)
        );
        game.world.shulkers.insert(
            POCKET,
            Shulker {
                status: ShulkerStatus::Opened,
                ..Default::default()
            },
        );
        assert_eq!(
            own.block_face_sturdy(&game, POCKET, BlockFace::Up, SupportType::Full),
            Some(false)
        );
        assert_eq!(
            own.block_face_sturdy(&game, POCKET, BlockFace::Down, SupportType::Full),
            Some(true)
        );

        let block = game
            .remote
            .as_ref()
            .unwrap()
            .builtin
            .get("minecraft:block")
            .unwrap()
            .id("minecraft:shulker_box")
            .unwrap();
        let event = |b1| {
            C::BlockEvent(play::BlockEvent {
                pos: POCKET,
                block,
                b0: 1,
                b1,
            })
        };
        game.handle_packet(run(1, &[set(POCKET, shulker.0), event(1)]))
            .unwrap();
        assert_eq!(
            viewed.block_face_sturdy(&game, POCKET, BlockFace::Up, SupportType::Full),
            Some(false)
        );
        for _ in 0..10 {
            game.remote
                .as_mut()
                .unwrap()
                .viewed
                .tick_shulkers(&game.be_anims);
        }
        game.handle_packet(run(1, &[event(0)])).unwrap();
        for _ in 0..10 {
            game.remote
                .as_mut()
                .unwrap()
                .viewed
                .tick_shulkers(&game.be_anims);
        }
        assert_eq!(
            viewed.block_face_sturdy(&game, POCKET, BlockFace::Up, SupportType::Full),
            Some(true)
        );

        // Sky visibility: full sky (15) in own Overworld vs block light 15 / sky 14, boundaries, and Nether (no sky layer).
        let max_y = game.world.shape.min_y + game.world.shape.height;
        let min_y = game.world.shape.min_y;
        paint(&mut game.world, POCKET[1], 0xF0);
        assert_eq!(own.can_see_sky(&game, POCKET), Some(true));
        paint(&mut game.world, POCKET[1], 0xEF);
        assert_eq!(own.can_see_sky(&game, POCKET), Some(false));
        assert_eq!(own.can_see_sky(&game, [3, max_y, 5]), Some(true));
        assert_eq!(own.can_see_sky(&game, [3, min_y - 1, 5]), Some(false));
        assert_eq!(own.can_see_sky(&game, [16, POCKET[1], 5]), Some(true));

        let viewed_world = &mut game
            .remote
            .as_mut()
            .unwrap()
            .viewed
            .get_mut(1)
            .unwrap()
            .world;
        paint(viewed_world, POCKET[1], 0xFF);
        // The viewed-worlds fixture's `spawn` names dimension type 0 (the Overworld's) for
        // every dimension, so this world carries the Overworld shape; a Nether-typed open
        // sets `sky_light` false through its format shape. Mirror that here: full painted
        // sky light still cannot see the sky in a dimension without a sky layer.
        viewed_world.shape.sky_light = false;
        let viewed_max_y = viewed_world.shape.min_y + viewed_world.shape.height;
        assert_eq!(viewed.can_see_sky(&game, POCKET), Some(false));
        assert_eq!(viewed.can_see_sky(&game, [3, viewed_max_y, 5]), Some(false));
        assert_eq!(viewed.can_see_sky(&game, [16, POCKET[1], 5]), Some(false));

        // Stale handles still return None.
        let stale = LevelRef::new(WorldEpoch::new(own.epoch().get() + 1), own.dimension());
        assert_eq!(
            stale.block_face_sturdy(&game, POCKET, BlockFace::Down, SupportType::Full),
            None
        );
        assert_eq!(stale.can_see_sky(&game, POCKET), None);

        // Client LevelHost matches LevelRef on the player's own level.
        game.with_level(|_, level, _| {
            assert_eq!(
                level.face_sturdy(POCKET, BlockFace::Up, SupportType::Full),
                Some(false)
            );
            assert_eq!(
                level.face_sturdy(POCKET, BlockFace::Down, SupportType::Full),
                Some(true)
            );
            assert_eq!(
                level.face_sturdy([16, POCKET[1], 5], BlockFace::Up, SupportType::Full),
                None
            );
            assert_eq!(level.can_see_sky(POCKET), Some(false));
            assert_eq!(level.can_see_sky([3, max_y, 5]), Some(true));
            assert_eq!(level.can_see_sky([16, POCKET[1], 5]), Some(true));
        });

        // Neither read loaded any chunk.
        assert_eq!(game.world.chunks.len(), 1);
        let viewed_world = &game.remote.as_ref().unwrap().viewed.get(1).unwrap().world;
        assert_eq!(viewed_world.chunks.len(), 1);
    }

    #[test]
    fn world_can_see_sky_respects_sky_layer_and_storage_boundaries() {
        use super::world_can_see_sky;
        use horizon_client::chunk::{Chunk, Light};
        use horizon_client::world::World;
        use horizon_world::registry::BlockStateId;
        use std::sync::Arc;

        fn paint(world: &mut World, y: i32, packed: u8) {
            let chunk = Arc::make_mut(world.chunks.get_mut(&(0, 0)).expect("column"));
            let index = chunk.section_index(y).expect("section");
            Arc::make_mut(&mut chunk.sections[index]).light = Light::Uniform(packed);
        }

        let mut skylit = World::new(BlockStateId(0), 0);
        skylit.shape.sky_light = true;
        skylit.chunks.insert((0, 0), Arc::new(Chunk::empty(0, 0)));
        let max_y = skylit.shape.min_y + skylit.shape.height;
        let min_y = skylit.shape.min_y;
        paint(&mut skylit, 64, 0xF0);
        assert!(world_can_see_sky(&skylit, [0, 64, 0]));
        paint(&mut skylit, 64, 0xEF);
        assert!(
            !world_can_see_sky(&skylit, [0, 64, 0]),
            "block light 15 with sky light 14 does not see sky"
        );
        assert!(
            world_can_see_sky(&skylit, [0, max_y, 0]),
            "above build height in skylit dimension"
        );
        assert!(
            !world_can_see_sky(&skylit, [0, min_y - 1, 0]),
            "below build height"
        );
        assert!(
            world_can_see_sky(&skylit, [16, 64, 0]),
            "unloaded column defaults to full sky in skylit dimension"
        );
        assert_eq!(skylit.chunks.len(), 1, "reading sky never loads chunks");

        let mut no_sky = World::new(BlockStateId(0), 0);
        no_sky.shape.sky_light = false;
        no_sky.chunks.insert((0, 0), Arc::new(Chunk::empty(0, 0)));
        let no_sky_max_y = no_sky.shape.min_y + no_sky.shape.height;
        paint(&mut no_sky, 64, 0xFF);
        assert!(!world_can_see_sky(&no_sky, [0, 64, 0]));
        assert!(!world_can_see_sky(&no_sky, [0, no_sky_max_y, 0]));
        assert!(!world_can_see_sky(&no_sky, [16, 64, 0]));
        assert_eq!(no_sky.chunks.len(), 1, "reading sky never loads chunks");
    }

    /// The viewed level's handle reads the viewed world's block where the player's own level
    /// holds another: air against stone at the same position.
    #[test]
    #[ignore = "daily"]
    fn a_viewed_block_state_differs_from_the_players_own() {
        let mut resources = None;
        let mut game = client(&mut resources);
        let (own, viewed) = viewing(&mut game);
        assert_ne!(own, viewed);
        assert_eq!(state(&game, viewed, POCKET), Some(0));
        assert_eq!(state(&game, own, POCKET), Some(1));
        assert_eq!(state(&game, viewed, [3, 71, 5]), Some(1));
        assert_eq!(state(&game, viewed, [3, 80, 5]), Some(0));
        // `state_is_suffocating`: a constant answer reads on a viewed level, but a shulker
        // box needs its animation state, which a viewed level does not maintain, so it is
        // None there rather than a guessed closed box; the player's own level (no block
        // entity at `POCKET`) counts it closed.
        let stone = api(1);
        let shulker: BlockState = game
            .pack
            .assets
            .registry
            .default_state("minecraft:shulker_box")
            .unwrap()
            .try_into_api()
            .unwrap();
        assert_eq!(
            viewed.state_is_suffocating(&game, stone, POCKET),
            Some(true)
        );
        assert_eq!(viewed.state_is_suffocating(&game, shulker, POCKET), None);
        assert_eq!(own.state_is_suffocating(&game, shulker, POCKET), Some(true));
        // A level the server did not open has no handle.
        assert_eq!(game.level("minecraft:the_end"), None);
    }

    /// The chunk reads see the level a client shows and one it views: the handles and sections
    /// a server mod reads answer from each world's own chunks, and a column neither holds is
    /// None.
    #[test]
    #[ignore = "daily"]
    fn a_client_reads_the_chunks_of_the_level_it_shows_and_one_it_views() {
        let mut resources = None;
        let mut game = client(&mut resources);
        let (own, viewed) = viewing(&mut game);
        let own_chunk = game.chunk(own, [0, 0]).unwrap();
        let viewed_chunk = game.chunk(viewed, [0, 0]).unwrap();
        assert_eq!(game.chunk(own, [1, 0]), None);
        assert_eq!(game.chunk(viewed, [1, 0]), None);
        assert_eq!(
            game.level_loaded_chunks(viewed).unwrap(),
            vec![viewed_chunk]
        );
        let block = |sections: &[mod_api::SectionData], pos: [i32; 3]| -> String {
            let section = sections.iter().find(|s| s.y == pos[1] >> 4).unwrap();
            let index = (((pos[1] & 15) << 8) | ((pos[2] & 15) << 4) | (pos[0] & 15)) as usize;
            section.block_palette[usize::from(section.blocks[index])].clone()
        };
        let own_sections = own_chunk.sections(&game).unwrap();
        let viewed_sections = viewed_chunk.sections(&game).unwrap();
        // The pocket: the player's own level has stone there, the viewed one air; just above it,
        // the other way round.
        assert_eq!(block(&own_sections, POCKET), "minecraft:stone");
        assert_eq!(block(&viewed_sections, POCKET), "minecraft:air");
        let above = [POCKET[0], POCKET[1] + 1, POCKET[2]];
        assert_eq!(block(&own_sections, above), "minecraft:air");
        assert_eq!(block(&viewed_sections, above), "minecraft:stone");
        // The viewed column (0, 0) is stone up to 79, so its motion-blocking height is 80; the
        // player's own column there is all air and reads the build floor.
        assert_eq!(
            game.chunk_heightmap(viewed_chunk, mod_api::Heightmap::MotionBlocking)
                .unwrap()[0],
            80
        );
        assert_eq!(
            game.chunk_heightmap(own_chunk, mod_api::Heightmap::MotionBlocking)
                .unwrap()[0],
            -64
        );
        // Nine stone sections in the viewed column, y -4 to 4; one pocket in the player's own.
        let stone = game
            .block_state_id("minecraft:stone")
            .unwrap()
            .try_into_api()
            .unwrap()
            .block();
        assert_eq!(
            game.chunk_sections_with_block(viewed_chunk, stone).unwrap(),
            (-4..=4).collect::<Vec<i32>>()
        );
        assert_eq!(
            game.chunk_sections_with_block(own_chunk, stone).unwrap(),
            vec![4]
        );
    }

    /// A ray down onto the viewed level's stone hits its top, while the same ray in the
    /// player's own level, all air there, misses.
    #[test]
    #[ignore = "daily"]
    fn clip_hits_the_viewed_block_while_the_players_own_ray_misses() {
        let mut resources = None;
        let mut game = client(&mut resources);
        let (own, viewed) = viewing(&mut game);
        let (from, to) = ([8.5, 90.5, 8.5], [8.5, 75.5, 8.5]);
        for mode in [ClipBlock::Collider, ClipBlock::Outline] {
            let ClipOutcome::Hit(hit) = viewed
                .clip_typed(
                    &game,
                    from,
                    to,
                    mode,
                    ClipFluid::None,
                    CollisionContext::Empty,
                )
                .unwrap()
            else {
                panic!("expected clip hit");
            };
            assert!(!hit.miss);
            assert_eq!(hit.block, [8, 79, 8]);
            assert_eq!(hit.face, BlockFace::Up);
            assert_eq!(hit.location, [8.5, 80.0, 8.5]);
            assert!(!hit.inside && !hit.world_border);
            assert_eq!(
                own.clip_typed(
                    &game,
                    from,
                    to,
                    mode,
                    ClipFluid::None,
                    CollisionContext::Empty
                ),
                Ok(ClipOutcome::Miss)
            );
        }
    }

    /// The viewed level's collision boxes are its own: none in the pocket the player's own
    /// level fills with stone, the stone's box where the player's level is air.
    #[test]
    #[ignore = "daily"]
    fn collision_boxes_read_the_viewed_world() {
        let mut resources = None;
        let mut game = client(&mut resources);
        let (own, viewed) = viewing(&mut game);
        let pocket = [3.0, 70.0, 5.0, 4.0, 71.0, 6.0];
        assert_eq!(viewed.collision_boxes(&game, pocket), Some(vec![]));
        assert_eq!(viewed.has_collisions(&game, pocket), Some(false));
        assert_eq!(own.collision_boxes(&game, pocket), Some(vec![pocket]));
        assert_eq!(own.has_collisions(&game, pocket), Some(true));
        let top = [8.0, 79.0, 8.0, 9.0, 80.0, 9.0];
        assert_eq!(viewed.collision_boxes(&game, top), Some(vec![top]));
        assert_eq!(viewed.has_collisions(&game, top), Some(true));
        assert_eq!(own.collision_boxes(&game, top), Some(vec![]));
        assert_eq!(own.has_collisions(&game, top), Some(false));
    }

    /// A column the viewed world does not hold answers None, and reading it loads nothing.
    #[test]
    #[ignore = "daily"]
    fn a_column_the_viewed_world_does_not_hold_is_none() {
        let mut resources = None;
        let mut game = client(&mut resources);
        let (_, viewed) = viewing(&mut game);
        assert_eq!(state(&game, viewed, [20, 70, 5]), None);
        // Through the air above the stone: a miss inside column 0, Unloaded once into column 1.
        let ray = |to: f64| {
            viewed.clip_typed(
                &game,
                [8.5, 85.5, 8.5],
                [to, 85.5, 8.5],
                ClipBlock::Collider,
                ClipFluid::None,
                CollisionContext::Empty,
            )
        };
        assert_eq!(ray(15.5), Ok(ClipOutcome::Miss));
        assert_eq!(ray(24.5), Ok(ClipOutcome::Unloaded { at: [16, 85, 8] }));
        let inside = [8.0, 85.0, 8.0, 9.0, 86.0, 9.0];
        assert_eq!(viewed.collision_boxes(&game, inside), Some(vec![]));
        let across = [15.0, 85.0, 8.0, 17.0, 86.0, 9.0];
        assert_eq!(viewed.collision_boxes(&game, across), None);
        assert_eq!(viewed.has_collisions(&game, across), None);
        let world = &game.remote.as_ref().unwrap().viewed.get(1).unwrap().world;
        assert_eq!(world.chunks.len(), 1);
    }

    /// Writes, server-only reads and the entity reads refuse a viewed level, which keeps its
    /// block.
    #[test]
    #[ignore = "daily"]
    fn writes_and_entity_reads_refuse_a_viewed_level() {
        let mut resources = None;
        let mut game = client(&mut resources);
        let (_, viewed) = viewing(&mut game);
        assert_eq!(
            viewed.set_block(&mut game, POCKET, api(1), BlockUpdateFlags::CLIENTS),
            Err(LevelWriteError::Unavailable)
        );
        assert_eq!(state(&game, viewed, POCKET), Some(0));
        assert_eq!(viewed.fluid_state(&game, POCKET), None);
        assert_eq!(viewed.entities_in(&game, [0.0; 3], [16.0; 3]), None);
    }

    /// The server's close, and a Respawn, end the handle: it and `host.level` answer None until
    /// the server opens the level again.
    #[test]
    #[ignore = "daily"]
    fn a_close_and_a_respawn_end_the_viewed_handle() {
        let mut resources = None;
        let mut game = client(&mut resources);
        let (_, viewed) = viewing(&mut game);
        game.handle_packet(close(1)).unwrap();
        assert_eq!(game.level(NETHER), None);
        assert_eq!(state(&game, viewed, [3, 71, 5]), None);
        assert_eq!(
            viewed.collision_boxes(&game, [8.0, 79.0, 8.0, 9.0, 80.0, 9.0]),
            None
        );
        game.handle_packet(open(1, NETHER)).unwrap();
        game.handle_packet(run(1, &[column(0, 0)])).unwrap();
        assert_eq!(state(&game, viewed, [3, 71, 5]), Some(1));
        game.handle_packet(C::Respawn(play::Respawn {
            spawn: spawn("minecraft:overworld"),
            keep: 0,
        }))
        .unwrap();
        assert_eq!(game.level(NETHER), None);
        assert_eq!(state(&game, viewed, [3, 71, 5]), None);
        let ray = viewed.clip_typed(
            &game,
            [8.5, 90.5, 8.5],
            [8.5, 75.5, 8.5],
            ClipBlock::Collider,
            ClipFluid::None,
            CollisionContext::Empty,
        );
        assert_eq!(ray, Err(ClipError::StaleLevel));
        // The same-level Respawn retains the epoch, but not the previous world's blocks.
        game.handle_packet(open(1, NETHER)).unwrap();
        game.handle_packet(run(1, &[layered(0, 0, 0)])).unwrap();
        assert_eq!(state(&game, viewed, [3, 71, 5]), Some(0));

        game.handle_packet(C::Respawn(play::Respawn {
            spawn: spawn("minecraft:the_end"),
            keep: 0,
        }))
        .unwrap();
        game.handle_packet(open(1, NETHER)).unwrap();
        game.handle_packet(run(1, &[column(0, 0)])).unwrap();
        assert_eq!(state(&game, viewed, [3, 71, 5]), None);
        let reopened = game.level(NETHER).unwrap();
        assert_eq!(state(&game, reopened, [3, 71, 5]), Some(1));
    }

    /// `level_block_shape` on a client: the boxes of a block with no collision too, in the
    /// shown level and a viewed one, and None for a level of another world.
    #[test]
    #[ignore = "daily"]
    fn a_client_reads_a_blocks_shapes_in_the_levels_it_shows() {
        use crate::game::api_values::TryIntoApi;
        use mod_api::{BlockShapeKind, WorldEpoch};

        if std::env::var_os("HORIZON_TEST_RESOURCES").is_none() {
            return;
        }
        let mut resources = None;
        let mut game = client(&mut resources);
        let (own, viewed) = viewing(&mut game);
        let lever = game
            .pack
            .assets
            .registry
            .default_state("minecraft:lever")
            .unwrap();
        let lever: BlockState = lever.try_into_api().unwrap();
        for level in [own, viewed] {
            let boxes = |kind| level.block_shape(&game, lever, POCKET, kind);
            assert_eq!(boxes(BlockShapeKind::Collision), Some(Vec::new()));
            let outline = boxes(BlockShapeKind::Outline).expect("an outline");
            let [[x0, y0, z0, x1, y1, z1]] = outline[..] else {
                panic!("one box: {outline:?}");
            };
            assert!((x1 - x0) * (y1 - y0) * (z1 - z0) < 0.5, "{outline:?}");
        }
        // A viewed level's open lid grows its box's outline, as its collision shape.
        let box_state = game
            .pack
            .assets
            .registry
            .default_state("minecraft:shulker_box")
            .unwrap();
        let viewed_level = game.remote.as_mut().unwrap().viewed.get_mut(1).unwrap();
        viewed_level.world.shulkers.insert(
            POCKET,
            horizon_client::block_entity_anim::Shulker {
                progress: 1.0,
                ..Default::default()
            },
        );
        // A ghost in the shown level leaves the viewed lid alone.
        assert!(game.world.set_ghost(POCKET, box_state, |_| 0));
        game.world.set_ghost_targeting(POCKET, true);
        let box_state: BlockState = box_state.try_into_api().unwrap();
        let top = viewed
            .block_shape(&game, box_state, POCKET, BlockShapeKind::Outline)
            .expect("an outline");
        assert_eq!(top, [[0.0, 0.0, 0.0, 1.0, 1.5, 1.0]]);
        let stale = LevelRef::new(WorldEpoch::new(own.epoch().get() + 1), own.dimension());
        let kind = BlockShapeKind::Outline;
        assert_eq!(stale.block_shape(&game, lever, POCKET, kind), None);
    }
}
