//! Mouse Tweaks controls on the typed mod API:
//! - Right-drag holding a stack: place one item into each entered slot immediately.
//! - Left-drag holding a stack (before vanilla's quick-craft drag spreads past 1 slot):
//!   gather matching stacks into the hand (or quick-move them when Shift is held).
//! - Shift + left-drag with an empty hand: quick-move every entered slot.
//! - Scroll wheel over a slot with an empty hand: push one item (scroll down) or pull one
//!   item (scroll up) between the opposite inventory sides, preserving vanilla bundle scroll.

use crate::plan::same_stack_kind;
use mod_api::{ClientHost, DragKind, ItemStack, MenuClick, MenuRef, MenuSlotKind, MouseButton};

/// Active drag gesture tracked by Mouse Tweaks.
#[derive(Clone, Debug)]
struct Drag {
    right: bool,
    held: Option<ItemStack>,
    active: bool,
    visited: Vec<usize>,
}

/// Per-client Mouse Tweaks state.
#[derive(Default)]
pub struct TweaksState {
    menu: Option<MenuRef>,
    kinds: Option<Vec<MenuSlotKind>>,
    drag: Option<Drag>,
    wheel: f64,
}

impl TweaksState {
    pub fn reset(&mut self) {
        *self = Self::default();
    }

    pub(crate) fn select(&mut self, menu: Option<MenuRef>) {
        if self.menu != menu {
            self.reset();
            self.menu = menu;
        }
    }

    pub(crate) fn roles(&mut self, host: &dyn ClientHost) -> Option<&[MenuSlotKind]> {
        if self.kinds.is_none() {
            self.kinds = self.menu?.slot_kinds(host);
        }
        self.kinds.as_deref()
    }

    /// Handle a mouse press in a container menu. Returns `true` when Mouse Tweaks consumes the
    /// press (right-drag place-one).
    pub fn on_press(
        &mut self,
        host: &mut dyn ClientHost,
        menu: MenuRef,
        right: bool,
        shift: bool,
    ) -> bool {
        self.select(Some(menu));
        self.drag = None;
        let Some(slot) = menu.hovered_slot(host) else {
            return false;
        };
        let Some(kinds) = self.roles(host) else {
            return false;
        };
        if !menu
            .inventory_type(host)
            .is_some_and(|id| tweak_menu_supported(&id))
        {
            return false;
        }
        let held = menu.carried(host).flatten();
        if right {
            if shift || held.is_none() || matches!(kinds.get(slot), Some(MenuSlotKind::Result)) {
                return false;
            }
            let mut drag = Drag {
                right: true,
                held,
                active: true,
                visited: vec![slot],
            };
            place_one(host, menu, &mut drag, slot);
            let _ = menu.cancel_quick_craft(host);
            self.drag = Some(drag);
            return true;
        }
        if held.is_some() || shift {
            self.drag = Some(Drag {
                right: false,
                held,
                active: false,
                visited: vec![slot],
            });
        }
        false
    }

