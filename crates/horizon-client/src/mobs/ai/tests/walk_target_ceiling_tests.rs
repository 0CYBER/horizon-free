use super::*;
use crate::mobs::world::with_built_test_world;

/// `walk_target_ceiling` gates its light-dependent caps on the ambient
/// range they are proven for: past an ambient of 1 a dark cell's
/// `light()` alone beats an animal's (or turtle's) 10.0 best-block
/// score, and below 0 a silverfish's hostile fallback beats its 10.0
/// infested-host score — so both answer no ceiling there, and the
/// in-range caps the ceiling skip relies on are unchanged. A hostile's
/// ceiling is the rounded curve's true maximum, which can sit 1 ulp
/// above the closed form `0.5 - ambient`.
#[test]
#[ignore = "daily"]
fn light_dependent_ceilings_gate_on_the_ambient_range() {
    let ran = with_built_test_world(
        &[],
        |_, _| {},
        |w, types| {
            let ceiling = |id: &str, ambient: f32| {
                let m = Mob::new(
                    1,
                    std::sync::Arc::new(types.types[id].clone()),
                    Vec3::new(0.5, 64.0, 0.5),
                    0.0,
                );
                let mut dimension_type = w.dimension_type.clone();
                dimension_type.ambient_light = ambient;
                let w = MobWorld {
                    dimension_type: &dimension_type,
                    ..w.clone()
                };
                walk_target_ceiling(&m, &w)
            };
            assert_eq!(ceiling("minecraft:cow", 0.0), Some(10.0));
            assert_eq!(ceiling("minecraft:cow", 100.0), None);
            assert_eq!(ceiling("minecraft:turtle", 0.0), Some(10.0));
            assert_eq!(ceiling("minecraft:turtle", 100.0), None);
            assert_eq!(ceiling("minecraft:silverfish", 0.0), Some(10.0));
            assert_eq!(ceiling("minecraft:silverfish", -20.0), None);
            // Just below an ambient of 1 the brightness curve rounds
            // 1 ulp below the ambient at level 4, so a hostile scores
            // higher there than at level 0: the ceiling is that true
            // maximum (-0.49999988), not `0.5 - ambient` (-0.49999994),
            // which `pick_best` would wrongly treat as unreachable.
            assert_eq!(ceiling("minecraft:zombie", 0.99999994), Some(-0.49999988));
        },
    );
    assert!(ran, "vanilla data is missing");
}
