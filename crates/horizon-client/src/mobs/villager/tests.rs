use super::*;
use horizon_core::nbt::Tag;

/// `LivingEntity.stopSleeping` frees an `AbstractBedBlock`, whatever its id says.
#[test]
fn a_waking_villager_frees_a_bed_by_its_class_not_its_id() {
    use crate::mobs::villager_brain::test_world::{Fixture, villager};
    let mut fx = Fixture::new();
    fx.set(0, 64, 0, "minecraft:red_bed");
    let bed = &["BedBlock", "AbstractBedBlock"][..];
    for (name, classes, frees) in [
        ("minecraft:red_bed", bed, true),
        ("demo:cot", bed, true),
        ("demo:flower_bed", &["FlowerBlock"][..], false),
    ] {
        let facts = fx.facts_as("minecraft:red_bed", name, classes);
        let mut w = fx.mob_world(&[], 0, 0);
        w.facts = &facts;
        let mut m = villager(1, horizon_core::geometry::Vec3::new(0.5, 64.5625, 0.5));
        ext_mut(&mut m).sleeping_pos = Some([0, 64, 0]);
        let mut events = Vec::new();
        stop_sleeping(&mut m, &w, &mut events);
        let freed = events.iter().any(|e| {
            matches!(
                e,
                MobEvent::BedOccupied {
                    pos: [0, 64, 0],
                    occupied: false
                }
            )
        });
        assert_eq!(freed, frees, "{name}");
    }
}

// 26.3 VillagerProfession.bootstrap, PoiTypes.bootstrap and TradeSets.
#[test]
fn vanilla_profession_table_and_job_sites() {
    let cases = [
        ("none", &[][..]),
        ("armorer", &["blast_furnace"][..]),
        ("butcher", &["smoker"][..]),
        ("cartographer", &["cartography_table"][..]),
        ("cleric", &["brewing_stand"][..]),
        ("farmer", &["composter"][..]),
        ("fisherman", &["barrel"][..]),
        ("fletcher", &["fletching_table"][..]),
        (
            "leatherworker",
            &[
                "cauldron",
                "water_cauldron",
                "lava_cauldron",
                "powder_snow_cauldron",
            ][..],
        ),
        ("librarian", &["lectern"][..]),
        ("mason", &["stonecutter"][..]),
        ("nitwit", &[][..]),
        ("shepherd", &["loom"][..]),
        ("toolsmith", &["smithing_table"][..]),
        ("weaponsmith", &["grindstone"][..]),
    ];
    for (index, (name, sites)) in cases.iter().enumerate() {
        let index = index as u8;
        assert_eq!(profession(index).id.as_str(), *name);
        assert_eq!(profession_index(name), Some(index));
        assert_eq!(profession(index).render_index, index);
        for site in *sites {
            let state = horizon_world::chunk::BlockState {
                name: format!("minecraft:{site}"),
                properties: Default::default(),
            };
            let poi = horizon_world::poi::saved_poi(&state).unwrap();
            assert_eq!(poi.id(), format!("minecraft:{name}"));
            assert_eq!(profession_table().by_poi(poi), Some(index));
            assert!(profession_table().held(index, poi));
            assert!(profession_table().acquirable(index, poi));
        }
        for level in 1..=5 {
            assert_eq!(
                profession_table().trade_key(name, level).unwrap_or(""),
                if matches!(*name, "none" | "nitwit") {
                    String::new()
                } else {
                    format!("minecraft:{name}/level_{level}")
                }
            );
        }
    }
    assert_eq!(profession(255).id.as_str(), "none");
    assert_eq!(profession_index("other:farmer"), None);
    assert_eq!(profession_table().trade_key("other:farmer", 2), None);
}

/// Added after the H138 baseline: eight kinds fill the eight slots; a
/// later stack of a kind already held still fills its stack, and a
/// ninth kind does not fit (fromItemList drops it).
#[test]
fn a_later_stack_still_merges_into_a_full_set_of_slots() {
    let kinds = [
        "stone",
        "dirt",
        "cobblestone",
        "oak_planks",
        "sand",
        "gravel",
        "oak_log",
        "glass",
    ];
    let mut vec = Vec::new();
    for k in kinds {
        assert!(
            add_to_container(
                &mut vec,
                ItemStack::new(&format!("minecraft:{k}"), 1),
                64,
                8
            )
            .is_none()
        );
    }
    assert!(add_to_container(&mut vec, ItemStack::new("minecraft:stone", 5), 64, 8).is_none());
    assert_eq!(vec.len(), 8);
    assert_eq!((vec[0].item.as_ref(), vec[0].count), ("minecraft:stone", 6));
    let rest = add_to_container(&mut vec, ItemStack::new("minecraft:clay", 1), 64, 8);
    assert_eq!(rest.map(|s| s.count), Some(1));
    assert_eq!(vec.len(), 8);
}

