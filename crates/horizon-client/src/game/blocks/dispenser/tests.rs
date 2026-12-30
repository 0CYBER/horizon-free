use super::*;
use horizon_client::chunk::Chunk;
use horizon_core::nbt::Tag;

/// What a dispense probe part heard: which part, and the dispenser it was for.
#[derive(Clone, Default)]
struct Heard(std::sync::Arc<std::sync::Mutex<Vec<(&'static str, [i32; 3], u32)>>>);

impl Heard {
    fn record(&self, part: &'static str, pos: [i32; 3], state: u32) {
        self.0.lock().unwrap().push((part, pos, state));
    }
    fn take(&self) -> Vec<(&'static str, [i32; 3], u32)> {
        std::mem::take(&mut *self.0.lock().unwrap())
    }
}

/// Answers for the faced block for dirt and cobblestone, whatever the item's own part says.
struct Front(Heard);
#[mod_api::horizon_part]
impl mod_api::BlockPart for Front {
    fn dispense_method(
        &self,
        _: &mut dyn mod_api::ServerHost,
        event: &mut mod_api::DispenseMethodEvent<'_>,
    ) -> Option<mod_api::Dispensed> {
        let state = crate::game::api_values::TryIntoEngine::try_into_engine(&event.state, &())
            .unwrap()
            .0;
        self.0.record("block", event.pos, state);
        let item = event.stack.item();
        let answers = ["minecraft:dirt", "minecraft:cobblestone"]
            .iter()
            .any(|name| item == mod_api::__private::item_key(name).unwrap());
        answers.then_some((None, FAIL))
    }
}

/// Answers for the item it is attached to, if the block in front let it.
struct Item(Heard);
#[mod_api::horizon_part]
impl mod_api::ItemPart for Item {
    fn dispense_item(
        &self,
        _: &mut dyn mod_api::ServerHost,
        event: &mut mod_api::DispenseItemEvent<'_>,
    ) -> Option<mod_api::Dispensed> {
        self.0.record("item", event.pos, 0);
        Some((None, CLICK))
    }
}

struct Probe(Heard);
#[mod_api::__subscriptions]
impl mod_api::Hooks for Probe {
    fn register(&self, r: &mut dyn mod_api::Registrar, _: &mod_api::RegistrationContext) {
        let stone = r.block_key("minecraft:stone");
        r.block_part(stone, Front(self.0.clone()));
        for item in ["minecraft:stone", "minecraft:cobblestone"] {
            let item = r.item_key(item);
            r.item_part(item, Item(self.0.clone()));
        }
    }
}

/// `DispenserBlock.getDispenseMethod`: the block the dispenser faces
/// answers first and wins for any item; with no answer from it the item's
/// part decides; with neither, vanilla drops one item as before.
#[test]
#[ignore = "daily"]
fn the_faced_block_answers_before_the_item_and_vanilla_stands_when_no_part_listens() {
    let heard = Heard::default();
    let mods: mod_api::Mods = vec![mod_api::ModEntry::new(
        "dispense_probe",
        Box::new(Probe(heard.clone())),
    )]
    .into();
    super::super::api_values::install_parts(&mods).unwrap();
    mod_platform::testing::with_mods(mods, || {
        super::super::native_entity_refs::tests::with_game(|game| {
            game.options.dedicated = Some(Vec::new());
            game.world
                .chunks
                .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
            let stone = game
                .pack
                .assets
                .registry
                .default_state("minecraft:stone")
                .unwrap();
            let air = game
                .pack
                .assets
                .registry
                .default_state("minecraft:air")
                .unwrap();
            // The dispenser at (5, 64, 5) faces stone.
            game.world.set(6, 64, 5, stone).unwrap();
            game.audio.capture = Some(Vec::new());
            let dispense = |game: &mut Game<'_>, item: &str| {
                game.dispense_item((5, 64, 5), Direction::East, ItemStack::new(item, 1))
                    .unwrap()
            };

            // 1. The faced block answers for an item with no part of its own: it wins, and
            //    the slot is emptied with the event it chose.
            assert_eq!(dispense(game, "minecraft:dirt"), None);
            assert_eq!(heard.take(), [("block", [5, 64, 5], stone.0)]);
            assert_eq!(
                game.audio.capture.as_ref().unwrap().last().unwrap().event,
                "minecraft:block.dispenser.fail"
            );
            assert!(
                game.dropped.is_empty(),
                "the block's answer owns the dispense"
            );
            game.audio.capture.as_mut().unwrap().clear();

            // 2. The faced block answers for an item that has its own part: its answer wins
            //    and the item's part is never asked.
            assert_eq!(dispense(game, "minecraft:cobblestone"), None);
            assert_eq!(heard.take(), [("block", [5, 64, 5], stone.0)]);
            assert_eq!(
                game.audio.capture.as_ref().unwrap().last().unwrap().event,
                "minecraft:block.dispenser.fail"
            );
            assert!(game.dropped.is_empty());
            game.audio.capture.as_mut().unwrap().clear();

            // 3. No block answer: the item's part decides.
            assert_eq!(dispense(game, "minecraft:stone"), None);
            assert_eq!(
                heard.take(),
                [("block", [5, 64, 5], stone.0), ("item", [5, 64, 5], 0)]
            );
            assert_eq!(
                game.audio.capture.as_ref().unwrap().last().unwrap().event,
                "minecraft:block.dispenser.dispense"
            );
            assert!(game.dropped.is_empty());
            game.audio.capture.as_mut().unwrap().clear();

            // 4. Neither the block in front nor the item has a part: vanilla drops one.
            game.world.set(6, 64, 5, air).unwrap();
            assert_eq!(dispense(game, "minecraft:stick"), None);
            assert!(heard.take().is_empty());
            assert_eq!(game.dropped.len(), 1);
            assert_eq!(game.dropped[0].stack, ItemStack::new("minecraft:stick", 1));
            assert_eq!(
                game.audio.capture.as_ref().unwrap().last().unwrap().event,
                "minecraft:block.dispenser.dispense"
            );
        });
    });
}

/// `AbstractArrow`'s constructor is the only projectile constructor that
/// applies a stack's implicit components: a dispensed snowball from a
/// `can_break` stack saves no predicate, a dispensed arrow saves its
/// stack's.
#[test]
#[ignore = "daily"]
fn a_dispensed_snowball_gains_no_can_break_but_a_dispensed_arrow_keeps_its_stacks() {
    super::super::native_entity_refs::tests::with_game(|game| {
        game.options.dedicated = Some(Vec::new());
        game.world
            .chunks
            .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
        let predicate = horizon_core::nbt::parse_snbt("{blocks:\"minecraft:chorus_flower\"}")
            .unwrap()
            .0;
        let stack_with = |item: &str| {
            let mut stack = ItemStack::new(item, 1);
            stack
                .data_mut()
                .set_other("minecraft:can_break", Some(predicate.clone()));
            stack
        };
        let dispensed = |game: &mut Game<'_>, item: &str| {
            let before = game.creatures.projectiles.iter().count();
            game.dispense_item((5, 64, 5), Direction::East, stack_with(item))
                .unwrap();
            game.creatures.projectiles[before].clone()
        };
        let snowball = dispensed(game, "minecraft:snowball");
        assert!(matches!(snowball.kind, ProjectileKind::Snowball));
        assert!(snowball.can_break.is_none());
        assert!(
            horizon_client::entity_nbt::throwable_to_nbt(&snowball, [1; 4], None, None)
                .unwrap()
                .get("can_break")
                .is_none()
        );
        let ice_ball = dispensed(game, "minecraft:ice_ball");
        assert!(matches!(ice_ball.kind, ProjectileKind::IceBall));
        let arrow = dispensed(game, "minecraft:arrow");
        assert!(matches!(arrow.kind, ProjectileKind::Arrow { .. }));
        assert_eq!(arrow.can_break.as_ref(), Some(&predicate));
        assert_eq!(
            horizon_client::entity_nbt::arrow_to_nbt(&arrow, [1; 4], None, None, None)
                .unwrap()
                .get("can_break"),
            Some(&predicate)
        );
    });
}