    /// Handle pointer drag movement while a mouse button is held. Returns `true` when Mouse
    /// Tweaks owns the drag (preventing vanilla's quick-craft drag from growing).
    pub fn on_drag(&mut self, host: &mut dyn ClientHost, menu: MenuRef, shift: bool) -> bool {
        self.select(Some(menu));
        let Some(mut drag) = self.drag.take() else {
            return false;
        };
        let was_active = drag.active;
        let entered = menu
            .hovered_slot(host)
            .filter(|s| !drag.visited.contains(s));
        if let Some(slot) = entered {
            drag.visited.push(slot);
            if self
                .roles(host)
                .is_some_and(|kinds| !matches!(kinds.get(slot), Some(MenuSlotKind::Result)))
            {
                let stack = menu.slot(host, slot).flatten();
                if drag.right {
                    place_one(host, menu, &mut drag, slot);
                } else if let Some(held) = drag.held.clone() {
                    let spread = menu.quick_craft_slot_count(host).is_some_and(|n| n > 1);
                    if let Some(s) = stack.filter(|s| same_stack_kind(s, &held))
                        && (drag.active || !spread)
                    {
                        if !drag.active {
                            drag.active = true;
                            let _ = menu.cancel_quick_craft(host);
                        }
                        if shift {
                            let _ = menu.click(host, &[MenuClick::QuickMove { slot }]);
                        } else {
                            let max = menu.stack_limit(host, &s).unwrap_or(1);
                            if held.count() + s.count() <= max
                                && menu.click(
                                    host,
                                    &[
                                        MenuClick::Pickup {
                                            slot: Some(slot),
                                            button: MouseButton::Left,
                                        },
                                        MenuClick::Pickup {
                                            slot: Some(slot),
                                            button: MouseButton::Left,
                                        },
                                    ],
                                )
                            {
                                let mut next = held;
                                let _ = next.grow(s.count());
                                drag.held = Some(next);
                            }
                        }
                    }
                } else if shift && stack.is_some() {
                    if !drag.active {
                        let _ = menu.cancel_quick_craft(host);
                    }
                    drag.active = true;
                    let _ = menu.click(host, &[MenuClick::QuickMove { slot }]);
                }
            }
        }
        let owned = drag.active || was_active;
        self.drag = Some(drag);
        owned
    }

    /// Handle mouse button release. Returns `true` if the release belongs to a drag taken over
    /// by Mouse Tweaks (so vanilla's release handler should not run).
    pub fn on_release(&mut self, button: i32) -> bool {
        if self
            .drag
            .as_ref()
            .is_some_and(|d| i32::from(d.right) != button)
        {
            return false;
        }
        self.drag.take().is_some_and(|d| d.active)
    }

    /// Handle scroll wheel over a container menu. Returns `true` when Mouse Tweaks consumed it.
    pub fn on_scroll(&mut self, host: &mut dyn ClientHost, menu: MenuRef, delta_y: f64) -> bool {
        self.select(Some(menu));
        if menu.carried(host).flatten().is_some() {
            return false;
        }
        let Some(slot) = menu.hovered_slot(host) else {
            self.wheel = 0.0;
            return false;
        };
        let wheel = self.wheel + delta_y;
        let Some(kinds) = self.roles(host) else {
            return false;
        };
        if !menu
            .inventory_type(host)
            .is_some_and(|id| tweak_menu_supported(&id))
        {
            return false;
        }
        // Leave vanilla bundle scrolling alone.
        if let Some(stack) = menu.slot(host, slot).flatten()
            && let Some(tag) = host
                .tags()
                .key(&mod_api::Identifier::parse("minecraft:bundles").unwrap())
            && host.tags().is_in_tag(stack.item(), tag) == Some(true)
        {
            return false;
        }
        let steps = wheel.trunc();
        let count = steps.abs() as u32;
        for _ in 0..count {
            if steps < 0.0 {
                wheel_push(host, menu, kinds, slot);
            } else {
                wheel_pull(host, menu, kinds, slot);
            }
        }
        self.wheel = wheel - steps;
        true
    }
}

/// Only run Mouse Tweaks on menus whose slots are standard inventory/storage/crafting/furnace
/// layouts (skipping unclassified workstation menus like anvils, beacons, merchants, enchanting).
fn tweak_menu_supported(name: &str) -> bool {
    crate::sorting::is_sortable_container(Some(name))
        || matches!(
            name,
            "minecraft:hopper"
                | "minecraft:generic_3x3"
                | "minecraft:furnace"
                | "minecraft:blast_furnace"
                | "minecraft:smoker"
                | "minecraft:crafting"
        )
}

