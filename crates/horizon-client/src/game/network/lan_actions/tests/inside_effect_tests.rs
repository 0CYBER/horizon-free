//! A guest's `entity_inside` effect and the wither rose's own rules: a block part's
//! `AddEffect` is plain `LivingEntity.addEffect` (every difficulty, creative players included),
//! while the wither rose keeps its own Peaceful and invulnerable-to-wither checks.
use crate::game::Game;
use crate::game::native_item_places::tests::{guest, open_to_lan};
use horizon_client::{chunk::Chunk, motion::PlayerMotion};
use horizon_core::{game_mode::GameMode, geometry::Vec3};
use std::sync::{Arc, Mutex};

/// An `entity_inside` part on stone that queues one effect: the block a guest
/// stands in when the test runs.
#[derive(Clone)]
struct EffectPart {
    effect: Arc<Mutex<Option<mod_api::EffectKey>>>,
}
impl Default for EffectPart {
    fn default() -> Self {
        Self {
            effect: Arc::new(Mutex::new(None)),
        }
    }
}
#[mod_api::horizon_part]
impl mod_api::BlockPart for EffectPart {
    fn entity_inside(
        &self,
        _host: &mut dyn mod_api::LevelRandomHost,
        event: &mut mod_api::EntityInsideEvent<'_>,
    ) {
        if let Some(effect) = *self.effect.lock().unwrap() {
            event.run_after(
                mod_api::InsideEffect::Freeze,
                mod_api::EntityWrite::AddEffect {
                    effect,
                    duration: 40,
                    amplifier: 0,
                },
            );
        }
    }
}

struct EffectMod(EffectPart);
#[mod_api::__subscriptions]
impl mod_api::Hooks for EffectMod {
    fn register(&self, r: &mut dyn mod_api::Registrar, _: &mod_api::RegistrationContext) {
        *self.0.effect.lock().unwrap() = Some(r.effect_key("minecraft:speed"));
        let stone = r.block_key("minecraft:stone");
        r.block_part(stone, self.0.clone());
    }
}

/// The part's mods, installed with their parts before `with_game` opens the game
/// (the parts-resolution order the other sweep tests use).
fn install_effect_mod() -> mod_api::Mods {
    let part = EffectPart::default();
    let entry = || mod_api::ModEntry::new("inside-guest-effect", Box::new(EffectMod(part.clone())));
    crate::game::api_values::install_parts(&[entry()]).unwrap();
    vec![entry()].into()
}

/// A placed, loaded guest on `conn` standing at `at`, in `mode`.
fn guest_at(game: &mut Game<'_>, conn: u32, at: Vec3, mode: GameMode) {
    let mut player = guest(conn);
    player.position = [at.x, at.y, at.z];
    player.loaded = true;
    player.load_timeout = 0;
    player.on_ground = true;
    player.game_mode = mode.id();
    player.motion = Some(Box::new(PlayerMotion::new(game.motion, at).unwrap()));
    game.lan.as_mut().unwrap().hub.guests.push(player);
}

/// A guest standing in the part's block gets its effect: the part's
/// `EntityWrite::AddEffect` is `LivingEntity.addEffect`, which gives effects on
/// every difficulty, creative players included.
#[test]
#[ignore = "daily"]
fn a_parts_effect_lands_on_peaceful_and_for_creative_guests() {
    let mods = install_effect_mod();
    mod_platform::testing::with_mods(mods, || {
        crate::game::native_entity_refs::tests::with_game(|game| {
            let _ = horizon_client::block_contact::HOOKS
                .set(crate::game::native_hooks::BLOCK_CONTACT_HOOKS);
            let stone = game
                .pack
                .assets
                .registry
                .default_state("minecraft:stone")
                .unwrap();
            open_to_lan(game);
            game.streaming
                .insert_remote(&mut game.world, Chunk::empty(0, 0));
            // The guest's feet stand inside the part's stone block.
            game.world.set(8, 64, 8, stone).unwrap();
            let has_speed = |game: &Game<'_>| {
                game.lan
                    .as_ref()
                    .unwrap()
                    .hub
                    .guest(1)
                    .unwrap()
                    .effects
                    .get("speed")
                    .is_some()
            };
            let clear = |game: &mut Game<'_>| {
                game.lan
                    .as_mut()
                    .unwrap()
                    .hub
                    .update_guest(1, |g| g.effects.clear())
                    .unwrap();
            };
            guest_at(game, 1, Vec3::new(8.5, 64.0, 8.5), GameMode::Survival);
            // The control: the part fires on Normal.
            game.ui.difficulty = 2;
            game.guest_server_tick(1);
            assert!(has_speed(game), "a part's AddEffect lands on Normal");
            // Peaceful no longer drops a part's effect: it is not the rose.
            clear(game);
            game.ui.difficulty = 0;
            game.guest_server_tick(1);
            assert!(has_speed(game), "a part's AddEffect lands on Peaceful");
            // Creative shrugs off a mob's effect, not a block's plain addEffect.
            clear(game);
            game.ui.difficulty = 2;
            game.lan
                .as_mut()
                .unwrap()
                .hub
                .update_guest(1, |g| g.game_mode = GameMode::Creative.id())
                .unwrap();
            game.guest_server_tick(1);
            assert!(
                has_speed(game),
                "a part's AddEffect reaches a creative guest"
            );
        });
    });
}

/// The wither rose's contact keeps its own rules: a survival guest on Normal gets
/// its Wither (the control that the rose fires), but a guest on Peaceful and a
/// creative guest do not.
#[test]
#[ignore = "daily"]
fn the_wither_rose_keeps_its_own_peaceful_and_creative_rules() {
    crate::game::native_entity_refs::tests::with_game(|game| {
        let rose = game
            .pack
            .assets
            .registry
            .default_state("minecraft:wither_rose")
            .unwrap();
        open_to_lan(game);
        game.streaming
            .insert_remote(&mut game.world, Chunk::empty(0, 0));
        game.world.set(4, 64, 4, rose).unwrap();
        guest_at(game, 1, Vec3::new(4.5, 64.0, 4.5), GameMode::Survival);
        let has_wither = |game: &Game<'_>| {
            game.lan
                .as_ref()
                .unwrap()
                .hub
                .guest(1)
                .unwrap()
                .effects
                .get("wither")
                .is_some()
        };
        // The control: the rose fires for a survival player on Normal.
        game.ui.difficulty = 2;
        game.guest_server_tick(1);
        assert!(
            has_wither(game),
            "the rose gives a survival guest on Normal its Wither"
        );
        // Peaceful: the rose keeps its own difficulty check.
        game.lan
            .as_mut()
            .unwrap()
            .hub
            .update_guest(1, |g| g.effects.clear())
            .unwrap();
        game.ui.difficulty = 0;
        game.guest_server_tick(1);
        assert!(!has_wither(game), "the rose is empty on Peaceful");
        // Creative: invulnerable to the rose's Wither, though a part's effect lands.
        game.lan
            .as_mut()
            .unwrap()
            .hub
            .update_guest(1, |g| {
                g.effects.clear();
                g.game_mode = GameMode::Creative.id();
            })
            .unwrap();
        game.ui.difficulty = 2;
        game.guest_server_tick(1);
        assert!(
            !has_wither(game),
            "a creative guest is invulnerable to the rose's Wither"
        );
    });
}
