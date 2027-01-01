//! The creative inventory screen (`CreativeModeInventoryScreen`): its tabs, pages, tooltips,
//! trash slot, search box and clicks.
use super::{
    screen_info::{SpokenSlot, slot_group, slot_item, slot_usage, tr},
    *,
};
use crate::game::api_values::{TryIntoApi, TryIntoEngine, stack_value};
use horizon_client::creative::CatalogEdit;
use mod_api::{
    CreativeModeTabInfo, CreativeModeTabs, CreativeTabEdit, CreativeTabReadError, Identifier,
    LogicalSide,
};
use std::{convert::Infallible, result::Result};

/// The narrator records all the tabs every frame, even while speech is off.
/// Their positions depend on the language and tab count.
#[derive(Default)]
pub(super) struct CreativeNarration {
    language: u64,
    tabs: Vec<String>,
}

/// `CreativeItemSlotWidget.createNarrationTitle`: the cell's contents, the
/// tab's name and the cell's column and row among all the tab's.
fn creative_cell_title(
    contents: &str,
    tab: &str,
    (index, count): (usize, usize),
    tr: screen_info::Tr<'_>,
) -> String {
    let place = [index % 9 + 1, 9, index / 9 + 1, count.div_ceil(9)].map(|n| n.to_string());
    let position = tr(
        "narrator.position.grid",
        &place.each_ref().map(String::as_str),
    );
    tr(
        "narration.creative_item.located",
        &[contents, tab, &position],
    )
}

impl CreativeNarration {
    fn prepare(&mut self, tabs: usize) {
        use horizon_client::screen_narrator::translate;

        let language = horizon_client::lang::generation();
        if self.language == language && self.tabs.len() == tabs {
            return;
        }
        self.language = language;
        let total = tabs.to_string();
        self.tabs = (1..=tabs)
            .map(|i| translate("narrator.position.tab", &[&i.to_string(), &total]))
            .collect();
    }
}

fn api_stacks(items: &[ItemStack]) -> Vec<mod_api::ItemStack> {
    let mut stacks = Vec::with_capacity(items.len());
    stacks.extend(items.iter().filter_map(|stack| stack.try_into_api().ok()));
    stacks
}

/// Convert the borrowed Search list at the host boundary, without copying the engine stacks.
pub(in crate::game) struct CreativeSearchItems<'a>(&'a [ItemStack]);

impl TryIntoApi for CreativeSearchItems<'_> {
    type Api = Vec<mod_api::ItemStack>;
    type Error = Infallible;

    fn try_into_api(&self) -> Result<Self::Api, Self::Error> {
        Ok(api_stacks(self.0))
    }
}

