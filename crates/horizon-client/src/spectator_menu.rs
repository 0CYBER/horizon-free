//! The spectator menu: `SpectatorGui` (the faded hotbar and the prompt under
//! it) over `SpectatorMenu` with its root page, Teleport to Player and
//! Teleport to Team Member, laid out as [`GuiDraw`] calls.
use crate::{
    font::Font,
    hud_layout::{Blend, GuiDraw, argb, color_from_float, fill, white, width},
    hud_overlays::text_with_backdrop,
    text::Text,
};
use std::borrow::Cow;

/// `SpectatorGui.FADE_OUT_DELAY` and `FADE_OUT_TIME`, in milliseconds.
const FADE_OUT_DELAY: i64 = 5000;
const FADE_OUT_TIME: f32 = 2000.0;

/// A listed player's live state: `PlayerInfo.getSkin` and
/// `PlayerInfo.getGameMode() != GameType.SPECTATOR` as they are now, against
/// the frozen skin and enabled flag a [`Member`] was opened with.
#[derive(Clone, Debug, PartialEq)]
pub struct LivePlayer {
    pub skin: String,
    pub enabled: bool,
}

/// The current tab list, by player UUID: `None` for a player who has left
/// the list, whose frozen member values then stand, as vanilla's retained
/// `PlayerInfo` does. The roster a menu was opened with stays frozen; only
/// each drawn member's skin and enabled flag resolve through this.
pub trait LivePlayers {
    fn live_player(&self, uuid: u128) -> Option<LivePlayer>;
}
impl<F: Fn(u128) -> Option<LivePlayer>> LivePlayers for F {
    fn live_player(&self, uuid: u128) -> Option<LivePlayer> {
        self(uuid)
    }
}

/// A player of the menu (`PlayerMenuItem`).
#[derive(Clone, Debug, PartialEq)]
pub struct Member {
    pub uuid: u128,
    pub name: String,
    /// Skin texture path, as the tab list draws it.
    pub skin: String,
    /// `PlayerInfo.getGameMode() != GameType.SPECTATOR`.
    pub enabled: bool,
}
impl Member {
    /// This member as drawn now (`PlayerMenuItem.isEnabled` /
    /// `extractIcon`): live skin and mode by UUID, the frozen name, and the
    /// frozen skin and enabled flag for a player no longer listed.
    fn live(&self, live: &dyn LivePlayers) -> Member {
        match live.live_player(self.uuid) {
            Some(p) => Member {
                uuid: self.uuid,
                name: self.name.clone(),
                skin: p.skin,
                enabled: p.enabled,
            },
            None => self.clone(),
        }
    }
}

/// A team with players to go to (`TeamSelectionItem`).
#[derive(Clone, Debug, PartialEq)]
pub struct Team {
    pub name: Text,
    /// The team colour's RGB.
    pub color: Option<u32>,
    pub players: Vec<Member>,
    /// The randomly picked member (`TeamSelectionItem.create`) whose face
    /// is the icon: its current skin is read live, with frozen skin as the
    /// fallback once it has left the tab list.
    pub icon_uuid: u128,
}
impl Team {
    /// The icon face's skin now (`TeamSelectionItem.extractIcon` calls the
    /// picked member's `getSkin` supplier on every draw).
    pub fn icon_skin(&self, live: &dyn LivePlayers) -> String {
        if let Some(p) = live.live_player(self.icon_uuid) {
            return p.skin;
        }
        self.players
            .iter()
            .find(|m| m.uuid == self.icon_uuid)
            .map(|m| m.skin.clone())
            .unwrap_or_else(|| crate::tab_list::default_skin(self.icon_uuid).to_owned())
    }
}

