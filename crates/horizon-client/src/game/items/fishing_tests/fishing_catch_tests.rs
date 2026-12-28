// Included as fishing's child so fixtures can construct its private hook state.
use super::*;
use horizon_client::motion::PlayerMotion;
use std::sync::Arc;

struct Catch(u8);
#[mod_api::__subscriptions]
impl mod_api::Hooks for Catch {
    fn item_fished(
        &self,
        host: &mut dyn mod_api::ServerHost,
        event: &mut mod_api::ItemFishedEvent<'_>,
    ) -> mod_api::Flow {
        match self.0 {
            1 => {
                event.drops.clear();
                event.drops.push(
                    mod_api::ItemStack::new(
                        host.item_key(&mod_api::Identifier::parse("minecraft:diamond").unwrap())
                            .unwrap(),
                        2,
                    )
                    .unwrap(),
                );
            }
            2 => {
                event.rod_damage = 5;
                return mod_api::Flow::Cancel;
            }
            3 => event.drops.clear(),
            _ => {}
        }
        mod_api::Flow::Continue
    }
}
struct InvalidCatch;
#[mod_api::__subscriptions]
impl mod_api::Hooks for InvalidCatch {
    #[listener(receive_cancelled)]
    fn item_fished(
        &self,
        host: &mut dyn mod_api::ServerHost,
        event: &mut mod_api::ItemFishedEvent<'_>,
    ) -> mod_api::Flow {
        assert!(event.cancelled);
        assert_eq!(event.rod_damage, 5);
        let key = host
            .item_key(&mod_api::Identifier::parse("minecraft:diamond").unwrap())
            .unwrap();
        let mut stack = mod_api::ItemStack::new(key, 1).unwrap();
        stack.set_count(65).unwrap();
        event.drops.clear();
        event.drops.push(stack);
        mod_api::Flow::Continue
    }
}

/// A hook with a fish on it, ready to reel in.
fn biting_hook() -> Hook {
    Hook {
        uuid: [0; 4],
        attachment_lifetime: Default::default(),
        join: horizon_client::join_seq::JoinSeq::UNJOINED,
        caster: None,
        caster_generation: horizon_client::join_seq::JoinSeq::UNJOINED,
        id: 999,
        position: Vec3::new(2.0, 64.0, 2.0),
        previous: Vec3::ZERO,
        velocity: Vec3::ZERO,
        state: State::Bobbing,
        left_owner: false,
        last_deflected_by: None,
        needs_sync: false,
        tick_count: 0,
        life: 0,
        on_ground: false,
        nibble: 1,
        time_until_lured: 0,
        time_until_hooked: 0,
        fish_angle: 0.0,
        out_of_water: 0,
        open_water: true,
        luck: 0,
        lure: 0,
        medium: None,
        lerp: HookLerp::default(),
        base: Default::default(),
        random: EntityRandom::own(LegacyRandom::new(42)),
    }
}

