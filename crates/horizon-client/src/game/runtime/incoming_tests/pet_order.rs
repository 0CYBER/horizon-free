//! `Wolf.mobInteract` for the owner of a tame wolf (#30520): a dye of a new colour
//! dyes the collar, and any other item, also a dye of the colour the collar already
//! has, makes it sit or stand.
use super::*;
use horizon_client::chunk::Chunk;
use horizon_client::mobs::Mob;
use horizon_core::nbt::Tag;
use horizon_core::position::ChunkPos;
use std::sync::Arc;

const WOLF: u32 = 50;

fn game<'a>(resources: &'a mut Option<std::sync::Arc<crate::game::Resources>>) -> Game<'a> {
    let root = std::path::PathBuf::from(
        std::env::var_os("HORIZON_TEST_RESOURCES")
            .expect("set HORIZON_TEST_RESOURCES to prepared resources"),
    );
    let settings = Settings::default();
    let loaded = load_resources(
        horizon_assets::resource_source::ResourceRoot::directory(root.clone()),
        Vec::new(),
        None,
        &root,
        &settings,
        std::time::Instant::now(),
        false,
        crate::game::execution_role::ExecutionRole::IntegratedServer,
        &Progress::new(),
        &mut |_, _| unreachable!(),
    )
    .unwrap();
    let mut options = Options::parse(std::iter::empty()).unwrap().unwrap();
    options.resources = root.clone();
    options.execution_role = crate::game::execution_role::ExecutionRole::IntegratedServer;
    let res = resources.insert(loaded.resources);
    let mut game = Game::new(
        res,
        loaded.pack,
        loaded.gui.unwrap(),
        options,
        settings,
        Audio::silent(&horizon_assets::resource_source::ResourceSource::directory(
            root.clone(),
        )),
        None,
    )
    .unwrap();
    game.build_registries();
    game.set_allow_commands(true);
    game.world
        .chunks
        .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
    game.block_ticks
        .add_empty_chunk(ChunkPos::new(0, 0))
        .unwrap();
    assert!(game.run_command("fill 0 63 0 15 63 15 stone"));
    game.player = Some(PlayerMotion::new(game.motion, Vec3::new(0.5, 64.0, 0.5)).unwrap());
    game.screen = Screen::Playing;
    game.selected = 0;
    game.set_mode_id(0);
    let kind = game.res.mob_types().get("minecraft:wolf").unwrap().clone();
    let mut wolf = Mob::new(WOLF, kind, Vec3::new(0.5, 64.0, 2.0), 0.0);
    horizon_client::mobs::tame::set_tame(&mut wolf, true);
    wolf.extra.owner = Some(game.acting_player_uuid());
    wolf.on_ground = true;
    game.mobs.push(wolf);
    game
}

fn use_on_wolf(game: &mut Game<'_>, item: &str) -> (bool, bool, u8, u32) {
    game.inventory[0] = Some(ItemStack::new(item, 1));
    let target = Some(InteractTarget {
        id: WOLF as i32,
        location: [0.0, 0.5, 0.0],
    });
    game.interact_mob(target).unwrap();
    let wolf = game.mobs.iter().find(|m| m.id == WOLF).unwrap();
    let left = game.inventory[0].as_ref().map_or(0, |s| s.count);
    (
        wolf.extra.sitting,
        wolf.extra.sitting_pose,
        wolf.extra.color,
        left,
    )
}

#[test]
#[ignore = "daily"]
fn the_collars_own_dye_makes_a_wolf_sit_or_stand() {
    let mut resources = None;
    let mut game = game(&mut resources);
    let red = game.mobs[0].extra.color;
    assert_eq!(
        horizon_client::mobs::render::DYE_NAMES[usize::from(red)],
        "red",
        "a tamed wolf's collar starts red"
    );
    // The colour it already has: it sits, stands up again, and the dye stays.
    for sits in [true, false] {
        let (sitting, _, color, left) = use_on_wolf(&mut game, "minecraft:red_dye");
        assert_eq!((sitting, color, left), (sits, red, 1));
    }
    // Another colour dyes the collar and is used up; the wolf keeps standing.
    let (sitting, sitting_pose, color, left) = use_on_wolf(&mut game, "minecraft:blue_dye");
    assert!(!sitting);
    assert!(!sitting_pose);
    assert_eq!(
        horizon_client::mobs::render::DYE_NAMES[usize::from(color)],
        "blue"
    );
    assert_eq!(left, 0);
    // Any other item makes the owner's wolf sit, and the new colour's dye stands it up.
    assert!(use_on_wolf(&mut game, "minecraft:stick").0);
    assert!(!use_on_wolf(&mut game, "minecraft:blue_dye").0);
    // Standing a loaded sitting pose up clears the pose too.
    game.mobs[0].extra.sitting = true;
    game.mobs[0].extra.sitting_pose = true;
    game.inventory[0] = None;
    let target = Some(InteractTarget {
        id: WOLF as i32,
        location: [0.0, 0.5, 0.0],
    });
    game.interact_mob(target).unwrap();
    let wolf = game.mobs.iter().find(|m| m.id == WOLF).unwrap();
    assert!(!wolf.extra.sitting);
    assert!(!wolf.extra.sitting_pose);
}