/// `DispenserBlock.getDispenseMethod`: a snowball whose required feature
/// (`minecraft:redstone_experiments`) the level has not enabled drops as
/// `DEFAULT_BEHAVIOR` drops it, instead of launching; enabling the
/// feature restores its registered projectile behaviour.
#[test]
#[ignore = "daily"]
fn a_feature_the_level_does_not_enable_drops_instead_of_launching() {
    super::super::native_entity_refs::tests::with_game(|game| {
        game.options.dedicated = Some(Vec::new());
        game.world
            .chunks
            .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
        let mut items = game.items().clone();
        Arc::make_mut(&mut items.items)
            .get_mut("minecraft:snowball")
            .unwrap()
            .required_features = vec!["minecraft:redstone_experiments".into()];
        game.server_items = Some(Arc::new(items));

        let dispense = |game: &mut Game<'_>| {
            game.dispense_item(
                (5, 64, 5),
                Direction::East,
                ItemStack::new("minecraft:snowball", 1),
            )
            .unwrap()
        };
        assert_eq!(dispense(game), None);
        assert!(game.creatures.projectiles.is_empty(), "nothing launches");
        assert_eq!(game.dropped.len(), 1);
        assert_eq!(
            game.dropped[0].stack,
            ItemStack::new("minecraft:snowball", 1)
        );

        game.level.enabled_features = [
            "minecraft:vanilla".to_string(),
            "minecraft:redstone_experiments".to_string(),
        ]
        .into();
        assert_eq!(dispense(game), None);
        assert_eq!(game.creatures.projectiles.len(), 1, "the snowball launches");
        assert_eq!(game.dropped.len(), 1, "nothing more drops");
    });
}

/// Dresses only the entity type it is told to: what the part of an iron helmet answers to
/// `can_equip`, and what it was asked as `(slot, entity, kind, position)`, the position read
/// from the entity's handle through the read-only `Host`.
#[derive(Clone)]
struct Fits {
    accepts: Arc<std::sync::Mutex<&'static str>>,
    asked: Arc<std::sync::Mutex<Vec<(String, u32, String, Option<[f64; 3]>)>>>,
}
#[mod_api::horizon_part]
impl mod_api::ItemPart for Fits {
    fn can_equip(&self, host: &dyn mod_api::Host, event: &mut mod_api::CanEquipEvent<'_>) {
        let at = event.entity.entity().position(host);
        let (slot, kind) = (event.slot.to_owned(), event.kind.to_owned());
        (self.asked.lock().unwrap()).push((slot, event.entity.id(), kind, at));
        event.can_equip = event.kind == *self.accepts.lock().unwrap();
    }
}
struct Tailor(Fits);
#[mod_api::__subscriptions]
impl mod_api::Hooks for Tailor {
    fn register(&self, r: &mut dyn mod_api::Registrar, _: &mod_api::RegistrationContext) {
        let helmet = r.item_key("minecraft:iron_helmet");
        r.item_part(helmet, self.0.clone());
    }
}
impl Fits {
    fn new(accepts: &'static str) -> Self {
        Self {
            accepts: Arc::new(std::sync::Mutex::new(accepts)),
            asked: Arc::default(),
        }
    }
    fn asked(&self) -> Vec<(String, u32, String, Option<[f64; 3]>)> {
        std::mem::take(&mut *self.asked.lock().unwrap())
    }
    /// Runs `test` with a mod whose part of the iron helmet is this one installed. The parts
    /// are installed inside the `with_mods` scope, which restores this thread's Parts snapshot
    /// on exit, so the part does not outlive `test`.
    fn installed(&self, test: impl FnOnce()) {
        let tailor = mod_api::ModEntry::new("tailor", Box::new(Tailor(self.clone())));
        let mods: mod_api::Mods = vec![tailor].into();
        crate::entry::install_client_hooks();
        mod_platform::testing::with_mods(mods.clone(), || {
            super::super::api_values::install_parts(&mods).unwrap();
            test()
        });
    }
}

/// One scene per dispense, three blocks apart: a dispenser at (5, 64, 2 + 3 row) facing east,
/// and in front a zombie that picks up loot (id 10 + row) and an armour stand (id 20 + row),
/// the zombie first. Dispenses `stack` and answers whether the dispenser equipped it, the
/// zombie's slot that took it, whether the stand took it, and where the two stand.
fn dress(game: &mut Game<'_>, row: u32, stack: ItemStack) -> (bool, Option<Slot>, bool, [f64; 3]) {
    use horizon_core::geometry::Vec3;
    (game.world.chunks).insert((0, 0), Arc::new(Chunk::empty(0, 0)));
    let kind = game
        .res
        .mob_types()
        .get("minecraft:zombie")
        .unwrap()
        .clone();
    let z = 2 + 3 * row as i32;
    let at = Vec3::new(6.5, 64.0, f64::from(z) + 0.5);
    let mut zombie = horizon_client::mobs::Mob::new(10 + row, kind, at, 0.0);
    zombie.extra.pick_up_loot = true;
    game.mobs.push(zombie);
    game.armor_stands
        .push(horizon_client::entities::ArmorStand::new(20 + row, at, 0.0));
    let mut stack = stack;
    let done = game.dispense_equipment((5, 64, z), Direction::East, &mut stack);
    let zombie = game.mobs.iter().find(|m| m.id == 10 + row).unwrap();
    let worn = [Slot::Head, Slot::Chest, Slot::Legs, Slot::Feet]
        .into_iter()
        .find(|slot| mob_slot_item(zombie, *slot).is_some());
    let stand = game.armor_stands.iter().find(|s| s.id == 20 + row).unwrap();
    (
        done,
        worn,
        stand.equipment.iter().any(Option::is_some),
        [at.x, at.y, at.z],
    )
}

/// An iron helmet whose `equippable` is removed (`fields` None) or replaced by `fields`.
fn helmet_with(fields: Option<Vec<(&str, horizon_core::nbt::Tag)>>) -> ItemStack {
    let mut helmet = ItemStack::new("minecraft:iron_helmet", 1);
    let (id, value) = match fields {
        Some(fields) => ("minecraft:equippable", Tag::compound(fields)),
        None => ("!minecraft:equippable", Tag::Compound(Default::default())),
    };
    helmet.data_mut().set_other(id, Some(value));
    helmet
}

