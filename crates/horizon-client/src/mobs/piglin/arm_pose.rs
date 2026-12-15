use super::{Mob, PiglinPose, Species};
use crate::items::ItemStack;

/// Vanilla items whose default prototype carries `DataComponents.TOOL`:
/// all 7 tiers of sword/axe/pickaxe/shovel/hoe plus mace, shears and trident.
fn is_vanilla_tool(item: &str) -> bool {
    let Some(name) = item.strip_prefix("minecraft:") else {
        return false;
    };
    if matches!(name, "mace" | "shears" | "trident") {
        return true;
    }
    let Some((tier, kind)) = name.split_once('_') else {
        return false;
    };
    matches!(
        tier,
        "wooden" | "stone" | "copper" | "iron" | "golden" | "diamond" | "netherite"
    ) && matches!(kind, "sword" | "axe" | "pickaxe" | "shovel" | "hoe")
}

/// `ItemStack.has(DataComponents.TOOL)` for `AbstractPiglin.isHoldingMeleeWeapon`.
fn has_tool_component(stack: &ItemStack) -> bool {
    if stack.count == 0 || &*stack.item == "minecraft:air" {
        return false;
    }
    if stack
        .data()
        .is_some_and(|d| d.other("!minecraft:tool").is_some())
    {
        return false;
    }
    if stack
        .data()
        .is_some_and(|d| d.other("minecraft:tool").is_some())
    {
        return true;
    }
    is_vanilla_tool(&stack.item)
}

/// `AbstractPiglin.isHoldingMeleeWeapon`: main hand has `DataComponents.TOOL`.
fn is_holding_melee_weapon(m: &Mob) -> bool {
    m.extra.main_hand_stack().is_some_and(has_tool_component)
}

/// `this.isHolding(Items.CROSSBOW) && CrossbowItem.isCharged(this.getWeaponItem())`.
/// `isHolding` takes either hand, but `getWeaponItem` is the main-hand stack
/// when the main hand is non-empty and the off-hand stack only otherwise, so
/// both checks read the weapon stack vanilla selects.
fn is_holding_charged_crossbow(m: &Mob) -> bool {
    use horizon_items::equipment::OFFHAND;
    let holding_crossbow = m.extra.main_hand_id() == Some("minecraft:crossbow")
        || m.extra.off_hand_id() == Some("minecraft:crossbow");
    let weapon = m
        .extra
        .main_hand_stack()
        .filter(|s| s.count > 0 && &*s.item != "minecraft:air")
        .or_else(|| m.extra.slot_stack(OFFHAND));
    let weapon_charged = weapon
        .and_then(|s| s.data())
        .is_some_and(|d| !d.charged.is_empty());
    holding_crossbow && weapon_charged
}