impl Game<'_> {
    /// `CreativeModeInventoryScreen.hasPermissions` (`canUseGameMasterBlocks`
    /// and the Operator Items Tab option) given to `tryRefreshInvalidatedTabs`,
    /// as the screen's constructor and `containerTick` do. When the tabs need
    /// building, each item tab asks the mods for their stacks
    /// (`BuildCreativeModeTabContentsEvent`) before the build takes them.
    pub(in crate::game) fn refresh_creative_tabs(&mut self) {
        let permissions = self.creative_catalog_permissions();
        self.update_creative_catalog(permissions, true);
    }

    fn creative_catalog_permissions(&self) -> bool {
        !self.is_logical_server()
            && self.can_use_game_master_blocks()
            && self.settings.operator_items_tab
    }

    /// Publish the catalog on its owning game thread, never inside a host read
    /// (a Wasm guest cannot dispatch to itself recursively).
    pub(in crate::game) fn refresh_creative_catalog(&mut self) {
        self.update_creative_catalog(self.creative_catalog_permissions(), false);
    }

    fn sync_creative_live_holders(&mut self) {
        let enchantments = Arc::clone(self.item_enchantments());
        self.creative_screen.set_enchantments(enchantments);

        let paintings = self.painting_variants();
        let is_placeable = |id: &str| paintings.placeable.iter().any(|p| p.as_ref() == id);
        if !self
            .creative_screen
            .matches_painting_holders(paintings.all.iter().map(|v| {
                (
                    v.id.as_ref(),
                    v.width,
                    v.height,
                    is_placeable(v.id.as_ref()),
                    v.title.as_ref(),
                    v.author.as_ref(),
                )
            }))
        {
            let holders = paintings
                .all
                .iter()
                .map(|v| horizon_client::creative::PaintingHolder {
                    id: Arc::clone(&v.id),
                    width: v.width,
                    height: v.height,
                    placeable: is_placeable(v.id.as_ref()),
                    title: v.title.clone(),
                    author: v.author.clone(),
                })
                .collect();
            self.creative_screen.set_painting_holders(Some(holders));
        }

        // A missing `#goat_horns` tag holds no horns.
        let items = self.items();
        let horns = items
            .instrument_tag_order
            .get("minecraft:goat_horns")
            .map_or(&[][..], Vec::as_slice);
        if !self
            .creative_screen
            .matches_instrument_holders(horns.iter().map(|id| {
                (
                    id.as_str(),
                    items
                        .instruments
                        .get(id)
                        .and_then(|i| i.description.as_ref()),
                )
            }))
        {
            let holders = horns
                .iter()
                .map(|id| horizon_client::creative::InstrumentHolder {
                    id: id.clone(),
                    description: items
                        .instruments
                        .get(id)
                        .and_then(|i| i.description.clone()),
                })
                .collect();
            self.creative_screen.set_instrument_holders(Some(holders));
        }
    }

    fn update_creative_catalog(&mut self, permissions: bool, legacy: bool) {
        if self.res.rest.get().is_none() || !self.creative_screen.available() {
            return;
        }
        self.sync_creative_live_holders();
        let features = self
            .remote
            .as_ref()
            .map_or(&self.level.enabled_features, |remote| &remote.features);
        if !Arc::ptr_eq(&self.creative_features, features) {
            if self.creative_features.as_ref() != features.as_ref() {
                self.creative_screen.invalidate_catalog();
            }
            self.creative_features = Arc::clone(features);
        }
        self.creative_screen
            .update_catalog_permissions(permissions, &self.pack.names);
        let needs_edits = self.creative_screen.needs_catalog_build(permissions);
        let legacy_tabs = if legacy {
            self.creative_screen.tabs_to_build(permissions)
        } else {
            None
        };
        if !needs_edits && legacy_tabs.is_none() {
            return;
        }
        let added = legacy_tabs.map(|tabs| {
            tabs.into_iter()
                .filter_map(|tab| {
                    let mut items = Vec::new();
                    self.native_build_creative_mode_tab_contents(&tab, permissions, &mut items);
                    (!items.is_empty()).then_some((tab, items))
                })
                .collect()
        });
        let edits = needs_edits.then(|| self.collect_creative_edits(permissions));
        self.creative_screen
            .build_catalog(permissions, added, edits, &self.pack.names);
    }

    fn collect_creative_edits(&self, permissions: bool) -> Vec<(String, Vec<CatalogEdit>)> {
        if !mod_api::__private::listened(mod_api::HookId::EditCreativeModeTabContents) {
            return Vec::new();
        }
        let side = if self.is_logical_server() {
            LogicalSide::Server
        } else {
            LogicalSide::Client
        };
        let items = self.items();
        self.creative_screen
            .catalog_tab_ids()
            .filter_map(|id| {
                if id == "minecraft:op_blocks" && !permissions {
                    return None;
                }
                let tab = Identifier::parse(id).ok()?;
                let mut supplied = Vec::new();
                self.native_edit_creative_mode_tab_contents(&tab, side, permissions, &mut supplied);
                let insert = |stack: &mod_api::ItemStack| {
                    let stack = stack.try_into_engine(items).ok()?;
                    (stack.item.as_ref() != "minecraft:air"
                        && (permissions || !self.creative_screen.operator_only(&stack)))
                    .then_some(stack)
                };
                let edits: Vec<_> = supplied
                    .iter()
                    .filter_map(|edit| {
                        let anchor = |value| stack_value(value).ok();
                        Some(match edit {
                            CreativeTabEdit::Append { stack } => {
                                CatalogEdit::Append(insert(stack)?)
                            }
                            CreativeTabEdit::InsertBefore { anchor: at, stack } => {
                                CatalogEdit::Before(anchor(at)?, insert(stack)?)
                            }
                            CreativeTabEdit::InsertAfter { anchor: at, stack } => {
                                CatalogEdit::After(anchor(at)?, insert(stack)?)
                            }
                            CreativeTabEdit::Remove { stack } => {
                                CatalogEdit::Remove(anchor(stack)?)
                            }
                            _ => return None,
                        })
                    })
                    .collect();
                (!edits.is_empty()).then(|| (id.to_owned(), edits))
            })
            .collect()
    }

    pub(in crate::game) fn creative_search_items(&self) -> CreativeSearchItems<'_> {
        CreativeSearchItems(self.creative_screen.search_items())
    }

    pub(in crate::game) fn creative_tabs(&self) -> Result<CreativeModeTabs, CreativeTabReadError> {
        match self.creative_screen.base_contents() {
            Some(base) => self.creative_snapshot(&base.tabs, &base.search_items),
            None => self.creative_snapshot(
                &self.creative_screen.tabs,
                self.creative_screen.search_items(),
            ),
        }
    }

    pub(in crate::game) fn built_creative_tabs(
        &self,
    ) -> Result<CreativeModeTabs, CreativeTabReadError> {
        if !self.creative_screen.catalog_built() {
            return Err(CreativeTabReadError::Unavailable);
        }
        self.creative_snapshot(
            &self.creative_screen.tabs,
            self.creative_screen.search_items(),
        )
    }

    fn creative_snapshot(
        &self,
        tabs: &[horizon_client::creative::Tab],
        search: &[ItemStack],
    ) -> Result<CreativeModeTabs, CreativeTabReadError> {
        if !self.creative_screen.available() || self.res.rest.get().is_none() {
            return Err(CreativeTabReadError::Unavailable);
        }
        let server = self.is_logical_server();
        let tabs = tabs
            .iter()
            .filter_map(|tab| {
                let id = Identifier::parse(&tab.id).ok()?;
                let icon = tab.icon.try_into_api().ok().or_else(|| {
                    mod_api::__private::item_key("minecraft:stone").map(mod_api::ItemStack::of)
                })?;
                let name = if server {
                    tab.name
                        .as_ref()
                        .map_or_else(|| tab.title.clone(), |(name, _, _)| name.clone())
                } else {
                    self.creative_tab_title(tab)
                };
                let items = if tab.search { search } else { &tab.items };
                Some(CreativeModeTabInfo::new(id, name, icon, api_stacks(items)))
            })
            .collect();
        Ok(CreativeModeTabs::new(tabs))
    }
    pub(super) fn creative_inventory_open(&self) -> bool {
        self.screen == Screen::Creative && self.creative_screen.tab().inventory
    }
    /// An item tab of the creative screen (its ItemPickerMenu).
    pub(super) fn creative_tab_open(&self) -> bool {
        self.screen == Screen::Creative && !self.creative_screen.tab().inventory
    }
    pub(super) fn creative_origin(batch: &HudBatch) -> (f32, f32) {
        batch.centered_origin(Creative::WIDTH, Creative::HEIGHT)
    }
    /// A creative tab's title: `itemGroup.*` for vanilla's; a mod tab's
    /// `itemGroup.<mod>.<name>`, else its `title` as a lang key (a mod's own
    /// `itemGroup.<mod>`), else `title` as English text.
    pub(super) fn creative_tab_title(&self, tab: &horizon_client::creative::Tab) -> String {
        if let Some((name, _, translate)) = &tab.name {
            return if *translate {
                self.translate(name).unwrap_or_else(|| name.clone())
            } else {
                name.clone()
            };
        }
        match horizon_client::creative::item_group_key(&tab.id) {
            Some(key) => self.translate_with_fallback(key, &tab.title),
            None => {
                let own = self.translate_with_fallback(&tab.title, &tab.title);
                self.translate_with_fallback(
                    &format!("itemGroup.{}", tab.id.replace(':', ".")),
                    &own,
                )
            }
        }
    }
    /// Vanilla tooltip: dark box with a purple gradient border, laid out and
    /// drawn like an item tooltip (4 px of padding on every side).
    pub(super) fn tooltip(&self, batch: &mut HudBatch, text: &str, x: f32, y: f32) {
        let atlas = &self.gui.atlas;
        let lines = vec![(horizon_client::text::Text::literal(text), u32::MAX)];
        let screen = (batch.width, batch.height);
        let Some(at) = self.tooltip_pre(batch, None, &lines, &[], (x, y), screen) else {
            return;
        };
        let (x, y, w, h) = Self::tooltip_geometry(atlas, &lines, at, screen, [0.0; 2]);
        let (scale, offset) = self.tooltip_transform(None, [x, y, w, h], screen);
        batch.draw_transformed([x, y], scale, offset, |batch| {
            self.tooltip_box(batch, None, x, y, w, h);
            Self::tooltip_text(batch, atlas, &lines, x, y);
        });
    }
    /// `CreativeModeInventoryScreen.getTooltipFromContainerItem`: the lines
    /// that follow the item's name, none for a category tab's own grid slots
    /// (`grid`): the names of the tabs containing the stack, in blue, then on
    /// the search tab's grid the tags a `#` search shows, in dark purple.
    pub(super) fn creative_tooltip_tabs(
        &self,
        stack: &ItemStack,
        grid: bool,
    ) -> Vec<(horizon_client::text::Text, u32)> {
        let screen = &self.creative_screen;
        let tab = screen.tab();
        let category = !tab.search && !tab.inventory;
        if !horizon_client::creative::tooltip_lists_tabs(category, grid) {
            return Vec::new();
        }
        let blue = rgba(85, 85, 255, 255);
        let dark_purple = rgba(170, 0, 170, 255);
        let mut lines: Vec<(horizon_client::text::Text, u32)> = screen
            .tabs_containing(stack)
            .into_iter()
            .map(|i| {
                let title = self.creative_tab_title(&screen.tabs[i]);
                (horizon_client::text::Text::literal(title), blue)
            })
            .collect();
        if tab.search && grid {
            for tag in screen.search_tag_lines(stack) {
                lines.push((horizon_client::text::Text::literal(tag), dark_purple));
            }
        }
        lines
    }
    /// `CreativeItemSlotWidget.createNarrationUsage`: a stack is picked up;
    /// with another one in hand, a click takes one more of it or destroys it.
    fn creative_slot_usage(&self, stack: Option<&ItemStack>) -> Option<[String; 2]> {
        let Some(carried) = &self.carried else {
            return stack.map(|_| slot_usage("pick_up", &[], &tr));
        };
        if stack.is_some_and(|stack| stack.same_item_same_components(carried)) {
            let room = carried.count < carried.max_stack_size(self.items());
            return room.then(|| slot_usage("pick_up", &[], &tr));
        }
        let carried = slot_item(carried.count, &self.stack_hover_name(carried), &tr);
        Some(slot_usage("destroy", &[&carried], &tr))
    }

    /// `CreativeModeInventoryScreen.extractRenderState`: item slots share the
    /// container screen's hover target for their highlight and tooltip.
    pub(super) fn draw_creative(&mut self, batch: &mut HudBatch) {
        let cursor = self.cursor.pixel();
        screen_info::begin_container("creative");
        screen_info::name_container(|| tr("container.creative_inventory", &[]));
        // The search indexes the normal creative tooltip - mod edits
        // included - when a mod reshapes tooltips. Built once until the
        // catalog, language or enchantment registry changes (Creative
        // clears the cache at those points), not on every frame.
        if self.creative_screen.tab().search
            && self.creative_screen.search_tooltip_lines_stale()
            && self.tooltip_text_hooks_listened()
        {
            let stacks: Vec<_> = self.creative_screen.search_items().to_vec();
            let lines: Vec<Vec<String>> = stacks
                .iter()
                .map(|s| self.creative_search_tooltip_lines(s))
                .collect();
            self.creative_screen.set_search_tooltip_lines(lines);
        }
        let (ox, oy) = Self::creative_origin(batch);
        let selected = self.creative_screen.selected;
        // Only what is drawn of the tabs: their stacks stay where they are.
        let tabs = self.creative_screen.tab_headers();
        let Some(tab) = tabs.get(selected.min(tabs.len().saturating_sub(1))) else {
            return;
        };
        let tab_sprite = |t: &horizon_client::creative::Tab, on: bool| {
            format!(
                "gui/sprites/container/creative_inventory/tab_{}_{}_{}",
                if t.top { "top" } else { "bottom" },
                if on { "selected" } else { "unselected" },
                t.column + 1
            )
        };
        let narrating = horizon_client::widgets::narrating();
        if narrating {
            // The creative tabs, narrated by name and place, as the recipe
            // book's are (26.4).
            self.creative_narration.prepare(tabs.len());
            for (i, t) in tabs.iter().enumerate() {
                if !self.creative_screen.on_page(t) {
                    continue;
                }
                let (tx, ty) = Creative::tab_position(t);
                let title = self.creative_tab_title(t);
                horizon_client::widgets::narratable(|| {
                    horizon_client::widgets::Narratable::button(
                        title,
                        [ox + tx, oy + ty, 26.0, 32.0],
                        true,
                    )
                    .hint(&self.creative_narration.tabs[i])
                });
            }
        }
        self.render_transparent_background("creative", batch);
        // Unselected tabs behind the panel, then the panel, then the selected tab.
        for (i, t) in tabs.iter().enumerate() {
            if i != selected && self.creative_screen.on_page(t) {
                let (tx, ty) = Creative::tab_position(t);
                batch.sprite(&self.gui.atlas, &tab_sprite(t, false), ox + tx, oy + ty);
                let mouse = (cursor.0 - ox, cursor.1 - oy);
                if Creative::tab_wants_hand(t, false, mouse) {
                    horizon_client::widgets::request_cursor(
                        horizon_client::widgets::Cursor::PointingHand,
                    );
                }
            }
        }
        // The scrollbar comes after the tabs, so its request wins where they meet.
        let scroll_mouse = (cursor.0 - ox, cursor.1 - oy);
        if let Some(cursor) = self
            .creative_screen
            .scrollbar_cursor(scroll_mouse, &self.pack.names)
        {
            horizon_client::widgets::request_cursor(cursor);
        }
        let background = if tab.search {
            "gui/container/creative_inventory/tab_item_search"
        } else if tab.inventory {
            "gui/container/creative_inventory/tab_inventory"
        } else {
            "gui/container/creative_inventory/tab_items"
        };
        // `CreativeModeInventoryScreen.extractBackground`: the selected tab's original image.
        batch.texture_blit_baked(
            &self.gui.atlas,
            background,
            [ox, oy, Creative::WIDTH, Creative::HEIGHT],
            [0.0; 2],
            [256.0; 2],
        );
        let (tx, ty) = Creative::tab_position(tab);
        batch.sprite(&self.gui.atlas, &tab_sprite(tab, true), ox + tx, oy + ty);
        self.draw_screen_phase(batch, horizon_client::screen_draw::RenderPhase::Background);
        for t in tabs.iter().filter(|t| self.creative_screen.on_page(t)) {
            let (tx, ty) = Creative::tab_position(t);
            self.draw_item(
                batch,
                &t.icon,
                ox + tx + 5.0,
                oy + ty + if t.top { 9.0 } else { 7.0 },
            );
        }
        let atlas = &self.gui.atlas;
        if !tab.inventory {
            let title = self.creative_tab_title(tab);
            batch.text(
                atlas,
                &title,
                ox + 8.0,
                oy + 6.0,
                tab.name
                    .as_ref()
                    .and_then(|n| n.1)
                    .map_or(rgba(64, 64, 64, 255), |c| {
                        rgba((c >> 16) as u8, (c >> 8) as u8, c as u8, 255)
                    }),
                false,
            );
        }
        if tab.search {
            // CreativeModeInventoryScreen: an unbordered EditBox of 50 at (82, 6).
            let search = &mut self.creative_screen.search;
            search.x = ox + 82.0;
            search.y = oy + 6.0;
            search.width = 80.0;
            search.bordered = false;
            search.focused = true;
            search.text_color = u32::MAX;
            search.max_length = clipboard::CREATIVE_SEARCH_CHARS;
            if narrating {
                search.message = screen_info::tr("itemGroup.search", &[]);
            }
            let hovered = search.hovered_at(cursor);
            search.draw_hovered(batch, atlas, None, hovered);
        }
        // The hovered stack, and whether it is a grid slot (`CustomCreativeSlot`).
        let mut hovered: Option<(ItemStack, bool)> = None;
        // Use the same padded slot bounds as clicks and the other menus, so
        // highlights and tooltips remain visible between adjacent items.
        let hovered_slot = self.slot_at(batch, cursor.0, cursor.1);
        if tab.inventory {
            self.draw_player_preview(
                batch,
                ox + 73.0,
                oy + 6.0,
                ox + 105.0,
                oy + 49.0,
                20.0,
                0.0625,
            );
            let trash = Self::creative_trash_hovered(batch, cursor);
            let (tx, ty) = Creative::TRASH_POSITION;
            // Destroy Item is no slot of the menu, and is clicked like one.
            horizon_client::widgets::target_as(
                [ox + tx, oy + ty, 16.0, 16.0],
                horizon_client::widgets::Kind::Slot,
            );
            if trash {
                self.draw_slot_highlight(batch, false, ox + tx, oy + ty, None);
            }
            self.draw_hovered_slot_highlight(batch, false, ox, oy);
            self.draw_inventory_slots(batch, ox, oy);
            if trash {
                self.draw_slot_highlight(batch, true, ox + tx, oy + ty, None);
            }
            if narrating {
                // `DestroyItemSlotWidget`: its name, and what a click destroys.
                let rect = [ox + tx, oy + ty, 16.0, 16.0];
                let spoken = || SpokenSlot {
                    rect,
                    title: tr("inventory.binSlot", &[]),
                    usage: self.carried.as_ref().map(|carried| {
                        let name = self.stack_hover_name(carried);
                        slot_usage("destroy", &[&slot_item(carried.count, &name, &tr)], &tr)
                    }),
                    hint: Some(String::new()),
                };
                let focused = horizon_client::widgets::narration_focused(rect);
                let slot = trash.then(spoken);
                slot_group("destroy", 11, rect, slot, focused.then(spoken));
            }
            self.draw_hovered_slot_highlight(batch, true, ox, oy);
        } else {
            let window = self.creative_screen.display_window(&self.pack.names);
            if narrating {
                let rect = |(dx, dy): (f32, f32)| [ox + dx, oy + dy, 16.0, 16.0];
                let tab = self.creative_tab_title(tab);
                let spoken = |slot: usize, place: (f32, f32), hovered: bool| {
                    let stack = window.stack(slot);
                    let speaking = horizon_narrator::status().should_narrate_system();
                    let contents = stack.map_or_else(
                        || tr("narration.slot.empty", &[]),
                        |stack| slot_item(stack.count, &self.stack_hover_name(stack), &tr),
                    );
                    SpokenSlot {
                        rect: rect(place),
                        title: creative_cell_title(&contents, &tab, window.place(slot), &tr),
                        usage: self.creative_slot_usage(stack),
                        hint: stack
                            .filter(|_| !hovered && speaking)
                            .map(|stack| self.tooltip_from_item(stack).join(" ")),
                    }
                };
                let find = |wanted: &dyn Fn(usize, [f32; 4]) -> bool| {
                    Creative::display_slots().find(|&(slot, place)| wanted(slot, rect(place)))
                };
                let hovered = find(&|slot, _| hovered_slot == Some(slot));
                let focused = find(&|_, rect| horizon_client::widgets::narration_focused(rect));
                slot_group(
                    "creative",
                    2,
                    [ox + 8.0, oy + 17.0, 162.0, 90.0],
                    hovered.map(|(slot, place)| spoken(slot, place, true)),
                    focused.map(|(slot, place)| spoken(slot, place, false)),
                );
            }
            for (slot, (dx, dy)) in Creative::display_slots() {
                horizon_client::widgets::target_as(
                    [ox + dx, oy + dy, 16.0, 16.0],
                    horizon_client::widgets::Kind::Slot,
                );
                let (x, y) = (ox + dx, oy + dy);
                let over = hovered_slot == Some(slot);
                let index = (slot - Creative::DISPLAY) as i32;
                if over {
                    self.draw_slot_highlight(batch, false, x, y, Some(("creative", index)));
                }
                // An empty cell is a slot too: it lights up like a full one.
                let Some(stack) = window.stack(slot) else {
                    if over {
                        self.draw_slot_highlight(batch, true, x, y, Some(("creative", index)));
                    }
                    continue;
                };
                self.draw_item(batch, stack, x, y);
                if over {
                    self.draw_slot_highlight(batch, true, x, y, Some(("creative", index)));
                    hovered = Some((stack.clone(), true));
                }
            }
            let drag = self.drag_view();
            for c in 0..9 {
                let (x, y) = (ox + 9.0 + c as f32 * 18.0, oy + 112.0);
                horizon_client::widgets::target_as(
                    [x, y, 16.0, 16.0],
                    horizon_client::widgets::Kind::Slot,
                );
                let over = hovered_slot == Some(c);
                if over {
                    self.draw_slot_highlight(batch, false, x, y, Some(("creative", 45 + c as i32)));
                }
                self.draw_slot_item(batch, drag.as_ref(), c, &self.inventory[c], x, y);
                if over {
                    self.draw_slot_highlight(batch, true, x, y, Some(("creative", 45 + c as i32)));
                    hovered = self.inventory[c].clone().map(|s| (s, false));
                }
            }
            let scrollable = self.creative_screen.rows(&self.pack.names) > 5;
            let scroller = if scrollable {
                "gui/sprites/container/creative_inventory/scroller"
            } else {
                "gui/sprites/container/creative_inventory/scroller_disabled"
            };
            batch.sprite(
                &self.gui.atlas,
                scroller,
                ox + Creative::SCROLL_X,
                oy + Creative::SCROLL_Y + self.creative_screen.scroller_offset(),
            );
        }
        self.narrate_slots(batch);
        let effect_tip = self.draw_inventory_effects(batch, (ox, oy), Creative::WIDTH as i32);
        self.draw_creative_pages(batch, ox, oy);
        let browser_tip = self.draw_mod_browser(batch);
        self.draw_screen_phase(batch, horizon_client::screen_draw::RenderPhase::Foreground);
        self.draw_carried(batch);
        if tab.inventory {
            if Self::creative_trash_hovered(batch, cursor) {
                // `CreativeModeInventoryScreen`: the destroy slot's tooltip is
                // `inventory.binSlot`, not an English literal.
                let destroy = self.translate_with_fallback("inventory.binSlot", "Destroy Item");
                self.tooltip(batch, &destroy, cursor.0, cursor.1);
            } else if let Some(slot) = self.slot_at(batch, cursor.0, cursor.1)
                && let Some(stack) = self.slot_view(slot)
                && self.tooltip_with_carried(&stack)
            {
                let tabs = self.creative_tooltip_tabs(&stack, false);
                self.draw_stack_tooltip_with(batch, &stack, false, cursor.0, cursor.1, tabs);
            }
        } else if let Some((item, grid)) = hovered
            && self.tooltip_with_carried(&item)
        {
            let tabs = self.creative_tooltip_tabs(&item, grid);
            // A `CustomCreativeSlot`: TooltipFlag.asCreative.
            self.draw_stack_tooltip_with(batch, &item, grid, cursor.0, cursor.1, tabs);
        }
        if let Some(lines) = effect_tip {
            self.draw_tooltip_lines(batch, &lines, cursor.0, cursor.1);
        }
        // CreativeModeInventoryScreen.checkTabHovering: a tab says its name.
        if let Some(i) = Creative::hovered_tab(&tabs, self.creative_screen.page, (ox, oy), cursor)
            && let Some(t) = tabs.get(i)
        {
            let title = self.creative_tab_title(t);
            self.tooltip(batch, &title, cursor.0, cursor.1);
        }
        if let Some(tooltip) = browser_tip {
            self.draw_mod_browser_tooltip(batch, tooltip);
        }
    }
    pub(super) fn creative_trash_hovered(batch: &HudBatch, cursor: (f32, f32)) -> bool {
        let (ox, oy) = Self::creative_origin(batch);
        let (x, y) = Creative::TRASH_POSITION;
        cursor.0 >= ox + x
            && cursor.0 < ox + x + 16.0
            && cursor.1 >= oy + y
            && cursor.1 < oy + y + 16.0
    }
    /// NeoForge's creative page buttons, 20 square, 50 above the screen at
    /// its left and right edges: -1 or 1 for the one at `cursor`, when there
    /// is more than one page.
    pub(super) fn creative_page_button(
        ox: f32,
        oy: f32,
        cursor: (f32, f32),
        pages: u32,
    ) -> Option<i64> {
        if pages <= 1 {
            return None;
        }
        let y = oy - 50.0;
        let inside =
            |x: f32| cursor.0 >= x && cursor.0 < x + 20.0 && cursor.1 >= y && cursor.1 < y + 20.0;
        if inside(ox) {
            Some(-1)
        } else if inside(ox + Creative::WIDTH - 20.0) {
            Some(1)
        } else {
            None
        }
    }
    /// The page buttons and "page / pages" between them.
    pub(super) fn draw_creative_pages(&self, batch: &mut HudBatch, ox: f32, oy: f32) {
        let pages = self.creative_screen.pages();
        if pages <= 1 {
            return;
        }
        let atlas = &self.gui.atlas;
        let y = oy - 50.0;
        for (x, label, step) in [(ox, "<", -1), (ox + Creative::WIDTH - 20.0, ">", 1)] {
            let hover =
                Self::creative_page_button(ox, oy, self.cursor.pixel(), pages) == Some(step);
            let page = self.creative_screen.page as i64 + step;
            let active = (0..pages as i64).contains(&page);
            let sprite = match (active, hover) {
                (false, _) => "gui/sprites/widget/button_disabled",
                (true, true) => "gui/sprites/widget/button_highlighted",
                (true, false) => "gui/sprites/widget/button",
            };
            horizon_client::ui::blit_sprite(batch, atlas, sprite, x, y, 20.0, 20.0, u32::MAX);
            let color = if active {
                u32::MAX
            } else {
                rgba(160, 160, 160, 255)
            };
            let w = HudBatch::text_width(atlas, label);
            batch.text(atlas, label, x + (20.0 - w) / 2.0, y + 6.0, color, true);
        }
        let text = format!("{} / {}", self.creative_screen.page + 1, pages);
        let w = HudBatch::text_width(atlas, &text);
        batch.text(
            atlas,
            &text,
            ox + (Creative::WIDTH - w) / 2.0,
            oy - 44.0,
            u32::MAX,
            true,
        );
    }
    pub(super) fn click_creative(&mut self, right: bool) {
        let cursor = self.cursor.input();
        if self.mod_browser_press(right) {
            return;
        }
        let Some(size) = self
            .renderer
            .as_ref()
            .map(|r| [r.config.width, r.config.height])
        else {
            return;
        };
        let batch = HudBatch::new(size, self.settings.gui_scale_inputs());
        let (ox, oy) = Self::creative_origin(&batch);
        let (cx, cy) = cursor;
        // NeoForge's page buttons, when mods add tabs.
        if let Some(step) =
            Self::creative_page_button(ox, oy, (cx, cy), self.creative_screen.pages())
        {
            // Page buttons are outside the inventory panel; their release must
            // not throw a carried stack, including when the button is disabled.
            self.inv_clicks.skip_release();
            let page = self.creative_screen.page as i64 + step;
            if (0..self.creative_screen.pages() as i64).contains(&page) {
                self.audio.play_button_click();
                self.creative_screen.set_page(page as u32);
                self.refresh_saved_hotbars();
            }
            return;
        }
        // Only the clicked tab's index is needed: cloning the tabs here copied
        // every tab's items on each click, saved hotbars' stacks included.
        let creative = &self.creative_screen;
        let clicked = creative.tabs.iter().position(|t| {
            let (tx, ty) = Creative::tab_position(t);
            creative.on_page(t)
                && cx >= ox + tx
                && cx < ox + tx + 26.0
                && cy >= oy + ty
                && cy < oy + ty + 32.0
        });
        if let Some(i) = clicked {
            if press_creative_tab(&mut self.creative_screen, &mut self.inv_clicks, i, right) {
                self.build_screen();
                self.refresh_saved_hotbars();
            }
            self.inv_drag = None;
            self.last_inv_click = None;
            return;
        }
        if self.creative_inventory_open() {
            if Self::creative_trash_hovered(&batch, cursor) {
                if self.has_shift_down() {
                    let before = self.player_equipment();
                    self.inventory.fill(None);
                    self.armor.fill(None);
                    self.offhand = None;
                    self.equipment = Default::default();
                    self.craft_grid[..4].fill(None);
                    self.player_equipment_changed(&before);
                    self.apply_equipment();
                } else {
                    self.carried = None;
                }
                self.inv_drag = None;
                self.inv_clicks = Default::default();
            } else if self.slot_at(&batch, cx, cy).is_some() || self.clicked_outside(&batch) {
                self.inventory_press(right);
            }
            return;
        }
        if !right && self.creative_search_click(ox, oy) {
            return;
        }
        // Holding the scrollbar scrolls as the mouse moves (mouseDragged).
        if !right
            && self
                .creative_screen
                .press_scrollbar(cx - ox, cy - oy, &self.pack.names)
        {
            return;
        }
        if self.slot_at(&batch, cx, cy).is_some() || self.clicked_outside(&batch) {
            self.inventory_press(right);
        }
    }
    /// A click on the search tab's box (`EditBox.onClick`).
    pub(super) fn creative_search_click(&mut self, ox: f32, oy: f32) -> bool {
        if !self.creative_screen.tab().search {
            return false;
        }
        let (x, y, w, h) = (ox + 82.0, oy + 6.0, 80.0, 9.0);
        let (mx, my) = self.cursor.input();
        if mx < x || my < y || mx >= x + w || my >= y + h {
            return false;
        }
        let shift = self.has_shift_down();
        let search = &mut self.creative_screen.search;
        search.x = x;
        search.y = y;
        search.width = w;
        search.click(&self.gui.atlas, mx, shift, false);
        true
    }
}

