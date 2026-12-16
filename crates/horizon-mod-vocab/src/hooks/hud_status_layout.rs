//! The `hud_status_layout` hook: declarations the mod API generator reads (see `hooks/mod.rs`).

// Keep this additive hook after the existing unnumbered declarations so retained wire records stay stable.
// catalog-order: append

pub trait Hooks {
    /// The vanilla HUD status-row layout decisions for this frame. `facts` is the read-only
    /// vanilla state; `layout` starts with vanilla's positions, visibility gates and contextual
    /// bar choice, and each listener may adjust it before the vehicle health, player health and
    /// contextual bar rows are drawn. Not called while the HUD is hidden. A `health_hud` answer
    /// still replaces the complete player status-row draw list.
    ///
    /// `vehicle_health_offset` is added to every vehicle-health row's y position. A negative value
    /// moves those rows upward. `show_food_while_riding` controls food when a vehicle health row is
    /// present. `air_vehicle_health_hearts` controls only the air-bubble row position; negative
    /// values are treated as zero. Set `contextual_bar` to select the bar above the hotbar and
    /// `show_experience_level` to control
    /// the numeric experience level independently of the experience bar.
    #[hook(side = "client", contract = "collect", out = "layout")]
    fn hud_status_layout(facts: &HudStatusFacts, layout: &mut HudStatusLayout);
}
