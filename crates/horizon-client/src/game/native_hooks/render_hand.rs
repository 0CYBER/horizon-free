use super::*;
use crate::game::Dim;
use horizon_client::mesher::Vertex;

/// The hook points. Each does nothing in Horizon.
impl Game<'_> {
    /// Before one first-person hand of this window's player is drawn
    /// (`RenderHandEvent`, client): a hand that holds an item or a map, the
    /// empty main hand's arm, and the empty off hand, where vanilla draws
    /// nothing. Adjust `render`'s pose, draw in the hand with `draw`, or
    /// cancel the default geometry; what the mods drew stays. Equip progress
    /// includes the item's swap scale. `draw`'s pose stack starts in the
    /// hands' view space, in blocks, +x right, +y up, -z into the screen,
    /// under the hand sway and before vanilla's per-item transforms; both
    /// hands share it, and `render.hand` says which one is asked. It is lit
    /// with the light at the eyes; add geometry with `native_draw_cube`,
    /// `native_draw_quad`, `native_draw_block` and `native_draw_item`. It
    /// joins the hand's own vertices, ahead of vanilla's: the hand's field of
    /// view, the view bob, a shader pack's hand pass and `native_hand_drawn`
    /// see it as they see vanilla's hand. Unlike NeoForge, the pose stack is
    /// `draw`'s own: turning it moves what you draw, `render`'s pose moves
    /// the default geometry, and player render state is not exposed.
    pub(in crate::game) fn native_render_hand(
        &self,
        render: &mut HandRender<'_>,
        draw: &mut BlockEntityDraw,
        canceled: &mut bool,
    ) {
        self.fire_render_hand(render, draw, canceled);
    }
}

impl Game<'_> {
    /// Asks the mods about one first-person hand (`native_render_hand`) and
    /// says whether they left its default geometry out, and which pipeline slot shades it. They draw in the
    /// hands' view space `to_world`; what they drew is appended to the hand's
    /// vertices `out`, cancelled or not, in a run of its own with no rendered
    /// item id, as the arm's.
    pub(in crate::game) fn render_hand_cancelled(
        &self,
        render: &mut HandRender<'_>,
        to_world: glam::Mat4,
        light: u32,
        out: &mut Vec<Vertex>,
        runs: &mut Vec<(u32, i32)>,
    ) -> (bool, Option<u32>) {
        let start = out.len();
        let eye = self.eye_position().unwrap_or_default();
        let mut draw = BlockEntityDraw::posed(
            render.partial,
            self.world.game_time,
            light,
            eye.map(|c| c.floor() as i32),
            to_world,
            horizon_client::block_entity_render::diffuse_lights(self.dim == Dim::Nether),
            std::mem::take(out),
        )
        .animated(self.animation_time())
        .for_hand();
        let mut canceled = false;
        self.native_render_hand(render, &mut draw, &mut canceled);
        let shade = draw.hand_shade();
        *out = draw.into_vertices();
        if out.len() > start {
            runs.push((start as u32, 0));
            self.mark_hand_material(start, None);
        }
        (canceled, shade)
    }
}

#[cfg(test)]
thread_local! {
    /// The pipelines `hand_pipeline_slot` asks in place of the loaded resources': a test game's
    /// resources are shared and can't be given any.
    static TEST_PIPELINES: std::cell::RefCell<Option<horizon_client_render::mod_pipelines::Pipelines>> =
        const { std::cell::RefCell::new(None) };
}

impl Game<'_> {
    /// The slot `pipeline` shades the hand with (`shade_hand`).
    pub(in crate::game) fn hand_pipeline_slot(
        &self,
        pipeline: mod_api::RenderPipelineRef,
    ) -> Result<u32, mod_api::RenderPipelineError> {
        #[cfg(test)]
        if let Some(slot) =
            TEST_PIPELINES.with_borrow(|set| set.as_ref().map(|s| s.hand_slot(pipeline)))
        {
            return slot;
        }
        self.pack.render.mod_pipelines.hand_slot(pipeline)
    }
}