fn run(mode: Option<u8>) -> (Vec<(String, u32)>, usize, i32, u32, i64, bool) {
    let (stacks, orbs, stat, damage, random, advancement) = run_with(mode, &Default::default());
    let items = stacks.iter().map(|s| (s.item.to_string(), s.count));
    (items.collect(), orbs, stat, damage, random, advancement)
}
fn run_with(
    mode: Option<u8>,
    packs: &horizon_world::loot::PackOverlay,
) -> (Vec<ItemStack>, usize, i32, u32, i64, bool) {
    let mut result = None;
    mod_platform::testing::with_mods(Default::default(), || {
        crate::game::native_entity_refs::tests::with_game(|game| {
            let scratch = tempfile::tempdir().unwrap();
            game.world_root = scratch.path().into();
            game.save = Arc::new(horizon_client::save::SaveDir::new(
                scratch.path().join("save"),
                horizon_client::save::LevelShape::OVERWORLD,
            ));
            game.player = Some(PlayerMotion::new(game.motion, Vec3::new(0.5, 64.0, 0.5)).unwrap());
            game.lan_acting_uuid = Some(7);
            game.next_entity = 1000;
            game.level.seed = 12345;
            *game.world.random = LegacyRandom::new(12345);
            let advancement = scratch.path().join("test/advancement/catch.json");
            std::fs::create_dir_all(advancement.parent().unwrap()).unwrap();
            std::fs::write(
                &advancement,
                r#"{"criteria":{"catch":{"trigger":"minecraft:fishing_rod_hooked"}}}"#,
            )
            .unwrap();
            game.adv.tree = Arc::new(horizon_client::advancements::Tree::load(scratch.path()));
            game.adv.loaded = true;
            let loot = horizon_world::loot::LootData::load(
                &game.options.resources,
                packs,
                game.res.item_defaults(),
            )
            .unwrap();
            game.server_loot.set(Some(Arc::new(loot)));
            let mut hook = biting_hook();
            let mods = mode
                .map(|m| {
                    let mut mods = vec![mod_api::ModEntry::new(
                        "catch",
                        Box::new(Catch(if m == 4 { 2 } else { m })),
                    )];
                    if m == 4 {
                        mods.push(mod_api::ModEntry::new(
                            "invalid_catch",
                            Box::new(InvalidCatch),
                        ));
                    }
                    mods
                })
                .unwrap_or_default()
                .into();
            let before_items = game.dropped.len();
            let before_orbs = game.orbs.len();
            let stat = |game: &Game<'_>| game.stats.get("custom", "minecraft:fish_caught");
            let before_stat = stat(game);
            let damage = mod_platform::testing::with_mods(mods, || {
                game.retrieve_hook_extracted(
                    &ItemStack::new("minecraft:fishing_rod", 1),
                    &mut hook,
                    game.dim,
                )
            });
            result = Some((
                game.dropped
                    .iter()
                    .skip(before_items)
                    .map(|item| item.stack.clone())
                    .collect(),
                game.orbs.len() - before_orbs,
                stat(game) - before_stat,
                damage,
                hook.random.next_long(),
                game.adv.progress.has("test:catch", "catch"),
            ));
        });
    });
    result.unwrap()
}
/// `FishingHook.retrieve` spawns the rolled stacks as they are: a name, data and the own
/// enchantments of a sword turned book stay. An emptied stack is no item but gives its orb.
#[test]
#[ignore = "daily"]
fn a_catch_keeps_every_component_of_its_loot() {
    let table = r#"{"pools": [
        {"rolls": 1, "entries": [{"type": "minecraft:item", "name": "minecraft:diamond_sword", "modifier": [
            {"type": "minecraft:set_enchantments", "enchantments": {"minecraft:sharpness": 2}},
            {"type": "minecraft:set_item", "item": "minecraft:enchanted_book"},
            {"type": "minecraft:set_name", "name": "hi"},
            {"type": "minecraft:set_custom_data", "tag": "{a:1}"}]}]},
        {"rolls": 1, "entries": [{"type": "minecraft:item", "name": "minecraft:stick",
            "modifier": {"type": "minecraft:discard"}}]}]}"#;
    let files = [(
        "loot_table/minecraft:gameplay/fishing".to_owned(),
        vec![table.as_bytes().to_vec()],
    )];
    let (caught, orbs, ..) = run_with(None, &horizon_world::loot::PackOverlay::new(&files));
    assert_eq!(orbs, 2);
    let [book] = &caught[..] else {
        panic!("{caught:?}");
    };
    assert_eq!(&*book.item, "minecraft:enchanted_book");
    assert!(book.stored_enchantments().is_empty());
    assert_eq!(
        horizon_client::item_data::components_tag(book.damage, book.data()),
        Some(
            horizon_core::nbt::parse_snbt(
                r#"{"minecraft:enchantments":{"minecraft:sharpness":2},"minecraft:custom_name":"hi","minecraft:custom_data":{a:1}}"#
            )
            .unwrap()
            .0
        )
    );
}

