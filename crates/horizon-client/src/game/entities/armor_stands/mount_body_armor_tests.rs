use super::worn_equipment_tests::{assets, husk, worn};
use super::*;
use horizon_client::items::{ItemStack, Items};
use horizon_client::mobs::{Mob, Species};
use horizon_core::nbt::Tag;
use std::sync::Arc;

/// `WolfArmorLayer` and `SimpleEquipmentLayer(HORSE_BODY)` draw every layer of
/// the body stack's asset (`EquipmentLayerRenderer.renderLayers`): wolf armour's
/// dyeable overlay has no colour when undyed, so only a dyed stack draws it, in
/// the dye's colour; leather horse armour's base takes the dye over its brown,
/// and its overlay is drawn untinted over it.
#[test]
fn body_armour_draws_its_assets_layers_in_the_dye_colour() {
    let assets = assets();
    let items = Items::for_tests(Default::default());
    let body = |m: &Mob| -> Vec<(String, u32)> {
        let worn = worn_equipment_layers(m, &items, &assets);
        horizon_client::mobs::render::layers(m, 0.0, &worn)
            .into_iter()
            .filter(|l| l.worn == Some(mod_api::EquipmentRenderSlot::Body))
            .map(|l| (l.texture.to_string(), l.color))
            .collect()
    };
    let of = |species: Species, stack: ItemStack| {
        let mut m = husk();
        Arc::make_mut(&mut m.kind).species = species;
        m.extra.tame = true;
        m.extra.set_body_stack(Some(stack));
        m
    };
    let scute = "entity/equipment/wolf_body/armadillo_scute";
    let armour = worn(
        "minecraft:wolf_armor",
        "body",
        Some("minecraft:armadillo_scute"),
    );
    let mut wolf = of(Species::Wolf, armour.clone());
    assert_eq!(body(&wolf), [(scute.to_owned(), 0xFFFF_FFFF)]);
    let mut red = armour;
    red.data_mut().dyed_color = Some(0xFF_0000);
    wolf.extra.set_body_stack(Some(red));
    assert_eq!(
        body(&wolf),
        [
            (scute.to_owned(), 0xFFFF_FFFF),
            (format!("{scute}_overlay"), 0xFF00_00FF),
        ]
    );
    let leather = "entity/equipment/horse_body/leather";
    let armour = worn(
        "minecraft:leather_horse_armor",
        "body",
        Some("minecraft:leather"),
    );
    let mut horse = of(Species::Horse, armour.clone());
    assert_eq!(
        body(&horse),
        [
            (leather.to_owned(), 0xFF40_65A0),
            (format!("{leather}_overlay"), 0xFFFF_FFFF),
        ]
    );
    let mut blue = armour;
    blue.data_mut().dyed_color = Some(0x00_00FF);
    horse.extra.set_body_stack(Some(blue));
    assert_eq!(
        body(&horse),
        [
            (leather.to_owned(), 0xFFFF_0000),
            (format!("{leather}_overlay"), 0xFFFF_FFFF),
        ]
    );
}

/// Llama decor and nautilus body armour resolve through the worn stack's
/// effective `minecraft:equippable` asset (including custom-named stacks
/// and `!minecraft:equippable` removals), not by item ID suffix.
#[test]
fn mount_body_layers_resolve_from_equippable_asset() {
    let assets = assets();
    let mut items = Items::for_tests(Default::default());
    let map = Arc::make_mut(&mut items.items);
    map.insert(
        "minecraft:red_carpet".into(),
        horizon_client::items::ItemInfo {
            equip_slot: Some("body".into()),
            equip_asset: Some("minecraft:red_carpet".into()),
            ..Default::default()
        },
    );
    map.insert(
        "minecraft:golden_nautilus_armor".into(),
        horizon_client::items::ItemInfo {
            equip_slot: Some("body".into()),
            equip_asset: Some("minecraft:gold".into()),
            ..Default::default()
        },
    );
    let of = |species: Species, stack: ItemStack| {
        let mut m = husk();
        let mut kind = (*m.kind).clone();
        kind.species = species;
        m.kind = Arc::new(kind);
        m.extra.set_body_stack(Some(stack));
        m
    };
    let drawn = |m: &Mob| {
        let worn = worn_equipment_layers(m, &items, &assets);
        horizon_client::mobs::render::layers(m, 0.0, &worn)
            .into_iter()
            .map(|l| (l.model.into_owned(), l.texture.into_owned()))
            .collect::<Vec<_>>()
    };

    // Custom-named stacks carrying a body equippable component resolve their asset.
    let custom_rug = worn("mymod:fancy_rug", "body", Some("minecraft:red_carpet"));
    assert_eq!(
        drawn(&of(Species::Llama, custom_rug)),
        [(
            "llama#decor".to_owned(),
            "entity/equipment/llama_body/red".to_owned()
        )]
    );
    let custom_shell = worn("mymod:golden_shell", "body", Some("minecraft:gold"));
    assert_eq!(
        drawn(&of(Species::Nautilus, custom_shell.clone())),
        [(
            "nautilus_armor#main".to_owned(),
            "entity/equipment/nautilus_body/gold".to_owned()
        )]
    );
    assert_eq!(
        drawn(&of(Species::Horse, custom_shell)),
        [(
            "horse_armor#main".to_owned(),
            "entity/equipment/horse_body/gold".to_owned()
        )]
    );

    // Vanilla-named stacks with `!minecraft:equippable` removed draw no body armour
    // (and a trader llama falls back to its trader blanket).
    let mut stripped_carpet = ItemStack::new("minecraft:red_carpet", 1);
    stripped_carpet.data_mut().set_other(
        "!minecraft:equippable",
        Some(Tag::Compound(Default::default())),
    );
    assert!(drawn(&of(Species::Llama, stripped_carpet.clone())).is_empty());
    assert_eq!(
        drawn(&of(Species::TraderLlama, stripped_carpet)),
        [(
            "llama#decor".to_owned(),
            "entity/equipment/llama_body/trader_llama".to_owned()
        )]
    );

    // An asset id suppresses the blanket even if it supplies no llama layers.
    let missing = worn("minecraft:stick", "body", Some("example:missing"));
    assert!(drawn(&of(Species::TraderLlama, missing)).is_empty());

    let mut stripped_nautilus = ItemStack::new("minecraft:golden_nautilus_armor", 1);
    stripped_nautilus.data_mut().set_other(
        "!minecraft:equippable",
        Some(Tag::Compound(Default::default())),
    );
    assert!(drawn(&of(Species::Nautilus, stripped_nautilus)).is_empty());
}