use crate::blocks::{BlockFacts, Fluid, RenderShape, Sounds, StateFacts};
use horizon_core::geometry::Vec3;
use horizon_core::random::LegacyRandom;
use horizon_world::registry::BlockStateId;
use std::cell::Cell;
use std::sync::Arc;

fn flat_state(name: &str, full: bool) -> StateFacts {
    let sound: Arc<str> = Arc::from("");
    StateFacts {
        name: Arc::from(name),
        emission: 0,
        dynamic_light: false,
        dampening: 0,
        skylight_down: true,
        shape_occlusion: false,
        can_occlude: full,
        solid_render: full,
        hardness: 1.0,
        requires_tool: false,
        replaceable: !full,
        random_ticks: false,
        block_entity: false,
        render_shape: RenderShape::Model,
        destroy_overlay: true,
        full_collision: full,
        friction: 0.6,
        explosion_resistance: 1.0,
        item: Arc::from(name),
        pick_item: Arc::from(name),
        sounds: Sounds {
            volume: 1.0,
            pitch: 1.0,
            break_sound: sound.clone(),
            step: sound.clone(),
            place: sound.clone(),
            hit: sound.clone(),
            fall: sound,
        },
        fluid: Fluid::None,
        fluid_level: 0,
        fluid_falling: false,
        waterlogged: false,
        random_offset: false,
        outline_offset: false,
        spawn_terrain_particles: true,
        legacy_solid: full,
        sturdy_full: 0,
        classes: Arc::from([]),
        outline: Arc::from([]),
        outline_edges: Arc::from([]),
        map_color: 0,
    }
}

/// A flat world for the golem summon: grass at y 0, air above, so every
/// drawn column offers the same feet position at y 1.
struct GolemFlat {
    facts: BlockFacts,
    data: crate::mobs::data::MobData,
}
impl GolemFlat {
    fn new() -> Self {
        let facts = BlockFacts {
            states: vec![
                flat_state("minecraft:air", false),
                flat_state("minecraft:grass_block", true),
            ]
            .into(),
            air: BlockStateId(0),
            woods: Default::default(),
            sign_texts: Default::default(),
            experience: Default::default(),
            contacts: Default::default(),
        };
        let data = crate::mobs::data::MobData::fallback(&facts);
        Self { facts, data }
    }
}
impl crate::mobs::spawn_rules::SpawnLevel for GolemFlat {
    fn state(&self, _: i32, y: i32, _: i32) -> BlockStateId {
        if y == 0 {
            BlockStateId(1)
        } else {
            BlockStateId(0)
        }
    }
    fn facts(&self) -> &BlockFacts {
        &self.facts
    }
    fn mob_data(&self) -> &crate::mobs::data::MobData {
        &self.data
    }
    fn block_tag(&self, _: &str, _: &str) -> bool {
        false
    }
    fn biome_tag(&self, _: &str, _: i32, _: i32, _: i32) -> bool {
        false
    }
    fn sky_light(&self, _: i32, _: i32, _: i32) -> i32 {
        15
    }
    fn block_light(&self, _: i32, _: i32, _: i32) -> i32 {
        0
    }
    fn sky_darken(&self) -> i32 {
        0
    }
    fn thundering(&self) -> bool {
        false
    }
    fn sea_level(&self) -> i32 {
        63
    }
    fn world_surface(&self, _: i32, _: i32) -> i32 {
        1
    }
    fn peaceful(&self) -> bool {
        false
    }
    fn dimension_type(&self) -> &horizon_world::dimension_type::DimensionFacts {
        horizon_world::dimension_type::DimensionFacts::vanilla("minecraft:overworld").unwrap()
    }
    fn surface_slime_chance(&self, _: i32, _: i32, _: i32) -> f32 {
        0.0
    }
    fn world_seed(&self) -> i64 {
        0
    }
    fn player_near(&self, _: f64, _: f64, _: f64, _: f64) -> bool {
        false
    }
}

