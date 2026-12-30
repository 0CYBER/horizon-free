//! Workstation menus in the game: enchanting table, anvil, grindstone,
//! smithing table, stonecutter and the brewing stand screen. Layouts, sprites,
//! colours and sounds follow the vanilla screens (`EnchantmentScreen`,
//! `AnvilScreen`, `GrindstoneScreen`, `SmithingScreen`, `StonecutterScreen`,
//! `BrewingStandScreen`); item rules live in `horizon_client::stations`.

#[path = "stations/anvil.rs"]
mod anvil;
#[path = "stations/draw.rs"]
mod draw;
#[path = "stations/tooltip.rs"]
mod tooltip;
use super::smithing_icons::smithing_slot_icons;
pub(super) use tooltip::HoveredTooltip;

thread_local! {
    #[cfg(test)]
    static TOOLTIP_BUILDS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    /// Nesting depth of tooltip mod callbacks on this thread; re-entrant `ItemResource::tooltip`
    /// queries fall back to base lines while non-zero.
    static IN_TOOLTIP_CALLBACK: std::cell::Cell<u32> = const { std::cell::Cell::new(0) };
}

struct TooltipCallbackGuard;
impl TooltipCallbackGuard {
    fn enter() -> Self {
        IN_TOOLTIP_CALLBACK.with(|depth| depth.set(depth.get() + 1));
        Self
    }
}
impl Drop for TooltipCallbackGuard {
    fn drop(&mut self) {
        IN_TOOLTIP_CALLBACK.with(|depth| depth.set(depth.get() - 1));
    }
}

/// Invalid measurements must not reach tooltip positioning or reserve empty space.
fn tooltip_component_size(size: Option<[f32; 2]>) -> Option<[f32; 2]> {
    size.filter(|size| size.iter().all(|v| v.is_finite() && *v > 0.0))
}

fn tooltip_position(
    (x, y): (f32, f32),
    (width, height): (f32, f32),
    (w, h): (f32, f32),
) -> (f32, f32) {
    let mut x = (x + 12.0).round();
    let mut y = (y - 12.0).round();
    if x + w > width - 4.0 {
        x = (x - 28.0 - w).max(4.0);
    }
    if x + w > width - 4.0 {
        x = (width - w - 4.0).max(4.0);
    }
    if y + h + 3.0 > height {
        y = height - h - 3.0;
    }
    y = y.max(4.0);
    (x.round(), y.round())
}

use super::api_values::{TryIntoApi, TryIntoEngine};
use super::{Game, Screen};
use horizon_client::{
    block_entity_item, brewing,
    containers::BlockEntity,
    enchant::Enchantments,
    hud::{HudBatch, rgba},
    items::ItemStack,
    random_source,
    stations::{self, AnvilResult, EnchantOffers},
    text::Text,
};
use horizon_core::identifier::Identifier;
use horizon_core::random::{LegacyRandom, RandomSource};
use mod_api::{TooltipElement, TooltipImage};

/// The book above the enchanting table's offers: `EnchantmentScreen`'s
/// `time`, `flip`, `oFlip`, `flipT`, `flipA`, `open`, `oOpen` and `last`.
pub(super) struct EnchantBook {
    time: i32,
    flip: f32,
    o_flip: f32,
    flip_t: f32,
    flip_a: f32,
    open: f32,
    o_open: f32,
    last: Option<ItemStack>,
    random: LegacyRandom,
}
impl EnchantBook {
    fn new(random: LegacyRandom) -> Self {
        Self {
            time: 0,
            flip: 0.0,
            o_flip: 0.0,
            flip_t: 0.0,
            flip_a: 0.0,
            open: 0.0,
            o_open: 0.0,
            last: None,
            random,
        }
    }
    /// `EnchantmentScreen.tickBook`: a new item in the enchanting slot picks a
    /// new page to turn to; the book opens while any offer has a cost.
    pub(super) fn tick(&mut self, input: Option<&ItemStack>, costs: [i32; 3]) {
        if input != self.last.as_ref() {
            self.last = input.cloned();
            loop {
                let a = self.random.next_int_bound(4).unwrap_or(0);
                let b = self.random.next_int_bound(4).unwrap_or(0);
                self.flip_t += (a - b) as f32;
                if !(self.flip <= self.flip_t + 1.0 && self.flip >= self.flip_t - 1.0) {
                    break;
                }
            }
        }
        self.time += 1;
        self.o_flip = self.flip;
        self.o_open = self.open;
        let open = costs.iter().any(|&c| c != 0);
        self.open = (self.open + if open { 0.2 } else { -0.2 }).clamp(0.0, 1.0);
        let diff = ((self.flip_t - self.flip) * 0.4).clamp(-0.2, 0.2);
        self.flip_a += (diff - self.flip_a) * 0.9;
        self.flip += self.flip_a;
    }
    /// `EnchantmentScreen.extractBook`'s `open` and `flip` at the partial tick.
    pub(super) fn at(&self, partial: f32) -> (f32, f32) {
        (
            self.o_open + (self.open - self.o_open) * partial,
            self.o_flip + (self.flip - self.o_flip) * partial,
        )
    }
}

/// Slot ids of the open station: inputs from 600, the result at 650.
pub(super) const INPUT: usize = 600;
pub(super) const RESULT: usize = 650;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Kind {
    Enchanting,
    Anvil,
    Grindstone,
    Smithing,
    Stonecutter,
    /// Villager trading (game/items/trading.rs).
    Merchant,
    /// The beacon menu (game/blocks/beacon.rs).
    Beacon,
    /// The cartography table (game/blocks/cartography.rs).
    Cartography,
    /// The loom (game/blocks/loom.rs).
    Loom,
}
impl Kind {
    pub(super) fn from_block(name: &str) -> Option<Self> {
        Some(match name {
            "minecraft:enchanting_table" => Self::Enchanting,
            "minecraft:anvil" | "minecraft:chipped_anvil" | "minecraft:damaged_anvil" => {
                Self::Anvil
            }
            "minecraft:grindstone" => Self::Grindstone,
            "minecraft:smithing_table" => Self::Smithing,
            "minecraft:stonecutter" => Self::Stonecutter,
            "minecraft:beacon" => Self::Beacon,
            "minecraft:cartography_table" => Self::Cartography,
            "minecraft:loom" => Self::Loom,
            _ => return None,
        })
    }
    pub(super) fn inputs(self) -> usize {
        match self {
            Self::Smithing | Self::Loom => 3,
            Self::Stonecutter | Self::Beacon => 1,
            _ => 2,
        }
    }
    fn texture(self) -> &'static str {
        match self {
            Self::Enchanting => "gui/container/enchanting_table",
            Self::Anvil => "gui/container/anvil",
            Self::Grindstone => "gui/container/grindstone",
            Self::Smithing => "gui/container/smithing",
            Self::Stonecutter => "gui/container/stonecutter",
            Self::Merchant => "gui/container/villager",
            Self::Beacon => "gui/container/beacon",
            Self::Cartography => "gui/container/cartography_table",
            Self::Loom => "gui/container/loom",
        }
    }
    pub(super) fn title_key(self) -> &'static str {
        match self {
            Self::Enchanting => "container.enchant",
            Self::Anvil => "container.repair",
            Self::Grindstone => "container.grindstone_title",
            Self::Smithing => "container.upgrade",
            Self::Stonecutter => "container.stonecutter",
            Self::Merchant => "merchant.trades",
            Self::Beacon => "container.beacon",
            Self::Cartography => "container.cartography_table",
            Self::Loom => "container.loom",
        }
    }
    /// (titleLabelX, titleLabelY).
    fn title_pos(self) -> (f32, f32) {
        match self {
            Self::Anvil => (60.0, 6.0),
            Self::Smithing => (44.0, 15.0),
            Self::Stonecutter => (8.0, 5.0),
            Self::Cartography | Self::Loom => (8.0, 4.0),
            _ => (8.0, 6.0),
        }
    }
    fn input_pos(self, i: usize) -> (f32, f32) {
        let table: &[(f32, f32)] = match self {
            Self::Enchanting => &[(15.0, 47.0), (35.0, 47.0)],
            Self::Anvil => &[(27.0, 47.0), (76.0, 47.0)],
            Self::Grindstone => &[(49.0, 19.0), (49.0, 40.0)],
            Self::Smithing => &[(8.0, 48.0), (26.0, 48.0), (44.0, 48.0)],
            Self::Stonecutter => &[(20.0, 33.0)],
            Self::Merchant => &[(86.0, 37.0), (112.0, 37.0)],
            Self::Beacon => &[(109.0, 110.0)],
            Self::Cartography => &[(15.0, 15.0), (15.0, 52.0)],
            Self::Loom => &[(13.0, 26.0), (33.0, 26.0), (23.0, 45.0)],
        };
        table[i.min(table.len() - 1)]
    }
    /// Whether the menu has a result slot after its inputs.
    pub(super) fn has_result(self) -> bool {
        self.result_pos().is_some()
    }
    fn result_pos(self) -> Option<(f32, f32)> {
        match self {
            Self::Enchanting => None,
            Self::Anvil => Some((134.0, 47.0)),
            Self::Grindstone => Some((129.0, 34.0)),
            Self::Smithing => Some((98.0, 48.0)),
            Self::Stonecutter => Some((143.0, 33.0)),
            Self::Merchant => Some((170.0, 37.0)),
            Self::Beacon => None,
            Self::Cartography => Some((145.0, 39.0)),
            Self::Loom => Some((143.0, 57.0)),
        }
    }
}

/// `CyclingSlotBackground`: the icons an empty slot cycles through, one every
/// 30 ticks, the next fading in over 4 (`CyclingSlotBackground.tick` in
/// `advance`, `CyclingSlotBackground.extractRenderState` in `shown`).
#[derive(Default)]
struct CyclingSlot {
    icons: Vec<&'static str>,
    tick: u32,
    index: usize,
    /// The client tick it was last advanced to.
    at: Option<u64>,
}
impl CyclingSlot {
    const CHANGE_TICKS: u32 = 30;
    const FADE_TICKS: f32 = 4.0;
    /// `CyclingSlotBackground.tick(newIcons)` for each client tick since the last call.
    fn advance(&mut self, now: u64, icons: &[&'static str]) {
        let ticks = self.at.map_or(0, |at| now.saturating_sub(at).min(600));
        self.at = Some(now);
        if self.icons != icons {
            self.icons = icons.to_vec();
            self.index = 0;
        }
        for _ in 0..ticks {
            if !self.icons.is_empty() {
                self.tick += 1;
                if self.tick.is_multiple_of(Self::CHANGE_TICKS) {
                    self.index = (self.index + 1) % self.icons.len();
                }
            }
        }
    }
    /// What `CyclingSlotBackground.extractRenderState` draws for an empty slot: the icon before
    /// this one fading out while this one fades in, with their alphas. `delta_ticks` is
    /// vanilla's `a` (`getIconTransitionTransparency`: `tick % 30 + a`).
    fn shown(&self, delta_ticks: f32) -> Vec<(&'static str, f32)> {
        if self.icons.is_empty() {
            return Vec::new();
        }
        let fading = self.icons.len() > 1 && self.tick >= Self::CHANGE_TICKS;
        let alpha = if fading {
            (((self.tick % Self::CHANGE_TICKS) as f32 + delta_ticks).min(Self::FADE_TICKS))
                / Self::FADE_TICKS
        } else {
            1.0
        };
        let mut shown = Vec::new();
        if alpha < 1.0 {
            let previous = (self.index + self.icons.len() - 1) % self.icons.len();
            shown.push((self.icons[previous], 1.0 - alpha));
        }
        shown.push((self.icons[self.index], alpha));
        shown
    }
}
/// `SmithingScreen`'s `EMPTY_SLOT_SMITHING_TEMPLATES`.
const EMPTY_TEMPLATE_ICONS: [&str; 2] = [
    "smithing_template_armor_trim",
    "smithing_template_netherite_upgrade",
];

pub(super) struct Station {
    pub(super) kind: Kind,
    pub(super) pos: [i32; 3],
    pub(super) inputs: Vec<Option<ItemStack>>,
    pub(super) result: Option<ItemStack>,
    pub(super) offers: EnchantOffers,
    bookcases: i32,
    pub(super) anvil: AnvilResult,
    /// Anvil rename box text (`AnvilMenu.itemName`).
    pub(super) name: String,
    /// The box itself (`AnvilScreen`'s `EditBox` of 50, unbordered).
    pub(super) rename: horizon_client::ui::EditBox,
    /// Stonecutter: the menu's recipe list (horizon_client::menu), its
    /// `selectedRecipeIndex` and the screen's first shown index.
    pub(super) stone: horizon_client::menu::Stonecutter,
    /// `SmithingMenu.hasRecipeError`, from the server's data slot 0.
    pub(super) smithing_error: bool,
    pub(super) selected: Option<usize>,
    start: usize,
    /// Stonecutter: the screen's `scrollOffs` (0 to 1) and `scrolling`, the
    /// scroller held by the mouse.
    scroll: f32,
    scrolling: bool,
    /// Anvil: the input the rename box was last filled from.
    anvil_last: Option<ItemStack>,
    /// Anvil on a server: the name last sent (the client menu's `itemName`).
    pub(super) anvil_sent: Option<String>,
    /// Anvil on a server: the inputs and name the client's
    /// `AnvilUpdateEvent` was last asked about, and the result it left.
    anvil_answer: Option<(Vec<Option<ItemStack>>, String, AnvilResult)>,
    pub(super) last_sound: u64,
    /// Villager trading state.
    pub(super) merchant: Option<Box<super::trading::MerchantState>>,
    /// Beacon menu: the selected primary and secondary power (EFFECTS index).
    pub(super) beacon: [Option<usize>; 2],
    /// A server's beacon menu: the pyramid's levels (its data slot 0).
    pub(super) beacon_levels: Option<i32>,
    /// The loom's patterns, selection and scroller (game/blocks/loom.rs).
    pub(super) loom: super::loom::LoomState,
    /// The smithing table's three `CyclingSlotBackground`s: the template, base and additions slots.
    cycling: [CyclingSlot; 3],
    /// The enchanting table's book (`EnchantmentScreen`'s flip and open state).
    pub(super) book: EnchantBook,
}
impl Station {
    fn new(kind: Kind, pos: [i32; 3]) -> Self {
        Self {
            kind,
            pos,
            inputs: vec![None; kind.inputs()],
            result: None,
            offers: EnchantOffers::default(),
            bookcases: 0,
            anvil: AnvilResult::default(),
            name: String::new(),
            rename: anvil::rename_box(),
            stone: Default::default(),
            smithing_error: false,
            selected: None,
            start: 0,
            scroll: 0.0,
            scrolling: false,
            anvil_last: None,
            anvil_sent: None,
            anvil_answer: None,
            last_sound: 0,
            merchant: None,
            beacon: [None; 2],
            beacon_levels: None,
            loom: Default::default(),
            cycling: Default::default(),
            book: EnchantBook::new(random_source::create()),
        }
    }
    pub(super) fn new_kind(kind: Kind, pos: [i32; 3]) -> Self {
        Self::new(kind, pos)
    }
    /// `Game::relist_stonecutter` on this station: only the list changes,
    /// never a slot.
    fn relist_stonecutter(&mut self, env: &horizon_client::menu::Env) {
        if self.kind != Kind::Stonecutter || !self.stone.relists(env) {
            return;
        }
        self.stone = horizon_client::menu::Stonecutter::listed(env, self.inputs[0].as_ref());
        self.selected = None;
        self.stonecutter_changed();
    }
    /// `StonecutterScreen.containerChanged`: a changed input puts the list back at the top.
    pub(super) fn stonecutter_changed(&mut self) {
        self.start = 0;
        self.scroll = 0.0;
    }
    /// `StonecutterScreen.isScrollBarActive`.
    fn stonecutter_scrolls(&self) -> bool {
        self.inputs[0].is_some() && self.stone.recipes.len() > 12
    }
    /// Moves the stonecutter's scroller to `offs`, and its first shown
    /// recipe (`startIndex`) with it.
    fn stonecutter_scroll_to(&mut self, offs: f32) {
        self.scroll = offs.clamp(0.0, 1.0);
        self.start = stonecutter_start(self.stone.recipes.len(), self.scroll);
    }
}

/// `at` is on one of a list's `rows`, with no row further that way.
fn off_visible_rows(rows: &[[f32; 4]], at: (f32, f32), up: bool) -> bool {
    let inside =
        |r: &[f32; 4]| at.0 >= r[0] && at.0 < r[0] + r[2] && at.1 >= r[1] && at.1 < r[1] + r[3];
    let Some(on) = rows.iter().find(|r| inside(r)) else {
        return false;
    };
    !rows
        .iter()
        .any(|r| r[0] == on[0] && if up { r[1] < on[1] } else { r[1] > on[1] })
}

/// `StonecutterScreen.getOffscreenRows`: the recipe rows below the 4x3 grid.
fn stonecutter_offscreen_rows(recipes: usize) -> i32 {
    recipes.div_ceil(4) as i32 - 3
}
/// `startIndex` for a scroller position: the first recipe of the nearest row.
fn stonecutter_start(recipes: usize, offs: f32) -> usize {
    ((offs * stonecutter_offscreen_rows(recipes) as f32 + 0.5) as i32).max(0) as usize * 4
}
/// `StonecutterScreen.mouseDragged`: the scroller position under the cursor,
/// `y` relative to the GUI origin (the 54-px track starts at 14).
fn stonecutter_drag_offs(y: f32) -> f32 {
    ((y - 14.0 - 7.5) / (54.0 - 15.0)).clamp(0.0, 1.0)
}

/// The 108x19 enchantment button `i` (relative to the GUI origin).
fn enchant_button(i: usize) -> (f32, f32, f32, f32) {
    (60.0, 14.0 + 19.0 * i as f32, 108.0, 19.0)
}
fn inside(p: (f32, f32), x: f32, y: f32, w: f32, h: f32) -> bool {
    p.0 >= x && p.1 >= y && p.0 < x + w && p.1 < y + h
}
/// `EnchantmentNames` word list.
const WORDS: &[&str] = &[
    "the",
    "elder",
    "scrolls",
    "klaatu",
    "berata",
    "niktu",
    "xyzzy",
    "bless",
    "curse",
    "light",
    "darkness",
    "fire",
    "air",
    "earth",
    "water",
    "hot",
    "dry",
    "cold",
    "wet",
    "ignite",
    "snuff",
    "embiggen",
    "twist",
    "shorten",
    "stretch",
    "fiddle",
    "destroy",
    "imbue",
    "galvanize",
    "enchant",
    "free",
    "limited",
    "range",
    "of",
    "towards",
    "inside",
    "sphere",
    "cube",
    "self",
    "other",
    "ball",
    "mental",
    "physical",
    "grow",
    "shrink",
    "demon",
    "elemental",
    "spirit",
    "animal",
    "creature",
    "beast",
    "humanoid",
    "undead",
    "fresh",
    "stale",
    "phnglui",
    "mglwnafh",
    "cthulhu",
    "rlyeh",
    "wgahnagl",
    "fhtagn",
    "baguette",
];
const GREY: u32 = 0xFF40_4040;
fn argb(c: i32) -> u32 {
    let c = c as u32;
    rgba(
        (c >> 16 & 255) as u8,
        (c >> 8 & 255) as u8,
        (c & 255) as u8,
        (c >> 24 & 255) as u8,
    )
}

/// A text style's `0xRRGGBB` colour from a HUD colour (`rgba`).
fn rgb_of(rgba: u32) -> u32 {
    (rgba & 0xFF) << 16 | (rgba >> 8 & 0xFF) << 8 | (rgba >> 16 & 0xFF)
}
/// The custom statistic a workstation's `useWithoutItem` awards after
/// `openMenu`: `AbstractFurnaceBlock.openContainer` and
/// `BrewingStandBlock.useWithoutItem` award it even when `createMenu` refused
/// a lock, so the refused open calls this too.
pub(super) fn station_open_stat(name: &str, is_anvil: bool) -> Option<&'static str> {
    Some(match name {
        "minecraft:crafting_table" => "interact_with_crafting_table",
        "minecraft:furnace" => "interact_with_furnace",
        "minecraft:blast_furnace" => "interact_with_blast_furnace",
        "minecraft:smoker" => "interact_with_smoker",
        "minecraft:brewing_stand" => "interact_with_brewingstand",
        "minecraft:beacon" => "interact_with_beacon",
        "minecraft:grindstone" => "interact_with_grindstone",
        "minecraft:smithing_table" => "interact_with_smithing_table",
        "minecraft:stonecutter" => "interact_with_stonecutter",
        "minecraft:loom" => "interact_with_loom",
        "minecraft:cartography_table" => "interact_with_cartography_table",
        _ if is_anvil => "interact_with_anvil",
        _ => return None,
    })
}

