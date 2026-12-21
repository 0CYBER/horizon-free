use super::*;
use crate::mobs::sensor_scan_tests::kind;
use std::sync::Arc;

fn cod(id: u32) -> Mob {
    let mut kind = kind();
    let k = Arc::make_mut(&mut kind);
    k.id = "minecraft:cod".into();
    k.species = Species::Cod;
    Mob::new(id, kind, Vec3::ZERO, 0.0)
}
/// `Salmon.getDefaultDimensions` is `getSalmonScale()` applied to the whole
/// fish box: small 0.5, medium 1.0, large 1.5.
#[test]
fn a_salmon_box_follows_its_variant() {
    let mut k = kind();
    Arc::make_mut(&mut k).species = Species::Salmon;
    let mut m = Mob::new(1, k, Vec3::ZERO, 0.0);
    m.extra.variant = 1;
    let (w, h, e) = m.dims();
    let (bw, bh, be) = (w as f32, h as f32, e as f32);
    m.extra.variant = 0;
    assert_eq!(
        m.dims(),
        (
            f64::from(bw * 0.5),
            f64::from(bh * 0.5),
            f64::from(be * 0.5)
        ),
        "a small salmon is half the medium box"
    );
    m.extra.variant = 2;
    assert_eq!(
        m.dims(),
        (
            f64::from(bw * 1.5),
            f64::from(bh * 1.5),
            f64::from(be * 1.5)
        ),
        "a large salmon is half again"
    );
    // The medium variant is the type's box, unchanged.
    m.extra.variant = 1;
    assert_eq!(m.dims(), (w, h, e));
    // Salmon.Variant.DEFAULT: a salmon finalizeSpawn never sized is medium.
    let mut k = kind();
    Arc::make_mut(&mut k).species = Species::Salmon;
    assert_eq!(Mob::new(2, k, Vec3::ZERO, 0.0).dims(), (w, h, e));
}
/// `Squid.spawnInk`: 30 `sendParticles` calls with a count of 0 and a
/// speed of 0.1, so the server sends them (the clients scale the offset
/// by the speed). A client-only `ParticleAt` would never leave the server.
#[test]
fn a_squid_sends_its_ink_as_server_particles() {
    let mut k = kind();
    let k2 = Arc::make_mut(&mut k);
    k2.id = "minecraft:squid".into();
    k2.species = Species::Squid;
    let mut m = Mob::new(1, k, Vec3::new(0.0, 60.0, 0.0), 0.0);
    m.silent = true;
    spawn_ink(&mut m);
    let ink: Vec<_> = m
        .outbox
        .iter()
        .filter_map(|e| match e {
            MobEvent::LevelParticles {
                kind: "squid_ink",
                spread,
                speed,
                count: 0,
                ..
            } => Some((*spread, *speed)),
            _ => None,
        })
        .collect();
    assert_eq!(ink.len(), 30);
    assert!(ink.iter().all(|(_, speed)| *speed == f64::from(0.1f32)));
    // The offset is the unscaled direction: `0.3 + nextFloat * 2` long
    // for an adult, mostly downward, never already multiplied by 0.1.
    assert!(ink.iter().any(|(d, _)| d[1] < -0.3));
    assert!(
        !m.outbox
            .iter()
            .any(|e| matches!(e, MobEvent::ParticleAt { .. }))
    );
}
#[test]
fn school_sizes() {
    assert_eq!(max_school_size(Species::Cod), 8);
    assert_eq!(max_school_size(Species::TropicalFish), 8);
    assert_eq!(max_school_size(Species::Salmon), 5);
    // canBeFollowed: followers and room (schoolSize below the maximum).
    assert!(!can_be_followed(Species::Cod, 0));
    assert!(can_be_followed(Species::Cod, 6));
    assert!(!can_be_followed(Species::Cod, 7));
    assert!(!can_be_followed(Species::Salmon, 4));
}
#[test]
fn a_recruit_another_leader_took_stays_with_it() {
    let mut mobs: JoinList<_> = [cod(1), cod(2), cod(3)].into_iter().collect();
    start_following(&mut mobs, 3, 1);
    assert_eq!(mobs[2].extra.leader, Some(1));
    assert_eq!(mobs[0].extra.followers, 1);
    start_following(&mut mobs, 3, 2);
    assert_eq!(mobs[2].extra.leader, Some(1));
    assert_eq!(mobs[1].extra.followers, 0);
    // A dead leader's follower is free again.
    mobs[0].health = 0.0;
    start_following(&mut mobs, 3, 2);
    assert_eq!(mobs[2].extra.leader, Some(2));
    assert_eq!(mobs[1].extra.followers, 1);
}
#[test]
fn schooling_fish_draw_their_start_delay() {
    let mut m = cod(1);
    let start = FollowFlockLeader::next_start_tick(&mut m);
    assert!((100..=110).contains(&start));
}
