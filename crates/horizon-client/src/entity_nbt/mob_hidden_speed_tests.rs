use super::*;
use crate::mobs::{Species, sensor_scan_tests::kind};
fn types() -> HashMap<String, Arc<MobType>> {
    let mut pig = (*kind()).clone();
    pig.id = "minecraft:pig".into();
    pig.species = Species::Pig;
    HashMap::from([("minecraft:pig".to_owned(), Arc::new(pig))])
}
fn saved(m: &Mob) -> Tag {
    mob_to_nbt(m, [202, 0, 0, 1], None, None, |_| None)
}
/// `LivingEntity`'s impulse context saves whole: a mob loaded with a
/// grace and an impact point keeps both, saving writes both back, and
/// a context that has since ended leaves no stale impact key behind
/// even when the save starts from the compound it was loaded with.
#[test]
fn a_saved_impulse_context_comes_back_and_an_ended_one_leaves_no_impact_point() {
    let input = horizon_core::nbt::parse_snbt(r#"{id:"minecraft:pig",Pos:[2.5d,200d,4.5d],Health:10f,current_impulse_context_reset_grace_time:17,current_explosion_impact_pos:[1.5d,60.0d,-2.5d]}"#).unwrap().0;
    let mut m = mob_from_nbt(&input, &types(), 7, None).unwrap();
    assert_eq!(m.impulse_grace_time, 17);
    assert_eq!(
        m.impulse_impact_pos,
        Some(Vec3::new(1.5, 60.0, -2.5)),
        "the impact point loads with the grace"
    );
    let tag = saved(&m);
    assert_eq!(
        tag.get("current_impulse_context_reset_grace_time"),
        Some(&Tag::Int(17))
    );
    assert_eq!(
        read_doubles::<3>(tag.get("current_explosion_impact_pos")),
        Some([1.5, 60.0, -2.5]),
        "and saves back beside it"
    );
    m.impulse_impact_pos = None;
    let tag = mob_to_nbt(&m, [202, 0, 0, 1], Some(&input), None, |_| None);
    assert_eq!(
        tag.get("current_explosion_impact_pos"),
        None,
        "an ended context drops the raw compound's stale impact point"
    );
}
#[test]
fn loaded_speed_fallback_survives_a_no_raw_save() {
    let input = horizon_core::nbt::parse_snbt(r#"{id:"minecraft:pig",UUID:[I;202,0,0,1],Pos:[2.5d,200d,4.5d],Health:10f,NoAI:1b,NoGravity:1b,active_effects:[{id:"minecraft:speed",amplifier:1b,duration:40,show_icon:1b,hidden_effect:{duration:200,ambient:1b,show_particles:0b,show_icon:0b}}]}"#).unwrap().0;
    let m = mob_from_nbt(&input, &types(), 7, None).unwrap();
    assert_eq!(m.id, 7);
    assert_eq!(m.kind.id, "minecraft:pig");
    assert!(m.no_ai && m.no_gravity);
    assert_eq!(m.health, 10.0);
    assert_eq!(
        m.extra
            .effects
            .iter()
            .map(|e| (e.id, e.duration, e.amplifier))
            .collect::<Vec<_>>(),
        [("minecraft:speed", 40, 1)]
    );
    let tag = saved(&m);
    let hidden = tag
        .get("active_effects")
        .and_then(|t| match t {
            Tag::List(v) => v.first(),
            _ => None,
        })
        .and_then(|e| e.get("hidden_effect"));
    assert_eq!(
        hidden.and_then(|t| t.get("duration")),
        Some(&Tag::Int(200)),
        "real decoder must retain weaker duration without raw input"
    );
}
/// `ItemBasedSteering.save`/`load` (26.4): the steerable's boost state is
/// always saved, and the total only stands while boosting.
#[test]
fn pig_steering_boost_state_saves_and_loads() {
    let boosting = horizon_core::nbt::parse_snbt(r#"{id:"minecraft:pig",UUID:[I;202,0,0,1],Pos:[2.5d,200d,4.5d],item_based_steering:{boosting:1b,boost_time:37,boost_time_total:500}}"#).unwrap().0;
    let m = mob_from_nbt(&boosting, &types(), 7, None).unwrap();
    assert_eq!((m.extra.counter, m.extra.counter2), (37, 500));
    let steering = saved(&m).get("item_based_steering").unwrap().clone();
    assert_eq!(steering.get("boosting"), Some(&Tag::Byte(1)));
    assert_eq!(steering.get("boost_time"), Some(&Tag::Int(37)));
    assert_eq!(steering.get("boost_time_total"), Some(&Tag::Int(500)));
    // Not boosting: the saved total is dropped on load, as vanilla's.
    let resting = horizon_core::nbt::parse_snbt(r#"{id:"minecraft:pig",UUID:[I;202,0,0,1],Pos:[2.5d,200d,4.5d],item_based_steering:{boosting:0b,boost_time:9,boost_time_total:500}}"#).unwrap().0;
    let m = mob_from_nbt(&resting, &types(), 7, None).unwrap();
    assert_eq!((m.extra.counter, m.extra.counter2), (9, 0));
    let steering = saved(&m).get("item_based_steering").unwrap().clone();
    assert_eq!(steering.get("boosting"), Some(&Tag::Byte(0)));
    assert_eq!(steering.get("boost_time"), Some(&Tag::Int(9)));
    assert_eq!(steering.get("boost_time_total"), Some(&Tag::Int(0)));
    // Absent on load: saved with the resting defaults.
    let plain = horizon_core::nbt::parse_snbt(
        r#"{id:"minecraft:pig",UUID:[I;202,0,0,1],Pos:[2.5d,200d,4.5d]}"#,
    )
    .unwrap()
    .0;
    let m = mob_from_nbt(&plain, &types(), 7, None).unwrap();
    let steering = saved(&m).get("item_based_steering").unwrap().clone();
    assert_eq!(steering.get("boosting"), Some(&Tag::Byte(0)));
    assert_eq!(steering.get("boost_time"), Some(&Tag::Int(0)));
    assert_eq!(steering.get("boost_time_total"), Some(&Tag::Int(0)));
}
#[test]
fn base_fields_save_with_their_vanilla_tag_types() {
    let raw = horizon_core::nbt::parse_snbt("{Fire:40000,Air:-1,PortalCooldown:0b}")
        .unwrap()
        .0;
    let base = Base {
        id: "minecraft:pig",
        uuid: [202, 0, 0, 1],
        position: horizon_core::geometry::Vec3::new(2.5, 200.0, 4.5),
        motion: horizon_core::geometry::Vec3::ZERO,
        rotation: [0.0, 0.0],
        on_ground: false,
        fall_distance: 0.0,
    };
    let tag = base.tag(Some(&raw));
    assert_eq!(tag.get("Fire"), Some(&Tag::Short(-25536)));
    assert_eq!(tag.get("Air"), Some(&Tag::Short(-1)));
    assert_eq!(tag.get("PortalCooldown"), Some(&Tag::Int(0)));
    // A negative fractional float floors (FloatTag.intValue), it does
    // not round toward zero.
    let raw = horizon_core::nbt::parse_snbt("{Fire:-1.5f,PortalCooldown:-1.5}")
        .unwrap()
        .0;
    let tag = base.tag(Some(&raw));
    assert_eq!(tag.get("Fire"), Some(&Tag::Short(-2)));
    assert_eq!(tag.get("PortalCooldown"), Some(&Tag::Int(-2)));
}
// Added after the frozen old proof: modeled mutation and stale raw controls.
#[test]
fn fallback_model_wins_over_stale_raw_and_clears_without_resurrection() {
    let input = horizon_core::nbt::parse_snbt(r#"{id:"minecraft:pig",Pos:[2.5d,200d,4.5d],Tags:["untouched"],active_effects:[{id:"minecraft:speed",amplifier:1b,duration:40,hidden_effect:{duration:200,ambient:1b,show_particles:0b,show_icon:0b}}]}"#).unwrap().0;
    let mut m = mob_from_nbt(&input, &types(), 7, None).unwrap();
    let h = &m.extra.effect_chains[0];
    assert_eq!(
        (
            h.id,
            h.duration,
            h.amplifier,
            h.ambient,
            h.visible,
            h.show_icon
        ),
        ("minecraft:speed", 200, 0, true, false, false)
    );
    m.extra.effect_chains[0].duration = 123;
    m.extra.effects[0].duration = 30;
    let actual = mob_to_nbt(&m, [202, 0, 0, 1], Some(&input), None, |_| None);
    let first = |t: &Tag| match t.get("active_effects").unwrap() {
        Tag::List(v) => v[0].clone(),
        _ => panic!(),
    };
    assert_eq!(first(&actual).get("duration"), Some(&Tag::Int(30)));
    assert_eq!(
        first(&actual).get("hidden_effect").unwrap().get("duration"),
        Some(&Tag::Int(123))
    );
    assert_eq!(actual.get("Tags"), input.get("Tags"));
    m.extra.effect_chains.clear();
    for raw in [None, Some(&input)] {
        let actual = mob_to_nbt(&m, [202, 0, 0, 1], raw, None, |_| None);
        assert!(first(&actual).get("hidden_effect").is_none());
    }
}
