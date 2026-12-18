//! `NeutralMob`'s persistent anger: the absolute end time vanilla saves
//! (`anger_end_time`) beside Horizon's per-tick countdown (`Extra::anger`).

use super::{Mob, Species, Who};

/// `NeutralMob.isAngryAt(player)` for a player it may attack (`canAttack`,
/// `isValidPlayerTarget`): the player is its persistent anger target
/// (`angry_at`), or, with the `universal_anger` rule on
/// (`isAngryAtAllPlayers`), it is still angry with no anger target left.
/// Whatever it targets right now does not count.
pub fn angry_at_player(m: &Mob, universal_anger: bool) -> bool {
    m.extra.angry_at == Some(Who::Player)
        || (universal_anger
            && m.extra.anger > 0
            && m.extra.angry_at.is_none()
            && m.extra.angry_at_ref.is_none())
}

/// `NeutralMob.readPersistentAngerSaveData`: the anger runs until its end
/// time, so a mob that is loaded again is angry for what is left of it.
pub fn anger_left(anger_end: i64, game_time: i64) -> i32 {
    if anger_end <= 0 {
        return 0;
    }
    (anger_end - game_time).clamp(0, i64::from(i32::MAX)) as i32
}
/// The `NeutralMob`s whose anger is `Extra::anger`: they write and read
/// `anger_end_time` and `angry_at`. The bee keeps its own anger, and a
/// piglin's is a brain memory, not `NeutralMob`'s.
pub fn persistent_anger(s: Species) -> bool {
    matches!(
        s,
        Species::Wolf
            | Species::IronGolem
            | Species::PolarBear
            | Species::Enderman
            | Species::ZombifiedPiglin
    )
}
/// `NeutralMob.setTimeToRemainAngry` for a legacy `AngerTime` read at load
/// with no clock at hand: the remaining ticks become an absolute end at the
/// level's game time. Taken once, so settling at admission (or a `/data`
/// merge) and again at the first tick never anchors it twice.
pub fn finish_load_anger(m: &mut Mob, game_time: i64) {
    if let Some(remaining) = m.extra.anger_time.take() {
        m.extra.anger_end = game_time.wrapping_add(remaining);
    }
}
/// `NeutralMob.readPersistentAngerSaveData`: the gameplay countdown restarts
/// from the end time just read, and the pair is remembered as untouched.
pub fn adopt_anger_end(m: &mut Mob, game_time: i64) {
    finish_load_anger(m, game_time);
    m.extra.anger = anger_left(m.extra.anger_end, game_time);
    m.extra.anger_stamp = Some((m.extra.anger, m.age));
}
/// Before a `NeutralMob`'s tick: a countdown nothing changed since the end
/// time was last settled runs from that end time, so ticks the mob missed (its
/// chunk out of the entity-ticking area) still count, as they do for vanilla's
/// `isAngry`. The countdown is what is left after the previous tick, so in
/// a mob ticked every tick nothing changes.
pub fn resume_anger(m: &mut Mob, game_time: i64) {
    if m.extra.anger_stamp == Some((m.extra.anger, m.age)) {
        m.extra.anger = anger_left(m.extra.anger_end, game_time - 1);
        m.extra.anger_stamp = Some((m.extra.anger, m.age));
    }
}
/// `NeutralMob.getPersistentAngerEndTime` at `game_time`, from Horizon's
/// countdown. Vanilla keeps an absolute end time that only
/// `setPersistentAngerEndTime` changes (`startPersistentAngerTimer`,
/// `stopBeingAngry`): it is not rewritten when it passes, and it does not move
/// while the mob is not ticked. So the end stays as it is while the countdown
/// is what the end time says (`anger_left`), or the countdown has not changed
/// since the end was last read or written (`anger_stamp`: the mob has not
/// ticked, or does not count its anger down: NoAI, an enderman). Only a
/// countdown the gameplay set otherwise moves the end to `game_time` plus it,
/// or to -1 for anger the gameplay stopped.
pub fn settle_anger_end(m: &mut Mob, game_time: i64) -> i64 {
    let anger = m.extra.anger;
    let untouched = m.extra.anger_stamp.is_some_and(|(stamped, age)| {
        stamped == anger && (age == m.age || m.no_ai || m.species() == Species::Enderman)
    });
    if anger != anger_left(m.extra.anger_end, game_time) && !untouched {
        m.extra.anger_end = if anger > 0 {
            game_time + i64::from(anger)
        } else {
            -1
        };
        // The countdown the gameplay set wins over a legacy `AngerTime` no
        // load path settled yet, as a restarted timer does for a bee.
        m.extra.anger_time = None;
    }
    m.extra.anger_stamp = Some((anger, m.age));
    m.extra.anger_end
}
/// `Wolf.defineSynchedData`: DATA_ANGER_END_TIME starts at -1 (the other
/// `NeutralMob`s keep a plain long field, 0 until something sets it).
pub fn init(m: &mut Mob) {
    if m.species() == Species::Wolf {
        m.extra.anger_end = -1;
    }
}
/// `NeutralMob.stopBeingAngry`'s anger: no countdown, end time -1, and no
/// anger target (`setPersistentAngerTarget(null)`).
pub fn stop(m: &mut Mob) {
    m.extra.anger = 0;
    m.extra.anger_end = -1;
    m.extra.anger_time = None;
    m.extra.angry_at = None;
    m.extra.angry_at_ref = None;
}
/// One tick of a mob: a `NeutralMob`'s countdown resumes from its end time
/// before, and the end time is settled after.
pub fn around_tick(m: &mut Mob, game_time: i64, tick: impl FnOnce(&mut Mob) -> bool) -> bool {
    before_tick(m, game_time);
    let kept = tick(m);
    after_tick(m, game_time);
    kept
}

