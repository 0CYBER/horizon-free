//! Inventory stack sorting buttons, rendering, and sort execution on the typed mod API.

use crate::plan::{self, Rank};
use crate::tweaks::TweaksState;
use mod_api::{ClientHost, DrawContext, ItemStack, MenuClick, MenuRef, MenuSlotKind, MouseButton};

/// Side length of a sort button in GUI pixels.
pub const SORT_BUTTON: f32 = 9.0;

const BORDER_COLOR: u32 = 0xFF37_3737;
const FACE_NORMAL: u32 = 0xFFA0_A0A0;
const FACE_HOVER: u32 = 0xFFDC_DCDC;

/// A sort button's GUI rectangle `[x, y, w, h]` and the menu slot indices it sorts.
#[derive(Clone, Debug)]
pub struct SortButton {
    pub rect: [f32; 4],
    pub slots: Vec<usize>,
}

/// Whether `screen_menu_id` (from `ScreenView.menu`) is a chest-like storage container that
/// gets a container sort button in addition to the player inventory sort button.
pub fn is_sortable_container(menu_id: Option<&str>) -> bool {
    match menu_id {
        None | Some("inventory") => true,
        Some(name) => name.starts_with("minecraft:generic_9x") || name == "minecraft:shulker_box",
    }
}

/// Compute sort buttons for the open container menu using `MenuRef::slot_kinds` and `slot_boxes`.
pub fn sort_buttons(host: &dyn ClientHost, menu: MenuRef) -> Vec<SortButton> {
    buttons(host, menu, &mut TweaksState::default())
}

pub(crate) fn buttons(
    host: &dyn ClientHost,
    menu: MenuRef,
    state: &mut TweaksState,
) -> Vec<SortButton> {
    state.select(Some(menu));
    if !menu
        .inventory_type(host)
        .is_some_and(|id| is_sortable_container(Some(&id)))
    {
        return Vec::new();
    }
    let Some(kinds) = state.roles(host) else {
        return Vec::new();
    };
    let Some(boxes) = menu.slot_boxes(host) else {
        return Vec::new();
    };
    if kinds.len() != boxes.len() {
        return Vec::new();
    }

    let mut storage_slots = Vec::new();
    let mut storage_origin: Option<(f32, f32)> = None;
    let mut main_inv_pairs: Vec<(u32, usize)> = Vec::new();
    let mut inv_origin: Option<(f32, f32)> = None;

    for (index, (&kind, &slot_box)) in kinds.iter().zip(&boxes).enumerate() {
        match kind {
            MenuSlotKind::Storage => {
                storage_slots.push(index);
                if let Some([x, y, _, _]) = slot_box {
                    storage_origin = Some(match storage_origin {
                        Some((mx, my)) => (mx.min(x), my.min(y)),
                        None => (x, y),
                    });
                }
            }
            MenuSlotKind::Player(p) if (9..=35).contains(&p) => {
                main_inv_pairs.push((p, index));
                if let Some([x, y, _, _]) = slot_box {
                    inv_origin = Some(match inv_origin {
                        Some((mx, my)) => (mx.min(x), my.min(y)),
                        None => (x, y),
                    });
                }
            }
            _ => {}
        }
    }

    let mut buttons = Vec::new();
    // Only chest-like 9-column storage (9, 18, 27, 36, 45, 54 slots) gets the top sort button.
    if !storage_slots.is_empty()
        && storage_slots.len() % 9 == 0
        && let Some((sx, sy)) = storage_origin
    {
        buttons.push(SortButton {
            rect: [sx + 152.0, sy - 13.0, SORT_BUTTON, SORT_BUTTON],
            slots: storage_slots,
        });
    }
    if main_inv_pairs.len() == 27
        && let Some((ix, iy)) = inv_origin
    {
        main_inv_pairs.sort_by_key(|&(p, _)| p);
        let slots = main_inv_pairs.into_iter().map(|(_, idx)| idx).collect();
        buttons.push(SortButton {
            rect: [ix + 152.0, iy - 12.0, SORT_BUTTON, SORT_BUTTON],
            slots,
        });
    }
    buttons
}

