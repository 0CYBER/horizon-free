//! `draw.living` (daily, with the game's resources): a mob posed by a mod under a block entity's
//! draw and at a place in the world. Both hooks' contexts draw the same geometry; a pose turns
//! and walks it, light and scale are the caller's, and a refused call leaves the draw as it was.
use super::{
    Game,
    host::draw::{GameBlockEntityDrawContext, GameWorldDrawContext},
    native_block_entity_draw::BlockEntityDraw,
};
use glam::{DVec3, Mat4, Vec3};
use horizon_client::{
    block_entity_render::diffuse_lights, mesher::Vertex, world_geometry::WorldGeometry,
};
use mod_api::{
    BlockEntityDrawContext, Compound, EntityRef, GuiEntity, GuiEntityError, LightCoords,
    LivingDrawError, LivingPose, Tag, WORLD_LIVING_LIMIT, WorldDrawContext, WorldLiving,
};

const LIGHT: u32 = 0x3050;

fn frame(pose: Mat4) -> BlockEntityDraw {
    BlockEntityDraw::posed(
        0.5,
        100,
        LIGHT,
        [5, 70, -3],
        pose,
        diffuse_lights(false),
        Vec::new(),
    )
}

/// What a block entity's hook draws of `entity` under `pose`.
pub(super) fn under(
    game: &Game<'_>,
    at: Mat4,
    entity: &GuiEntity,
    pose: Option<LivingPose>,
) -> Vec<Vertex> {
    let mut draw = frame(at);
    GameBlockEntityDrawContext::new(game, &mut draw)
        .draw_living(entity, pose)
        .unwrap();
    draw.into_vertices()
}

fn view(camera: DVec3) -> WorldGeometry {
    let mut draw = WorldGeometry::default();
    draw.reset(camera.to_array(), Mat4::IDENTITY, [0.0, 0.0]);
    draw
}

fn bounds(vertices: &[Vertex]) -> (Vec3, Vec3) {
    vertices
        .iter()
        .map(|v| Vec3::from_array(v.pos))
        .fold((Vec3::INFINITY, Vec3::NEG_INFINITY), |(lo, hi), p| {
            (lo.min(p), hi.max(p))
        })
}

/// The farthest any vertex of `a` is from its twin in `b`.
fn apart(a: &[Vertex], b: &[Vertex]) -> f32 {
    assert_eq!(a.len(), b.len());
    a.iter()
        .zip(b)
        .map(|(a, b)| Vec3::from_array(a.pos).distance(Vec3::from_array(b.pos)))
        .fold(0.0, f32::max)
}

fn holding() -> GuiEntity {
    let mut sword = Compound::new();
    sword.insert("id".into(), Tag::String("minecraft:iron_sword".into()));
    sword.insert("count".into(), Tag::Int(1));
    let mut equipment = Compound::new();
    equipment.insert("mainhand".into(), Tag::Compound(sword));
    let mut data = Compound::new();
    data.insert("equipment".into(), Tag::Compound(equipment));
    GuiEntity::with_data("minecraft:zombie", data)
}

