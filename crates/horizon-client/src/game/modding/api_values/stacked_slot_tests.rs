use super::{self as api_values, EngineStack, stack_limit_tests};
use crate::{items::Items, menu::SlotView};
use mod_api::{Flow, Hooks, ModEntry};
use mod_platform::testing::with_mods;

fn context() -> horizon_world::native_load_context::LoopContext {
    use horizon_world::native_load_context::{DataLoadOrigin, LoadContext, LoadInputs, LoopSide};
    let inputs = std::sync::Arc::new(LoadInputs::new(Default::default(), Default::default()));
    LoadContext::new(DataLoadOrigin::ServerDataLoad, inputs, [] as [&str; 0])
        .loop_context(LoopSide::Server, [] as [&str; 0])
}

struct Slot<'a> {
    items: &'a Items,
    value: Option<EngineStack>,
    writes: usize,
    sets: usize,
    takes: usize,
}
impl SlotView for Slot<'_> {
    fn with_staged(&mut self, edit: &mut dyn FnMut(&mut dyn SlotView) -> bool) -> bool {
        let mut staged = Self {
            items: self.items,
            value: self.value.clone(),
            writes: self.writes,
            sets: self.sets,
            takes: self.takes,
        };
        if !edit(&mut staged) {
            return false;
        }
        self.value = staged.value;
        self.writes = staged.writes;
        self.sets = staged.sets;
        self.takes = staged.takes;
        true
    }
    fn handout_maps(&self, _: bool) -> Option<&dyn crate::menu::Maps> {
        None
    }
    fn record_handout(&mut self, _: &EngineStack, _: u32) {
        unreachable!("no level to process a map")
    }
    fn items(&self) -> &Items {
        self.items
    }
    fn item(&self) -> Option<EngineStack> {
        self.value.clone()
    }
    fn may_place(&self, _: &EngineStack) -> bool {
        true
    }
    fn may_pickup(&self) -> bool {
        true
    }
    fn allow_modification(&self) -> bool {
        true
    }
    fn set(&mut self, value: Option<EngineStack>) {
        self.value = value;
        self.writes += 1;
        self.sets += 1;
    }
    fn safe_insert(&mut self, value: Option<EngineStack>, count: u32) -> Option<EngineStack> {
        assert_eq!(count, 1);
        assert!(self.value.is_none());
        self.value = value;
        self.writes += 1;
        None
    }
    fn safe_take(&mut self, count: u32, max: u32) -> Option<EngineStack> {
        assert_eq!((count, max), (1, 1));
        self.writes += 1;
        self.takes += 1;
        self.value.take()
    }
}
struct Listener {
    take: bool,
    invalid: bool,
}
#[mod_api::__subscriptions]
impl Hooks for Listener {
    fn item_stacked_on_other(
        &self,
        _: &dyn mod_api::LoopContext,
        event: &mut mod_api::ItemStackedOnOtherEvent<'_, '_>,
    ) -> Flow {
        let mut stack = if self.take {
            event.event.clicked.safe_take(1, 1).unwrap()
        } else {
            let stack = event.event.carried.get().unwrap().clone();
            assert!(
                event
                    .event
                    .clicked
                    .safe_insert(Some(stack.clone()), 1)
                    .is_none()
            );
            stack
        };
        if self.invalid {
            stack.set_count(65).unwrap();
        }
        event.event.carried.set(if self.invalid || self.take {
            Some(stack)
        } else {
            None
        });
        event.event.cancellation_result = true;
        Flow::Cancel
    }
}

#[test]
fn invalid_cursor_rolls_back_insert_and_take_without_item_duplication() {
    for take in [false, true] {
        let items = stack_limit_tests::catalog();
        let original = EngineStack::new("minecraft:stick", 1);
        let mut slot = Slot {
            items: &items,
            value: take.then(|| original.clone()),
            writes: 0,
            sets: 0,
            takes: 0,
        };
        let mut cursor = (!take).then(|| original.clone());
        let before_slot = slot.value.clone();
        let before_cursor = cursor.clone();
        let context = context();
        let mut canceled = false;
        with_mods(
            vec![ModEntry::new(
                "invalid_cursor",
                Box::new(Listener {
                    take,
                    invalid: true,
                }),
            )]
            .into(),
            || {
                let mut event = crate::menu::StackedOnOther {
                    player: None,
                    player_entity_id: None,
                    slot: 0,
                    container: 0,
                    container_slot: 0,
                    primary: true,
                    direction: mod_api::StackedOnOtherDirection::Event,
                    carried: crate::menu::CarriedAccess(&mut cursor),
                    clicked: &mut slot,
                    cancellation_result: false,
                };
                api_values::stacked_on_other(&context, &mut event, &mut canceled);
                assert!(!event.cancellation_result);
            },
        );
        assert_eq!(cursor, before_cursor);
        assert_eq!(slot.value, before_slot);
        assert_eq!(slot.writes, 0);
        assert!(!canceled);
    }
}