/// The feet positions `SpawnUtil.trySpawnMob` draws from a level random
/// seeded `seed` on the flat world, in vanilla's order per attempt
/// (dx, dz, then the created golem's yaw): the independent expectation
/// the summon is checked against.
fn golem_columns(seed: i64) -> Vec<[i32; 3]> {
    let mut rng = LegacyRandom::new(seed);
    (0..10)
        .map(|_| {
            let dx = rng.next_int_bound(17).unwrap() - 8;
            let dz = rng.next_int_bound(17).unwrap() - 8;
            let _ = rng.next_float();
            [dx, 1, dz]
        })
        .collect()
}

fn golem_at([x, y, z]: [i32; 3]) -> Vec3 {
    Vec3::new(f64::from(x) + 0.5, f64::from(y), f64::from(z) + 0.5)
}

/// The summoned golem's box at a feet position (1.4 wide, 2.7 tall).
fn golem_box([x, y, z]: [i32; 3]) -> Aabb {
    Aabb::new(
        Vec3::new(
            f64::from(x) + 0.5 - 0.7,
            f64::from(y),
            f64::from(z) + 0.5 - 0.7,
        ),
        Vec3::new(
            f64::from(x) + 0.5 + 0.7,
            f64::from(y) + 2.7,
            f64::from(z) + 0.5 + 0.7,
        ),
    )
}

fn summon_with(seed: i64, blockers: &[Aabb]) -> (Option<Vec3>, usize) {
    let level = GolemFlat::new();
    let created = Cell::new(0);
    let mut rng = LegacyRandom::new(seed);
    let at = summon_golem(
        &level,
        [0, 1, 0],
        blockers,
        1.4,
        2.7,
        &mut rng,
        |_rng, at, _yaw| {
            created.set(created.get() + 1);
            at
        },
    );
    (at, created.get())
}

/// `IronGolem.checkSpawnObstruction`'s last conjunct: a column whose box
/// meets a blocking entity is discarded after its golem is created, and
/// the next attempt summons; all ten blocked, no golem.
#[test]
fn a_blocked_golem_candidate_is_discarded_and_a_later_attempt_summons() {
    let seed = 42;
    let columns = golem_columns(seed);
    let first = columns[0];
    let (at, created) = summon_with(seed, &[]);
    assert_eq!(at, Some(golem_at(first)));
    assert_eq!(created, 1);

    let blocker = golem_box(first);
    let later = columns
        .iter()
        .skip(1)
        .copied()
        .find(|c| !golem_box(*c).intersects(blocker))
        .expect("a later unblocked column within ten attempts");
    let (at, created) = summon_with(seed, &[blocker]);
    assert_eq!(at, Some(golem_at(later)));
    assert!(
        created >= 2,
        "the blocked attempt was created and discarded"
    );

    let everywhere = Aabb::new(Vec3::new(-20.0, 0.0, -20.0), Vec3::new(20.0, 5.0, 20.0));
    let (at, created) = summon_with(seed, &[everywhere]);
    assert_eq!(at, None);
    assert_eq!(created, 10);
}

fn memory_fixture() -> Mob {
    let mut m = villager();
    super::super::villager_brain::init(&mut m, 0, 0, 1);
    let mm = &mut ext_mut(&mut m).brain.as_mut().unwrap().mem;
    mm.golem_detected_recently.set_ttl(true, 42);
    mm.last_slept.set_ttl(101, 17);
    mm.last_woken.set(202);
    mm.last_worked_at_poi.set_ttl(303, 7);
    mm.potential_job_site.set_ttl([4, 5, 6], 9);
    m
}

#[test]
fn villager_memory_nbt_shape() {
    let m = memory_fixture();
    let mut entries = Vec::new();
    write_memories(&m, &mut entries);
    let actual = Tag::compound(entries);
    let expected = Tag::compound([
        (
            "minecraft:golem_detected_recently",
            Tag::compound([("value", Tag::Byte(1)), ("ttl", Tag::Long(42))]),
        ),
        (
            "minecraft:last_slept",
            Tag::compound([("value", Tag::Long(101)), ("ttl", Tag::Long(17))]),
        ),
        (
            "minecraft:last_woken",
            Tag::compound([("value", Tag::Long(202))]),
        ),
        (
            "minecraft:potential_job_site",
            Tag::compound([
                (
                    "value",
                    Tag::compound([
                        ("dimension", Tag::String("minecraft:overworld".into())),
                        ("pos", Tag::IntArray(vec![4, 5, 6])),
                    ]),
                ),
                ("ttl", Tag::Long(9)),
            ]),
        ),
    ]);
    assert_eq!(actual, expected);
}