#[test]
#[ignore = "daily"]
fn creative_narration_follows_the_displayed_stack_and_language() {
    use horizon_client::lang::{Language, scoped};
    use horizon_client::widgets::{self, What};

    super::native_entity_refs::tests::with_client_game(|game| {
        game.screen = Screen::Creative;
        game.creative_screen = Creative::from_json(&serde_json::json!({
            "tabs": [{
                "id": "minecraft:building_blocks",
                "type": "CATEGORY",
                "title": "Building Blocks",
                "row": "TOP",
                "column": 0,
                "icon": "{count:1,id:\"minecraft:bricks\"}",
                "visible": true,
                "items": ["{count:1,id:\"minecraft:stone\"}"],
            }],
        }))
        .unwrap()
        .into();
        widgets::set_narrating(true);
        // The mouse is over the grid's first cell.
        let (x, y) = Game::creative_origin(&HudBatch::scratch([640, 480]));
        let (dx, dy) = Creative::tab_slot_position(Creative::DISPLAY).unwrap();
        game.cursor = (x + dx + 8.0, y + dy + 8.0).into();
        let mut frame = 0;
        let mut check = |game: &mut Game<'_>, name: &str, position: &str, tab: &str| {
            let mut batch = HudBatch::scratch([640, 480]);
            game.draw_creative(&mut batch);
            frame += 1;
            widgets::end_frame(frame);
            let spoken = widgets::take_last_narration();
            assert!(spoken.items.iter().any(|n| {
                matches!(&n.what, What::Button { .. }) && n.hint.as_deref() == Some(tab)
            }));
            let cell = format!("{name}, Building Blocks, {position}");
            assert!(
                spoken.items.iter().any(|n| {
                    matches!(&n.what, What::Slot { title, usage: Some([_, hovered]) }
                        if *title == cell && hovered == "Left-click to pick up")
                }),
                "{:?}",
                spoken.items
            );
        };
        let language = |stone: &str, position: &str, tab: &str| {
            Language::of(
                "en_us",
                [
                    ("block.minecraft.stone".into(), stone.into()),
                    ("block.minecraft.dirt".into(), "Dirt".into()),
                    ("narrator.position.grid".into(), position.into()),
                    (
                        "narration.creative_item.located".into(),
                        "%s, %s, %s".into(),
                    ),
                    (
                        "narration.slot.usage.hovered.pick_up".into(),
                        "Left-click to pick up".into(),
                    ),
                    ("narrator.position.tab".into(), tab.into()),
                ],
            )
        };
        scoped(
            language("Stone", "Column %s of %s, row %s of %s", "Tab %s of %s"),
            || {
                check(game, "Stone", "Column 1 of 9, row 1 of 5", "Tab 1 of 1");
                check(game, "Stone", "Column 1 of 9, row 1 of 5", "Tab 1 of 1");
                game.creative_screen.tabs[0].items[0].data_mut().custom_name =
                    Some(horizon_core::nbt::Tag::String("Cut".into()));
                game.creative_screen.forget_items();
                check(game, "Cut", "Column 1 of 9, row 1 of 5", "Tab 1 of 1");
                game.creative_screen.tabs[0].items[0] = ItemStack::new("minecraft:dirt", 1);
                game.creative_screen.forget_items();
                check(game, "Dirt", "Column 1 of 9, row 1 of 5", "Tab 1 of 1");
                game.creative_screen.tabs[0].items[0] = ItemStack::new("minecraft:stone", 1);
                game.creative_screen.forget_items();
                check(game, "Stone", "Column 1 of 9, row 1 of 5", "Tab 1 of 1");
            },
        );
        scoped(
            language(
                "Pierre",
                "Colonne %s sur %s, rang %s sur %s",
                "Onglet %s sur %s",
            ),
            || {
                check(
                    game,
                    "Pierre",
                    "Colonne 1 sur 9, rang 1 sur 5",
                    "Onglet 1 sur 1",
                );
            },
        );
        widgets::set_narrating(false);
    });
}

/// `CreativeItemSlotWidget.createNarrationTitle`: the cell's place is among all
/// the tab's, not the five rows shown.
#[test]
fn a_creative_cell_says_its_tab_and_its_place_in_the_whole_tab() {
    let tr = |key: &str, args: &[&str]| format!("{key}({})", args.join(", "));
    assert_eq!(
        creative_cell_title("Oak Log", "Natural Blocks", (20, 100), &tr),
        "narration.creative_item.located(Oak Log, Natural Blocks, \
         narrator.position.grid(3, 9, 3, 12))"
    );
}