#[cfg(test)]
mod tests {
    use crate::game::native_entity_refs::tests::with_client_game;
    use mod_api::{
        ClientHost, Flow, Hand, Hooks, Identifier, ModEntry, PipelineBlend, RenderHandEvent,
        RenderPipeline, RenderPipelineError, RenderPipelineRef, WorldDepth,
    };
    use mod_platform::testing::with_mods;
    use std::sync::{Arc, Mutex};

    #[derive(Default)]
    struct Heard {
        pipeline: Option<RenderPipelineRef>,
        cancel: bool,
        answers: Vec<Result<(), RenderPipelineError>>,
    }

    struct Shade(Arc<Mutex<Heard>>);

    #[mod_api::__subscriptions]
    impl Hooks for Shade {
        fn render_hand(&self, _: &dyn ClientHost, event: &mut RenderHandEvent<'_, '_>) -> Flow {
            let mut heard = self.0.lock().unwrap();
            if event.render.hand != Hand::Main {
                return Flow::Continue;
            }
            // The mod's own geometry, which its pipeline leaves alone.
            event.draw.quad(
                "block/stone",
                [[0.0; 3]; 4],
                [0.0, 0.0, 16.0, 16.0],
                0xFF_FF_FF,
            );
            if let Some(pipeline) = heard.pipeline {
                let answer = event.draw.shade_hand(pipeline);
                heard.answers.push(answer);
            }
            if heard.cancel {
                Flow::Cancel
            } else {
                Flow::Continue
            }
        }
    }

    /// `shade_hand` names the default geometry of the hand asked about, the arm or the item,
    /// and nothing of what the mods drew; a cancelled hand has none.
    #[test]
    #[ignore = "daily"]
    fn a_mod_shades_the_hands_default_geometry() {
        let heard: Arc<Mutex<Heard>> = Arc::default();
        let mods: mod_api::Mods =
            vec![ModEntry::new("shade", Box::new(Shade(heard.clone())))].into();
        crate::game::api_values::install_parts(&mods).unwrap();
        with_mods(mods, || {
            with_client_game(|game| {
                let id = Identifier::parse("m:tint").unwrap();
                let registered = [RenderPipeline::new(
                    id.clone(),
                    id.clone(),
                    PipelineBlend::Translucent,
                    WorldDepth::Tested,
                )];
                let set =
                    horizon_client_render::mod_pipelines::Pipelines::build(&registered, 1, |_| {
                        Ok("fn pipeline_fragment(input: PipelineInput) -> vec4<f32> {
                            return input.color;
                        }"
                        .to_owned())
                    })
                    .unwrap();
                heard.lock().unwrap().pipeline = Some(set.resolve(&id).unwrap());
                super::TEST_PIPELINES.set(Some(set));
                game.player = Some(
                    horizon_client::motion::PlayerMotion::new(
                        game.motion,
                        horizon_core::geometry::Vec3::ZERO,
                    )
                    .unwrap(),
                );
                game.tick_player_model();

                // The empty main hand's arm, then an item.
                for item in [None, Some("minecraft:iron_sword")] {
                    let stack = item.map(|item| horizon_client::items::ItemStack::new(item, 1));
                    game.inventory[game.selected] = stack.clone();
                    game.visible_hands[0].1 = stack;
                    let (hand, _) = game.hand_geometry(0.0);
                    let [(range, slot)] = &game.hand_shading[..] else {
                        panic!("{item:?}: {:?}", game.hand_shading);
                    };
                    assert_eq!(*slot, 0);
                    assert_eq!(
                        (range.start, range.end),
                        (4, hand.len() as u32),
                        "after the mod's quad to the end: {item:?}"
                    );
                }

                heard.lock().unwrap().cancel = true;
                game.hand_geometry(0.0);
                assert!(game.hand_shading.is_empty());
                let answers = &heard.lock().unwrap().answers;
                assert_eq!(answers.len(), 3);
                assert!(answers.iter().all(Result::is_ok), "{answers:?}");
                super::TEST_PIPELINES.set(None);
            });
        });
    }
}
