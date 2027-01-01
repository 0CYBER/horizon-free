//! Container screen slots: item and decoration drawing, the carried stack and quick craft drag,
//! slot positions and hit tests, highlights, and the crafting result slot.
use super::*;

/// The viewport slot geometry is measured in while there is no renderer (`--headless`).
/// Any size gives the same slot ids; 854x480 is the game's small test window, wide enough
/// for the recipe book to stay beside the menu rather than cover it.
const SLOT_VIEWPORT: [u32; 2] = [854, 480];

#[cfg(test)]
thread_local! { pub(in crate::game) static SLOT_POSITIONS: std::cell::Cell<u32> = const { std::cell::Cell::new(0) }; }

impl Game<'_> {
    pub(super) fn draw_item(&self, batch: &mut HudBatch, stack: &ItemStack, x: f32, y: f32) {
        // `GuiGraphicsExtractor.item`: the resolved item model (tints, foil and
        // special renderers included), then the decorations.
        self.draw_item_icon(batch, stack, x, y, -1, false);
        self.draw_item_decorations(batch, stack, x, y, None);
    }
    /// `GuiGraphicsExtractor.fakeItem`: the icon alone, no stock count, damage bar or cooldown.
    pub(super) fn draw_fake_item(&self, batch: &mut HudBatch, stack: &ItemStack, x: f32, y: f32) {
        self.draw_item_icon(batch, stack, x, y, -1, false);
        self.native_item_decorations(stack, x, y, batch);
    }
    /// The icon of `stack` at (x, y): the resolved item model, unless an `item_icon_draw`
    /// listener cancels it and draws its own. `slot` is the container screen slot the icon
    /// is drawn for, `-1` for none; `carried` marks the stack on the cursor.
    pub(in crate::game) fn draw_item_icon(
        &self,
        batch: &mut HudBatch,
        stack: &ItemStack,
        x: f32,
        y: f32,
        slot: i32,
        carried: bool,
    ) {
        let mut canceled = false;
        if mod_api::__private::listened(mod_api::HookId::ItemIconDraw) {
            self.native_item_icon_draw(stack, [x, y], slot, carried, batch, &mut canceled);
        }
        if !canceled {
            self.draw_item_model(batch, stack, x, y);
        }
    }
    /// `extractSlot` of slot `slot` holding `stack` at (x, y): during a quick
    /// craft drag a dragged slot shows what it would hold over a white
    /// highlight (its count yellow when the slot caps it). The mod screen's
    /// empty-slot icon shows only when nothing displays in the slot and the
    /// slot itself is empty: a preview of zero items still shows it.
    pub(super) fn draw_slot_item(
        &self,
        batch: &mut HudBatch,
        drag: Option<&DragView>,
        slot: usize,
        stack: &Option<ItemStack>,
        x: f32,
        y: f32,
    ) {
        let carried;
        let (shown, capped) = match drag.and_then(|d| d.slots.get(&slot)) {
            Some((0, _)) => (None, false),
            Some((count, capped)) => {
                batch.fill(&self.gui.atlas, x, y, 16.0, 16.0, rgba(255, 255, 255, 128));
                carried = self
                    .carried
                    .clone()
                    .map(|c| ItemStack { count: *count, ..c });
                (carried.as_ref(), *capped)
            }
            None => (stack.as_ref(), false),
        };
        if let Some(stack) = shown {
            self.draw_item_icon(batch, stack, x, y, i32::try_from(slot).unwrap_or(-1), false);
            let text = capped.then(|| format!("\u{a7}e{}", stack.count));
            self.draw_item_decorations(batch, stack, x, y, text);
        } else if stack.is_none()
            && let Some(icon) = self.native_screen_slot_icon(slot)
        {
            batch.sprite_scaled(&self.gui.atlas, icon, x, y, 16.0, 16.0, u32::MAX);
        }
    }
    /// `extractCarriedItem`: the carried stack at the cursor, showing what a
    /// quick craft drag over several slots leaves in hand.
    pub(super) fn draw_carried(&mut self, batch: &mut HudBatch) {
        let Some(mut stack) = self.carried.clone() else {
            return;
        };
        if let Some(DragView { left, .. }) = self.drag_view() {
            if left == 0 {
                return;
            }
            stack.count = left;
        }
        let (x, y) = (self.cursor.pixel().0 - 8.0, self.cursor.pixel().1 - 8.0);
        self.draw_item_icon(batch, &stack, x, y, -1, true);
        self.draw_item_decorations(batch, &stack, x, y, None);
    }
    /// The quick craft drag in progress, as the menu engine previews it. A drag over a single slot
    /// shows nothing (`updateQuickCrafting`).
    pub(super) fn drag_view(&mut self) -> Option<DragView> {
        let (ty, slots) = self.inv_drag.clone()?;
        let mut view = None;
        self.menu_session(|menu, env, to_menu| {
            let menu_slots: Option<Vec<usize>> = slots.iter().map(|&g| to_menu(g)).collect();
            let (shown, left) = menu.quick_craft_preview(env, ty, &menu_slots?)?;
            let shown = slots.iter().zip(shown);
            view = Some(DragView {
                slots: shown.filter_map(|(&g, s)| Some((g, s?))).collect(),
                left,
            });
            Some(false)
        });
        view
    }
    /// Whether a quick craft drag takes `slot`
    /// (`shouldAddSlotToQuickCraft`); screens the menu engine doesn't
    /// model take every slot.
    pub(super) fn quick_craft_accepts(&mut self, slot: usize, ty: i32, dragged: usize) -> bool {
        let mut accepts = true;
        self.menu_session(|menu, env, to_menu| {
            accepts = to_menu(slot).is_some_and(|s| menu.quick_craft_accepts(env, s, ty, dragged));
            Some(false)
        });
        accepts
    }
    /// `GuiGraphicsExtractor.itemDecorations`: the count (or `count_text`)
    /// and damage bar.
    pub(super) fn draw_item_decorations(
        &self,
        batch: &mut HudBatch,
        stack: &ItemStack,
        x: f32,
        y: f32,
        count_text: Option<String>,
    ) {
        self.paint_item_decorations(batch, stack, x, y, count_text);
        self.native_item_decorations(stack, x, y, batch);
    }

    /// The stock decorations, shared by normal item draws and standalone redraws.
    pub(super) fn paint_item_decorations(
        &self,
        batch: &mut HudBatch,
        stack: &ItemStack,
        x: f32,
        y: f32,
        count_text: Option<String>,
    ) {
        // GuiGraphicsExtractor.itemDecorations, laid out at the origin and
        // moved to (x, y): the damage bar, the cooldown shade and the count.
        let info = self.items().get(&stack.item);
        // ItemStack.isBarVisible: isDamaged, which an unbreakable stack never is.
        let max_damage = if horizon_client::stations::is_damageable(self.items(), stack) {
            stack.max_damage(info)
        } else {
            0
        };
        let cooldown =
            horizon_client::cooldowns::group(stack, info.and_then(|i| i.use_cooldown.as_ref()));
        let partial = self.clock.fraction() as f32;
        // BundleItem overrides the bar with its fullness.
        let mut bar = if info.is_some_and(|item| item.bundle) {
            horizon_client::bundle::Contents::of(self.items(), stack)
                .and_then(|contents| contents.bar())
        } else {
            hud_overlays::damage_bar(stack.effective_damage(info), max_damage)
        };
        // Client-only: a mod may replace or hide the bar vanilla just chose.
        self.native_item_bar(stack, &mut bar);
        // Client-only: a mod may change, recolour or hide the count vanilla is about to draw.
        let (count_text, count_color) = self.item_count_text(stack, count_text);
        let decorations = hud_overlays::ItemDecorations {
            count: stack.count,
            count_text,
            count_color,
            shrink_wide_count: self
                .remote
                .as_ref()
                .is_none_or(|r| horizon_client::net::horizon_server_brand(&r.brand)),
            bar,
            cooldown: self.cooldowns.percent(&cooldown, partial),
        };
        self.item_decoration_scratch.borrow_mut().paint(
            batch,
            &self.gui.atlas,
            [x, y],
            decorations,
        );
    }
    /// The open container screen's player-inventory origin (`getXOrigin`/
    /// `getYOrigin`): the build's, or the frame's own arithmetic with no
    /// build yet.
    pub(super) fn inventory_origin(&self, batch: &HudBatch) -> (f32, f32) {
        match self.built_container(batch) {
            Some(layout) => layout.origin,
            None => self.inventory_origin_unbuilt(batch),
        }
    }
    /// The framebuffer slot clicks are measured in: the renderer's, or a fixed viewport
    /// when there is none (`--headless`), so a click by slot id works without a frame.
    pub(crate) fn slot_viewport(&self) -> [u32; 2] {
        self.renderer
            .as_ref()
            .map_or(SLOT_VIEWPORT, |r| [r.config.width, r.config.height])
    }
    /// `inventory_origin` from the game's state alone: the container build's
    /// own arithmetic, and the fallback when no build holds this size. The
    /// open book moves the window right, the room the mods ask beside it
    /// (`screen_room`) left.
    pub(super) fn inventory_origin_unbuilt(&self, batch: &HudBatch) -> (f32, f32) {
        if self.screen == Screen::Creative {
            return Self::creative_origin(batch);
        }
        let width = self.native_screen_width().unwrap_or(176.0);
        let (x, y) = batch.centered_origin(width, self.screen_height());
        let x = x + self.recipe_book_shift(batch.width) - self.screen_room_shift(batch);
        (x, y)
    }
    /// InventoryMenu / CraftingMenu slot layouts, where a mod moved a slot
    /// (`set_screen_slot`) there.
    pub(super) fn slot_position(&self, i: usize) -> (f32, f32) {
        #[cfg(test)]
        SLOT_POSITIONS.with(|count| count.set(count.get() + 1));
        if let Some(Some(moved)) = self.moved_slot(i) {
            return moved;
        }
        if self.creative_inventory_open()
            && let Some(position) = Creative::inventory_slot_position(i)
        {
            return position;
        }
        if self.creative_tab_open()
            && let Some(position) = Creative::tab_slot_position(i)
        {
            return position;
        }
        if let Some(p) = self
            .station_slot_position(i)
            .or_else(|| {
                Self::stock_machine_slot(self.machine_slot_position(i), self.native_screen_shown())
            })
            .or_else(|| self.crafter_slot_position(i))
            .or_else(|| self.mount_slot_position(i))
        {
            return p;
        }
        if let Some(slot) = self.inventory_extra_slot(i) {
            return (f32::from(slot.x), f32::from(slot.y));
        }
        let table = self.craft_size == 3;
        // ContainerScreen (3 rows) shifts the player inventory down by one pixel.
        // ChestMenu: the inventory sits `18 * (rows - 3) + 1` lower than the
        // 3-row layout of the other menus.
        let shift = match (self.chest_rows(), self.native_screen_inventory_y()) {
            (_, Some(y)) => y - 84.0,
            (Some(rows), None) => 1.0 + (rows as f32 - 3.0) * 18.0,
            (None, None) => 0.0,
        };
        let inventory_x = self.native_screen_inventory_x().unwrap_or(8.0);
        match i {
            0..9 => (inventory_x + i as f32 * 18.0, 142.0 + shift),
            9..36 => (
                inventory_x + ((i - 9) % 9) as f32 * 18.0,
                84.0 + shift + ((i - 9) / 9) as f32 * 18.0,
            ),
            560..564 => {
                let (x, y) = self.native_screen_armor().unwrap_or((8.0, 8.0));
                (x, y + (i - 560) as f32 * 18.0)
            }
            // InventoryMenu: the shield slot.
            564 => self.native_screen_offhand().unwrap_or((77.0, 62.0)),
            300..560 if let Some(p) = self.native_screen_slot(i - 300) => p,
            300..560 => match self.container_kind() {
                Some(BlockEntity::Furnace(_)) => {
                    [(56.0, 17.0), (56.0, 53.0), (116.0, 35.0)][(i - 300).min(2)]
                }
                _ => (
                    8.0 + ((i - 300) % 9) as f32 * 18.0,
                    18.0 + ((i - 300) / 9) as f32 * 18.0,
                ),
            },
            200 => {
                if table {
                    (124.0, 35.0)
                } else {
                    (154.0, 28.0)
                }
            }
            _ => {
                let g = i - 100;
                let (r, c) = (g / self.craft_size, g % self.craft_size);
                if table {
                    (30.0 + c as f32 * 18.0, 17.0 + r as f32 * 18.0)
                } else {
                    (98.0 + c as f32 * 18.0, 18.0 + r as f32 * 18.0)
                }
            }
        }
    }
    /// The stock hopper/dispenser slot layout, unless a mod screen is shown for
    /// that menu: a mod screen places its own container slots
    /// (`native_screen_slot`) and the player's inventory (`native_screen_inventory_y`),
    /// and this layout answers first in `slot_position`, which kept a mod's screen
    /// on a hopper or a dispenser on the stock grid (#5141). The rest of those
    /// menus is already the mod's: `draw_native_screen` owns the background and
    /// `screen_height` its height.
    pub(super) fn stock_machine_slot(
        stock: Option<(f32, f32)>,
        mod_screen_shown: bool,
    ) -> Option<(f32, f32)> {
        if mod_screen_shown { None } else { stock }
    }

    /// The slot under the cursor (`AbstractContainerScreen.getHoveredSlot`),
    /// from the build's slot boxes rather than a fresh grid, so the hit test
    /// is the one the frame draws with. None while the recipe book covers the
    /// menu in a narrow window (`AbstractRecipeBookScreen.isHovering`).
    pub(super) fn slot_at(&self, batch: &HudBatch, x: f32, y: f32) -> Option<usize> {
        if self.book_covers_menu(batch.width) {
            return None;
        }
        match self.built_container(batch) {
            Some(layout) => {
                let hit =
                    |r: &[f32; 4]| x >= r[0] && x < r[0] + r[2] && y >= r[1] && y < r[1] + r[3];
                // Extras draw last, so the last overlapping extra gets the click.
                layout
                    .slots
                    .iter()
                    .rev()
                    .find(|(slot, r)| {
                        self.shows_inventory_extra_slots()
                            && Self::is_inventory_extra_slot(*slot)
                            && hit(r)
                    })
                    .or_else(|| {
                        layout
                            .slots
                            .iter()
                            .find(|(slot, r)| !Self::is_inventory_extra_slot(*slot) && hit(r))
                    })
                    .map(|&(slot, _)| slot)
            }
            None => self.slot_at_unbuilt(batch, x, y),
        }
    }
    /// `slot_at` from the game's state alone, without a build.
    fn slot_at_unbuilt(&self, batch: &HudBatch, x: f32, y: f32) -> Option<usize> {
        let (ox, oy) = self.inventory_origin_unbuilt(batch);
        let slots = self.slots();
        let hit = |i: usize| {
            let (sx, sy) = self.slot_position(i);
            x >= ox + sx - 1.0 && x < ox + sx + 17.0 && y >= oy + sy - 1.0 && y < oy + sy + 17.0
        };
        slots
            .iter()
            .rev()
            .copied()
            .find(|&i| {
                self.shows_inventory_extra_slots() && Self::is_inventory_extra_slot(i) && hit(i)
            })
            .or_else(|| slots.into_iter().find(|&i| hit(i)))
    }
    /// `AbstractContainerScreen.extractSlotHighlightBack` and
    /// `AbstractContainerScreen.extractSlotHighlightFront`: the 24 x 24
    /// `container/slot_highlight_back` sprite behind the slot at `x`, `y` (its
    /// 16 x 16 item box), the `_front` one over its item.
    /// `slot` is the menu and index mods are told (`slot_highlight_draw`); None for a
    /// highlight that is no slot's.
    pub(super) fn draw_slot_highlight(
        &self,
        batch: &mut HudBatch,
        front: bool,
        x: f32,
        y: f32,
        slot: Option<(&str, i32)>,
    ) {
        if let Some((menu, index)) = slot {
            let (left, top) = (x as i32, y as i32);
            let bounds = [left, top, left + 16, top + 16];
            let mut canceled = false;
            self.native_slot_highlight_draw(menu, index, bounds, front, batch, &mut canceled);
            if canceled {
                return;
            }
        }
        let sprite = if front {
            "gui/sprites/container/slot_highlight_front"
        } else {
            "gui/sprites/container/slot_highlight_back"
        };
        horizon_client::ui::blit_sprite(
            batch,
            &self.gui.atlas,
            sprite,
            x - 4.0,
            y - 4.0,
            24.0,
            24.0,
            u32::MAX,
        );
    }
    /// The open menu's type and `slot`'s index in it, as `slot_highlight_draw` tells them.
    pub(super) fn highlighted_slot(&self, slot: usize) -> (&str, i32) {
        let menu = self
            .remote
            .as_ref()
            .and_then(|r| r.menu.as_ref())
            .map_or("inventory", |entry| entry.1.as_str());
        let index = Self::menu_slot_index(menu, slot).map_or(-1, |index| index as i32);
        (menu, index)
    }
    /// The highlight of the slot under the cursor, for the screens whose
    /// slots all sit in `slot_at`'s grid. `Slot.isHighlightable` is false
    /// for the crafter's result (`NonInteractiveResultSlot`).
    pub(super) fn draw_hovered_slot_highlight(
        &self,
        batch: &mut HudBatch,
        front: bool,
        ox: f32,
        oy: f32,
    ) {
        let Some(slot) = self.slot_at(batch, self.cursor.pixel().0, self.cursor.pixel().1) else {
            return;
        };
        if slot == 309 && matches!(self.container_kind(), Some(BlockEntity::Crafter(_))) {
            return;
        }
        let (sx, sy) = self.slot_position(slot);
        let id = Some(self.highlighted_slot(slot));
        self.draw_slot_highlight(batch, front, ox + sx, oy + sy, id);
    }
    pub(super) fn slot_mut(&mut self, i: usize) -> &mut Option<ItemStack> {
        if i >= mount_menu::SADDLE {
            return self.mount_slot_mut(i);
        }
        if i >= stations::INPUT {
            return self.station_slot_mut(i);
        }
        if (560..564).contains(&i) {
            return &mut self.armor[i - 560];
        }
        if i == 564 {
            return &mut self.offhand;
        }
        if i >= 300 {
            return self.container_slot_mut(i - 300);
        }
        if (100..109).contains(&i) {
            &mut self.craft_grid[i - 100]
        } else {
            &mut self.inventory[i]
        }
    }
    /// What a slot shows: the crafting result slots are computed.
    pub(super) fn slot_view(&self, i: usize) -> Option<ItemStack> {
        match i {
            200 => self.craft_result(),
            309 if matches!(self.container_kind(), Some(BlockEntity::Crafter(_))) => {
                self.crafter_result()
            }
            560..=563 => self.armor[i - 560].clone(),
            564 => self.offhand.clone(),
            i if self.inventory_extra_slot(i).is_some() => self
                .inventory_extra_slot(i)
                .and_then(|slot| slot.stack.clone()),
            i if i >= mount_menu::SADDLE => self.mount_slot(i).clone(),
            i if i >= stations::INPUT => self.station_slot(i).clone(),
            i if i >= 300 => self.container_slot(i - 300).clone(),
            100..=108 => self.craft_grid[i - 100].clone(),
            _ => self.inventory[i].clone(),
        }
    }
    pub(super) fn craft_result(&self) -> Option<ItemStack> {
        // A server's result slot is the server's (`CraftingMenu.slotChangedCraftingGrid`).
        if let Some(r) = &self.remote {
            return r.craft_result.clone();
        }
        self.craft_recipe().map(|(_, result)| result)
    }
    /// The recipe id and result of the crafting grid.
    /// `RecipeCraftingHolder.awardUsedRecipes`: a crafted recipe becomes known
    /// (special ones never do).
    pub(super) fn award_crafted(&mut self, crafts: &[(String, Vec<Option<ItemStack>>)]) {
        for (recipe, ingredients) in crafts {
            // The whole id: the advancements' `recipe_crafted` criteria name
            // `minecraft:x`, and the crafting copy names the recipe bare.
            let recipe = horizon_client::crafting::qualified(recipe);
            self.trigger_recipe_crafted("minecraft:recipe_crafted", &recipe, ingredients);
        }
        let recipes: Vec<String> = crafts
            .iter()
            .map(|(r, _)| horizon_client::crafting::qualified(r))
            .collect();
        self.award_recipes(&recipes);
    }
    pub(super) fn craft_recipe(&self) -> Option<(String, ItemStack)> {
        let n = self.craft_size;
        let grid: Vec<Option<ItemStack>> = (0..n * n).map(|i| self.craft_grid[i].clone()).collect();
        let scale = |id: i32| self.maps.data.get(id).map(|m| m.scale);
        self.recipes()
            .find_for(
                &self.loop_context,
                horizon_client::crafting::Crafter::player(self.menu_env().player),
                &grid,
                n,
                &scale,
            )
            .map(|(name, result)| (name.to_owned(), result))
    }
    pub(super) fn draw_inventory_slots(&mut self, batch: &mut HudBatch, ox: f32, oy: f32) {
        let drag = self.drag_view();
        // Container slots are focus targets where the pad could reach them
        // before: the inventory screen (containers included) and the
        // creative inventory tab. Station screens register in their own
        // draw loops.
        let focusable = self.screen == Screen::Inventory || self.creative_inventory_open();
        let hovered_extra = self
            .slot_at(batch, self.cursor.pixel().0, self.cursor.pixel().1)
            .filter(|&slot| self.inventory_extra_slot(slot).is_some());
        for i in self.slots() {
            let (sx, sy) = self.slot_position(i);
            if focusable {
                horizon_client::widgets::target_as(
                    [ox + sx, oy + sy, 16.0, 16.0],
                    horizon_client::widgets::Kind::Slot,
                );
            }
            if i == 564 && self.offhand.is_none() {
                batch.sprite(
                    &self.gui.atlas,
                    "gui/sprites/container/slot/shield",
                    ox + sx,
                    oy + sy,
                );
            }
            if (560..564).contains(&i) && self.armor[i - 560].is_none() {
                let icon = ["helmet", "chestplate", "leggings", "boots"][i - 560];
                batch.sprite(
                    &self.gui.atlas,
                    &format!("gui/sprites/container/slot/{icon}"),
                    ox + sx,
                    oy + sy,
                );
            }
            if self.inventory_extra_slot(i).is_some() {
                batch.sprite(
                    &self.gui.atlas,
                    "gui/sprites/container/slot",
                    ox + sx - 1.0,
                    oy + sy - 1.0,
                );
                if hovered_extra == Some(i) {
                    let id = Some(self.highlighted_slot(i));
                    self.draw_slot_highlight(batch, false, ox + sx, oy + sy, id);
                }
            }
            if let Some(extra) = self.inventory_extra_slot(i)
                && extra.stack.is_none()
                && let Some(sprite) = extra.empty_sprite.as_deref()
                && let Some(key) =
                    super::native_inventory_slots::resolve_gui_sprite(&self.gui.atlas, sprite)
            {
                batch.sprite_scaled(
                    &self.gui.atlas,
                    &key,
                    ox + sx,
                    oy + sy,
                    16.0,
                    16.0,
                    u32::MAX,
                );
            }
            let stack = self.slot_view(i);
            self.draw_slot_item(batch, drag.as_ref(), i, &stack, ox + sx, oy + sy);
        }
    }
    pub(super) fn draw_inventory(&mut self, batch: &mut HudBatch) {
        let cursor = self.cursor.pixel();
        screen_info::begin_container("container");
        if self.draw_station(batch) {
            self.narrate_slots(batch);
            return;
        }
        let (ox, oy) = self.inventory_origin(batch);
        {
            let atlas = &self.gui.atlas;
            self.render_transparent_background("inventory", batch);
            let part = |batch: &mut HudBatch,
                        name: &str,
                        sx: f32,
                        sy: f32,
                        w: f32,
                        h: f32,
                        dx: f32,
                        dy: f32| {
                if let Some(mut r) = atlas.sprites.get(name).copied() {
                    let (du, dv) = ((r.u1 - r.u0) / r.w as f32, (r.v1 - r.v0) / r.h as f32);
                    r.u0 += sx * du;
                    r.v0 += sy * dv;
                    r.u1 = r.u0 + w * du;
                    r.v1 = r.v0 + h * dv;
                    batch.rect_uv(dx, dy, w, h, r, u32::MAX);
                }
            };
            let grey = rgba(64, 64, 64, 255);
            match self
                .container
                .and_then(|k| self.world.block_entities.get(&k))
            {
                Some(_) if self.draw_native_screen(batch, ox, oy) => {}
                Some(BlockEntity::Chest(_)) if self.draw_machine_screen(batch, ox, oy) => {}
                Some(BlockEntity::Chest(_)) => self.draw_chest_screen(batch, ox, oy),
                Some(BlockEntity::Furnace(f)) => {
                    let (tex, key, fallback) = match f.kind {
                        horizon_client::containers::FurnaceKind::Furnace => {
                            ("gui/container/furnace", "container.furnace", "Furnace")
                        }
                        horizon_client::containers::FurnaceKind::BlastFurnace => (
                            "gui/container/blast_furnace",
                            "container.blast_furnace",
                            "Blast Furnace",
                        ),
                        horizon_client::containers::FurnaceKind::Smoker => {
                            ("gui/container/smoker", "container.smoker", "Smoker")
                        }
                    };
                    // `AbstractFurnaceScreen.extractBackground`: a standalone texture.
                    batch.texture_blit_baked(
                        atlas,
                        tex,
                        [ox, oy, 176.0, 166.0],
                        [0.0; 2],
                        [256.0; 2],
                    );
                    self.draw_screen_phase(
                        batch,
                        horizon_client::screen_draw::RenderPhase::Background,
                    );
                    // A server's furnace menu has the title it was given.
                    let title = self.remote_menu_title().unwrap_or_else(|| {
                        horizon_client::text::Text::literal(
                            self.container_title(self.translate_with_fallback(key, fallback)),
                        )
                        .resolve_legacy()
                    });
                    screen_info::name_container(|| title.plain());
                    let tw = atlas.font.width_text(&title);
                    batch.text_styled(
                        atlas,
                        &title,
                        ox + (176.0 - tw) / 2.0,
                        oy + 6.0,
                        grey,
                        false,
                    );
                    let inventory =
                        self.translate_with_fallback("container.inventory", "Inventory");
                    batch.text(atlas, &inventory, ox + 8.0, oy + 72.0, grey, false);
                    if f.lit_remaining > 0 {
                        // AbstractFurnaceScreen: flame height ceil(lit * 13) + 1.
                        let total = if f.lit_total == 0 { 200 } else { f.lit_total };
                        let h = ((f.lit_remaining as f32 / total as f32) * 13.0).ceil() + 1.0;
                        part(
                            batch,
                            "gui/sprites/container/furnace/lit_progress",
                            0.0,
                            14.0 - h,
                            14.0,
                            h,
                            ox + 56.0,
                            oy + 36.0 + 14.0 - h,
                        );
                    }
                    if f.cooking_timer > 0 && f.cooking_total > 0 {
                        let w = ((f.cooking_timer as f32 / f.cooking_total as f32) * 24.0).ceil();
                        part(
                            batch,
                            "gui/sprites/container/furnace/burn_progress",
                            0.0,
                            0.0,
                            w,
                            16.0,
                            ox + 79.0,
                            oy + 34.0,
                        );
                    }
                }
                Some(BlockEntity::Brewing(_)) => {}
                Some(BlockEntity::Crafter(_)) => self.draw_crafter_screen(batch, ox, oy),
                Some(
                    BlockEntity::Sign(_)
                    | BlockEntity::Jukebox(_)
                    | BlockEntity::Beacon(_)
                    | BlockEntity::Lectern(_)
                    | BlockEntity::Sculk(_)
                    | BlockEntity::Banner(_)
                    | BlockEntity::CopperGolemStatue(_)
                    | BlockEntity::CreakingHeart(_)
                    | BlockEntity::Spawner(_)
                    | BlockEntity::TrialSpawner(_)
                    | BlockEntity::Vault(_)
                    | BlockEntity::Beehive(_)
                    | BlockEntity::CommandBlock(_)
                    | BlockEntity::EndGateway(_)
                    | BlockEntity::Skull(_)
                    | BlockEntity::DaylightDetector
                    | BlockEntity::Bell
                    | BlockEntity::Conduit(_)
                    | BlockEntity::EndPortal
                    | BlockEntity::EnchantingTable
                    | BlockEntity::Campfire(_)
                    | BlockEntity::ChiseledBookshelf(_)
                    | BlockEntity::Brushable(_)
                    | BlockEntity::Shelf(_)
                    | BlockEntity::Mod(_)
                    | BlockEntity::PotentSulfur(_)
                    | BlockEntity::StructureBlock(_)
                    | BlockEntity::JigsawBlock(_)
                    | BlockEntity::TestBlock(_)
                    | BlockEntity::TestInstanceBlock(_),
                ) => self
                    .draw_screen_phase(batch, horizon_client::screen_draw::RenderPhase::Background),
                None if self.mount_active() => self.draw_mount_background(batch, ox, oy),
                None => {
                    let texture = if self.craft_size == 3 {
                        "gui/container/crafting_table"
                    } else {
                        "gui/container/inventory"
                    };
                    // `InventoryScreen.extractBackground` / `CraftingScreen.extractBackground`.
                    batch.texture_blit_baked(
                        atlas,
                        texture,
                        [ox, oy, 176.0, 166.0],
                        [0.0; 2],
                        [256.0; 2],
                    );
                    self.draw_screen_phase(
                        batch,
                        horizon_client::screen_draw::RenderPhase::Background,
                    );
                    let title = self.translate_with_fallback("container.crafting", "Crafting");
                    screen_info::name_container(|| title.clone());
                    let tx = if self.craft_size == 3 { 29.0 } else { 97.0 };
                    batch.text(atlas, &title, ox + tx, oy + 6.0, grey, false);
                    if self.craft_size == 3 {
                        let inventory =
                            self.translate_with_fallback("container.inventory", "Inventory");
                        batch.text(atlas, &inventory, ox + 8.0, oy + 72.0, grey, false);
                    }
                }
            }
        }
        if self.container.is_none() && self.craft_size != 3 && !self.mount_active() {
            self.draw_inventory_player(batch, ox, oy);
        }
        if !self
            .slot_at(batch, self.cursor.pixel().0, self.cursor.pixel().1)
            .is_some_and(|slot| self.inventory_extra_slot(slot).is_some())
        {
            self.draw_hovered_slot_highlight(batch, false, ox, oy);
        }
        self.draw_inventory_slots(batch, ox, oy);
        self.draw_hovered_slot_highlight(batch, true, ox, oy);
        let book_tip = self.draw_recipe_book(batch);
        let effect_tip = if self.container.is_none() && self.craft_size == 2 && !self.mount_active()
        {
            self.draw_inventory_effects(batch, (ox, oy), 176)
        } else {
            None
        };
        self.narrate_slots(batch);
        let browser_tip = self.draw_mod_browser(batch);
        self.draw_screen_phase(batch, horizon_client::screen_draw::RenderPhase::Foreground);
        match book_tip {
            Some((lines, Some(stack))) if !lines.is_empty() => {
                self.draw_item_tooltip(batch, &stack, lines, cursor, true);
            }
            Some((lines, _)) => self.draw_tooltip_lines(batch, &lines, cursor.0, cursor.1),
            None => {}
        }
        self.draw_carried(batch);
        self.draw_slot_tooltip(batch);
        self.draw_native_screen_tooltip(batch);
        if let Some(lines) = effect_tip {
            self.draw_tooltip_lines(batch, &lines, cursor.0, cursor.1);
        }
        if let Some(tooltip) = browser_tip {
            self.draw_mod_browser_tooltip(batch, tooltip);
        }
    }
}

