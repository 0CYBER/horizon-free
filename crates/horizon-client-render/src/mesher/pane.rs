//! Pane classification for connected-texture culling and UV mapping.
use crate::blocks::StateFacts;

/// Whether a block state gets pane connected-texture treatment (`IronBarsBlock`, covering iron
/// bars, glass panes, and mod panes/bars extending the same class).
pub(super) fn is_pane(state: &StateFacts) -> bool {
    state.has_class("IronBarsBlock")
}

#[cfg(test)]
mod tests {
    use super::is_pane;
    use crate::blocks::{Fluid, RenderShape, Sounds, StateFacts};
    use std::sync::Arc;

    #[test]
    fn pane_flag_follows_iron_bars_class_not_name() {
        let state = |name: &str, classes: &[&str]| StateFacts {
            name: Arc::from(name),
            emission: 0,
            dynamic_light: false,
            dampening: 0,
            skylight_down: true,
            shape_occlusion: false,
            can_occlude: false,
            solid_render: false,
            hardness: 0.3,
            requires_tool: false,
            replaceable: false,
            random_ticks: false,
            block_entity: false,
            render_shape: RenderShape::Model,
            destroy_overlay: true,
            full_collision: false,
            friction: 0.6,
            explosion_resistance: 0.3,
            item: Arc::from(name),
            pick_item: Arc::from(name),
            sounds: Sounds {
                volume: 1.0,
                pitch: 1.0,
                break_sound: Arc::from(""),
                step: Arc::from(""),
                place: Arc::from(""),
                hit: Arc::from(""),
                fall: Arc::from(""),
            },
            fluid: Fluid::None,
            fluid_level: 0,
            fluid_falling: false,
            waterlogged: false,
            random_offset: false,
            outline_offset: false,
            spawn_terrain_particles: true,
            legacy_solid: false,
            sturdy_full: 0,
            classes: classes.iter().map(|&c| Arc::from(c)).collect(),
            outline: Arc::from([]),
            outline_edges: Arc::from([]),
            map_color: 0,
        };
        assert!(is_pane(&state(
            "mod:crystal_pane",
            &[
                "StainedGlassPaneBlock",
                "IronBarsBlock",
                "CrossCollisionBlock",
                "Block",
            ],
        )));
        assert!(is_pane(&state(
            "minecraft:iron_bars",
            &["IronBarsBlock", "CrossCollisionBlock", "Block"],
        )));
        assert!(!is_pane(&state("mod:fake_glass_pane", &["Block"])));
    }
}