/// `IItemExtension.canEquip` at the dispenser: vanilla dresses the zombie, the first in
/// front; a part of the iron helmet that accepts only armour stands dresses the stand
/// instead, and one that accepts only players dresses neither. The part reads where each
/// one stands through its `Host`. An item with no part is as vanilla, and a handle that
/// names no live entity is refused without asking the part.
#[test]
#[ignore = "daily"]
fn a_can_equip_part_decides_which_entity_a_dispenser_dresses() {
    let fits = Fits::new("minecraft:armor_stand");
    fits.installed(|| {
        super::super::native_entity_refs::tests::with_game(|game| {
            game.options.dedicated = Some(Vec::new());
            // No part answers for the chestplate: the component's answer stands.
            let chestplate = ItemStack::new("minecraft:iron_chestplate", 1);
            let (_, worn, stand, _) = dress(game, 0, chestplate);
            assert_eq!((worn, stand), (Some(Slot::Chest), false));
            assert!(fits.asked().is_empty());
            // The helmet's part accepts only armour stands.
            let helmet = ItemStack::new("minecraft:iron_helmet", 1);
            let (_, worn, stand, at) = dress(game, 1, helmet.clone());
            assert_eq!((worn, stand), (None, true));
            let asked = |id, kind: &str| ("head".to_owned(), id, kind.to_owned(), Some(at));
            assert_eq!(
                fits.asked(),
                [
                    asked(11, "minecraft:zombie"),
                    asked(21, "minecraft:armor_stand")
                ]
            );
            // Or only players: neither stands in front.
            *fits.accepts.lock().unwrap() = "minecraft:player";
            let (done, worn, stand, _) = dress(game, 2, helmet.clone());
            assert_eq!((done, worn, stand), (false, None, false));
            assert_eq!(fits.asked().len(), 2);
            // A missing entity is refused, and the part never hears of it.
            let prepared = game.equip_stack(
                &helmet,
                &[
                    "minecraft:player",
                    "minecraft:zombie",
                    "minecraft:armor_stand",
                ],
                &[],
            );
            assert!(!game.can_equip(&prepared, "head", 9_999, "minecraft:zombie", true));
            assert!(fits.asked().is_empty());
            // With no part to ask, the component's answer stands for any entity.
            let chestplate =
                game.equip_stack(&ItemStack::new("minecraft:iron_chestplate", 1), &[], &[]);
            assert!(game.can_equip(&chestplate, "chest", 9_999, "minecraft:zombie", true));
        });
    });
}

/// The dispenser reads the stack's own `equippable`, with no part installed: a removed
/// component dispenses nothing onto anyone, an override for the feet dresses the zombie's
/// feet, `allowed_entities` naming only armour stands skips the zombie for the stand, an
/// explicitly empty list allows nobody, and `dispensable: false` keeps the dispenser out.
#[test]
#[ignore = "daily"]
fn a_dispenser_reads_the_stacks_own_equippable() {
    super::super::native_entity_refs::tests::with_game(|game| {
        game.options.dedicated = Some(Vec::new());
        let slot = |name: &str| ("slot", Tag::String(name.into()));
        let allowed = |list: Vec<Tag>| ("allowed_entities", Tag::List(list));
        let dressed = |game: &mut Game<'_>, row, stack| {
            let (done, worn, stand, _) = dress(game, row, stack);
            (done, worn, stand)
        };
        assert_eq!(dressed(game, 0, helmet_with(None)), (false, None, false));
        assert_eq!(
            dressed(game, 1, helmet_with(Some(vec![slot("feet")]))),
            (true, Some(Slot::Feet), false)
        );
        let stands = vec![Tag::String("armor_stand".into())];
        assert_eq!(
            dressed(
                game,
                2,
                helmet_with(Some(vec![slot("head"), allowed(stands)]))
            ),
            (true, None, true)
        );
        assert_eq!(
            dressed(
                game,
                3,
                helmet_with(Some(vec![slot("head"), allowed(Vec::new())]))
            ),
            (false, None, false)
        );
        let kept = ("dispensable", Tag::Byte(0));
        assert_eq!(
            dressed(game, 4, helmet_with(Some(vec![slot("head"), kept]))),
            (false, None, false)
        );
    });
}

/// `EquipmentDispenseItemBehavior.dispenseEquipment` calls `Mob.setGuaranteedDrop`: the
/// helmet a dispenser puts on a zombie gets the chance 2.0 (saved as `drop_chances`
/// `{head: 2.0f}`), so it drops with no player kill, at full durability.
#[test]
#[ignore = "daily"]
fn a_dispensed_helmet_is_a_guaranteed_drop() {
    use horizon_client::mobs::drops;
    super::super::native_entity_refs::tests::with_game(|game| {
        game.options.dedicated = Some(Vec::new());
        let (done, worn, _, _) = dress(game, 0, ItemStack::new("minecraft:iron_helmet", 1));
        assert_eq!((done, worn), (true, Some(Slot::Head)));
        let zombie = game.mobs.iter_mut().find(|m| m.id == 10).unwrap();
        assert!(zombie.persistent);
        assert_eq!(drops::drop_chance(zombie, "head"), 2.0);
        assert_eq!(
            drops::drop_chance(zombie, "mainhand"),
            drops::DEFAULT_DROP_CHANCE
        );
        let kept = drops::drop_preserved_equipment(zombie);
        assert_eq!(kept.len(), 1);
        assert_eq!(
            (kept[0].item.as_ref(), kept[0].damage),
            ("minecraft:iron_helmet", 0)
        );
    });
}

/// The LAN guest in front of a dispenser: a part that accepts only players lets the helmet
/// on, asked for the guest's own entity at its position; one that accepts only armour stands
/// keeps it off; and with no part, a stack whose `allowed_entities` leaves the player out is
/// not dispensed onto them.
#[test]
#[ignore = "daily"]
fn a_can_equip_part_decides_whether_a_dispenser_dresses_a_guest() {
    let fits = Fits::new("minecraft:armor_stand");
    fits.installed(|| {
        let mut resources = None;
        let mut game = server_with_guest(&mut resources);
        // Open the world and admit the guest as a join does, so its handle resolves.
        game.native_lifecycle
            .begin_open(mod_api::Authority::IntegratedServer);
        game.reset_entity_residency();
        let guest = game.lan.as_ref().unwrap().hub.guest(2).unwrap().entity_id as u32;
        assert_eq!(
            dispense_at_guest(&mut game, "minecraft:iron_helmet"),
            (false, 2)
        );
        let asked = ("head".to_owned(), guest, "minecraft:player".to_owned());
        let at = Some([8.5, 200.0, 8.5]);
        assert_eq!(
            fits.asked(),
            [(asked.0.clone(), asked.1, asked.2.clone(), at)]
        );
        *fits.accepts.lock().unwrap() = "minecraft:player";
        assert_eq!(
            dispense_at_guest(&mut game, "minecraft:iron_helmet"),
            (true, 1)
        );
        assert_eq!(fits.asked(), [(asked.0, asked.1, asked.2, at)]);
    });
    let mut resources = None;
    let mut game = server_with_guest(&mut resources);
    let zombies = vec![Tag::String("zombie".into())];
    let fields = vec![
        ("slot", Tag::String("head".into())),
        ("allowed_entities", Tag::List(zombies)),
    ];
    let mut stack = helmet_with(Some(fields));
    assert!(!game.dispense_equipment((8, 201, 8), Direction::Down, &mut stack));
    assert!(game.lan.as_ref().unwrap().hub.guest(2).unwrap().armor[0].is_none());
}

