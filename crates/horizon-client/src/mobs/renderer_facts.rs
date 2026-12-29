//! The built-in layers of each species' vanilla renderer, as the tables that answer for them
//! (`tools/test_renderer_facts_parity.py` compares them with the vanilla renderers): the
//! `CustomHeadLayer.Transforms` of the renderers that add a `CustomHeadLayer`, and the renderers that
//! extend `HumanoidMobRenderer`, which adds a `WingsLayer`. The layers a mod can hide or redraw are
//! `stock_layer_mask::supported_for_species`.
use super::Species;

/// `CustomHeadLayer.Transforms`: where a renderer's head layer puts a worn item or skull.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct HeadTransforms {
    /// `yOffset`.
    pub y_offset: f32,
    /// `skullYOffset`.
    pub skull_y_offset: f32,
    /// `horizontalScale`.
    pub horizontal_scale: f32,
    /// `verticalScale`.
    pub vertical_scale: f32,
}

impl HeadTransforms {
    /// `CustomHeadLayer.Transforms.DEFAULT`.
    pub const DEFAULT: Self = Self::new(0.0, 0.0, 1.0, 1.0);

    /// `CustomHeadLayer.Transforms`'s constructor of the four floats.
    const fn new(y_offset: f32, skull_y_offset: f32, horizontal: f32, vertical: f32) -> Self {
        Self {
            y_offset,
            skull_y_offset,
            horizontal_scale: horizontal,
            vertical_scale: vertical,
        }
    }

    /// The record's components in its order: `yOffset`, `skullYOffset`, `horizontalScale`,
    /// `verticalScale`.
    pub const fn values(self) -> [f32; 4] {
        [
            self.y_offset,
            self.skull_y_offset,
            self.horizontal_scale,
            self.vertical_scale,
        ]
    }
}

/// The `CustomHeadLayer.Transforms` the species' renderer adds its head layer with, or `None` for a
/// renderer with no `CustomHeadLayer`: in 26.4.1 only `HumanoidMobRenderer` (zombies, the frostbite,
/// skeletons, piglins and their kin), `IllagerRenderer`, `VillagerRenderer`, `WanderingTraderRenderer`,
/// `CopperGolemRenderer` and `SulfurCubeRenderer` add one, `ArmorStandRenderer` and `AvatarRenderer`
/// too (`ArmorStandRenderer`'s layers are drawn in `armor_stands.rs`, and a mannequin's head layer is
/// `render::avatar`'s, so the table gives the mannequin none). A creeper, pig, enderman, witch or
/// giant draws nothing in its head slot.
pub fn head_transforms(species: Species) -> Option<HeadTransforms> {
    Some(match species {
        Species::Zombie
        | Species::Husk
        | Species::Drowned
        | Species::Frostbite
        | Species::Skeleton
        | Species::Stray
        | Species::Bogged
        | Species::Parched
        | Species::WitherSkeleton
        | Species::Pillager
        | Species::Vindicator
        | Species::Evoker
        | Species::Illusioner
        | Species::WanderingTrader
        | Species::CopperGolem => HeadTransforms::DEFAULT,
        // `VillagerRenderer.CUSTOM_HEAD_TRANSFORMS`, which `ZombieVillagerRenderer` shares.
        Species::Villager | Species::ZombieVillager => {
            HeadTransforms::new(-0.117_187_5, -0.074_218_75, 1.0, 1.0)
        }
        // `PiglinRenderer.PIGLIN_CUSTOM_HEAD_TRANSFORMS`, which `ZombifiedPiglinRenderer` shares.
        Species::Piglin | Species::PiglinBrute | Species::ZombifiedPiglin => {
            HeadTransforms::new(0.0, 0.0, 1.001_953_1, 1.0)
        }
        // `SulfurCubeRenderer.CUSTOM_HEAD_TRANSFORMS`: a skull fills the cube.
        Species::SulfurCube => HeadTransforms::new(0.0, 0.625, 0.842_105_27, 0.842_105_27),
        _ => return None,
    })
}

/// The species whose renderer extends `HumanoidMobRenderer`, which adds a `WingsLayer`:
/// `AbstractZombieRenderer`'s (the zombie, husk, drowned and frostbite), `AbstractSkeletonRenderer`'s,
/// `ZombieVillagerRenderer`, `PiglinRenderer` and `ZombifiedPiglinRenderer`. The illagers, villagers
/// and other humanoid shapes draw no wings. `ArmorStandRenderer` and `AvatarRenderer` add a
/// `WingsLayer` too: a stand is no species of this table, and a mannequin's wings are not drawn yet
/// (`tools/test_renderer_facts_parity.py` reports them as standing apart).
pub fn has_wings_layer(species: Species) -> bool {
    matches!(
        species,
        Species::Zombie
            | Species::Husk
            | Species::Drowned
            | Species::Frostbite
            | Species::ZombieVillager
            | Species::Skeleton
            | Species::Stray
            | Species::WitherSkeleton
            | Species::Bogged
            | Species::Parched
            | Species::Piglin
            | Species::PiglinBrute
            | Species::ZombifiedPiglin
    )
}
