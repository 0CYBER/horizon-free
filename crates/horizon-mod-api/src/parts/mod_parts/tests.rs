//! Library Parts are resolved against the owning game's registries and tags.
use crate::__private::{self as game, part_tests::install_parts_fixture};
use crate::{
    Hooks, ModEntry, PartHolder, PartKind, PartScope, PartTarget, Registrar, RegistrationContext,
    ServerHost, testing,
};
use std::collections::{HashMap, HashSet};
use std::ops::ControlFlow;

#[crate::extension(crate = crate)]
trait Rate: Send + Sync {
    fn adjust(&self, host: &mut dyn ServerHost, amount: u32) -> u32;
}

const RATES: PartKind<dyn Rate> = PartKind::new("factory:rate", PartScope::Item);
const ITEM: &str = "minecraft:stick";
const OTHER: &str = "minecraft:coal";
const TAG: &str = "factory:fuel";

struct Multiply;
impl Rate for Multiply {
    fn adjust(&self, _: &mut dyn ServerHost, amount: u32) -> u32 {
        assert_eq!(crate::content::crash::current_native_mod(), Some("factory"));
        amount * 3
    }
}

struct Add(u32);
impl Rate for Add {
    fn adjust(&self, _: &mut dyn ServerHost, amount: u32) -> u32 {
        amount + self.0
    }
}

struct Half;
impl Rate for Half {
    fn adjust(&self, _: &mut dyn ServerHost, amount: u32) -> u32 {
        assert_eq!(crate::content::crash::current_native_mod(), Some("addon"));
        amount / 2
    }
}

struct Factory;
#[crate::__subscriptions]
impl Hooks for Factory {
    fn register(&self, r: &mut dyn Registrar, _: &RegistrationContext) {
        r.declare_part_kind(&RATES);
        r.attach_part(&RATES, PartTarget::tag(TAG), Multiply);
        r.attach_part(&RATES, PartTarget::id(ITEM), Add(5));
    }
}

struct AddOn;
#[crate::__subscriptions]
impl Hooks for AddOn {
    fn register(&self, r: &mut dyn Registrar, _: &RegistrationContext) {
        r.attach_part(&RATES, PartTarget::tag(TAG), Half);
    }
}

fn resolve(member: &str) -> Result<(), game::ResolvePartsError> {
    game::resolve_parts(
        &HashMap::new(),
        &HashMap::from([(TAG.to_owned(), HashSet::from([member.to_owned()]))]),
        game::KnownIds {
            block: &|_| false,
            item: &|id| matches!(id, ITEM | OTHER),
        },
    )
}

fn rates(id: &str, first_only: bool) -> Vec<u32> {
    let mut amounts = Vec::new();
    let key = PartHolder::Item(game::item_key(id).unwrap());
    RATES.visit(&mut testing::FakeHost::new(), key, |host, rate| {
        let amount = amounts.last().copied().unwrap_or(3);
        amounts.push(rate.adjust(host, amount));
        if first_only {
            ControlFlow::Break(())
        } else {
            ControlFlow::Continue(())
        }
    });
    amounts
}

#[test]
fn the_library_controls_ordered_visits_across_reload_and_mod_switches() {
    let mods = vec![
        ModEntry::new("factory", Box::new(Factory)),
        ModEntry::new("addon", Box::new(AddOn)),
    ];
    testing::with_mods(mods.into(), || {
        install_parts_fixture(game::mods()).unwrap();
        let _phase = game::PhaseOwner::scope(game::ModPhase::World);
        game::resolve_items([ITEM, OTHER]).unwrap();
        resolve(ITEM).unwrap();
        assert_eq!(rates(ITEM, true), [9]);
        assert_eq!(rates(ITEM, false), [9, 14, 7]);
        assert!(rates(OTHER, false).is_empty());
        assert!(game::set_mod_enabled("addon", false));
        assert_eq!(rates(ITEM, false), [9, 14]);
        assert!(game::set_mod_enabled("addon", true));

        resolve(OTHER).unwrap();
        assert_eq!(rates(ITEM, false), [8]);
        assert_eq!(rates(OTHER, false), [9, 4]);
        // A failed reload must leave the published snapshot intact.
        assert!(resolve("factory:missing").is_err());
        assert_eq!(rates(OTHER, false), [9, 4]);
        assert!(game::set_mod_enabled("factory", false));
        assert!(rates(OTHER, false).is_empty());
    });
}

