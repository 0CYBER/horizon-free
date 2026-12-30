use super::*;
use crate::game::commands::Target;

fn with_game(test: impl FnOnce(&mut Game<'_>)) {
    let root = std::path::PathBuf::from(std::env::var_os("HORIZON_TEST_RESOURCES").unwrap());
    crate::game::resource_load::integrated_test_game!(
        game,
        root,
        std::path::PathBuf::from(std::env::var_os("HORIZON_HOME").unwrap())
            .join(format!("h132-{:?}", std::thread::current().id()))
    );
    game.native_lifecycle
        .begin_open(mod_api::Authority::IntegratedServer);
    prepare_save_square(&mut game);
    assert!(game.run_command("summon pig 13.5 200 2.5 {UUID:[I;132,0,0,99],NoAI:1b,NoGravity:1b}"));
    game.world.random.set_seed(132);
    test(&mut game);
}
const IDENTITY: &str = "{translation:[0f,0f,0f],left_rotation:[0f,0f,0f,1f],scale:[1f,1f,1f],right_rotation:[0f,0f,0f,1f]}";
const CHANGED: &str = "{translation:[1.25f,-2.5f,3f],left_rotation:[0f,1f,0f,0f],scale:[2f,3f,4f],right_rotation:[0f,0f,0f,1f]}";
fn expected(translation: [f32; 3], left: [f32; 4], scale: [f32; 3]) -> Tag {
    let floats = |v: &[f32]| {
        Tag::List(
            v.iter()
                .map(|x| Tag::Float(if *x == 0.0 { 0 } else { x.to_bits() }))
                .collect(),
        )
    };
    Tag::Compound(
        [
            ("translation".into(), floats(&translation)),
            ("left_rotation".into(), floats(&left)),
            ("scale".into(), floats(&scale)),
            ("right_rotation".into(), floats(&[0.0, 0.0, 0.0, 1.0])),
        ]
        .into_iter()
        .collect(),
    )
}
fn summon(game: &mut Game<'_>, n: i32, transform: Option<&str>) -> u32 {
    let suffix = transform
        .map(|t| format!(",transformation:{t}"))
        .unwrap_or_default();
    assert!(game.run_command(&format!("summon item_display 6.5 200 6.5 {{UUID:[I;132,0,0,{n}],Rotation:[12.5f,-20f],NoGravity:1b,CustomName:\"display\",Tags:[\"h132\"],item:{{id:\"minecraft:diamond\",count:2,components:{{\"minecraft:custom_data\":{{h132:7}}}}}}{suffix}}}")));
    let o = game
        .others
        .iter()
        .find(|o| game.persist.uuid_of(o.id) == Some([132, 0, 0, n]))
        .unwrap();
    assert_eq!(o.kind, "minecraft:item_display");
    assert_eq!(o.position, Vec3::new(6.5, 200.0, 6.5));
    assert_eq!([o.yaw, o.pitch], [12.5, -20.0]);
    let id = o.id;
    let saved = game.command_target_nbt(Target::Other(id)).unwrap();
    let stack = horizon_client::save::item_from_nbt(saved.get("item").unwrap()).unwrap();
    assert_eq!(&*stack.item, "minecraft:diamond");
    assert_eq!(stack.count, 2);
    assert_eq!(
        saved
            .get("item")
            .unwrap()
            .get("components")
            .unwrap()
            .get("minecraft:custom_data")
            .unwrap()
            .get("h132"),
        Some(&Tag::Int(7))
    );
    id
}
#[test]
#[ignore = "daily"]
fn omitted_item_display_transformation_is_saved_as_typed_identity() {
    with_game(|game| {
        let clock = game.world.game_time;
        let id = summon(game, 1, None);
        let identity = expected([0.0; 3], [0.0, 0.0, 0.0, 1.0], [1.0; 3]);
        let tag = game.command_target_nbt(Target::Other(id)).unwrap();
        assert_eq!(tag.get("transformation"), Some(&identity));
        let raw = game.persist.raw.remove(&id).unwrap();
        let fresh = game.command_target_nbt(Target::Other(id)).unwrap();
        assert_eq!(fresh.get("transformation"), Some(&identity));
        assert_eq!(fresh.get("UUID"), tag.get("UUID"));
        assert_eq!(fresh.get("Pos"), tag.get("Pos"));
        assert_eq!(fresh.get("interpolation_duration"), Some(&Tag::Int(0)));
        assert_eq!(fresh.get("teleport_duration"), Some(&Tag::Int(0)));
        assert!(fresh.get("start_interpolation").is_none());
        game.persist.raw.insert(id, raw);
        assert_eq!(game.world.game_time, clock);
    });
}
#[test]
#[ignore = "daily"]
fn admitted_compound_item_transforms_are_actual_saved_state() {
    with_game(|game| {
        let clock = game.world.game_time;
        for (n, text, want) in [
            (
                2,
                CHANGED,
                expected([1.25, -2.5, 3.0], [0.0, 1.0, 0.0, 0.0], [2.0, 3.0, 4.0]),
            ),
            (
                3,
                IDENTITY,
                expected([0.0; 3], [0.0, 0.0, 0.0, 1.0], [1.0; 3]),
            ),
        ] {
            let id = summon(game, n, Some(text));
            let before = game.command_target_nbt(Target::Other(id)).unwrap();
            assert_eq!(before.get("transformation"), Some(&want));
            let raw = game.persist.raw.remove(&id).unwrap();
            let fresh = game.command_target_nbt(Target::Other(id)).unwrap();
            assert_eq!(
                fresh.get("transformation"),
                Some(&want),
                "real loaded state survives without raw"
            );
            game.persist.raw.insert(id, raw);
        }
        assert_eq!(game.world.game_time, clock);
    });
}
#[test]
#[ignore = "daily"]
fn existing_native_item_display_setter_carries_only_transform_state() {
    use mod_api::Transformation;
    with_game(|game| {
        // Same actual server-context setup as existing native machine/contact fixtures.
        game.options.dedicated = Some(Vec::new());
        let id = summon(game, 4, None);
        let uuid = game.persist.uuid_of(id);
        let clock = game.world.game_time;
        let update = Transformation {
            translation: [9.0, 8.0, 7.0],
            scale: [2.0; 3],
            ..Transformation::IDENTITY
        };
        let display = game.display(game.entity(id).unwrap()).unwrap();
        assert!(game.display_set_transformation(display, update));
        assert!(game.display_set_interpolation_duration(display, 13));
        assert!(game.display_set_teleport_duration(display, 5));
        assert!(game.display_set_start_interpolation(display, 0));
        let raw = game.persist.raw.get_mut(&id).unwrap();
        assert_eq!(raw.get("interpolation_duration"), Some(&Tag::Int(13)));
        assert_eq!(raw.get("teleport_duration"), Some(&Tag::Int(5)));
        assert_eq!(raw.get("start_interpolation"), Some(&Tag::Int(0)));
        let Tag::Compound(c) = raw else {
            panic!("compound")
        };
        c.insert(
            "transformation".into(),
            expected([0.0; 3], [0.0, 0.0, 0.0, 1.0], [1.0; 3]),
        );
        assert!(game.display_set_shadow_radius(display, 1.25));
        let want = expected([9.0, 8.0, 7.0], [0.0, 0.0, 0.0, 1.0], [2.0; 3]);
        assert_eq!(
            game.command_target_nbt(Target::Other(id))
                .unwrap()
                .get("transformation"),
            Some(&want)
        );
        let raw = game.persist.raw.remove(&id).unwrap();
        let fresh = game.command_target_nbt(Target::Other(id)).unwrap();
        assert_eq!(fresh.get("transformation"), Some(&want));
        assert_eq!(fresh.get("interpolation_duration"), Some(&Tag::Int(0)));
        assert_eq!(fresh.get("teleport_duration"), Some(&Tag::Int(0)));
        assert!(fresh.get("start_interpolation").is_none());
        game.persist.raw.insert(id, raw);
        let invalid = Transformation {
            left_rotation: [0.0; 4],
            ..update
        };
        let before = game.persist.raw.get(&id).unwrap().clone();
        assert!(!game.display_set_transformation(display, invalid));
        assert_eq!(game.persist.raw.get(&id), Some(&before));
        assert_eq!(
            game.command_target_nbt(Target::Other(id))
                .unwrap()
                .get("transformation"),
            Some(&want)
        );
        assert_eq!(game.persist.uuid_of(id), uuid);
        assert_eq!(game.world.game_time, clock);
    });
}
#[test]
#[ignore = "daily"]
fn item_display_matrices_and_invalid_values_save_a_typed_transformation() {
    with_game(|game| {
        for (n, form) in [
            (5, "[1f,0f,0f,0f,0f,1f,0f,0f,0f,0f,1f,0f,0f,0f,0f,1f]"),
            (6, "{}"),
            (7, "\"invalid\""),
        ] {
            assert!(game.run_command(&format!("summon item_display 6.5 200 6.5 {{UUID:[I;132,0,0,{n}],transformation:{form},item:{{id:\"minecraft:diamond\",count:1}}}}")));
            let id = game
                .others
                .iter()
                .find(|o| game.persist.uuid_of(o.id) == Some([132, 0, 0, n]))
                .unwrap()
                .id;
            let identity = expected([0.0; 3], [0.0, 0.0, 0.0, 1.0], [1.0; 3]);
            let saved = game.command_target_nbt(Target::Other(id)).unwrap();
            assert_eq!(saved.get("transformation"), Some(&identity), "{form}");
            let raw = game.persist.raw.remove(&id).unwrap();
            let fresh = game.command_target_nbt(Target::Other(id)).unwrap();
            assert_eq!(fresh.get("transformation"), Some(&identity), "{form}");
            game.persist.raw.insert(id, raw);
        }
        for (n, kind, extra) in [(8, "marker", ",data:{audit:7}"), (9, "leash_knot", "")] {
            assert!(game.run_command(&format!(
                "summon {kind} 10.5 200 10.5 {{UUID:[I;132,0,0,{n}]{extra}}}"
            )));
            let id = game
                .others
                .iter()
                .find(|o| game.persist.uuid_of(o.id) == Some([132, 0, 0, n]))
                .unwrap()
                .id;
            assert!(
                game.command_target_nbt(Target::Other(id))
                    .unwrap()
                    .get("transformation")
                    .is_none()
            );
        }
        assert_eq!(
            game.mobs
                .iter()
                .find(|m| game.persist.uuid_of(m.id) == Some([132, 0, 0, 99]))
                .unwrap()
                .health,
            10.0
        );
    });
}
