use horizon_client::mobs::{Mob, Species};
use horizon_core::{geometry::Vec3, nbt::Tag};
use horizon_world::attributes::entity::Catalog;
use mod_api::ModEntry;

/// A mod's live-switch verdict is read once per version of the mod: a later look finds
/// it without reading the files again, a `--dev-mod` is always read, and the mod
/// replaced (a new modification time) is read again.
#[test]
fn a_mods_live_switch_verdict_is_read_once_per_version_of_it() {
    let dir = std::env::temp_dir().join(format!("horizon-verdict-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let ruby = dir.join("ruby");
    std::fs::create_dir_all(ruby.join("assets/ruby/lang")).unwrap();
    std::fs::create_dir_all(ruby.join("data/ruby")).unwrap();
    std::fs::write(ruby.join("assets/ruby/lang/en_us.json"), "{}").unwrap();
    let manifest = horizon_mod_package::Manifest::parse(
        "id = \"ruby\"\nname = \"Ruby\"\nversion = \"0.1.0\"\napi = \"0.2\"\n\
         side = \"both\"\ncapabilities = [\"registries\"]\n",
    )
    .unwrap();
    assert_eq!(verdict(&ruby, &manifest, false), Some(Ok(())));
    // Worldgen added below `data/ruby`: the mod folder's own time stays.
    let worldgen = ruby.join("data/ruby/worldgen/configured_feature");
    std::fs::create_dir_all(&worldgen).unwrap();
    std::fs::write(worldgen.join("ore.json"), "{}").unwrap();
    let switches_on_restart = Some(Err("horizon.mods.switch.worldgen"));
    assert_eq!(verdict(&ruby, &manifest, true), switches_on_restart);
    assert_eq!(verdict(&ruby, &manifest, false), Some(Ok(())));
    let later = std::time::SystemTime::now() + std::time::Duration::from_secs(5);
    let mut folder = std::fs::OpenOptions::new();
    folder.read(true);
    // Windows opens a folder only with FILE_FLAG_BACKUP_SEMANTICS, and sets its time only
    // with write access.
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        folder.write(true).custom_flags(0x0200_0000);
    }
    folder.open(&ruby).unwrap().set_modified(later).unwrap();
    assert_eq!(verdict(&ruby, &manifest, false), switches_on_restart);
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn native_declarations_follow_the_scoped_mod_fixture() {
    struct DeclaresBlock;
    #[mod_api::__subscriptions]
    impl mod_api::Hooks for DeclaresBlock {
        fn blocks(&self, _: &RegistrationContext, event: &mut mod_api::BlocksEvent<'_>) {
            event
                .blocks
                .push(mod_api::Block::new("test:blastproof", "minecraft:stone"));
        }
    }
    mod_platform::testing::with_mods(Vec::new().into(), || {
        assert!(native_declared().blocks.is_empty());
    });
    let mods = vec![mod_api::ModEntry::new("test", Box::new(DeclaresBlock))].into();
    mod_platform::testing::with_mods(mods, || {
        assert!(
            native_declared()
                .blocks
                .iter()
                .any(|b| b.id == "test:blastproof")
        );
    });
    mod_platform::testing::with_mods(Vec::new().into(), || {
        assert!(native_declared().blocks.is_empty());
    });
}

use super::*;
use horizon_mod_package::runtime::Runtime;
use mod_api::__private::native::BuiltMod;

#[test]
fn only_clients_collect_registered_keys() {
    let declared = [(
        "sample",
        mod_api::KeyRegistration::new("zoom", "key.keyboard.z"),
    )];
    assert_eq!(
        collect_key_mappings(ExecutionRole::Client, &declared).len(),
        1
    );
    assert!(collect_key_mappings(ExecutionRole::IntegratedServer, &declared).is_empty());
    assert!(collect_key_mappings(ExecutionRole::DedicatedServer, &declared).is_empty());
}

mod inventory {
    include!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/src/game/modding/mods/mod_inventory_tests.rs"
    ));
}

const BUILT: &[BuiltMod] = &[BuiltMod {
    id: "machine_sample",
    version: "0.3.0",
    side: mod_api::Side::Both,
}];

