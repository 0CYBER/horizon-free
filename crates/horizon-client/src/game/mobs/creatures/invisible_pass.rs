//! Living draw pass visibility decisions for invisible mobs (`LivingEntityRenderer.submit`
//! and `IllusionerRenderer.submit`).

use horizon_client::mobs::Species;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct InvisibleMobPass {
    /// Vanilla `IllusionerRenderer.submit`: an invisible illusioner draws its four
    /// mirror copies via the non-skinned `render_with_hidden` fallback instead of
    /// hiding the body.
    pub(super) illusioner_mirrors: bool,
    /// The body no one sees, its layers drawn (`LivingEntityRenderer.submit`).
    pub(super) layers_only: bool,
    /// Skip the living draw pass completely (no body, no layers, no outline).
    pub(super) skip: bool,
    /// After marking a glowing outline, drop the body vertices that were drawn only
    /// to obtain the silhouette.
    pub(super) truncate_after_outline: bool,
}

pub(super) fn invisible_mob_pass(
    species: Species,
    invisible: bool,
    seen_invisible: bool,
    has_outline: bool,
    sulfur_cube_block: bool,
    has_mod_living_renderer: bool,
) -> InvisibleMobPass {
    let illusioner_mirrors =
        invisible && species == Species::Illusioner && !has_mod_living_renderer;
    let layers_only =
        invisible && !seen_invisible && species != Species::Illusioner && !has_mod_living_renderer;
    let skip = invisible
        && !has_outline
        && !layers_only
        && !seen_invisible
        && !sulfur_cube_block
        && !illusioner_mirrors;
    let truncate_after_outline =
        invisible && !seen_invisible && !layers_only && !illusioner_mirrors;
    InvisibleMobPass {
        illusioner_mirrors,
        layers_only,
        skip,
        truncate_after_outline,
    }
}

#[cfg(test)]
mod tests {
    use super::{InvisibleMobPass, invisible_mob_pass};
    use horizon_client::mobs::Species;

    #[test]
    fn invisible_illusioner_stays_in_living_pass_for_mirror_fallback() {
        // Ordinary viewer, not glowing: invisible illusioner stays in the pass and
        // takes the non-skinned mirror fallback instead of being skipped.
        assert_eq!(
            invisible_mob_pass(Species::Illusioner, true, false, false, false, false),
            InvisibleMobPass {
                illusioner_mirrors: true,
                layers_only: false,
                skip: false,
                truncate_after_outline: false,
            }
        );

        // Glowing invisible illusioner keeps its mirror copies alongside the outline.
        assert_eq!(
            invisible_mob_pass(Species::Illusioner, true, false, true, false, false),
            InvisibleMobPass {
                illusioner_mirrors: true,
                layers_only: false,
                skip: false,
                truncate_after_outline: false,
            }
        );

        // Other invisible mobs stay on the layers-only path (no body) when vanilla-rendered,
        // and are skipped when a mod living renderer takes over without an outline.
        assert_eq!(
            invisible_mob_pass(Species::Pig, true, false, false, false, false),
            InvisibleMobPass {
                illusioner_mirrors: false,
                layers_only: true,
                skip: false,
                truncate_after_outline: false,
            }
        );
        assert_eq!(
            invisible_mob_pass(Species::Pig, true, false, false, false, true),
            InvisibleMobPass {
                illusioner_mirrors: false,
                layers_only: false,
                skip: true,
                truncate_after_outline: true,
            }
        );
        assert_eq!(
            invisible_mob_pass(Species::Illusioner, true, false, false, false, true),
            InvisibleMobPass {
                illusioner_mirrors: false,
                layers_only: false,
                skip: true,
                truncate_after_outline: true,
            }
        );
    }
}