/// The pausable counterpart of `around_tick`: do not settle at a consumption
/// pause; the resumed segment completes the same tick.
pub(super) fn tick_until_consumption(
    m: &mut Mob,
    w: &super::MobWorld,
    level: &mut super::DamageLevel<'_>,
    events: &mut Vec<super::MobEvent>,
) -> super::ai::TickProgress {
    before_tick(m, w.game_time);
    let progress = super::ai::tick_until_consumption(m, w, level, events);
    if matches!(progress, super::ai::TickProgress::Complete(_)) {
        after_tick(m, w.game_time);
    }
    progress
}

/// Start either a complete tick or the first segment of a pausable tick.
pub(super) fn before_tick(m: &mut Mob, game_time: i64) {
    if persistent_anger(m.species()) {
        // A legacy `AngerTime` no load path settled yet anchors at this
        // first tick, and the countdown starts from it there.
        if m.extra.anger_time.is_some() {
            adopt_anger_end(m, game_time);
        }
        resume_anger(m, game_time);
    }
}

/// Settle only after the complete AI tick, including any resumed segment.
pub(super) fn after_tick(m: &mut Mob, game_time: i64) {
    if persistent_anger(m.species()) {
        settle_anger_end(m, game_time);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mobs::sensor_scan_tests;
    use horizon_core::geometry::Vec3;
    use std::sync::Arc;

    /// A `NeutralMob` of `species`; no resources are needed, only the species
    /// decides how its anger is kept.
    fn neutral(species: Species, id: &str) -> Mob {
        let mut kind = (*sensor_scan_tests::kind()).clone();
        kind.id = id.into();
        kind.species = species;
        Mob::new(1, Arc::new(kind), Vec3::ZERO, 0.0)
    }
    /// The mob as `readPersistentAngerSaveData` leaves it at `game_time`.
    fn loaded(species: Species, id: &str, end: i64, game_time: i64) -> Mob {
        let mut m = neutral(species, id);
        m.extra.anger_end = end;
        adopt_anger_end(&mut m, game_time);
        m
    }
    /// One tick at `game_time` of the mob's own countdown (`age` goes on with
    /// it), bracketed as `Mob::tick` does.
    fn tick(m: &mut Mob, game_time: i64) {
        resume_anger(m, game_time);
        m.age += 1;
        if m.extra.anger > 0 {
            m.extra.anger -= 1;
        }
        settle_anger_end(m, game_time);
    }

    /// #13076: vanilla writes the end time as it was read, whatever it is,
    /// past, zero, absent (-1) or future, as long as nothing restarted the anger.
    #[test]
    fn a_loaded_end_time_is_written_back_unchanged() {
        for end in [1, 0, -1, -5, 99, 999_999] {
            let mut m = loaded(Species::Wolf, "minecraft:wolf", end, 100);
            assert_eq!(settle_anger_end(&mut m, 100), end, "read at once: {end}");
            assert_eq!(settle_anger_end(&mut m, 100), end, "read again: {end}");
            tick(&mut m, 101);
            assert_eq!(settle_anger_end(&mut m, 101), end, "one tick on: {end}");
        }
    }
    /// #13076: the end time is absolute, so an iron golem that stops ticking
    /// (its chunk left the entity-ticking area) while the clock goes on keeps
    /// 999999, not 999999 plus the ticks it missed.
    #[test]
    fn a_mob_that_misses_ticks_keeps_its_end_time() {
        let mut m = loaded(Species::IronGolem, "minecraft:iron_golem", 999_999, 100);
        assert_eq!(settle_anger_end(&mut m, 100), 999_999);
        assert_eq!(settle_anger_end(&mut m, 105), 999_999);
        // Ticking again, the countdown counts the missed ticks.
        tick(&mut m, 106);
        assert_eq!(m.extra.anger, 999_999 - 106);
        assert_eq!(settle_anger_end(&mut m, 106), 999_999);
        // Also when nothing read the end time while it missed them.
        let mut g = loaded(Species::IronGolem, "minecraft:iron_golem", 2_000, 100);
        tick(&mut g, 101);
        tick(&mut g, 150);
        assert_eq!(g.extra.anger, 2_000 - 150);
        assert_eq!(settle_anger_end(&mut g, 150), 2_000);
    }
    /// A mob whose AI is off (or an enderman, which has no countdown of its
    /// own) ages without counting down: its end time stays.
    #[test]
    fn a_mob_that_does_not_count_down_keeps_its_end_time() {
        let mut m = loaded(Species::Wolf, "minecraft:wolf", 999_999, 100);
        m.no_ai = true;
        m.age += 3;
        assert_eq!(settle_anger_end(&mut m, 103), 999_999);
        let mut e = loaded(Species::Enderman, "minecraft:enderman", 5_000, 100);
        e.age += 3;
        assert_eq!(settle_anger_end(&mut e, 103), 5_000);
    }
    /// `startPersistentAngerTimer` at 150 with 400 ticks ends at 550, and the
    /// countdown going on from there keeps that end.
    #[test]
    fn restarted_anger_ends_from_the_clock() {
        let mut m = loaded(Species::Wolf, "minecraft:wolf", -1, 100);
        m.age += 50;
        m.extra.anger = 400;
        assert_eq!(settle_anger_end(&mut m, 150), 550);
        for t in 151..=160 {
            tick(&mut m, t);
            assert_eq!(settle_anger_end(&mut m, t), 550, "tick {t}");
        }
        // Set within its own tick: the same end.
        let mut w = loaded(Species::Wolf, "minecraft:wolf", -1, 100);
        resume_anger(&mut w, 150);
        w.age += 1;
        w.extra.anger = 400;
        settle_anger_end(&mut w, 150);
        assert_eq!(w.extra.anger_end, 550);
        // A NoAI mob the gameplay angers once (nothing counts it down after).
        let mut n = loaded(Species::Wolf, "minecraft:wolf", -1, 100);
        n.no_ai = true;
        n.extra.anger = 50;
        assert_eq!(settle_anger_end(&mut n, 100), 150);
        assert_eq!(settle_anger_end(&mut n, 101), 150);
    }
    /// Anger the gameplay ends early (`stopBeingAngry`) writes -1.
    #[test]
    fn stopped_anger_writes_minus_one() {
        let mut m = loaded(
            Species::ZombifiedPiglin,
            "minecraft:zombified_piglin",
            900,
            100,
        );
        tick(&mut m, 101);
        m.extra.anger = 0;
        assert_eq!(settle_anger_end(&mut m, 101), -1);
    }
    /// `NeutralMob.isAngryAt(player)`, which `ZombifiedPiglin.isPreventingPlayerRest`
    /// asks: the persistent anger target decides, not the mob's current target;
    /// `universal_anger` takes in every player while it is angry at no one.
    #[test]
    fn anger_at_the_player_follows_the_persistent_target() {
        let mut m = neutral(Species::ZombifiedPiglin, "minecraft:zombified_piglin");
        // Angry at a mob and chasing it: not at the player, rule or not.
        m.extra.anger = 400;
        m.extra.angry_at = Some(Who::Mob(7));
        m.ai.target = Some(Who::Mob(7));
        assert!(!angry_at_player(&m, false));
        assert!(!angry_at_player(&m, true));
        // Angry at the player, who it lost sight of.
        m.extra.angry_at = Some(Who::Player);
        m.ai.target = None;
        assert!(angry_at_player(&m, false));
        // Angry at no one in particular: at every player under the rule only.
        m.extra.angry_at = None;
        assert!(!angry_at_player(&m, false));
        assert!(angry_at_player(&m, true));
        // Calm: at no one.
        m.extra.anger = 0;
        assert!(!angry_at_player(&m, true));
    }
    /// `NeutralMob.stopBeingAngry` also forgets the anger target
    /// (`setPersistentAngerTarget(null)`). A zombified piglin whose anger at a
    /// player stopped (they went into creative: `updatePersistentAnger`) is not
    /// angry at them once they are back, so it no longer keeps them awake.
    #[test]
    fn stopped_anger_forgets_its_target() {
        let mut m = neutral(Species::ZombifiedPiglin, "minecraft:zombified_piglin");
        m.extra.anger = 400;
        m.extra.angry_at = Some(Who::Player);
        stop(&mut m);
        assert_eq!(m.extra.angry_at, None);
        assert!(!angry_at_player(&m, false));
        assert!(!angry_at_player(&m, true));
    }
    /// The constructors: a wolf's synched data starts at -1, the plain long
    /// field of the other `NeutralMob`s at 0.
    #[test]
    fn a_new_mob_starts_at_its_classes_default() {
        assert_eq!(neutral(Species::Wolf, "minecraft:wolf").extra.anger_end, -1);
        assert_eq!(
            neutral(Species::IronGolem, "minecraft:iron_golem")
                .extra
                .anger_end,
            0
        );
    }
    /// A legacy `AngerTime` settles into the absolute end at the clock it is
    /// given, exactly once (`setTimeToRemainAngry`): a second settle at a
    /// later clock does not re-anchor it, `adopt_anger_end` (the wolf's
    /// `/data` path) settles it too, and `stopBeingAngry` forgets it rather
    /// than letting it resurrect the anger.
    #[test]
    fn a_legacy_anger_time_settles_once_at_its_clock() {
        let mut m = neutral(Species::Wolf, "minecraft:wolf");
        m.extra.anger_time = Some(600);
        finish_load_anger(&mut m, 1000);
        assert_eq!(m.extra.anger_end, 1600);
        assert_eq!(m.extra.anger_time, None);
        finish_load_anger(&mut m, 2000);
        assert_eq!(m.extra.anger_end, 1600, "taken once");

        let mut w = neutral(Species::Wolf, "minecraft:wolf");
        w.extra.anger_time = Some(600);
        adopt_anger_end(&mut w, 1000);
        assert_eq!(w.extra.anger_end, 1600);
        assert_eq!(w.extra.anger, 600);
        assert_eq!(w.extra.anger_time, None);

        let mut s = neutral(Species::Wolf, "minecraft:wolf");
        s.extra.anger_time = Some(600);
        stop(&mut s);
        assert_eq!(s.extra.anger_end, -1);
        assert_eq!(s.extra.anger_time, None, "stopped anger stays stopped");
    }
    /// Across admission and the first tick the legacy anger anchors only
    /// once: settled at admission, the end the countdown derives from is
    /// the admission one at every later tick; never settled, the first
    /// tick anchors it there and the countdown runs from it.
    #[test]
    fn a_legacy_anger_time_anchors_once_across_admission_and_first_tick() {
        // One tick of the mob's own countdown, as `updatePersistentAnger`
        // runs it without a target.
        let countdown = |m: &mut Mob| {
            if m.extra.anger > 0 {
                m.extra.anger -= 1;
            }
            true
        };
        let mut m = neutral(Species::Wolf, "minecraft:wolf");
        m.extra.anger_time = Some(600);
        finish_load_anger(&mut m, 1000);
        m.extra.anger = anger_left(m.extra.anger_end, 1000);
        around_tick(&mut m, 1001, countdown);
        assert_eq!(m.extra.anger_end, 1600, "admission anchor kept");
        assert_eq!(m.extra.anger, 599);
        around_tick(&mut m, 1002, countdown);
        assert_eq!(m.extra.anger_end, 1600);
        assert_eq!(m.extra.anger, 598);

        for (species, id) in [
            (Species::Wolf, "minecraft:wolf"),
            (Species::IronGolem, "minecraft:iron_golem"),
        ] {
            let mut m = neutral(species, id);
            m.extra.anger_time = Some(600);
            around_tick(&mut m, 5000, countdown);
            assert_eq!(m.extra.anger_end, 5600, "{id}: first tick anchors");
            assert_eq!(m.extra.anger, 600, "{id}");
            assert_eq!(m.extra.anger_time, None, "{id}");
            around_tick(&mut m, 5001, countdown);
            assert_eq!(m.extra.anger_end, 5600, "{id}: not re-anchored");
            assert_eq!(m.extra.anger, 599, "{id}");
        }
    }
}