#[test]
#[ignore = "daily"]
fn a_mod_poses_a_mob_in_a_block_entitys_draw_and_in_the_world() {
    super::native_entity_refs::tests::with_client_game(|game| {
        let zombie = GuiEntity::kind("minecraft:zombie");
        let still = LivingPose::facing(0.0);
        let stood = under(game, Mat4::IDENTITY, &zombie, Some(still));

        // It stands on the origin at its own size, lit by the frame.
        let (lo, hi) = bounds(&stood);
        assert!(lo.y.abs() < 0.01 && (1.8..2.1).contains(&hi.y), "{lo} {hi}");
        assert!(stood.iter().all(|v| v.light == LIGHT));
        // An entity with no pose of its own is one standing still.
        assert_eq!(
            apart(&stood, &under(game, Mat4::IDENTITY, &zombie, None)),
            0.0
        );

        // Half a turn of the body and head is half a turn of the geometry.
        let turned = under(
            game,
            Mat4::from_rotation_y(std::f32::consts::PI),
            &zombie,
            Some(LivingPose::facing(180.0)),
        );
        assert!(apart(&stood, &turned) < 1e-3);
        // The head, the walk and the age each move some of it, and leave the next draw alone.
        for pose in [
            still.looking(60.0, 0.0),
            still.looking(0.0, 40.0),
            still.walking(3.0, 1.0),
            still.aged(30.5),
        ] {
            let moved = under(game, Mat4::IDENTITY, &zombie, Some(pose));
            assert!(apart(&stood, &moved) > 0.02, "{pose:?} moved nothing");
        }
        assert_eq!(
            apart(&stood, &under(game, Mat4::IDENTITY, &zombie, Some(still))),
            0.0
        );
        // What it holds is drawn too.
        let armed = under(game, Mat4::IDENTITY, &holding(), Some(still));
        assert!(armed.len() > stood.len(), "the sword is missing");
        // The sword is lit by the way it faces in the world, whatever turned it there: its colour
        // is its own, and its normal turns with it.
        let quarter = Mat4::from_rotation_y(std::f32::consts::FRAC_PI_2);
        let aside = under(game, quarter, &holding(), Some(still));
        let sword = |vertices: &[Vertex]| vertices[stood.len()..].to_vec();
        for (a, b) in sword(&armed).iter().zip(&sword(&aside)) {
            assert_eq!(a.color, b.color);
            assert!(a.normal[3].unsigned_abs() >= 126, "the shader lights it");
            let [x, y, z, w] = a.normal.map(i32::from);
            let turned = b.normal.map(i32::from);
            let near = (turned[0] - z).abs() + (turned[1] - y).abs() + (turned[2] + x).abs();
            assert!(near <= 3 && turned[3] == w, "{:?} {:?}", a.normal, b.normal);
        }
        // Inside the draw of an entity whose equipment a mod hid and whose model it tinted.
        let mut hidden = mod_api::EquipmentRender::new();
        for slot in mod_api::EquipmentRenderSlot::ALL {
            hidden.hide(slot, mod_api::EquipmentRenderPart::Base);
        }
        let _hidden = horizon_client::mobs::render::EquipmentScope::enter(hidden);
        let _tint = horizon_client::mobs::render::ModelTintScope::enter(0x80FF_0000);
        let inside = under(game, Mat4::IDENTITY, &holding(), Some(still));
        assert_eq!(inside.len(), armed.len());
        assert!(inside.iter().zip(&armed).all(|(a, b)| a.color == b.color));

        // The world hook draws the same mob, moved, scaled and lit.
        let camera = DVec3::new(8_000_000.0, 70.0, -4_000_000.0);
        let origin = (camera + DVec3::new(2.0, 1.0, 3.0)).to_array();
        let pose = still.looking(30.0, -10.0).walking(1.5, 0.5).aged(12.25);
        let light = LightCoords::new(3, 15).unwrap();
        let mut world = view(camera);
        let placement = WorldLiving::new(origin).posed(pose).scaled(0.5).lit(light);
        GameWorldDrawContext::new(game, &mut world)
            .draw_living(&zombie, &placement)
            .unwrap();
        let want = under(
            game,
            Mat4::from_translation(Vec3::new(2.0, 1.0, 3.0)) * Mat4::from_scale(Vec3::splat(0.5)),
            &zombie,
            Some(pose),
        );
        let mut entities = Vec::new();
        game.commit_model_instances(&mut world, camera, &mut entities);
        assert!(apart(&want, &entities) < 1e-4);
        assert!(
            entities
                .iter()
                .all(|v| v.light == horizon_client::world_geometry::pack_light(light))
        );
        game.commit_model_instances(&mut world, camera, &mut entities);
        assert_eq!(entities.len(), want.len(), "a view's mobs are drawn once");

        // Out of view it is accepted, and draws and counts nothing.
        let away = Mat4::look_to_rh(Vec3::ZERO, Vec3::new(-2.0, -1.0, -3.0), Vec3::Y);
        let away = Mat4::perspective_rh(1.0, 1.0, 0.05, 500.0) * away;
        let away = horizon_client::gfx::Frustum::from_view_projection(away);
        game.view_frustum = Some(away.into());
        for _ in 0..=WORLD_LIVING_LIMIT {
            GameWorldDrawContext::new(game, &mut world)
                .draw_living(&zombie, &placement)
                .unwrap();
        }
        assert_eq!(world.living().count(), 0);
    });
}