fn takes_one(host: &dyn ClientHost, menu: MenuRef, slot: usize, stack: &ItemStack) -> bool {
    let Some(cap) = menu.slot_holds(host, slot, stack) else {
        return false;
    };
    if cap == 0 {
        return false;
    }
    match menu.slot(host, slot).flatten() {
        None => true,
        Some(existing) => same_stack_kind(&existing, stack) && existing.count() < cap,
    }
}

fn place_one(host: &mut dyn ClientHost, menu: MenuRef, drag: &mut Drag, slot: usize) {
    let Some(held) = drag.held.clone() else {
        return;
    };
    if takes_one(host, menu, slot, &held)
        && menu.click(
            host,
            &[MenuClick::Drag {
                kind: DragKind::One,
                slots: vec![slot],
            }],
        )
    {
        drag.held = held.shrink(1);
    }
}

/// Push one item from `slot` to the first destination slot accepting it.
fn wheel_push(host: &mut dyn ClientHost, menu: MenuRef, kinds: &[MenuSlotKind], slot: usize) {
    let Some(stack) = menu.slot(host, slot).flatten() else {
        return;
    };
    let Some(targets) = menu.quick_move_landing(host, slot) else {
        return;
    };
    let Some(&target) = targets.first() else {
        return;
    };
    if matches!(kinds.get(slot), Some(MenuSlotKind::Result)) {
        let mut clicks = Vec::with_capacity(targets.len() + 1);
        clicks.push(MenuClick::Pickup {
            slot: Some(slot),
            button: MouseButton::Left,
        });
        clicks.extend(targets.into_iter().map(|target| MenuClick::Drag {
            kind: DragKind::Split,
            slots: vec![target],
        }));
        let _ = menu.click(host, &clicks);
        return;
    }
    let mut clicks = vec![
        MenuClick::Pickup {
            slot: Some(slot),
            button: MouseButton::Left,
        },
        MenuClick::Drag {
            kind: DragKind::One,
            slots: vec![target],
        },
    ];
    if stack.count() > 1 {
        clicks.push(MenuClick::Drag {
            kind: DragKind::Split,
            slots: vec![slot],
        });
    }
    let _ = menu.click(host, &clicks);
}

/// Pull one matching item into `slot` from the opposite side of the open menu.
fn wheel_pull(host: &mut dyn ClientHost, menu: MenuRef, kinds: &[MenuSlotKind], slot: usize) {
    let Some(stack) = menu.slot(host, slot).flatten() else {
        return;
    };
    if !takes_one(host, menu, slot, &stack) {
        return;
    }
    let candidates = find_pull_slots(kinds, slot);
    let source = candidates.into_iter().find(|&s| {
        s != slot
            && !matches!(kinds.get(s), Some(MenuSlotKind::Result))
            && menu
                .slot(host, s)
                .flatten()
                .is_some_and(|other| same_stack_kind(&other, &stack))
    });
    let Some(source) = source else {
        return;
    };
    let source_count = menu.slot(host, source).flatten().map_or(1, |s| s.count());
    let mut clicks = vec![
        MenuClick::Pickup {
            slot: Some(source),
            button: MouseButton::Left,
        },
        MenuClick::Drag {
            kind: DragKind::One,
            slots: vec![slot],
        },
    ];
    if source_count > 1 {
        clicks.push(MenuClick::Drag {
            kind: DragKind::Split,
            slots: vec![source],
        });
    }
    let _ = menu.click(host, &clicks);
}

