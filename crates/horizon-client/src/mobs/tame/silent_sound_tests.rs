use super::*;
use std::sync::Arc;

/// `Cat.handleLieDown` plays the purr through `playSound` (#20950): a
/// silent lying cat purrs silently, a non-silent one audibly.
#[test]
fn a_silent_cat_lies_without_the_purr_sound() {
    for silent in [false, true] {
        let mut kind = crate::mobs::sensor_scan_tests::kind();
        let ty = Arc::make_mut(&mut kind);
        ty.id = "minecraft:cat".into();
        ty.species = Species::Cat;
        let mut m = Mob::new(1, kind, Vec3::new(0.5, 64.0, 0.5), 0.0);
        m.silent = silent;
        m.extra.flag = true;
        let mut events = Vec::new();
        cat_ai_step(&mut m, &mut events);
        let purrs = events
            .iter()
            .filter(|e| matches!(e, MobEvent::Sound(s, ..) if s.contains("purr")))
            .count();
        assert_eq!(purrs, usize::from(!silent), "silent: {silent}");
    }
}
