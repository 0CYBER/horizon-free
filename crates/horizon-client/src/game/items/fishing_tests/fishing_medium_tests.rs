// Included as fishing's child so fixtures can read its private hook state.
use super::*;
use mod_api::{FishingMedium, FishingMediumEvent, Host, Identifier, ModEntry};
use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};

const SURFACE: f64 = 65.0;

/// Floats a bobber at [`SURFACE`] everywhere, and counts how often it is asked.
struct Lava(Arc<AtomicUsize>);
#[mod_api::__subscriptions]
impl mod_api::Hooks for Lava {
    fn fishing_medium(
        &self,
        _: &dyn Host,
        _: &mut FishingMediumEvent<'_>,
    ) -> Option<FishingMedium> {
        self.0.fetch_add(1, Ordering::Relaxed);
        let mut medium = FishingMedium::new(SURFACE);
        medium.loot_table = Some(Identifier::parse("mymod:gameplay/lava_fishing").unwrap());
        medium.lure_ticks = Some((20, 40));
        Some(medium)
    }
}

/// Answers a surface far above any hook.
struct Deep;
#[mod_api::__subscriptions]
impl mod_api::Hooks for Deep {
    fn fishing_medium(
        &self,
        _: &dyn Host,
        _: &mut FishingMediumEvent<'_>,
    ) -> Option<FishingMedium> {
        Some(FishingMedium::new(1.0e9))
    }
}

#[test]
#[ignore = "daily"]
fn a_surface_far_above_a_hook_lifts_it_like_deep_water() {
    let mods = vec![ModEntry::new("deep", Box::new(Deep))].into();
    crate::game::native_entity_refs::tests::with_client_game(|game| {
        game.world
            .chunks
            .insert((0, 0), Arc::new(horizon_client::chunk::Chunk::empty(0, 0)));
        mod_platform::testing::with_mods(mods, || {
            let mut random = EntityRandom::own(LegacyRandom::new(0));
            let bobbing = (Vec3::new(2.5, 64.5, 2.5), Vec3::ZERO, State::Bobbing, false);
            let (_, velocity, ..) = game.client_hook_step(1, None, bobbing, &mut random);
            assert!(velocity.y > 0.0 && velocity.y < 1.0, "{}", velocity.y);
        });
    });
}

/// One tick of a drawn bobber falling slowly from `y`: its state after.
fn step(game: &mut Game<'_>, y: f64) -> State {
    let mut random = EntityRandom::own(LegacyRandom::new(0));
    let falling = (
        Vec3::new(2.5, y, 2.5),
        Vec3::new(0.0, -0.1, 0.0),
        State::Flying,
        false,
    );
    game.client_hook_step(1, None, falling, &mut random).2
}

#[test]
#[ignore = "daily"]
fn a_bobber_floats_in_a_mods_medium_below_its_surface() {
    let asked = Arc::new(AtomicUsize::new(0));
    let mods = vec![ModEntry::new("lava", Box::new(Lava(asked.clone())))].into();
    crate::game::native_entity_refs::tests::with_client_game(|game| {
        game.world
            .chunks
            .insert((0, 0), Arc::new(horizon_client::chunk::Chunk::empty(0, 0)));
        assert!(matches!(step(game, 64.5), State::Flying), "no mod");
        mod_platform::testing::with_mods(mods, || {
            assert!(matches!(step(game, 64.5), State::Bobbing));
            // Above the surface's block it falls as anywhere else.
            assert!(matches!(step(game, 66.5), State::Flying));
            assert_eq!(asked.load(Ordering::Relaxed), 2);
            // Water is never asked about.
            let water = game
                .pack
                .assets
                .registry
                .default_state("minecraft:water")
                .unwrap();
            game.world.set(2, 64, 2, water).unwrap();
            assert!(matches!(step(game, 64.5), State::Bobbing));
            assert_eq!(asked.load(Ordering::Relaxed), 2);
        });
    });
}