#[test]
fn a_reload_cannot_redirect_a_live_call_to_another_part() {
    testing::with_mods(
        vec![ModEntry::new("factory", Box::new(Factory))].into(),
        || {
            install_parts_fixture(game::mods()).unwrap();
            let _phase = game::PhaseOwner::scope(game::ModPhase::World);
            game::resolve_items([ITEM, OTHER]).unwrap();
            resolve(ITEM).unwrap();
            let key = PartHolder::Item(game::item_key(ITEM).unwrap());
            let mut answers = Vec::new();
            RATES.visit(&mut testing::FakeHost::new(), key, |host, rate| {
                answers.push(rate.adjust(host, 3));
                resolve(OTHER).unwrap();
                // The tag no longer covers ITEM. This handler must return the
                // unanswered default, even though Add now occupies the same slot.
                answers.push(rate.adjust(host, 3));
                ControlFlow::Break(())
            });
            assert_eq!(answers, [9, 0]);
            assert_eq!(rates(ITEM, false), [8]);
        },
    );
}

#[test]
fn a_visit_continues_once_per_original_part_when_reload_moves_a_slot() {
    testing::with_mods(
        vec![ModEntry::new("factory", Box::new(Factory))].into(),
        || {
            install_parts_fixture(game::mods()).unwrap();
            let _phase = game::PhaseOwner::scope(game::ModPhase::World);
            game::resolve_items([ITEM, OTHER]).unwrap();
            let key = PartHolder::Item(game::item_key(ITEM).unwrap());
            // Multiply follows the tag. Add always applies to ITEM, even if a
            // reload moves its slot while the first callback is running.
            for (before, after, expected) in [(ITEM, OTHER, vec![9, 8]), (OTHER, ITEM, vec![8])] {
                resolve(before).unwrap();
                let mut answers = Vec::new();
                RATES.visit(&mut testing::FakeHost::new(), key, |host, rate| {
                    answers.push(rate.adjust(host, 3));
                    if answers.len() == 1 {
                        resolve(after).unwrap();
                    }
                    ControlFlow::Continue(())
                });
                assert_eq!(answers, expected);
            }
        },
    );
}

struct Registers(fn(&mut dyn Registrar));
#[crate::__subscriptions]
impl Hooks for Registers {
    fn register(&self, r: &mut dyn Registrar, _: &RegistrationContext) {
        (self.0)(r);
    }
}

fn refuse(register: fn(&mut dyn Registrar), expected: &[&str]) {
    let errors = install_parts_fixture(&[
        ModEntry::new("factory", Box::new(Factory)),
        ModEntry::new("addon", Box::new(Registers(register))),
    ])
    .unwrap_err();
    assert!(
        errors
            .iter()
            .any(|e| expected.iter().all(|word| e.contains(word))),
        "{errors:?}"
    );
}

#[test]
fn part_names_belong_to_the_declarer_and_must_already_be_declared() {
    refuse(
        |r| r.declare_part_kind(&RATES),
        &["addon", "factory:rate", "unowned"],
    );
    refuse(
        |r| {
            let missing: PartKind<dyn Rate> = PartKind::new("factory:missing", PartScope::Item);
            r.attach_part(&missing, PartTarget::id(ITEM), Add(1));
        },
        &["addon", "factory:missing", "undeclared"],
    );
    refuse(
        |r| {
            let second: PartKind<dyn Rate> = PartKind::new("addon:second", PartScope::Item);
            r.declare_part_kind(&second);
            r.declare_part_kind(&second);
        },
        &["addon:second", "twice"],
    );
}

#[test]
fn an_addon_cannot_change_the_registry_or_the_trait_layout() {
    mod old {
        use super::ServerHost;
        #[crate::extension(crate = crate)]
        pub trait Rate: Send + Sync {
            fn adjust(&self, host: &mut dyn ServerHost, amount: u64) -> u64;
        }
        impl Rate for super::Add {
            fn adjust(&self, _: &mut dyn ServerHost, amount: u64) -> u64 {
                amount + u64::from(self.0)
            }
        }
    }
    refuse(
        |r| {
            let blocks: PartKind<dyn Rate> = PartKind::new("factory:rate", PartScope::Block);
            r.attach_part(&blocks, PartTarget::id(ITEM), Add(1));
        },
        &["addon", "factory:rate", "registry"],
    );
    refuse(
        |r| {
            let old: PartKind<dyn old::Rate> = PartKind::new("factory:rate", PartScope::Item);
            r.attach_part(&old, PartTarget::id(ITEM), Add(1));
        },
        &["addon", "factory:rate", "trait layout"],
    );
}

