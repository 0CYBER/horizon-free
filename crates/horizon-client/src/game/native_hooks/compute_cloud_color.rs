use super::*;

impl Game<'_> {
    /// The RGBA colour this client draws its clouds with, `partial` ticks past the last tick:
    /// the dimension's `visual/cloud_color` as it comes in. A client mod may tint the clouds
    /// or hide them with alpha 0; only the picture follows. A write that isn't finite and in
    /// 0..=1 keeps the game's whole colour.
    pub(in crate::game) fn native_compute_cloud_color(
        &self,
        partial: f32,
        camera: [f64; 3],
        color: &mut [f32; 4],
    ) {
        self.fire_compute_cloud_color(partial, camera, color);
    }
}

#[cfg(test)]
mod tests {
    use mod_api::{ClientHost, ComputeCloudColorEvent, Hooks, ModEntry};
    use mod_platform::testing::with_mods;

    /// Tints every cloud warm and fully opaque.
    struct Tint;
    #[mod_api::__subscriptions]
    impl Hooks for Tint {
        fn compute_cloud_color(&self, _: &dyn ClientHost, event: &mut ComputeCloudColorEvent<'_>) {
            *event.color = [1.0, 0.6, 0.4, 1.0];
        }
    }

    /// A client mod's write reaches the frame's cloud colour, and the hook is asked in a client
    /// of a world.
    #[test]
    #[ignore = "daily"]
    fn a_client_mod_tints_the_clouds() {
        let mods: mod_api::Mods = vec![ModEntry::new("tint", Box::new(Tint))].into();
        with_mods(mods, || {
            crate::game::native_entity_refs::tests::with_client_game(|game| {
                let mut color = [1.0, 1.0, 1.0, 0.5];
                game.native_compute_cloud_color(0.0, [0.0; 3], &mut color);
                assert_eq!(color, [1.0, 0.6, 0.4, 1.0]);
            });
        });
    }
}