/// `Villager.readAdditionalSaveData` reads `FoodLevel` with `getByteOr`:
/// an int is narrowed (`(byte)(value & 255)`), so 300 is 44 and 200 -56.
#[test]
fn a_villagers_food_level_is_narrowed_to_a_byte() {
    for (saved, expected) in [
        (Tag::Int(300), 44),
        (Tag::Int(200), -56),
        (Tag::Byte(12), 12),
    ] {
        let mut loaded = villager();
        read_nbt(&mut loaded, &Tag::compound([("FoodLevel", saved)]));
        assert_eq!(ext(&loaded).unwrap().food_level, expected);
    }
}

#[test]
fn villager_memory_round_trip() {
    let m = memory_fixture();
    let mut entries = Vec::new();
    write_memories(&m, &mut entries);
    entries.push((
        "minecraft:last_worked_at_poi",
        Tag::compound([("value", Tag::Long(303)), ("ttl", Tag::Long(7))]),
    ));
    let tag = Tag::compound([(
        "Brain",
        Tag::compound([("memories", Tag::compound(entries))]),
    )]);
    let mut loaded = villager();
    read_nbt(&mut loaded, &tag);
    super::super::villager_brain::init(&mut loaded, 500, 0, 1);
    let mm = &mut ext_mut(&mut loaded).brain.as_mut().unwrap().mem;
    assert_eq!(
        (
            mm.golem_detected_recently.value(),
            mm.golem_detected_recently.ttl()
        ),
        (Some(true), 42)
    );
    assert_eq!(
        (mm.last_slept.value(), mm.last_slept.ttl()),
        (Some(101), 17)
    );
    assert_eq!(
        (mm.last_woken.value(), mm.last_woken.ttl()),
        (Some(202), i64::MAX)
    );
    assert_eq!(
        (mm.last_worked_at_poi.value(), mm.last_worked_at_poi.ttl()),
        (None, i64::MAX)
    );
    assert_eq!(
        (mm.potential_job_site.value(), mm.potential_job_site.ttl()),
        (Some([4, 5, 6]), 9)
    );
    for _ in 0..42 {
        mm.golem_detected_recently.tick();
    }
    assert!(mm.golem_detected_recently.present());
    mm.golem_detected_recently.tick();
    assert!(!mm.golem_detected_recently.present());
}

/// On its own random, a villager's brain tick leaves the level random alone and takes no draw
/// from the villager's entity random that the level random's tick would not take.
#[test]
#[ignore = "daily"]
fn own_random_brain_tick_keeps_the_entity_random_sequence() {
    let ran = crate::mobs::world::with_test_world(&[], |w, types| {
        let make = || {
            Mob::new(
                1,
                Arc::new(types.types["minecraft:villager"].clone()),
                Vec3::new(0.5, 64.0, 0.5),
                0.0,
            )
        };
        let (mut shared, mut own) = (make(), make());
        let (mut level_shared, mut level_own) = (
            crate::health::TestLevel::new(9),
            crate::health::TestLevel::new(9),
        );
        tick_brain_with(
            false,
            &mut shared,
            w,
            &mut level_shared.level(),
            &mut Vec::new(),
        );
        tick_brain_with(true, &mut own, w, &mut level_own.level(), &mut Vec::new());
        assert_eq!(
            level_own.random().next_long(),
            LegacyRandom::new(9).next_long(),
            "the level random is not drawn from"
        );
        assert_eq!(own.random.next_long(), shared.random.next_long());
    });
    assert!(ran, "vanilla data is missing");
}

