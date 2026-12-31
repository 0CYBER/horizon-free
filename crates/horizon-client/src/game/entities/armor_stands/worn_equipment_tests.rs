use super::*;
use horizon_client::items::Items;
use horizon_client::mobs::MobType;
use horizon_core::nbt::Tag;
use horizon_items::equipment::CHEST;

/// The equipment table the tests resolve against, built here: two assets
/// with the same layers under different names, iron's three layer types
/// and leather's dyeable pair.
pub(super) fn assets() -> ArmorStandAssets {
    use horizon_assets::resource_source::Resource;
    let json = |layers: &str| Resource::bytes(format!(r#"{{"layers":{layers}}}"#).into_bytes());
    ArmorStandAssets::load(
        &horizon_assets::resource_source::ResourceSource::indexed(
            std::collections::BTreeMap::from([
                (
                    "assets/minecraft/equipment/red.json".into(),
                    json(r#"{"humanoid":[{"texture":"minecraft:red"}]}"#),
                ),
                (
                    "assets/minecraft/equipment/blue.json".into(),
                    json(r#"{"humanoid":[{"texture":"minecraft:blue"}]}"#),
                ),
                (
                    "assets/minecraft/equipment/iron.json".into(),
                    json(
                        r#"{"humanoid":[{"texture":"minecraft:iron"}],
                            "humanoid_leggings":[{"texture":"minecraft:iron"}],
                            "humanoid_baby":[{"texture":"minecraft:iron"}]}"#,
                    ),
                ),
                (
                    "data/minecraft/trim_pattern/coast.json".into(),
                    Resource::bytes(br#"{"asset_id":"minecraft:coast"}"#.to_vec()),
                ),
                (
                    "data/minecraft/trim_material/gold.json".into(),
                    Resource::bytes(
                        br#"{"palette_id":"minecraft:trims/color_palettes/gold"}"#.to_vec(),
                    ),
                ),
                (
                    "assets/minecraft/equipment/leather.json".into(),
                    json(
                        r#"{"humanoid_baby":[
                            {"texture":"minecraft:leather",
                             "dyeable":{"color_when_undyed":10511680}},
                            {"texture":"minecraft:leather_overlay"}],
                            "horse_body":[
                            {"texture":"minecraft:leather",
                             "dyeable":{"color_when_undyed":-6265536}},
                            {"texture":"minecraft:leather_overlay"}]}"#,
                    ),
                ),
                (
                    "assets/minecraft/equipment/armadillo_scute.json".into(),
                    json(
                        r#"{"wolf_body":[
                            {"texture":"minecraft:armadillo_scute"},
                            {"texture":"minecraft:armadillo_scute_overlay",
                             "dyeable":{}}]}"#,
                    ),
                ),
                (
                    "assets/minecraft/equipment/red_carpet.json".into(),
                    json(r#"{"llama_body":[{"texture":"minecraft:red"}]}"#),
                ),
                (
                    "assets/minecraft/equipment/gold.json".into(),
                    json(
                        r#"{"horse_body":[{"texture":"minecraft:gold"}],
                            "nautilus_body":[{"texture":"minecraft:gold"}]}"#,
                    ),
                ),
            ]),
        ),
        None,
    )
}
/// A husk built here, without the prepared resources a test machine may not have:
/// its own model, and the baby one the renderer picks while it is a baby.
pub(super) fn husk() -> Mob {
    let model = Arc::new(Part {
        name: "root".into(),
        pose: [0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 1.0, 1.0, 1.0],
        polygons: Vec::new(),
        children: Vec::new(),
    });
    let mut kind = MobType {
        shadow: None,
        id: "minecraft:husk".into(),
        species: Species::Husk,
        width: 0.6,
        height: 1.95,
        eye_height: 1.74,
        category: "monster".into(),
        max_health: 20.0,
        speed: 0.23,
        flying_speed: 0.02,
        attack_damage: 3.0,
        attack_knockback: 0.0,
        follow_range: 16.0,
        step_height: 0.6,
        armor: 0.0,
        armor_toughness: 0.0,
        knockback_resistance: 0.0,
        jump_strength: 0.42,
        spawn_reinforcements: 0.0,
        attributes: Default::default(),
        item_stack_limits: Default::default(),
        attribute_bounds: Default::default(),
        gravity: 0.08,
        safe_fall_distance: 3.0,
        fall_damage_multiplier: 1.0,
        water_efficiency: 0.0,
        water_slowdown: 0.8,
        air_speed: 0.02,
        baby_scale: 0.5,
        always_baby: false,
        experience_multiplier: 1.0,
        head_rot_speed: 10.0,
        max_head_x_rot: 40.0,
        max_head_y_rot: 75.0,
        ambient_interval: 120,
        flags: Default::default(),
        model: model.clone(),
        layers: Default::default(),
        texture: "entity/zombie/husk".into(),
        brain: horizon_client::mobs::Brain::Passive,
        anim: horizon_client::mobs::Anim::Humanoid { zombie_arms: true },
        sounds: ["", "", ""],
        sound_overrides: Default::default(),
        food: Default::default(),
        tempt: Default::default(),
        passenger_attachments: Default::default(),
    };
    kind.layers.insert("husk_baby#main".into(), model);
    Mob::new(1, Arc::new(kind), horizon_core::geometry::Vec3::ZERO, 0.0)
}
/// A stack wearing `asset` in `slot` when it has one (`None`: the component
/// names the slot but no asset, as `carved_pumpkin`'s does).
pub(super) fn worn(item: &str, slot: &str, asset: Option<&str>) -> ItemStack {
    let mut stack = ItemStack::new(item, 1);
    let mut fields = vec![("slot", Tag::String(slot.into()))];
    if let Some(asset) = asset {
        fields.push(("asset_id", Tag::String(asset.into())));
    }
    stack
        .data_mut()
        .set_other("minecraft:equippable", Some(Tag::compound(fields)));
    stack
}
/// The textures the renderer draws for `m`'s worn equipment, in draw order.
fn textures(m: &Mob, assets: &ArmorStandAssets) -> Vec<String> {
    let items = Items::for_tests(Default::default());
    let worn = worn_equipment_layers(m, &items, assets);
    horizon_client::mobs::render::layers(m, 0.0, &worn)
        .iter()
        .map(|layer| layer.texture.to_string())
        .collect()
}
/// Two identical iron chestplates draw the asset their stack names, and a
/// stack whose `equippable` has no asset draws no layer at all.
#[test]
fn the_worn_texture_comes_from_the_stacks_equippable_asset() {
    let assets = assets();
    let mut m = husk();
    let mut red = husk();
    red.extra.equipment.set(
        CHEST,
        Some(worn(
            "minecraft:iron_chestplate",
            "chest",
            Some("minecraft:red"),
        )),
    );
    let mut blue = husk();
    blue.extra.equipment.set(
        CHEST,
        Some(worn(
            "minecraft:iron_chestplate",
            "chest",
            Some("minecraft:blue"),
        )),
    );
    assert_eq!(textures(&red, &assets), ["entity/equipment/humanoid/red"]);
    assert_eq!(textures(&blue, &assets), ["entity/equipment/humanoid/blue"]);
    // `HumanoidArmorLayer.shouldRender`: an asset is required.
    m.extra
        .equipment
        .set(CHEST, Some(worn("minecraft:carved_pumpkin", "chest", None)));
    assert!(textures(&m, &assets).is_empty());
}
/// `EquipmentLayerRenderer.renderLayers`: a mob's trimmed armour draws the
/// trim over its layers, white, on the slot's model; a baby's
/// `humanoid_baby` layers draw none (#20884).
#[test]
fn a_mobs_trimmed_armour_draws_the_trim_over_it_except_on_a_baby() {
    use horizon_items::equipment::LEGS;
    let assets = assets();
    let mut m = husk();
    let mut chest = worn("minecraft:iron_chestplate", "chest", Some("minecraft:iron"));
    chest.data_mut().trim = Some(("minecraft:gold".into(), "minecraft:coast".into()));
    let mut legs = worn("minecraft:iron_leggings", "legs", Some("minecraft:iron"));
    legs.data_mut().trim = Some(("minecraft:gold".into(), "minecraft:coast".into()));
    m.extra.equipment.set(CHEST, Some(chest));
    m.extra.equipment.set(LEGS, Some(legs));
    let gold = "minecraft:trims/color_palettes/gold";
    assert_eq!(
        textures(&m, &assets),
        [
            "entity/equipment/humanoid/iron".to_owned(),
            format!("horizon/trim/minecraft:trims/entity/humanoid/coast/{gold}"),
            "entity/equipment/humanoid_leggings/iron".to_owned(),
            format!("horizon/trim/minecraft:trims/entity/humanoid_leggings/coast/{gold}"),
        ]
    );
    let items = Items::for_tests(Default::default());
    let worn = worn_equipment_layers(&m, &items, &assets);
    let layers = horizon_client::mobs::render::layers(&m, 0.0, &worn);
    assert_eq!(layers[1].color, 0xFFFF_FFFF);
    assert_eq!(&*layers[1].model, "husk#chestplate");
    m.extra.age = -24000;
    assert_eq!(
        textures(&m, &assets),
        [
            "entity/equipment/humanoid_baby/iron",
            "entity/equipment/humanoid_baby/iron",
        ]
    );
}
/// Spawned equipment (`equip_stack`, as in the trial-chamber equipment
/// table) keeps the plain item on the mob, its trim and enchantments only
/// in the gear store: the trim still draws over the armour.
#[test]
fn a_spawned_mobs_store_only_trim_still_draws() {
    let assets = assets();
    let mut m = husk();
    let chest = worn("minecraft:iron_chestplate", "chest", Some("minecraft:iron"));
    m.extra.equipment.set(CHEST, Some(chest));
    horizon_client::mobs::gear::set_trim(
        &mut m,
        horizon_client::mobs::gear::CHEST,
        Some(("minecraft:gold".into(), "minecraft:coast".into())),
    );
    let gold = "minecraft:trims/color_palettes/gold";
    assert_eq!(
        textures(&m, &assets),
        [
            "entity/equipment/humanoid/iron".to_owned(),
            format!("horizon/trim/minecraft:trims/entity/humanoid/coast/{gold}"),
        ]
    );
}
/// `HumanoidArmorLayer.renderArmorPiece`: a baby wears the `humanoid_baby`
/// layers for every slot (leggings included), an adult the leggings' layers
/// for its legs (#7302).
#[test]
fn a_babys_armour_wears_the_humanoid_baby_equipment_layers() {
    use horizon_items::equipment::{FEET, HEAD, LEGS};
    let assets = assets();
    let mut m = husk();
    m.extra.age = -24000;
    m.extra.equipment.set(
        HEAD,
        Some(worn(
            "minecraft:iron_helmet",
            "head",
            Some("minecraft:iron"),
        )),
    );
    m.extra.equipment.set(
        LEGS,
        Some(worn(
            "minecraft:iron_leggings",
            "legs",
            Some("minecraft:iron"),
        )),
    );
    m.extra.equipment.set(
        FEET,
        Some(worn(
            "minecraft:leather_boots",
            "feet",
            Some("minecraft:leather"),
        )),
    );
    assert_eq!(
        textures(&m, &assets),
        [
            "entity/equipment/humanoid_baby/iron",
            "entity/equipment/humanoid_baby/iron",
            "entity/equipment/humanoid_baby/leather",
            "entity/equipment/humanoid_baby/leather_overlay",
        ]
    );
    // The leather layer takes the colour it has when undyed, its overlay none.
    let items = Items::for_tests(Default::default());
    let worn = worn_equipment_layers(&m, &items, &assets);
    let layers = horizon_client::mobs::render::layers(&m, 0.0, &worn);
    assert_eq!(layers[2].color, 0xFF40_65A0);
    assert_eq!(layers[3].color, 0xFFFF_FFFF);
    assert_eq!(&*layers[1].model, "husk_baby#leggings");
    m.extra.age = 0;
    assert_eq!(
        textures(&m, &assets)[1],
        "entity/equipment/humanoid_leggings/iron"
    );
}
