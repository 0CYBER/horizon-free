use super::*;

impl Game<'_> {
    /// Before the flames on the burning entity `id` of type `kind` are drawn, once for each place
    /// that draws them. `canceled` leaves them out there.
    pub(in crate::game) fn native_render_entity_flames_pre(
        &self,
        id: u32,
        kind: &str,
        canceled: &mut bool,
    ) {
        self.fire_render_entity_flames_pre(id, kind, canceled);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::game::native_entity_refs::tests::with_client_game;
    use horizon_client::{hud::HudBatch, items::ItemStack, mesher::Vertex, mobs::Mob};
    use horizon_core::geometry::Vec3;
    use mod_api::{ClientHost, Flow, Hooks, ModEntry, RenderEntityFlamesPreEvent};
    use mod_platform::testing::with_mods;
    use std::sync::{Arc, Mutex};

    #[derive(Default)]
    struct Heard {
        /// The entity type whose flames the mod hides.
        hide: &'static str,
        asked: Vec<(u32, String)>,
    }

    struct Flames(Arc<Mutex<Heard>>);

    #[mod_api::__subscriptions]
    impl Hooks for Flames {
        fn render_entity_flames_pre(
            &self,
            _: &dyn ClientHost,
            event: &mut RenderEntityFlamesPreEvent<'_>,
        ) -> Flow {
            let mut heard = self.0.lock().unwrap();
            heard.asked.push((event.id, event.kind.to_owned()));
            if event.kind == heard.hide {
                Flow::Cancel
            } else {
                Flow::Continue
            }
        }
    }

    const CAMERA: glam::DVec3 = glam::DVec3::new(0.5, 64.0, -4.5);

    /// A burning zombie and cow, this window's player in third person and a dropped item, both
    /// on fire too.
    fn set_fires(game: &mut Game<'_>) {
        game.mobs.clear();
        game.dropped.clear();
        for (kind, id, x) in [("minecraft:zombie", 91, 0.5), ("minecraft:cow", 92, 2.5)] {
            let kind = game.res.mob_types().get(kind).unwrap().clone();
            let mut mob = Mob::new(id, kind, Vec3::new(x, 64.0, 0.5), 0.0);
            mob.ignite_for_ticks(40);
            game.mobs.push(mob);
        }
        let at = Vec3::new(0.5, 64.0, 0.5);
        let mut player = horizon_client::motion::PlayerMotion::new(game.motion, at).unwrap();
        player.entity_id = 4321;
        player.fire_ticks = 40;
        game.player = Some(player);
        game.previous_position = at;
        game.resident_entities.local_player.renew();
        if let Some(remote) = game.remote.as_mut() {
            remote.entity_id = 4321;
        }
        game.camera_type = horizon_client::camera::CameraType::ThirdPersonBack;
        game.view.detached = true;
        game.tick_player_model();
        let stack = ItemStack::new("minecraft:diamond", 1);
        game.spawn_item(stack, [0.5, 64.0, 4.0], [0.0; 3], 0)
            .unwrap();
        game.dropped[0].fire_ticks = 100;
    }

    /// The vertices of the flames of the mobs, this window's player and the dropped item, and of
    /// the inventory preview with its player.
    fn drawn(game: &mut Game<'_>) -> [usize; 4] {
        let count = |draw: &mut dyn FnMut(&mut Vec<Vertex>)| {
            let mut out = Vec::new();
            draw(&mut out);
            out.len()
        };
        let mobs = count(&mut |out| game.mob_flame_geometry(CAMERA, 1.0, 0.0, None, out));
        let own = count(&mut |out| game.own_player_flame_geometry(CAMERA, 0.0, None, out));
        let item = count(&mut |out| {
            game.dropped_item_flames(CAMERA, 1.0, None, out);
        });
        let mut preview = HudBatch::scratch([320, 240]);
        game.draw_player_preview(&mut preview, 26.0, 8.0, 75.0, 78.0, 30.0, 0.0625);
        [mobs, own, item, preview.vertices.len()]
    }

    /// A mod hides the flames of one type of entity wherever they are drawn; the others keep
    /// theirs, the entity goes on burning, and with no mod everything draws.
    #[test]
    #[ignore = "daily"]
    fn a_mod_hides_the_flames_of_one_type_of_entity() {
        let mut vanilla = [0; 4];
        with_client_game(|game| {
            set_fires(game);
            vanilla = drawn(game);
        });
        let [mobs, own, item, preview] = vanilla;
        assert!(mobs > 0 && own > 0 && item > 0 && preview > 0);

        let heard: Arc<Mutex<Heard>> = Arc::default();
        let mods: mod_api::Mods =
            vec![ModEntry::new("flames", Box::new(Flames(heard.clone())))].into();
        with_mods(mods, || {
            with_client_game(|game| {
                set_fires(game);
                assert_eq!(drawn(game), vanilla);
                let item_id = game.dropped[0].id;
                let asked = std::mem::take(&mut heard.lock().unwrap().asked);
                assert_eq!(
                    asked,
                    [
                        (91, "minecraft:zombie".to_owned()),
                        (92, "minecraft:cow".to_owned()),
                        (4321, "minecraft:player".to_owned()),
                        (item_id, "minecraft:item".to_owned()),
                        (4321, "minecraft:player".to_owned()),
                    ]
                );

                // The cow's flames are what is left, and the zombie still burns.
                heard.lock().unwrap().hide = "minecraft:zombie";
                let mut left = Vec::new();
                game.mob_flame_geometry(CAMERA, 1.0, 0.0, None, &mut left);
                assert!(!left.is_empty() && left.len() < mobs);
                // East of x = 1 (the camera is at x = 0.5): the cow at 2.5, not the zombie.
                assert!(left.iter().all(|v| v.pos[0] > 0.5));
                assert!(game.mobs[0].is_on_fire());

                heard.lock().unwrap().hide = "minecraft:player";
                let [other_mobs, own_hidden, other_item, preview_hidden] = drawn(game);
                assert_eq!([other_mobs, own_hidden, other_item], [mobs, 0, item]);
                assert!(
                    preview_hidden > 0 && preview_hidden < preview,
                    "the model stays"
                );
                assert_eq!(game.player.as_ref().unwrap().fire_ticks, 40);

                heard.lock().unwrap().hide = "minecraft:item";
                assert_eq!(drawn(game), [mobs, own, 0, preview]);
            });
        });
    }
}