fn villager() -> Mob {
    use crate::mobs::{Anim, Brain, Flags, MobType, Part, Species};
    let kind = Arc::new(MobType {
        shadow: None,
        id: "minecraft:villager".into(),
        species: Species::Villager,
        width: 0.6,
        height: 1.95,
        eye_height: 1.62,
        category: "misc".into(),
        max_health: 20.0,
        speed: 0.5,
        flying_speed: 0.02,
        attack_damage: 0.0,
        attack_knockback: 0.0,
        follow_range: 48.0,
        step_height: 0.6,
        armor: 0.0,
        armor_toughness: 0.0,
        knockback_resistance: 0.0,
        jump_strength: 0.42,
        spawn_reinforcements: 0.0,
        attributes: Arc::default(),
        item_stack_limits: Default::default(),
        attribute_bounds: Default::default(),
        gravity: 0.08,
        safe_fall_distance: 3.0,
        fall_damage_multiplier: 1.0,
        water_efficiency: 0.0,
        water_slowdown: 0.8,
        air_speed: 0.02,
        baby_scale: 0.5,
        always_baby: false,
        experience_multiplier: 1.0,
        head_rot_speed: 10.0,
        max_head_x_rot: 40.0,
        max_head_y_rot: 75.0,
        ambient_interval: 80,
        flags: Flags::default(),
        model: Arc::new(Part::parse("root", &serde_json::json!({}))),
        layers: Default::default(),
        texture: String::new(),
        brain: Brain::Passive,
        anim: Anim::Villager,
        sounds: [""; 3],
        sound_overrides: Default::default(),
        food: Arc::default(),
        tempt: Arc::default(),
        passenger_attachments: Vec::new(),
    });
    Mob::new(1, kind, Vec3::ZERO, 0.0)
}
#[test]
fn waking_faces_the_bed_and_resets_pitch_without_moving_the_chosen_position() {
    let mut m = villager();
    m.yaw = -25.0;
    m.head_pitch = 23.0;
    let stand = Vec3::new(3.5, 200.0, 6.5);
    set_wake_pose(&mut m, [2, 200, 6], stand, None);
    // Fresh official 26.3 occupied-bed interaction.
    assert_eq!(m.yaw, 89.99999);
    assert_eq!(m.head_pitch, 0.0);
    assert_eq!(m.position, stand);
}
/// A sleeper's box is 0.2 high, but `LivingEntityRenderer` moves it
/// toward the foot of the bed by its standing eye height, so its head
/// lies on the pillow.
#[test]
fn a_sleeper_lies_by_its_standing_eye_height() {
    let mut m = villager();
    m.extra.ints[1] = bed_facing_code(Some("east"));
    assert!(sleeping(&m));
    assert_eq!(m.eye_height(), f64::from(0.2_f32));
    assert_eq!(m.awake_dims().2, f64::from(1.62_f32));
}
/// `LivingEntity.add/readAdditionalSaveData`: a sleeper is saved with
/// its bed (`sleeping_pos`) and loads asleep in it.
#[test]
fn a_sleeper_is_saved_asleep_in_its_bed() {
    let mut m = villager();
    m.extra.ints[1] = bed_facing_code(Some("north"));
    ext_mut(&mut m).sleeping_pos = Some([3, 64, -7]);
    let mut map = horizon_core::nbt::Compound::new();
    write_nbt(&m, &mut map);
    let mut loaded = villager();
    read_nbt(&mut loaded, &Tag::Compound(map));
    assert!(sleeping(&loaded));
    assert_eq!(sleeping_pos(&loaded), Some([3, 64, -7]));
    let mut awake = villager();
    let mut map = horizon_core::nbt::Compound::new();
    write_nbt(&awake, &mut map);
    assert!(!map.contains_key(&"sleeping_pos".into()));
    read_nbt(&mut awake, &Tag::Compound(map));
    assert!(!sleeping(&awake));
}
#[test]
fn saved_sleeping_position_follows_live_state_over_stale_input() {
    for asleep in [false, true] {
        let mut m = villager();
        if asleep {
            m.extra.ints[1] = bed_facing_code(Some("north"));
            ext_mut(&mut m).sleeping_pos = Some([3, 64, -7]);
        }
        let expected = asleep.then_some(Tag::IntArray(vec![3, 64, -7]));
        for stale in [false, true] {
            let mut map = horizon_core::nbt::Compound::new();
            map.insert("h232_control".into(), Tag::Int(42));
            if stale {
                map.insert("sleeping_pos".into(), Tag::IntArray(vec![9, 90, 9]));
            }
            write_nbt(&m, &mut map);
            assert_eq!(map.get(&"sleeping_pos".into()), expected.as_ref());
            assert_eq!(map.get(&"h232_control".into()), Some(&Tag::Int(42)));
        }
        let saved = crate::entity_nbt::mob_to_nbt(&m, [0; 4], None, None, |_| None);
        assert_eq!(saved.get("sleeping_pos"), expected.as_ref());
    }
}
/// `Villager.setUnhappy` -> `Mob.makeSound(VILLAGER_NO)` plays with
/// `LivingEntity.getVoicePitch`: a baby is pitched about 1.5, an adult 1.0.
#[test]
fn the_unhappy_sound_uses_the_voice_pitch() {
    let sound_pitch = |age: i32| {
        let mut m = villager();
        m.extra.age = age;
        let mut events = Vec::new();
        set_unhappy(&mut m, &mut events);
        match events[0] {
            MobEvent::Sound(_, _, _, pitch) => pitch,
            _ => panic!("expected a sound"),
        }
    };
    assert!((0.8..=1.2).contains(&sound_pitch(0)));
    assert!((1.3..=1.7).contains(&sound_pitch(-24000)));
}
#[test]
fn a_new_profession_rolls_new_offers() {
    let mut m = villager();
    set_profession(&mut m, profession_table(), 1);
    // Offers made for the first profession.
    m.extra.trade.get_or_insert_default().unset = false;
    // The same profession keeps them.
    set_profession(&mut m, profession_table(), 1);
    assert!(!m.extra.trade.as_ref().unwrap().unset);
    // A new one forgets them (offers = null), so the next getOffers
    // (ensure_offers) rolls the new profession's trades.
    set_profession(&mut m, profession_table(), 2);
    let t = m.extra.trade.as_ref().unwrap();
    assert!(t.offers.is_empty());
    assert!(t.unset);
    assert_eq!(m.extra.profession.index().unwrap_or(0), 2);
}
/// The reported sequence: a villager works at a bench, the bench is
/// destroyed (its job site is gone, so `ResetProfession` makes it
/// unemployed) and it takes another bench's job. The new profession's
/// trades are offered again.
///
/// `Villager.setVillagerData` drops the offers (`offers = null`) when the
/// profession changes, so `AbstractVillager.getOffers` rolls the new
/// profession's trade set the next time the offers are asked for. A
/// villager that keeps its old offers marked as made never trades again:
/// it shakes its head instead of opening the trading menu.
#[test]
fn a_villager_that_loses_its_job_site_offers_its_new_profession_trades() {
    let mut m = villager();
    // The composter's job: the villager is a farmer.
    set_profession(&mut m, profession_table(), 5);
    assert_eq!(m.extra.profession.index().unwrap_or(0), 5);
    // Its trades were made, so the offers are there.
    let trade = m.extra.trade.get_or_insert_default();
    trade.unset = false;
    trade.offers = vec![crate::merchant::MerchantOffer {
        base_cost_a: crate::merchant::ItemCost {
            stack: ItemStack::new("minecraft:wheat", 20),
        },
        cost_b: None,
        result: ItemStack::new("minecraft:emerald", 1),
        uses: 0,
        max_uses: 16,
        reward_exp: true,
        special_price_diff: 0,
        demand: 0,
        price_multiplier: 0.0,
        xp: 1,
    }];
    // The work bench is destroyed: the job site is gone, so the villager
    // is unemployed and its offers are dropped (`offers = null`).
    set_profession(&mut m, profession_table(), usize::from(NONE));
    let t = m.extra.trade.as_ref().unwrap();
    assert!(t.offers.is_empty());
    assert!(t.unset);
    // It takes the smithing table's job. The new profession's trades are
    // rolled by the next `getOffers` (ensure_offers).
    set_profession(&mut m, profession_table(), 13);
    let t = m.extra.trade.as_ref().unwrap();
    assert!(t.offers.is_empty());
    assert!(t.unset);
    assert_eq!(m.extra.profession.index().unwrap_or(0), 13);
}