struct Fixture(PathBuf);
impl Fixture {
    fn new(label: &str) -> Self {
        let dir =
            std::env::temp_dir().join(format!("horizon-game-mods-{}-{label}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        Self(dir)
    }
    fn runtime(&self) -> Runtime {
        let dir = self.0.join("compiled");
        let package = dir.join(mod_list::NATIVE_DIR).join("machine_sample");
        let file = std::fs::File::open(self.0.join("machine_sample.hmod")).unwrap();
        zip::ZipArchive::new(file)
            .unwrap()
            .extract(&package)
            .unwrap();
        Runtime::load(&dir.join("horizon-engine"), BUILT).unwrap()
    }
}
impl Drop for Fixture {
    fn drop(&mut self) {
        std::fs::remove_dir_all(&self.0).unwrap();
    }
}

/// Runs `test` again in a child process whose working directory is its own
/// empty folder: the overlay's `.horizon-cache` lives under the working
/// directory, so children sharing one (the temp dir) race on that cache.
fn run_in_child(test: &str, mode: &str) {
    let cwd = std::env::temp_dir().join(format!(
        "horizon-game-mods-cwd-{}-{mode}",
        std::process::id()
    ));
    std::fs::create_dir_all(&cwd).unwrap();
    let status = std::process::Command::new(std::env::current_exe().unwrap())
        .current_dir(&cwd)
        .args(["--include-ignored", "--exact", test, "--nocapture"])
        .env(mode, "1")
        .status()
        .unwrap();
    std::fs::remove_dir_all(&cwd).unwrap();
    assert!(status.success());
}

/// A content mod's living type is a mob of its template's species under
/// its own id, with its own attributes: it saves its id with every field
/// its template's class saves, loads back as itself, and rolls its own
/// loot table. A thrown type stays a projectile.
#[test]
fn a_mod_living_type_is_its_templates_mob_with_its_own_attributes() {
    use horizon_client::mobs::drops::death_loot_table;
    let types = living_mod_types();
    let (zombie, ghoul) = (&types["minecraft:zombie"], &types["ruby:ghoul"]);
    assert_eq!(ghoul.species, Species::Zombie);
    assert_eq!(ghoul.class_id(), "minecraft:zombie");
    assert_eq!(types["ruby:settler"].species, Species::Villager);
    assert!(!types.contains_key("ruby:bolt"), "a thrown type is no mob");
    assert_eq!((zombie.max_health, ghoul.max_health), (20.0, 40.0));
    assert_eq!(ghoul.speed.to_bits(), zombie.speed.to_bits());
    assert_eq!(
        (ghoul.sounds, ghoul.texture.as_str()),
        (zombie.sounds, zombie.texture.as_str())
    );

    let at = Vec3::new(0.5, 64.0, 0.5);
    let (zombie, ghoul) = (
        Mob::new(1, zombie.clone(), at, 0.0),
        Mob::new(2, ghoul.clone(), at, 0.0),
    );
    assert_eq!(ghoul.health, 40.0);
    let saved =
        |m: &Mob| horizon_client::entity_nbt::mob_to_nbt(m, [0, 0, 0, 2], None, None, |_| None);
    let keys = |tag: &Tag| -> Vec<String> {
        let Tag::Compound(map) = tag else {
            panic!("a mob saves a compound");
        };
        map.keys().map(|k| k.to_string_lossy()).collect()
    };
    let (zombie_tag, ghoul_tag) = (saved(&zombie), saved(&ghoul));
    let Some(Tag::String(id)) = ghoul_tag.get("id") else {
        panic!("a saved mob has its id");
    };
    assert_eq!(id.to_string_lossy(), "ruby:ghoul");
    assert_eq!(
        keys(&ghoul_tag),
        keys(&zombie_tag),
        "it saves what a zombie saves"
    );
    for key in ["IsBaby", "CanBreakDoors", "DrownedConversionTime"] {
        assert!(keys(&ghoul_tag).iter().any(|k| k == key), "{key}");
    }
    let loaded = horizon_client::entity_nbt::mob_from_nbt(&ghoul_tag, &types, 3, None)
        .expect("it loads back");
    assert_eq!(
        (loaded.kind.id.as_str(), loaded.health),
        ("ruby:ghoul", 40.0)
    );
    assert_eq!(
        death_loot_table(&ghoul, true).as_deref(),
        Some("ruby:entities/ghoul")
    );
    assert_eq!(
        death_loot_table(&zombie, true).as_deref(),
        Some("minecraft:entities/zombie")
    );

    for (id, template, species, expected_health, expected_keys) in [
        (
            "ruby:archer",
            "minecraft:skeleton",
            Species::Skeleton,
            30.0,
            &["StrayConversionTime", "FreezingTime"][..],
        ),
        (
            "ruby:kelpie",
            "minecraft:drowned",
            Species::Drowned,
            26.0,
            // 26.4: a drowned saves its freezing tracker, not the drowning one
            // (`Zombie.addAdditionalSaveData` checks `convertsInWater`).
            &[
                "IsBaby",
                "CanBreakDoors",
                "FrostbiteConversionTime",
                "FreezingTime",
            ][..],
        ),
    ] {
        let (base, custom) = (&types[template], &types[id]);
        assert_eq!(custom.species, species, "{id}");
        assert_eq!(custom.class_id(), template, "{id}");
        assert_eq!(custom.max_health, expected_health, "{id}");
        assert_eq!(custom.speed.to_bits(), base.speed.to_bits(), "{id}");
        assert_eq!(
            (custom.sounds, custom.texture.as_str()),
            (base.sounds, base.texture.as_str()),
            "{id}"
        );
        let base_mob = Mob::new(4, base.clone(), at, 0.0);
        let custom_mob = Mob::new(5, custom.clone(), at, 0.0);
        assert_eq!(custom_mob.health, expected_health, "{id}");
        let (base_tag, custom_tag) = (saved(&base_mob), saved(&custom_mob));
        assert_eq!(keys(&custom_tag), keys(&base_tag), "{id}");
        for key in expected_keys {
            assert!(keys(&custom_tag).iter().any(|k| k == key), "{id}: {key}");
        }
        let loaded = horizon_client::entity_nbt::mob_from_nbt(&custom_tag, &types, 6, None)
            .expect("it loads back");
        assert_eq!(
            (loaded.kind.id.as_str(), loaded.health),
            (id, expected_health)
        );
        let expected_loot = format!("ruby:entities/{}", id.strip_prefix("ruby:").unwrap());
        assert_eq!(
            death_loot_table(&custom_mob, true).as_deref(),
            Some(expected_loot.as_str())
        );
    }
}

/// A content mod's tameable type (arismoko/horizon#4031) is its template's mob: a wolf, a
/// cat or a parrot, tamed and sitting, saves its owner, sitting and its
/// template's own field (a collar's colour, a parrot's variant) under its
/// own id and loads back as itself with all of them.
#[test]
fn a_mod_tameable_type_saves_and_loads_its_owner() {
    let types = living_mod_types();
    let owner = [1, 2, 3, 4];
    for (id, species, own) in [
        ("ruby:hound", Species::Wolf, ("CollarColor", Tag::Byte(14))),
        ("ruby:tabby", Species::Cat, ("CollarColor", Tag::Byte(3))),
        ("ruby:macaw", Species::Parrot, ("Variant", Tag::Int(2))),
    ] {
        let kind = types[id].clone();
        assert_eq!(kind.species, species, "{id}");
        let mut pet = Mob::new(1, kind, Vec3::new(0.5, 64.0, 0.5), 0.0);
        pet.extra.tame = true;
        pet.extra.owner = Some(owner);
        pet.extra.sitting = true;
        match species {
            Species::Parrot => pet.extra.variant = 2,
            _ => pet.extra.color = if species == Species::Wolf { 14 } else { 3 },
        }
        let tag = horizon_client::entity_nbt::mob_to_nbt(&pet, [0, 0, 0, 1], None, None, |_| None);
        let get = |key: &str| tag.get(key).cloned();
        assert_eq!(
            get("id"),
            Some(horizon_core::nbt::Tag::String(id.into())),
            "{id}"
        );
        assert_eq!(
            get("Owner"),
            Some(horizon_core::nbt::Tag::IntArray(owner.to_vec())),
            "{id}"
        );
        assert_eq!(
            get("Sitting"),
            Some(horizon_core::nbt::Tag::Byte(1)),
            "{id}"
        );
        assert_eq!(get(own.0), Some(own.1), "{id}");
        let loaded =
            horizon_client::entity_nbt::mob_from_nbt(&tag, &types, 2, None).expect("it loads back");
        assert_eq!(
            (
                loaded.kind.id.as_str(),
                loaded.species(),
                loaded.extra.tame,
                loaded.extra.owner,
                loaded.extra.sitting,
                (loaded.extra.color, loaded.extra.variant)
            ),
            (
                id,
                species,
                true,
                Some(owner),
                true,
                (pet.extra.color, pet.extra.variant)
            )
        );
    }
}

/// A mod's declared attribute set (arismoko/horizon#845, `EntityAttributeCreationEvent`)
/// reaches everything a mob of the type is: the fields it spawns with,
/// the finalize defaults and the live attribute map's catalog row —
/// built from the template's, so the reads of arismoko/horizon#1469 and arismoko/horizon#1493 answer the
/// declared values with no second copy.
#[test]
#[ignore = "daily"]
fn a_mods_declared_entity_attributes_reach_spawn_and_the_live_map() {
    let root = std::path::PathBuf::from(std::env::var_os("HORIZON_TEST_RESOURCES").unwrap());
    let catalog =
        Catalog::from_json(&horizon_world::json_file::read(&root.join("attributes.json")).unwrap())
            .unwrap();
    let declared = [
        ("minecraft:max_health".to_string(), 55.0),
        ("minecraft:movement_speed".to_string(), 0.4),
    ];
    let merged = catalog
        .with_entity_row("ruby:ghoul", "minecraft:zombie", &declared)
        .unwrap();
    let base = |catalog: &Catalog, entity: &str, name: &str| {
        catalog.default_base(entity, catalog.id(name).unwrap())
    };
    // The declared values, and the template's row under them.
    assert_eq!(
        base(&merged, "ruby:ghoul", "minecraft:max_health"),
        Some(55.0)
    );
    assert_eq!(
        base(&merged, "ruby:ghoul", "minecraft:movement_speed"),
        Some(0.4)
    );
    assert_eq!(
        base(&merged, "ruby:ghoul", "minecraft:attack_damage"),
        base(&catalog, "minecraft:zombie", "minecraft:attack_damage")
    );
    // The live map builds for the type and answers the declared values.
    let live = horizon_client::living_attributes::LivingAttributes::default();
    assert_eq!(
        live.read(
            &std::sync::Arc::new(merged.clone()),
            "ruby:ghoul",
            "minecraft:max_health",
            horizon_world::attribute_map::ValueKind::Computed,
            Vec::new
        ),
        Some(55.0)
    );
    // The type's fields spawn with them: the merged row takes the type's
    // attribute map and fields (`take_attribute_row`).
    let mut types = living_mod_types();
    let ghoul = types.get_mut("ruby:ghoul").unwrap();
    Arc::make_mut(ghoul)
        .take_attribute_row(Arc::new(merged.entity_row("ruby:ghoul").unwrap()), &merged);
    let ghoul = Mob::new(7, types["ruby:ghoul"].clone(), Vec3::ZERO, 0.0);
    assert_eq!(ghoul.health, 55.0, "the spawn's health");
    assert_eq!(ghoul.attrs.max_health, 55.0);
    assert_eq!(ghoul.attrs.speed, 0.4);
    assert_eq!(
        ghoul.kind.attributes.get("minecraft:max_health"),
        Some(&55.0),
        "the finalize defaults read the declared value"
    );
}

/// arismoko/horizon#812: a mod's declared attribute type joins the catalog before the
/// rows resolve (a mod entity's set names its own new attribute), and
/// the live map, an item's modifier, the saves and the sync set carry it
/// by string id — a guest's catalog built from the same mods decodes the
/// same network id.
#[test]
#[ignore = "daily"]
fn a_mods_declared_attribute_reaches_rows_the_live_map_saves_and_sync() {
    use horizon_client::lan;
    use horizon_client::living_attributes::{self, LivingAttributes};
    use horizon_world::attribute_map::ValueKind;
    use horizon_world::attributes::{Definition, Sentiment, entity::AddedAttribute};

    let root = std::path::PathBuf::from(std::env::var_os("HORIZON_TEST_RESOURCES").unwrap());
    let catalog =
        Catalog::from_json(&horizon_world::json_file::read(&root.join("attributes.json")).unwrap())
            .unwrap();
    let vanilla = catalog.attributes().count();
    // Two mods' attributes, declared in an order that is not the sorted
    // one; one syncable, one not.
    let declared = |mod_id: &str, id: &str, default, syncable, sentiment| AddedAttribute {
        mod_id: mod_id.into(),
        id: id.into(),
        definition: Definition::ranged(default, 0.0, 100.0).unwrap(),
        syncable,
        tooltip: horizon_world::attributes::Tooltip {
            sentiment,
            ..Default::default()
        },
    };
    let grown = catalog
        .with_attributes(&[
            declared("zeta", "zeta:fury", 15.0, false, Sentiment::default()),
            declared("ruby", "ruby:mana", 10.0, true, Sentiment::Negative),
        ])
        .unwrap();
    // After every vanilla attribute, sorted by mod id: ruby's first
    // though zeta's declared first, and vanilla ids never shift.
    let (mana, fury) = (
        grown.id("ruby:mana").unwrap(),
        grown.id("zeta:fury").unwrap(),
    );
    assert_eq!(mana.registry_id() as usize, vanilla);
    assert_eq!(fury.registry_id() as usize, vanilla + 1);
    assert_eq!(
        grown.id("minecraft:max_health"),
        catalog.id("minecraft:max_health")
    );
    // A mod entity's row names its own new attribute (arismoko/horizon#845's rows
    // resolve after the attributes join).
    let merged = grown
        .with_entity_row(
            "ruby:ghoul",
            "minecraft:zombie",
            &[("ruby:mana".into(), 42.0), ("zeta:fury".into(), 7.0)],
        )
        .unwrap();
    let live = LivingAttributes::default();
    assert_eq!(
        live.read(
            &std::sync::Arc::new(merged.clone()),
            "ruby:ghoul",
            "ruby:mana",
            ValueKind::Computed,
            Vec::new
        ),
        Some(42.0)
    );
    // An item's `attribute_modifiers` entry naming the mod attribute
    // reaches the live map (the worn-stack path's own write).
    let mut map =
        living_attributes::new_live(&std::sync::Arc::new(merged.clone()), "ruby:ghoul").unwrap();
    assert_eq!(map_value(&mut map, mana), 42.0);
    living_attributes::set_modifier(&mut map, "ruby:mana", "ruby:ring", 8.0, "add_value", true)
        .unwrap();
    assert_eq!(map_value(&mut map, mana), 50.0);
    // The sync set: a syncable attribute joins it, a non-syncable one
    // never does (`AttributeMap.getSyncableAttributes`).
    living_attributes::set_modifier(&mut map, "zeta:fury", "zeta:mark", 1.0, "add_value", true)
        .unwrap();
    let synced: std::collections::HashSet<i32> = lan::attributes::syncable(&map)
        .iter()
        .map(|s| s.attribute)
        .collect();
    assert!(synced.contains(&mana.registry_id()));
    assert!(!synced.contains(&fury.registry_id()));
    // Save → load round trip by string id.
    let saved = Tag::List(living_attributes::pack(&map, true));
    let mut again =
        living_attributes::new_live(&std::sync::Arc::new(merged.clone()), "ruby:ghoul").unwrap();
    living_attributes::apply_saved(&mut again, Some(&saved)).unwrap();
    // The saved base; the ring's transient modifier is equipment, not
    // saved — as vanilla's `AttributeInstance.Packed` keeps permanent
    // modifiers only.
    assert_eq!(map_value(&mut again, mana), 42.0);
    // A save whose attribute the loaded catalog does not know is
    // skipped, as vanilla warns and skips: no panic, the map whole.
    let mut vanilla_map =
        living_attributes::new_live(&std::sync::Arc::new(catalog.clone()), "minecraft:zombie")
            .unwrap();
    living_attributes::apply_saved(&mut vanilla_map, Some(&saved)).unwrap();
    assert!(lan::attributes::syncable(&vanilla_map).is_empty());
    // The network id decodes on a guest's catalog built from the same
    // mods declaring in another order: the snapshot's numbers find the
    // same attributes.
    let guest_catalog = catalog
        .with_attributes(&[
            declared("ruby", "ruby:mana", 10.0, true, Sentiment::Negative),
            declared("zeta", "zeta:fury", 15.0, false, Sentiment::default()),
        ])
        .unwrap()
        .with_entity_row(
            "ruby:ghoul",
            "minecraft:zombie",
            &[("ruby:mana".into(), 42.0), ("zeta:fury".into(), 7.0)],
        )
        .unwrap();
    let snapshots = lan::attributes::syncable(&map);
    let mut guest =
        living_attributes::new_live(&std::sync::Arc::new(guest_catalog), "ruby:ghoul").unwrap();
    lan::attributes::apply(&mut guest, &snapshots);
    assert_eq!(map_value(&mut guest, mana), 50.0);

    fn map_value(
        map: &mut horizon_client::living_attributes::Live,
        id: horizon_world::attributes::entity::AttributeId,
    ) -> f64 {
        // The first read creates the instance, as `getInstance` does.
        let key = map
            .keys()
            .iter()
            .find(|key| key.attribute() == id)
            .cloned()
            .unwrap();
        let Ok(Some(handle)) = map.get_instance(Some(key)) else {
            panic!("the type has the attribute")
        };
        map.instance(&handle).unwrap().value()
    }
}

/// A declared set's merged row — the template's with the declared set on
/// top — is the type's one record: a content row's own value (the
/// ghoul's 40 health) gives way to the template's, so a mob of the type
/// spawns with what the live attribute map answers (arismoko/horizon#845, review).
#[test]
#[ignore = "daily"]
fn a_declared_type_spawns_with_its_merged_row_not_its_content_row() {
    let root = std::path::PathBuf::from(std::env::var_os("HORIZON_TEST_RESOURCES").unwrap());
    let catalog =
        Catalog::from_json(&horizon_world::json_file::read(&root.join("attributes.json")).unwrap())
            .unwrap();
    // Only the speed is declared: the merged row keeps the template's
    // health (a zombie's 20), not the content row's 40.
    let declared = [("minecraft:movement_speed".to_string(), 0.4)];
    let merged = catalog
        .with_entity_row("ruby:ghoul", "minecraft:zombie", &declared)
        .unwrap();
    let mut types = living_mod_types();
    let ghoul = types.get_mut("ruby:ghoul").unwrap();
    assert_eq!(ghoul.max_health, 40.0, "the content row's own value");
    Arc::make_mut(ghoul)
        .take_attribute_row(Arc::new(merged.entity_row("ruby:ghoul").unwrap()), &merged);
    let ghoul = Mob::new(7, types["ruby:ghoul"].clone(), Vec3::ZERO, 0.0);
    assert_eq!(
        ghoul.health, 20.0,
        "the template's health through the merged row"
    );
    assert_eq!(ghoul.attrs.max_health, 20.0);
    assert_eq!(ghoul.attrs.speed, 0.4, "the declared speed");
    let live = horizon_client::living_attributes::LivingAttributes::default();
    assert_eq!(
        live.read(
            &std::sync::Arc::new(merged),
            "ruby:ghoul",
            "minecraft:max_health",
            horizon_world::attribute_map::ValueKind::Computed,
            Vec::new
        ),
        Some(20.0),
        "the live map answers the same row"
    );
}

/// A mod that adds an attribute vanilla zombies lack (arismoko/horizon#846,
/// `EntityAttributeModificationEvent`) changes the zombie type's default:
/// a zombie spawned after load answers it through the live attribute map
/// and carries it in its finalize defaults, while the rest of its row
/// and its spawn fields stay the zombie's.
#[test]
fn a_mods_attribute_addition_reaches_new_vanilla_zombies() {
    use horizon_world::attribute_map::ValueKind;
    use mod_api::{Hooks, Registrar};

    struct Lucky;
    #[mod_api::__subscriptions]
    impl Hooks for Lucky {
        fn register(&self, registrar: &mut dyn Registrar, _: &RegistrationContext) {
            registrar
                .modify_entity_attributes(
                    "minecraft:zombie",
                    vec![("minecraft:luck".to_string(), Some(2.5))],
                )
                .unwrap();
        }
    }
    crate::game::api_values::install_parts(&[ModEntry::new("lucky", Box::new(Lucky))]).unwrap();

    let bits = |n: f64| format!("{:016x}", n.to_bits());
    let catalog = Arc::new(
        Catalog::from_json(&serde_json::json!({
            "data_version": horizon_world::DATA_VERSION,
            "attributes": [
                {"id": "minecraft:max_health", "default": bits(20.0), "min": bits(1.0), "max": bits(1024.0), "syncable": true},
                {"id": "minecraft:movement_speed", "default": bits(0.7), "min": bits(0.0), "max": bits(1024.0), "syncable": true},
                {"id": "minecraft:luck", "default": bits(0.0), "min": bits(-1024.0), "max": bits(1024.0), "syncable": true}
            ],
            "entities": {
                "minecraft:zombie": {
                    "minecraft:max_health": bits(20.0),
                    "minecraft:movement_speed": bits(0.23000000417232513)
                }
            }
        }))
        .unwrap(),
    );
    let read = |catalog: &Arc<Catalog>, name: &str| {
        horizon_client::living_attributes::LivingAttributes::default().read(
            catalog,
            "minecraft:zombie",
            name,
            ValueKind::Computed,
            Vec::new,
        )
    };
    assert_eq!(
        read(&catalog, "minecraft:luck"),
        None,
        "vanilla zombies lack it"
    );

    // core.motion, then rest.mobs, as the resource load runs them.
    let modifications = mod_api::__private::entity_attribute_modifications();
    assert_eq!(modifications.len(), 1);
    let added = Arc::new(
        super::super::resource_load::with_mod_attribute_additions(&catalog, &modifications)
            .unwrap(),
    );
    let mut types: std::collections::HashMap<_, _> = living_mod_types()
        .into_iter()
        .map(|(id, kind)| (id, Arc::unwrap_or_clone(kind)))
        .collect();
    super::super::resource_load::take_modified_attribute_rows(&mut types, &added, &modifications);

    let zombie = Mob::new(
        7,
        Arc::new(types["minecraft:zombie"].clone()),
        Vec3::ZERO,
        0.0,
    );
    assert_eq!(read(&added, "minecraft:luck"), Some(2.5), "the live map");
    assert_eq!(
        zombie.kind.attributes.get("minecraft:luck"),
        Some(&2.5),
        "the finalize defaults"
    );
    assert_eq!(read(&added, "minecraft:max_health"), Some(20.0));
    assert_eq!(zombie.health, 20.0, "the spawn's health");
    assert_eq!(zombie.attrs.speed, 0.23000000417232513);
    // Types nobody modified keep their rows.
    assert_eq!(
        types["minecraft:villager"].attributes.get("minecraft:luck"),
        None
    );
}

/// An addition the catalog cannot place (an attribute it does not know,
/// or a type with no attribute row) refuses the resource load, naming
/// the type.
#[test]
fn a_mods_attribute_addition_to_an_unknown_row_refuses_the_load() {
    use mod_api::__private::EntityAttributeModification;

    let catalog = Catalog::from_json(&serde_json::json!({
        "data_version": horizon_world::DATA_VERSION,
        "attributes": [
            {"id": "minecraft:luck", "default": "0000000000000000", "min": "c090000000000000", "max": "4090000000000000", "syncable": true}
        ],
        "entities": {"minecraft:zombie": {}}
    }))
    .unwrap();
    let addition = |entity: &str, attribute: &str| EntityAttributeModification {
        entity: entity.into(),
        attributes: vec![(attribute.into(), None)],
    };
    let error = super::super::resource_load::with_mod_attribute_additions(
        &catalog,
        &[addition("minecraft:zombie", "lucky:magic_resistance")],
    )
    .err()
    .unwrap();
    assert!(error.contains("minecraft:zombie"), "{error}");
    assert!(error.contains("lucky:magic_resistance"), "{error}");
    let error = super::super::resource_load::with_mod_attribute_additions(
        &catalog,
        &[addition("ruby:ghoul", "minecraft:luck")],
    )
    .err()
    .unwrap();
    assert!(error.contains("ruby:ghoul"), "{error}");
}

/// A content mod's type from the wandering trader, the neutral template
/// whose behaviour is all goals: a trader under its own id, with a
/// trader's goals, that saves what a trader saves and loads back.
#[test]
fn a_mod_trader_type_is_a_wandering_trader_under_its_own_id() {
    let types = living_mod_types();
    let merchant = &types["ruby:merchant"];
    assert_eq!(merchant.species, Species::WanderingTrader);
    assert_eq!(merchant.class_id(), "minecraft:wandering_trader");
    let at = horizon_core::geometry::Vec3::new(0.5, 64.0, 0.5);
    let trader = Mob::new(1, types["minecraft:wandering_trader"].clone(), at, 0.0);
    let merchant = Mob::new(2, merchant.clone(), at, 0.0);
    assert!(merchant.ai.goals.has("Float") && trader.ai.goals.has("Float"));
    let saved =
        |m: &Mob| horizon_client::entity_nbt::mob_to_nbt(m, [0, 0, 0, 2], None, None, |_| None);
    let keys = |tag: &Tag| -> Vec<String> {
        let Tag::Compound(map) = tag else {
            panic!("a mob saves a compound");
        };
        map.keys().map(|k| k.to_string_lossy()).collect()
    };
    let tag = saved(&merchant);
    assert_eq!(
        keys(&tag),
        keys(&saved(&trader)),
        "it saves what a trader saves"
    );
    let loaded =
        horizon_client::entity_nbt::mob_from_nbt(&tag, &types, 3, None).expect("it loads back");
    assert_eq!(
        (loaded.kind.id.as_str(), loaded.species()),
        ("ruby:merchant", Species::WanderingTrader)
    );
}

#[test]
fn fluid_models_recollection_changes_model_identifiers() {
    use mod_api::{FluidModel, Hooks, RegisterFluidModelsEvent};
    use mod_platform::testing::with_mods;
    use std::sync::atomic::{AtomicUsize, Ordering};
    #[derive(Default)]
    struct Models(Arc<AtomicUsize>);
    #[mod_api::horizon_mod]
    impl Hooks for Models {
        fn register_fluid_models(
            &self,
            _: &RegistrationContext,
            event: &mut RegisterFluidModelsEvent<'_>,
        ) {
            let generation = self.0.load(Ordering::SeqCst);
            let mut model = FluidModel::default();
            model.fluid = "reload_fluid:oil".into();
            model.still = Some(format!("reload_fluid:block/oil_{generation}"));
            event.models.push(model);
        }
    }
    let generation = Arc::new(AtomicUsize::new(0));
    with_mods(
        vec![ModEntry::new(
            "reload_fluid",
            Box::new(Models(generation.clone())),
        )]
        .into(),
        || {
            mod_platform::__private::with_test_packages(&["reload_fluid"], || {
                horizon_client::fluid_models::set_world_looks([
                    &horizon_mod_package::content::FluidLook {
                        id: "reload_fluid:oil".into(),
                        sprite: None,
                        tint: None,
                        bucket_item: None,
                        light_level: 0,
                        world: Some(Default::default()),
                    },
                ]);
                register_fluid_models(ExecutionRole::Client);
                assert_eq!(
                    horizon_client::fluid_models::resolved()[0].still,
                    "reload_fluid:block/oil_0"
                );
                generation.store(1, Ordering::SeqCst);
                register_fluid_models(ExecutionRole::Client);
                assert_eq!(
                    horizon_client::fluid_models::resolved()[0].still,
                    "reload_fluid:block/oil_1"
                );
                // An item's fluid layer follows the same reload.
                let item_still = || {
                    horizon_client::fluid_models::item_appearance("reload_fluid:oil")
                        .map(|appearance| appearance.still)
                };
                assert_eq!(item_still().as_deref(), Some("reload_fluid:block/oil_1"));
                horizon_client::fluid_models::register(vec![]);
                horizon_client::fluid_models::set_world_looks([]);
                assert_eq!(item_still(), None);
            });
        },
    );
}

#[test]
fn fluid_models_collect_only_on_the_client() {
    use mod_api::FluidModel;
    use mod_api::{Hooks, RegisterFluidModelsEvent};
    use mod_platform::testing::with_mods;
    #[derive(Default)]
    struct Models;
    #[mod_api::horizon_mod]
    impl Hooks for Models {
        fn register_fluid_models(
            &self,
            _: &RegistrationContext,
            event: &mut RegisterFluidModelsEvent<'_>,
        ) {
            let mut model = FluidModel::default();
            model.fluid = "registration_test:oil".into();
            model.flowing = Some("registration_test:block/oil_flow".into());
            model.overlay = Some("registration_test:block/oil_overlay".into());
            event.models.push(model);
        }
    }
    with_mods(
        vec![ModEntry::new("registration_test", Box::new(Models))].into(),
        || {
            mod_platform::__private::with_test_packages(&["registration_test"], || {
                for server in [
                    ExecutionRole::IntegratedServer,
                    ExecutionRole::DedicatedServer,
                ] {
                    assert_eq!(collect_fluid_models(server), None);
                }
                let models = collect_fluid_models(ExecutionRole::Client).unwrap();
                assert_eq!(models.len(), 1);
                assert_eq!(models[0].fluid, "registration_test:oil");
                assert_eq!(
                    models[0].flowing.as_deref(),
                    Some("registration_test:block/oil_flow")
                );
                assert_eq!(
                    models[0].overlay.as_deref(),
                    Some("registration_test:block/oil_overlay")
                );
            });
        },
    );
}

include!("tests_overlay.rs");