/// Dyeing a collar plays DYE_USE on the players' slider, bound to the pet.
/// `Wolf.mobInteract` runs on both sides, so the server leaves out the player
/// whose client played it; `Cat.mobInteract` plays it on the server, for
/// everyone. The collar's own colour plays nothing.
#[test]
#[ignore = "daily"]
fn a_dyed_collar_plays_the_dye_sound() {
    let mut resources = None;
    let mut game = game(&mut resources);
    let actor = game.native_acting_entity();
    for (kind, except) in [("minecraft:wolf", Some(actor)), ("minecraft:cat", None)] {
        let ty = game.res.mob_types().get(kind).unwrap().clone();
        let mut pet = Mob::new(WOLF, ty, Vec3::new(0.5, 64.0, 2.0), 0.0);
        horizon_client::mobs::tame::set_tame(&mut pet, true);
        pet.extra.owner = Some(game.acting_player_uuid());
        game.mobs.clear();
        game.mobs.push(pet);
        let mut dyed = |item: &str| {
            game.audio.capture = Some(Vec::new());
            use_on_wolf(&mut game, item);
            let sounds = game.audio.capture.take().unwrap();
            sounds
                .into_iter()
                .filter(|s| s.event == "minecraft:item.dye.use")
                .map(|s| (s.source, s.volume, s.pitch, s.entity, s.except_entity))
                .collect::<Vec<_>>()
        };
        assert_eq!(
            dyed("minecraft:blue_dye"),
            vec![(7, 1.0, 1.0, Some(WOLF), except)],
            "{kind}"
        );
        assert_eq!(dyed("minecraft:blue_dye"), vec![], "{kind}: already blue");
    }
}

/// The same click on a server's client: every dye ends the owner's click with a swing
/// (SUCCESS). A wolf's collar takes a new colour there with DYE_USE, bound to the wolf, and
/// a cat's waits for the server.
#[test]
#[ignore = "daily"]
fn a_client_takes_the_collars_own_dye_in_silence() {
    crate::game::native_entity_refs::tests::with_client_game(|game| {
        let (client, _server) = horizon_protocol::connection::Pipe::pair();
        game.connect_local(client, "pet-click-test").unwrap();
        let profile = game.remote.as_ref().unwrap().profile();
        let owner = horizon_client::lan::playerdata::uuid_ints(profile);
        // The stack's own `minecraft:dye` decides the colour, not the item.
        let made = |color: &str| Some(("minecraft:dye", Tag::String(color.into())));
        let removed = || Some(("!minecraft:dye", Tag::Compound(Default::default())));
        let (red, blue) = (14, 11);
        for (dye, component, new) in [
            ("red", None, None),
            ("blue", None, Some(blue)),
            ("blue", removed(), None),
            ("blue", made("red"), None),
            ("red", made("blue"), Some(blue)),
        ] {
            for pet in ["wolf", "cat"] {
                let case = format!("{pet}, {dye} dye, {component:?}");
                let kind = game.res.mob_types().get(&format!("minecraft:{pet}"));
                let mut mob = Mob::new(WOLF, kind.unwrap().clone(), Vec3::new(0.5, 64.0, 2.0), 0.0);
                horizon_client::mobs::tame::set_tame(&mut mob, true);
                mob.extra.owner = Some(owner);
                mob.extra.color = red;
                game.mobs.clear();
                game.mobs.push(mob);
                let mut stack = ItemStack::new(&format!("minecraft:{dye}_dye"), 1);
                if let Some((key, value)) = component.clone() {
                    stack.data_mut().set_other(key, Some(value));
                }
                game.inventory[game.selected] = Some(stack);
                game.audio.capture = Some(Vec::new());
                let hand = horizon_client::first_person::Hand::Main;
                assert!(game.remote_mob_takes(0, hand), "{case}");
                assert!(game.remote_mob_swings(0, hand), "{case}");
                let sounds = game.audio.capture.take().unwrap().into_iter();
                let sounds = sounds.map(|s| (s.event.to_string(), s.source, s.entity));
                let dyed = new.filter(|_| pet == "wolf");
                let heard = dyed.map(|_| ("minecraft:item.dye.use".to_owned(), 7, Some(WOLF)));
                assert_eq!(sounds.collect::<Vec<_>>(), Vec::from_iter(heard), "{case}");
                assert_eq!(game.mobs[0].extra.color, dyed.unwrap_or(red), "{case}");
            }
        }
    });
}