fn stack(item: &str, count: u32) -> ItemStack {
    ItemStack::new(item, count)
}
/// The registry these fixtures' villagers live with: vanilla's four foods.
fn vanilla_food() -> Items {
    crate::test_resources::villager_food_items(&crate::test_resources::VANILLA_VILLAGER_FOOD)
}
#[test]
fn eating_fills_the_food_level_then_digests() {
    let items = &vanilla_food();
    let mut e = Ext {
        inventory: vec![stack("minecraft:bread", 3), stack("minecraft:carrot", 5)],
        ..Default::default()
    };
    assert_eq!(e.food_in_inventory(items), 17);
    // Hungry below 12: three breads fill it exactly, then 12 digest away.
    e.eat_and_digest(items);
    assert_eq!(e.food_level, 0);
    // The carrots stay in their own slot.
    assert_eq!(e.inventory[0].count, 0);
    assert_eq!(e.inventory[1].count, 5);
    // Five carrots are not enough to be full again, and are all eaten.
    e.eat_and_digest(items);
    assert_eq!(e.food_level, 5 - 12);
    assert!(e.inventory.is_empty());
}
#[test]
fn willingness_to_breed_needs_twelve_food_points() {
    let items = &vanilla_food();
    let mut e = Ext::default();
    assert!(e.wants_more_food(items) && !e.has_excess_food(items));
    e.inventory.push(stack("minecraft:bread", 6));
    assert!(e.has_excess_food(items) && !e.wants_more_food(items));
    e.food_level = -5;
    assert_eq!(e.food_level + e.food_in_inventory(items), 19);
}
#[test]
fn the_inventory_has_eight_stacking_slots() {
    let mut e = Ext::default();
    assert!(e.add_item(stack("minecraft:bread", 100), 64).is_none());
    assert_eq!(e.inventory.len(), 2);
    assert_eq!(e.inventory[0].count, 64);
    for i in 0..6 {
        assert!(
            e.add_item(stack(&format!("minecraft:item_{i}"), 1), 64)
                .is_none()
        );
    }
    assert_eq!(e.inventory.len(), 8);
    // Full: another kind is refused, the same kind tops up the stack.
    assert!(!e.can_add(&stack("minecraft:stick", 1), 64));
    let left = e.add_item(stack("minecraft:bread", 40), 64).unwrap();
    assert_eq!(left.count, 40 - 28);
}
/// `SimpleContainer.setItem` and `addItem`: a slot that empties leaves the others where they are, the
/// next stack takes the first empty one, and `storeAsItemList` leaves the empty ones out.
#[test]
fn an_emptied_slot_keeps_the_later_stacks_in_place() {
    let counts = |inventory: &[ItemStack]| inventory.iter().map(|s| s.count).collect::<Vec<_>>();
    let mut carried: Vec<_> = (1..=8)
        .map(|n| stack(&format!("minecraft:item_{n}"), n))
        .collect();
    let stick = stack("minecraft:stick", 2);
    assert!(!container_can_add(&carried, &stick, 64, 8));
    put_container_slot(&mut carried, 2, None);
    assert_eq!(counts(&carried), [1, 2, 0, 4, 5, 6, 7, 8]);
    let horizon_core::nbt::Tag::List(saved) = carried_nbt(&carried) else {
        panic!("a list of stacks");
    };
    assert_eq!(saved.len(), 7);
    assert!(container_can_add(&carried, &stick, 64, 8));
    assert!(add_to_container(&mut carried, stick, 64, 8).is_none());
    assert_eq!(
        (&*carried[2].item, carried[2].count),
        ("minecraft:stick", 2)
    );
    // The empty slots at the end are not kept, and a later slot can be filled first.
    for slot in 1..8 {
        put_container_slot(&mut carried, slot, None);
    }
    assert_eq!(counts(&carried), [1]);
    put_container_slot(&mut carried, 3, Some(stack("minecraft:bread", 9)));
    assert_eq!(counts(&carried), [1, 0, 0, 9]);
}
#[test]
fn half_stacks_are_thrown() {
    let mut e = Ext {
        inventory: vec![
            stack("minecraft:bread", 10),
            stack("minecraft:wheat", 50),
            stack("minecraft:wheat", 20),
        ],
        ..Default::default()
    };
    let max = |_: &str| 64;
    // Bread is under half a stack and under 24: nothing.
    assert!(
        e.take_half_stack(|s| &*s.item == "minecraft:bread", max)
            .is_none()
    );
    // 50 wheat is over half a stack: 25 go.
    let t = e
        .take_half_stack(|s| &*s.item == "minecraft:wheat", max)
        .unwrap();
    assert_eq!(t.count, 25);
    assert_eq!(e.count_item("minecraft:wheat"), 25 + 20);
}
#[test]
fn golems_need_sleep_and_no_golem_nearby() {
    let mut e = Ext::default();
    assert!(!e.wants_golem(100));
    e.last_slept = Some(0);
    assert!(e.wants_golem(23_999));
    assert!(!e.wants_golem(24_000));
    e.last_slept = Some(1000);
    e.golem_until = 2000 + 599;
    assert!(!e.wants_golem(2500));
    assert!(e.wants_golem(2700));
}
#[test]
fn gossip_decays_once_a_day_and_heard_gossip_waits() {
    let player = [1, 2, 3, 4];
    let mut e = Ext::default();
    e.gossips
        .add(player, crate::gossip::GossipType::MajorNegative, 25);
    e.maybe_decay(100);
    assert_eq!(e.last_gossip_decay, 100);
    e.maybe_decay(24_099);
    assert_eq!(
        e.gossips
            .get(player, crate::gossip::GossipType::MajorNegative),
        25
    );
    e.maybe_decay(24_100);
    assert_eq!(
        e.gossips
            .get(player, crate::gossip::GossipType::MajorNegative),
        15
    );
    e.last_gossip_time = 5000;
    assert!(!e.can_gossip(5100));
    assert!(e.can_gossip(6200));
    assert!(e.can_gossip(4000));
}
/// `TradeWithVillager.tick` throws by `ItemStack.has(VILLAGER_FOOD)`: a
/// stack whose component is present is thrown at any nutrition -- a
/// 0-nutrition definition, a stack patched with the component -- where
/// a nutrition test would keep both.
#[test]
fn a_meeting_throws_stacks_carrying_villager_food_at_any_nutrition() {
    let items = crate::test_resources::villager_food_items(&[
        ("minecraft:bread", 4),
        ("minecraft:carrot", 0),
    ]);
    let thrown_of = |first: ItemStack| {
        let mut a = villager();
        let mut b = villager();
        b.id = 2;
        ext_mut(&mut a).inventory = vec![first, stack("minecraft:bread", 10)];
        let mut mobs: crate::join_seq::JoinList<Mob> = [a, b].into_iter().collect();
        meet(&mut mobs, 0, 1, 10_000, &items, profession_table()).thrown
    };
    let thrown = thrown_of(stack("minecraft:carrot", 50));
    assert_eq!(thrown.len(), 1, "the 0-nutrition carrot stack goes");
    assert_eq!(&*thrown[0].item, "minecraft:carrot");
    assert_eq!(thrown[0].count, 25);

    let mut patched = stack("minecraft:stick", 50);
    patched.data_mut().set_other(
        "minecraft:villager_food",
        Some(Tag::compound(vec![(
            "nutrition",
            horizon_core::nbt::Tag::Int(0),
        )])),
    );
    let thrown = thrown_of(patched);
    assert_eq!(thrown.len(), 1, "the patched stick stack goes");
    assert_eq!(&*thrown[0].item, "minecraft:stick");
    assert_eq!(thrown[0].count, 25);
}

