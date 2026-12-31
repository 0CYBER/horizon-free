use super::{Creative, Names, Tab};
use crate::items::ItemStack;
use std::sync::OnceLock;

impl Creative {
    /// The tabs without their stacks: what the screen draws of them each frame.
    pub fn tab_headers(&self) -> Vec<Tab> {
        self.tabs.iter().map(Tab::header).collect()
    }
    pub fn tab(&self) -> &Tab {
        if self.tabs.is_empty() {
            // An empty export (`{"tabs":[]}`) or a rebuild that filtered
            // every category tab away leaves no tabs. `tabs.len() - 1`
            // would underflow; return a shared empty tab instead, so
            // `set_permissions`/`select`/`items` keep working.
            static EMPTY_TAB: OnceLock<Tab> = OnceLock::new();
            return EMPTY_TAB.get_or_init(|| Tab {
                id: String::new(),
                title: String::new(),
                icon: ItemStack::new("minecraft:stone", 1),
                items: Vec::new(),
                top: true,
                column: 0,
                search: false,
                inventory: false,
                hotbar: false,
                page: 0,
                name: None,
            });
        }
        &self.tabs[self.selected.min(self.tabs.len() - 1)]
    }
    /// The search tab's index (`CreativeModeTabs.searchTab`), the tab the chat
    /// key opens while another one is shown.
    pub fn search_tab(&self) -> Option<usize> {
        self.tabs.iter().position(|t| t.search)
    }
    /// selectTab: a different tab empties the search box; the scrollbar goes to the top.
    /// A tab on another page shows that page.
    pub fn select(&mut self, tab: usize) {
        if tab != self.selected {
            self.search.set_value("");
        }
        self.selected = tab;
        if let Some(t) = self.tabs.get(tab)
            && !Self::on_every_page(t)
        {
            self.page = t.page;
        }
        self.scroll = 0.0;
        // The search box is shown, focused and impossible to unfocus only on
        // its own tab; another tab hides it and takes the focus away.
        let search = self.tab().search;
        if search {
            self.search.reset_blink();
        }
        self.search.focused = search;
    }
    /// How many pages of tabs there are (1 without mods' tabs).
    pub fn pages(&self) -> u32 {
        self.tabs.iter().map(|t| t.page + 1).max().unwrap_or(1)
    }
    /// The tabs every page shows (NeoForge's): the right-hand ones, saved
    /// hotbars, search, operator blocks and the inventory.
    pub(super) fn on_every_page(t: &Tab) -> bool {
        t.column >= 5
    }
    /// Whether tab `t` shows on the page shown.
    pub fn on_page(&self, t: &Tab) -> bool {
        t.page == self.page || Self::on_every_page(t)
    }
    /// Shows page `page` (NeoForge's page buttons) and selects its first tab,
    /// unless the selected tab is one every page shows.
    pub fn set_page(&mut self, page: u32) {
        let page = page.min(self.pages() - 1);
        let kept = self
            .tabs
            .get(self.selected)
            .is_some_and(Self::on_every_page);
        if !kept
            && let Some(first) = self
                .tabs
                .iter()
                .position(|t| t.page == page && !Self::on_every_page(t))
        {
            self.select(first);
        }
        self.page = page;
    }
    /// Opening the screen: vanilla rebuilds CreativeModeInventoryScreen, whose
    /// init() makes a fresh search box and a zeroed scrollbar; only the tab
    /// persists (its static selectedTab). selectTab on the reopened screen
    /// takes the oldTab != tab branch, so it empties and refocuses the box.
    pub fn reopen(&mut self) {
        // A mod may have changed its tooltip text while the screen was closed,
        // even when the catalog and language stayed the same.
        let cache = self
            .lines_cache
            .get_mut()
            .unwrap_or_else(|e| e.into_inner());
        if matches!(cache, Some((_, true, _))) {
            *cache = None;
            self.forget_items();
        }
        self.search.set_value("");
        self.release();
        self.scroll = 0.0;
        self.search.focused = self.tab().search;
        if self.search.focused {
            self.search.reset_blink();
        }
    }
    pub fn rows(&self, names: &Names) -> usize {
        self.items(names).len().div_ceil(9)
    }
    /// ItemPickerMenu.calculateRowCount: rows beyond the five shown.
    pub(super) fn hidden_rows(&self, names: &Names) -> i32 {
        self.rows(names) as i32 - 5
    }
    pub(super) fn first_row_for(scroll: f32, len: usize) -> usize {
        let hidden = len.div_ceil(9) as i32 - 5;
        ((scroll * hidden as f32 + 0.5) as i32).max(0) as usize
    }
    /// First visible grid row for the scroll position (getRowIndexForScroll).
    pub fn first_row(&self, names: &Names) -> usize {
        Self::first_row_for(self.scroll, self.items(names).len())
    }
    /// CreativeModeInventoryScreen.canScroll: more than five rows, on a tab with a scrollbar.
    pub fn can_scroll(&self, names: &Names) -> bool {
        !self.tab().inventory && self.items(names).len() > 45
    }
    /// insideScrollbar, for a point relative to the screen origin.
    pub fn inside_scrollbar(&self, x: f32, y: f32) -> bool {
        x >= Self::SCROLL_X
            && y >= Self::SCROLL_Y
            && x < Self::SCROLL_X + Self::SCROLL_WIDTH
            && y < Self::SCROLL_Y + Self::SCROLL_HEIGHT
            && !self.tab().inventory
    }
    /// mouseClicked on the scrollbar: it is held only if the tab can scroll
    /// (the thumb doesn't move until the mouse does).
    pub fn press_scrollbar(&mut self, x: f32, y: f32, names: &Names) -> bool {
        if !self.inside_scrollbar(x, y) {
            return false;
        }
        self.scrolling = self.can_scroll(names);
        true
    }
    /// `CreativeModeInventoryScreen.extractRenderState`: over the scrollbar the
    /// cursor is the pointing hand, the vertical resize while it is held, and
    /// not-allowed when there is nothing to scroll. `mouse` is relative to the
    /// screen origin, like [`Self::inside_scrollbar`]; None away from the bar.
    pub fn scrollbar_cursor(
        &self,
        mouse: (f32, f32),
        names: &Names,
    ) -> Option<crate::widgets::Cursor> {
        use crate::widgets::Cursor;
        if !self.inside_scrollbar(mouse.0, mouse.1) {
            return None;
        }
        Some(if !self.can_scroll(names) {
            Cursor::NotAllowed
        } else if self.scrolling {
            Cursor::ResizeNs
        } else {
            Cursor::PointingHand
        })
    }
    /// mouseDragged while the scrollbar is held, at a cursor height relative to
    /// the screen origin, wherever the cursor is (even off the track or the window).
    pub fn drag_scrollbar(&mut self, y: f32) -> bool {
        if !self.scrolling {
            return false;
        }
        let (top, bottom) = (Self::SCROLL_Y, Self::SCROLL_Y + Self::SCROLL_HEIGHT);
        self.scroll = ((y - top - 7.5) / (bottom - top - 15.0)).clamp(0.0, 1.0);
        true
    }
    /// mouseReleased.
    pub fn release(&mut self) {
        self.scrolling = false;
    }
    /// mouseScrolled: ItemPickerMenu.subtractInputFromScroll.
    pub fn wheel(&mut self, amount: f64, names: &Names) {
        if !self.can_scroll(names) {
            return;
        }
        let rows = self.hidden_rows(names) as f64;
        self.scroll = (self.scroll - (amount / rows) as f32).clamp(0.0, 1.0);
    }
    /// The scroller sprite's offset from the top of the track.
    pub fn scroller_offset(&self) -> f32 {
        ((Self::SCROLL_HEIGHT - 17.0) * self.scroll) as i32 as f32
    }
    /// Tab button position relative to the screen origin (CreativeModeInventoryScreen.getTabX/Y).
    pub fn tab_position(tab: &Tab) -> (f32, f32) {
        let mut x = tab.column as f32 * 27.0;
        if tab.column >= 5 {
            // Right-aligned tabs (search, operator, inventory).
            x = Self::WIDTH - 27.0 * (7 - tab.column) as f32 + 1.0;
        }
        let y = if tab.top {
            -Self::TAB_ROW_DEPTH
        } else {
            Self::HEIGHT - 4.0
        };
        (x, y)
    }
    /// `CreativeModeInventoryScreen.checkTabHovering`: the tab whose icon
    /// rectangle, 3 pixels in from its 26x32 slot (`isHovering(x + 3, y + 3,
    /// 21, 27)`), holds the cursor. The screen draws its display name.
    /// Tabs on another page share those slots, so only a tab on `page` (or
    /// one every page shows) can be hovered, as a click already does.
    pub fn hovered_tab(
        tabs: &[Tab],
        page: u32,
        origin: (f32, f32),
        cursor: (f32, f32),
    ) -> Option<usize> {
        tabs.iter().position(|tab| {
            if tab.page != page && !Self::on_every_page(tab) {
                return false;
            }
            let (x, y) = Self::tab_position(tab);
            let (x, y) = (origin.0 + x + 3.0, origin.1 + y + 3.0);
            cursor.0 >= x && cursor.0 < x + 21.0 && cursor.1 >= y && cursor.1 < y + 27.0
        })
    }
    /// `CreativeModeInventoryScreen.extractTabButton`'s cursor: an unselected
    /// tab asks for the pointing hand when the whole-pixel mouse, relative to
    /// the screen origin, is strictly inside its 26x32 button.
    pub fn tab_wants_hand(tab: &Tab, selected: bool, mouse: (f32, f32)) -> bool {
        let (x, y) = Self::tab_position(tab);
        let (mx, my) = (mouse.0.floor(), mouse.1.floor());
        !selected && mx > x && my > y && mx < x + 26.0 && my < y + 32.0
    }
}