fn find_pull_slots(kinds: &[MenuSlotKind], slot: usize) -> Vec<usize> {
    use MenuSlotKind::{CraftingGrid, Input, Player, Storage};
    match kinds.get(slot) {
        Some(Player(p @ 0..=35)) => {
            let table = kinds.iter().filter(|&&k| k == CraftingGrid).count() == 9;
            let container = kinds.iter().any(|k| matches!(k, Storage | Input));
            let hotbar = *p < 9;
            kinds
                .iter()
                .enumerate()
                .filter_map(|(i, k)| {
                    let eligible = if table || container {
                        matches!(k, Storage | Input | CraftingGrid)
                    } else {
                        matches!(k, Player(n @ 0..=35) if (*n < 9) != hotbar)
                    };
                    eligible.then_some(i)
                })
                .collect()
        }
        Some(Storage | Input | CraftingGrid) => kinds
            .iter()
            .enumerate()
            .rev()
            .filter_map(|(i, k)| matches!(k, Player(0..=35)).then_some(i))
            .collect(),
        _ => Vec::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use mod_api::{
        __private::game::{BackendRefOf, ClientBackendMutRefOf},
        Backend, BackendMut, ClientBackendMut, Host, Identifier,
        prelude::{ItemsHost, MenusBackend, MenusClientBackend, MenusClientBackendMut},
        testing::FakeHost,
    };

    struct DragTestHost {
        kinds: Vec<MenuSlotKind>,
        boxes: Option<Vec<Option<[f32; 4]>>>,
        slots: Vec<Option<ItemStack>>,
        hovered: Option<usize>,
        clicks: Vec<Vec<MenuClick>>,
        cancelled: bool,
    }

    impl Host for DragTestHost {
        fn backend(&self) -> Option<mod_api::BackendRef<'_>> {
            Some(mod_api::BackendRef::of(self))
        }
    }
    mod_api::impl_host_areas!(DragTestHost, except(tags));
    impl mod_api::prelude::TagsHost for DragTestHost {
        fn tags(&self) -> &dyn mod_api::Tags {
            self
        }
    }
    impl mod_api::Tags for DragTestHost {
        fn key(&self, id: &Identifier) -> Option<mod_api::TagKey> {
            mod_api::__private::tag_key(id)
        }
        fn is_in_tag(&self, item: mod_api::ItemKey, tag: mod_api::TagKey) -> Option<bool> {
            let bundles = self.key(&Identifier::parse("minecraft:bundles").unwrap())?;
            Some(tag == bundles && item == self.slots.first()?.as_ref()?.item())
        }
    }
    impl ClientHost for DragTestHost {
        fn client_backend_mut(&mut self) -> Option<mod_api::ClientBackendMutRef<'_>> {
            Some(mod_api::ClientBackendMutRef::of(self))
        }
    }
    mod_api::impl_client_host_areas!(DragTestHost);
    impl Backend for DragTestHost {}
    mod_api::impl_backend_areas!(DragTestHost, except(menus));
    impl BackendMut for DragTestHost {}
    mod_api::impl_backend_mut_areas!(DragTestHost);
    impl ClientBackendMut for DragTestHost {}
    mod_api::impl_client_backend_mut_areas!(DragTestHost, except(menus));

    impl MenusBackend for DragTestHost {
        fn menu_carried(&self, _: MenuRef) -> Option<Option<ItemStack>> {
            Some(None)
        }
        fn menu_slot(&self, _: MenuRef, slot: usize) -> Option<Option<ItemStack>> {
            self.slots.get(slot).cloned()
        }
    }

    impl MenusClientBackend for DragTestHost {
        fn menu_inventory_type(&self, _: MenuRef) -> Option<String> {
            Some("inventory".into())
        }
        fn menu_slot_kinds(&self, _: MenuRef) -> Option<Vec<MenuSlotKind>> {
            Some(self.kinds.clone())
        }
        fn menu_slot_boxes(&self, _: MenuRef) -> Option<Vec<Option<[f32; 4]>>> {
            self.boxes.clone()
        }
        fn menu_hovered_slot(&self, _: MenuRef) -> Option<usize> {
            self.hovered
        }
        fn menu_stack_limit(&self, _: MenuRef, _: &ItemStack) -> Option<u32> {
            Some(64)
        }
        fn menu_quick_craft_slot_count(&self, _: MenuRef) -> Option<usize> {
            Some(1)
        }
    }

    impl MenusClientBackendMut for DragTestHost {
        fn menu_click(&mut self, _: MenuRef, clicks: &[MenuClick]) -> bool {
            self.clicks.push(clicks.to_vec());
            true
        }
        fn menu_cancel_quick_craft(&mut self, _: MenuRef) -> bool {
            self.cancelled = true;
            true
        }
    }

    fn test_menu_and_planks(generation: u64) -> (MenuRef, ItemStack) {
        use mod_api::prelude::PlayersHost;
        let mut fake = FakeHost::new();
        fake.join(1, 1);
        let player = fake.player(1).unwrap();
        let menu = mod_api::__private::game::menu_ref(player, 0, generation);
        let id = Identifier::parse("minecraft:oak_planks").unwrap();
        let _ = fake.registries.resolve_items([id.clone()]);
        let stack = ItemStack::new(fake.item_key(&id).unwrap(), 4).unwrap();
        (menu, stack)
    }

    #[test]
    fn wheel_leaves_tagged_planks_to_the_bundle_action() {
        let (menu, planks) = test_menu_and_planks(1);
        let mut host = DragTestHost {
            boxes: None,
            kinds: vec![MenuSlotKind::Player(0), MenuSlotKind::Player(9)],
            slots: vec![Some(planks), None],
            hovered: Some(0),
            clicks: Vec::new(),
            cancelled: false,
        };
        assert!(!TweaksState::default().on_scroll(&mut host, menu, -1.0));
        assert!(host.clicks.is_empty());
    }

    #[test]
    fn sort_key_does_not_follow_a_reused_window_number() {
        let (first, _) = test_menu_and_planks(1);
        let (next, _) = test_menu_and_planks(2);
        let mut state = crate::State {
            pending_sort: Some(first),
            ..Default::default()
        };
        assert_eq!(state.begin_frame(Some(next)), None);
        assert_eq!(state.begin_frame(Some(first)), None);
        state.pending_sort = Some(next);
        assert_eq!(state.begin_frame(Some(next)), Some(next));
        assert_eq!(state.begin_frame(Some(next)), None);
    }

    #[test]
    fn menu_change_ends_drag_and_reclassifies_result_slots() {
        use MenuSlotKind::{Player, Result};
        let (first, held) = test_menu_and_planks(1);
        let (next, _) = test_menu_and_planks(2);
        let mut host = DragTestHost {
            boxes: None,
            kinds: vec![Player(9), Player(10), Result, Player(11)],
            slots: vec![Some(held); 4],
            hovered: Some(0),
            clicks: Vec::new(),
            cancelled: false,
        };
        let mut state = TweaksState::default();
        assert!(!state.on_press(&mut host, first, false, true));
        host.kinds.swap(1, 2);
        host.hovered = Some(3);
        assert!(!state.on_drag(&mut host, next, true));
        assert!(host.clicks.is_empty());

        host.hovered = Some(0);
        assert!(!state.on_press(&mut host, next, false, true));
        host.hovered = Some(1);
        assert!(!state.on_drag(&mut host, next, true));
        host.hovered = Some(2);
        assert!(state.on_drag(&mut host, next, true));
        assert_eq!(host.clicks, [vec![MenuClick::QuickMove { slot: 2 }]]);
    }

    #[test]
    fn sort_targets_follow_menu_roles_and_live_recipe_book_layout() {
        use crate::sorting::{buttons, press};
        use MenuSlotKind::{Player, Storage};
        let (first, _) = test_menu_and_planks(1);
        let (next, _) = test_menu_and_planks(2);
        let mut host = DragTestHost {
            kinds: vec![Storage; 9],
            boxes: Some(vec![Some([8.0, 18.0, 16.0, 16.0]); 9]),
            slots: vec![None; 9],
            hovered: None,
            clicks: Vec::new(),
            cancelled: false,
        };
        let mut state = TweaksState::default();
        let original = buttons(&host, first, &mut state);
        assert!(press(&mut host, first, [161.0, 6.0], &original));
        host.boxes = None;
        assert!(buttons(&host, first, &mut state).is_empty());
        host.boxes = Some(vec![Some([85.0, 18.0, 16.0, 16.0]); 9]);
        let moved = buttons(&host, first, &mut state);
        assert!(!press(&mut host, first, [161.0, 6.0], &moved));
        assert!(press(&mut host, first, [238.0, 6.0], &moved));

        host.kinds = (9..=35).rev().map(Player).collect();
        host.boxes = Some(vec![Some([8.0, 84.0, 16.0, 16.0]); 27]);
        let inventory = buttons(&host, next, &mut state);
        assert_eq!(inventory[0].slots, (0..27).rev().collect::<Vec<_>>());
    }

    #[test]
    fn auxiliary_release_does_not_finish_right_drag() {
        let mut state = TweaksState {
            drag: Some(Drag {
                right: true,
                held: None,
                active: true,
                visited: vec![1],
            }),
            ..Default::default()
        };
        assert!(!state.on_release(3));
        assert!(state.on_release(1));
        assert!(!state.on_release(1));
    }

    #[test]
    fn pull_uses_table_inputs_but_not_personal_crafting_grid() {
        use MenuSlotKind::{CraftingGrid, Player, Result};
        let mut table = vec![Result];
        table.extend([CraftingGrid; 9]);
        table.extend([Player(9), Player(0)]);
        assert_eq!(find_pull_slots(&table, 10), (1..10).collect::<Vec<_>>());
        assert_eq!(find_pull_slots(&table, 1), [11, 10]);
        assert_eq!(find_pull_slots(&table[5..], 5), [6]);
    }

    #[test]
    fn pull_uses_furnace_input_slots_and_skips_result() {
        use MenuSlotKind::{Input, Player, Result};
        let furnace = vec![Input, Input, Result, Player(9), Player(0)];
        assert_eq!(find_pull_slots(&furnace, 4), [0, 1]);
        assert_eq!(find_pull_slots(&furnace, 1), [4, 3]);
        assert!(find_pull_slots(&furnace, 2).is_empty());
    }

    #[test]
    fn on_drag_skips_result_slot_for_gather_and_shift_quick_move() {
        use MenuSlotKind::{Player, Result};
        let (menu, held) = test_menu_and_planks(1);
        let mut host = DragTestHost {
            boxes: None,
            kinds: vec![Result, Player(9), Player(10)],
            slots: vec![Some(held.clone()), Some(held.clone()), Some(held.clone())],
            hovered: Some(0),
            clicks: Vec::new(),
            cancelled: false,
        };

        // Left-drag gather holding planks crosses Result slot 0: must not cancel or click.
        let mut gather = TweaksState {
            menu: Some(menu),
            drag: Some(Drag {
                right: false,
                held: Some(held),
                active: false,
                visited: vec![1],
            }),
            ..Default::default()
        };
        assert!(!gather.on_drag(&mut host, menu, false));
        assert!(!host.cancelled);
        assert!(host.clicks.is_empty());

        // Shift+left-drag with empty hand crosses Result slot 0: must not cancel or quick-move.
        let mut quick = TweaksState {
            menu: Some(menu),
            drag: Some(Drag {
                right: false,
                held: None,
                active: false,
                visited: vec![1],
            }),
            ..Default::default()
        };
        assert!(!quick.on_drag(&mut host, menu, true));
        assert!(!host.cancelled);
        assert!(host.clicks.is_empty());

        // Crossing normal slot 2 still quick-moves it.
        host.hovered = Some(2);
        assert!(quick.on_drag(&mut host, menu, true));
        assert!(host.cancelled);
        assert_eq!(host.clicks, vec![vec![MenuClick::QuickMove { slot: 2 }]]);
    }
}