impl Game<'_> {
    /// `EnchantmentScreen.containerTick`'s `tickBook` for an open enchanting table.
    pub(super) fn tick_enchanting_book(&mut self) {
        if let Some(s) = self.station.as_mut().filter(|s| s.kind == Kind::Enchanting) {
            let costs = s.offers.costs;
            s.book.tick(s.inputs[0].as_ref(), costs);
        }
    }
    /// `Component.translatable`: the selected language (which `lang` layers
    /// over `en_us`), the caller's English text last.
    pub(super) fn translate_with_fallback(&self, key: &str, fallback: &str) -> String {
        horizon_client::lang::get_or(key, fallback)
    }
    fn brewing_open(&self) -> bool {
        matches!(self.container_kind(), Some(BlockEntity::Brewing(_)))
    }
    /// Opens a workstation menu for the block; false when it is not one.
    /// `award_stat` is false for a spectator's open, whose `useWithoutItem`
    /// never ran (see `spectator_open_menu`).
    pub(super) fn open_station(&mut self, pos: [i32; 3], name: &str, award_stat: bool) -> bool {
        let Some(kind) = Kind::from_block(name) else {
            return false;
        };
        self.station = Some(Station::new(kind, pos));
        self.station_changed();
        self.beacon_opened();
        // The block's interaction statistic.
        if award_stat
            && let Some(stat) = station_open_stat(
                name,
                self.res
                    .behaviours()
                    .is_anvil(self.world.block(pos[0], pos[1], pos[2])),
            )
        {
            self.award_custom_stat(stat, 1);
        }
        true
    }
    /// `AbstractContainerMenu.clearContainer`: inputs go back to the player.
    pub(super) fn close_station(&mut self) {
        if self
            .station
            .as_ref()
            .is_some_and(|s| s.kind == Kind::Merchant)
        {
            // MerchantMenu.removed: the carried stack and the payment go back.
            self.menu_session(|menu, env, _| {
                menu.merchant_close(env);
                Some(true)
            });
        }
        let Some(mut station) = self.station.take() else {
            return;
        };
        if self.remote.is_some() && station.kind != Kind::Merchant {
            // A server's workstation: its removed() gives the inputs back.
            return;
        }
        if let Some(m) = station.merchant.as_mut() {
            self.merchant_closed(m);
        }
        for stack in station.inputs.into_iter().flatten() {
            self.give_or_drop(stack);
        }
    }
    pub(super) fn station_slots(&self) -> Option<Vec<usize>> {
        let mut v: Vec<usize> = (0..36).collect();
        if self.brewing_open() {
            v.extend(300..305);
            return Some(v);
        }
        let s = self.station.as_ref()?;
        v.extend((0..s.inputs.len()).map(|i| INPUT + i));
        if s.kind.result_pos().is_some() {
            v.push(RESULT);
        }
        Some(v)
    }
    /// How many slots `station_slots` lists, counted without building it
    /// (`Game::slot_count` asks every frame): same branches, same order.
    pub(super) fn station_slot_count(&self) -> Option<usize> {
        if self.brewing_open() {
            return Some(36 + 5);
        }
        let s = self.station.as_ref()?;
        Some(36 + s.inputs.len() + usize::from(s.kind.result_pos().is_some()))
    }
    pub(super) fn station_slot_position(&self, i: usize) -> Option<(f32, f32)> {
        if self.brewing_open() && (300..305).contains(&i) {
            return Some(
                [
                    (56.0, 51.0),
                    (79.0, 58.0),
                    (102.0, 51.0),
                    (79.0, 17.0),
                    (17.0, 17.0),
                ][i - 300],
            );
        }
        let s = self.station.as_ref()?;
        if s.kind == Kind::Merchant && i < 36 {
            return Some(super::trading::inventory_slot(i));
        }
        if s.kind == Kind::Beacon {
            return super::beacon::slot_position(i);
        }
        match i {
            RESULT => s.kind.result_pos(),
            _ if i >= INPUT && i < INPUT + s.inputs.len() => Some(s.kind.input_pos(i - INPUT)),
            _ => None,
        }
    }
    pub(super) fn station_slot(&self, i: usize) -> &Option<ItemStack> {
        match self.station.as_ref() {
            Some(s) if i == RESULT => &s.result,
            Some(s) if i >= INPUT && i < INPUT + s.inputs.len() => &s.inputs[i - INPUT],
            _ => &self.scratch_slot,
        }
    }
    pub(super) fn station_slot_mut(&mut self, i: usize) -> &mut Option<ItemStack> {
        match self.station.as_mut() {
            Some(s) if i == RESULT => &mut s.result,
            Some(s) if i >= INPUT && i < INPUT + s.inputs.len() => &mut s.inputs[i - INPUT],
            _ => &mut self.scratch_slot,
        }
    }
    /// The anvil name the menu works with (`AnvilScreen.onNameChanged`).
    pub(super) fn anvil_item_name(&self, s: &Station) -> String {
        match &s.inputs[0] {
            Some(input)
                if input.custom_name().is_none() && s.name == self.stack_hover_name(input) =>
            {
                String::new()
            }
            Some(_) => s.name.clone(),
            None => String::new(),
        }
    }
    /// Apply the client anvil hook once for each input and name combination.
    fn update_anvil_answer(&mut self, s: &mut Station, name: String) {
        if !mod_api::__private::listened(mod_api::HookId::AnvilUpdate) {
            return;
        }
        let Some(left) = s.inputs[0].clone() else {
            return;
        };
        match &s.anvil_answer {
            Some((inputs, asked, answer)) if *inputs == s.inputs && *asked == name => {
                s.anvil = answer.clone();
            }
            _ => {
                let mut update = crate::menu::AnvilUpdate::new(
                    left,
                    s.inputs[1].clone(),
                    Some(name.clone()),
                    &s.anvil,
                );
                let mut cancel = false;
                let (player, entity_id) = (self.own_uuid(), self.own_entity_id());
                self.api_anvil_update(player, entity_id, s.pos, &mut update, &mut cancel);
                update.answer(cancel, &mut s.anvil);
                s.anvil_answer = Some((s.inputs.clone(), name, s.anvil.clone()));
            }
        }
    }
    /// `prepare_smithing` for the player's own smithing table (singleplayer, the LAN host): the
    /// mods change the result the recipes made, as they do for a LAN guest's
    /// (`lan_stations`).
    fn prepare_smithing_answer(&mut self, s: &mut Station) {
        let (player, name) = (self.own_uuid(), self.own_profile_name());
        let mut result = s.result.clone();
        self.native_prepare_smithing(player, &name, s.pos, &mut result);
        if let Some(player) = self.player_handle_of(player, self.own_entity_id() as u32) {
            self.native_prepare_smithing_result(player, &name, s.pos, &s.inputs, &mut result);
        }
        s.result = result;
    }
    /// Recreate the result on a rename, discarding the mod's answer for
    /// the previous name (`AnvilMenu.setItemName`).
    pub(super) fn refresh_open_anvil(&mut self) {
        if let Some(s) = self.station.as_mut().filter(|s| s.kind == Kind::Anvil) {
            s.anvil_answer = None;
            self.station_changed();
        }
    }
    /// `slotsChanged` / `createResult` for the open station.
    pub(super) fn station_changed(&mut self) {
        let Some(mut s) = self.station.take() else {
            return;
        };
        let creative = self.creative;
        let (enchantments, data) = (
            std::sync::Arc::clone(self.item_enchantments()),
            self.stations(),
        );
        let items = self.items();
        match s.kind {
            // A server's table: its data slots carry the offers, and its
            // client menu only clears them without an enchantable item.
            Kind::Enchanting if self.remote.is_some() => {
                let enchantable = s.inputs[0]
                    .as_ref()
                    .is_some_and(|i| stations::is_enchantable(&enchantments, i));
                if !enchantable {
                    s.offers = Default::default();
                }
            }
            Kind::Enchanting => {
                s.bookcases = self.count_bookshelves(s.pos);
                s.offers = stations::enchant_offers(
                    &enchantments,
                    items,
                    self.level.xp_seed,
                    s.bookcases,
                    s.inputs[0].as_ref(),
                );
            }
            Kind::Anvil => {
                let name = self.anvil_item_name(&s);
                let hover = s.inputs[0]
                    .as_ref()
                    .map(|i| self.stack_hover_name(i))
                    .unwrap_or_default();
                // The preview is the server's answer shown early: read the
                // authoritative item tags, not the owner's prepared table.
                let preview_items = self.anvil_preview_items();
                s.anvil = stations::anvil_result(
                    &enchantments,
                    &preview_items,
                    s.inputs[0].as_ref(),
                    s.inputs[1].as_ref(),
                    Some(&name),
                    &hover,
                    creative,
                );
                // AnvilUpdateEvent keeps its answer until an input or the
                // name changes, just as on the server.
                // An empty left slot has no result and forgets the answer.
                if s.inputs[0].is_none() {
                    s.anvil_answer = None;
                } else if self.remote.is_some() {
                    self.update_anvil_answer(&mut s, name);
                }
                s.result = s.anvil.result.clone();
            }
            Kind::Grindstone => {
                s.result = stations::grindstone_result(
                    &self.loop_context,
                    &enchantments,
                    items,
                    s.inputs[0].as_ref(),
                    s.inputs[1].as_ref(),
                );
            }
            // A server's result slot survives the refresh after each menu
            // event. The client menu itself clears it when an input changes.
            Kind::Smithing if self.remote.is_some() => {}
            Kind::Smithing => {
                s.result = data.recipes.smithing_result(
                    &self.loop_context,
                    &data.enchantments,
                    s.inputs[0].as_ref(),
                    s.inputs[1].as_ref(),
                    s.inputs[2].as_ref(),
                );
            }
            // The menu engine keeps the merchant's result (Game::menu_session).
            Kind::Merchant => {}
            Kind::Beacon => {}
            // The menu engine keeps the cartography table's, the loom's and
            // the stonecutter's state (Game::menu_session).
            Kind::Cartography | Kind::Loom | Kind::Stonecutter => {}
        }
        if s.kind == Kind::Smithing && self.remote.is_none() {
            self.prepare_smithing_answer(&mut s);
            s.smithing_error = s.inputs.iter().all(Option::is_some) && s.result.is_none();
        }
        self.station = Some(s);
    }
    /// `ItemStack.getMaxStackSize` for a station slot: the stack's own
    /// `max_stack_size` (a removed one being vanilla's 1), else the item's.
    pub(super) fn max_stack(&self, stack: &ItemStack) -> u32 {
        stack.max_stack_size(self.res.items())
    }
    /// `Slot.mayPlace` and `getMaxStackSize` for station slots.
    fn slot_rules(&self, slot: usize, stack: &ItemStack) -> (bool, u32) {
        if slot >= super::mount_menu::SADDLE {
            return self.mount_slot_rules(slot, stack);
        }
        if let Some(BlockEntity::Crafter(c)) = self.container_kind()
            && (300..309).contains(&slot)
        {
            // CrafterSlot.mayPlace: not a disabled slot.
            return (!c.disabled[slot - 300], 64);
        }
        if (300..400).contains(&slot) && !self.brewing_open() && self.refuses(slot, stack) {
            // ShulkerBoxSlot.mayPlace.
            return (false, 64);
        }
        let Some(s) = self.station.as_ref() else {
            return (true, 64);
        };
        if slot < 36 {
            return (true, 64);
        }
        if slot == RESULT {
            return (false, 64);
        }
        (s.kind != Kind::Loom, 64)
    }
    /// `tryItemClickBehaviourOverride` on a filtered (mount) slot: the
    /// carried stack's `BundleItem.overrideStackedOnOther`, then the
    /// clicked one's `overrideOtherStackedOnMe`, as the menu engine's
    /// PICKUP does. True when a bundle took the click. Every stack here
    /// is worked on as an owned copy first, so the `Items` borrow of the
    /// contents ops never crosses a `&mut self` write-back.
    fn bundle_click_filtered(&mut self, slot: usize, right: bool) -> bool {
        use horizon_client::bundle::{Contents, INSERT, INSERT_FAIL, REMOVE_ONE};
        use horizon_client::menu::container_items::{
            can_be_in_bundle, fits_inside_container_items,
        };
        let other = self.slot_mut(slot).clone();
        let carried = self.carried.clone();
        let items = self.items();
        // `BundleItem.overrideStackedOnOther`: the carried bundle.
        if let Some(mut bundle) = carried.clone()
            && let Some(mut contents) = Contents::of(items, &bundle)
            && other.is_some() != right
        {
            let sound = match &other {
                // tryTransfer: what fits, taken from the slot.
                Some(other) => {
                    let mut moved = 0;
                    let mut slot_after = Some(other.clone());
                    if can_be_in_bundle(&self.loop_context, items, other) {
                        let take = other.count.min(contents.room_for(items, other));
                        if take > 0 {
                            let mut taken = other.clone();
                            taken.count = take;
                            moved = contents.try_insert(items, &mut taken, true);
                            let left = other.count - take + taken.count;
                            slot_after = (left > 0).then(|| ItemStack {
                                count: left,
                                ..other.clone()
                            });
                        }
                    }
                    contents.store(&mut bundle);
                    *self.slot_mut(slot) = slot_after;
                    self.carried = Some(bundle);
                    if moved > 0 { INSERT } else { INSERT_FAIL }
                }
                // removeOne into the empty slot; the rest goes back inside.
                None => {
                    let mut slot_after = None;
                    let mut sound = None;
                    let mut restore = false;
                    if let Some(mut stack) = contents.remove_one(items) {
                        let (ok, cap) = self.slot_rules(slot, &stack);
                        if ok {
                            let amount = stack.count.min(cap.min(self.max_stack(&stack)));
                            slot_after = Some(ItemStack {
                                count: amount,
                                ..stack.clone()
                            });
                            stack.count -= amount;
                        }
                        if stack.count > 0 {
                            let fits =
                                fits_inside_container_items(&self.loop_context, items, &stack);
                            contents.try_insert(items, &mut stack, fits);
                            if stack.count > 0 {
                                // The rest refused to go back inside (a mod
                                // part now refuses this kind inside container
                                // items): keep the bundle as it was, and the
                                // slot empty, instead of losing the rest.
                                restore = true;
                                slot_after = None;
                            }
                        } else {
                            sound = Some(REMOVE_ONE);
                        }
                    }
                    if !restore {
                        contents.store(&mut bundle);
                    }
                    *self.slot_mut(slot) = slot_after;
                    self.carried = Some(bundle);
                    sound.unwrap_or("")
                }
            };
            if !sound.is_empty() {
                self.player_menu_sound(sound);
            }
            return true;
        }
        // `BundleItem.overrideOtherStackedOnMe`: a click on a bundle in
        // the slot. `allowModification` is the slot's rules for a mount
        // slot (`mayPlace`); `mayPickup` always holds here.
        let Some(mut bundle) = other.clone() else {
            return false;
        };
        let Some(mut contents) = Contents::of(items, &bundle) else {
            return false;
        };
        let allowed = self.slot_rules(slot, &bundle).0;
        match (carried, right) {
            (Some(mut held), false) => {
                let moved = if allowed {
                    let fits = fits_inside_container_items(&self.loop_context, items, &held);
                    contents.try_insert(items, &mut held, fits)
                } else {
                    0
                };
                let sound = if moved > 0 { INSERT } else { INSERT_FAIL };
                contents.store(&mut bundle);
                *self.slot_mut(slot) = Some(bundle);
                self.carried = (held.count > 0).then_some(held);
                self.player_menu_sound(sound);
                true
            }
            (None, true) => {
                let removed = allowed.then(|| contents.remove_one(items)).flatten();
                contents.store(&mut bundle);
                *self.slot_mut(slot) = Some(bundle);
                if let Some(removed) = removed {
                    self.carried = Some(removed);
                    self.player_menu_sound(REMOVE_ONE);
                }
                true
            }
            (held, _) => {
                // toggleSelectedItem(-1), then the click goes on.
                horizon_client::bundle::toggle_selected(&mut bundle, -1);
                *self.slot_mut(slot) = Some(bundle);
                self.carried = held;
                false
            }
        }
    }

    /// `AbstractContainerMenu.doClick` PICKUP on a filtered slot.
    pub(super) fn click_filtered(&mut self, slot: usize, right: bool) {
        if self.bundle_click_filtered(slot, right) {
            return;
        }
        let carried = self.carried.take();
        let current = self.slot_mut(slot).take();
        let (new_slot, new_carried) = match (carried, current) {
            (None, None) => (None, None),
            (None, Some(mut s)) => {
                let take = if right { s.count.div_ceil(2) } else { s.count };
                s.count -= take;
                let taken = ItemStack {
                    count: take,
                    ..s.clone()
                };
                ((s.count > 0).then_some(s), Some(taken))
            }
            (Some(mut c), None) => {
                let (ok, cap) = self.slot_rules(slot, &c);
                if ok {
                    let n = if right { 1 } else { c.count }.min(cap.min(self.max_stack(&c)));
                    let placed = ItemStack {
                        count: n,
                        ..c.clone()
                    };
                    c.count -= n;
                    (Some(placed), (c.count > 0).then_some(c))
                } else {
                    (None, Some(c))
                }
            }
            (Some(mut c), Some(mut s)) => {
                let (ok, cap) = self.slot_rules(slot, &c);
                if ok && c.same_item_same_components(&s) {
                    let room = cap.min(self.max_stack(&s)).saturating_sub(s.count);
                    let n = if right { 1 } else { c.count }.min(room);
                    s.count += n;
                    c.count -= n;
                    (Some(s), (c.count > 0).then_some(c))
                } else if ok && c.count <= cap.min(self.max_stack(&c)) {
                    (Some(c), Some(s))
                } else if c.same_item_same_components(&s) {
                    let n = s.count.min(self.max_stack(&c).saturating_sub(c.count));
                    s.count -= n;
                    c.count += n;
                    ((s.count > 0).then_some(s), Some(c))
                } else {
                    (Some(s), Some(c))
                }
            }
        };
        *self.slot_mut(slot) = new_slot;
        self.carried = new_carried;
    }
    /// `moveItemStackTo` over `targets` (menu order), merging first, then empty slots.
    pub(super) fn move_to(
        &mut self,
        stack: &mut ItemStack,
        targets: &[usize],
        reverse: bool,
    ) -> bool {
        let order: Vec<usize> = if reverse {
            targets.iter().rev().copied().collect()
        } else {
            targets.to_vec()
        };
        let start = stack.count;
        if self.max_stack(stack) > 1 {
            for &t in &order {
                if stack.count == 0 {
                    break;
                }
                let (_, cap) = self.slot_rules(t, stack);
                let max = cap.min(self.max_stack(stack));
                if let Some(s) = self.slot_mut(t).as_mut()
                    && s.same_item_same_components(stack)
                {
                    let n = max.saturating_sub(s.count).min(stack.count);
                    s.count += n;
                    stack.count -= n;
                }
            }
        }
        for &t in &order {
            if stack.count == 0 {
                break;
            }
            let (ok, cap) = self.slot_rules(t, stack);
            if self.slot_mut(t).is_none() && (t < 36 || ok) {
                let n = cap.min(self.max_stack(stack)).min(stack.count);
                *self.slot_mut(t) = Some(ItemStack {
                    count: n,
                    ..stack.clone()
                });
                stack.count -= n;
            }
        }
        stack.count != start
    }
    /// After an anvil or smithing click on the menu engine: the anvil's cost
    /// and state back into the station and the rename box following the
    /// input (`AnvilScreen.slotChanged`), then the rest of a taken result's
    /// `onTake` (the levels, the anvil's wear, the use sound) unless a
    /// server does it.
    pub(super) fn combiner_session_end(
        &mut self,
        menu: &horizon_client::menu::Menu,
        predicting: bool,
    ) {
        let Some(s) = self.station.as_mut() else {
            return;
        };
        let (pos, kind) = (s.pos, s.kind);
        if kind == Kind::Anvil {
            // `createResult` ran even if a swap left identical inputs.
            // Ask the hook again using the current tags, as the server does.
            s.anvil_answer = None;
            s.anvil.cost = menu.data[0];
            s.anvil.repair_item_count_cost = menu.anvil.repair_count;
            s.anvil.only_renaming = menu.anvil.only_renaming;
            s.anvil.result = s.result.clone();
        }
        self.station_after_input();
        if !menu.combined || predicting {
            return;
        }
        if kind == Kind::Smithing {
            self.level_event_at(1044, pos, 0);
            return;
        }
        self.give_levels(menu.level_change);
        if self.anvil_used(pos, self.creative) {
            self.close_station();
            self.set_screen(Screen::Playing);
            self.capture(true);
        }
    }
    /// `AnvilMenu.onTake`'s level part: out of creative a 12% chance
    /// (`AnvilBlock.damage`) to wear the anvil a stage (`setBlock` with
    /// `UPDATE_CLIENTS`), or break a damaged one through `Level.removeBlock`
    /// (`UPDATE_ALL`, so a falling block on top drops) and level event 1029;
    /// otherwise level event 1030. True when it broke.
    pub(super) fn anvil_used(&mut self, pos: [i32; 3], creative: bool) -> bool {
        let state = self.world.block(pos[0], pos[1], pos[2]);
        let name = self.res.facts().get(state).name.clone();
        let anvil = matches!(
            &*name,
            "minecraft:anvil" | "minecraft:chipped_anvil" | "minecraft:damaged_anvil"
        );
        if !creative && anvil && random_source::entity().next_float() < 0.12 {
            match &*name {
                "minecraft:anvil" | "minecraft:chipped_anvil" => {
                    let next = if &*name == "minecraft:anvil" {
                        "minecraft:chipped_anvil"
                    } else {
                        "minecraft:damaged_anvil"
                    };
                    let _ = self.set_state_named_with_flags(
                        pos,
                        next,
                        &["facing"],
                        horizon_world::level::flags::UPDATE_CLIENTS,
                    );
                    self.native_anvil_damaged(self.dim.id(), pos, &name, next);
                }
                _ => {
                    let at = horizon_core::position::BlockPos::new(pos[0], pos[1], pos[2]);
                    self.with_level(|b, level, ticks| b.remove_block(level, ticks, at, false));
                    let _ = self.process_level_events();
                    self.native_anvil_damaged(self.dim.id(), pos, &name, "minecraft:air");
                    self.level_event_at(1029, pos, 0);
                    return true;
                }
            }
        }
        self.level_event_at(1030, pos, 0);
        false
    }
    /// The grindstone result's `onTake` with a level (`amount`: the menu's
    /// `getExperienceAmount` sum): the orbs at the block's centre
    /// (`ExperienceOrb.award`), then level event 1042, the grindstone's sound
    /// for everyone around.
    pub(super) fn grindstone_taken(&mut self, pos: [i32; 3], amount: i32) {
        let xp = stations::grindstone_xp_roll(amount, &mut self.world.random);
        self.grindstone_award(pos, xp);
    }
    /// The rest of `onTake` with the experience `xp` decided: the orbs and
    /// level event 1042.
    pub(super) fn grindstone_award(&mut self, pos: [i32; 3], xp: u32) {
        if xp > 0 {
            self.spawn_orbs(pos.map(|v| f64::from(v) + 0.5), xp);
        }
        self.level_event_at(1042, pos, 0);
    }
    fn play_at(&mut self, sound: &str, pos: [i32; 3], volume: f32, pitch: f32) {
        let at = [
            f64::from(pos[0]) + 0.5,
            f64::from(pos[1]) + 0.5,
            f64::from(pos[2]) + 0.5,
        ];
        self.audio.play(sound, Some(at), volume, pitch);
    }
    pub(super) fn give_or_drop(&mut self, stack: ItemStack) {
        if let Some(rest) = self.add_stack_to_inventory(stack)
            && let Some(eye) = self.eye_position()
        {
            // Inventory.placeItemBackInInventory: `player.drop(stack, false)`.
            self.throw_from_eyes(rest, eye, false, false);
        }
    }
    /// `Player.giveExperienceLevels`, and the level change reported to the mods.
    pub(super) fn give_levels(&mut self, levels: i32) {
        let old_level = self.experience.level;
        self.add_experience_levels(levels);
        self.native_player_level_changed(old_level);
    }
    /// `ServerPlayer.giveExperienceLevels`: the mods of a server player may change
    /// or cancel the levels, and every fifth level gained plays the level-up sound
    /// (at most every 100 ticks).
    pub(super) fn add_experience_levels(&mut self, mut levels: i32) {
        // ServerPlayer.giveExperienceLevels
        if levels == 0 {
            return;
        }
        if mod_api::__private::listened(mod_api::HookId::PlayerXpLevelChange)
            && let (Some(player), Some(name)) = (self.lan_acting_uuid, self.lan_acting_name.clone())
        {
            let mut cancel = false;
            self.native_player_xp_level_change(player, &name, &mut levels, &mut cancel);
            if cancel {
                return;
            }
        }
        self.experience.add_levels(levels);
        let level = self.experience.level;
        self.play_level_up(levels, level);
    }
    /// `Player.onEnchantmentPerformed`: the cost leaves the level directly, not
    /// through `giveExperienceLevels`, and the mods hear of the level change.
    pub(super) fn enchantment_performed(&mut self, cost: i32) {
        let old_level = self.experience.level;
        self.experience.add_levels(-cost);
        self.native_player_level_changed(old_level);
    }
    /// `Player.giveExperienceLevels`: all players near its feet hear the sound.
    pub(super) fn play_level_up(&mut self, amount: i32, level: i32) {
        if let Some(volume) = self.level_up_sound.give_levels(amount, level) {
            let at = self
                .player
                .as_ref()
                .map(|p| [p.position.x, p.position.y, p.position.z]);
            self.audio
                .play("minecraft:entity.player.levelup", at, volume, 1.0);
        }
    }
    /// Whether the result slot may be taken (`mayPickup`).
    fn may_take_result(&self) -> bool {
        let Some(s) = self.station.as_ref() else {
            return false;
        };
        match s.kind {
            Kind::Anvil => {
                (self.creative || self.experience.level >= s.anvil.cost) && s.anvil.cost > 0
            }
            _ => true,
        }
    }
    /// `EnchantmentMenu.clickMenuButton`.
    fn click_enchant(&mut self, button: usize) {
        let Some(s) = self.station.as_ref() else {
            return;
        };
        let cost = s.offers.costs[button];
        let lapis_needed = button as u32 + 1;
        let Some(item) = s.inputs[0].clone() else {
            return;
        };
        let lapis = s.inputs[1].as_ref().map_or(0, |l| l.count);
        if lapis < lapis_needed && !self.creative {
            return;
        }
        if cost <= 0
            || (self.experience.level < lapis_needed as i32 || self.experience.level < cost)
                && !self.creative
        {
            return;
        }
        if self.remote.is_some() {
            // EnchantmentScreen.mouseClicked: the client menu took it, the server enchants.
            self.remote_station_button(button as i32);
            return;
        }
        let Some(enchanted) = self.table_enchant(self.level.xp_seed, button, cost, &item) else {
            return;
        };
        let pos = s.pos;
        let enchanted_item = enchanted.clone();
        self.enchantment_performed(lapis_needed as i32);
        self.level.xp_seed = self.next_enchantment_seed();
        if let Some(s) = self.station.as_mut() {
            s.inputs[0] = Some(enchanted);
            if !self.creative
                && let Some(l) = s.inputs[1].as_mut()
            {
                l.count -= lapis_needed;
                if l.count == 0 {
                    s.inputs[1] = None;
                }
            }
        }
        let pitch = self.world.random.next_float() * 0.1 + 0.9;
        self.award_custom_stat("enchant_item", 1);
        self.trigger_enchanted_item(&enchanted_item, lapis_needed as i32);
        self.play_at("minecraft:block.enchantment_table.use", pos, 1.0, pitch);
        self.station_changed();
    }
    /// Mouse click while a station or the brewing stand is open. True when handled.
    /// A station's own buttons a controller can focus besides its slots
    /// (GUI origin relative): offers, patterns, effects, enchantments and
    /// stonecutter recipes.
    pub(super) fn station_targets(&self) -> Vec<[f32; 4]> {
        let Some(s) = self.station.as_ref() else {
            return Vec::new();
        };
        match s.kind {
            Kind::Merchant => self.merchant_targets(),
            Kind::Loom => self.loom_targets(),
            Kind::Beacon => self.beacon_targets(),
            Kind::Enchanting => (0..3)
                .map(|i| {
                    let (x, y, w, h) = enchant_button(i);
                    [x, y, w, h]
                })
                .collect(),
            Kind::Stonecutter if s.inputs[0].is_some() => (s.start
                ..(s.start + 12).min(s.stone.recipes.len()))
                .map(|index| {
                    let p = index - s.start;
                    [
                        52.0 + (p % 4) as f32 * 16.0,
                        14.0 + (p / 4) as f32 * 18.0,
                        16.0,
                        18.0,
                    ]
                })
                .collect(),
            _ => Vec::new(),
        }
    }
    pub(super) fn station_click(&mut self, right: bool) -> bool {
        let cursor = self.cursor.input();
        // A server's brewing stand: its slots are the server's.
        if self.station.is_none() && (!self.brewing_open() || self.remote.is_some()) {
            return false;
        }
        let Some(size) = self
            .renderer
            .as_ref()
            .map(|r| [r.config.width, r.config.height])
        else {
            return true;
        };
        let batch = HudBatch::new(size, self.settings.gui_scale_inputs());
        let (ox, oy) = self.inventory_origin(&batch);
        let local = (cursor.0 - ox, cursor.1 - oy);
        let shift = self.has_shift_down();
        // A slot a mod moved (`set_screen_slot`) is clicked where it is drawn, even
        // over a station button; with no moved slot hit, buttons keep their order.
        let slot = self.slot_at(&batch, cursor.0, cursor.1);
        let moved_hit = slot.is_some_and(|slot| self.moved_slot(slot).is_some());
        if let Some(kind) = self.station.as_ref().map(|s| s.kind) {
            if kind == Kind::Merchant && !right && !moved_hit && self.merchant_click(local) {
                return true;
            }
            if kind == Kind::Merchant && self.remote.is_some() {
                // A server's trading window: its slots are the server's.
                return false;
            }
            if kind == Kind::Loom && !right && !moved_hit && self.loom_click(local) {
                return true;
            }
            if kind == Kind::Beacon && !right && !moved_hit && self.beacon_click(local) {
                return true;
            }
            if kind == Kind::Enchanting && !right && !moved_hit {
                for i in 0..3 {
                    let (x, y, w, h) = enchant_button(i);
                    if inside(local, x, y, w, h) {
                        self.click_enchant(i);
                        return true;
                    }
                }
            }
            if kind == Kind::Stonecutter && !moved_hit && self.stonecutter_click(local) {
                return true;
            }
            if kind == Kind::Anvil && !right && !moved_hit && self.anvil_name_click(ox, oy) {
                return true;
            }
        }
        let Some(slot) = slot else {
            return true;
        };
        // Every station's clicks (and the brewing stand's) run on the
        // verified menu engine.
        let input = if shift {
            horizon_client::menu::Input::QuickMove
        } else {
            horizon_client::menu::Input::Pickup
        };
        self.click_open_inventory(Some(slot), i32::from(right), input);
        true
    }
    /// Recompute after slot changes; the anvil box follows its input item.
    fn station_after_input(&mut self) {
        let anvil_input = self
            .station
            .as_ref()
            .filter(|s| s.kind == Kind::Anvil && s.inputs[0] != s.anvil_last)
            .map(|s| s.inputs[0].clone());
        if let Some(input) = anvil_input {
            // AnvilScreen.slotChanged: the box follows its input item.
            let name = input
                .as_ref()
                .map(|i| self.stack_hover_name(i))
                .unwrap_or_default();
            if let Some(s) = self.station.as_mut() {
                s.anvil_last = input;
                anvil::input_changed(s, name);
            }
            if let Some(search) = self.recipe_ui.search.as_mut() {
                // `setFocused(name)`: the Screen gives the focus to the rename
                // box alone, taking it from the recipe book's search box.
                search.focused = false;
            }
        }
        self.station_changed();
    }
    /// `StonecutterScreen.mouseClicked` on its recipe grid: `clickMenuButton`
    /// with the cell's index (an empty cell's too), and the select sound when
    /// the menu took it.
    /// Beside the grid, a press on the scroller's track holds it (`scrolling`).
    fn stonecutter_click(&mut self, local: (f32, f32)) -> bool {
        let Some(s) = self.station.as_mut() else {
            return false;
        };
        s.scrolling = false;
        if s.inputs[0].is_some() && !s.stone.recipes.is_empty() {
            let start = s.start;
            if self.stonecutter_recipe_click(local, start) {
                return true;
            }
        }
        if inside(local, 119.0, 9.0, 12.0, 54.0)
            && let Some(s) = self.station.as_mut()
        {
            s.scrolling = true;
            return true;
        }
        false
    }
    fn stonecutter_recipe_click(&mut self, local: (f32, f32), start: usize) -> bool {
        for index in start..start + 12 {
            let p = index - start;
            let (x, y) = (52.0 + (p % 4) as f32 * 16.0, 14.0 + (p / 4) as f32 * 18.0);
            if !inside(local, x, y, 16.0, 18.0) {
                continue;
            }
            let mut taken = false;
            let flag = &mut taken;
            self.menu_session(|menu, env, _| {
                *flag = menu.button(env, index as i32);
                Some(*flag)
            });
            if taken {
                self.audio
                    .play("minecraft:ui.stonecutter.select_recipe", None, 0.25, 1.0);
                self.remote_station_button(index as i32);
                return true;
            }
        }
        false
    }
    /// A D-pad step off the visible rows of a station's list, from the row
    /// under the cursor: the list scrolls a row, if it can, and the cursor
    /// stays. False leaves the step to go on to whatever is that way.
    pub(super) fn station_list_step(&mut self, up: bool) -> bool {
        let Some(batch) = self.gui_batch() else {
            return false;
        };
        let (ox, oy) = self.inventory_origin(&batch);
        let local = (self.cursor.input().0 - ox, self.cursor.input().1 - oy);
        if !off_visible_rows(&self.station_targets(), local, up) {
            return false;
        }
        let shown = |g: &Self| {
            g.station.as_ref().map(|s| {
                let merchant = s.merchant.as_ref().map(|m| m.scroll);
                (s.start, s.loom.start_row, merchant)
            })
        };
        let before = shown(self);
        self.station_scroll(if up { 1.0 } else { -1.0 });
        shown(self) != before
    }
    /// `StonecutterScreen.mouseScrolled`.
    pub(super) fn station_scroll(&mut self, d: f32) {
        self.merchant_scroll(d);
        self.loom_scroll(d);
        let Some(s) = self.station.as_mut() else {
            return;
        };
        if s.kind != Kind::Stonecutter || !s.stonecutter_scrolls() {
            return;
        }
        let rows = stonecutter_offscreen_rows(s.stone.recipes.len());
        s.stonecutter_scroll_to(s.scroll - d / rows as f32);
    }
    /// The mouse moved with a button held on a station: the loom's,
    /// stonecutter's and merchant's scrollers follow it.
    pub(super) fn station_drag(&mut self) {
        self.loom_drag();
        self.merchant_drag();
        let Some(size) = self
            .renderer
            .as_ref()
            .map(|r| [r.config.width, r.config.height])
        else {
            return;
        };
        let (_, oy) = self.inventory_origin(&HudBatch::new(size, self.settings.gui_scale_inputs()));
        let y = self.cursor.input().1 - oy;
        // `StonecutterScreen.mouseDragged`.
        if let Some(s) = self.station.as_mut()
            && s.kind == Kind::Stonecutter
            && s.scrolling
            && s.stonecutter_scrolls()
        {
            s.stonecutter_scroll_to(stonecutter_drag_offs(y));
        }
    }
    /// A mouse button let go: no scroller is held any more.
    pub(super) fn station_release(&mut self) {
        self.loom_release();
        if let Some(s) = self.station.as_mut() {
            s.scrolling = false;
            if let Some(m) = s.merchant.as_mut() {
                m.dragging = false;
            }
        }
    }
    /// Whether keyboard text goes to the anvil rename box.
    pub(super) fn station_typing(&self) -> bool {
        self.screen == Screen::Inventory
            && self
                .station
                .as_ref()
                .is_some_and(|s| s.kind == Kind::Anvil && s.inputs[0].is_some())
    }
    pub(super) fn station_text(&mut self, text: Option<&str>, backspace: bool) {
        // The recipe book's search box takes scripted typing too.
        if self.recipe_search_focused() {
            self.recipe_text(text, backspace);
            return;
        }
        let Some(s) = self.station.as_mut() else {
            return;
        };
        if backspace {
            s.rename.delete_chars(-1);
        } else if let Some(t) = text {
            s.rename.insert_text(t);
        }
        self.anvil_name_edited();
    }
    /// `AnvilScreen.keyPressed`: the rename box handles the key.
    pub(super) fn station_key(&mut self, key: winit::keyboard::KeyCode) -> bool {
        // `EditBox.keyPressed` (the anvil's rename box): the word modifier
        // is `hasControlDownWithQuirk`.
        let (ctrl, shift) = (self.has_control_down_with_quirk(), self.has_shift_down());
        let Some(s) = self.station.as_mut() else {
            return false;
        };
        if !s.rename.key(key, ctrl, shift) {
            return false;
        }
        self.anvil_name_edited();
        true
    }
    /// Ctrl+A/C/V/X in the anvil's rename box (an `EditBox` of 50) or the
    /// recipe book's search box.
    pub(super) fn station_shortcut(&mut self, shortcut: horizon_client::clipboard::EditShortcut) {
        if self.recipe_search_focused() {
            self.recipe_shortcut(shortcut);
            return;
        }
        let Some(s) = self.station.as_mut() else {
            return;
        };
        if s.rename.shortcut(shortcut, &mut self.clipboard) {
            self.anvil_name_edited();
        }
    }
    /// `AnvilScreen.onNameChanged`: caret movement and selection leave
    /// the result alone. The item's default name is sent as an empty name.
    fn anvil_name_edited(&mut self) {
        let Some(mut s) = self
            .station
            .take_if(|s| s.kind == Kind::Anvil && s.name != s.rename.value)
        else {
            return;
        };
        // A predicted input change can reset the box before its name is sent.
        let previous = self.anvil_item_name(&s);
        s.name.clone_from(&s.rename.value);
        let changed = self.anvil_item_name(&s) != previous;
        self.station = Some(s);
        if changed {
            self.refresh_open_anvil();
            self.remote_anvil_rename();
        }
    }
    /// A click in the anvil's name box (`EditBox.onClick`).
    fn anvil_name_click(&mut self, ox: f32, oy: f32) -> bool {
        let open = self.station.as_ref().is_some_and(|s| s.kind == Kind::Anvil);
        if !open {
            return false;
        }
        let (x, y, w, h) = (ox + 62.0, oy + 24.0, 103.0, 12.0);
        let (mx, my) = self.cursor.input();
        if mx < x || my < y || mx >= x + w || my >= y + h {
            return false;
        }
        let shift = self.has_shift_down();
        let Some(s) = self.station.as_mut() else {
            return false;
        };
        s.rename.x = x;
        s.rename.y = y;
        s.rename.width = w;
        s.rename.click(&self.gui.atlas, mx, shift, false);
        true
    }
    /// AnvilScreen's name box, drawn after the station picture.
    fn draw_anvil_name(&mut self, batch: &mut HudBatch, ox: f32, oy: f32) {
        let Some(s) = self.station.as_mut() else {
            return;
        };
        let edit = &mut s.rename;
        edit.x = ox + 62.0;
        edit.y = oy + 24.0;
        edit.width = 103.0;
        edit.height = 12.0;
        edit.bordered = false;
        edit.focused = true;
        edit.text_color = u32::MAX;
        edit.max_length = anvil::NAME_CHARS;
        let hovered = edit.hovered_at(self.cursor.pixel());
        edit.draw_hovered(batch, &self.gui.atlas, None, hovered);
    }

    // ---------------------------------------------------------------- drawing

    fn part(
        batch: &mut HudBatch,
        atlas: &horizon_client::hud::HudAtlas,
        name: &str,
        src: (f32, f32),
        size: (f32, f32),
        dst: (f32, f32),
    ) {
        if let Some(mut r) = atlas.sprites.get(name).copied() {
            let (du, dv) = ((r.u1 - r.u0) / r.w as f32, (r.v1 - r.v0) / r.h as f32);
            r.u0 += src.0 * du;
            r.v0 += src.1 * dv;
            r.u1 = r.u0 + size.0 * du;
            r.v1 = r.v0 + size.1 * dv;
            batch.rect_uv(dst.0, dst.1, size.0, size.1, r, u32::MAX);
        }
    }
    /// Text in the Standard Galactic alphabet (`minecraft:alt`), cut to `max` pixels.
    fn galactic(&self, batch: &mut HudBatch, text: &str, x: f32, y: f32, max: f32, color: u32) {
        let atlas = &self.gui.atlas;
        let Some(sheet) = atlas.sprites.get("font/ascii_sga").copied() else {
            batch.text(atlas, text, x, y, color, false);
            return;
        };
        let cell = sheet.texels((atlas.width, atlas.height)).0 / 16;
        let (px, py) = (
            (sheet.u0 * atlas.width as f32).round() as u32,
            (sheet.v0 * atlas.height as f32).round() as u32,
        );
        let mut cursor = x;
        for ch in text.chars() {
            let advance = if ch == ' ' {
                4.0
            } else {
                let code = ch as u32;
                if !(0x41..=0x5A).contains(&code) && !(0x61..=0x7A).contains(&code) {
                    continue;
                }
                let (col, row) = (code % 16, code / 16);
                let (cx, cy) = (px + col * cell, py + row * cell);
                let used = u32::from(atlas.galactic_widths[code as usize]);
                let advance = (used as f32 * 8.0 / cell as f32 + 0.5).floor() + 1.0;
                if cursor + advance - x > max {
                    break;
                }
                let r = horizon_client::hud::Rect {
                    u0: cx as f32 / atlas.width as f32,
                    v0: cy as f32 / atlas.height as f32,
                    u1: (cx + cell) as f32 / atlas.width as f32,
                    v1: (cy + cell) as f32 / atlas.height as f32,
                    w: cell,
                    h: cell,
                };
                batch.rect_uv(cursor, y, 8.0, 8.0, r, color);
                advance
            };
            if cursor + advance - x > max {
                break;
            }
            cursor += advance;
        }
    }
    fn galactic_deferred(
        &self,
        batch: &mut HudBatch,
        text: &str,
        x: f32,
        y: f32,
        max: f32,
        color: u32,
    ) {
        self.galactic(batch, text, x, y, max, color);
    }
    /// Where the station screen draws slot `i`, None for one it doesn't show
    /// or a mod hid (`set_screen_slot`).
    fn slot_position_any(&self, i: usize) -> Option<(f32, f32)> {
        if let Some(moved) = self.moved_slot(i) {
            return moved;
        }
        self.station_slot_position(i)
            .or_else(|| (i < 36).then(|| self.slot_position(i)))
    }

    // ---------------------------------------------------------------- tooltips

    /// `ItemStack.getTooltipLines` subset: name in rarity colour, lore,
    /// potion effects, enchantments (gray, curses red), stored enchantments, trims.
    pub(super) fn stack_tooltip(
        &self,
        stack: &ItemStack,
    ) -> Vec<(horizon_client::text::Text, u32)> {
        self.stack_tooltip_lines(stack, false, false)
    }
    /// `ItemStack.getRarity`'s colour for the name line and a `[name]` link.
    fn rarity_color(&self, stack: &ItemStack) -> u32 {
        let props = self.stations().enchantments.props(&stack.item);
        let rarity = horizon_client::item_tooltip::rarity(
            stack,
            props.map_or("common", |p| p.rarity.as_str()),
        );
        match rarity {
            "uncommon" => rgba(255, 255, 85, 255),
            "rare" => rgba(85, 255, 255, 255),
            "epic" => rgba(255, 85, 255, 255),
            _ => u32::MAX,
        }
    }
}