/// `CreativeModeInventoryScreen.getTooltipFromContainerItem`: the plain
/// tooltip only for a category tab's own grid slots (`CustomCreativeSlot`);
/// everywhere else in the screen the tab names (and, on the search tab's
/// grid, the tag lines) follow the item's name.
pub fn tooltip_lists_tabs(category_tab: bool, grid_slot: bool) -> bool {
    !(category_tab && grid_slot)
}

/// The slot under the cursor, for the search tab's keys.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Hover {
    Nothing,
    /// A display slot (`isCreativeSlot`), showing an item or past the end.
    Display {
        filled: bool,
    },
    /// Any other slot: the hotbar row, or the inventory tab's slots.
    Slot,
}

/// `CreativeModeInventoryScreen.keyPressed` on the search tab: whether a
/// key is a hotbar swap on the hovered slot instead of text for the search
/// box. `numeric` is `getNumericKeyValue().isPresent()` (the digit and keypad
/// keys); `hotbar_key` is a `keyHotbarSlots` key. Over an empty display slot
/// the key types (`doQuickSwap` is false), and `checkHotbarKeyPressed` needs
/// a hovered slot and an empty cursor.
pub fn search_key_swaps(numeric: bool, hotbar_key: bool, hover: Hover, carrying: bool) -> bool {
    let quick_swap = hover != Hover::Display { filled: false };
    quick_swap && numeric && hotbar_key && !carrying && hover != Hover::Nothing
}