/// An emptied cod is no item and no caught fish, with a listener that changes nothing or without.
#[test]
#[ignore = "daily"]
fn an_emptied_fish_gives_only_its_orb() {
    let table = r#"{"pools": [{"rolls": 1, "entries": [{"type": "minecraft:item", "name": "minecraft:cod",
        "modifier": {"type": "minecraft:set_count", "count": 0}}]}]}"#;
    let files = [(
        "loot_table/minecraft:gameplay/fishing".to_owned(),
        vec![table.as_bytes().to_vec()],
    )];
    let packs = horizon_world::loot::PackOverlay::new(&files);
    for mode in [None, Some(0)] {
        let (caught, orbs, fish, ..) = run_with(mode, &packs);
        assert_eq!((caught.len(), orbs, fish), (0, 1, 0), "{mode:?}");
    }
}

/// `FishingRodItem.use` damages the rod with `hand.asEquipmentSlot()`: a rod
/// broken in the off hand must report slot 48, not the main hand's 47.
#[test]
#[ignore = "daily"]
fn an_offhand_fishing_rod_break_is_reported_in_the_offhand_slot() {
    use horizon_client::first_person::Hand;
    mod_platform::testing::with_mods(Default::default(), || {
        crate::game::native_entity_refs::tests::with_game(|game| {
            game.player = Some(PlayerMotion::new(game.motion, Vec3::new(0.5, 64.0, 0.5)).unwrap());
            game.lan_acting = Some(7);
            game.next_entity = 1000;
            game.hand = Hand::Off;
            let mut rod = ItemStack::new("minecraft:fishing_rod", 1);
            rod.damage = 63;
            game.offhand = Some(rod.clone());
            let hook = Hook {
                uuid: [0; 4],
                attachment_lifetime: Default::default(),
                join: horizon_client::join_seq::JoinSeq::UNJOINED,
                caster: None,
                caster_generation: horizon_client::join_seq::JoinSeq::UNJOINED,
                id: 999,
                position: Vec3::new(0.5, 64.0, 1.5),
                previous: Vec3::ZERO,
                velocity: Vec3::ZERO,
                state: State::Hooked(999),
                left_owner: false,
                last_deflected_by: None,
                needs_sync: false,
                tick_count: 0,
                life: 0,
                on_ground: false,
                nibble: 0,
                time_until_lured: 0,
                time_until_hooked: 0,
                fish_angle: 0.0,
                out_of_water: 0,
                open_water: true,
                luck: 0,
                lure: 0,
                medium: None,
                lerp: HookLerp::default(),
                base: Default::default(),
                random: EntityRandom::own(LegacyRandom::new(42)),
            };
            game.hook.put_back(hook);
            game.use_fishing_rod(&rod);
            assert_eq!(game.guest_equipment_breaks, [48]);
            assert!(game.offhand.is_none(), "the off-hand rod broke");
        });
    });
}

#[test]
#[ignore = "daily"]
fn fishing_catch_replaces_rolled_stack() {
    let (drops, orbs, stat, damage, _, triggered) = run(Some(1));
    assert_eq!(drops, vec![("minecraft:diamond".into(), 2)]);
    assert_eq!((orbs, stat, damage), (1, 0, 1));
    assert!(triggered);
}
#[test]
#[ignore = "daily"]
fn fishing_catch_cancel_keeps_damage() {
    let (drops, orbs, stat, damage, _, triggered) = run(Some(2));
    assert!(drops.is_empty());
    assert_eq!((orbs, stat, damage), (0, 0, 5));
    assert!(!triggered);
}
#[test]
#[ignore = "daily"]
fn fishing_catch_empty_keeps_damage() {
    let (drops, orbs, stat, damage, _, triggered) = run(Some(3));
    assert!(drops.is_empty());
    assert_eq!((orbs, stat, damage), (0, 0, 1));
    assert!(triggered);
}
#[test]
#[ignore = "daily"]
fn fishing_catch_noop_listener_preserves_randomness() {
    let absent = run(None);
    assert!(!absent.0.is_empty());
    assert_eq!(absent, run(Some(0)));
}