impl horizon_client::menu::ItemNames for Game<'_> {
    fn hover_name(&self, stack: &ItemStack) -> String {
        self.stack_hover_name(stack)
    }
}

impl Game<'_> {
    /// `ItemPart::item_name` (`Item.getName(ItemStack)`): a part-supplied name
    /// for `stack`, or `None` to keep the default (`minecraft:item_name`, else
    /// the item's own name). Costs one lookup when no part listens for the item.
    pub(in crate::game) fn part_item_name(
        &self,
        stack: &ItemStack,
    ) -> Option<horizon_client::text::Text> {
        if !mod_api::__private::item_listens(mod_api::HookId::ItemName, &stack.item) {
            return None;
        }
        let mut name = None;
        self.native_item_name(stack, &mut name);
        name
    }
    /// `ItemStack.getHoverName` as plain text: the custom name, a part's
    /// `item_name`, else vanilla's hover name (see `stations::hover_name`).
    pub(in crate::game) fn stack_hover_name(&self, stack: &ItemStack) -> String {
        if let Some(n) = stack.custom_name() {
            return n;
        }
        if let Some(name) = self.part_item_name(stack) {
            return name.plain();
        }
        stations::hover_name(&self.pack.names, stack)
    }
    /// `ItemStack.getStyledHoverName`: the custom name in italics, a part's
    /// `item_name` with its own style, else vanilla's styled hover name.
    pub(in crate::game) fn styled_stack_name(
        &self,
        stack: &ItemStack,
    ) -> horizon_client::text::Text {
        if let Some(component) = stack.data().and_then(|d| d.custom_name.as_ref()) {
            return horizon_client::entity_nbt::name_text(component).with_style(
                &horizon_client::text::Style {
                    italic: Some(true),
                    ..Default::default()
                },
            );
        }
        if let Some(name) = self.part_item_name(stack) {
            return name;
        }
        horizon_client::item_tooltip::styled_name(stack, || self.stack_hover_name(stack))
    }
    /// `ItemStack.getTooltipLines`. A `nested` stack is a crossbow's
    /// projectile: `ChargedProjectiles.addProjectileTooltip` takes its details
    /// without the name, the player and the advanced flag. `creative` is
    /// `TooltipFlag.isCreative`: a creative tab's own slot.
    fn stack_tooltip_lines(
        &self,
        stack: &ItemStack,
        nested: bool,
        creative: bool,
    ) -> Vec<(horizon_client::text::Text, u32)> {
        self.build_stack_tooltip_lines(
            stack,
            nested,
            creative,
            self.options_advanced_tooltips(),
            true,
        )
    }

    pub(in crate::game) fn item_resource_tooltip(
        &self,
        stack: &ItemStack,
        advanced: bool,
        creative: bool,
    ) -> Option<Vec<mod_api::TooltipElement>> {
        self.items().get(&stack.item)?;
        let mod_callbacks = IN_TOOLTIP_CALLBACK.with(|depth| depth.get() == 0);
        self.build_stack_tooltip_lines(stack, false, creative, advanced, mod_callbacks)
            .into_iter()
            .map(|(text, color)| {
                text.try_into_api()
                    .map(|text| mod_api::TooltipElement::Text(text, color))
            })
            .collect::<Result<Vec<_>, _>>()
            .ok()
    }

    fn build_stack_tooltip_lines(
        &self,
        stack: &ItemStack,
        nested: bool,
        creative: bool,
        advanced: bool,
        mod_callbacks: bool,
    ) -> Vec<(horizon_client::text::Text, u32)> {
        #[cfg(test)]
        TOOLTIP_BUILDS.with(|n| n.set(n.get() + 1));
        let _tooltip_callback_guard = mod_callbacks.then(TooltipCallbackGuard::enter);
        let e: &Enchantments = self.active_enchantment_definitions();
        let color = self.rarity_color(stack);
        let advanced = !nested && advanced;
        let display = horizon_client::item_tooltip::tooltip_display(stack);
        let mut lines = Vec::new();
        // `getTooltipLines`: outside a creative tab, a hidden tooltip returns before
        // `addDetailsToTooltip`, with only `OP_NBT_WARNING` when it applies. A crossbow's
        // projectile goes to `addDetailsToTooltip` directly, hidden or not.
        if !nested && !display.name_visible(creative) {
            self.push_op_warning(stack, &mut lines);
            return lines;
        }
        let shown = !nested;
        if shown {
            let name = self.styled_stack_name(stack);
            lines.push((name, color));
        }
        let translate = |k: &str| self.pack.names.display_get(k);
        // `TooltipContext.of(level).tickRate`: the level's `/tick rate`, which
        // effect durations count at, as the inventory's effect list does.
        let tick_rate = self.clock.rate();
        let push = |lines: &mut Vec<(horizon_client::text::Text, u32)>, s: String, c: u32| {
            lines.push((horizon_client::text::Text::legacy(&s), c));
        };
        let gray = rgba(170, 170, 170, 255);
        let item_info = self.items().get(&stack.item);
        // SmithingTemplateItem.appendHoverText: `Item.appendHoverText` comes
        // before the components.
        for (text, c) in horizon_client::item_tooltip::smithing_template_lines(stack, &translate) {
            push(&mut lines, text, c);
        }
        // DiscFragmentItem.appendHoverText.
        if let Some(text) = horizon_client::item_tooltip::disc_fragment_line(stack, &translate) {
            push(&mut lines, text, gray);
        }
        // HangingEntityItem.appendHoverText: a painting's variant, its title,
        // author and size, or in a creative tab "Random variant".
        if &*stack.item == "minecraft:painting" && display.shows("minecraft:painting/variant") {
            if let Some(v) = self.painting_variants().of_stack(stack) {
                for part in [&v.title, &v.author].into_iter().flatten() {
                    let text = horizon_client::component::to_text(part, &mut |_| Text::empty());
                    lines.push((text, u32::MAX));
                }
                let size = [v.width, v.height].map(|n| Text::literal(n.to_string()));
                lines.push((Text::translate("painting.dimensions", &size), u32::MAX));
            } else if creative
                && stack
                    .data()
                    .and_then(|d| d.other("minecraft:painting/variant"))
                    .is_none()
            {
                let random = Text::translate("painting.random", &[]);
                lines.push((random.with_color(horizon_client::text::GRAY), u32::MAX));
            }
        }
        // A mod item's own `Item.appendHoverText`, its parts' lines, before the components; a
        // tooltip the stack hides, and a crossbow's projectile, stay without them.
        if mod_callbacks && !nested && !lines.is_empty() {
            let mut own = Vec::new();
            self.native_tooltip(stack, &mut own);
            lines.extend(own);
        }
        // The component details, marked for the placements of the registered appenders.
        let appenders = mod_callbacks.then(mod_api::__private::tooltip_appenders);
        let appenders = appenders.as_deref().unwrap_or_default();
        let mut details = horizon_client::item_tooltip::DetailMarks::new(!appenders.is_empty());
        details.start("minecraft:tropical_fish/pattern", lines.len());
        // TropicalFish.Pattern.addToTooltip.
        for text in horizon_client::item_tooltip::tropical_fish_lines(stack, &display) {
            lines.push((text, gray));
        }
        details.start("minecraft:instrument", lines.len());
        // InstrumentComponent.addToTooltip.
        if let Some(text) =
            horizon_client::item_tooltip::instrument_line(stack, &display, &translate)
        {
            push(&mut lines, text, gray);
        }
        details.start("minecraft:map_id", lines.len());
        // MapId.addToTooltip: the saved data's lock and scale, when it is known.
        let map = stack
            .data()
            .and_then(|d| d.map_id)
            .and_then(|id| self.maps.data.get(id))
            .map(|m| (m.locked, m.scale));
        for text in
            horizon_client::item_tooltip::map_id_lines(stack, &display, advanced, map, &translate)
        {
            push(&mut lines, text, gray);
        }
        details.start("minecraft:bees", lines.len());
        // Bees.addToTooltip.
        if let Some(text) = horizon_client::item_tooltip::bees_line(stack, &display, &translate) {
            push(&mut lines, text, gray);
        }
        details.start("minecraft:container_loot", lines.len());
        // SeededContainerLoot.addToTooltip.
        if let Some(text) = horizon_client::item_tooltip::container_loot_line(
            stack, item_info, &display, &translate,
        ) {
            push(&mut lines, text, u32::MAX);
        }
        details.start("minecraft:container", lines.len());
        // ItemContainerContents.addToTooltip.
        let hover_name = |s: &ItemStack| {
            s.custom_name()
                .or_else(|| s.item_name())
                .unwrap_or_else(|| self.pack.names.display_item(&s.item))
        };
        if display.shows("minecraft:container") {
            for text in
                horizon_client::item_tooltip::container_lines(stack, &hover_name, &translate)
            {
                push(&mut lines, text, u32::MAX);
            }
        }
        details.start("minecraft:banner_patterns", lines.len());
        // BannerPatternLayers.addToTooltip: up to six layer names.
        if display.shows("minecraft:banner_patterns") {
            for layer in horizon_client::banner::tooltip_layers(stack).iter().take(6) {
                let key = self.active_banners().layer_key(layer);
                push(
                    &mut lines,
                    self.translate_with_fallback(&key, &key),
                    rgba(170, 170, 170, 255),
                );
            }
        }
        details.start("minecraft:pot_decorations", lines.len());
        // PotDecorations.addToTooltip.
        for text in horizon_client::item_tooltip::pot_decoration_lines(stack, &display, &translate)
        {
            push(&mut lines, text, gray);
        }
        details.start("minecraft:written_book_content", lines.len());
        // WrittenBookContent.addToTooltip.
        for text in horizon_client::item_tooltip::written_book_lines(stack, &display, &translate) {
            push(&mut lines, text, gray);
        }
        details.start("minecraft:charged_projectiles", lines.len());
        // ChargedProjectiles.addToTooltip: each run of equal projectiles, then
        // the projectile's own details indented under it.
        if display.shows("minecraft:charged_projectiles") {
            let charged = stack.data().map_or(&[][..], |d| &d.charged[..]);
            for run in charged.chunk_by(|a, b| a.same_item_same_components(b)) {
                let projectile = &run[0];
                let name = self.stack_hover_name(projectile);
                let line = if run.len() == 1 {
                    // `getDisplayName`: `[name]` in the rarity colour.
                    let mut shown = horizon_client::text::Text::literal(format!("[{name}]"))
                        .with_color(rgb_of(self.rarity_color(projectile)));
                    if projectile.custom_name().is_some() {
                        shown = shown.italic();
                    }
                    horizon_client::text::format_translation(
                        &self.translate_with_fallback(
                            "item.minecraft.crossbow.projectile.single",
                            "Projectile: %s",
                        ),
                        &[shown],
                    )
                } else {
                    horizon_client::text::format_translation(
                        &self.translate_with_fallback(
                            "item.minecraft.crossbow.projectile.multiple",
                            "Projectile: %s x %s",
                        ),
                        &[
                            horizon_client::text::Text::literal(run.len().to_string()),
                            horizon_client::text::Text::literal(name),
                        ],
                    )
                };
                lines.push((line, u32::MAX));
                for (text, c) in
                    self.build_stack_tooltip_lines(projectile, true, false, false, mod_callbacks)
                {
                    // `literal("  ").append(line).withStyle(GRAY)`: the line's
                    // own colours win over the gray.
                    let rgb = if c == u32::MAX {
                        horizon_client::text::GRAY
                    } else {
                        rgb_of(c)
                    };
                    let indented = horizon_client::text::Text::literal("  ")
                        .append(text)
                        .with_color(rgb);
                    lines.push((indented, u32::MAX));
                }
            }
        }
        details.start("minecraft:fireworks", lines.len());
        // Fireworks / FireworkExplosion.addToTooltip.
        for text in horizon_client::item_tooltip::firework_lines(stack, &translate) {
            push(&mut lines, text, rgba(170, 170, 170, 255));
        }
        details.start("minecraft:potion_contents", lines.len());
        if display.shows("minecraft:potion_contents")
            && (stack.item.ends_with("potion") || &*stack.item == "minecraft:tipped_arrow")
        {
            let scale = match &*stack.item {
                "minecraft:lingering_potion" => 0.25,
                "minecraft:tipped_arrow" => 0.125,
                _ => 1.0,
            };
            // PotionContents.getPotionDescription: the effect names are
            // translatable, read in the selected language like every other line.
            for (text, cat) in brewing::tooltip(stack, scale, tick_rate, &translate) {
                let c = match cat {
                    brewing::Category::Beneficial => rgba(85, 85, 255, 255),
                    brewing::Category::Harmful => rgba(255, 85, 85, 255),
                    brewing::Category::Neutral => rgba(170, 170, 170, 255),
                };
                push(&mut lines, text, c);
            }
            // The attribute modifiers of the effects (`When Applied:`).
            for (text, c) in horizon_client::item_tooltip::potion_modifier_lines(stack, &translate)
            {
                push(&mut lines, text, c);
            }
        }
        details.start("minecraft:jukebox_playable", lines.len());
        // JukeboxPlayable.addToTooltip.
        if let Some(text) =
            horizon_client::item_tooltip::jukebox_line(stack, item_info, &display, &translate)
        {
            push(&mut lines, text, gray);
        }
        details.start("minecraft:trim", lines.len());
        if display.shows("minecraft:trim")
            && let Some((material, pattern)) = stack
                .data()
                .and_then(|d| d.trim.as_ref())
                .and_then(horizon_client::item_data::trim::named)
        {
            push(
                &mut lines,
                translate("item.minecraft.smithing_template.upgrade")
                    .unwrap_or_else(|| "Upgrade:".to_owned()),
                rgba(170, 170, 170, 255),
            );
            let short = |s: &str| s.trim_start_matches("minecraft:").to_owned();
            let p = translate(&format!("trim_pattern.minecraft.{}", short(pattern)))
                .unwrap_or_else(|| short(pattern));
            let m = translate(&format!("trim_material.minecraft.{}", short(material)))
                .unwrap_or_else(|| short(material));
            push(&mut lines, format!(" {p}"), rgba(170, 170, 170, 255));
            push(&mut lines, format!(" {m}"), rgba(170, 170, 170, 255));
        }
        details.start("minecraft:stored_enchantments", lines.len());
        if display.shows("minecraft:stored_enchantments") {
            for (text, curse) in e.tooltip_text(stack.stored_enchantments()) {
                lines.push((
                    text,
                    if curse {
                        rgba(255, 85, 85, 255)
                    } else {
                        rgba(170, 170, 170, 255)
                    },
                ));
            }
        }
        details.start("minecraft:enchantments", lines.len());
        if display.shows("minecraft:enchantments") {
            for (text, curse) in e.tooltip_text(stack.enchantments()) {
                lines.push((
                    text,
                    if curse {
                        rgba(255, 85, 85, 255)
                    } else {
                        rgba(170, 170, 170, 255)
                    },
                ));
            }
        }
        details.start("minecraft:dyed_color", lines.len());
        // DyedItemColor.addToTooltip.
        if let Some((text, italic)) =
            horizon_client::item_tooltip::dyed_line(stack, &display, advanced, &translate)
        {
            let text = horizon_client::text::Text::legacy(&text);
            lines.push((if italic { text.italic() } else { text }, gray));
        }
        details.start("minecraft:profile", lines.len());
        // ResolvableProfile.Dynamic.addToTooltip.
        if let Some(text) =
            horizon_client::item_tooltip::dynamic_profile_line(stack, &display, &translate)
        {
            push(&mut lines, text, gray);
        }
        details.start("minecraft:lore", lines.len());
        // ItemLore.addToTooltip: after the enchantments, before the attributes
        // (ItemStack.addDetailsToTooltip).
        if display.shows("minecraft:lore") {
            for text in horizon_client::item_tooltip::lore_texts(stack) {
                lines.push((text, u32::MAX));
            }
        }
        details.start("minecraft:sulfur_cube_content", lines.len());
        // SulfurCubeContent.addToTooltip.
        if let Some(text) =
            horizon_client::item_tooltip::sulfur_cube_line(stack, &display, &translate)
        {
            lines.push((text, u32::MAX));
        }
        details.start("minecraft:attribute_modifiers", lines.len());
        let modifiers_shown = display.shows("minecraft:attribute_modifiers");
        let (modifier_lines, added) = self.stack_attribute_tooltip(
            stack,
            modifiers_shown,
            nested,
            advanced,
            creative,
            mod_callbacks,
        );
        for (text, c) in modifier_lines {
            push(&mut lines, text, c);
        }
        lines.extend(added);
        details.start("minecraft:intangible_projectile", lines.len());
        // ItemStack.INTANGIBLE_TOOLTIP.
        if let Some(text) =
            horizon_client::item_tooltip::intangible_line(stack, &display, &translate)
        {
            push(&mut lines, text, gray);
        }
        details.start("minecraft:unbreakable", lines.len());
        // ItemStack.UNBREAKABLE_TOOLTIP.
        if let Some(text) =
            horizon_client::item_tooltip::unbreakable_line(stack, &display, &translate)
        {
            push(&mut lines, text, rgba(85, 85, 255, 255));
        }
        // SignText.FRONT_TEXT and BACK_TEXT.
        for (component, title) in [
            ("minecraft:sign_text_front", "sign.front_text"),
            ("minecraft:sign_text_back", "sign.back_text"),
        ] {
            details.start(component, lines.len());
            lines.extend(horizon_client::item_tooltip::sign_text_lines(
                stack, component, title, &display, &translate,
            ));
        }
        details.start("minecraft:ominous_bottle_amplifier", lines.len());
        // OminousBottleAmplifier.addToTooltip.
        if let Some((text, c)) = horizon_client::item_tooltip::ominous_bottle_line(
            stack, &display, tick_rate, &translate,
        ) {
            push(&mut lines, text, c);
        }
        details.start("minecraft:suspicious_stew_effects", lines.len());
        // SuspiciousStewEffects.addToTooltip: the creative flag, which vanilla
        // sets for the creative screen's own slots, as `name_visible` above.
        for (text, c) in horizon_client::item_tooltip::stew_lines(
            stack, creative, &display, tick_rate, &translate,
        ) {
            push(&mut lines, text, c);
        }
        details.start("minecraft:block_state", lines.len());
        // BlockItemStateProperties.addToTooltip.
        if let Some(text) = horizon_client::item_tooltip::honey_line(stack, &display, &translate) {
            push(&mut lines, text, gray);
        }
        details.start("minecraft:entity_data", lines.len());
        // TypedEntityData.addToTooltip: a spawn egg of a type disallowed in Peaceful.
        if let Some(text) = horizon_client::item_tooltip::spawn_egg_peaceful_line(
            stack,
            world_items!(self).get(&stack.item),
            self.ui.difficulty == 0,
            &display,
            &|id| self.entity_allowed_in_peaceful(id),
            &translate,
        ) {
            push(&mut lines, text, rgba(255, 85, 85, 255));
        }
        details.start("minecraft:block_entity_data", lines.len());
        // Spawner.appendHoverText: what a spawner or trial spawner item spawns.
        if display.shows("minecraft:block_entity_data")
            && matches!(
                &*stack.item,
                "minecraft:spawner" | "minecraft:trial_spawner"
            )
        {
            let gray = rgba(170, 170, 170, 255);
            // `EntityType.CODEC` against the registry: the prepared entity
            // types (loaded on the first block-entity tick), a content
            // type in the mob registry, and — until the registry loads —
            // any well-formed id, as vanilla's always-present registry
            // would answer for the types it knows.
            match block_entity_item::spawner_entity(stack, |id| {
                !self.entity_types_loaded()
                    || self.exported_entity_type_exists(id)
                    || self.res.mob_types().get(id).is_some()
            }) {
                Some(id) => {
                    let key = format!("entity.{}", id.replacen(':', ".", 1));
                    push(&mut lines, self.translate_with_fallback(&key, &id), gray);
                }
                None => {
                    push(&mut lines, String::new(), u32::MAX);
                    let desc1 = self.translate_with_fallback(
                        "block.minecraft.spawner.desc1",
                        "Interact with Spawn Egg:",
                    );
                    push(&mut lines, desc1, gray);
                    let desc2 = self
                        .translate_with_fallback("block.minecraft.spawner.desc2", "Sets Mob Type");
                    push(&mut lines, format!(" {desc2}"), rgba(85, 85, 255, 255));
                }
            }
        }
        // AdventureModePredicate.addToTooltip under its header, for
        // can_break and then can_place_on. A block tag's blocks are listed by
        // id, as this side keeps tags unordered.
        for (text, c) in horizon_client::item_tooltip::adventure_lines(
            stack,
            &display,
            &|tag| {
                let mut blocks: Vec<String> = self
                    .items()
                    .block_tags
                    .get(tag)
                    .map(|s| s.iter().cloned().collect())
                    .unwrap_or_default();
                blocks.sort();
                blocks
            },
            &translate,
        ) {
            push(&mut lines, text, c);
        }
        details.end(lines.len());
        if display.shows("minecraft:damage")
            && advanced
            && let Some((left, max)) = stations::durability(self.items(), stack)
        {
            // `item.durability`, in the selected language.
            lines.push((
                horizon_client::text::Text::translate(
                    "item.durability",
                    &[
                        horizon_client::text::Text::literal(left.to_string()),
                        horizon_client::text::Text::literal(max.to_string()),
                    ],
                ),
                u32::MAX,
            ));
        }
        // ItemStack.addDetailsToTooltipTail: with advanced tooltips the item id
        // and how many components the stack has.
        if advanced {
            let dark_gray = rgba(85, 85, 85, 255);
            push(&mut lines, stack.item.to_string(), dark_gray);
            let count = horizon_client::item_tooltip::component_count(stack, item_info);
            if count > 0 {
                let text = self.translate_with_fallback("item.components", "%s component(s)");
                push(
                    &mut lines,
                    text.replacen("%s", &count.to_string(), 1),
                    dark_gray,
                );
            }
        }
        // ItemStack.DISABLED_ITEM_TOOLTIP: after the advanced lines, before
        // the op warning. A nested projectile has no player, so neither
        // line shows for it, as in vanilla.
        if !nested {
            let enabled_features = self
                .remote
                .as_ref()
                .map_or(&self.level.enabled_features, |remote| &remote.features);
            if let Some(text) =
                horizon_client::item_tooltip::disabled_line(enabled_features, &translate)
            {
                push(&mut lines, text, rgba(255, 85, 85, 255));
            }
            self.push_op_warning(stack, &mut lines);
        }
        // RegisterTooltipAppendersEvent: each registered appender's lines, where its placement puts them.
        if !appenders.is_empty() {
            let context = mod_api::TooltipAppendContext {
                player: self.own_uuid(),
                player_entity_id: self.own_entity_id(),
                advanced,
                creative,
                nested,
            };
            horizon_client::item_tooltip::add_appender_lines(
                &mut lines,
                &details,
                stack,
                item_info,
                |appender, stack, out| {
                    if let Ok(stack) = stack.try_into_api() {
                        let mut added = Vec::new();
                        appender.append(self, &stack, &context, &mut added);
                        let converted: Result<Vec<_>, mod_api::text::TextFormError> = added
                            .into_iter()
                            .map(|(text, color)| Ok((text.try_into_engine(&())?, color)))
                            .collect();
                        if let Ok(converted) = converted {
                            out.extend(converted);
                        }
                    }
                },
                appenders
                    .iter()
                    .map(|p| (p.component(), p.placement(), p.enabled(), p.appender())),
            );
        }
        // ItemTooltipEvent, once the tooltip vanilla shows is complete.
        if mod_callbacks
            && shown
            && mod_api::__private::listened(mod_api::HookId::ItemTooltip)
            && let Ok(stack) = stack.try_into_api()
        {
            let display = mod_api::item::item_tooltip::TooltipDisplay::for_stack(&stack);
            let Ok(mut api_lines) = lines.try_into_api() else {
                return lines;
            };
            self.native_item_tooltip(mod_api::__private::ItemTooltipCall {
                player: self.own_uuid(),
                player_entity_id: self.own_entity_id(),
                stack: &stack,
                display: &display,
                advanced,
                creative,
                lines: &mut api_lines,
            });
            if let Ok(converted) = api_lines.try_into_engine(&()) {
                lines = converted;
            }
        }
        lines
    }
    /// An open stonecutter that listed before the server's table was
    /// complete lists again from it now, from the input it holds, with none
    /// selected (`Stonecutter::relists`). Its slots stay as the server set them.
    pub(in crate::game) fn relist_stonecutter(&mut self) {
        let Some(mut s) = self.station.take() else {
            return;
        };
        s.relist_stonecutter(&self.menu_env());
        self.station = Some(s);
    }
    /// `ItemStack.OP_NBT_WARNING`, when `BlockItem` or `SpawnEggItem`
    /// `.shouldPrintOpWarning` holds for a player with game master permission.
    /// The first line is bold.
    fn push_op_warning(
        &self,
        stack: &ItemStack,
        lines: &mut Vec<(horizon_client::text::Text, u32)>,
    ) {
        if self.ui.registries.permission >= 2
            && (self
                .items()
                .get(&stack.item)
                .is_some_and(|i| i.block.is_some())
                && block_entity_item::op_warning(stack)
                || block_entity_item::spawn_egg_op_warning_with(
                    stack,
                    self.items().get(&stack.item),
                ))
        {
            for (i, (key, fallback)) in [
                ("item.op_warning.line1", "Warning:"),
                (
                    "item.op_warning.line2",
                    "Use of this item might lead to command execution.",
                ),
                (
                    "item.op_warning.line3",
                    "Do not use unless you know the exact contents!",
                ),
            ]
            .into_iter()
            .enumerate()
            {
                let text = horizon_client::text::Text::legacy(
                    &self.translate_with_fallback(key, fallback),
                );
                lines.push((
                    if i == 0 { text.bold() } else { text },
                    rgba(255, 85, 85, 255),
                ));
            }
        }
    }
    /// Menu state for the control socket.
    pub(super) fn station_info(&self) -> serde_json::Value {
        let Some(s) = self.station.as_ref() else {
            return match self.container_kind() {
                Some(BlockEntity::Brewing(b)) => {
                    serde_json::json!({ "brew_time": b.brew_time, "fuel": b.fuel })
                }
                _ => serde_json::Value::Null,
            };
        };
        serde_json::json!({
            "costs": s.offers.costs,
            "clues": s.offers.clues.iter().map(|c| c.as_ref().map(|(e, l)| format!("{e} {l}"))).collect::<Vec<_>>(),
            "bookcases": s.bookcases,
            "anvil_cost": s.anvil.cost,
            "result": s.result.as_ref().map(|r| format!("{} x{}", r.item, r.count)),
            // A server's choice has no recipe id: its result item stands in.
            "recipes": s.stone.recipes.iter().map(|r| if r.id.is_empty() { r.result.item.to_string() } else { r.id.clone() }).collect::<Vec<_>>(),
            "selected": s.selected,
        })
    }
    /// Options.advancedItemTooltips (F3+H).
    pub(super) fn options_advanced_tooltips(&self) -> bool {
        self.settings.file.bool("advancedItemTooltips")
    }
    /// `TooltipRenderUtil`: dark box with the purple border, first line spaced.
    pub(super) fn draw_tooltip_lines<T: Clone + Into<horizon_client::text::Text>>(
        &self,
        batch: &mut HudBatch,
        lines: &[(T, u32)],
        x: f32,
        y: f32,
    ) {
        if lines.is_empty() {
            return;
        }
        let lines = Self::resolved(lines);
        let screen = (batch.width, batch.height);
        let Some(at) = self.tooltip_pre(batch, None, &lines, &[], (x, y), screen) else {
            return;
        };
        let atlas = &self.gui.atlas;
        let (x, y, w, h) = Self::tooltip_geometry(atlas, &lines, at, screen, [0.0; 2]);
        let (scale, offset) = self.tooltip_transform(None, [x, y, w, h], screen);
        batch.draw_transformed([x, y], scale, offset, |batch| {
            self.tooltip_box(batch, None, x, y, w, h);
            Self::tooltip_text(batch, atlas, &lines, x, y);
        });
    }
    /// A tooltip's lines with their legacy codes resolved and their colours.
    fn resolved<T: Clone + Into<horizon_client::text::Text>>(
        lines: &[(T, u32)],
    ) -> Vec<(horizon_client::text::Text, u32)> {
        lines
            .iter()
            .map(|(text, color)| {
                let text: horizon_client::text::Text = text.clone().into();
                (text.resolve_legacy(), *color)
            })
            .collect()
    }
    /// The tooltip's text's top-left corner and the box's size: beside the
    /// cursor, kept on screen. `extra` is [minimum width, height after the text].
    pub(super) fn tooltip_geometry(
        atlas: &horizon_client::hud::HudAtlas,
        lines: &[(horizon_client::text::Text, u32)],
        (x, y): (f32, f32),
        (width, height): (f32, f32),
        extra: [f32; 2],
    ) -> (f32, f32, f32, f32) {
        let w = lines
            .iter()
            .map(|(t, _)| atlas.font.width_text(t))
            .fold(0.0, f32::max)
            .max(extra[0]);
        let text_h = match lines.len() {
            0 => 0.0,
            1 => 8.0,
            n => 8.0 + 2.0 + (n - 1) as f32 * 10.0,
        };
        let h = text_h + extra[1];
        let (w, h) = (w.ceil(), h.ceil());
        let (x, y) = tooltip_position((x, y), (width, height), (w, h));
        (x, y, w, h)
    }
    /// The box around a tooltip's contents at `x`, `y`, `w` × `h`: solid fills, or the
    /// background and frame sprites of the tooltip style a mod names.
    pub(super) fn tooltip_box(
        &self,
        batch: &mut HudBatch,
        stack: Option<&ItemStack>,
        x: f32,
        y: f32,
        w: f32,
        h: f32,
    ) {
        let (mut background, mut border_top, mut border_bottom) =
            (0xf0100010, 0x505000ff, 0x5028007f);
        let mut texture = None;
        self.native_render_tooltip_texture(
            stack,
            &mut texture,
            &mut background,
            &mut border_top,
            &mut border_bottom,
        );
        tooltip::draw_tooltip_box(
            batch,
            &self.gui.atlas,
            self.items(),
            stack,
            texture.as_ref(),
            [background, border_top, border_bottom],
            [x, y, w, h],
        );
    }
    pub(super) fn tooltip_text(
        batch: &mut HudBatch,
        atlas: &horizon_client::hud::HudAtlas,
        lines: &[(horizon_client::text::Text, u32)],
        x: f32,
        y: f32,
    ) {
        let mut ty = y;
        for (i, (text, color)) in lines.iter().enumerate() {
            batch.text_styled(atlas, text, x, ty, *color, true);
            ty += if i == 0 { 12.0 } else { 10.0 };
        }
    }
    /// `ClientBundleTooltip.extractSelectedItemTooltip`: the selected item's
    /// name in a box of its own, centred over the grid (less 12) and 15 above
    /// the component, placed by `DefaultTooltipPositioner` (+12, -12, kept on
    /// screen). `x`, `y` and `w` are the component's.
    fn draw_bundle_selected_name(
        &self,
        batch: &mut HudBatch,
        layout: &horizon_client::bundle::TooltipLayout,
        x: f32,
        y: f32,
        w: f32,
    ) {
        let Some((_, stack)) = layout.selected.and_then(|i| layout.slots.get(i)) else {
            return;
        };
        let name = self.styled_stack_name(stack);
        let lines = Self::resolved(&[(name, self.rarity_color(stack))]);
        let atlas = &self.gui.atlas;
        let tw = atlas.font.width_text(&lines[0].0);
        let center = x + (w / 2.0).floor() - 12.0;
        let mut px = center - (tw / 2.0).floor() + 12.0;
        let mut py = y - 15.0 - 12.0;
        if px + tw > batch.width {
            px = (px - 24.0 - tw).max(4.0);
        }
        if py + 8.0 + 3.0 > batch.height {
            py = batch.height - 8.0 - 3.0;
        }
        self.tooltip_box(batch, Some(stack), px, py, tw, 8.0);
        Self::tooltip_text(batch, atlas, &lines, px, py);
    }
    /// `ClientBundleTooltip.extractImage`: the slots, the count past them and
    /// the progress bar.
    fn draw_bundle_tooltip(
        &mut self,
        batch: &mut HudBatch,
        layout: &horizon_client::bundle::TooltipLayout,
    ) {
        for (i, (at, stack)) in layout.slots.iter().enumerate() {
            let selected = layout.selected == Some(i);
            let sprite = |name: &str| format!("gui/sprites/container/bundle/{name}");
            // Each draw takes the atlas on its own: the item's needs `&mut self`.
            horizon_client::ui::nine_slice(
                batch,
                &self.gui.atlas,
                &sprite(if selected {
                    "slot_highlight_back"
                } else {
                    "slot_background"
                }),
                at[0],
                at[1],
                24.0,
                24.0,
                u32::MAX,
            );
            let stack = stack.clone();
            let [x, y] = *at;
            self.draw_item(batch, &stack, x + 4.0, y + 4.0);
            if selected {
                horizon_client::ui::nine_slice(
                    batch,
                    &self.gui.atlas,
                    &sprite("slot_highlight_front"),
                    x,
                    y,
                    24.0,
                    24.0,
                    u32::MAX,
                );
            }
        }
        let atlas = &self.gui.atlas;
        if let Some((at, hidden)) = layout.overflow {
            let label = horizon_client::text::Text::literal(format!("+{hidden}"));
            let w = atlas.font.width_text(&label);
            batch.text_styled(
                atlas,
                &label,
                at[0] + 12.0 - (w / 2.0).floor(),
                at[1] + 10.0,
                u32::MAX,
                true,
            );
        }
        if let Some((at, description)) = layout
            .empty_description
            .zip(Some("item.minecraft.bundle.empty.description"))
        {
            let text = horizon_client::text::Text::translate(description, &[]);
            let mut ty = at[1];
            for line in atlas.font.split_lines(&text, layout.width) {
                batch.text_styled(atlas, &line.0, at[0], ty, 0xFFAA_AAAA, false);
                ty += 9.0;
            }
        }
        let [bx, by] = layout.bar;
        let fill_sprite = if layout.full {
            "gui/sprites/container/bundle/bundle_progressbar_full"
        } else {
            "gui/sprites/container/bundle/bundle_progressbar_fill"
        };
        horizon_client::ui::nine_slice(
            batch,
            atlas,
            fill_sprite,
            bx + 1.0,
            by,
            layout.fill,
            13.0,
            u32::MAX,
        );
        horizon_client::ui::nine_slice(
            batch,
            atlas,
            "gui/sprites/container/bundle/bundle_progressbar_border",
            bx,
            by,
            96.0,
            13.0,
            u32::MAX,
        );
        if let Some(key) = layout.label {
            let label = horizon_client::text::Text::translate(key, &[]);
            let w = atlas.font.width_text(&label);
            batch.text_styled(
                atlas,
                &label,
                bx + 48.0 - (w / 2.0).floor(),
                by + 3.0,
                u32::MAX,
                true,
            );
        }
    }
    /// `AbstractContainerScreen.showTooltipWithItemInHand`: a hovered stack's
    /// tooltip shows while a stack is carried only when its image says so, as
    /// a bundle's contents do (`ClientBundleTooltip`).
    pub(super) fn tooltip_with_carried(&self, stack: &ItemStack) -> bool {
        self.carried.is_none()
            || (horizon_client::item_tooltip::tooltip_display(stack)
                .shows("minecraft:bundle_contents")
                && horizon_client::bundle::Contents::of(self.items(), stack).is_some())
    }
    /// Hovered-slot tooltip on the plain inventory, crafting and container screens.
    pub(super) fn draw_slot_tooltip(&mut self, batch: &mut HudBatch) {
        let cursor = self.cursor.pixel();
        let Some(slot) = self.slot_at(batch, cursor.0, cursor.1) else {
            return;
        };
        // The recipe book's tooltip is drawn after the slot's own, so a ghost wins.
        if let Some(ghost) = self.ghost_stack(slot) {
            self.draw_stack_tooltip(batch, &ghost, cursor.0, cursor.1);
            return;
        }
        let stack = self.slot_view(slot);
        if self.carried.is_some() && !stack.as_ref().is_some_and(|s| self.tooltip_with_carried(s)) {
            return;
        }
        if let Some(stack) = stack {
            if slot
                .checked_sub(300)
                .is_some_and(|slot| self.playing_next_slot() == Some(slot))
            {
                // `JukeboxScreen.createSlotTooltip`.
                let mut lines = self.stack_tooltip(&stack);
                lines.push((
                    horizon_client::text::Text::tr("record.playingNext", &[]),
                    u32::MAX,
                ));
                self.draw_item_tooltip(batch, &stack, lines, cursor, true);
                return;
            }
            let lines = self.hovered_slot_lines(&stack);
            if !lines.is_empty()
                || horizon_client::item_tooltip::tooltip_display(&stack).name_visible(false)
            {
                self.draw_item_tooltip(batch, &stack, lines, cursor, true);
            }
        } else if let Some(text) = self.crafter_tooltip(slot) {
            self.draw_tooltip_lines(
                batch,
                &[(horizon_client::text::Text::literal(text), u32::MAX)],
                cursor.0,
                cursor.1,
            );
        }
    }

    // ---------------------------------------------------------------- brewing stand

    /// `BrewingStandBlockEntity.serverTick` of the brewing stand at `pos`, in
    /// its place among the level's block entity tickers.
    pub(super) fn tick_brewing_stand(
        &mut self,
        pos: (i32, i32, i32),
    ) -> horizon_client::Result<()> {
        if matches!(self.world.block_entities.get(&pos), Some(BlockEntity::Brewing(b))
            if b.items.iter().flatten().any(|stack| self.quarantine_holds(stack)))
        {
            return Ok(());
        }
        let fuel = self.brewing_fuel_remainder(pos);
        let Some(BlockEntity::Brewing(b)) = self.world.block_entities.get_mut(&pos) else {
            return Ok(());
        };
        let was_idle = b.brew_time <= 0;
        // `serverTick` takes the fuel item only while the stand has no fuel
        // uses left, which `out.fuel_taken` reports.
        let fuel_item = b.items[4].as_ref().map(|s| s.item.clone());
        let (mut out, due) = b.tick_to_brew(
            &world_stations!(self).brewing,
            world_items!(self),
            world_providers!(self),
            &|s| fuel.resolve(world_items!(self), s),
        );
        let started = was_idle && b.brew_time > 0;
        let ingredient = started.then(|| b.ingredient.clone()).flatten();
        let hooked = !mod_api::__private::mods().is_empty();
        let stacks = (due && hooked).then(|| b.items.clone());
        let at = [pos.0, pos.1, pos.2];
        let mut post = false;
        if due {
            // `doBrew`, with PotionBrewEvent.Pre before it and .Post after.
            let asked = stacks.map(|mut stacks| {
                let mut cancel = false;
                self.native_potion_brew_pre(at, &mut stacks, &mut cancel);
                (stacks, cancel)
            });
            // A cancelled Pre fires Post itself, with the slots the mods left.
            let cancelled = matches!(asked, Some((_, true)));
            let rest = self.brewing_ingredient_remainder(pos, cancelled);
            let Some(BlockEntity::Brewing(b)) = self.world.block_entities.get_mut(&pos) else {
                return Ok(());
            };
            let brewing = &world_stations!(self).brewing;
            b.brew_after_pre(asked, brewing, &|_| rest.clone(), &mut out);
            self.world.mark_dirty((pos.0 >> 4, pos.2 >> 4));
            post = hooked && (out.brewed || cancelled);
        }
        if out.fuel_taken
            && let Some(item) = fuel_item
        {
            self.native_brewing_fuel(at, &item);
        }
        if let Some(ingredient) = ingredient {
            self.native_brewing_start(at, &ingredient);
        }
        if !was_idle || started || out != brewing::BrewTick::default() {
            self.container_changed(pos);
        }
        let (x, y, z) = pos;
        // `doBrew` drops the ingredient's remainder through
        // `Containers.dropItemStack`, before the brew's level event: no
        // `block_drops` test and no pickup delay.
        for d in std::mem::take(&mut out.drops) {
            self.drop_item_stack_containers(at, d);
        }
        if out.brewed {
            self.native_brewing_complete(at);
            self.play_at("minecraft:block.brewing_stand.brew", at, 1.0, 1.0);
        }
        // PotionBrewEvent.Post ends `doBrew`, after its sound and the
        // ingredient's remainder; the bottles' block state follows it.
        if post && let Some(BlockEntity::Brewing(b)) = self.world.block_entities.get(&pos) {
            let mut stacks = b.items.clone();
            self.native_potion_brew_post(at, &mut stacks);
            if let Some(BlockEntity::Brewing(b)) = self.world.block_entities.get_mut(&pos) {
                b.items = stacks;
            }
        }
        let Some(BlockEntity::Brewing(b)) = self.world.block_entities.get_mut(&pos) else {
            return Ok(());
        };
        b.sync_bottles(&mut out);
        if out != brewing::BrewTick::default() {
            self.world.mark_dirty((x >> 4, z >> 4));
            if let Some(bottles) = out.bottles {
                let state = self.world.block(x, y, z);
                if let Some(mut s) = self.pack.assets.registry.state(state).cloned()
                    && AsRef::<str>::as_ref(&s.name) == "minecraft:brewing_stand"
                {
                    for (i, has) in bottles.iter().enumerate() {
                        s.properties
                            .insert(format!("has_bottle_{i}"), has.to_string());
                    }
                    if let Ok(id) = self.pack.assets.registry.resolve(&s) {
                        self.level_set_with_flags(
                            [x, y, z],
                            id,
                            horizon_world::level::flags::UPDATE_CLIENTS,
                        )?;
                    }
                }
            }
        }
        if matches!(self.world.block_entities.get(&pos), Some(BlockEntity::Brewing(b)) if b.idle())
        {
            self.world.block_entities.sleep(pos);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use mod_api::{ItemTooltipEvent, ModEntry, Mods};
    use std::sync::{Arc, atomic::Ordering};

    #[test]
    #[ignore = "daily"]
    fn anvil_subscriber_probe_and_answer_cache() {
        use mod_api::{self, AnvilUpdateEvent, Flow, HookId, Hooks, HostSide};
        use std::sync::atomic::AtomicUsize;

        struct DefaultMod;
        #[mod_api::__subscriptions]
        impl Hooks for DefaultMod {}
        struct Listener(Arc<AtomicUsize>);
        #[mod_api::__subscriptions]
        impl Hooks for Listener {
            fn anvil_update(&self, _: HostSide<'_>, event: &mut AnvilUpdateEvent<'_>) -> Flow {
                self.0.fetch_add(1, Ordering::Relaxed);
                event.update.xp_cost = -7;
                Flow::Continue
            }
        }
        let defaults = vec![ModEntry::new("default", Box::new(DefaultMod))].into();
        mod_platform::testing::with_mods(defaults, || {
            super::super::native_entity_refs::tests::with_game(|game| {
                let mut station = super::Station::new(super::Kind::Anvil, [0; 3]);
                station.inputs[0] = Some(super::ItemStack::new("minecraft:iron_sword", 1));
                assert!(!mod_api::__private::listened(HookId::AnvilUpdate));
                game.update_anvil_answer(&mut station, "first".into());
                assert!(station.anvil_answer.is_none());
                game.update_anvil_answer(&mut station, "second".into());
                assert!(station.anvil_answer.is_none());
            });
        });
        let calls = Arc::new(AtomicUsize::new(0));
        let mods = vec![ModEntry::new("listener", Box::new(Listener(calls.clone())))].into();
        mod_platform::testing::with_mods(mods, || {
            super::super::native_entity_refs::tests::with_game(|game| {
                let mut station = super::Station::new(super::Kind::Anvil, [0; 3]);
                station.inputs[0] = Some(super::ItemStack::new("minecraft:iron_sword", 1));
                game.update_anvil_answer(&mut station, "first".into());
                assert_eq!(station.anvil.cost, -7);
                station.anvil.cost = 1;
                game.update_anvil_answer(&mut station, "first".into());
                assert_eq!(station.anvil.cost, -7, "cached listener answer is signed");
                game.update_anvil_answer(&mut station, "second".into());
                assert_eq!(station.anvil.cost, -7);
                assert_eq!(calls.load(Ordering::Relaxed), 2);
                assert!(mod_api::__private::listened(HookId::AnvilUpdate));
            });
        });
    }

    /// `AnvilScreen.slotChanged` calls `setFocused(name)`: when the input
    /// slot changes, the rename box takes the focus and the recipe book's
    /// search box loses it, so typed keys go to the rename box.
    #[test]
    #[ignore = "daily"]
    fn a_changed_anvil_input_takes_focus_from_the_recipe_search() {
        super::super::native_entity_refs::tests::with_game(|game| {
            let mut station = super::Station::new(super::Kind::Anvil, [0; 3]);
            station.rename.focused = false;
            station.inputs[0] = Some(super::ItemStack::new("minecraft:diamond_sword", 1));
            game.station = Some(station);
            let mut search = horizon_client::ui::EditBox::new(0.0, 0.0, 81.0, 14.0);
            search.focused = true;
            game.recipe_ui.search = Some(search);
            game.station_after_input();
            let station = game.station.as_ref().unwrap();
            assert!(station.rename.focused);
            assert!(!game.recipe_ui.search.as_ref().unwrap().focused);
        });
    }

    #[test]
    #[ignore = "daily"]
    fn a_mods_anvil_menu_runs_the_anvil_update_listeners() {
        use mod_api::{
            self, AnvilUpdateEvent, AnvilUpdateInputs, Flow, Hooks, HostSide, ItemStack, PlayerRef,
        };
        use std::sync::{Mutex, atomic::AtomicBool};

        let api_stack = |id: &str, count: u32| -> ItemStack {
            crate::game::api_values::test_snapshot(&super::ItemStack::new(id, count))
        };

        struct FirstListener {
            target: Arc<Mutex<Option<PlayerRef>>>,
            cancel: Arc<AtomicBool>,
            seen: Arc<Mutex<Vec<(u128, i32, [i32; 3], Option<PlayerRef>)>>>,
            reentrant_returned_none: Arc<AtomicBool>,
            replacement: Arc<Mutex<Option<ItemStack>>>,
        }
        #[mod_api::__subscriptions]
        impl Hooks for FirstListener {
            fn anvil_update(
                &self,
                mut host: HostSide<'_>,
                event: &mut AnvilUpdateEvent<'_>,
            ) -> Flow {
                let acting = match &host {
                    HostSide::Server(server) => server.players().acting_player(),
                    HostSide::Client(_) => None,
                };
                self.seen.lock().unwrap().push((
                    event.player,
                    event.player_entity_id,
                    event.pos,
                    acting,
                ));
                // Re-entrant call from inside an anvil_update listener must return None.
                if let Some(player) = *self.target.lock().unwrap() {
                    let reentrant = AnvilUpdateInputs {
                        left: event.update.left.clone(),
                        right: event.update.right.clone(),
                        name: event.update.name.clone(),
                        output: event.update.output.clone(),
                        xp_cost: event.update.xp_cost,
                        material_cost: event.update.material_cost,
                    };
                    let inner = player.anvil_update(host.reborrow(), event.pos, &reentrant);
                    self.reentrant_returned_none
                        .store(inner.is_none(), Ordering::Relaxed);
                }
                if self.cancel.load(Ordering::Relaxed) {
                    return Flow::Cancel;
                }
                event.update.xp_cost *= 2;
                event.update.material_cost = 0;
                event.update.output = self.replacement.lock().unwrap().clone();
                Flow::Continue
            }
        }

        struct SecondListener {
            ran_after_first: Arc<AtomicBool>,
            expected: Arc<Mutex<Option<ItemStack>>>,
        }
        #[mod_api::__subscriptions]
        impl Hooks for SecondListener {
            fn anvil_update(&self, _: HostSide<'_>, event: &mut AnvilUpdateEvent<'_>) -> Flow {
                assert_eq!(event.update.xp_cost, 6);
                assert_eq!(event.update.material_cost, 0);
                assert_eq!(event.update.output, *self.expected.lock().unwrap());
                event.update.xp_cost += 2;
                self.ran_after_first.store(true, Ordering::Relaxed);
                Flow::Continue
            }
        }

        let target = Arc::new(Mutex::new(None));
        let cancel = Arc::new(AtomicBool::new(false));
        let seen = Arc::new(Mutex::new(Vec::new()));
        let reentrant_returned_none = Arc::new(AtomicBool::new(false));
        let ran_after_first = Arc::new(AtomicBool::new(false));
        let replacement = Arc::new(Mutex::new(None));

        let mods = vec![
            ModEntry::new(
                "first",
                Box::new(FirstListener {
                    target: target.clone(),
                    cancel: cancel.clone(),
                    seen: seen.clone(),
                    reentrant_returned_none: reentrant_returned_none.clone(),
                    replacement: replacement.clone(),
                }),
            ),
            ModEntry::new(
                "second",
                Box::new(SecondListener {
                    ran_after_first: ran_after_first.clone(),
                    expected: replacement.clone(),
                }),
            ),
        ]
        .into();

        let pos = [4, 65, -2];

        // Server side: fake player runs listeners in order in its turn, returns edits or None on cancel/stale.
        mod_platform::testing::with_mods(Arc::clone(&mods), || {
            super::super::native_guest_turn_tests::with_guests(|game| {
                let diamond_sword = api_stack("minecraft:diamond_sword", 1);
                *replacement.lock().unwrap() = Some(diamond_sword.clone());
                let inputs = AnvilUpdateInputs {
                    left: api_stack("minecraft:iron_sword", 1),
                    right: Some(api_stack("minecraft:iron_ingot", 2)),
                    name: Some("Blade".into()),
                    output: Some(api_stack("minecraft:iron_sword", 1)),
                    xp_cost: 3,
                    material_cost: 1,
                };
                let level = game.level(game.dim.id()).unwrap();
                let fake = game.fake_player(level, 0xA11CE, "anvil_bot").unwrap();
                *target.lock().unwrap() = Some(fake);

                let edited = fake
                    .anvil_update(HostSide::Server(game), pos, &inputs)
                    .expect("uncancelled listeners return edits");
                assert_eq!(edited.xp_cost, 8);
                assert_eq!(edited.material_cost, 0);
                assert_eq!(edited.output.as_ref(), Some(&diamond_sword));
                assert!(reentrant_returned_none.load(Ordering::Relaxed));
                assert!(ran_after_first.load(Ordering::Relaxed));
                assert_eq!(
                    *seen.lock().unwrap(),
                    vec![(fake.uuid(), fake.entity().id() as i32, pos, Some(fake))]
                );

                // Cancel returns None and stops later listeners.
                ran_after_first.store(false, Ordering::Relaxed);
                cancel.store(true, Ordering::Relaxed);
                assert!(
                    fake.anvil_update(HostSide::Server(game), pos, &inputs)
                        .is_none()
                );
                assert!(!ran_after_first.load(Ordering::Relaxed));

                // Stale player handle returns None without calling listeners.
                cancel.store(false, Ordering::Relaxed);
                assert!(game.player_remove_fake(fake));
                assert!(
                    fake.anvil_update(HostSide::Server(game), pos, &inputs)
                        .is_none()
                );
            });
        });

        // Client side: local player runs listeners in order on HostSide::Client.
        cancel.store(false, Ordering::Relaxed);
        ran_after_first.store(false, Ordering::Relaxed);
        reentrant_returned_none.store(false, Ordering::Relaxed);
        seen.lock().unwrap().clear();
        mod_platform::testing::with_mods(mods, || {
            crate::game::native_entity_refs::tests::with_client_game(|game| {
                let diamond_sword = api_stack("minecraft:diamond_sword", 1);
                *replacement.lock().unwrap() = Some(diamond_sword.clone());
                let inputs = AnvilUpdateInputs {
                    left: api_stack("minecraft:iron_sword", 1),
                    right: Some(api_stack("minecraft:iron_ingot", 2)),
                    name: Some("Blade".into()),
                    output: Some(api_stack("minecraft:iron_sword", 1)),
                    xp_cost: 3,
                    material_cost: 1,
                };
                let _server = crate::game::native_client_session::tests::logged_client(game);
                game.player = Some(
                    horizon_client::motion::PlayerMotion::new(
                        game.motion,
                        horizon_core::geometry::Vec3::new(0.5, 64.0, 0.5),
                    )
                    .unwrap(),
                );
                let local = game.local_player().unwrap();
                *target.lock().unwrap() = Some(local);

                let edited = local
                    .anvil_update(HostSide::Client(game), pos, &inputs)
                    .expect("client local player runs anvil_update listeners");
                assert_eq!(edited.xp_cost, 8);
                assert_eq!(edited.material_cost, 0);
                assert_eq!(edited.output.as_ref(), Some(&diamond_sword));
                assert!(reentrant_returned_none.load(Ordering::Relaxed));
                assert!(ran_after_first.load(Ordering::Relaxed));

                cancel.store(true, Ordering::Relaxed);
                assert!(
                    local
                        .anvil_update(HostSide::Client(game), pos, &inputs)
                        .is_none()
                );
            });
        });
    }
    #[test]
    #[ignore = "daily"]
    fn hovered_plain_block_tracks_live_tooltip_inputs() {
        use horizon_client::lang::{Language, scoped};
        use horizon_client::options_file::V;
        use horizon_core::nbt::Tag;
        use mod_api::{ClientHost, Hooks};
        use std::sync::atomic::AtomicUsize;

        struct Listener(Arc<AtomicUsize>);
        #[mod_api::__subscriptions]
        impl Hooks for Listener {
            fn item_tooltip(&self, _: &dyn ClientHost, event: &mut ItemTooltipEvent<'_>) {
                let frame = self.0.fetch_add(1, Ordering::Relaxed);
                event
                    .lines
                    .push((mod_api::Text::literal(frame.to_string()), u32::MAX));
            }
        }

        crate::game::native_entity_refs::tests::with_client_game(|game| {
            let stone = super::ItemStack::new("minecraft:stone", 1);
            game.settings
                .file
                .set("advancedItemTooltips", V::Bool(false));
            let compare = |game: &mut super::Game<'_>, stack: &super::ItemStack| {
                let expected = game.stack_tooltip(stack);
                assert_eq!(game.hovered_slot_lines(stack), expected);
                assert_eq!(game.hovered_slot_lines(stack), expected);
            };
            game.screen = super::Screen::Inventory;
            game.inventory[0] = Some(stone.clone());
            let batch = super::HudBatch::scratch([640, 480]);
            let (x, y) = game.inventory_origin(&batch);
            let (sx, sy) = game.slot_position(0);
            game.cursor = (x + sx + 8.0, y + sy + 8.0).into();
            // Compare the same stationary hover with a cold entry on every
            // draw and with one entry shared across the draws.
            for cold in [true, false] {
                game.hovered_tooltip = None;
                super::TOOLTIP_BUILDS.with(|n| n.set(0));
                for _ in 0..240 {
                    if cold {
                        game.hovered_tooltip = None;
                    }
                    let mut batch = super::HudBatch::scratch([640, 480]);
                    game.draw_slot_tooltip(&mut batch);
                    assert!(!batch.vertices.is_empty());
                }
                let builds = super::TOOLTIP_BUILDS.with(|n| n.get());
                eprintln!("240 slot draws cold={cold} builds {builds}");
                assert_eq!(builds, if cold { 240 } else { 1 });
            }
            for label in ["Stone", "Pierre"] {
                let language =
                    Language::of("en_us", [("block.minecraft.stone".into(), label.into())]);
                scoped(language, || compare(game, &stone));
            }
            compare(game, &stone);
            let mut custom = stone.clone();
            custom.data_mut().custom_name = Some(Tag::String("Named".into()));
            compare(game, &custom);
            custom.data_mut().set_other(
                "minecraft:tooltip_display",
                Some(Tag::compound([("hide_tooltip", Tag::Byte(1))])),
            );
            compare(game, &custom);
            game.level.enabled_features = ["example:only".into()].into();
            compare(game, &stone);
            game.level.enabled_features = Default::default();
            game.settings
                .file
                .set("advancedItemTooltips", V::Bool(true));
            compare(game, &stone);
            let mut map = super::ItemStack::new("minecraft:filled_map", 1);
            map.data_mut().map_id = Some(7);
            compare(game, &map);
            game.maps.data.insert(
                7,
                crate::game::maps::MapData::fresh(0.0, 0.0, 2, "minecraft:overworld"),
            );
            compare(game, &map);
            game.maps.data.get_mut(7).unwrap().locked = true;
            compare(game, &map);
            game.settings
                .file
                .set("advancedItemTooltips", V::Bool(false));
            compare(game, &stone);
            let calls = Arc::new(AtomicUsize::new(0));
            let mods = vec![ModEntry::new("hover", Box::new(Listener(calls.clone())))].into();
            let mut expected = game.stack_tooltip(&stone);
            mod_platform::testing::with_mods(mods, || {
                for frame in 0..3 {
                    expected.push((super::Text::literal(frame.to_string()), u32::MAX));
                    assert_eq!(game.hovered_slot_lines(&stone), expected);
                    expected.pop();
                }
            });
            assert_eq!(calls.load(Ordering::Relaxed), 3);
        });
    }

    #[test]
    #[ignore = "daily"]
    fn resource_tooltip_uses_inventory_lines_and_explicit_flags() {
        use mod_api::ItemResource;

        crate::game::native_entity_refs::tests::with_client_game(|game| {
            let stack = super::ItemStack::new("minecraft:iron_sword", 1);
            let resource = ItemResource::of(&crate::game::api_values::test_snapshot(&stack));
            let inventory: Vec<_> = game
                .stack_tooltip_lines(&stack, false, false)
                .into_iter()
                .map(|(text, color)| TooltipElement::Text(text.try_into_api().unwrap(), color))
                .collect();
            let advanced = game.options_advanced_tooltips();
            assert!(resource.tooltip(game, advanced, false).unwrap() == inventory);
            for advanced in [false, true] {
                let lines = resource.tooltip(game, advanced, false).unwrap();
                assert_eq!(
                    lines.iter().any(|line| matches!(
                        line,
                        TooltipElement::Text(text, _) if *text == mod_api::Text::literal("minecraft:iron_sword")
                    )),
                    advanced
                );
            }
        });
    }

    #[test]
    #[ignore = "daily"]
    fn resource_tooltip_includes_mod_edits_and_falls_back_to_base_lines_reentrantly() {
        use mod_api::{
            self, ClientHost, Hooks, ItemPart, ItemResource, Registrar, TooltipAppendContext,
            TooltipAppender, TooltipEvent, TooltipPlacement,
        };
        use std::sync::Mutex;

        #[derive(Clone)]
        struct PartLine;
        #[mod_api::horizon_part]
        impl ItemPart for PartLine {
            fn tooltip(&self, _: &dyn ClientHost, event: &mut TooltipEvent<'_>) {
                event
                    .lines
                    .push((mod_api::Text::literal("part-line"), u32::MAX));
            }
        }

        struct AppenderLine;
        impl TooltipAppender for AppenderLine {
            fn append(
                &self,
                _: &dyn ClientHost,
                _: &mod_api::ItemStack,
                _: &TooltipAppendContext,
                lines: &mut Vec<(mod_api::Text, u32)>,
            ) {
                lines.push((mod_api::Text::literal("appender-line"), u32::MAX));
            }
        }

        struct TooltipMod {
            nested_lines: Arc<Mutex<Vec<Vec<mod_api::Text>>>>,
        }
        #[mod_api::__subscriptions]
        impl Hooks for TooltipMod {
            fn register(&self, r: &mut dyn Registrar, _: &mod_api::RegistrationContext) {
                let stick = r.item_key("minecraft:stick");
                r.item_part(stick, PartLine);
                r.register_tooltip_appender(
                    "minecraft:lore",
                    TooltipPlacement::After("minecraft:lore".to_owned()),
                    Arc::new(AppenderLine),
                );
            }
            fn item_tooltip(&self, host: &dyn ClientHost, event: &mut ItemTooltipEvent<'_>) {
                // Re-entrant query from inside a tooltip callback must return base lines only
                // without re-entering item parts, appenders or item_tooltip.
                let nested = ItemResource::of(event.stack)
                    .tooltip(host, event.advanced, event.creative)
                    .unwrap()
                    .into_iter()
                    .filter_map(|el| match el {
                        TooltipElement::Text(t, _) => Some(t),
                        _ => None,
                    })
                    .collect();
                self.nested_lines.lock().unwrap().push(nested);
                event
                    .lines
                    .push((mod_api::Text::literal("event-line"), u32::MAX));
            }
        }

        let nested_lines = Arc::new(Mutex::new(Vec::new()));
        let mods: Mods = vec![ModEntry::new(
            "tooltip_query",
            Box::new(TooltipMod {
                nested_lines: Arc::clone(&nested_lines),
            }),
        )]
        .into();
        mod_platform::testing::with_mods(mods.clone(), || {
            crate::game::api_values::install_parts(&mods).unwrap();
            crate::game::native_entity_refs::tests::with_client_game(|game| {
                let mut stick = super::ItemStack::new("minecraft:stick", 1);
                stick.data_mut().set_other(
                    "minecraft:lore",
                    Some(horizon_core::nbt::Tag::List(vec![
                        horizon_core::nbt::Tag::String("base-lore".into()),
                    ])),
                );
                let resource = ItemResource::of(&crate::game::api_values::test_snapshot(&stick));
                let queried = resource.tooltip(game, false, false).unwrap();
                let inventory: Vec<_> = game
                    .stack_tooltip_lines(&stick, false, false)
                    .into_iter()
                    .map(|(text, color)| TooltipElement::Text(text.try_into_api().unwrap(), color))
                    .collect();
                assert!(queried == inventory);
                let texts: Vec<mod_api::Text> = queried
                    .iter()
                    .filter_map(|el| match el {
                        TooltipElement::Text(t, _) => Some(t.clone()),
                        _ => None,
                    })
                    .collect();
                assert!(texts.contains(&mod_api::Text::literal("part-line")));
                assert!(texts.contains(&mod_api::Text::literal("appender-line")));
                assert!(texts.contains(&mod_api::Text::literal("event-line")));

                let recorded = nested_lines.lock().unwrap();
                assert!(!recorded.is_empty());
                for nested in recorded.iter() {
                    assert!(
                        !nested.contains(&mod_api::Text::literal("part-line"))
                            && !nested.contains(&mod_api::Text::literal("appender-line"))
                            && !nested.contains(&mod_api::Text::literal("event-line")),
                        "re-entrant query must return base lines only"
                    );
                }
            });
        });
    }

    /// A stick's part adds its line where `Item.appendHoverText` does, after the name and before
    /// the advanced id line; `item_tooltip` (`ItemTooltipEvent`) then gets the whole tooltip, with
    /// its flags, and its changes are what shows. A stick whose tooltip is hidden asks neither,
    /// and outside a creative tab its tooltip is empty.
    #[test]
    #[ignore = "daily"]
    fn tooltip_part_lines_come_after_the_name_and_never_for_a_hidden_tooltip() {
        use mod_api::{self, ClientHost, Hooks, ItemPart, Registrar, TooltipEvent};

        #[derive(Clone)]
        struct Lore;
        #[mod_api::horizon_part]
        impl ItemPart for Lore {
            fn tooltip(&self, _: &dyn ClientHost, event: &mut TooltipEvent<'_>) {
                assert!(event.lines.is_empty());
                event.lines.push((mod_api::Text::literal("part"), u32::MAX));
            }
        }
        struct Mod;
        #[mod_api::__subscriptions]
        impl Hooks for Mod {
            fn register(&self, r: &mut dyn Registrar, _: &mod_api::RegistrationContext) {
                let item = r.item_key("minecraft:stick");
                r.item_part(item, Lore);
            }
            fn item_tooltip(&self, _: &dyn ClientHost, event: &mut ItemTooltipEvent<'_>) {
                assert_eq!(
                    event.lines[..3]
                        .iter()
                        .map(|(t, _)| t.clone())
                        .collect::<Vec<_>>(),
                    ["Stick", "part", "minecraft:stick"].map(mod_api::Text::literal)
                );
                assert!(event.advanced);
                // Only the hidden stack is asked from a creative slot, where its
                // display hides every component's lines.
                assert_eq!(event.display.shows("minecraft:lore"), !event.creative);
                // Every line is the mod's to change: drop the count, add one at the end.
                event.lines.pop();
                event
                    .lines
                    .push((mod_api::Text::literal("event"), u32::MAX));
            }
        }
        let mods: Mods = vec![ModEntry::new("lore", Box::new(Mod))].into();
        crate::game::api_values::install_parts(&mods).unwrap();
        mod_platform::testing::with_mods(mods, || {
            super::super::native_entity_refs::tests::with_game(|game| {
                game.settings.file.set(
                    "advancedItemTooltips",
                    horizon_client::options_file::V::Bool(true),
                );
                let stick = super::ItemStack::new("minecraft:stick", 1);
                let lines: Vec<String> = game
                    .stack_tooltip_lines(&stick, false, false)
                    .iter()
                    .map(|(text, _)| text.plain())
                    .collect();
                assert_eq!(lines, ["Stick", "part", "minecraft:stick", "event"]);
                // `hide_tooltip` (`ItemStack.getTooltipLines`): no tooltip at all, not even
                // the advanced id and component count, and the part isn't asked.
                let hide = |stack: &super::ItemStack| {
                    let mut hidden = stack.clone();
                    hidden.data_mut().set_other(
                        "minecraft:tooltip_display",
                        Some(horizon_core::nbt::Tag::compound([(
                            "hide_tooltip",
                            horizon_core::nbt::Tag::Byte(1),
                        )])),
                    );
                    hidden
                };
                let hidden = hide(&stick);
                let lines: Vec<String> = game
                    .stack_tooltip_lines(&hidden, false, false)
                    .iter()
                    .map(|(text, _)| text.plain())
                    .collect();
                assert!(lines.is_empty(), "{lines:?}");
                // Nor a smithing template's `Item.appendHoverText` description.
                let template = hide(&super::ItemStack::new(
                    "minecraft:netherite_upgrade_smithing_template",
                    1,
                ));
                let lines: Vec<String> = game
                    .stack_tooltip_lines(&template, false, false)
                    .iter()
                    .map(|(text, _)| text.plain())
                    .collect();
                assert!(lines.is_empty(), "{lines:?}");
                // The creative screen's inventory and hotbar slots aren't creative
                // tab slots: still hidden there.
                game.set_screen(super::Screen::Creative);
                let inventory: Vec<String> = game
                    .stack_tooltip_lines(&hidden, false, false)
                    .iter()
                    .map(|(text, _)| text.plain())
                    .collect();
                assert!(!inventory.iter().any(|l| l == "Stick"), "{inventory:?}");
                // A creative tab's own slot (`TooltipFlag.isCreative`) shows it anyway.
                let creative: Vec<String> = game
                    .stack_tooltip_lines(&hidden, false, true)
                    .iter()
                    .map(|(text, _)| text.plain())
                    .collect();
                assert_eq!(creative[..2], ["Stick", "part"]);
            });
        });
    }

    #[test]
    #[ignore = "daily"]
    fn a_mod_can_annotate_enchantments_by_their_description_key() {
        use mod_api::{ClientHost, Hooks, text::TextContent};

        struct DescriptionMod;
        #[mod_api::__subscriptions]
        impl Hooks for DescriptionMod {
            fn item_tooltip(&self, _: &dyn ClientHost, event: &mut ItemTooltipEvent<'_>) {
                let line = event.lines.iter().position(|(text, _)| {
                    matches!(&text.content, TextContent::Translatable { key, .. }
                        if key == "enchantment.minecraft.sharpness")
                });
                if let Some(line) = line {
                    event.lines.insert(
                        line + 1,
                        (mod_api::Text::literal("Test description"), u32::MAX),
                    );
                }
            }
        }
        let mods: Mods = vec![ModEntry::new("description", Box::new(DescriptionMod))].into();
        mod_platform::testing::with_mods(mods, || {
            super::super::native_entity_refs::tests::with_game(|game| {
                for item in ["minecraft:diamond_sword", "minecraft:enchanted_book"] {
                    let mut stack = super::ItemStack::new(item, 1);
                    stack.enchant("minecraft:sharpness", 3);
                    let lines = game.stack_tooltip_lines(&stack, false, false);
                    assert_eq!(lines[1].0.plain(), "Sharpness III", "{item}");
                    assert_eq!(lines[1].1, super::rgba(170, 170, 170, 255));
                    assert_eq!(lines[2].0.plain(), "Test description", "{item}");
                }
            });
        });
    }

    /// A helmet's armour lines go where `ItemStack.addAttributeTooltips` puts them; a mod's
    /// `gather_skipped_attribute_tooltips` takes a slot group out, heading and all, and its
    /// `add_attribute_tooltips` line lands right after what is left, with the local player
    /// handed to both.
    #[test]
    #[ignore = "daily"]
    fn attribute_tooltip_hooks_hide_modifiers_and_add_lines_after_them() {
        use mod_api::{
            self, AddAttributeTooltipsEvent, ClientHost, GatherSkippedAttributeTooltipsEvent, Hooks,
        };
        use std::sync::atomic::AtomicBool;

        static HIDE: AtomicBool = AtomicBool::new(false);
        struct Mod;
        #[mod_api::__subscriptions]
        impl Hooks for Mod {
            fn gather_skipped_attribute_tooltips(
                &self,
                _: &dyn ClientHost,
                event: &mut GatherSkippedAttributeTooltipsEvent<'_>,
            ) {
                assert!(event.player.is_some(), "the ordinary tooltip has a player");
                if HIDE.load(Ordering::Relaxed) {
                    event.skipped_groups.push("head".into());
                }
            }
            fn add_attribute_tooltips(
                &self,
                _: &dyn ClientHost,
                event: &mut AddAttributeTooltipsEvent<'_>,
            ) {
                assert!(event.shown);
                event
                    .lines
                    .push((mod_api::Text::literal("Rune: warding"), u32::MAX));
            }
        }
        let mods: Mods = vec![ModEntry::new("runes", Box::new(Mod))].into();
        mod_platform::testing::with_mods(mods, || {
            super::super::native_entity_refs::tests::with_game(|game| {
                let helmet = super::ItemStack::new("minecraft:diamond_helmet", 1);
                let plain = |game: &super::Game<'_>| -> Vec<String> {
                    game.stack_tooltip_lines(&helmet, false, false)
                        .iter()
                        .map(|(text, _)| text.plain())
                        .collect()
                };
                HIDE.store(false, Ordering::Relaxed);
                let shown = plain(game);
                let heading = shown
                    .iter()
                    .position(|l| l.contains("on Head"))
                    .unwrap_or_else(|| panic!("{shown:?}"));
                let rune = shown.iter().position(|l| l == "Rune: warding").unwrap();
                assert!(rune > heading, "after the attribute lines: {shown:?}");
                HIDE.store(true, Ordering::Relaxed);
                let hidden = plain(game);
                assert!(!hidden.iter().any(|l| l.contains("on Head")), "{hidden:?}");
                assert!(!hidden.iter().any(|l| l.contains("Armor")), "{hidden:?}");
                assert!(hidden.iter().any(|l| l == "Rune: warding"), "{hidden:?}");
            });
        });
    }
    /// `render_tooltip_gather_components` gets the lines and the part's image as one list before
    /// anything is wrapped or measured: unset, `max_width` leaves the lines alone; a mod that sets
    /// it wraps them with `Font.split`, can add an image of its own, and a cancel draws nothing.
    #[test]
    #[ignore = "daily"]
    fn gathered_tooltip_components_wrap_only_when_a_mod_sets_the_width() {
        use mod_api::{self, ClientHost, Hooks, RenderTooltipGatherComponentsEvent};
        use std::sync::atomic::AtomicU8;

        static MODE: AtomicU8 = AtomicU8::new(0);
        struct Mod;
        #[mod_api::__subscriptions]
        impl Hooks for Mod {
            fn render_tooltip_gather_components(
                &self,
                _: &dyn ClientHost,
                event: &mut RenderTooltipGatherComponentsEvent<'_>,
            ) -> mod_api::Flow {
                assert_eq!(
                    mod_api::__private::item_key_id(event.stack.item()).unwrap(),
                    "minecraft:stick"
                );
                assert_eq!((event.screen_width, event.screen_height), (320, 240));
                assert_eq!(event.max_width, -1);
                match MODE.load(Ordering::Relaxed) {
                    1 => {
                        event.max_width = 40;
                        event.elements.insert(
                            1,
                            TooltipElement::Image(TooltipImage {
                                source: mod_api::TooltipImageSource::ItemPart(event.stack.clone()),
                                size: [16.0, 8.0],
                            }),
                        );
                        event.elements.push(TooltipElement::Image(TooltipImage {
                            source: mod_api::TooltipImageSource::ItemPart(event.stack.clone()),
                            size: [f32::NAN, 8.0],
                        }));
                    }
                    3 => {
                        *event.elements = vec![
                            TooltipElement::Text(mod_api::Text::literal("Name"), u32::MAX),
                            TooltipElement::Image(TooltipImage {
                                source: mod_api::TooltipImageSource::ItemPart(event.stack.clone()),
                                size: [12.0, 16.0],
                            }),
                            TooltipElement::Text(mod_api::Text::literal("Second"), u32::MAX),
                            TooltipElement::Text(mod_api::Text::literal("Third"), u32::MAX),
                        ];
                    }
                    2 => return mod_api::Flow::Cancel,
                    _ => {}
                }
                mod_api::Flow::Continue
            }
        }
        let mods: Mods = vec![ModEntry::new("gather", Box::new(Mod))].into();
        mod_platform::testing::with_mods(mods, || {
            super::super::native_entity_refs::tests::with_game(|game| {
                let stick = super::ItemStack::new("minecraft:stick", 1);
                let long = Text::literal("one two three four five six seven eight");
                let lines = vec![(long.clone(), u32::MAX)];
                let gather = |game: &super::Game<'_>| {
                    game.gather_tooltip_components(
                        &stick,
                        lines.clone(),
                        Vec::new(),
                        (320.0, 240.0),
                    )
                };
                MODE.store(0, Ordering::Relaxed);
                let plain = gather(game).unwrap();
                assert_eq!(plain.len(), 1);
                assert!(matches!(plain[0], tooltip::Element::Text(_, _)));
                MODE.store(1, Ordering::Relaxed);
                let elements = gather(game).unwrap();
                let wrapped: Vec<_> = elements
                    .iter()
                    .filter_map(|e| match e {
                        tooltip::Element::Text(t, c) => Some((t, c)),
                        _ => None,
                    })
                    .collect();
                let images: Vec<_> = elements
                    .iter()
                    .filter_map(|e| match e {
                        tooltip::Element::Image(i) => Some(i),
                        _ => None,
                    })
                    .collect();
                let font = &game.gui.atlas.font;
                let expected = font.split(&long, 40.0);
                assert!(expected.len() > 1);
                assert_eq!(
                    wrapped.iter().map(|(t, _)| t.plain()).collect::<Vec<_>>(),
                    expected.iter().map(Text::plain).collect::<Vec<_>>()
                );
                assert!(wrapped.iter().all(|(t, _)| font.width_text(t) <= 40.0));
                // The invalid image is dropped, the valid one stays.
                assert_eq!(images.len(), 1);
                assert_eq!(images[0].size, [16.0, 8.0]);
                // Wrapping expands text in place, never moving the image behind later text.
                assert!(matches!(elements.last(), Some(tooltip::Element::Image(_))));
                MODE.store(3, Ordering::Relaxed);
                let mixed = gather(game).unwrap();
                assert_eq!(mixed.len(), 4);
                assert!(matches!(mixed[0], tooltip::Element::Text(_, _)));
                assert!(matches!(mixed[1], tooltip::Element::Image(_)));
                assert!(matches!(mixed[2], tooltip::Element::Text(_, _)));
                assert!(matches!(mixed[3], tooltip::Element::Text(_, _)));
                MODE.store(2, Ordering::Relaxed);
                assert!(gather(game).is_none());
            });
        });
    }
    #[test]
    fn measured_image_tooltips_position_the_whole_box() {
        use super::tooltip_position;
        assert_eq!(
            tooltip_position((50.0, 90.0), (200.0, 160.0), (40.0, 8.0)),
            (62.0, 78.0)
        );
        // A wide image makes the whole tooltip move to the other side.
        assert_eq!(
            tooltip_position((90.0, 90.0), (200.0, 160.0), (128.0, 42.0)),
            (4.0, 78.0)
        );
        // Its height participates in the existing bottom-edge adjustment too.
        assert_eq!(
            tooltip_position((90.0, 90.0), (200.0, 80.0), (128.0, 42.0)),
            (4.0, 35.0)
        );
    }
    #[test]
    fn image_tooltip_measurements_are_finite_and_nonempty() {
        use super::tooltip_component_size;
        assert_eq!(tooltip_component_size(None), None);
        assert_eq!(
            tooltip_component_size(Some([128.0, 32.0])),
            Some([128.0, 32.0])
        );
        for size in [
            [0.0, 32.0],
            [32.0, -1.0],
            [f32::NAN, 32.0],
            [32.0, f32::INFINITY],
        ] {
            assert_eq!(tooltip_component_size(Some(size)), None);
        }
    }
    use super::*;

    #[test]
    fn enchanting_book_opens_with_offers_and_turns_for_a_new_item() {
        let mut book = EnchantBook::new(LegacyRandom::new(0));
        // No offers: the book stays shut and on its page.
        book.tick(None, [0; 3]);
        assert_eq!(book.at(1.0), (0.0, 0.0));
        // An item with offers: it opens 0.2 a tick and picks a page
        // more than one away to turn to.
        let sword = ItemStack::new("minecraft:diamond_sword", 1);
        book.tick(Some(&sword), [3, 10, 30]);
        assert!((book.open - 0.2).abs() < 1e-6);
        assert!((book.flip_t - book.flip).abs() > 1.0 - 0.2);
        let target = book.flip_t;
        for _ in 0..60 {
            book.tick(Some(&sword), [3, 10, 30]);
        }
        assert_eq!(book.open, 1.0);
        assert!(
            (book.flip - target).abs() < 0.05,
            "{} {}",
            book.flip,
            target
        );
        // The same item keeps the page; taking it out closes the book.
        assert_eq!(book.flip_t, target);
        for _ in 0..6 {
            book.tick(None, [0; 3]);
        }
        assert_eq!(book.open, 0.0);
        assert_ne!(book.flip_t, target);
        let (open, _) = book.at(0.5);
        assert!(open < 1e-6);
    }

    #[test]
    fn a_step_leaves_the_visible_rows_only_from_the_end_one() {
        let rows = [[10.0, 0.0, 10.0, 10.0], [10.0, 10.0, 10.0, 10.0]];
        assert!(off_visible_rows(&rows, (15.0, 15.0), false));
        assert!(!off_visible_rows(&rows, (15.0, 15.0), true));
        assert!(off_visible_rows(&rows, (15.0, 5.0), true));
        assert!(!off_visible_rows(&rows, (15.0, 5.0), false));
        assert!(!off_visible_rows(&rows, (50.0, 5.0), false));
    }

    #[test]
    fn stonecutter_scroller_rows() {
        // 26 recipes = 7 rows, 4 below the grid.
        assert_eq!(stonecutter_offscreen_rows(26), 4);
        assert_eq!(stonecutter_start(26, 0.0), 0);
        assert_eq!(stonecutter_start(26, 0.5), 8);
        assert_eq!(stonecutter_start(26, 0.6), 8);
        assert_eq!(stonecutter_start(26, 0.65), 12);
        assert_eq!(stonecutter_start(26, 1.0), 16);
    }
    #[test]
    fn stonecutter_drag_follows_the_cursor() {
        // The scroller's middle sits under the cursor, within its track.
        assert_eq!(stonecutter_drag_offs(0.0), 0.0);
        assert_eq!(stonecutter_drag_offs(21.5), 0.0);
        assert_eq!(stonecutter_drag_offs(21.5 + 39.0 / 2.0), 0.5);
        assert_eq!(stonecutter_drag_offs(21.5 + 39.0), 1.0);
        assert_eq!(stonecutter_drag_offs(200.0), 1.0);
    }
    #[test]
    fn stonecutter_wheel_moves_one_row() {
        let mut s = Station::new(Kind::Stonecutter, [0, 0, 0]);
        s.inputs[0] = Some(ItemStack::new("minecraft:stone", 1));
        let cut = horizon_client::stations::Stonecutting {
            id: String::new(),
            input: horizon_client::crafting::Ingredient::of(Vec::new()),
            result: ItemStack::new("minecraft:stone", 1),
            waiting: false,
        };
        s.stone.recipes = std::iter::repeat_n(cut.clone(), 26).collect();
        assert!(s.stonecutter_scrolls());
        s.stonecutter_scroll_to(s.scroll + 1.0 / 4.0);
        assert_eq!(s.start, 4);
        s.stonecutter_scroll_to(s.scroll + 5.0);
        assert_eq!((s.scroll, s.start), (1.0, 16));
        s.stone.recipes = std::iter::repeat_n(cut, 12).collect();
        assert!(!s.stonecutter_scrolls());
    }

    /// A relist when the server's table is complete (#21322) lists from the
    /// input the server set, even one above this client's stack limit, and
    /// leaves that input as it is.
    #[test]
    fn a_relist_leaves_the_servers_input_as_it_is() {
        use horizon_client::{
            banner::Banners,
            brewing::Brewing,
            crafting::Recipes,
            menu::Env,
            stations::{StationRecipes, Stonecutting},
        };
        let root = std::env::temp_dir().join(format!("horizon-relist-{}", std::process::id()));
        std::fs::create_dir_all(root.join("data/minecraft/recipe")).unwrap();
        let none = &horizon_world::loot::PackOverlay::NONE;
        let items = horizon_client::items::Items::for_tests(Default::default());
        let load = crate::game::test_server_load();
        let recipes = Recipes::load(&root, &items, none, &load).unwrap();
        let brewing = Brewing::load(&root, &items, none);
        let _ = std::fs::remove_dir_all(&root);
        let (banners, station_recipes) = (Banners::default(), StationRecipes::default());
        let (enchantments, names) = (Default::default(), Default::default());
        let table: std::sync::Arc<[Stonecutting]> = [Stonecutting {
            id: String::new(),
            input: horizon_client::crafting::Ingredient::of(vec!["minecraft:stone".into()]),
            result: ItemStack::new("minecraft:stone_bricks", 1),
            waiting: false,
        }]
        .into();
        let context = load.loop_context(horizon_world::native_load_context::LoopSide::Client, []);
        let env = Env {
            crafting_remainder: None,
            player: None,
            player_entity_id: None,
            loop_context: &context,
            can_equip: None,
            items: &items,
            recipes: &recipes,
            brewing: &brewing,
            banners: &banners,
            station_recipes: &station_recipes,
            stonecutting: Some(&table),
            enchantments: &enchantments,
            names: &names,
            trade: None,
            maps: None,
            limited_crafting: false,
            known_recipes: None,
            slot_rules: None,
            item_names: None,
        };
        let mut s = Station::new(Kind::Stonecutter, [0, 0, 0]);
        let input = ItemStack::new("minecraft:stone", 99);
        s.inputs[0] = Some(input.clone());
        s.relist_stonecutter(&env);
        assert_eq!(s.inputs[0], Some(input));
        let listed: Vec<_> = s
            .stone
            .recipes
            .iter()
            .map(|r| r.result.item.to_string())
            .collect();
        assert_eq!(listed, ["minecraft:stone_bricks"]);
    }
}

