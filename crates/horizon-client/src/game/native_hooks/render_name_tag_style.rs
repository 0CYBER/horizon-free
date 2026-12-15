use super::*;

impl Game<'_> {
    /// Name tag faded alpha and exact-light overrides, fired after
    /// `render_name_tag` for the same entity: `faded_alpha` replaces the faded
    /// text alpha when set, `exact_light` drops the see-through light floor.
    pub(in crate::game) fn native_render_name_tag_style(
        &self,
        entity_id: u32,
        kind: &str,
        faded_alpha: &mut Option<u8>,
        exact_light: &mut bool,
    ) {
        self.fire_render_name_tag_style(entity_id, kind, faded_alpha, exact_light);
    }
}

#[cfg(test)]
mod render_name_tag_style_tests {
    use mod_api::{ClientHost, Hooks, ModEntry, RenderNameTagStyleEvent};
    use mod_platform::testing::with_mods;

    struct CustomTag;
    #[mod_api::__subscriptions]
    impl Hooks for CustomTag {
        fn render_name_tag_style(
            &self,
            _: &dyn ClientHost,
            event: &mut RenderNameTagStyleEvent<'_>,
        ) {
            assert_eq!(*event.faded_alpha, None);
            assert!(!event.exact_light);
            if event.entity_id == 42 {
                *event.faded_alpha = Some(0x33);
                event.exact_light = true;
            }
        }
    }

    #[test]
    fn render_name_tag_style_hook_propagates_faded_alpha_and_exact_light() {
        let mods: mod_api::Mods = vec![ModEntry::new("custom-tag", Box::new(CustomTag))].into();
        with_mods(mods, || {
            let host = mod_api::testing::FakeHost::default();
            let mut faded_alpha = None;
            let mut exact_light = false;
            mod_api::dispatch_render_name_tag_style(
                &host,
                42,
                "minecraft:cow",
                &mut faded_alpha,
                &mut exact_light,
            );
            assert_eq!(faded_alpha, Some(0x33));
            assert!(exact_light);

            // Leaving the new fields untouched preserves defaults.
            let mut faded_default = None;
            let mut exact_default = false;
            mod_api::dispatch_render_name_tag_style(
                &host,
                7,
                "minecraft:cow",
                &mut faded_default,
                &mut exact_default,
            );
            assert_eq!(faded_default, None);
            assert!(!exact_default);
        });
    }
}