/// The block a mob carries or wears keeps all its faces, whichever side the pose then turns to
/// the eye: the entity shader drops the ones that face away.
#[test]
#[ignore = "daily"]
fn a_posed_mobs_blocks_keep_every_face() {
    let with = |kind: &str, name: &str, tag: Tag| {
        let mut data = Compound::new();
        data.insert(name.into(), tag);
        GuiEntity::with_data(kind, data)
    };
    let stone = Compound::from([("Name".into(), Tag::String("minecraft:stone".into()))]);
    let carried = with(
        "minecraft:enderman",
        "carriedBlockState",
        Tag::Compound(stone),
    );
    super::native_entity_refs::tests::with_client_game(|game| {
        let still = Some(LivingPose::facing(0.0));
        for (block, bare) in [
            (carried.clone(), GuiEntity::kind("minecraft:enderman")),
            (
                with("minecraft:snow_golem", "Pumpkin", Tag::Byte(1)),
                with("minecraft:snow_golem", "Pumpkin", Tag::Byte(0)),
            ),
        ] {
            for turn in [0.0, 1.5, 3.0] {
                let at = Mat4::from_rotation_y(turn);
                let culled = |vertices: &[Vertex]| {
                    let shaded = horizon_client::mesher::SHADED_CULL_W;
                    vertices.iter().filter(|v| v.normal[3] == shaded).count()
                };
                let (block, bare) = (
                    under(game, at, &block, still),
                    under(game, at, &bare, still),
                );
                assert_eq!(block.len() - bare.len(), 6 * 4, "a cube's faces");
                assert_eq!(culled(&block) - culled(&bare), 6 * 4, "for the shader");
            }
        }
    });
}

#[test]
#[ignore = "daily"]
fn a_mob_that_cannot_be_drawn_leaves_the_draw_as_it_was() {
    super::native_entity_refs::tests::with_client_game(|game| {
        let zombie = GuiEntity::kind("minecraft:zombie");
        let still = LivingPose::facing(0.0);
        let mut named = Compound::new();
        named.insert("id".into(), Tag::String("minecraft:cow".into()));
        let gone = EntityRef::new(mod_api::WorldEpoch::new(999), 5);
        let entity = |error| Err(LivingDrawError::Entity(error));
        let bad = Err(LivingDrawError::BadPose);
        let camera = DVec3::new(0.0, 70.0, 0.0);
        let place = WorldLiving::new([1.0, 70.0, 1.0]);
        let mut world = view(camera);
        GameWorldDrawContext::new(game, &mut world)
            .draw_living(&zombie, &place)
            .unwrap();
        let drawn = |world: &WorldGeometry| world.living().map(|(v, _)| v.len()).sum::<usize>();
        let before = drawn(&world);
        for (what, pose, refusal) in [
            (
                GuiEntity::kind("minecraft:boat"),
                still,
                entity(GuiEntityError::UnknownType),
            ),
            (
                GuiEntity::with_data("minecraft:zombie", named),
                still,
                entity(GuiEntityError::BadData),
            ),
            (
                GuiEntity::existing(gone),
                still,
                entity(GuiEntityError::NoEntity),
            ),
            (zombie.clone(), LivingPose::facing(f32::NAN), bad),
            (zombie.clone(), still.aged(-1.0), bad),
        ] {
            let mut draw = frame(Mat4::IDENTITY);
            assert_eq!(
                GameBlockEntityDrawContext::new(game, &mut draw).draw_living(&what, Some(pose)),
                refusal,
                "{what:?}"
            );
            assert!(draw.into_vertices().is_empty());
            let mut context = GameWorldDrawContext::new(game, &mut world);
            assert_eq!(
                context.draw_living(&what, &place.posed(pose)),
                refusal,
                "{what:?}"
            );
        }
        // The draw's own pose can be the one that isn't drawable.
        for scale in [f32::NAN, f32::INFINITY] {
            let mut draw = frame(Mat4::IDENTITY);
            let mut context = GameBlockEntityDrawContext::new(game, &mut draw);
            context.scale([scale; 3]);
            assert_eq!(context.draw_living(&zombie, None), bad, "{scale}");
            assert!(draw.into_vertices().is_empty());
        }
        for placement in [
            WorldLiving::new([f64::NAN, 0.0, 0.0]),
            WorldLiving::new([1e300, 0.0, 0.0]),
            place.scaled(0.0),
            place.scaled(-1.0),
            place.scaled(f32::INFINITY),
        ] {
            let mut context = GameWorldDrawContext::new(game, &mut world);
            assert_eq!(
                context.draw_living(&zombie, &placement),
                bad,
                "{placement:?}"
            );
        }
        assert_eq!(drawn(&world), before);
        // The view's limit refuses one more, and the next view starts empty.
        for _ in 1..WORLD_LIVING_LIMIT {
            GameWorldDrawContext::new(game, &mut world)
                .draw_living(&zombie, &place)
                .unwrap();
        }
        assert_eq!(
            GameWorldDrawContext::new(game, &mut world).draw_living(&zombie, &place),
            Err(LivingDrawError::CapacityExceeded)
        );
        assert_eq!(drawn(&world), before * WORLD_LIVING_LIMIT as usize);
        world.reset(camera.to_array(), Mat4::IDENTITY, [0.0, 0.0]);
        assert_eq!(drawn(&world), 0);
    });
}