#[test]
fn valid_cursor_commits_slot_writes_and_flags_together() {
    for take in [false, true] {
        let items = stack_limit_tests::catalog();
        let original = EngineStack::new("minecraft:stick", 1);
        let mut slot = Slot {
            items: &items,
            value: take.then(|| original.clone()),
            writes: 0,
            sets: 0,
            takes: 0,
        };
        let mut cursor = (!take).then(|| original.clone());
        let context = context();
        let mut canceled = false;
        with_mods(
            vec![ModEntry::new(
                "valid_cursor",
                Box::new(Listener {
                    take,
                    invalid: false,
                }),
            )]
            .into(),
            || {
                let mut event = crate::menu::StackedOnOther {
                    player: None,
                    player_entity_id: None,
                    slot: 0,
                    container: 0,
                    container_slot: 0,
                    primary: true,
                    direction: mod_api::StackedOnOtherDirection::Event,
                    carried: crate::menu::CarriedAccess(&mut cursor),
                    clicked: &mut slot,
                    cancellation_result: false,
                };
                api_values::stacked_on_other(&context, &mut event, &mut canceled);
                assert!(event.cancellation_result);
            },
        );
        assert_eq!(cursor, take.then(|| original.clone()));
        assert_eq!(slot.value, (!take).then_some(original));
        assert_eq!(slot.writes, 1);
        assert!(canceled);
    }
}