/// A `SpectatorMenuItem`.
#[derive(Clone, Debug, PartialEq)]
pub enum Item {
    Empty,
    Close,
    Scroll { left: bool, enabled: bool },
    TeleportToPlayer { enabled: bool },
    TeleportToTeam { enabled: bool },
    Player(Member),
    Team(Team),
}
impl Item {
    pub fn enabled(&self) -> bool {
        match self {
            Item::Empty => false,
            Item::Close | Item::Team(_) => true,
            Item::Scroll { enabled, .. }
            | Item::TeleportToPlayer { enabled }
            | Item::TeleportToTeam { enabled } => *enabled,
            Item::Player(m) => m.enabled,
        }
    }
    /// `SpectatorMenuItem.getName`.
    pub fn name(&self) -> Text {
        match self {
            Item::Empty => Text::literal(""),
            Item::Close => Text::translate("spectatorMenu.close", &[]),
            Item::Scroll { left: true, .. } => Text::translate("spectatorMenu.previous_page", &[]),
            Item::Scroll { .. } => Text::translate("spectatorMenu.next_page", &[]),
            Item::TeleportToPlayer { .. } => Text::translate("spectatorMenu.teleport", &[]),
            Item::TeleportToTeam { .. } => Text::translate("spectatorMenu.team_teleport", &[]),
            Item::Player(m) => Text::literal(m.name.clone()),
            Item::Team(t) => t.name.clone(),
        }
    }
}

/// What a selected item asks the game to do.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Outcome {
    None,
    /// `SpectatorMenu.exit`.
    Exit,
    /// `ServerboundTeleportToEntityPacket` for this player.
    Teleport(u128),
}

enum Category {
    Root,
    Players,
    Teams,
    TeamPlayers(Vec<Member>),
}

/// `TeleportToPlayerMenuCategory`: players that are not spectators, ordered
/// by `UUID.compareTo` (signed halves).
pub fn players_page(mut players: Vec<Member>) -> Vec<Member> {
    players.retain(|m| m.enabled);
    players.sort_by_key(|m| ((m.uuid >> 64) as i64, m.uuid as i64));
    players
}

/// `new TeleportToPlayerMenuCategory(players)` when a team is entered: the
/// frozen team members filtered and sorted by their modes as they are now.
/// The kept members still carry their frozen skin and enabled flag as the
/// fallback for leaving the tab list; draws resolve them live again.
fn live_players_page(players: Vec<Member>, live: &dyn LivePlayers) -> Vec<Member> {
    let mut players: Vec<Member> = players
        .into_iter()
        .filter(|m| m.live(live).enabled)
        .collect();
    players.sort_by_key(|m| ((m.uuid >> 64) as i64, m.uuid as i64));
    players
}