#[cfg(test)]
mod cycling_tests {
    use super::*;

    #[test]
    fn an_empty_slot_cycles_its_icons_every_30_ticks_and_fades_the_next_in_over_4() {
        let icons = ["helmet", "sword", "chestplate"];
        let mut slot = CyclingSlot::default();
        slot.advance(100, &icons);
        // The first icon, fully shown, until the 30th tick.
        assert_eq!(slot.shown(0.5), vec![("helmet", 1.0)]);
        slot.advance(129, &icons);
        assert_eq!(slot.shown(0.5), vec![("helmet", 1.0)]);
        // The 30th tick moves to the next icon, which fades in over 4 ticks while the
        // one before fades out.
        slot.advance(130, &icons);
        assert_eq!(slot.shown(0.0), vec![("helmet", 1.0), ("sword", 0.0)]);
        // A fractional frame delta advances the fade (`tick % 30 + a`).
        assert_eq!(slot.shown(0.5), vec![("helmet", 0.875), ("sword", 0.125)]);
        assert_eq!(slot.shown(2.0), vec![("helmet", 0.5), ("sword", 0.5)]);
        assert_eq!(slot.shown(4.0), vec![("sword", 1.0)]);
        // A new list starts again from its first icon, keeping the tick count.
        slot.advance(131, &["ingot"]);
        assert_eq!(slot.shown(0.0), vec![("ingot", 1.0)]);
        // No icons, nothing shown.
        slot.advance(132, &[]);
        assert!(slot.shown(0.0).is_empty());
    }

