//! A glowing stand's outline (`ArmorStandRenderer`, `LivingEntityRenderer.submit`).
use super::*;
use crate::game::native_entity_refs::tests::with_client_game;
use horizon_client::{items::ItemStack, mobs::render::abgr};
use horizon_core::nbt::Tag;
use mod_api::{ClientHost, EntityOutlineEvent, Hooks, ModEntry};
use mod_platform::testing::with_mods;
use std::sync::{Arc, Mutex};

const CAMERA: glam::DVec3 = glam::DVec3::new(0.5, 65.0, -3.0);
const ID: u32 = 16;

/// The stand's `Glowing` tag.
fn set_glowing(game: &mut Game<'_>, glowing: bool) {
    let mut tag = horizon_core::nbt::Compound::new();
    tag.insert("Glowing".into(), Tag::Byte(glowing.into()));
    game.persist.raw.insert(ID, Tag::Compound(tag));
}

/// A glowing stand with arms, a helmet and an item in hand.
fn stand(game: &mut Game<'_>) -> ArmorStand {
    set_glowing(game, true);
    let mut stand = ArmorStand::new(ID, Vec3::new(0.5, 64.0, 0.5), 0.0);
    stand.show_arms = true;
    stand.equipment[0] = Some(ItemStack::new("minecraft:diamond_sword", 1));
    stand.equipment[5] = Some(ItemStack::new("minecraft:iron_helmet", 1));
    stand
}

/// What a frame draws of `stand`, and what of it goes to the outline pass.
fn draw(game: &mut Game<'_>, stand: &ArmorStand) -> (Vec<Vertex>, Vec<Vertex>) {
    game.glowing_vertices.get_mut().clear();
    let mut out = Vec::new();
    game.armor_stand_geometry(CAMERA, 1.0)(stand, &mut out);
    (out, game.glowing_vertices.get_mut().clone())
}

#[test]
#[ignore = "daily"]
fn a_glowing_stand_outlines_what_vanilla_outlines() {
    with_client_game(|game| {
        let mut a = stand(game);
        let (drawn, outlined) = draw(game, &a);
        assert!(!drawn.is_empty());
        assert_eq!(outlined.len(), drawn.len(), "body, armour and held item");
        assert!(outlined.iter().all(|v| v.color == abgr(0xFF_FFFF)));
        let whole: Vec<_> = outlined.iter().map(|v| v.pos).collect();

        // Invisible: the body is not drawn but still outlines.
        a.invisible = true;
        let (layers, outlined) = draw(game, &a);
        let body = drawn.len() - layers.len();
        assert!(body > 0 && !layers.is_empty());
        assert_eq!(outlined.len(), whole.len());
        assert!(outlined.iter().all(|v| whole.contains(&v.pos)));

        // A marker's body model never does, invisible or not; its layers do.
        a.marker = true;
        assert_eq!(draw(game, &a).1.len(), layers.len(), "invisible marker");
        a.invisible = false;
        let (shown, outlined) = draw(game, &a);
        assert_eq!(shown.len(), drawn.len());
        assert_eq!(outlined.len(), layers.len(), "visible marker");

        set_glowing(game, false);
        assert!(draw(game, &a).1.is_empty(), "not glowing");
    });
}

struct Recolor(Arc<Mutex<Option<u32>>>);

#[mod_api::__subscriptions]
impl Hooks for Recolor {
    fn entity_outline(&self, _: &dyn ClientHost, event: &mut EntityOutlineEvent<'_>) {
        if event.kind == "minecraft:armor_stand" {
            *event.outline = *self.0.lock().unwrap();
        }
    }
}

#[test]
#[ignore = "daily"]
fn a_mod_sets_and_takes_away_a_stands_outline() {
    let answer: Arc<Mutex<Option<u32>>> = Arc::default();
    let mods: mod_api::Mods =
        vec![ModEntry::new("recolor", Box::new(Recolor(answer.clone())))].into();
    with_mods(mods, || {
        with_client_game(|game| {
            let a = stand(game);
            assert!(draw(game, &a).1.is_empty(), "taken from a glowing stand");
            set_glowing(game, false);
            *answer.lock().unwrap() = Some(0xFF_0000);
            let (drawn, outlined) = draw(game, &a);
            assert_eq!(outlined.len(), drawn.len());
            assert!(outlined.iter().all(|v| v.color == abgr(0xFF_0000)));
        });
    });
}