/// `SpectatorMenu`: the page, the selected slot and the page of its items.
pub struct SpectatorMenu {
    players: Vec<Member>,
    teams: Vec<Team>,
    category: Category,
    selected: i32,
    page: i32,
}
impl SpectatorMenu {
    /// `new SpectatorMenu`: the root page, whose categories take the players
    /// and teams as they are now.
    pub fn new(players: Vec<Member>, teams: Vec<Team>) -> Self {
        Self {
            players: players_page(players),
            teams,
            category: Category::Root,
            selected: -1,
            page: 0,
        }
    }
    /// `SpectatorMenuCategory.getItems().size()` for the frozen roster.
    fn category_len(&self) -> usize {
        match &self.category {
            Category::Root => 2,
            Category::Players => self.players.len(),
            Category::Teams => self.teams.len(),
            Category::TeamPlayers(list) => list.len(),
        }
    }
    /// The frozen roster entry at `index`, with a player's skin and enabled
    /// flag resolved live (`PlayerMenuItem` holds its `PlayerInfo`).
    fn item_at(&self, index: usize, live: &dyn LivePlayers) -> Item {
        match &self.category {
            Category::Root => {
                if index == 0 {
                    Item::TeleportToPlayer {
                        enabled: !self.players.is_empty(),
                    }
                } else {
                    Item::TeleportToTeam {
                        enabled: !self.teams.is_empty(),
                    }
                }
            }
            Category::Players => Item::Player(self.players[index].live(live)),
            Category::Teams => Item::Team(self.teams[index].clone()),
            Category::TeamPlayers(list) => Item::Player(list[index].live(live)),
        }
    }
    /// `SpectatorMenuCategory.getPrompt`.
    fn prompt(&self) -> Text {
        Text::translate(
            match self.category {
                Category::Root => "spectatorMenu.root.prompt",
                Category::Teams => "spectatorMenu.team_teleport.prompt",
                _ => "spectatorMenu.teleport.prompt",
            },
            &[],
        )
    }
    /// `SpectatorMenu.getItem`: six items a page between the scroll arrows.
    pub fn item(&self, slot: i32, live: &dyn LivePlayers) -> Item {
        let index = slot + self.page * 6;
        let len = self.category_len();
        if self.page > 0 && slot == 0 {
            Item::Scroll {
                left: true,
                enabled: true,
            }
        } else if slot == 7 {
            Item::Scroll {
                left: false,
                enabled: index >= 0 && (index as usize) < len,
            }
        } else if slot == 8 {
            Item::Close
        } else if index >= 0 && (index as usize) < len {
            self.item_at(index as usize, live)
        } else {
            Item::Empty
        }
    }
    pub fn selected_slot(&self) -> i32 {
        self.selected
    }
    /// `SpectatorMenu.selectSlot`: a first press selects, a second uses it.
    pub fn select_slot(&mut self, slot: i32, live: &dyn LivePlayers) -> Outcome {
        let item = self.item(slot, live);
        if item == Item::Empty {
            return Outcome::None;
        }
        if self.selected != slot || !item.enabled() {
            self.selected = slot;
            return Outcome::None;
        }
        match item {
            Item::Close => return Outcome::Exit,
            Item::Scroll { left, .. } => self.page += if left { -1 } else { 1 },
            Item::TeleportToPlayer { .. } => self.select_category(Category::Players),
            Item::TeleportToTeam { .. } => self.select_category(Category::Teams),
            Item::Team(t) => {
                self.select_category(Category::TeamPlayers(live_players_page(t.players, live)))
            }
            Item::Player(m) => return Outcome::Teleport(m.uuid),
            Item::Empty => {}
        }
        Outcome::None
    }
    /// `SpectatorMenu.selectCategory`.
    fn select_category(&mut self, category: Category) {
        self.category = category;
        self.selected = -1;
        self.page = 0;
    }
}

