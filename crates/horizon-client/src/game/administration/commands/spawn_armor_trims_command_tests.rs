//! `/spawn_armor_trims` (SpawnArmorTrimsCommand): a grid of armor stands
//! around the executing player, each wearing one equippable item trimmed
//! with one material and pattern. Registered only in development builds.
use crate::game::{Game, game_tests::tests::server_game};
use horizon_core::geometry::Vec3;
use horizon_items::item_data::trim::named;
use std::sync::Arc;

/// A game on the development command tree, its player standing at
/// (100.5, 64, 100.5) facing south.
fn dev_game<'a>(resources: &'a mut Option<Arc<crate::game::Resources>>) -> Game<'a> {
    let mut game = server_game(resources);
    // Vanilla registers /spawn_armor_trims only in development builds
    // (`SharedConstants.DEBUG_DEV_COMMANDS`); run on that tree.
    game.ui.dispatcher.0 = Arc::new(horizon_client::command::vanilla::dispatcher().clone());
    game.build_registries();
    game.set_allow_commands(true);
    game.player = Some(
        horizon_client::motion::PlayerMotion::new(game.motion, Vec3::new(100.5, 64.0, 100.5))
            .unwrap(),
    );
    game.yaw = 0.0;
    game
}

/// The one equipped stack's item id and its trim's (material, pattern).
fn worn(stand: &horizon_client::entities::ArmorStand) -> (String, (String, String)) {
    let stack = stand
        .equipment
        .iter()
        .flatten()
        .next()
        .expect("one worn item");
    let trim = stack
        .data()
        .and_then(|data| data.trim.as_ref())
        .expect("a trim");
    let (material, pattern) = named(trim).expect("named trim holders");
    (stack.item.to_string(), (material.to_owned(), pattern.to_owned()))
}

/// `SpawnArmorTrimsCommand.VANILLA_TRIM_MATERIALS`, in vanilla's order.
const MATERIALS: [&str; 11] = [
    "minecraft:quartz",
    "minecraft:iron",
    "minecraft:netherite",
    "minecraft:redstone",
    "minecraft:copper",
    "minecraft:gold",
    "minecraft:emerald",
    "minecraft:diamond",
    "minecraft:lapis",
    "minecraft:amethyst",
    "minecraft:resin",
];

/// One pattern: every material's plane of stands, five blocks in facing
/// (south), items stepping -3 in x, materials +3 in y. The elytra stands
/// are named in their material's colour and visible; the rest invisible.
#[test]
#[ignore = "daily"]
fn one_pattern_spawns_the_material_grid() {
    let mut resources = None;
    let mut game = dev_game(&mut resources);
    assert!(game.run_command("spawn_armor_trims minecraft:coast"));
    let stands = &game.armor_stands;
    assert!(!stands.is_empty());
    let per_material = stands.len() / MATERIALS.len();
    assert_eq!(per_material * MATERIALS.len(), stands.len());
    for (index, stand) in stands.iter().enumerate() {
        let (_, (_, pattern)) = worn(stand);
        assert_eq!(pattern, "minecraft:coast", "stand {index}");
        assert!(stand.no_gravity, "stand {index}");
        assert_eq!(stand.yaw, 180.0, "stand {index}");
        let named = stand.name_visible;
        assert_eq!(named, !stand.invisible, "stand {index}");
        if named {
            assert!(stand.custom_name.is_some(), "stand {index}");
        }
    }
    // One named stand per material, wearing the elytra.
    let named: Vec<_> = stands.iter().filter(|s| s.name_visible).collect();
    assert_eq!(named.len(), MATERIALS.len());
    for stand in &named {
        assert_eq!(worn(stand).0, "minecraft:elytra");
    }
    // The grid: quartz (material 0) at the origin corner, gold (5) five
    // planes up; the item next to the elytra one step west.
    let at = |x: f64, y: f64, z: f64| {
        stands
            .iter()
            .find(|s| s.position == Vec3::new(x, y, z))
            .unwrap_or_else(|| panic!("stand at {x} {y} {z}"))
    };
    let quartz = at(100.5, 64.5, 105.5);
    assert_eq!(worn(quartz).1, ("minecraft:quartz".into(), "minecraft:coast".into()));
    assert!(quartz.name_visible);
    let gold = at(100.5, 64.5 + 5.0 * 3.0, 105.5);
    assert_eq!(worn(gold).1, ("minecraft:gold".into(), "minecraft:coast".into()));
    // The gold name wears the gold material's colour (#DEB12D in
    // data/minecraft/trim_material/gold.json) over " & ".
    let name = gold.custom_name.as_ref().unwrap();
    assert_eq!(name.spans.first().map(|s| s.style.color), Some(Some(0xDE_B12D)));
    let text: String = name.spans.iter().map(|s| s.text.as_str()).collect();
    assert!(text.contains(" & "), "custom name {text:?}");
    let next_item = at(100.5 - 3.0, 64.5, 105.5);
    assert_ne!(worn(next_item).0, "minecraft:elytra");
    assert!(next_item.invisible);
}

