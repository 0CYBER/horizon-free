//! `EnchantCommand.enchant` on targeted mobs: applies to the mob's real
//! main-hand `ItemStack` through `finalize::item_stack` / `set_item_stack`,
//! preserving existing enchantments and vanilla error feedback.
use crate::game::native_entity_refs::tests::with_game;
use horizon_client::mobs::finalize;

#[test]
#[ignore = "daily"]
fn enchant_applies_to_targeted_mob_held_item() {
    with_game(|game| {
        game.build_registries();
        game.set_allow_commands(true);
        assert!(game.run_command("difficulty normal"));
        assert!(game.run_command(
            r#"summon minecraft:zombie 0.5 100 0.5 {NoAI:1b,Tags:["armed_mob"],equipment:{mainhand:{id:"minecraft:iron_sword",count:1}}}"#,
        ));
        let armed_id = game.mobs.last().expect("summoned armed zombie").id;

        assert!(game.run_command("enchant @e[tag=armed_mob,limit=1] minecraft:sharpness 3"));
        let feedback = serde_json::to_string(&game.ui.chat.recent_components(1)).unwrap();
        assert!(
            feedback.contains("commands.enchant.success.single"),
            "expected success feedback, got: {feedback}"
        );

        let mob = game.mobs.iter().find(|m| m.id == armed_id).unwrap();
        let stack = finalize::item_stack(mob, finalize::MAINHAND).expect("held iron sword");
        assert_eq!(stack.enchantment_level("minecraft:sharpness"), 3);
        assert_eq!(
            finalize::slot_enchantments(mob, finalize::MAINHAND)
                .iter()
                .find(|(id, _)| &**id == "minecraft:sharpness")
                .map(|(_, lvl)| *lvl),
            Some(3),
            "gear store should mirror the enchanted stack"
        );

        // Compatible enchantment preserves existing enchantments on the held stack.
        assert!(game.run_command("enchant @e[tag=armed_mob,limit=1] minecraft:unbreaking 2"));
        let mob = game.mobs.iter().find(|m| m.id == armed_id).unwrap();
        let stack = finalize::item_stack(mob, finalize::MAINHAND).expect("held iron sword");
        assert_eq!(stack.enchantment_level("minecraft:sharpness"), 3);
        assert_eq!(stack.enchantment_level("minecraft:unbreaking"), 2);

        // Mutually exclusive enchantment is refused on a single target.
        assert!(!game.run_command("enchant @e[tag=armed_mob,limit=1] minecraft:smite 1"));
        let feedback = serde_json::to_string(&game.ui.chat.recent_components(1)).unwrap();
        assert!(
            feedback.contains("commands.enchant.failed.incompatible"),
            "expected incompatible feedback, got: {feedback}"
        );
        let mob = game.mobs.iter().find(|m| m.id == armed_id).unwrap();
        let stack = finalize::item_stack(mob, finalize::MAINHAND).expect("held iron sword");
        assert_eq!(stack.enchantment_level("minecraft:smite"), 0);

        // Single target with empty hand fails with itemless error.
        assert!(game.run_command(
            r#"summon minecraft:zombie 2.5 100 0.5 {NoAI:1b,Tags:["empty_mob"]}"#,
        ));
        let empty_id = game.mobs.last().expect("summoned empty zombie").id;
        assert!(!game.run_command("enchant @e[tag=empty_mob,limit=1] minecraft:sharpness 2"));
        let feedback = serde_json::to_string(&game.ui.chat.recent_components(1)).unwrap();
        assert!(
            feedback.contains("commands.enchant.failed.itemless"),
            "expected itemless feedback, got: {feedback}"
        );

        // Multi-target skips the empty-handed zombie and enchants the armed one.
        assert!(game.run_command("enchant @e[type=minecraft:zombie] minecraft:fire_aspect 1"));
        let empty_mob = game.mobs.iter().find(|m| m.id == empty_id).unwrap();
        assert!(finalize::item_stack(empty_mob, finalize::MAINHAND).is_none());
        let armed_mob = game.mobs.iter().find(|m| m.id == armed_id).unwrap();
        let stack = finalize::item_stack(armed_mob, finalize::MAINHAND).expect("held iron sword");
        assert_eq!(stack.enchantment_level("minecraft:fire_aspect"), 1);

        // An armor stand's held item is enchanted the same way.
        assert!(game.run_command(
            r#"summon minecraft:armor_stand 4.5 100 0.5 {NoGravity:1b,Tags:["armed_stand"],equipment:{mainhand:{id:"minecraft:iron_sword",count:1}}}"#,
        ));
        let stand_id = game
            .armor_stands
            .last()
            .expect("summoned armor stand")
            .id;
        assert!(game.run_command(
            "enchant @e[tag=armed_stand,limit=1] minecraft:sharpness 2"
        ));
        let feedback = serde_json::to_string(&game.ui.chat.recent_components(1)).unwrap();
        assert!(
            feedback.contains("commands.enchant.success.single"),
            "expected success feedback, got: {feedback}"
        );
        let stand = game.armor_stands.iter().find(|a| a.id == stand_id).unwrap();
        let stack = stand
            .equipment
            .get(finalize::MAINHAND)
            .expect("held iron sword");
        assert_eq!(stack.enchantment_level("minecraft:sharpness"), 2);
    });
}
