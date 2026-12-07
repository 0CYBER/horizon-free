#[cfg(test)]
mod tests {
    use crate::game::durability::Wearer;
    use crate::game::native_entity_refs::tests::with_game;
    use crate::items::ItemStack;
    use mod_api::{Flow, Hooks, ModEntry, ServerHost};
    use mod_platform::testing::with_mods;
    use std::sync::{Arc, Mutex};

    /// Cuts and cancels wear, stops `stop` command-block lines, and records what it was asked.
    struct Guard(Arc<Mutex<Vec<String>>>);
    #[mod_api::__subscriptions]
    impl Hooks for Guard {
        fn item_durability_cancel(
            &self,
            _host: &mut dyn ServerHost,
            event: &mut mod_api::ItemDurabilityCancelEvent<'_>,
        ) -> Flow {
            self.0.lock().unwrap().push(format!(
                "wear {} {}",
                event.player.is_some(),
                event.amount
            ));
            // 7 points: no wear at all; more than 3: at most 3.
            event.cancelled = event.amount == 7;
            event.amount = event.amount.min(3);
            Flow::Continue
        }
        fn command_block_command(
            &self,
            _host: &mut dyn ServerHost,
            event: &mut mod_api::CommandBlockCommandEvent<'_>,
        ) -> Flow {
            self.0.lock().unwrap().push(format!(
                "block {} {:?} {}",
                event.level, event.pos, event.line
            ));
            event.replies.push(mod_api::Text::literal("ran"));
            event.cancelled = event.line.starts_with("stop");
            Flow::Continue
        }
    }

    /// `item_durability_cancel` is asked for any item and can cut or cancel the wear; with no mod
    /// the wear stays.
    #[test]
    #[ignore = "daily"]
    fn item_durability_cancel_is_asked_for_every_item_and_changes_the_wear() {
        let seen = Arc::new(Mutex::new(Vec::new()));
        with_mods(
            vec![ModEntry::new("guard", Box::new(Guard(seen.clone())))].into(),
            || {
                with_game(|game| {
                    let pickaxe = ItemStack::new("minecraft:diamond_pickaxe", 1);
                    let loss = |game: &mut crate::game::Game<'_>, points| {
                        game.item_durability_cancel_loss(&pickaxe, points, Wearer::Nobody)
                    };
                    assert_eq!(loss(game, 7), 0);
                    assert_eq!(loss(game, 5), 3);
                    assert_eq!(loss(game, 2), 2);
                });
            },
        );
        assert_eq!(
            *seen.lock().unwrap(),
            ["wear false 7", "wear false 5", "wear false 2"]
        );
        with_mods(Vec::new().into(), || {
            with_game(|game| {
                let pickaxe = ItemStack::new("minecraft:diamond_pickaxe", 1);
                assert_eq!(
                    game.item_durability_cancel_loss(&pickaxe, 7, Wearer::Nobody),
                    7
                );
            });
        });
    }

    /// `command_block_command` is asked with the level, position and line without its slash, can
    /// stop the block, and its replies come back; with no mod the block runs.
    #[test]
    #[ignore = "daily"]
    fn command_block_command_is_asked_and_can_stop_the_block() {
        let seen = Arc::new(Mutex::new(Vec::new()));
        with_mods(
            vec![ModEntry::new("guard", Box::new(Guard(seen.clone())))].into(),
            || {
                with_game(|game| {
                    let (run, replies) = game.command_block_command_answer([1, 64, 2], "/say hi");
                    assert!(run);
                    assert_eq!(replies.len(), 1);
                    let (run, _) = game.command_block_command_answer([1, 64, 2], "stop now");
                    assert!(!run);
                });
            },
        );
        let seen = seen.lock().unwrap();
        assert!(seen[0].ends_with(" [1, 64, 2] say hi"), "{}", seen[0]);
        assert!(seen[1].ends_with(" [1, 64, 2] stop now"), "{}", seen[1]);
        with_mods(Vec::new().into(), || {
            with_game(|game| {
                let (run, replies) = game.command_block_command_answer([0, 0, 0], "stop now");
                assert!(run);
                assert!(replies.is_empty());
            });
        });
    }
}