#[test]
#[ignore = "daily"]
fn bucket_ambient_extraction_keeps_the_bound_mob_owner() {
    use horizon_mod_runtime::attachments::{
        AttachmentType, Attachments, HasAttachmentLifetime, Holder, index::AttachmentIndex,
    };
    use std::sync::Mutex;
    static VALUE: AttachmentType<i32> = AttachmentType {
        namespace: "test",
        name: "ambient_lifetime",
        default: || 0,
        codec: None,
        copy_on_death: false,
        sync: false,
    };
    super::super::native_entity_refs::tests::with_game(|game| {
        let kind = game.res.mob_types().get("minecraft:cod").unwrap().clone();
        for id in [70, 71, 72] {
            game.mobs
                .push(Mob::new(id, kind.clone(), Vec3::new(0.5, 70.0, 0.5), 0.0));
        }
        let holder = mod_api::EntityRef::new(game.native_lifecycle.epoch().unwrap(), 71);
        let index = Arc::new(Mutex::new(AttachmentIndex::default()));
        let mut values = Attachments::default();
        VALUE.set(&mut values, Holder::Entity(71), 10).unwrap();
        let original = game.mobs.update(1, |mob| {
            mob.attachment_lifetime().bind(&mut values, &index, holder);
            mob.attachment_lifetime().registration().unwrap()
        });
        let key = ("test".into(), "ambient_lifetime".into());
        let before = index.lock().unwrap().snapshot(&key);
        game.mob_placed(71, &ItemStack::new("minecraft:axolotl_bucket", 1))
            .unwrap();
        assert!(game.mobs[1].extra.from_bucket);
        assert_eq!(
            game.mobs.iter().map(|m| m.id).collect::<Vec<_>>(),
            [70, 71, 72]
        );
        let current = game
            .mobs
            .update(1, |m| m.attachment_lifetime().registration().unwrap());
        assert!(original.same_registration(&current));
        assert_eq!(index.lock().unwrap().snapshot(&key).len(), 1);
        game.mobs.remove(1);
        assert!(index.lock().unwrap().snapshot(&key).is_empty());
        assert_eq!(before[0].entry.read(&VALUE), Ok(&10));
    });
}

#[test]
#[ignore = "daily"]
fn dispenser_stack_damage_preserves_break_remainder() {
    super::super::native_entity_refs::tests::with_game(|game| {
        let mut shears = ItemStack::new("minecraft:shears", 2);
        let max = game.items().get(&shears.item).unwrap().max_damage;
        shears.damage = max - 1;
        let remainder = game.hurt_and_break(shears, 1).unwrap();
        assert_eq!(remainder.count, 1);
        assert_eq!(remainder.damage, max);
    });
}

/// `IItemExtension.damageItem` on the wear of a tool a dispenser uses: a brush (16 points a
/// brushing) whose part halves it loses 8, one whose part cancels it keeps its durability, and
/// the shears, which have no part, lose the whole point.
#[test]
#[ignore = "daily"]
fn a_damage_item_part_changes_the_wear_of_a_dispensed_tool() {
    use crate::game::damage_item_tests::{Rule, with_wear_part};
    with_wear_part("minecraft:brush", Rule::Halve, |game, wear| {
        let damage = |game: &mut Game<'_>, item: &str, points| {
            game.hurt_and_break(ItemStack::new(item, 1), points)
                .unwrap()
                .damage
        };
        assert_eq!(damage(game, "minecraft:brush", 16), 8);
        assert_eq!(wear.take_asked(), [16]);
        wear.set(Rule::Cancel);
        assert_eq!(damage(game, "minecraft:brush", 16), 0);
        assert_eq!(wear.take_asked(), [16]);
        assert_eq!(damage(game, "minecraft:shears", 1), 1);
        assert!(wear.take_asked().is_empty());
    });
}

#[test]
#[ignore = "daily"]
fn sulfur_cube_dispenser_replacement_drops_the_full_old_stack() {
    super::super::native_entity_refs::tests::with_game(|game| {
        let kind = game
            .res
            .mob_types()
            .get("minecraft:sulfur_cube")
            .unwrap()
            .clone();
        let mut mob = Mob::new(
            12,
            kind,
            horizon_core::geometry::Vec3::new(0.5, 0.0, 0.5),
            0.0,
        );
        let mut old = ItemStack::new("minecraft:stone", 3);
        old.damage = 7;
        old.data_mut().custom_name = Some(horizon_core::nbt::Tag::String("kept".into()));
        mob.extra.set_body_stack(Some(old.clone()));
        game.mobs.push(mob);
        let incoming = ItemStack::new("minecraft:dirt", 5);
        assert!(game.sulfur_cube_swallow((0, 0, 0), &incoming));
        assert!(game.dropped.iter().any(|drop| drop.stack == old));
        assert_eq!(
            game.mobs[0].equipment_stacks()[6],
            Some(ItemStack::new("minecraft:dirt", 1))
        );
    });
}

/// `setItemSlot(BODY, stack)` on a body item without `equippable` posts
/// UNEQUIP on every swallow: the dispenser parity oracle records exactly
/// one for a first swallow into an empty body and one for the swallow
/// that replaces it.
#[test]
#[ignore = "daily"]
fn a_sulfur_cubes_swallow_posts_an_unequip_each_time() {
    super::super::native_entity_refs::tests::with_game(|game| {
        let kind = game
            .res
            .mob_types()
            .get("minecraft:sulfur_cube")
            .unwrap()
            .clone();
        game.mobs
            .push(Mob::new(12, kind, Vec3::new(0.5, 0.0, 0.5), 0.0));
        crate::game::dispense_fixture::start_recording();
        assert!(game.sulfur_cube_swallow((0, 0, 0), &ItemStack::new("minecraft:dirt", 1)));
        assert_eq!(
            game.mobs[0].equipment_stacks()[6],
            Some(ItemStack::new("minecraft:dirt", 1))
        );
        let first = crate::game::dispense_fixture::stop_recording();
        assert_eq!(
            first
                .iter()
                .filter(|e| e.ends_with("minecraft:unequip"))
                .count(),
            1,
            "the first swallow posted one unequip: {first:?}"
        );
        crate::game::dispense_fixture::start_recording();
        assert!(game.sulfur_cube_swallow((0, 0, 0), &ItemStack::new("minecraft:stone", 1)));
        let events = crate::game::dispense_fixture::stop_recording();
        assert_eq!(
            events
                .iter()
                .filter(|e| e.ends_with("minecraft:unequip"))
                .count(),
            1,
            "the replacing swallow posted one unequip: {events:?}"
        );
    });
}