#[test]
fn villager_food_values() {
    let items = &vanilla_food();
    assert_eq!(food_points(items, "minecraft:bread"), 4);
    assert_eq!(food_points(items, "minecraft:beetroot"), 1);
    assert_eq!(food_points(items, "minecraft:apple"), 0);
}
/// A villager's snapshot counts its food by the registry it is taken with:
/// another registry built since, or alongside, never answers for it.
#[test]
fn a_snapshot_counts_food_by_its_own_registry() {
    let vanilla = vanilla_food();
    let starved = crate::test_resources::villager_food_items(&[("minecraft:bread", 0)]);
    let mut m = villager();
    ext_mut(&mut m).inventory.push(stack("minecraft:bread", 3));
    let fed = m.seen(None, &vanilla);
    let hungry = m.seen(None, &starved);
    assert_eq!(fed.villager.as_ref().map(|v| v.food_points), Some(12));
    assert!(fed.in_love && !fed.villager.unwrap().wants_more_food());
    assert_eq!(hungry.villager.as_ref().map(|v| v.food_points), Some(0));
    assert!(!hungry.in_love && hungry.villager.unwrap().wants_more_food());
    assert!(can_breed(&m, &vanilla) && !can_breed(&m, &starved));
}

#[test]
fn villager_data_finalized_matches_vanilla_load_and_save() {
    let finalized_byte = |m: &Mob| {
        crate::entity_nbt::mob_to_nbt(m, [1, 2, 3, 4], None, None, |_| None)
            .get("VillagerDataFinalized")
            .cloned()
    };
    let mut bare = villager();
    assert_eq!(finalized_byte(&bare), Some(Tag::Byte(0)));
    let empty = horizon_core::nbt::parse_snbt("{NoAI:1b}").unwrap().0;
    read_nbt(&mut bare, &empty);
    assert_eq!(finalized_byte(&bare), Some(Tag::Byte(0)));

    let with_data = horizon_core::nbt::parse_snbt("{VillagerData:{}}")
        .unwrap()
        .0;
    read_nbt(&mut bare, &with_data);
    assert_eq!(finalized_byte(&bare), Some(Tag::Byte(1)));

    let mut flagged = villager();
    let flag_tag = horizon_core::nbt::parse_snbt("{VillagerDataFinalized:1b}")
        .unwrap()
        .0;
    read_nbt(&mut flagged, &flag_tag);
    assert_eq!(finalized_byte(&flagged), Some(Tag::Byte(1)));
}
