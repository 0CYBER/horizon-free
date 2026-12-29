//! The mods' render hooks and layers on an armour stand: a stand is asked the living pair, a hidden
//! part leaves its model, its layers draw over it with its posed parts, and a cancel skips all of it.
use super::Game;
use horizon_client::{entities::ArmorStand, mesher::Vertex, text::Text};
use mod_api::{
    BlockEntityDrawContext, EntityRenderLayer, EntityRenderState, Hooks, HumanoidPart, LayerTarget,
    PosedParts, RegisterEntityLayersEvent, RegistrationContext, RenderLivingPostEvent,
    RenderLivingPreEvent,
};
use std::sync::{Arc, Mutex};

#[derive(Default)]
struct Gear {
    /// What the mod heard, in order.
    events: Vec<String>,
    /// The parts it hides, and whether it cancels.
    hide: Vec<&'static str>,
    cancel: bool,
    /// The parts its layer got last.
    parts: Option<PosedParts>,
}

#[derive(Clone)]
struct Mod(Arc<Mutex<Gear>>);

impl EntityRenderLayer for Mod {
    /// One stone quad 100 blocks above the feet.
    fn submit(
        &self,
        entity: &EntityRenderState,
        parts: Option<&PosedParts>,
        draw: &mut dyn BlockEntityDrawContext,
    ) -> Result<(), String> {
        let mut gear = self.0.lock().unwrap();
        gear.events.push(format!("layer {}", entity.id));
        gear.parts = parts.copied();
        let corners = [
            [0.0, 101.0, 0.0],
            [0.0, 100.0, 0.0],
            [1.0, 100.0, 0.0],
            [1.0, 101.0, 0.0],
        ];
        draw.quad("block/stone", corners, [0.0, 0.0, 16.0, 16.0], 0xFF_FFFF);
        Ok(())
    }
}

#[mod_api::__subscriptions]
impl Hooks for Mod {
    fn register_entity_layers(
        &self,
        _: &RegistrationContext,
        event: &mut RegisterEntityLayersEvent<'_>,
    ) {
        let stand = LayerTarget::Entity("minecraft:armor_stand".into());
        event.layers.add(stand, Arc::new(self.clone())).unwrap();
    }
    fn render_living_pre(
        &self,
        _: &dyn mod_api::ClientHost,
        event: &mut RenderLivingPreEvent<'_>,
    ) -> mod_api::Flow {
        let mut gear = self.0.lock().unwrap();
        gear.events
            .push(format!("pre {} {}", event.entity.kind, event.entity.id));
        for part in &gear.hide {
            event.hidden.hide_named(part).unwrap();
        }
        event.cancelled = gear.cancel;
        mod_api::Flow::Continue
    }
    fn render_living_post(
        &self,
        _: &dyn mod_api::ClientHost,
        event: &mut RenderLivingPostEvent<'_>,
    ) {
        let mut gear = self.0.lock().unwrap();
        gear.events.push(format!(
            "post {} {}",
            event.entity.id,
            event.parts.is_some()
        ));
    }
}

const CAMERA: glam::DVec3 = glam::DVec3::new(0.5, 64.0, -4.5);

/// One frame of the level's entities, and its name tags.
fn frame(game: &mut Game<'_>) -> (Vec<Vertex>, usize) {
    game.prepare_entity_culling(glam::DVec3::ZERO);
    let mut out = Vec::new();
    game.joined_geometry(CAMERA, 1.0, None, &mut out, &mut Vec::new());
    let (mut tags, mut see_through) = (Vec::new(), Vec::new());
    game.name_tag_geometry(CAMERA, 1.0, &mut tags, &mut see_through);
    (out, tags.len() + see_through.len())
}

#[test]
#[ignore = "daily"]
fn a_stand_is_asked_the_living_pair_and_draws_its_layers() {
    const TEST: &str = "a_stand_is_asked_the_living_pair_and_draws_its_layers";
    // In a process of its own: the layer registrations of a process are its own.
    if std::env::var_os("HORIZON_STAND_LAYERS_CHILD").is_none() {
        let status = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                &format!("game::native_stand_draw_tests::{TEST}"),
                "--include-ignored",
                "--nocapture",
            ])
            .env("HORIZON_STAND_LAYERS_CHILD", "1")
            .status()
            .unwrap();
        assert!(status.success());
        return;
    }
    let gear: Arc<Mutex<Gear>> = Arc::default();
    let mods = vec![mod_api::ModEntry::new("gear", Box::new(Mod(gear.clone())))].into();
    mod_platform::testing::with_mods(mods, || {
        super::native_entity_refs::tests::with_client_game(|game| {
            game.resolve_entity_renderers();
            game.mobs.clear();
            let at = horizon_core::geometry::Vec3::new(0.5, 64.0, 0.5);
            let mut stand = ArmorStand::new(91, at, 0.0);
            stand.custom_name = Some(Text::literal("Holo"));
            stand.name_visible = true;
            game.armor_stands.push(stand);
            let events = || std::mem::take(&mut gear.lock().unwrap().events);
            let visible = |part| {
                let gear = gear.lock().unwrap();
                gear.parts.unwrap().get(part).unwrap().visible
            };

            let (whole, tag) = frame(game);
            assert_eq!(
                events(),
                ["pre minecraft:armor_stand 91", "layer 91", "post 91 true"]
            );
            assert!(whole.len() > 4, "its model, beside the layer's quad");
            assert!(tag > 0);
            assert!(visible(HumanoidPart::Head));
            assert!(!visible(HumanoidPart::LeftArm), "no ShowArms");

            gear.lock().unwrap().hide = vec!["head", "base_plate"];
            let (hidden, _) = frame(game);
            assert!(hidden.len() < whole.len(), "two parts less");
            assert!(!visible(HumanoidPart::Head));
            assert!(visible(HumanoidPart::Body));
            events();

            // A name its model lacks refuses the model, as a mob's does; the layer still draws.
            gear.lock().unwrap().hide = vec!["nose"];
            assert_eq!(frame(game).0.len(), 4);
            assert_eq!(
                events(),
                ["pre minecraft:armor_stand 91", "layer 91", "post 91 false"]
            );

            gear.lock().unwrap().hide.clear();
            assert_eq!(frame(game).0.len(), whole.len(), "whole again");
            events();

            gear.lock().unwrap().cancel = true;
            let (canceled, tag) = frame(game);
            assert_eq!(events(), ["pre minecraft:armor_stand 91"]);
            assert_eq!((canceled.len(), tag), (0, 0), "no model, layer or name tag");
        });
    });
}