    #[test]
    fn the_icons_of_a_smithing_slot_follow_the_template() {
        let (base, n, additions, m) =
            smithing_slot_icons(Some("minecraft:netherite_upgrade_smithing_template"));
        assert_eq!(base[..n].len(), 11);
        assert_eq!(additions[..m], ["ingot"]);
        let (base, n, additions, m) =
            smithing_slot_icons(Some("minecraft:coast_armor_trim_smithing_template"));
        assert_eq!(base[..n], ["helmet", "chestplate", "leggings", "boots"]);
        assert_eq!(additions[..m].len(), 7);
        assert_eq!(smithing_slot_icons(Some("minecraft:stick")).1, 0);
        assert_eq!(smithing_slot_icons(None).3, 0);
    }

    /// `render_tooltip_pre` sees a tooltip's lines, stack and screen, can move the point it hangs
    /// from, and cancels it; with no mod the point is the cursor's.
    #[test]
    #[ignore = "daily"]
    fn a_tooltip_pre_answer_moves_or_cancels_the_tooltip() {
        use mod_api::{self, ClientHost, Hooks, ModEntry, Mods, RenderTooltipPreEvent};
        use std::sync::atomic::{AtomicU8, Ordering};

        static MODE: AtomicU8 = AtomicU8::new(0);
        struct Mod;
        #[mod_api::__subscriptions]
        impl Hooks for Mod {
            fn render_tooltip_pre(
                &self,
                _: &dyn ClientHost,
                event: &mut RenderTooltipPreEvent<'_>,
            ) -> mod_api::Flow {
                assert_eq!(event.elements.len(), 1);
                assert!(
                    matches!(&event.elements[0], TooltipElement::Text(t, _) if *t == mod_api::Text::literal("Tip"))
                );
                assert_eq!((event.place.x, event.place.y), (10, 20));
                assert_eq!((event.screen_width, event.screen_height), (320, 240));
                match MODE.load(Ordering::Relaxed) {
                    1 => {
                        event.place.x = 50;
                        event.place.y = 60;
                    }
                    2 => {
                        event.draw.gui_draw_item_with(
                            &mod_api::ItemStack::new(
                                mod_api::__private::item_key("minecraft:diamond").unwrap(),
                                5,
                            )
                            .unwrap(),
                            [16.0, 32.0],
                            Some("7"),
                        );
                        return mod_api::Flow::Cancel;
                    }
                    _ => {}
                }
                mod_api::Flow::Continue
            }
        }
        let lines = vec![(Text::literal("Tip"), u32::MAX)];
        let mods: Mods = vec![ModEntry::new("pre", Box::new(Mod))].into();
        mod_platform::testing::with_mods(mods, || {
            super::super::native_entity_refs::tests::with_game(|game| {
                let mut batch = HudBatch::scratch([320, 240]);
                let mut pre = |game: &super::Game<'_>| {
                    game.tooltip_pre(&mut batch, None, &lines, &[], (10.6, 20.4), (320.0, 240.0))
                };
                MODE.store(0, Ordering::Relaxed);
                // Unmoved, the cursor's own fractional point stays.
                assert_eq!(pre(game), Some((10.6, 20.4)));
                MODE.store(1, Ordering::Relaxed);
                assert_eq!(pre(game), Some((50.0, 60.0)));
                MODE.store(2, Ordering::Relaxed);
                assert_eq!(pre(game), None);
                assert!(
                    !batch.vertices.is_empty(),
                    "custom drawing survives tooltip cancellation"
                );
            });
        });
    }

    #[test]
    fn tooltip_position_rounds_and_stays_within_bounds() {
        let (x, y) = tooltip_position((10.3, 20.7), (640.0, 360.0), (100.0, 20.0));
        assert_eq!((x, y), (22.0, 9.0));

        // When overflowing right boundary, flips to left
        let (x, _y) = tooltip_position((600.0, 50.0), (640.0, 360.0), (100.0, 20.0));
        assert_eq!(x, 484.0);

        // Clamps to min 4.0 margin
        let (x, y) = tooltip_position((50.0, 50.0), (100.0, 100.0), (120.0, 20.0));
        assert_eq!(x, 4.0);
        assert_eq!(y, 38.0);

        // Near top screen edge
        let (_x, y) = tooltip_position((50.0, 5.0), (640.0, 360.0), (100.0, 20.0));
        assert_eq!(y, 4.0);
    }
}