struct Capture(std::sync::Mutex<Vec<String>>);
impl log::Log for Capture {
    fn enabled(&self, _: &log::Metadata<'_>) -> bool {
        true
    }
    fn log(&self, record: &log::Record<'_>) {
        if record.level() == log::Level::Warn {
            self.0.lock().unwrap().push(record.args().to_string());
        }
    }
    fn flush(&self) {}
}
static LOG: Capture = Capture(std::sync::Mutex::new(Vec::new()));

#[test]
#[ignore = "daily"]
fn fishing_catch_invalid_drops_keep_the_earlier_listeners_outputs() {
    // Isolate the process-global logger, as the structure-transform tests do.
    if std::env::var_os("HORIZON_FISHING_REFUSAL_LOG_CHILD").is_none() {
        let status = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "game::fishing::fishing_catch_tests::fishing_catch_invalid_drops_keep_the_earlier_listeners_outputs", "--include-ignored", "--nocapture"])
            .env("HORIZON_FISHING_REFUSAL_LOG_CHILD", "1")
            .status().unwrap();
        assert!(status.success());
        return;
    }
    log::set_logger(&LOG).unwrap();
    log::set_max_level(log::LevelFilter::Warn);
    // Each listener's stack-list outputs are validated in its own scope: the refused drops keep
    // the value before that listener, while the first listener's cancellation and rod damage
    // commit. The catch ends as that cancelling listener alone leaves it.
    let cancelled = run(Some(2));
    LOG.0.lock().unwrap().clear();
    let refused = run(Some(4));
    assert_eq!(refused, cancelled);
    assert!(refused.0.is_empty());
    assert_eq!(refused.3, 5);
    assert!(!refused.5);
    let warnings: Vec<_> = LOG
        .0
        .lock()
        .unwrap()
        .iter()
        .filter(|line| line.contains("refused"))
        .cloned()
        .collect();
    assert_eq!(warnings.len(), 1, "{warnings:?}");
    assert!(
        warnings[0]
            .ends_with("hook item_fished output drops refused: CountExceeded { maximum: 64 }"),
        "{warnings:?}"
    );
}

/// `FishingHook.retrieve` fires `FISHING_ROD_HOOKED` for any hooked entity,
/// and `FishingRodHookedTrigger.TriggerInstance.matches` tests `item` against
/// a hooked `ItemEntity`'s stack: reeling in a dropped cod grants Fishy
/// Business's `cod` criterion, not its `salmon` one.
#[test]
#[ignore = "daily"]
fn reeling_in_a_hooked_dropped_item_tests_its_stack() {
    mod_platform::testing::with_mods(Default::default(), || {
        crate::game::native_entity_refs::tests::with_game(|game| {
            let scratch = tempfile::tempdir().unwrap();
            game.world_root = scratch.path().into();
            game.save = Arc::new(horizon_client::save::SaveDir::new(
                scratch.path().join("save"),
                horizon_client::save::LevelShape::OVERWORLD,
            ));
            game.player = Some(PlayerMotion::new(game.motion, Vec3::new(0.5, 64.0, 0.5)).unwrap());
            game.next_entity = 1000;
            let advancement = scratch.path().join("test/advancement/fishy.json");
            std::fs::create_dir_all(advancement.parent().unwrap()).unwrap();
            std::fs::write(
                &advancement,
                r#"{"criteria":{
                    "cod":{"trigger":"minecraft:fishing_rod_hooked","conditions":{"item":{"items":"minecraft:cod"}}},
                    "salmon":{"trigger":"minecraft:fishing_rod_hooked","conditions":{"item":{"items":"minecraft:salmon"}}},
                    "tagged":{"trigger":"minecraft:fishing_rod_hooked","conditions":{"item":{"items":"minecraft:cod","predicates":{"minecraft:custom_data":"{tagged:1b}"}}}},
                    "an_item":{"trigger":"minecraft:fishing_rod_hooked","conditions":{"entity":[{"condition":"minecraft:entity_properties","entity":"this","predicate":{"entity_type":"minecraft:item"}}]}}
                }}"#,
            )
            .unwrap();
            game.adv.tree = Arc::new(horizon_client::advancements::Tree::load(scratch.path()));
            game.adv.loaded = true;
            game.dropped.push(horizon_client::entities::ItemEntity::new(
                50,
                ItemStack::new("minecraft:cod", 1),
                Vec3::new(2.0, 64.0, 2.0),
                Vec3::ZERO,
                0.0,
            ));
            let mut hook = Hook {
                uuid: [0; 4],
                attachment_lifetime: Default::default(),
                join: horizon_client::join_seq::JoinSeq::UNJOINED,
                caster: None,
                caster_generation: horizon_client::join_seq::JoinSeq::UNJOINED,
                id: 999,
                position: Vec3::new(2.0, 64.0, 2.0),
                previous: Vec3::ZERO,
                velocity: Vec3::ZERO,
                state: State::Hooked(50),
                left_owner: false,
                last_deflected_by: None,
                needs_sync: false,
                tick_count: 0,
                life: 0,
                on_ground: false,
                nibble: 0,
                time_until_lured: 0,
                time_until_hooked: 0,
                fish_angle: 0.0,
                out_of_water: 0,
                open_water: true,
                luck: 0,
                lure: 0,
                medium: None,
                lerp: HookLerp::default(),
                base: Default::default(),
                random: EntityRandom::own(LegacyRandom::new(42)),
            };
            let damage = game.retrieve_hook_extracted(
                &ItemStack::new("minecraft:fishing_rod", 1),
                &mut hook,
                game.dim,
            );
            assert_eq!(damage, 3, "`hookedIn instanceof ItemEntity ? 3 : 5`");
            let has = |c: &str| game.adv.progress.has("test:fishy", c);
            assert!(has("cod"), "the hooked item's stack meets `item`");
            assert!(!has("salmon"), "a different item does not");
            assert!(!has("tagged"), "a stack without the custom data does not");
            assert!(has("an_item"), "the hooked item is the trigger's entity");
        });
    });
}