/// `SpectatorGui`: the menu while it is up and when it was last used.
#[derive(Default)]
pub struct SpectatorGui {
    menu: Option<SpectatorMenu>,
    last_selection: i64,
}
impl SpectatorGui {
    pub fn is_menu_active(&self) -> bool {
        self.menu.is_some()
    }
    fn apply(&mut self, outcome: Outcome) -> Outcome {
        if outcome == Outcome::Exit {
            // onSpectatorMenuClosed.
            self.menu = None;
            self.last_selection = 0;
        }
        outcome
    }
    /// `SpectatorGui.onHotbarSelected`: a number key.
    /// `fresh` is the menu to open when none is up.
    pub fn on_hotbar_selected(
        &mut self,
        slot: i32,
        now: i64,
        fresh: Option<SpectatorMenu>,
        live: &dyn LivePlayers,
    ) -> Outcome {
        self.last_selection = now;
        match &mut self.menu {
            Some(menu) => {
                let outcome = menu.select_slot(slot, live);
                self.apply(outcome)
            }
            None => {
                self.menu = fresh;
                Outcome::None
            }
        }
    }
    /// `SpectatorGui.onHotbarActionKeyPressed`: the key that opens the menu
    /// and uses the selected item.
    pub fn on_action_key(
        &mut self,
        now: i64,
        fresh: Option<SpectatorMenu>,
        live: &dyn LivePlayers,
    ) -> Outcome {
        self.last_selection = now;
        match &mut self.menu {
            Some(menu) => {
                let slot = menu.selected_slot();
                if slot == -1 {
                    return Outcome::None;
                }
                let outcome = menu.select_slot(slot, live);
                self.apply(outcome)
            }
            None => {
                self.menu = fresh;
                Outcome::None
            }
        }
    }
    /// `SpectatorGui.onMouseScrolled`: the next usable slot that way.
    pub fn on_mouse_scrolled(&mut self, wheel: i32, now: i64, live: &dyn LivePlayers) {
        let Some(menu) = &mut self.menu else {
            return;
        };
        let usable = |menu: &SpectatorMenu, slot: i32| {
            let item = menu.item(slot, live);
            item != Item::Empty && item.enabled()
        };
        let mut slot = menu.selected_slot() + wheel;
        while (0..=8).contains(&slot) && !usable(menu, slot) {
            slot += wheel;
        }
        if (0..=8).contains(&slot) {
            menu.select_slot(slot, live);
            self.last_selection = now;
        }
    }
    /// `SpectatorGui.getHotbarAlpha`.
    fn alpha(&self, now: i64) -> f32 {
        let delta = self.last_selection - now + FADE_OUT_DELAY;
        (delta as f32 / FADE_OUT_TIME).clamp(0.0, 1.0)
    }
    /// `SpectatorGui.extractHotbar`: the page's nine slots; a menu that has
    /// faded out exits instead. `key_label` is the hotbar key of a slot.
    pub fn hotbar(
        &mut self,
        w: i32,
        h: i32,
        now: i64,
        key_label: &dyn Fn(usize) -> Text,
        font: &Font,
        live: &dyn LivePlayers,
    ) -> Vec<GuiDraw> {
        let mut out = Vec::new();
        let alpha = self.alpha(now);
        if self.menu.is_some() && alpha <= 0.0 {
            self.apply(Outcome::Exit);
        }
        let Some(menu) = &self.menu else {
            return out;
        };
        let center = w / 2;
        let y = (h as f32 - 22.0 * alpha).floor() as i32;
        let color = white(alpha);
        out.push(sprite("hud/hotbar", center - 91, y, 182, 22, color));
        if menu.selected_slot() >= 0 {
            out.push(sprite(
                "hud/hotbar_selection",
                center - 91 - 1 + menu.selected_slot() * 20,
                y - 1,
                24,
                23,
                color,
            ));
        }
        for slot in 0..9 {
            let item = menu.item(slot, live);
            if item == Item::Empty {
                continue;
            }
            let x = center - 90 + slot * 20 + 2;
            let brightness = if item.enabled() { 1.0 } else { 0.25 };
            icon(&mut out, &item, x, y + 3, brightness, alpha, live);
            if item.enabled() {
                let label = key_label(slot as usize);
                let lw = width(font, &label);
                out.push(GuiDraw::Text {
                    text: label,
                    x: x + 19 - 2 - lw,
                    y: y + 3 + 6 + 3,
                    color,
                    shadow: true,
                });
            }
        }
        out
    }
    /// `SpectatorGui.extractAction`: the selected item's name, or the
    /// page's prompt, over the hotbar.
    pub fn action(
        &self,
        w: i32,
        h: i32,
        now: i64,
        font: &Font,
        background: u32,
        live: &dyn LivePlayers,
    ) -> Vec<GuiDraw> {
        let mut out = Vec::new();
        let alpha = self.alpha(now);
        let Some(menu) = &self.menu else {
            return out;
        };
        if alpha <= 0.0 {
            return out;
        }
        let item = menu.item(menu.selected_slot(), live);
        let action = if item == Item::Empty {
            menu.prompt()
        } else {
            item.name()
        };
        let str_width = width(font, &action);
        text_with_backdrop(
            &mut out,
            action,
            (w - str_width) / 2,
            h - 35,
            str_width,
            white(alpha),
            background,
        );
        out
    }
}

