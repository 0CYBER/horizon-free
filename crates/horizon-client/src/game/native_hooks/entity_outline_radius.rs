use super::*;
use horizon_client::mesher::Vertex;

/// The largest `Radius` a mod may set.
const MAX_RADIUS: f32 = 8.0;

impl Game<'_> {
    /// Before a frame's glowing outlines are blurred: the mods may set the blur's `radius`.
    /// Client-side.
    pub(in crate::game) fn native_entity_outline_radius(&self, radius: &mut f32) {
        self.fire_entity_outline_radius(radius);
    }

    /// The outline blur's radius for a frame that draws `silhouettes`, and `posed` more
    /// vertices posed on the GPU: the mods' answer between 0 and 8, else vanilla's 2. A frame
    /// that outlines nothing asks no mod.
    pub(in crate::game) fn ask_outline_radius(&self, silhouettes: &[Vertex], posed: u32) -> f32 {
        let vanilla = 2.0;
        if silhouettes.is_empty() && posed == 0 {
            return vanilla;
        }
        let mut radius = vanilla;
        self.native_entity_outline_radius(&mut radius);
        if (0.0..=MAX_RADIUS).contains(&radius) {
            radius
        } else {
            vanilla
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::game::native_entity_refs::tests::with_client_game;
    use mod_api::{ClientHost, EntityOutlineRadiusEvent, Hooks, ModEntry};
    use mod_platform::testing::with_mods;
    use std::sync::{Arc, Mutex};

    #[derive(Default)]
    struct Heard {
        answer: Option<f32>,
        asked: Vec<f32>,
    }

    struct Width(Arc<Mutex<Heard>>);

    #[mod_api::__subscriptions]
    impl Hooks for Width {
        fn entity_outline_radius(&self, _: &dyn ClientHost, event: &mut EntityOutlineRadiusEvent) {
            let mut heard = self.0.lock().unwrap();
            heard.asked.push(event.radius);
            if let Some(answer) = heard.answer {
                event.radius = answer;
            }
        }
    }

    /// A mod is asked once for a frame with outlines, and not for one without; 0 to 8 is taken,
    /// anything else keeps vanilla's 2.
    #[test]
    #[ignore = "daily"]
    fn a_mod_sets_the_outline_radius_within_its_range() {
        let heard: Arc<Mutex<Heard>> = Arc::default();
        let mods: mod_api::Mods =
            vec![ModEntry::new("width", Box::new(Width(heard.clone())))].into();
        with_mods(mods, || {
            with_client_game(|game| {
                let outline = [<Vertex as bytemuck::Zeroable>::zeroed(); 4];
                assert_eq!(game.ask_outline_radius(&[], 0), 2.0);
                assert!(heard.lock().unwrap().asked.is_empty());

                assert_eq!(game.ask_outline_radius(&outline, 0), 2.0);
                assert_eq!(game.ask_outline_radius(&[], 4), 2.0);
                assert_eq!(heard.lock().unwrap().asked, [2.0, 2.0]);

                for (answer, used) in [
                    (0.0, 0.0),
                    (1.0, 1.0),
                    (3.5, 3.5),
                    (8.0, 8.0),
                    (-1.0, 2.0),
                    (8.5, 2.0),
                    (f32::INFINITY, 2.0),
                    (f32::NAN, 2.0),
                ] {
                    heard.lock().unwrap().answer = Some(answer);
                    assert_eq!(game.ask_outline_radius(&outline, 0), used, "{answer}");
                }
            });
        });
    }
}