#[test]
fn targets_require_namespaced_ids_and_a_scope_that_supports_tags() {
    refuse(
        |r| r.attach_part(&RATES, PartTarget::id("coal"), Add(1)),
        &["addon", "factory:rate", "invalid id", "coal"],
    );
    refuse(
        |r| {
            let menus: PartKind<dyn Rate> = PartKind::new("addon:menu", PartScope::Menu);
            r.declare_part_kind(&menus);
            r.attach_part(&menus, PartTarget::tag(TAG), Add(1));
        },
        &["addon:menu", TAG, "Menu", "no Part tags"],
    );
}

#[test]
fn a_concrete_part_cannot_be_attached_twice_to_the_same_entry() {
    refuse(
        |r| r.attach_part(&RATES, PartTarget::id(ITEM), Add(3)),
        &["factory", "addon", "Add", ITEM, "twice"],
    );
}

const MACHINE: &str = "factory:press";
const KINDS: [PartKind<dyn Rate>; 6] = [
    PartKind::new("factory:block", PartScope::Block),
    PartKind::new("factory:entity", PartScope::EntityType),
    PartKind::new("factory:be", PartScope::BlockEntityType),
    PartKind::new("factory:fluid", PartScope::Fluid),
    PartKind::new("factory:item", PartScope::Item),
    PartKind::new("factory:menu", PartScope::Menu),
];

#[test]
fn each_registry_keeps_its_own_parts_for_the_same_id() {
    let factory = Registers(|r| {
        for (i, kind) in KINDS.iter().enumerate() {
            r.declare_part_kind(kind);
            r.attach_part(kind, PartTarget::id(MACHINE), Add(i as u32));
        }
    });
    testing::with_mods(
        vec![ModEntry::new("factory", Box::new(factory))].into(),
        || {
            install_parts_fixture(game::mods()).unwrap();
            let _phase = game::PhaseOwner::scope(game::ModPhase::World);
            game::resolve_block_keys([MACHINE], |_| {
                horizon_mod_runtime::block_definitions::BlockDefinition::new(
                    &[&Default::default()],
                    0,
                )
                .map_err(|error| format!("{error:?}"))
            })
            .unwrap();
            game::resolve_block_entity_types([MACHINE], |_| Some(())).unwrap();
            game::resolve_entity_types([MACHINE]).unwrap();
            game::resolve_items([MACHINE]).unwrap();
            game::resolve_fluids(&[MACHINE], &[]).unwrap();
            let bind = || {
                game::resolve_parts(
                    &HashMap::new(),
                    &HashMap::new(),
                    game::KnownIds {
                        block: &|_| true,
                        item: &|_| true,
                    },
                )
            };
            let game::ResolvePartsError::Parts(errors) = bind().err().unwrap() else {
                panic!("expected an unknown menu")
            };
            assert!(
                errors
                    .iter()
                    .any(|error| error.contains("factory:menu") && error.contains(MACHINE))
            );
            game::resolve_menus([MACHINE]).unwrap();
            bind().unwrap();
            let holders = [
                PartHolder::Block(game::block_key(MACHINE).unwrap()),
                PartHolder::EntityType(game::entity_type_keys()[0]),
                PartHolder::BlockEntityType(game::block_entity_type_key(MACHINE).unwrap()),
                PartHolder::Fluid(game::fluid_key(MACHINE).unwrap()),
                PartHolder::Item(game::item_key(MACHINE).unwrap()),
                PartHolder::Menu(game::menu_keys()[0]),
            ];
            let mut host = testing::FakeHost::new();
            for (i, kind) in KINDS.iter().enumerate() {
                let mut answers = Vec::new();
                for holder in holders {
                    kind.visit(&mut host, holder, |host, part| {
                        answers.push((holder, part.adjust(host, 10)));
                        ControlFlow::Continue(())
                    });
                }
                assert_eq!(answers, [(holders[i], 10 + i as u32)]);
            }
        },
    );
}