/// `tryIgniteExplosiveEntities`: a flint-and-steel dispenser lights the
/// cube in front of it, and the primed sound plays exactly once — the
/// shared `primeTime` emission, with nothing left queued to sound again.
#[test]
#[ignore = "daily"]
fn a_dispenser_primes_a_sulfur_cube_once() {
    super::super::native_entity_refs::tests::with_game(|game| {
        game.world
            .chunks
            .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
        let kind = game
            .res
            .mob_types()
            .get("minecraft:sulfur_cube")
            .unwrap()
            .clone();
        let mut mob = Mob::new(
            12,
            kind,
            horizon_core::geometry::Vec3::new(1.5, 0.0, 0.5),
            0.0,
        );
        mob.extra.set_body(Some("minecraft:tnt".into()));
        mob.extra.armor_attributes = game.motion.attributes.create(&mob.kind.id).map(Box::new);
        sulfur_cube::adopt_body(&mut mob);
        game.mobs.push(mob);
        game.audio.capture = Some(Vec::new());
        let left = game
            .dispense_item(
                (0, 0, 0),
                Direction::East,
                ItemStack::new("minecraft:flint_and_steel", 1),
            )
            .unwrap();
        // 26.4: ignite success plays the flint sound directly, no click event.
        assert!(
            game.audio
                .capture
                .as_ref()
                .unwrap()
                .iter()
                .all(|sound| sound.event != "minecraft:block.dispenser.dispense")
        );
        assert_eq!(left.map(|s| s.damage), Some(1), "the steel took the wear");
        let cube = &game.mobs[0];
        assert!(sulfur_cube::primed(cube), "the fuse is lit");
        let heard = game.audio.capture.take().unwrap_or_default();
        assert_eq!(
            heard
                .iter()
                .filter(|s| s.event == "minecraft:entity.tnt.primed")
                .count(),
            1,
            "one primed sound at the dispense: {heard:?}"
        );
        assert!(
            cube.outbox.is_empty(),
            "nothing queued to sound a second time: {:?}",
            cube.outbox
        );
    });
}

/// With `tnt_explodes` off, `primeTime` fails: flint and steel does not
/// light the cube (and falls through to a plain failure here), while a
/// TNT dispenser still feeds the cube in front of it.
#[test]
#[ignore = "daily"]
fn tnt_explodes_off_gates_priming_but_not_swallowing() {
    super::super::native_entity_refs::tests::with_game(|game| {
        game.world
            .chunks
            .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
        assert!(game.ui.rules.set(
            "tnt_explodes",
            horizon_client::gamerules::Value::Bool(false)
        ));
        let kind = game
            .res
            .mob_types()
            .get("minecraft:sulfur_cube")
            .unwrap()
            .clone();
        let mut mob = Mob::new(
            12,
            kind,
            horizon_core::geometry::Vec3::new(1.5, 0.0, 0.5),
            0.0,
        );
        mob.extra.set_body(Some("minecraft:tnt".into()));
        mob.extra.armor_attributes = game.motion.attributes.create(&mob.kind.id).map(Box::new);
        sulfur_cube::adopt_body(&mut mob);
        game.mobs.push(mob);
        game.audio.capture = Some(Vec::new());
        let left = game
            .dispense_item(
                (0, 0, 0),
                Direction::East,
                ItemStack::new("minecraft:flint_and_steel", 1),
            )
            .unwrap();
        assert_eq!(
            game.audio.capture.as_ref().unwrap().last().unwrap().event,
            "minecraft:block.dispenser.fail",
            "no priming with the rule off"
        );
        assert_eq!(left.map(|s| s.damage), Some(0), "the steel is unworn");
        assert!(!sulfur_cube::primed(&game.mobs[0]), "the fuse stays unlit");
        // The TNT chain's equip runs before the rule-gated prime.
        game.mobs[0].extra.set_body_stack(None);
        let left = game
            .dispense_item(
                (0, 0, 0),
                Direction::East,
                ItemStack::new("minecraft:tnt", 2),
            )
            .unwrap();
        assert_eq!(
            game.audio.capture.as_ref().unwrap().last().unwrap().event,
            "minecraft:block.dispenser.dispense",
            "the cube swallows with the rule off"
        );
        assert_eq!(left.map(|s| s.count), Some(1));
        assert_eq!(game.mobs[0].extra.body_id(), Some("minecraft:tnt"));
    });
}

#[test]
#[ignore = "daily"]
fn mod_dispenser_answers_preserve_fallback_and_own_consumption() {
    use super::super::api_values::{StackReadError, TryIntoApi};
    super::super::native_entity_refs::tests::with_game(|game| {
        assert!(
            mod_dispensed(None, game.items()).is_none(),
            "no registered behaviour keeps vanilla"
        );
        assert_eq!(
            mod_dispensed(Some((None, CLICK)), game.items()),
            Some((None, CLICK))
        );
        let stack = ItemStack::new("minecraft:stone", 7);
        let Some((Some(left), event)) = mod_dispensed(
            Some((Some(stack.try_into_api().unwrap()), FAIL)),
            game.items(),
        ) else {
            panic!("handled stack")
        };
        assert_eq!(left, stack, "the returned remainder is not consumed again");
        assert_eq!(event, FAIL, "the answer chooses its sound");
        // An empty engine value is refused before a mod answer can be constructed.
        assert_eq!(
            ItemStack { count: 0, ..stack }.try_into_api(),
            Err(StackReadError::Empty)
        );
        assert_eq!(
            mod_dispensed(Some((None, 0)), game.items()),
            Some((None, 0))
        );
    });
}

