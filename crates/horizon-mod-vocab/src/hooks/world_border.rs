//! Border reads carried from upstream through a level handle.
pub trait Notes {
    #[notes = r#"`LevelRef::world_border(host)`, the bounds of a level's world border as the server enforces it (each level keeps its own border), with `world_border_damage(host)` and `world_border_warning(host)` reading back what `set_world_border_damage` and `set_world_border_warning` set. Bundles need "hooks": @API:world_border@."#]
    fn world_border();
}