fn sprite(name: &'static str, x: i32, y: i32, w: i32, h: i32, color: u32) -> GuiDraw {
    GuiDraw::Sprite {
        sprite: Cow::Borrowed(name),
        x,
        y,
        w,
        h,
        region: None,
        color,
        blend: Blend::Textured,
    }
}

/// `SpectatorMenuItem.extractIcon` at the slot's corner.
fn icon(
    out: &mut Vec<GuiDraw>,
    item: &Item,
    x: i32,
    y: i32,
    brightness: f32,
    alpha: f32,
    live: &dyn LivePlayers,
) {
    let tint = color_from_float(alpha, brightness, brightness, brightness);
    match item {
        Item::Empty => {}
        Item::Close => out.push(sprite("spectator/close", x, y, 16, 16, tint)),
        Item::Scroll { left, .. } => out.push(sprite(
            if *left {
                "spectator/scroll_left"
            } else {
                "spectator/scroll_right"
            },
            x,
            y,
            16,
            16,
            tint,
        )),
        Item::TeleportToPlayer { .. } => {
            out.push(sprite("spectator/teleport_to_player", x, y, 16, 16, tint));
        }
        Item::TeleportToTeam { .. } => {
            out.push(sprite("spectator/teleport_to_team", x, y, 16, 16, tint));
        }
        // `PlayerMenuItem.extractIcon` draws `ARGB.white(alpha)`, ignoring
        // the slot brightness a since-spectating member would otherwise dim it by.
        Item::Player(m) => {
            crate::tab_list::face(out, &m.skin, x + 2, y + 2, 12, true, false, white(alpha))
        }
        Item::Team(t) => {
            if let Some(rgb) = t.color {
                // ARGB.scaleRGB.
                let c = |s: u32| (((rgb >> s) & 255) as f32 * brightness) as u32;
                out.push(fill(
                    x + 1,
                    y + 1,
                    x + 15,
                    y + 15,
                    argb(255, c(16), c(8), c(0)),
                ));
            }
            let skin = t.icon_skin(live);
            crate::tab_list::face(out, &skin, x + 2, y + 2, 12, true, false, tint);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{cell::RefCell, collections::HashMap};

    fn member(uuid: u128, name: &str, skin: &str, enabled: bool) -> Member {
        Member {
            uuid,
            name: name.to_owned(),
            skin: skin.to_owned(),
            enabled,
        }
    }

    /// The tab list as the menu sees it: tests rewrite it while the menu is
    /// open, exactly as player-info packets would.
    #[derive(Default)]
    struct TabList(RefCell<HashMap<u128, LivePlayer>>);
    impl TabList {
        fn set(&self, uuid: u128, skin: &str, enabled: bool) {
            self.0.borrow_mut().insert(
                uuid,
                LivePlayer {
                    skin: skin.to_owned(),
                    enabled,
                },
            );
        }
        fn remove(&self, uuid: u128) {
            self.0.borrow_mut().remove(&uuid);
        }
        fn lookup(&self, uuid: u128) -> Option<LivePlayer> {
            self.0.borrow().get(&uuid).cloned()
        }
    }

    const A: u128 = 1;
    const B: u128 = 2;
    const C: u128 = 3;

    fn menu_with_team(tab: &TabList) -> SpectatorMenu {
        let a = member(A, "Ann", "skin/ann-old", true);
        let b = member(B, "Bob", "skin/bob-old", true);
        // C is a spectator at open, so the roster never lists her.
        let c = member(C, "Cat", "skin/cat", false);
        tab.set(A, "skin/ann-old", true);
        tab.set(B, "skin/bob-old", true);
        tab.set(C, "skin/cat", false);
        SpectatorMenu::new(
            vec![b.clone(), a.clone(), c],
            vec![Team {
                name: Text::literal("Red"),
                color: Some(0xff0000),
                players: vec![a, b],
                icon_uuid: A,
            }],
        )
    }

    fn enter_players(menu: &mut SpectatorMenu, tab: &TabList) {
        let live = |uuid: u128| tab.lookup(uuid);
        assert_eq!(menu.select_slot(0, &live), Outcome::None);
        assert_eq!(menu.select_slot(0, &live), Outcome::None);
    }

    /// `TeleportToPlayerMenuCategory` freezes who is listed and their order
    /// at open; a listed player's mode and skin then read live from the tab
    /// list, a player who left falls back to the frozen values, and a
    /// spectator at open who starts playing is never added.
    #[test]
    fn drawn_players_read_live_skin_and_mode_while_the_roster_stays_frozen() {
        let tab = TabList::default();
        let mut menu = menu_with_team(&tab);
        enter_players(&mut menu, &tab);
        let live = |uuid: u128| tab.lookup(uuid);
        let shown = |slot: i32| match menu.item(slot, &live) {
            Item::Player(m) => m,
            other => panic!("slot {slot}: {other:?}"),
        };
        assert_eq!(shown(0).name, "Ann");
        assert_eq!(shown(1).name, "Bob");
        assert_eq!(menu.item(2, &live), Item::Empty);

        // Ann spectates with a new skin, Bob leaves the tab list, Cat starts
        // playing: none of it reorders or repopulates the frozen roster.
        tab.set(A, "skin/ann-new", false);
        tab.remove(B);
        tab.set(C, "skin/cat", true);
        let ann = shown(0);
        assert_eq!(ann.name, "Ann");
        assert_eq!(ann.skin, "skin/ann-new");
        assert!(!ann.enabled);
        assert!(!Item::Player(ann.clone()).enabled());
        let bob = shown(1);
        assert_eq!(bob.skin, "skin/bob-old");
        assert!(bob.enabled);
        assert_eq!(menu.item(2, &live), Item::Empty);

        // The now-spectating Ann is selected but no longer usable.
        assert_eq!(menu.select_slot(0, &live), Outcome::None);
        assert_eq!(menu.select_slot(0, &live), Outcome::None);
    }

    /// `TeamSelectionItem` is always enabled, its icon face is the picked
    /// member's current skin, and entering the team re-filters its frozen
    /// members by their current modes (`new TeleportToPlayerMenuCategory`).
    #[test]
    fn team_icon_reads_live_and_entering_a_team_refilters_by_live_mode() {
        let tab = TabList::default();
        let mut menu = menu_with_team(&tab);
        let live = |uuid: u128| tab.lookup(uuid);
        let team = |menu: &SpectatorMenu| match menu.item(0, &live) {
            Item::Team(t) => t,
            other => panic!("{other:?}"),
        };
        // Root: Teleport to Team is slot 1; two presses enter the teams page.
        assert_eq!(menu.select_slot(1, &live), Outcome::None);
        assert_eq!(menu.select_slot(1, &live), Outcome::None);
        let red = team(&menu);
        assert!(Item::Team(red.clone()).enabled());
        assert_eq!(red.icon_skin(&live), "skin/ann-old");

        // Ann (the picked icon member) spectates with a new skin: the icon
        // follows her, the team stays enabled, and entering the team drops
        // her from its page while Bob stays exactly where he was.
        tab.set(A, "skin/ann-new", false);
        let red = team(&menu);
        assert!(Item::Team(red.clone()).enabled());
        assert_eq!(red.icon_skin(&live), "skin/ann-new");
        assert_eq!(menu.select_slot(0, &live), Outcome::None);
        assert_eq!(menu.select_slot(0, &live), Outcome::None);
        assert_eq!(
            menu.item(0, &live),
            Item::Player(member(B, "Bob", "skin/bob-old", true))
        );
        assert_eq!(menu.item(1, &live), Item::Empty);

        // Ann leaves the tab list: the icon falls back to her frozen skin.
        tab.remove(A);
        assert_eq!(red.icon_skin(&live), "skin/ann-old");
    }
}