/// `FishingHook.retrieve` rolls in its level: a `weather_check` entry comes in
/// the rain only, and a `time_check` one at its time only.
#[test]
#[ignore = "daily"]
fn a_catch_asks_the_levels_weather_and_time() {
    crate::game::native_entity_refs::tests::with_game(|game| {
        let scratch = tempfile::tempdir().unwrap();
        game.world_root = scratch.path().into();
        game.player = Some(PlayerMotion::new(game.motion, Vec3::new(0.5, 64.0, 0.5)).unwrap());
        game.next_entity = 1000;
        let files = [(
            "loot_table/minecraft:gameplay/fishing".to_owned(),
            vec![
                br#"{"pools":[
                {"rolls":1,"entries":[{"type":"minecraft:item","name":"minecraft:diamond"}],
                 "condition":{"type":"minecraft:weather_check","raining":true}},
                {"rolls":1,"entries":[{"type":"minecraft:item","name":"minecraft:emerald"}],
                 "condition":{"type":"minecraft:time_check","clock":"minecraft:overworld",
                    "period":24000,"value":{"min":13000,"max":23000}}}]}"#
                    .to_vec(),
            ],
        )];
        let loot = horizon_world::loot::LootData::load(
            &game.options.resources,
            &horizon_world::loot::PackOverlay::new(&files),
            game.res.item_defaults(),
        )
        .unwrap();
        game.server_loot.set(Some(Arc::new(loot)));
        let mut catch = |raining: bool, time: i64| {
            game.world.weather.raining = raining;
            let level = if raining { 1.0 } else { 0.0 };
            game.world.weather.rain_level = (level, level);
            game.world.day_time = time;
            let before = game.dropped.len();
            let rod = ItemStack::new("minecraft:fishing_rod", 1);
            game.retrieve_hook_extracted(&rod, &mut biting_hook(), game.dim);
            game.dropped
                .iter()
                .skip(before)
                .map(|e| e.stack.item.to_string())
                .collect::<Vec<_>>()
        };
        assert_eq!(catch(false, 6000), [""; 0]);
        assert_eq!(catch(true, 6000), ["minecraft:diamond"]);
        assert_eq!(catch(false, 24000 + 14000), ["minecraft:emerald"]);
    });
}
