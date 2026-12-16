use super::*;
use std::cell::Cell;

thread_local! {
    static IN_ICON_HOOK: Cell<bool> = const { Cell::new(false) };
}

/// Whether an `item_icon_draw` listener is running: `DrawContext::item_stack` then draws the item
/// model only, as the stock count, bar and cooldown shade follow at the stack's normal place.
pub(in crate::game) fn in_icon_hook() -> bool {
    IN_ICON_HOOK.with(Cell::get)
}

struct IconHookGuard(bool);

impl IconHookGuard {
    fn enter() -> Self {
        Self(IN_ICON_HOOK.with(|flag| flag.replace(true)))
    }
}

impl Drop for IconHookGuard {
    fn drop(&mut self) {
        IN_ICON_HOOK.with(|flag| flag.set(self.0));
    }
}

impl Game<'_> {
    /// Before an item's icon is drawn in the GUI: a mod may skip the stock icon (`canceled`)
    /// and draw its own. `at` is the icon's top-left in GUI units, `slot` the container
    /// screen slot (`-1` when the icon is not drawn for one), `carried` is true for the
    /// stack on the cursor. Client-side.
    pub(in crate::game) fn native_item_icon_draw(
        &self,
        stack: &ItemStack,
        at: [f32; 2],
        slot: i32,
        carried: bool,
        draw: &mut HudBatch,
        canceled: &mut bool,
    ) {
        let _hook = IconHookGuard::enter();
        self.fire_item_icon_draw(stack, at, slot, carried, draw, canceled);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::game::native_entity_refs::tests::with_client_game;
    use horizon_client::gfx::entity_pixel_test::render_hud;
    use mod_api::{ClientHost, Flow, Hooks, ItemIconDrawEvent, ModEntry};
    use mod_platform::testing::with_mods;
    use std::sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    };

    const SIZE: [u32; 2] = [64, 64];
    const BLACK: [u8; 4] = [0, 0, 0, 255];
    const MAGENTA: [u8; 4] = [255, 0, 255, 255];

    type Log = Arc<Mutex<Vec<(String, [f32; 2], i32, bool)>>>;

    struct Replacer {
        log: Log,
        cancel: Arc<AtomicBool>,
    }

    #[mod_api::__subscriptions]
    impl Hooks for Replacer {
        fn item_icon_draw(&self, _: &dyn ClientHost, event: &mut ItemIconDrawEvent<'_>) -> Flow {
            self.log.lock().unwrap().push((
                mod_api::__private::item_key_id(event.stack.item())
                    .unwrap_or_default()
                    .to_owned(),
                event.at,
                event.slot,
                event.carried,
            ));
            if self.cancel.load(Ordering::Relaxed) {
                event
                    .draw
                    .fill([event.at[0], event.at[1], 4.0, 4.0], 0xFFFF00FF);
                Flow::Cancel
            } else {
                Flow::Continue
            }
        }
    }

    fn pixel(pixels: &[u8], x: u32, y: u32) -> [u8; 4] {
        let at = ((y * SIZE[0] + x) * 4) as usize;
        pixels[at..at + 4].try_into().unwrap()
    }

    /// A mod hearing `item_icon_draw` sees the slot and the carried flag; leaving the event alone
    /// draws the stock icon, and `Flow::Cancel` skips it so only the mod's own draw shows.
    #[test]
    #[ignore = "daily"]
    fn a_mod_replaces_a_slot_icon() {
        let log: Log = Arc::default();
        let cancel = Arc::new(AtomicBool::new(false));
        let mods: mod_api::Mods = vec![ModEntry::new(
            "icon_replacer",
            Box::new(Replacer {
                log: log.clone(),
                cancel: cancel.clone(),
            }),
        )]
        .into();
        with_mods(mods, || {
            with_client_game(|game| {
                let stack = ItemStack::new("minecraft:diamond", 3);
                let draw = |game: &Game<'_>, slot: i32, carried: bool| {
                    let mut batch = HudBatch::scratch(SIZE);
                    game.draw_item_icon(&mut batch, &stack, 20.0, 20.0, slot, carried);
                    render_hud(&batch, &game.gui.atlas, SIZE).expect("software Vulkan draw")
                };
                let stock = draw(game, 7, false);
                assert_ne!(pixel(&stock, 28, 28), BLACK, "the stock icon is drawn");
                assert_ne!(pixel(&stock, 21, 21), MAGENTA);

                cancel.store(true, Ordering::Relaxed);
                let replaced = draw(game, -1, true);
                assert_eq!(
                    pixel(&replaced, 21, 21),
                    MAGENTA,
                    "the mod's own draw shows"
                );
                assert_eq!(pixel(&replaced, 28, 28), BLACK, "the stock icon is skipped");

                assert_eq!(
                    *log.lock().unwrap(),
                    vec![
                        ("minecraft:diamond".to_string(), [20.0, 20.0], 7, false),
                        ("minecraft:diamond".to_string(), [20.0, 20.0], -1, true),
                    ]
                );
            });
        });
    }
}