/// `BrushDispenseItemBehavior` brushes through
/// `dropFromEntityInteractLootTable` (`ENTITY_INTERACT`): the table
/// rolls with the brushed armadillo as TARGET_ENTITY, so a datapack
/// table gating an entry on `target_entity` drops it, while entries
/// on `interacting_entity` (a dispenser names no brusher) and on
/// `this` (not in that param set) fail. A use listener hears the
/// brush with that armadillo named and no player. The unconditional
/// scute still drops and the brush still loses 16.
#[test]
#[ignore = "daily"]
fn a_dispenser_brush_rolls_its_table_against_the_armadillo() {
    use std::sync::Mutex;

    // (table, entity, player, used, tool item)
    type Heard = (
        String,
        Option<(u32, String)>,
        Option<u128>,
        bool,
        Option<String>,
    );
    struct BrushProbe(Arc<Mutex<Vec<Heard>>>);
    #[mod_api::__subscriptions]
    impl mod_api::Hooks for BrushProbe {
        fn loot_drops(
            &self,
            _: &mut dyn mod_api::ServerHost,
            event: &mut mod_api::LootDropsEvent<'_>,
        ) {
            let ctx = &event.context;
            self.0.lock().unwrap().push((
                ctx.table.to_owned(),
                ctx.entity.map(|(id, kind)| (id, kind.to_owned())),
                ctx.player,
                ctx.used,
                ctx.tool.and_then(|tool| {
                    mod_api::__private::item_key_id(tool.item()).map(str::to_owned)
                }),
            ));
        }
    }

    let root = std::env::temp_dir().join(format!("brush-loot-{}", std::process::id()));
    let dir = root.join("data/minecraft/loot_table/brush");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(
        dir.join("armadillo.json"),
        r#"{"pools":[
                {"rolls":1,"entries":[{"type":"minecraft:item","name":"minecraft:emerald",
                    "condition":{"type":"minecraft:entity_properties","entity":"target_entity","predicate":{
                        "minecraft:entity_type":"minecraft:armadillo"}}}]},
                {"rolls":1,"entries":[{"type":"minecraft:item","name":"minecraft:diamond",
                    "condition":{"type":"minecraft:entity_properties","entity":"interacting_entity","predicate":{
                        "minecraft:entity_type":"minecraft:player"}}}]},
                {"rolls":1,"entries":[{"type":"minecraft:item","name":"minecraft:stick",
                    "condition":{"type":"minecraft:entity_properties","entity":"this","predicate":{
                        "minecraft:entity_type":"minecraft:armadillo"}}}]},
                {"rolls":1,"entries":[{"type":"minecraft:item","name":"minecraft:armadillo_scute"}]}
            ]}"#,
    )
    .unwrap();
    let tables =
        horizon_world::loot::shared_tables(&root, &horizon_world::loot::PackOverlay::NONE).unwrap();
    let _ = std::fs::remove_dir_all(&root);

    super::super::native_entity_refs::tests::with_game(|game| {
        game.options.dedicated = Some(Vec::new());
        game.world
            .chunks
            .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
        let mut items = game.items().clone();
        items.set_loot_tables(tables);
        game.server_items = Some(Arc::new(items));
        let kind = game
            .res
            .mob_types()
            .get("minecraft:armadillo")
            .unwrap()
            .clone();
        game.mobs
            .push(Mob::new(77, kind, Vec3::new(6.5, 64.0, 5.5), 0.0));
        let heard = Arc::new(Mutex::new(Vec::new()));
        let mods: mod_api::Mods = vec![mod_api::ModEntry::new(
            "brush_probe",
            Box::new(BrushProbe(heard.clone())),
        )]
        .into();
        mod_platform::testing::with_mods(mods, || {
            let left = game
                .dispense_item(
                    (5, 64, 5),
                    Direction::East,
                    ItemStack::new("minecraft:brush", 1),
                )
                .unwrap();
            assert_eq!(
                left.map(|s| s.damage),
                Some(16),
                "the dispensed brush loses its 16"
            );
            let drops: Vec<&str> = game.dropped.iter().map(|d| &*d.stack.item).collect();
            assert_eq!(
                drops,
                ["minecraft:emerald", "minecraft:armadillo_scute"],
                "the target_entity entry drops beside the unconditional scute; \
                     interacting_entity and this entries fail"
            );
            assert_eq!(
                *heard.lock().unwrap(),
                [(
                    "minecraft:brush/armadillo".to_owned(),
                    Some((77, "minecraft:armadillo".to_owned())),
                    None,
                    true,
                    Some("minecraft:brush".to_owned()),
                )],
                "the use is reported with the armadillo as entity and no brusher"
            );
        });
    });
}

use horizon_client::lan::{Joined, NetConfig, PlayerSender, guest::Guest, hub::HubConfig};
use horizon_protocol::packets::configuration::ClientInformation;
use std::sync::{Arc, atomic::AtomicI32, mpsc};

/// A server with no player of its own, an open hub and one guest (conn 2)
/// standing at (8.5, 200, 8.5) on a stone floor.
fn server_with_guest(resources: &mut Option<std::sync::Arc<crate::game::Resources>>) -> Game<'_> {
    let mut game = super::super::game_tests::tests::server_game(resources);
    game.build_registries();
    game.set_allow_commands(true);
    game.block_ticks
        .add_empty_chunk(horizon_core::position::ChunkPos::new(0, 0))
        .unwrap();
    assert!(game.run_command("fill 0 199 0 15 199 15 stone"));
    game.lan_host(
        super::super::lan::LanSettings {
            port: 0,
            guest_commands: true,
            force_game_mode: false,
        },
        NetConfig {
            announce: false,
            ..NetConfig::loopback(0, "dispenser-equip-test".into(), 2)
        },
        HubConfig {
            default_game_mode: 0,
            guest_commands: true,
            force_game_mode: false,
            hardcore: false,
            view_distance: 2,
            simulation_distance: 2,
            dimension: "minecraft:overworld".into(),
            allow_flight: false,
            seed: 0,
            max_players: 2,
            integrated: false,
            levels: Default::default(),
            level_seeds: Default::default(),
        },
    )
    .unwrap();
    let (tx, _rx) = mpsc::channel();
    let mut guest = Guest::new(
        Joined {
            conn: 2,
            uuid: 208,
            name: "Wearer".into(),
            properties: Vec::new(),
            info: ClientInformation::new(2),
            brand: "test".into(),
            sender: PlayerSender::new(tx, Arc::default()),
            latency: Arc::new(AtomicI32::new(0)),
            address: "127.0.0.1:25565".parse().unwrap(),
            expected: false,
        },
        2,
        [8.5, 200.0, 8.5],
        2,
    );
    guest.dimension = "minecraft:overworld".into();
    guest.placed = true;
    guest.loaded = true;
    game.lan.as_mut().unwrap().hub.guests.push(guest);
    game
}

fn dispense_at_guest(game: &mut Game<'_>, item: &str) -> (bool, u32) {
    let mut stack = ItemStack::new(item, 2);
    // The dispenser sits one block over the guest's feet, facing down.
    let done = game.dispense_equipment((8, 201, 8), Direction::Down, &mut stack);
    (done, stack.count)
}

/// `EquipmentDispenseItemBehavior`: a server's player, the integrated
/// owner or a guest, takes the piece (a server has no player of its own).
#[test]
#[ignore = "daily"]
fn a_dispenser_equips_a_server_player_in_front() {
    let mut resources = None;
    let mut game = server_with_guest(&mut resources);
    assert!(game.player.is_none(), "the server thread has no player");
    // The guest's feet are in block (8, 200, 8): the dispenser at y 201
    // facing down targets the block under it.
    let mut stack = ItemStack::new("minecraft:carved_pumpkin", 3);
    assert!(game.dispense_equipment((8, 201, 8), Direction::Down, &mut stack));
    assert_eq!(stack.count, 2);
    let guest = game.lan.as_ref().unwrap().hub.guest(2).unwrap();
    assert_eq!(
        guest.armor[0].as_ref().map(|s| (&*s.item, s.count)),
        Some(("minecraft:carved_pumpkin", 1))
    );
    // The head is taken now: a second pumpkin is not dispensed onto them.
    assert!(!game.dispense_equipment((8, 201, 8), Direction::Down, &mut stack));
    assert_eq!(stack.count, 2);
    // A boots piece still has its own empty slot.
    let (done, left) = dispense_at_guest(&mut game, "minecraft:iron_boots");
    assert_eq!((done, left), (true, 1), "boots go on the free feet slot");
    let guest = game.lan.as_ref().unwrap().hub.guest(2).unwrap();
    assert!(guest.armor[3].is_some() && guest.armor[1].is_none());
}