impl Game<'_> {
    /// Slot ids: 0..36 player inventory, 100..109 crafting grid, 200 result.
    pub(super) fn container_kind(&self) -> Option<&BlockEntity> {
        self.container
            .and_then(|k| self.world.block_entities.get(&k))
    }
    /// How many slots `slots` lists, counted without building the list: the
    /// screen render hook asks once a frame and must not allocate.
    pub(super) fn slot_count(&self) -> usize {
        self.layout_slot_count()
            .saturating_sub(self.hidden_screen_slots())
    }
    /// How many slots `layout_slots` lists. Same branches in the same order,
    /// so the two stay in step.
    fn layout_slot_count(&self) -> usize {
        if self.creative_inventory_open() {
            return Creative::inventory_slots().count();
        }
        if self.creative_tab_open() {
            return Creative::tab_slots().count();
        }
        if let Some(n) = self
            .station_slot_count()
            .or_else(|| self.mount_slot_count())
        {
            return n;
        }
        let inventory = 36;
        if let Some(shown) = self.native_screen_slot_count() {
            return inventory + shown;
        }
        let container = match self.container_kind() {
            Some(BlockEntity::Chest(_)) => self.open_container_size(),
            Some(BlockEntity::Furnace(_)) => 3,
            Some(BlockEntity::Brewing(_)) => 5,
            Some(BlockEntity::Crafter(_)) => 10,
            Some(
                BlockEntity::Sign(_)
                | BlockEntity::Jukebox(_)
                | BlockEntity::Beacon(_)
                | BlockEntity::Lectern(_)
                | BlockEntity::Sculk(_)
                | BlockEntity::Banner(_)
                | BlockEntity::CopperGolemStatue(_)
                | BlockEntity::CreakingHeart(_)
                | BlockEntity::Spawner(_)
                | BlockEntity::TrialSpawner(_)
                | BlockEntity::Vault(_)
                | BlockEntity::Beehive(_)
                | BlockEntity::CommandBlock(_)
                | BlockEntity::EndGateway(_)
                | BlockEntity::Skull(_)
                | BlockEntity::DaylightDetector
                | BlockEntity::Bell
                | BlockEntity::Conduit(_)
                | BlockEntity::EndPortal
                | BlockEntity::EnchantingTable
                | BlockEntity::Campfire(_)
                | BlockEntity::ChiseledBookshelf(_)
                | BlockEntity::Brushable(_)
                | BlockEntity::Shelf(_)
                | BlockEntity::Mod(_)
                | BlockEntity::PotentSulfur(_)
                | BlockEntity::StructureBlock(_)
                | BlockEntity::JigsawBlock(_)
                | BlockEntity::TestBlock(_)
                | BlockEntity::TestInstanceBlock(_),
            ) => 0,
            None => {
                self.craft_size * self.craft_size
                    + 1
                    + if self.craft_size == 2 { 5 } else { 0 }
                    + self.inventory_extra_slot_count()
            }
        };
        inventory + container
    }
    /// 300.. are the open container's slots; one a mod hid
    /// (`set_screen_slot`) is not listed.
    pub(super) fn slots(&self) -> Vec<usize> {
        let mut slots = self.layout_slots();
        if self.hidden_screen_slots() > 0 {
            slots.retain(|&slot| !self.screen_slot_hidden(slot));
        }
        slots
    }
    /// The slots the open screen's own layout shows.
    fn layout_slots(&self) -> Vec<usize> {
        if self.creative_inventory_open() {
            return Creative::inventory_slots().collect();
        }
        if self.creative_tab_open() {
            return Creative::tab_slots().collect();
        }
        if let Some(v) = self.station_slots().or_else(|| self.mount_slots()) {
            return v;
        }
        let mut v: Vec<usize> = (0..36).collect();
        if let Some(shown) = self.native_screen_slots() {
            v.extend(shown);
            return v;
        }
        match self.container_kind() {
            Some(BlockEntity::Chest(_)) => {
                v.extend((0..self.open_container_size()).map(|i| 300 + i))
            }
            Some(BlockEntity::Furnace(_)) => v.extend(300..303),
            Some(BlockEntity::Brewing(_)) => v.extend(300..305),
            Some(BlockEntity::Crafter(_)) => v.extend(300..310),
            Some(
                BlockEntity::Sign(_)
                | BlockEntity::Jukebox(_)
                | BlockEntity::Beacon(_)
                | BlockEntity::Lectern(_)
                | BlockEntity::Sculk(_)
                | BlockEntity::Banner(_)
                | BlockEntity::CopperGolemStatue(_)
                | BlockEntity::CreakingHeart(_)
                | BlockEntity::Spawner(_)
                | BlockEntity::TrialSpawner(_)
                | BlockEntity::Vault(_)
                | BlockEntity::Beehive(_)
                | BlockEntity::CommandBlock(_)
                | BlockEntity::EndGateway(_)
                | BlockEntity::Skull(_)
                | BlockEntity::DaylightDetector
                | BlockEntity::Bell
                | BlockEntity::Conduit(_)
                | BlockEntity::EndPortal
                | BlockEntity::EnchantingTable
                | BlockEntity::Campfire(_)
                | BlockEntity::ChiseledBookshelf(_)
                | BlockEntity::Brushable(_)
                | BlockEntity::Shelf(_)
                | BlockEntity::Mod(_)
                | BlockEntity::PotentSulfur(_)
                | BlockEntity::StructureBlock(_)
                | BlockEntity::JigsawBlock(_)
                | BlockEntity::TestBlock(_)
                | BlockEntity::TestInstanceBlock(_),
            ) => {}
            None => {
                v.extend((0..self.craft_size * self.craft_size).map(|i| 100 + i));
                v.push(200);
                if self.craft_size == 2 {
                    v.extend(560..565);
                }
                let extra = self.inventory_extra_slot_count();
                if extra > 0 {
                    let base = super::native_inventory_slots::INVENTORY_EXTRA_SLOT_BASE;
                    v.extend(base..base + extra);
                }
            }
        }
        v
    }
}