/// Draw the 9×9 sort buttons (bordered square with three horizontal bars, lighter on hover).
pub fn draw_sort_buttons(
    host: &dyn ClientHost,
    menu: MenuRef,
    mouse: [f32; 2],
    draw: &mut dyn DrawContext,
) {
    draw_buttons(&sort_buttons(host, menu), mouse, draw);
}

pub(crate) fn draw_buttons(buttons: &[SortButton], mouse: [f32; 2], draw: &mut dyn DrawContext) {
    for button in buttons {
        let [x, y, w, h] = button.rect;
        let hovered = contains(button.rect, mouse);
        let face = if hovered { FACE_HOVER } else { FACE_NORMAL };
        draw.fill([x, y, w, h], BORDER_COLOR);
        draw.fill([x + 1.0, y + 1.0, w - 2.0, h - 2.0], face);
        for (i, bar_w) in [5.0_f32, 4.0, 3.0].into_iter().enumerate() {
            let by = y + 2.0 + 2.0 * i as f32;
            draw.fill([x + 2.0, by, bar_w, 1.0], BORDER_COLOR);
        }
    }
}

/// Handle a left mouse press at `cursor`; returns `true` if a sort button was clicked.
pub fn handle_button_press(host: &mut dyn ClientHost, menu: MenuRef, cursor: [f32; 2]) -> bool {
    let buttons = sort_buttons(host, menu);
    press(host, menu, cursor, &buttons)
}

pub(crate) fn press(
    host: &mut dyn ClientHost,
    menu: MenuRef,
    cursor: [f32; 2],
    buttons: &[SortButton],
) -> bool {
    let hit = buttons.iter().find(|b| contains(b.rect, cursor));
    let Some(button) = hit else {
        return false;
    };
    sort_slots(host, menu, &button.slots);
    true
}

/// Sort the section containing the hovered slot (or the first section if no slot is hovered).
pub fn sort_hovered_section(host: &mut dyn ClientHost, menu: MenuRef) -> bool {
    let buttons = sort_buttons(host, menu);
    sort_hovered(host, menu, &buttons)
}

pub(crate) fn sort_hovered(
    host: &mut dyn ClientHost,
    menu: MenuRef,
    buttons: &[SortButton],
) -> bool {
    let hovered = menu.hovered_slot(host);
    let target = buttons
        .iter()
        .find(|b| hovered.is_some_and(|h| b.slots.contains(&h)))
        .or_else(|| buttons.first());
    let Some(button) = target else {
        return false;
    };
    sort_slots(host, menu, &button.slots);
    true
}

/// Sort `slots` using ordinary left-pickup clicks (requires an empty cursor hand).
pub fn sort_slots(host: &mut dyn ClientHost, menu: MenuRef, slots: &[usize]) {
    if menu.carried(host).flatten().is_some() {
        return;
    }
    let views: Vec<Option<ItemStack>> = slots
        .iter()
        .map(|&s| menu.slot(host, s).flatten())
        .collect();
    let rank = |s: &ItemStack| -> Rank {
        let order = menu.creative_order(host, s).unwrap_or(usize::MAX);
        let name = s
            .display_name_plain(host)
            .unwrap_or_else(|| s.item().id(host));
        (order, name)
    };
    let max = |s: &ItemStack| menu.stack_limit(host, s).unwrap_or(1);
    let clicks = plan::plan(&views, &rank, &max);
    if clicks.is_empty() {
        return;
    }
    let batch: Vec<MenuClick> = clicks
        .into_iter()
        .map(|i| MenuClick::Pickup {
            slot: Some(slots[i]),
            button: MouseButton::Left,
        })
        .collect();
    let _ = menu.click(host, &batch);
}

fn contains(rect: [f32; 4], point: [f32; 2]) -> bool {
    let [x, y, w, h] = rect;
    let [px, py] = point;
    px >= x && px < x + w && py >= y && py < y + h
}