/// `*_lag_my_game`: the whole grid, patterns stepping +10 in z; the last
/// corner (resin, bolt) is pattern 17 and material 10 from the origin.
#[test]
#[ignore = "daily"]
fn lag_my_game_spawns_every_pattern_and_material() {
    let mut resources = None;
    let mut game = dev_game(&mut resources);
    assert!(game.run_command("spawn_armor_trims *_lag_my_game"));
    let stands = &game.armor_stands;
    let mut pairs: Vec<(String, String)> = stands.iter().map(|s| worn(s).1).collect();
    pairs.sort();
    pairs.dedup();
    assert_eq!(pairs.len(), 11 * 18, "material x pattern planes");
    let corner = stands
        .iter()
        .find(|s| s.position == Vec3::new(100.5, 64.5 + 10.0 * 3.0, 105.5 + 17.0 * 10.0))
        .expect("the resin/bolt corner stand");
    assert_eq!(
        worn(corner).1,
        ("minecraft:resin".into(), "minecraft:bolt".into())
    );
    assert!(corner.name_visible);
}

/// An unregistered pattern fails before anything spawns
/// (`ResourceKeyArgument.getRegistryKey`'s "Invalid pattern").
#[test]
#[ignore = "daily"]
fn an_unknown_pattern_spawns_nothing() {
    let mut resources = None;
    let mut game = dev_game(&mut resources);
    assert!(!game.run_command("spawn_armor_trims minecraft:not_a_trim"));
    assert!(game.armor_stands.is_empty());
}

/// A pattern under a subdirectory (`example:armor/coast`) is a valid
/// nested registry id and spawns like a flat one.
#[test]
#[ignore = "daily"]
fn a_nested_pattern_id_spawns() {
    let root = std::env::temp_dir().join(format!(
        "horizon-spawn-armor-trims-nested-{}",
        std::process::id()
    ));
    let write = |rel: &str, body: &str| {
        let path = root.join(rel);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, body).unwrap();
    };
    write(
        "data/example/trim_pattern/armor/coast.json",
        r#"{"description":"Coast"}"#,
    );
    write(
        "data/example/trim_material/ruby.json",
        r#"{"description":"Ruby"}"#,
    );
    let mut resources = None;
    let mut game = dev_game(&mut resources);
    game.options.resources = root.clone();
    let ran = game.run_command("spawn_armor_trims example:armor/coast");
    let stands_ok = !game.armor_stands.is_empty()
        && game
            .armor_stands
            .iter()
            .all(|stand| worn(stand).1 == ("example:ruby".into(), "example:armor/coast".into()));
    std::fs::remove_dir_all(&root).ok();
    assert!(ran, "the nested pattern command runs");
    assert!(stands_ok, "every stand wears the nested pattern");
}

/// Outside development builds the command is not registered at all.
#[test]
#[ignore = "daily"]
fn a_release_tree_has_no_spawn_armor_trims() {
    let mut resources = None;
    let mut game = server_game(&mut resources);
    game.ui.dispatcher.0 =
        Arc::new(horizon_client::command::vanilla::release_dispatcher().clone());
    game.build_registries();
    game.set_allow_commands(true);
    assert!(!game.run_command("spawn_armor_trims minecraft:coast"));
    assert!(game.armor_stands.is_empty());
}