/// `ShearsDispenseItemBehavior.tryShearEntity`: a server's player in front
/// has the leads they hold cut (`shearOffAllLeashConnections(null)`), each
/// falling as a lead at its mob; a lead another player holds stays.
#[test]
#[ignore = "daily"]
fn dispensed_shears_cut_the_leads_a_server_player_holds() {
    use horizon_client::{lan::playerdata::uuid_ints, mobs::leash::Holder};
    let mut resources = None;
    let mut game = server_with_guest(&mut resources);
    let kind = game.res.mob_types().get("minecraft:cow").unwrap().clone();
    // Cow 40 on the guest's lead, cow 41 on someone else's, both out of
    // the block in front.
    for (id, x, holder) in [(40, 12.5, 208), (41, 4.5, 999)] {
        let mut cow = Mob::new(id, kind.clone(), Vec3::new(x, 200.0, 8.5), 0.0);
        cow.extra.leash = Some(Holder::Player);
        cow.extra.leash_player = Some(uuid_ints(holder));
        game.mobs.push(cow);
    }
    let leash = |game: &Game<'_>, id: u32| {
        let cow = game.mobs.iter().find(|m| m.id == id).unwrap();
        cow.extra.leash
    };
    game.audio.capture = Some(Vec::new());
    crate::game::sculk::TEST_POSTED_EVENTS.with(|e| *e.borrow_mut() = Some(Vec::new()));
    // The guest's feet are in block (8, 200, 8), the only entity there.
    assert!(game.shear_entity((8, 200, 8)).unwrap());
    assert_eq!(leash(&game, 40), None);
    assert_eq!(leash(&game, 41), Some(Holder::Player));
    let drops: Vec<_> = (game.dropped.iter())
        .map(|i| (&*i.stack.item, i.stack.count, i.position))
        .collect();
    assert_eq!(drops, [("minecraft:lead", 1, Vec3::new(12.5, 200.0, 8.5))]);
    // The shear game event at the player, without a source, and the snip
    // at their block.
    let shear = ("minecraft:shear", [8.5, 200.0, 8.5], None);
    crate::game::sculk::TEST_POSTED_EVENTS.with(|e| {
        assert!(e.borrow_mut().take().unwrap().contains(&shear));
    });
    let snips = game.audio.capture.take().unwrap();
    assert!(
        snips
            .iter()
            .any(|s| s.event == "minecraft:item.shears.snip" && s.position == [8.5, 200.5, 8.5])
    );
    // Nothing is left to cut: the next shears find nothing to do.
    assert!(!game.shear_entity((8, 200, 8)).unwrap());
}

/// A spectator is not a target (`canEquipWithDispenser`: `!isSpectator()`).
#[test]
#[ignore = "daily"]
fn a_dispenser_skips_a_spectator_and_a_dead_player() {
    let mut resources = None;
    let mut game = server_with_guest(&mut resources);
    for spectate in [true, false] {
        game.lan.as_mut().unwrap().hub.guests.update(0, |g| {
            g.game_mode = if spectate { 3 } else { 0 };
            g.dead = !spectate;
        });
        let mut stack = ItemStack::new("minecraft:iron_helmet", 1);
        assert!(!game.dispense_equipment((8, 201, 8), Direction::Down, &mut stack));
        assert_eq!(stack.count, 1);
    }
}

/// `ArmorStand.canUseSlot` through `isDisabled`: the first stand in front
/// that can wear the piece gets it. Bit `1 << filterBit` locks a slot
/// (head 4, chest 3, legs 2, feet 1); a hand needs arms.
#[test]
#[ignore = "daily"]
fn a_dispenser_skips_an_armor_stand_whose_slot_is_locked() {
    use horizon_client::entities::ArmorStand;
    let mut resources = None;
    let mut game = server_with_guest(&mut resources);
    game.lan.as_mut().unwrap().hub.guests.clear();
    let at = horizon_core::geometry::Vec3::new(8.5, 200.0, 8.5);
    let mut stands = [(1, 1u32 << 4), (2, 0)].map(|(id, locked)| {
        let mut s = ArmorStand::new(id, at, 0.0);
        s.disabled_slots = locked as i32;
        s
    });
    stands[0].show_arms = true;
    game.armor_stands.clear();
    game.armor_stands.extend(stands.iter().cloned());
    // The head-locked first stand is skipped for a helmet; the second wears it.
    let mut stack = ItemStack::new("minecraft:iron_helmet", 1);
    assert!(game.dispense_equipment((8, 201, 8), Direction::Down, &mut stack));
    assert!(game.armor_stands[0].equipment[5].is_none());
    assert!(game.armor_stands[1].equipment[5].is_some());
    // The same stand takes chest armour: only its head is locked.
    let mut stack = ItemStack::new("minecraft:iron_chestplate", 1);
    assert!(game.dispense_equipment((8, 201, 8), Direction::Down, &mut stack));
    assert!(game.armor_stands[0].equipment[4].is_some());
    // Every stand locked for that slot: nothing takes it (the dispenser ejects it).
    game.armor_stands[0].disabled_slots = 1 << 4;
    game.armor_stands[1].disabled_slots = 1 << 4;
    game.armor_stands[1].equipment[5] = None;
    let mut stack = ItemStack::new("minecraft:iron_helmet", 1);
    assert!(!game.dispense_equipment((8, 201, 8), Direction::Down, &mut stack));
    assert_eq!(stack.count, 1);
}

/// A stand of entity id `id` standing at `x`, 200, `z`.
fn stand_at(id: u32, x: f64, z: f64) -> horizon_client::entities::ArmorStand {
    let at = horizon_core::geometry::Vec3::new(x, 200.0, z);
    horizon_client::entities::ArmorStand::new(id, at, 0.0)
}

/// A guest whose client is still on its loading screen (joined or
/// respawned, no ServerboundPlayerLoadedPacket yet) is in the level all the
/// same: `getEntitiesOfClass` finds it and it wears the piece.
#[test]
#[ignore = "daily"]
fn a_dispenser_equips_a_player_whose_client_is_still_loading() {
    let mut resources = None;
    let mut game = server_with_guest(&mut resources);
    game.lan.as_mut().unwrap().hub.guests.update(0, |g| {
        (g.loaded, g.loading) = (false, true);
    });
    let (done, left) = dispense_at_guest(&mut game, "minecraft:iron_helmet");
    assert_eq!((done, left), (true, 1));
    let guest = game.lan.as_ref().unwrap().hub.guest(2).unwrap();
    let head = guest.armor[0].as_ref().map(|s| &*s.item);
    assert_eq!(head, Some("minecraft:iron_helmet"));
}

