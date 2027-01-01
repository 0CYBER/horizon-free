use super::{Creative, Names};
use crate::items::ItemStack;
use std::sync::Arc;

/// A resolved snapshot of the creative screen's 9x5 scrolled display window.
pub struct DisplayWindow {
    pub(super) items: Arc<[ItemStack]>,
    pub(super) first_row: usize,
}

impl DisplayWindow {
    /// The stack shown in display slot `slot` (`Creative::DISPLAY..Creative::DISPLAY + 45`),
    /// or `None` for an out-of-range slot, an empty cell (`count == 0`), or one past the end.
    pub fn stack(&self, slot: usize) -> Option<&ItemStack> {
        let cell = slot.checked_sub(Creative::DISPLAY)?;
        (cell < 45).then_some(())?;
        self.items
            .get(self.first_row * 9 + cell)
            .filter(|s| s.count > 0)
    }

    /// Display slot `slot`'s place in the whole scrolled grid, and how many
    /// cells that grid has (never less than the 45 shown).
    pub fn place(&self, slot: usize) -> (usize, usize) {
        let cell = slot - Creative::DISPLAY;
        (self.first_row * 9 + cell, self.items.len().max(45))
    }
}

impl Creative {
    /// The 45 display cells of an item or search tab in row-major order:
    /// `(game_slot_id, (x, y))` relative to the creative screen origin.
    pub fn display_slots() -> impl Iterator<Item = (usize, (f32, f32))> {
        (0..45).map(|i| {
            (
                Self::DISPLAY + i,
                (9.0 + (i % 9) as f32 * 18.0, 18.0 + (i / 9) as f32 * 18.0),
            )
        })
    }

    /// Visible slots of an item tab (game slot ids).
    pub fn tab_slots() -> impl Iterator<Item = usize> {
        Self::display_slots().map(|(slot, _)| slot).chain(0..9)
    }

    /// ItemPickerMenu's slot positions.
    pub fn tab_slot_position(slot: usize) -> Option<(f32, f32)> {
        if slot < 9 {
            Some((9.0 + slot as f32 * 18.0, 112.0))
        } else {
            Self::display_slots()
                .nth(slot.checked_sub(Self::DISPLAY)?)
                .map(|(_, pos)| pos)
        }
    }

    /// The currently scrolled 9x5 display window for the selected tab, resolved
    /// with a single list-cache lookup.
    pub fn display_window(&self, names: &Names) -> DisplayWindow {
        let items = self.items(names);
        let first_row = Self::first_row_for(self.scroll, items.len());
        DisplayWindow { items, first_row }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn display_slots_and_window_cover_scrolled_catalog_and_empty_cells() {
        let slots: Vec<_> = Creative::display_slots().collect();
        assert_eq!(slots.len(), 45);
        for (i, &(slot, pos)) in slots.iter().enumerate() {
            assert_eq!(slot, Creative::DISPLAY + i);
            assert_eq!(
                pos,
                (9.0 + (i % 9) as f32 * 18.0, 18.0 + (i / 9) as f32 * 18.0)
            );
            assert_eq!(Creative::tab_slot_position(slot), Some(pos));
        }
        assert_eq!(Creative::tab_slot_position(Creative::DISPLAY + 45), None);

        let mut items = Vec::with_capacity(60);
        for i in 0..60 {
            items.push(if i == 0 {
                "{count:1,id:\"minecraft:diamond_sword\"}"
            } else {
                "{count:1,id:\"minecraft:dirt\"}"
            });
        }
        let mut screen = Creative::from_json(&serde_json::json!({
            "tabs": [{
                "id": "minecraft:building_blocks",
                "type": "CATEGORY",
                "row": "TOP",
                "column": 0,
                "title": "Building Blocks",
                "icon": "{count:1,id:\"minecraft:bricks\"}",
                "visible": true,
                "items": items,
            }]
        }))
        .unwrap();
        screen.tabs[0].items[1] = ItemStack::new("minecraft:air", 0);
        screen.forget_items();
        let names = Names::default();
        let top = screen.display_window(&names);
        assert_eq!(
            top.stack(Creative::DISPLAY).map(|s| &*s.item),
            Some("minecraft:diamond_sword")
        );
        assert_eq!(top.stack(Creative::DISPLAY + 1), None);
        assert_eq!(
            top.stack(Creative::DISPLAY + 44).map(|s| &*s.item),
            Some("minecraft:dirt")
        );
        assert_eq!(top.stack(Creative::DISPLAY + 45), None);

        screen.scroll = 1.0;
        let bottom = screen.display_window(&names);
        for i in 0..42 {
            assert_eq!(
                bottom.stack(Creative::DISPLAY + i).map(|s| &*s.item),
                Some("minecraft:dirt")
            );
        }
        for i in 42..45 {
            assert_eq!(bottom.stack(Creative::DISPLAY + i), None);
        }
    }
}
