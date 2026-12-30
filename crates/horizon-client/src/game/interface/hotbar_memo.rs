//! The hotbar's items as the last HUD build drew them. A slot whose stack, position and drawing
//! inputs are as they were takes its icon and decorations (the count, the durability bar) from
//! the last build, instead of resolving the item model and laying the decorations out again.
use super::*;
use horizon_assets::item_model::DisplayContext;
use horizon_client::{hud::HudVertex, item_render};

/// Everything outside a stack that its drawing reads: a resource reload or a new font changes it.
#[derive(Clone, Copy, PartialEq, Eq)]
struct Inputs {
    atlas: u64,
    sprites: usize,
    font: u64,
    baked: u64,
}

struct Slot {
    stack: ItemStack,
    at: [u32; 2],
    inputs: Inputs,
    vertices: Vec<HudVertex>,
}

/// One entry for each hotbar slot (0 to 8) and the off hand.
#[derive(Default)]
pub(super) struct HotbarItems([Option<Slot>; 10]);

impl Game<'_> {
    fn item_inputs(&self) -> Inputs {
        let atlas = &self.gui.atlas;
        Inputs {
            atlas: atlas.revision,
            sprites: atlas.sprites.len(),
            font: atlas.font.epoch(),
            baked: self.pack.item_renderer.baked_epoch(),
        }
    }

    /// Whether an item draws the same each frame: no mod draws it or its decorations, and no
    /// cooldown shades an icon.
    pub(super) fn item_draw_is_steady(&self) -> bool {
        use mod_api::{
            __private::{has_part_hook, listened},
            HookId,
        };
        self.cooldowns.is_empty()
            && !Self::item_looks_change()
            && ![
                HookId::ItemIconDraw,
                HookId::ItemBar,
                HookId::ItemCountText,
                HookId::ItemDecorations,
            ]
            .into_iter()
            .any(|hook| listened(hook) || has_part_hook(hook))
    }

    /// Whether `stack`'s icon comes from the item renderer's cache of drawn vertices, which is
    /// what makes it the same each time (no glint, animation or special renderer).
    fn icon_is_static(&self, stack: &ItemStack) -> bool {
        let renderer = &self.pack.item_renderer;
        renderer
            .resolve_static_stack(stack, DisplayContext::Gui)
            .is_some_and(|cached| {
                item_render::gui::is_static(&cached.state, renderer, &self.gui.atlas.sprites)
            })
    }

    /// `draw_item` for hotbar slot `slot` (40 is the off hand) at (x, y).
    pub(super) fn draw_hotbar_item(
        &self,
        items: &mut HotbarItems,
        batch: &mut HudBatch,
        slot: u32,
        stack: &ItemStack,
        x: f32,
        y: f32,
    ) {
        let entry = &mut items.0[if slot == 40 {
            9
        } else {
            (slot as usize).min(8)
        }];
        let at = [x.to_bits(), y.to_bits()];
        let inputs = self.item_inputs();
        let steady = self.item_draw_is_steady();
        if steady
            && let Some(last) = entry
            && last.at == at
            && last.inputs == inputs
            && last.stack == *stack
        {
            batch.vertices.extend_from_slice(&last.vertices);
            return;
        }
        let from = batch.vertices.len();
        let (blends, last_blend) = (batch.blends.len(), batch.blends.last().cloned());
        let (patches, pictures, profiles) = (
            batch.patches.len(),
            batch.pictures.len(),
            batch.inline_profiles.len(),
        );
        self.draw_item(batch, stack, x, y);
        // Only a plain run of vertices is replayed: a blend run, a glyph to upload or a picture
        // the drawing made belongs to this frame.
        let plain = batch.blends.len() == blends
            && batch.blends.last() == last_blend.as_ref()
            && batch.patches.len() == patches
            && batch.pictures.len() == pictures
            && batch.inline_profiles.len() == profiles;
        *entry = (steady && plain && self.icon_is_static(stack)).then(|| Slot {
            stack: stack.clone(),
            at,
            inputs,
            vertices: batch.vertices[from..].to_vec(),
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::game::Screen;
    use horizon_client::{items::ItemStack, motion::PlayerMotion};
    use horizon_core::geometry::Vec3;

    fn bytes(batch: &HudBatch) -> &[u8] {
        bytemuck::cast_slice(&batch.vertices)
    }

    /// Every hotbar change shows in the next build, and a build that reuses the slots draws
    /// exactly the vertices a build with nothing remembered does.
    #[test]
    #[ignore = "daily"]
    fn a_reused_hotbar_draws_what_a_fresh_one_does() {
        crate::game::native_entity_refs::tests::with_client_game(|game| {
            game.title = None;
            game.screen = Screen::Playing;
            game.player = Some(PlayerMotion::new(game.motion, Vec3::ZERO).unwrap());
            let size = [1280, 720];
            let fresh = |game: &mut Game<'_>| {
                game.hotbar_items = HotbarItems::default();
                game.hud_layers(size)
            };
            let steps: [fn(&mut Game<'_>); 5] = [
                |g| g.inventory[0] = Some(ItemStack::new("minecraft:apple", 12)),
                |g| g.inventory[0].as_mut().unwrap().count = 13,
                |g| {
                    let mut sword = ItemStack::new("minecraft:diamond_sword", 1);
                    sword.damage = 200;
                    g.inventory[1] = Some(sword);
                },
                |g| g.inventory[1].as_mut().unwrap().damage = 400,
                |g| g.inventory[0] = None,
            ];
            let mut seen = vec![bytes(&fresh(game)).to_vec()];
            for step in steps {
                step(game);
                // Twice: the second build reuses what the first remembered.
                let first = game.hud_layers(size);
                let second = game.hud_layers(size);
                if game.inventory[0].is_some() {
                    assert!(
                        game.hotbar_items.0[0].is_some(),
                        "the apples are remembered"
                    );
                }
                let expected = fresh(game);
                assert_eq!(bytes(&first), bytes(&expected));
                assert_eq!(bytes(&second), bytes(&expected));
                // Each step changed what is drawn.
                assert_ne!(seen.last().unwrap().as_slice(), bytes(&expected));
                seen.push(bytes(&expected).to_vec());
            }
        });
    }
}