/// Players are entities of the level: in one section they go in join
/// order (entity ids) with the mobs and stands, not after them.
#[test]
#[ignore = "daily"]
fn a_player_and_a_stand_in_front_go_in_join_order() {
    // (stand id, guest id) -> who wears the helmet: the lower id joined first.
    for (stand_id, guest_id, guest_first) in [(7, 5, true), (3, 5, false)] {
        let mut resources = None;
        let mut game = server_with_guest(&mut resources);
        game.lan
            .as_mut()
            .unwrap()
            .hub
            .guests
            .update(0, |g| g.entity_id = guest_id);
        game.armor_stands.clear();
        game.armor_stands.extend(vec![stand_at(stand_id, 8.5, 8.5)]);
        let (done, _) = dispense_at_guest(&mut game, "minecraft:iron_helmet");
        assert!(done);
        let guest = game.lan.as_ref().unwrap().hub.guest(2).unwrap();
        assert_eq!(
            guest.armor[0].is_some(),
            guest_first,
            "stand {stand_id}, guest {guest_id}"
        );
        assert_eq!(game.armor_stands[0].equipment[5].is_some(), !guest_first);
    }
}

/// `forEachAccessibleNonEmptySection` walks sections before join order:
/// a stand whose feet are in section x 1 but whose box reaches into block
/// x 15 comes after one in section x 0, even with the lower id.
#[test]
#[ignore = "daily"]
fn a_dispenser_walks_entity_sections_before_ids() {
    let mut resources = None;
    let mut game = server_with_guest(&mut resources);
    game.lan.as_mut().unwrap().hub.guests.clear();
    // Stand boxes are 0.5 wide: x 16.2 spans 15.95..16.45.
    game.armor_stands.clear();
    game.armor_stands
        .extend(vec![stand_at(1, 16.2, 8.5), stand_at(2, 15.5, 8.5)]);
    let mut stack = ItemStack::new("minecraft:iron_helmet", 1);
    assert!(game.dispense_equipment((15, 201, 8), Direction::Down, &mut stack));
    assert!(game.armor_stands[0].equipment[5].is_none());
    assert!(game.armor_stands[1].equipment[5].is_some());
}

/// `SectionPos.asLong` packs z (22 bits) over y (20 bits) under a fixed x,
/// and the section set is sorted as longs: z -1 packs as 0x3FFFFF << 20,
/// above z 0's 0; y -1 at z 0 packs as 0xFFFFF, below z 1's 1 << 20.
#[test]
fn sections_sort_as_their_packed_keys() {
    use horizon_core::geometry::Vec3;
    let at = |x: f64, y: f64, z: f64| super::section_order(Vec3::new(x, y, z));
    assert!(at(0.0, 0.0, -1.0) > at(0.0, 0.0, 0.0));
    assert!(at(0.0, -1.0, 0.0) < at(0.0, 0.0, 16.0));
    assert!(at(0.0, -1.0, 0.0) > at(0.0, 0.0, 0.0));
    // x is the outer loop, ascending as a signed coordinate.
    assert!(at(-1.0, 0.0, 0.0) < at(0.0, 0.0, 0.0));
    assert!(at(15.9, 0.0, 0.0) < at(16.0, 0.0, 0.0));
}

/// `LivingEntity.onEquipItem` plays a dispensed piece's equip sound on the wearer's own
/// `getSoundSource()`: HOSTILE for the zombie in front, NEUTRAL for an armour stand (a
/// helmet that allows only stands skips the zombie), never the PLAYERS its `item.` name
/// would pick.
#[test]
#[ignore = "daily"]
fn a_dispensed_equip_sound_plays_on_the_wearers_source() {
    super::super::native_entity_refs::tests::with_game(|game| {
        game.options.dedicated = Some(Vec::new());
        let equips = |game: &mut Game<'_>| -> Vec<usize> {
            game.audio
                .capture
                .replace(Vec::new())
                .unwrap()
                .into_iter()
                .filter(|s| s.event.contains("equip"))
                .map(|s| s.source)
                .collect()
        };
        game.audio.capture = Some(Vec::new());
        let chestplate = ItemStack::new("minecraft:iron_chestplate", 1);
        assert_eq!(dress(game, 0, chestplate).1, Some(Slot::Chest));
        assert_eq!(equips(game), [SoundSource::Hostile as usize]);
        let stands = vec![Tag::String("armor_stand".into())];
        let helmet = helmet_with(Some(vec![
            ("slot", Tag::String("head".into())),
            ("allowed_entities", Tag::List(stands)),
        ]));
        assert!(dress(game, 1, helmet).2, "the stand wears it");
        assert_eq!(equips(game), [SoundSource::Neutral as usize]);
    });
}

/// #28183: `PlaceBoatDispenseBehavior` and `AbstractMinecart.createMinecart` make the type
/// the item's entity data names. With no type, or one that is no vehicle of theirs, the
/// next behaviour of the list drops the item.
#[test]
#[ignore = "daily"]
fn a_dispensed_vehicle_is_the_type_its_entity_data_names() {
    super::super::native_entity_refs::tests::with_game(|game| {
        game.options.dedicated = Some(Vec::new());
        game.world
            .chunks
            .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
        let registry = &game.pack.assets.registry;
        let water = registry.default_state("minecraft:water").unwrap();
        let rail = registry.default_state("minecraft:rail").unwrap();
        game.world.set(6, 64, 5, water).unwrap();
        game.world.set(6, 64, 9, rail).unwrap();
        let removed = "\"!minecraft:entity_data\":{}";
        let cherry = "\"minecraft:entity_data\":{id:\"minecraft:cherry_boat\"}";
        let chest = "\"minecraft:entity_data\":{id:\"minecraft:oak_chest_boat\"}";
        let tnt = "\"minecraft:entity_data\":{id:\"minecraft:tnt_minecart\"}";
        for (z, item, components, expected) in [
            (5, "oak_boat", "", "minecraft:oak_boat"),
            (5, "oak_boat", cherry, "minecraft:cherry_boat"),
            (5, "oak_boat", chest, "minecraft:oak_chest_boat"),
            (5, "oak_boat", tnt, "drop"),
            (5, "oak_boat", removed, "drop"),
            (9, "minecart", "", "minecraft:minecart"),
            (9, "minecart", tnt, "minecraft:tnt_minecart"),
            (9, "minecart", cherry, "drop"),
            (9, "minecart", removed, "drop"),
        ] {
            let text = format!("{{id:\"minecraft:{item}\",count:1,components:{{{components}}}}}");
            let stack = horizon_client::item_data::parse_stack(&text)
                .unwrap()
                .unwrap();
            let left = game.dispense_item((5, 64, z), Direction::East, stack);
            assert_eq!(left.unwrap(), None, "{text}");
            let mut made: Vec<String> = game.boats.iter().map(|b| b.entity_type()).collect();
            made.extend(game.carts.iter().map(|c| c.kind.id().to_owned()));
            made.extend(game.dropped.iter().map(|_| "drop".to_owned()));
            assert_eq!(made, [expected], "{text}");
            game.boats.clear();
            game.carts.clear();
            game.dropped.clear();
        }
    });
}
