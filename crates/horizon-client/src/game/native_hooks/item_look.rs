use super::*;
use std::borrow::Cow;

impl Game<'_> {
    /// How `stack` is drawn: the mods may set another item model and dye colour. Client-side.
    pub(in crate::game) fn native_item_look(&self, call: mod_api::__private::ItemLookCall<'_>) {
        self.fire_item_look(call);
    }

    /// Whether a mod may draw a stack as another, so nothing drawn from a stack alone can be
    /// kept across frames or shared between stacks of one item.
    pub(in crate::game) fn item_looks_change() -> bool {
        let hook = mod_api::HookId::ItemLook;
        mod_api::__private::listened(hook) || mod_api::__private::has_part_hook(hook)
    }

    /// The stack to draw for `stack`: itself, or a copy with the mods' item model and dye colour.
    /// The copy is for resolving the model and nothing else.
    pub(in crate::game) fn drawn_stack<'s>(&self, stack: &'s ItemStack) -> Cow<'s, ItemStack> {
        if !Self::item_looks_change() || stack.count == 0 {
            return Cow::Borrowed(stack);
        }
        let Ok(api_stack) = stack.try_into_api() else {
            return Cow::Borrowed(stack);
        };
        let (mut model, mut dye) = (None, None);
        self.native_item_look(mod_api::__private::ItemLookCall {
            stack: &api_stack,
            model: &mut model,
            dye: &mut dye,
        });
        let model = model.map(|m| m.to_string()).filter(|model| {
            self.pack
                .item_renderer
                .models
                .definitions
                .contains_key(model)
        });
        if model.is_none() && dye.is_none() {
            return Cow::Borrowed(stack);
        }
        let mut drawn = stack.clone();
        let data = drawn.data_mut();
        if let Some(model) = model {
            data.set_other("!minecraft:item_model", None);
            data.set_other(
                "minecraft:item_model",
                Some(horizon_core::nbt::Tag::String(model.as_str().into())),
            );
        }
        if let Some(rgb) = dye {
            data.set_other("!minecraft:dyed_color", None);
            data.dyed_color = Some((rgb & 0x00FF_FFFF) as i32);
        }
        Cow::Owned(drawn)
    }
}

#[cfg(test)]
mod tests {
    use crate::game::native_entity_refs::tests::with_client_game;
    use glam::Mat4;
    use horizon_assets::item_model::DisplayContext;
    use horizon_client::{hud::HudBatch, items::ItemStack};
    use mod_api::{ClientHost, Hooks, Identifier, ModEntry};
    use mod_platform::testing::with_mods;
    use std::sync::{Arc, Mutex};

    type Look = Arc<Mutex<(Option<Identifier>, Option<u32>)>>;

    struct Looks(Look);
    #[mod_api::__subscriptions]
    impl Hooks for Looks {
        fn item_look(&self, _: &dyn ClientHost, event: &mut mod_api::ItemLookEvent<'_>) {
            if event.stack.count() == 1 {
                let (model, dye) = self.0.lock().unwrap().clone();
                *event.model = model;
                *event.dye = dye;
            }
        }
    }

    /// What `stack` draws: its icon, and its quads in each world display.
    fn drawn(game: &crate::game::Game<'_>, stack: &ItemStack) -> Vec<Vec<u8>> {
        let mut batch = HudBatch::new([854, 480], game.settings.gui_scale_inputs());
        game.draw_item_model(&mut batch, stack, 10.0, 10.0);
        let mut all = vec![bytemuck::cast_slice(&batch.vertices).to_vec()];
        for display in [
            DisplayContext::Ground,
            DisplayContext::Fixed,
            DisplayContext::ThirdPersonRightHand,
            DisplayContext::FirstPersonRightHand,
        ] {
            let state = game.resolve_item(stack, display, None, 0);
            let mut world = Vec::new();
            game.submit_item_world(&state, Mat4::IDENTITY, 0x00F0_00F0, &mut world);
            all.push(bytemuck::cast_slice(&world).to_vec());
        }
        all
    }

    /// A stack draws as the model and dye the mod names, in a slot and in the world; a model
    /// that isn't loaded, another stack and no answer keep its own.
    #[test]
    #[ignore = "daily"]
    fn a_stack_draws_as_the_model_and_dye_a_mod_names() {
        let look = Look::default();
        let mods: mod_api::Mods =
            vec![ModEntry::new("looks", Box::new(Looks(look.clone())))].into();
        with_mods(mods, || {
            with_client_game(|game| {
                let sword = ItemStack::new("minecraft:diamond_sword", 1);
                let stick = ItemStack::new("minecraft:stick", 2);
                let own = drawn(game, &sword);
                let other = drawn(game, &stick);
                assert!(own.iter().all(|bytes| !bytes.is_empty()));
                assert_ne!(own, other);

                let name = |id| Some(Identifier::parse(id).unwrap());
                *look.lock().unwrap() = (name("minecraft:stick"), None);
                assert_eq!(drawn(game, &sword), other);
                let mut two = sword.clone();
                two.count = 2;
                assert_eq!(drawn(game, &two), own, "not the mod's stack");
                *look.lock().unwrap() = (name("looks:not_loaded"), None);
                assert_eq!(drawn(game, &sword), own);

                let tunic = ItemStack::new("minecraft:leather_chestplate", 1);
                *look.lock().unwrap() = (None, None);
                let brown = drawn(game, &tunic);
                let mut blue = tunic.clone();
                blue.data_mut().dyed_color = Some(0x0000FF);
                let blue = drawn(game, &blue);
                assert_ne!(brown, blue);
                *look.lock().unwrap() = (None, Some(0x0000FF));
                assert_eq!(drawn(game, &tunic), blue);
                assert_eq!(tunic, ItemStack::new("minecraft:leather_chestplate", 1));
            });
        });
    }
}
