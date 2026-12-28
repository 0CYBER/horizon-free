use super::*;

/// The hook points. Each does nothing in Horizon.
impl Game<'_> {
    /// The `darkness_scale` hook point.
    pub(in crate::game) fn native_darkness_scale(&self, partial: f32, scale: &mut f32) {
        self.fire_darkness_scale(partial, scale);
    }
}

#[cfg(test)]
mod tests {
    use horizon_client::effects::EffectInstance;
    use horizon_client::options_file::V;
    use std::sync::{Arc, Mutex};

    struct Scale(Arc<Mutex<Option<f32>>>, Arc<Mutex<Vec<(f32, f32)>>>);

    #[mod_api::__subscriptions]
    impl mod_api::Hooks for Scale {
        fn darkness_scale(
            &self,
            _: &dyn mod_api::ClientHost,
            event: &mut mod_api::DarknessScaleEvent,
        ) {
            self.1.lock().unwrap().push((event.partial, event.scale));
            if let Some(scale) = *self.0.lock().unwrap() {
                event.scale = scale;
            }
        }
    }

    #[test]
    #[ignore = "daily"]
    fn a_removed_darkness_effect_stops_dimming_at_once() {
        super::super::super::native_entity_refs::tests::with_client_game(|game| {
            game.potions
                .effects
                .add(EffectInstance::new("darkness", 260, 0));
            game.sculk.darkness = (1.0, 1.0);
            let at = game.visual_ticks() as f32;
            assert_ne!(game.darkness_lighting(at), (0.0, 0.0));
            // Gone before the tick that drops the blend.
            game.potions.effects.clear();
            assert_eq!(game.darkness_blend(0.5), 0.0);
            assert_eq!(game.darkness_lighting(at), (0.0, 0.0));
        });
    }

    #[test]
    #[ignore = "daily"]
    fn darkness_scale_reaches_the_lighting_not_the_fog() {
        let answer = Arc::new(Mutex::new(None));
        let asked = Arc::new(Mutex::new(Vec::new()));
        let mods: mod_api::Mods = vec![mod_api::ModEntry::new(
            "darkness",
            Box::new(Scale(answer.clone(), asked.clone())),
        )]
        .into();
        mod_platform::testing::with_mods(mods, || {
            super::super::super::native_entity_refs::tests::with_client_game(|game| {
                game.settings
                    .file
                    .set("darknessEffectScale", V::Double(0.5));
                // With no darkness drawn nothing is asked.
                assert_eq!(game.darkness_lighting(0.0), (0.0, 0.0));
                assert!(asked.lock().unwrap().is_empty());

                game.potions
                    .effects
                    .add(EffectInstance::new("darkness", 260, 0));
                game.sculk.darkness = (1.0, 1.0);
                // At the pulse's peak, where its cosine is 1.
                let at = game.visual_ticks() as f32;
                let lit = |game: &crate::game::Game<'_>| game.darkness_lighting(at);
                let near = |(a, b): (f32, f32), (c, d): (f32, f32)| {
                    assert!((a - c).abs() < 1e-6 && (b - d).abs() < 1e-6, "{:?}", (a, b));
                };
                // A listener that answers nothing leaves the option's: modifier 0.5,
                // pulse 0.45 * 0.5, scaled again by 0.5.
                near(lit(game), (0.5, 0.1125));
                assert_eq!(*asked.lock().unwrap(), [(at, 0.5)]);

                let fog = game.darkness_fog();
                for (scale, expected) in [(1.0, (1.0, 0.45)), (0.0, (0.0, 0.0))] {
                    *answer.lock().unwrap() = Some(scale);
                    near(lit(game), expected);
                    assert_eq!(game.darkness_fog(), fog, "the fog does not ask");
                }

                for bad in [f32::NAN, f32::INFINITY, -0.1, 1.5] {
                    *answer.lock().unwrap() = Some(bad);
                    near(lit(game), (0.5, 0.1125));
                }

                // A removed effect draws nothing though its blend has not ticked away, so
                // nothing is asked.
                game.potions.effects.clear();
                asked.lock().unwrap().clear();
                near(lit(game), (0.0, 0.0));
                assert!(asked.lock().unwrap().is_empty());
            });
        });
    }
}
