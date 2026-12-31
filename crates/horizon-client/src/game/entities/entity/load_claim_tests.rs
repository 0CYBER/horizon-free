/// `Mob` is first in `entity_lists!` and claims every id in `mob_types`;
/// the old load tried every other kind first. Both agree only while no
/// mob species shares an id with another kind, which this checks.
#[test]
fn no_mob_species_is_an_id_another_kind_loads() {
    let others = [
        "minecraft:item",
        "minecraft:experience_orb",
        "minecraft:arrow",
        "minecraft:spectral_arrow",
        "minecraft:llama_spit",
        "minecraft:shulker_bullet",
        "minecraft:fireball",
        "minecraft:small_fireball",
        "minecraft:wind_charge",
        "minecraft:breeze_wind_charge",
        "minecraft:falling_block",
        "minecraft:trident",
        "minecraft:firework_rocket",
        "minecraft:tnt",
        "minecraft:armor_stand",
        "minecraft:ominous_item_spawner",
        "minecraft:ender_dragon",
        "minecraft:end_crystal",
        "minecraft:item_frame",
        "minecraft:glow_item_frame",
        "minecraft:cushion",
        "minecraft:painting",
    ];
    for def in horizon_client::mobs::species::ALL {
        let id = format!("minecraft:{}", def.name);
        assert!(!others.contains(&id.as_str()), "{id}");
        assert!(
            horizon_client::entity_nbt::throwable_kind(&id).is_none(),
            "{id}"
        );
        assert!(super::super::boats::any_boat_wood(&id).is_none(), "{id}");
        assert!(
            super::super::minecarts::CartKind::from_id(&id).is_none(),
            "{id}"
        );
    }
}