#[test]
fn item_parts_dispatch_in_vanilla_order_and_distinguish_set_from_take() {
    use mod_api::{ItemPart, Registrar, RegistrationContext, StackedOnOtherDirection};
    use std::sync::{Arc, Mutex};

    type Log = Arc<Mutex<Vec<(&'static str, StackedOnOtherDirection)>>>;

    #[derive(Clone)]
    struct RecordedPart {
        tag: &'static str,
        log: Log,
        cancel: Option<bool>,
        use_set: bool,
        use_take: bool,
    }
    #[mod_api::horizon_part]
    impl ItemPart for RecordedPart {
        fn item_stacked_on_other(
            &self,
            _: &dyn mod_api::LoopContext,
            event: &mut mod_api::ItemStackedOnOtherEvent<'_, '_>,
        ) -> Flow {
            self.log
                .lock()
                .unwrap()
                .push((self.tag, event.event.direction()));
            if self.use_set {
                let mut next = event.event.clicked.item().unwrap();
                next.set_count(3).unwrap();
                event.event.clicked.set(Some(next));
            }
            if self.use_take {
                let taken = event.event.clicked.safe_take(1, 1);
                event.event.carried.set(taken);
            }
            match self.cancel {
                Some(result) => {
                    event.event.cancellation_result = result;
                    Flow::Cancel
                }
                None => Flow::Continue,
            }
        }
    }

    struct GlobalAndParts {
        log: Log,
        global_cancel: Option<bool>,
        carried_part: RecordedPart,
        clicked_part: RecordedPart,
    }
    #[mod_api::__subscriptions]
    impl Hooks for GlobalAndParts {
        fn register(&self, r: &mut dyn Registrar, _: &RegistrationContext) {
            let sword = r.item_key("minecraft:iron_sword");
            let stick = r.item_key("minecraft:stick");
            r.item_part(sword, self.carried_part.clone());
            r.item_part(stick, self.clicked_part.clone());
        }
        fn item_stacked_on_other(
            &self,
            _: &dyn mod_api::LoopContext,
            event: &mut mod_api::ItemStackedOnOtherEvent<'_, '_>,
        ) -> Flow {
            self.log
                .lock()
                .unwrap()
                .push(("global", event.event.direction()));
            match self.global_cancel {
                Some(result) => {
                    event.event.cancellation_result = result;
                    Flow::Cancel
                }
                None => Flow::Continue,
            }
        }
    }

    // 1. Global continues -> carried part declines (Continue) -> clicked part handles via direct `set`.
    let log: Log = Arc::default();
    let items = stack_limit_tests::catalog();
    let context = context();
    let mods: Arc<[ModEntry]> = vec![ModEntry::new(
        "order_and_set",
        Box::new(GlobalAndParts {
            log: log.clone(),
            global_cancel: None,
            carried_part: RecordedPart {
                tag: "carried",
                log: log.clone(),
                cancel: None,
                use_set: false,
                use_take: false,
            },
            clicked_part: RecordedPart {
                tag: "clicked",
                log: log.clone(),
                cancel: Some(true),
                use_set: true,
                use_take: false,
            },
        }),
    )]
    .into();
    let mut slot = Slot {
        items: &items,
        value: Some(EngineStack::new("minecraft:stick", 1)),
        writes: 0,
        sets: 0,
        takes: 0,
    };
    let mut cursor = Some(EngineStack::new("minecraft:iron_sword", 1));
    with_mods(mods.clone(), || {
        mod_platform::__private::part_tests::install_parts_fixture(&mods).unwrap();
        mod_api::__private::resolve_parts(
            &Default::default(),
            &Default::default(),
            mod_api::__private::KnownIds {
                block: &|_| false,
                item: &|_| true,
            },
        )
        .unwrap();
        mod_api::__private::resolve_items(["minecraft:iron_sword", "minecraft:stick"]).unwrap();
        for direction in [
            StackedOnOtherDirection::Event,
            StackedOnOtherDirection::CarriedOnOther,
            StackedOnOtherDirection::OtherStackedOnMe,
        ] {
            let mut canceled = false;
            let mut event = crate::menu::StackedOnOther {
                player: None,
                player_entity_id: None,
                slot: 0,
                container: 0,
                container_slot: 0,
                primary: true,
                direction,
                carried: crate::menu::CarriedAccess(&mut cursor),
                clicked: &mut slot,
                cancellation_result: false,
            };
            api_values::stacked_on_other(&context, &mut event, &mut canceled);
            if canceled {
                break;
            }
        }
        api_values::prepare_stack_boundary_tests();
    });
    assert_eq!(
        *log.lock().unwrap(),
        vec![
            ("global", StackedOnOtherDirection::Event),
            ("carried", StackedOnOtherDirection::CarriedOnOther),
            ("clicked", StackedOnOtherDirection::OtherStackedOnMe),
        ]
    );
    assert_eq!(slot.value, Some(EngineStack::new("minecraft:stick", 3)));
    assert_eq!(slot.sets, 1);
    assert_eq!(slot.takes, 0);

    // 2. Carried part cancels with `cancellation_result = true` using `safe_take`: clicked part does not run.
    let log: Log = Arc::default();
    let mods: Arc<[ModEntry]> = vec![ModEntry::new(
        "carried_short_circuits",
        Box::new(GlobalAndParts {
            log: log.clone(),
            global_cancel: None,
            carried_part: RecordedPart {
                tag: "carried",
                log: log.clone(),
                cancel: Some(true),
                use_set: false,
                use_take: true,
            },
            clicked_part: RecordedPart {
                tag: "clicked",
                log: log.clone(),
                cancel: Some(true),
                use_set: true,
                use_take: false,
            },
        }),
    )]
    .into();
    let mut slot = Slot {
        items: &items,
        value: Some(EngineStack::new("minecraft:stick", 1)),
        writes: 0,
        sets: 0,
        takes: 0,
    };
    let mut cursor = Some(EngineStack::new("minecraft:iron_sword", 1));
    with_mods(mods.clone(), || {
        mod_platform::__private::part_tests::install_parts_fixture(&mods).unwrap();
        mod_api::__private::resolve_parts(
            &Default::default(),
            &Default::default(),
            mod_api::__private::KnownIds {
                block: &|_| false,
                item: &|_| true,
            },
        )
        .unwrap();
        mod_api::__private::resolve_items(["minecraft:iron_sword", "minecraft:stick"]).unwrap();
        for direction in [
            StackedOnOtherDirection::Event,
            StackedOnOtherDirection::CarriedOnOther,
            StackedOnOtherDirection::OtherStackedOnMe,
        ] {
            let mut canceled = false;
            let mut event = crate::menu::StackedOnOther {
                player: None,
                player_entity_id: None,
                slot: 0,
                container: 0,
                container_slot: 0,
                primary: true,
                direction,
                carried: crate::menu::CarriedAccess(&mut cursor),
                clicked: &mut slot,
                cancellation_result: false,
            };
            api_values::stacked_on_other(&context, &mut event, &mut canceled);
            if canceled {
                break;
            }
        }
        api_values::prepare_stack_boundary_tests();
    });
    assert_eq!(
        *log.lock().unwrap(),
        vec![
            ("global", StackedOnOtherDirection::Event),
            ("carried", StackedOnOtherDirection::CarriedOnOther),
        ]
    );
    assert_eq!(slot.value, None);
    assert_eq!(cursor, Some(EngineStack::new("minecraft:stick", 1)));
    assert_eq!(slot.sets, 0);
    assert_eq!(slot.takes, 1);
}