#[cfg(test)]
#[path = "tests/brewing_changed_tests.rs"]
mod brewing_changed_tests;

#[cfg(test)]
#[path = "stations/brewing_tick_tests.rs"]
mod brewing_tick_tests;

#[cfg(test)]
#[path = "stations/stonecutter_scroll_tests.rs"]
mod stonecutter_scroll_tests;

#[cfg(test)]
mod quirk_tests {
    use super::{Kind, Station};
    use crate::game::editbox_quirk_tests::{hold_edit_modifier, test_game};
    use winit::keyboard::KeyCode;

    /// `EditBox.keyPressed` on the anvil's rename box word-steps on
    /// `hasControlDownWithQuirk`, so a physically held edit modifier (no
    /// modifiers word bit) deletes the word, where plain Ctrl would delete
    /// one character.
    #[test]
    fn a_word_modifier_backspace_deletes_the_word_on_the_anvil_name() {
        let mut resources = None;
        let Some(mut game) = test_game(&mut resources) else {
            return;
        };
        let mut station = Station::new(Kind::Anvil, [0; 3]);
        station.inputs[0] = Some(super::ItemStack::new("minecraft:iron_sword", 1));
        station.rename.editable = true;
        station.rename.set_value("hello world");
        game.station = Some(station);
        hold_edit_modifier(&mut game);
        assert!(game.station_key(KeyCode::Backspace));
        assert_eq!(game.station.as_ref().unwrap().rename.value, "hello ");
    }
}