/// `Piglin.getArmPose` and `PiglinBrute.getArmPose`.
pub fn piglin_arm_pose(m: &Mob) -> PiglinPose {
    if m.species() == Species::PiglinBrute {
        return if m.ai.aggressive && is_holding_melee_weapon(m) {
            PiglinPose::MeleeWeapon
        } else {
            PiglinPose::Default
        };
    }
    if m.extra.scratch[0] > 0 {
        PiglinPose::Dancing
    } else if m.extra.piglin_loved_offhand {
        PiglinPose::AdmiringItem
    } else if m.ai.aggressive && is_holding_melee_weapon(m) {
        PiglinPose::MeleeWeapon
    } else if m.extra.flag {
        PiglinPose::CrossbowCharge
    } else if is_holding_charged_crossbow(m) {
        PiglinPose::CrossbowHold
    } else {
        PiglinPose::Default
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mobs::sensor_scan_tests::kind;
    use horizon_core::geometry::Vec3;
    use horizon_core::nbt::Tag;
    use std::collections::BTreeMap;
    use std::sync::Arc;

    fn piglin(species: Species) -> Mob {
        let mut kind = kind();
        Arc::make_mut(&mut kind).species = species;
        Mob::new(1, kind, Vec3::ZERO, 0.0)
    }

    fn charged_crossbow() -> ItemStack {
        let mut stack = ItemStack::new("minecraft:crossbow", 1);
        stack.data_mut().charged = vec![ItemStack::new("minecraft:arrow", 1)];
        stack
    }

    #[test]
    fn vanilla_pose_priority_orders_melee_before_crossbow_poses() {
        let mut m = piglin(Species::Piglin);
        // Set every pose trigger at once and strip them in vanilla priority order.
        m.extra.scratch[0] = 10;
        m.extra.piglin_loved_offhand = true;
        m.extra.set_slot_id(
            horizon_items::equipment::OFFHAND,
            Some("minecraft:gold_ingot".into()),
        );
        m.ai.aggressive = true;
        let mut tool_crossbow = charged_crossbow();
        tool_crossbow
            .data_mut()
            .set_other("minecraft:tool", Some(Tag::Compound(BTreeMap::new())));
        m.extra.set_main_hand_stack(Some(tool_crossbow));
        m.extra.flag = true;

        assert_eq!(piglin_arm_pose(&m), PiglinPose::Dancing);

        m.extra.scratch[0] = 0;
        assert_eq!(piglin_arm_pose(&m), PiglinPose::AdmiringItem);

        m.extra.piglin_loved_offhand = false;
        assert_eq!(piglin_arm_pose(&m), PiglinPose::MeleeWeapon);

        // Removing the tool component drops melee so CrossbowCharge wins over CrossbowHold.
        m.extra.set_main_hand_stack(Some(charged_crossbow()));
        assert_eq!(piglin_arm_pose(&m), PiglinPose::CrossbowCharge);

        m.extra.flag = false;
        assert_eq!(piglin_arm_pose(&m), PiglinPose::CrossbowHold);
    }

    #[test]
    fn melee_pose_requires_tool_component() {
        for tool in [
            "minecraft:golden_sword",
            "minecraft:golden_axe",
            "minecraft:mace",
            "minecraft:shears",
            "minecraft:trident",
        ] {
            let mut m = piglin(Species::Piglin);
            m.ai.aggressive = true;
            m.extra.set_main_hand(Some(tool.into()));
            assert_eq!(piglin_arm_pose(&m), PiglinPose::MeleeWeapon, "{tool}");
        }

        for non_tool in [
            "minecraft:stick",
            "minecraft:gold_ingot",
            "minecraft:iron_spear",
        ] {
            let mut m = piglin(Species::Piglin);
            m.ai.aggressive = true;
            m.extra.set_main_hand(Some(non_tool.into()));
            assert_eq!(piglin_arm_pose(&m), PiglinPose::Default, "{non_tool}");
        }

        // Patched `minecraft:tool` qualifies a non-tool item for melee.
        let mut m = piglin(Species::Piglin);
        m.ai.aggressive = true;
        let mut stick = ItemStack::new("minecraft:stick", 1);
        stick
            .data_mut()
            .set_other("minecraft:tool", Some(Tag::Compound(BTreeMap::new())));
        m.extra.set_main_hand_stack(Some(stick));
        assert_eq!(piglin_arm_pose(&m), PiglinPose::MeleeWeapon);

        // Removed `!minecraft:tool` disqualifies a vanilla sword from melee.
        let mut sword = ItemStack::new("minecraft:golden_sword", 1);
        sword
            .data_mut()
            .set_other("!minecraft:tool", Some(Tag::Compound(BTreeMap::new())));
        m.extra.set_main_hand_stack(Some(sword));
        assert_eq!(piglin_arm_pose(&m), PiglinPose::Default);

        // `PiglinBrute.getArmPose`: melee when aggressive with a tool, default otherwise.
        let mut brute = piglin(Species::PiglinBrute);
        brute.ai.aggressive = true;
        brute
            .extra
            .set_main_hand(Some("minecraft:golden_axe".into()));
        assert_eq!(piglin_arm_pose(&brute), PiglinPose::MeleeWeapon);

        brute.extra.set_main_hand(Some("minecraft:stick".into()));
        assert_eq!(piglin_arm_pose(&brute), PiglinPose::Default);

        brute.extra.set_main_hand_stack(Some(charged_crossbow()));
        assert_eq!(piglin_arm_pose(&brute), PiglinPose::Default);
    }

    #[test]
    fn crossbow_hold_requires_charged_crossbow_regardless_of_aggression() {
        // Non-aggressive piglin with a charged crossbow still holds it up.
        let mut m = piglin(Species::Piglin);
        m.ai.aggressive = false;
        m.extra.set_main_hand_stack(Some(charged_crossbow()));
        assert_eq!(piglin_arm_pose(&m), PiglinPose::CrossbowHold);

        // Aggressive piglin with an uncharged crossbow does not raise it.
        m.ai.aggressive = true;
        m.extra.set_main_hand(Some("minecraft:crossbow".into()));
        assert_eq!(piglin_arm_pose(&m), PiglinPose::Default);

        // Aggressive piglin with a charged crossbow raises it.
        m.extra.set_main_hand_stack(Some(charged_crossbow()));
        assert_eq!(piglin_arm_pose(&m), PiglinPose::CrossbowHold);
    }

    #[test]
    fn crossbow_hold_reads_charge_from_the_weapon_hand() {
        use horizon_items::equipment::OFFHAND;
        // Empty main hand: `getWeaponItem` is the off-hand stack, so its
        // charged crossbow raises the hold pose.
        let mut m = piglin(Species::Piglin);
        m.ai.aggressive = false;
        m.extra.set_slot_stack(OFFHAND, Some(charged_crossbow()));
        assert_eq!(piglin_arm_pose(&m), PiglinPose::CrossbowHold);

        // Non-empty main hand: `getWeaponItem` is the main-hand stack, so a
        // charged off-hand crossbow behind a stone does not raise it.
        m.extra.set_main_hand(Some("minecraft:stone".into()));
        assert_eq!(piglin_arm_pose(&m), PiglinPose::Default);

        // An uncharged main-hand crossbow likewise masks the charged one
        // behind it, exactly as vanilla's formula does.
        m.extra.set_main_hand(Some("minecraft:crossbow".into()));
        assert_eq!(piglin_arm_pose(&m), PiglinPose::Default);

        // Charging the main-hand crossbow itself raises the pose again.
        m.extra.set_main_hand_stack(Some(charged_crossbow()));
        assert_eq!(piglin_arm_pose(&m), PiglinPose::CrossbowHold);
    }
}