/// What a click on an item tab's display slot does besides changing the
/// carried stack.
#[derive(Clone, PartialEq, Debug)]
pub enum DisplayClick {
    Nothing,
    /// SWAP: the hotbar slot gets a full stack of the item.
    Hotbar(usize, ItemStack),
    /// SWAP with button 40 (Key F): the off-hand gets a full stack of the item.
    Offhand(ItemStack),
    /// THROW: a copy of the item is dropped.
    Drop(ItemStack),
}

/// Whether a stack has `minecraft:creative_slot_lock`.
pub fn slot_locked(stack: &ItemStack) -> bool {
    stack
        .data()
        .is_some_and(|d| d.other("minecraft:creative_slot_lock").is_some())
}

/// `ItemStack.getMaxStackSize` for a copy taken from the creative screen: the
/// stack's `minecraft:max_stack_size` component, clamped to the codec's
/// 1..=99, otherwise the item's own size.
pub fn creative_stack_limit(stack: &ItemStack, item_max: u32) -> u32 {
    match stack
        .data()
        .and_then(|data| data.other("minecraft:max_stack_size"))
    {
        Some(horizon_core::nbt::Tag::Int(n)) => (*n).clamp(1, 99) as u32,
        _ => item_max,
    }
}

/// `CreativeModeInventoryScreen.slotClicked` on a display slot
/// (`slot.container == CONTAINER`): `shown` is the slot's item (None past
/// the tab's end) and `max` gives an item's max stack size. The tab's items
/// are never changed: clicks make copies.
pub fn click_display(
    carried: &mut Option<ItemStack>,
    shown: Option<&ItemStack>,
    max: impl Fn(&ItemStack) -> u32,
    button: i32,
    input: crate::menu::Input,
) -> DisplayClick {
    use crate::menu::Input;
    // CustomCreativeSlot.mayPickup: a `creative_slot_lock` stack (the saved
    // toolbars' hint) can't be clicked at all.
    if shown.is_some_and(slot_locked) {
        return DisplayClick::Nothing;
    }
    let copy = |s: &ItemStack, count: u32| ItemStack { count, ..s.clone() };
    let quick_key = input == Input::QuickMove;
    match input {
        Input::Swap => {
            return match shown {
                Some(s) if button == 40 => DisplayClick::Offhand(copy(s, max(s))),
                Some(s) if (0..9).contains(&button) => {
                    DisplayClick::Hotbar(button as usize, copy(s, max(s)))
                }
                Some(_) | None => DisplayClick::Nothing,
            };
        }
        Input::Clone => {
            if carried.is_none()
                && let Some(s) = shown
            {
                *carried = Some(copy(s, max(s)));
            }
            return DisplayClick::Nothing;
        }
        Input::Throw => {
            return match shown {
                Some(s) => DisplayClick::Drop(copy(s, if button == 0 { 1 } else { max(s) })),
                None => DisplayClick::Nothing,
            };
        }
        _ => {}
    }
    match (carried.as_mut(), shown) {
        (Some(c), Some(s)) if c.item == s.item && c.extra == s.extra && c.damage == s.damage => {
            // isSameItemSameComponents: grow, fill or shrink what is carried.
            if button == 0 {
                if quick_key {
                    c.count = max(c);
                } else if c.count < max(c) {
                    c.count += 1;
                }
            } else {
                c.count -= 1;
            }
        }
        (None, Some(s)) => {
            *carried = Some(copy(s, if quick_key { max(s) } else { s.count }));
        }
        (Some(c), _) => {
            if button == 0 {
                *carried = None;
            } else {
                c.count -= 1;
            }
        }
        (None, None) => {}
    }
    if carried.as_ref().is_some_and(|c| c.count == 0) {
        *carried = None;
    }
    DisplayClick::Nothing
}