/// The posed models on the GPU path are copied into the outline too, a marker's body left out.
#[test]
#[ignore = "daily"]
fn a_posed_stands_outline_copies_its_posed_draws() {
    with_client_game(|game| {
        let mut a = stand(game);
        let mut counts = Vec::new();
        // The second frame of each replays the kept draws.
        for marker in [false, false, true, true] {
            a.marker = marker;
            game.glowing_vertices.get_mut().clear();
            game.skin_frame.get_mut().clear_draws();
            let (at, local) = (glam::Vec3::ZERO, glam::Mat4::IDENTITY);
            let epoch = game.stand_epoch();
            let mut out = Vec::new();
            let body_end = {
                let mut models = game.skin_models.borrow_mut();
                let mut frame = game.skin_frame.borrow_mut();
                let mut skin = horizon_client::mobs::skin::Skin::new(&mut models, &mut frame);
                let hidden = HiddenParts::default();
                game.kept_armor_stand(
                    &a,
                    (at, local),
                    0,
                    false,
                    &hidden,
                    &epoch,
                    &mut skin,
                    &mut out,
                )
            };
            let drawn = StandOutline {
                entity_start: 0,
                body_start: 0,
                body_end,
                first_job: Some(0),
            };
            game.mark_stand_outline(&a, 0xFF_FFFF, drawn, &out);
            let frame = game.skin_frame.get_mut();
            let body: u32 = frame.jobs[..body_end.1].iter().map(|job| job.count).sum();
            assert!(body > 0 && frame.vertices > body, "body and armour posed");
            let cpu = game.glowing_vertices.get_mut().len() as u32;
            counts.push((frame.vertices, body, frame.outline_vertices, cpu, out.len()));
        }
        let (all, body, ..) = counts[0];
        for (i, &(vertices, _, posed, cpu, unposed)) in counts.iter().enumerate() {
            assert_eq!(vertices, all);
            let marker = i >= 2;
            assert_eq!(posed, if marker { all - body } else { all }, "{i}");
            // Items the GPU path cannot take are in `out`, and outlined from there.
            assert_eq!(cpu as usize, unposed, "{i}");
        }
    });
}

/// A marker stand with no model has no posed body to skip: it must not take the jobs of the
/// stands posed before it for its own.
#[test]
#[ignore = "daily"]
fn a_marker_stand_with_no_model_outlines_no_earlier_posed_draws() {
    with_client_game(|game| {
        let a = stand(game);
        // Its model is the small one, which these resources are made to lack.
        let mut missing = ArmorStand::new(ID, Vec3::new(2.5, 64.0, 0.5), 0.0);
        missing.marker = true;
        missing.small = true;
        game.armor_stand_assets.small = None;
        game.skin_frame.get_mut().clear_draws();
        let (at, local) = (glam::Vec3::ZERO, glam::Mat4::IDENTITY);
        let epoch = game.stand_epoch();
        let hidden = HiddenParts::default();
        let mut out = Vec::new();
        let (first_job, ends) = {
            let mut models = game.skin_models.borrow_mut();
            let mut frame = game.skin_frame.borrow_mut();
            let mut skin = horizon_client::mobs::skin::Skin::new(&mut models, &mut frame);
            game.kept_armor_stand(
                &a,
                (at, local),
                0,
                false,
                &hidden,
                &epoch,
                &mut skin,
                &mut out,
            );
            let first_job = skin.frame.jobs.len();
            assert!(first_job > 0, "the first stand posed");
            out.clear();
            // Both ways a stand with no model returns: the kept path and the drawn one.
            let kept = game.kept_armor_stand(
                &missing,
                (at, local),
                0,
                false,
                &hidden,
                &epoch,
                &mut skin,
                &mut out,
            );
            let drawn = game.armor_stand_vertices(
                &missing,
                local,
                0,
                false,
                &hidden,
                Some(&mut skin),
                &mut out,
            );
            assert_eq!(skin.frame.jobs.len(), first_job, "it posed nothing");
            (first_job, [kept, drawn])
        };
        for body_end in ends {
            let drawn = StandOutline {
                entity_start: 0,
                body_start: 0,
                body_end,
                first_job: Some(first_job),
            };
            game.mark_stand_outline(&missing, 0xFF_FFFF, drawn, &out);
            assert_eq!(
                game.skin_frame.get_mut().outline_vertices,
                0,
                "{body_end:?}"
            );
        }
    });
}

#[test]
#[ignore = "daily"]
fn a_stand_only_the_ray_scene_sees_has_no_outline() {
    use horizon_client::gfx::Frustum;
    with_client_game(|game| {
        let a = stand(game);
        // The camera sees what is behind it; the rays reach all around.
        let behind = Frustum::boxed(
            glam::Vec3::new(-64.0, -64.0, -64.0),
            glam::Vec3::new(64.0, 64.0, -8.0),
        );
        game.view_frustum = Some(behind.into());
        game.native_shaders.ray_reach = Some(Frustum::boxed(
            glam::Vec3::splat(-144.0),
            glam::Vec3::splat(144.0),
        ));
        let (drawn, outlined) = draw(game, &a);
        assert!(drawn.is_empty());
        assert!(!game.native_shaders.ray_only.get_mut().is_empty());
        assert!(outlined.is_empty(), "{}", outlined.len());
    });
}

#[test]
#[ignore = "daily"]
fn a_mod_lights_a_stand_that_terrain_hides() {
    let answer: Arc<Mutex<Option<u32>>> = Arc::default();
    let mods: mod_api::Mods =
        vec![ModEntry::new("recolor", Box::new(Recolor(answer.clone())))].into();
    with_mods(mods, || {
        with_client_game(|game| {
            let a = stand(game);
            set_glowing(game, false);
            game.settings.horizon.entity_culling =
                horizon_client::graphics::EntityCullingMode::Synchronous;
            game.player = Some(
                horizon_client::motion::PlayerMotion::new(game.motion, Vec3::new(0.5, 64.0, -3.0))
                    .unwrap(),
            );
            game.prepare_occlusion_culling(CAMERA);
            crate::game::entity_culling::TERRAIN_HIDES.set(true);
            assert!(draw(game, &a).0.is_empty(), "terrain hides an unlit stand");

            *answer.lock().unwrap() = Some(0xFF_0000);
            let (drawn, outlined) = draw(game, &a);
            assert!(!drawn.is_empty());
            assert_eq!(outlined.len(), drawn.len());
        });
    });
}
