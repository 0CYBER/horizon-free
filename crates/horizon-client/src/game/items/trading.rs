//! The merchant (villager trading) menu: `MerchantMenu` / `MerchantScreen`
//! layout (276x166, drawn 50 px left of the usual 176-wide origin), offer
//! buttons, payment slots, the result slot's `onTake`, villager experience and
//! level-ups with new offers from the next trade set.
use super::{
    Game, Hand,
    stations::{INPUT, Kind, RESULT, Station},
};
use horizon_client::mobs::{
    Species, villager,
    villager_types::{VillagerType, type_id},
};
use horizon_client::{
    hud::HudBatch,
    items::ItemStack,
    merchant::{self, MerchantOffer, TradeContext},
    random_sequences::RandomSequences,
    text::Text,
    widgets::{Cursor, Narratable, request_cursor},
};

/// The merchant screen is 100 px wider than the 176-px menus it shares an origin with.
const SHIFT: f32 = -50.0;
const GREY: u32 = 0xFF40_4040;

pub(super) struct MerchantState {
    /// The merchant's side of the menu: offers, experience, level, the
    /// selection hint and active offer (`horizon_client::merchant::Session`).
    pub(super) session: Box<merchant::Session>,
    /// The offer list's scroll offset.
    pub(super) scroll: usize,
    /// The scroller is held by the mouse (`isDragging`).
    pub(super) dragging: bool,
    /// The offer whose button keeps focus after a click (drawn highlighted), whatever the scroll.
    pub(super) focused: Option<usize>,
    /// The trading mob (its offers and experience are written back on
    /// close) and its custom name.
    pub(super) mob: Option<u32>,
    /// `Merchant.getDisplayName()`: the trading mob's custom name with its
    /// style, else nothing (the profession's name is the default).
    pub(super) name: Option<Text>,
}
/// `Merchant.getDisplayName`: the merchant's custom name (style and all), else
/// the profession's or the wandering trader's.
pub(super) fn merchant_display_name(
    progress: bool,
    profession: &str,
    custom: Option<Text>,
) -> Text {
    custom.unwrap_or_else(|| {
        if progress {
            Text::translate_with_fallback(
                &format!("entity.minecraft.villager.{profession}"),
                profession,
                &[],
            )
        } else {
            Text::translate_with_fallback(
                "entity.minecraft.wandering_trader",
                "Wandering Trader",
                &[],
            )
        }
    })
}
/// `MerchantScreen.extractLabels`: a villager's title is `merchant.title` with
/// the name and its level, so the name keeps the style it was given.
pub(super) fn merchant_title(progress: bool, level: i32, name: Text) -> Text {
    // `extractLabels` joins the level for levels 1 to 5 only (`VillagerData`
    // clamps a villager to 1; a level past 5 draws the name alone).
    if !progress || !(1..=5).contains(&level) {
        return name;
    }
    let level = Text::translate_with_fallback(&format!("merchant.level.{level}"), "", &[]);
    Text::translate_with_fallback("merchant.title", "%s - %s", &[name, level])
}
impl MerchantState {
    /// `Merchant.showProgressBar`: villagers only.
    pub(super) fn progress(&self) -> bool {
        self.session.show_progress()
    }
}
/// Player inventory slot positions in `MerchantMenu` (x from 108).
pub(super) fn inventory_slot(i: usize) -> (f32, f32) {
    match i {
        0..9 => (108.0 + SHIFT + i as f32 * 18.0, 142.0),
        _ => (
            108.0 + SHIFT + ((i - 9) % 9) as f32 * 18.0,
            84.0 + ((i - 9) / 9) as f32 * 18.0,
        ),
    }
}

/// `ExplorationMapFunction` in the game world: the nearest structure of the
/// tag through the generator's `/locate`, a new map centred on it with its
/// target decoration.
pub(super) struct GameMaps<'a> {
    pub(super) terrain: Option<std::sync::Arc<horizon_client::vanillagen::VanillaTerrain>>,
    /// Structure tag -> its structures.
    pub(super) structure_tag: &'a dyn Fn(&str) -> Vec<String>,
    /// Exploration and hand-out maps on the same click share one allocator.
    pub(super) made: std::cell::RefCell<Vec<(super::maps::Reservation, [i32; 3], u8)>>,
    pub(super) reserve: &'a dyn Fn() -> super::maps::Reservation,
}
impl merchant::MapMaker for GameMaps<'_> {
    fn with_staged(&self, edit: &mut dyn FnMut(&dyn merchant::MapMaker) -> bool) -> bool {
        let mark = self.made.borrow().len();
        let accepted = edit(self);
        if !accepted {
            self.made.borrow_mut().truncate(mark);
        }
        accepted
    }
    fn exploration_map(
        &self,
        stack: ItemStack,
        map: &merchant::ExplorationMap,
        origin: [f64; 3],
    ) -> ItemStack {
        let Some(terrain) = self.terrain.as_ref() else {
            return stack;
        };
        let names = (self.structure_tag)(&map.destination);
        if names.is_empty() {
            return stack;
        }
        let from = [
            origin[0].floor() as i32,
            origin[1].floor() as i32,
            origin[2].floor() as i32,
        ];
        let Some((_, at)) =
            terrain.locate_for_map(&names, from, map.search_radius, map.skip_existing_chunks)
        else {
            return stack;
        };
        let reservation = (self.reserve)();
        let id = reservation.id;
        self.made.borrow_mut().push((reservation, at, map.zoom));
        // The trade's own map item (woodland_mansion_map, ...) keeps its id.
        let mut out = stack;
        let d = out.data_mut();
        d.map_id = Some(id);
        d.other.push((
            "minecraft:map_decorations".into(),
            horizon_core::nbt::Tag::compound([(
                "+",
                horizon_core::nbt::Tag::compound([
                    (
                        "type",
                        horizon_core::nbt::Tag::String(map.decoration.as_str().into()),
                    ),
                    (
                        "x",
                        horizon_core::nbt::Tag::Double(f64::from(at[0]).to_bits()),
                    ),
                    (
                        "z",
                        horizon_core::nbt::Tag::Double(f64::from(at[2]).to_bits()),
                    ),
                    (
                        "rotation",
                        horizon_core::nbt::Tag::Float(180.0f32.to_bits()),
                    ),
                ]),
            )]),
        ));
        out
    }
}

/// The world's `data/minecraft/random_sequences.dat`.
fn random_sequences_file(world_root: &std::path::Path) -> std::path::PathBuf {
    world_root.join("data/minecraft/random_sequences.dat")
}
/// `RandomSequences` as opening the world reads it. A world with no file gets new data,
/// which `MinecraftServer`'s `savedDataStorage.computeIfAbsent(RandomSequences.TYPE)` stores
/// dirty (`SavedDataStorage.set`): its first save writes it.
pub(super) fn read_random_sequences(world_root: &std::path::Path) -> RandomSequences {
    horizon_client::save::read_saved_dat(&random_sequences_file(world_root))
        .and_then(|t| t.get("data").cloned())
        .map(|d| RandomSequences::from_nbt(&d))
        .unwrap_or_else(RandomSequences::new_dirty)
}
/// `SavedDataStorage.saveAndJoin` for `RandomSequences`: written only while dirty, with
/// whatever it holds then, so the emptied map and the salt a `/random reset *` left reach
/// the file after a draw, and not without one.
pub(super) fn write_random_sequences(
    world_root: &std::path::Path,
    data: &mut RandomSequences,
) -> horizon_client::Result<()> {
    let Some(snapshot) = data.take_dirty_nbt() else {
        return Ok(());
    };
    let tag = horizon_core::nbt::Tag::compound([
        ("data", snapshot),
        (
            "DataVersion",
            horizon_core::nbt::Tag::Int(horizon_world::WORLD_DATA_VERSION),
        ),
    ]);
    horizon_client::save::write_dat(&random_sequences_file(world_root), tag)
        .inspect_err(|_| data.mark_dirty())
}

impl Game<'_> {
    /// `RandomSequences` as `random_sequences.dat` (not on a server's guest).
    pub(super) fn save_random_sequences(&mut self) {
        if self.remote.is_none()
            && let Err(error) = write_random_sequences(&self.world_root, &mut self.rand_sequences)
        {
            // Like SavedDataStorage.tryWrite, let the rest of the save finish.
            // The writer keeps the sequences dirty for the next attempt.
            log::warn!("could not save random_sequences.dat: {error}");
        }
    }

    /// `AbstractVillager.addOffersFromTradeSet` with the world's random
    /// sequence of the set, at the merchant's position.
    fn offers_from_set(
        &mut self,
        set: &str,
        variant: &str,
        origin: [f64; 3],
    ) -> Vec<MerchantOffer> {
        let Some(sequence) = self.stations().trades.sequence(set) else {
            return Vec::new();
        };
        let mut random = self.rand_sequences.lend(&sequence, self.level.seed);
        let tag = |t: &str| self.structure_tag(t);
        let maps = GameMaps {
            terrain: self.end.locator(),
            structure_tag: &tag,
            made: Default::default(),
            reserve: &|| self.map_id_pool().reserve(),
        };
        let ctx = TradeContext {
            items: self.items(),
            enchantments: &self.stations().enchantments,
            variant,
            origin,
            maps: Some(&maps),
        };
        let offers = self
            .stations()
            .trades
            .offers_from_set(&ctx, set, &mut random);
        let made = maps.made.into_inner();
        self.register_exploration_maps(made);
        offers
    }
    /// `AbstractVillager.getOffers`: generated on first use, with what the mods made of them
    /// (`merchant_offers_rolled`). Where the merchant is afterwards, `None` if a mod took it out.
    pub(super) fn ensure_offers(&mut self, index: usize) -> Option<usize> {
        let species = self.mobs[index].species();
        if species == Species::Villager
            && self
                .stations()
                .professions
                .state_index(&self.mobs[index].extra.profession)
                .is_none()
        {
            return Some(index);
        }
        let unset = self.mobs[index]
            .extra
            .trade
            .as_ref()
            .is_none_or(|t| t.unset);
        if unset {
            let m = &self.mobs[index];
            let kind = VillagerType::of(m);
            let variant = kind.id();
            let origin = [m.position.x, m.position.y, m.position.z];
            let offers = if species == Species::WanderingTrader {
                let mut v = Vec::new();
                for set in ["buying", "uncommon", "common"] {
                    v.extend(self.offers_from_set(
                        &format!("minecraft:wandering_trader/{set}"),
                        variant,
                        origin,
                    ));
                }
                v
            } else {
                let profession = m.extra.profession.id();
                let level = m.extra.villager_level.max(1);
                let set = self.stations().trades.set_for(&profession, level);
                if self.stations().trades.sets.contains_key(&set) {
                    self.offers_from_set(&set, variant, origin)
                } else {
                    Vec::new()
                }
            };
            let trade = self.mobs[index].extra.trade.get_or_insert_default();
            trade.offers = offers;
            trade.unset = false;
            if mod_api::__private::listened(mod_api::HookId::MerchantOffersRolled) {
                // The offers are made, so a listener that asks for them doesn't roll them again.
                let rolled = std::mem::take(&mut trade.offers);
                let id = self.mobs[index].id;
                let profession = self.mobs[index].extra.profession.clone();
                let level = match species {
                    Species::Villager => self.mobs[index].extra.villager_level.max(1),
                    _ => 1,
                };
                let mut offers = self.merchant_offers_heard(id, level, rolled);
                let index = self.mobs.iter().position(|m| m.id == id)?;
                let mob = &mut self.mobs[index];
                let same = mob.extra.profession == profession;
                let trade = mob.extra.trade.get_or_insert_default();
                if trade.unset || !same {
                    // A listener gave it another profession: these are not its offers.
                    return Some(index);
                }
                // What a listener added through the merchant itself follows.
                offers.append(&mut trade.offers);
                trade.offers = offers;
                return Some(index);
            }
        }
        Some(index)
    }
    /// The offers just rolled for merchant `id` at `level`, as the mods leave them. One without a
    /// real item is dropped: a client would be sent air for it.
    fn merchant_offers_heard(
        &mut self,
        id: u32,
        level: i32,
        mut offers: Vec<MerchantOffer>,
    ) -> Vec<MerchantOffer> {
        let Some(merchant) = self.entity(id).and_then(|entity| self.merchant(entity)) else {
            return offers;
        };
        self.native_merchant_offers_rolled(merchant, level, &mut offers);
        offers.retain(|offer| {
            let valid = self.merchant_valid_offer(offer);
            if !valid {
                log::warn!("merchant_offers_rolled: left out an offer without a real item");
            }
            valid
        });
        offers
    }
    /// `Villager.mobInteract` / `WanderingTrader.mobInteract`: shake the
    /// head without offers, else open the trading screen, whatever the hand holds.
    pub(super) fn interact_trader(&mut self, index: usize) -> horizon_client::Result<bool> {
        let m = &self.mobs[index];
        let species = m.species();
        if !matches!(species, Species::Villager | Species::WanderingTrader)
            || !m.alive()
            || self.station.is_some()
            || m.extra.flag2
            || (species == Species::Villager && villager::sleeping(m))
        {
            return Ok(false);
        }
        if m.is_baby() {
            // A baby villager shakes its head; a baby wandering trader does
            // nothing of its own.
            if species == Species::WanderingTrader {
                return Ok(false);
            }
            let mut events = Vec::new();
            villager::set_unhappy(&mut self.mobs[index], &mut events);
            self.handle_mob_events(events)?;
            return Ok(true);
        }
        let unresolved = species == Species::Villager
            && self
                .stations()
                .professions
                .state_index(&m.extra.profession)
                .is_none();
        // Only the main hand's click counts as talking, or makes a villager without offers shake
        // its head.
        let main_hand = self.hand == Hand::Main;
        if main_hand {
            self.award_custom_stat("talked_to_villager", 1);
        }
        if unresolved {
            if main_hand {
                let mut events = Vec::new();
                villager::set_unhappy(&mut self.mobs[index], &mut events);
                self.handle_mob_events(events)?;
            }
            return Ok(true);
        }
        let Some(index) = (self.ensure_offers(index)).filter(|i| !self.mobs[*i].removed) else {
            return Ok(true);
        };
        let m = &self.mobs[index];
        let trade = m.extra.trade.as_deref().cloned().unwrap_or_default();
        if trade.offers.is_empty() {
            if main_hand && species == Species::Villager {
                let mut events = Vec::new();
                villager::set_unhappy(&mut self.mobs[index], &mut events);
                self.handle_mob_events(events)?;
            }
            return Ok(true);
        }
        let villager = species == Species::Villager;
        let profession = if villager {
            m.extra.profession.id()
        } else {
            "minecraft:wandering_trader".into()
        };
        let level = if villager {
            m.extra.villager_level.max(1)
        } else {
            1
        };
        let mut session = merchant::Session::new(trade.offers, villager);
        session.xp = trade.xp;
        session.level = level;
        session.profession = profession;
        session.variant = type_id(m).to_owned();
        session.random.clone_from(&m.random);
        session.origin = [m.position.x, m.position.y, m.position.z];
        session.take_mob_clock(m);
        let (id, name) = (
            m.id,
            m.custom_name.as_ref().map(|plain| {
                m.custom_name_text
                    .clone()
                    .unwrap_or_else(|| Text::literal(plain))
            }),
        );
        if villager {
            session.reputation = self.villager_reputation(id);
            session.hero = self.hero_amplifier();
            for seq in merchant::Session::sequences_needed(
                &self.stations().trades,
                &session.profession,
                level,
            ) {
                let r = self.rand_sequences.lend(&seq, self.level.seed);
                session.sequences.insert(seq, r);
            }
        }
        // startTrading: updateSpecialPrices, then the screen opens.
        session.update_special_prices();
        // The mob owns the live offers even while a menu is open.
        {
            let trade = self.mobs[index].extra.trade.get_or_insert_default();
            trade.offers = session.offers.clone();
        }
        // setTradingPlayer: a wandering trader stands still while trading, a
        // villager's brain follows and looks at the player
        // (LookAndFollowTradingPlayerSink).
        self.mobs[index].extra.flag2 = true;
        self.open_merchant_state(MerchantState {
            session: Box::new(session),
            scroll: 0,
            dragging: false,
            focused: None,
            mob: Some(id),
            name,
        });
        Ok(true)
    }
    /// Apply the villager AI's request to generate its offers.
    pub(super) fn merchant_offers_generated(&mut self, mob: u32) {
        if let Some(i) = self.mobs.iter().position(|m| m.id == mob) {
            self.ensure_offers(i);
        }
    }
    /// `WorkAtPoi.start`'s restock asked before the offers exist:
    /// `shouldRestock`'s `getOffers` rolls them here, then its counters,
    /// catch-up demand and `restock` run on the new offers.
    pub(super) fn merchant_restock_offers(&mut self, mob: u32) {
        let Some(index) = self.mobs.iter().position(|m| m.id == mob) else {
            return;
        };
        let (game_time, day) = (self.world.game_time, self.world.day_time.div_euclid(24000));
        // Vanilla `shouldRestock` rolls a not-yet-made offer list only when
        // it asks for the offers: catch-up demand on a new day, or
        // `needsToRestock` when restocking is allowed. Otherwise the offers
        // stay unrolled; only the check day is stamped.
        let rolls = self.mobs[index].extra.trade.as_ref().map_or_else(
            || merchant::Trader::default().restock_rolls_offers(game_time, day),
            |t| t.restock_rolls_offers(game_time, day),
        );
        if !rolls {
            match &mut self.mobs[index].extra.trade {
                Some(t) => t.check_day = day,
                None => {
                    self.mobs[index].extra.trade = Some(Box::new(merchant::Trader {
                        unset: true,
                        check_day: day,
                        ..Default::default()
                    }));
                }
            }
            return;
        }
        let Some(index) = self.ensure_offers(index) else {
            return;
        };
        let Some(t) = self.mobs[index].extra.trade.as_mut().filter(|t| !t.unset) else {
            return;
        };
        let before = t.offers.clone();
        let before_restock = (t.last_restock, t.restocks_today);
        let restock = t.should_restock(game_time, day);
        let restocks_today = t.restocks_today;
        let mut canceled = false;
        if restock
            && mod_api::__private::listened(mod_api::HookId::VillagerRestock)
            && let Some(merchant) = self.entity(mob).and_then(|entity| self.merchant(entity))
        {
            self.native_villager_restock(merchant, restocks_today, &mut canceled);
        }
        let Some(t) = (self.mobs.iter_mut())
            .find(|m| m.id == mob && !m.removed)
            .and_then(|m| m.extra.trade.as_mut())
            .filter(|t| !t.unset)
        else {
            return;
        };
        let restock = restock && !canceled;
        if restock {
            t.restock(game_time);
        }
        // shouldRestock also catches up missed demand on a new day.
        if restock || t.offers != before || (t.last_restock, t.restocks_today) != before_restock {
            self.merchant_restocked(mob);
        }
    }
    /// `Villager.updateSpecialPrices` after restock: the live offers, result
    /// slot and offer packet all change before the trading player's next click.
    pub(super) fn merchant_restocked(&mut self, id: u32) {
        self.merchant_refresh_local(id);
        self.lan_merchant_reputation(id);
    }
    /// `Villager.updateSpecialPrices` for the current local trading player.
    fn merchant_refresh_local(&mut self, id: u32) {
        if !self
            .station
            .as_ref()
            .and_then(|s| s.merchant.as_ref())
            .is_some_and(|m| m.mob == Some(id))
        {
            return;
        }
        let Some(uuid) = self.player_uuid_of(self.lan_acting) else {
            return;
        };
        let reputation = self.villager_reputation_of(id, uuid);
        let hero = self.hero_amplifier();
        self.menu_session(|menu, env, _| {
            if let Some(session) = menu.merchant.as_mut() {
                session.reputation = reputation;
                session.hero = hero;
                session.update_special_prices();
            }
            menu.merchant_update(env);
            Some(true)
        });
    }
    /// `Villager.setTradingPlayer(null)`: retain the current special prices;
    /// the next opening recalculates them.
    pub(super) fn merchant_closed(&mut self, state: &mut MerchantState) {
        self.merchant_sync_in(&mut state.session, state.mob);
        let session = &mut state.session;
        let Some(id) = state.mob else { return };
        let professions = self.stations().professions.clone();
        let Some(m) = self.mobs.iter_mut().find(|m| m.id == id) else {
            return;
        };
        m.extra.flag2 = false;
        if session.villager && professions.state_index(&m.extra.profession).is_none() {
            return;
        }
        if session.villager {
            m.extra.villager_level = session.level.max(1);
        }
        m.extra.flag2 = false;
        *m.random = session.random.clone();
        m.ambient_timer = session.ambient_sound_time;
        let trade = m.extra.trade.get_or_insert_default();
        trade.xp = session.xp;
        trade.offers = session.offers.clone();
    }
    /// Opens a merchant menu without a mob (horizon-ctl `trade`).
    pub(super) fn open_merchant(&mut self, profession: &str, variant: &str, level: i32) {
        let profession = if profession.contains(':') {
            profession.to_owned()
        } else {
            format!("minecraft:{profession}")
        };
        let variant = format!("minecraft:{}", variant.trim_start_matches("minecraft:"));
        let level = level.clamp(1, 5);
        let origin = self
            .player
            .as_ref()
            .map_or([0.0; 3], |p| [p.position.x, p.position.y, p.position.z]);
        let mut offers = Vec::new();
        for l in 1..=level {
            let set = self.stations().trades.set_for(&profession, l);
            offers.extend(self.offers_from_set(&set, &variant, origin));
        }
        let mut session = merchant::Session::new(offers, true);
        session.profession = profession;
        session.variant = variant;
        session.level = level;
        session.xp = merchant::min_xp(level);
        session.origin = origin;
        self.open_merchant_state(MerchantState {
            session: Box::new(session),
            scroll: 0,
            dragging: false,
            focused: None,
            mob: None,
            name: None,
        });
    }
    /// A server's trading window (no mob here: the server keeps it).
    pub(super) fn open_remote_merchant(&mut self, session: merchant::Session, name: Option<Text>) {
        self.open_merchant_state(MerchantState {
            session: Box::new(session),
            scroll: 0,
            dragging: false,
            focused: None,
            mob: None,
            name,
        });
    }
    fn open_merchant_state(&mut self, state: MerchantState) {
        let mut s = Station::new_kind(Kind::Merchant, [0, 0, 0]);
        s.merchant = Some(Box::new(state));
        self.station = Some(s);
        self.set_screen(super::Screen::Inventory);
        self.capture(false);
        self.right = false;
    }
    /// The trading mob's random before a menu click (it ticks meanwhile).
    pub(super) fn merchant_sync_in(&self, session: &mut merchant::Session, mob: Option<u32>) {
        if let Some(m) = mob.and_then(|id| self.mobs.iter().find(|m| m.id == id)) {
            session.random.clone_from(&m.random);
            session.take_mob_clock(m);
            session.origin = [m.position.x, m.position.y, m.position.z];
            if let Some(trade) = m.extra.trade.as_deref() {
                session.offers = trade.offers.clone();
                session.xp = trade.xp;
            }
        }
    }
    /// After a menu click: the session back to the station, its random to
    /// the mob, and what it did (orbs, level-ups, the yes/no voice).
    pub(super) fn merchant_sync_out(&mut self, session: Box<merchant::Session>) {
        let mob = self
            .station
            .as_ref()
            .and_then(|s| s.merchant.as_ref())
            .and_then(|m| m.mob);
        if mob
            .and_then(|id| self.mobs.iter().find(|m| m.id == id))
            .is_some_and(|m| {
                m.species() == Species::Villager
                    && self
                        .stations()
                        .professions
                        .state_index(&m.extra.profession)
                        .is_none()
            })
        {
            if let Some(m) = self.station.as_mut().and_then(|s| s.merchant.as_mut()) {
                m.session = session;
                m.session.unheard = false;
            }
            return;
        }
        let (mut session, traded) = self.merchant_apply(session, mob);
        self.merchant_traded(mob, &mut session.offers, &traded);
        if let Some(m) = self.station.as_mut().and_then(|s| s.merchant.as_mut()) {
            m.session = session;
        }
    }
    /// What a menu click's session did, applied to the world and its mob;
    /// with the index of the offer of each trade made, for `merchant_traded`.
    pub(super) fn merchant_apply(
        &mut self,
        session: Box<merchant::Session>,
        mob: Option<u32>,
    ) -> (Box<merchant::Session>, Vec<usize>) {
        let mut session = session;
        let events = std::mem::take(&mut session.events);
        let mut traded = Vec::new();
        let (villager, origin) = (session.villager, session.origin);
        if let Some(m) = mob.and_then(|id| self.mobs.iter_mut().find(|m| m.id == id)) {
            *m.random = session.random.clone();
            m.ambient_timer = session.ambient_sound_time;
            if villager {
                m.extra.villager_level = session.level.max(1);
            }
        }
        for e in events {
            match e {
                merchant::Event::OffersRefreshed => {}
                merchant::Event::OffersRolled { start } => {
                    session.unheard = false;
                    if let Some(id) = mob {
                        let rolled = session.offers.split_off(start.min(session.offers.len()));
                        // The merchant answers a listener with the trade just made.
                        if let Some(m) = self.mobs.iter_mut().find(|m| m.id == id) {
                            let trade = m.extra.trade.get_or_insert_default();
                            trade.offers = session.offers.clone();
                            trade.xp = session.xp;
                        }
                        let offers = self.merchant_offers_heard(id, session.level, rolled);
                        session.offers.extend(offers);
                        session.update_special_prices();
                    }
                }
                merchant::Event::Orb(v) => {
                    self.add_orb([origin[0], origin[1] + 0.5, origin[2]], v as u32)
                }
                merchant::Event::LevelUp(_) => {
                    if let Some(m) = mob.and_then(|id| self.mobs.iter_mut().find(|m| m.id == id)) {
                        m.add_effect("minecraft:regeneration", 200, 0);
                    }
                }
                merchant::Event::TradeUpdated(yes, pitch) => {
                    let sound = match (villager, yes) {
                        (true, true) => "minecraft:entity.villager.yes",
                        (true, false) => "minecraft:entity.villager.no",
                        (false, true) => "minecraft:entity.wandering_trader.yes",
                        (false, false) => "minecraft:entity.wandering_trader.no",
                    };
                    self.audio.play(sound, Some(origin), 1.0, pitch);
                }
                merchant::Event::Traded(index, _offer) => {
                    traded.push(index);
                }
                merchant::Event::TradeSound => {
                    let sound = if villager {
                        "minecraft:entity.villager.yes"
                    } else {
                        "minecraft:entity.wandering_trader.yes"
                    };
                    self.audio.play(sound, Some(origin), 1.0, 1.0);
                }
            }
        }
        // Offer hooks above may edit the live session. Publish that final state
        // so the next click, AI restock and save all see the same offers.
        if let Some(m) = mob.and_then(|id| self.mobs.iter_mut().find(|m| m.id == id)) {
            let trade = m.extra.trade.get_or_insert_default();
            trade.offers = session.offers.clone();
            trade.xp = session.xp;
        }
        (session, traded)
    }
    /// `MerchantResultSlot.onTake` for each trade made (`traded` indices into
    /// the session's live `offers`): the statistic, `AbstractVillager.notifyTrade`'s
    /// `villager_trade` trigger, then the mods' `native_trade_with_villager`
    /// for a server's player (when the trader is still in the level), which
    /// may change the live offer (Bukkit's `PlayerTradeEvent#getTrade`).
    pub(super) fn merchant_traded(
        &mut self,
        mob: Option<u32>,
        offers: &mut [MerchantOffer],
        traded: &[usize],
    ) {
        if !traded.is_empty()
            && let Some(id) = mob
        {
            self.villager_trade_pending(id);
        }
        for index in traded {
            let Some(offer) = offers.get_mut(*index) else {
                continue;
            };
            self.award_custom_stat("traded_with_villager", 1);
            let merchant = mob.and_then(|id| self.mobs.iter().find(|m| m.id == id));
            let kind = merchant.map(super::native_hooks::mob_kind);
            let villager = merchant.map(|m| self.mob_entity(m));
            if let Some(villager) = villager {
                self.trigger_trade(&villager, &offer.result);
            }
            // TradeWithVillagerEvent: on the server, in the player's turn.
            if let (Some(id), Some(kind), Some(_)) = (mob, kind, self.lan_acting) {
                self.native_trade_with_villager(id, &kind, offer);
            }
        }
    }
    /// `MerchantScreen.postButtonClick`: move the payment in the client
    /// menu before sending the selection to the server.
    fn try_move_items(&mut self, index: usize) {
        self.menu_session(|menu, env, _| {
            menu.merchant_select(env, index);
            Some(true)
        });
        if self.remote.is_some() {
            self.send(horizon_protocol::packets::play::Serverbound::SelectTrade(
                horizon_protocol::packets::play::SelectTrade { item: index as i32 },
            ));
        }
    }
    /// Clicks on the offer list; true when one was hit. A press on the
    /// scroller holds it (`MerchantScreen.mouseClicked`).
    pub(super) fn merchant_click(&mut self, local: (f32, f32)) -> bool {
        let Some(m) = self.station.as_mut().and_then(|s| s.merchant.as_mut()) else {
            return false;
        };
        m.dragging = on_scroller(local, m.session.offers.len());
        if m.dragging {
            return true;
        }
        for i in 0..7 {
            let (x, y) = (5.0 + SHIFT, 18.0 + 20.0 * i as f32);
            if local.0 >= x
                && local.0 < x + 88.0
                && local.1 >= y
                && local.1 < y + 20.0
                && i + m.scroll < m.session.offers.len()
            {
                let index = i + m.scroll;
                if let Some(m) = self.station.as_mut().and_then(|s| s.merchant.as_mut()) {
                    m.focused = Some(index);
                }
                self.audio
                    .play("minecraft:ui.button.click", None, 0.25, 1.0);
                self.try_move_items(index);
                return true;
            }
        }
        false
    }
    /// The Repeat Recipe/Trade key (26.4) presses the focused offer button again,
    /// key repeats included, so holding it refills the payment slots after every
    /// trade. Focus stays on the button through slot clicks
    /// (`ContainerEventHandler.mouseClicked`).
    pub(super) fn merchant_key(&mut self, key: winit::keyboard::KeyCode) -> bool {
        // 26.4 moved the repeat off Space and Enter onto its own key (R by default).
        self.repeat_recipe_trade(key) && self.repeat_trade()
    }
    /// `MerchantScreen.tryRepeatTrade`.
    pub(super) fn repeat_trade(&mut self) -> bool {
        let Some(m) = self.station.as_ref().and_then(|s| s.merchant.as_ref()) else {
            return false;
        };
        // Buttons past the last offer are hidden, and a hidden button is inactive.
        let Some(index) = m.focused.filter(|&index| index < m.session.offers.len()) else {
            return false;
        };
        self.audio
            .play("minecraft:ui.button.click", None, 0.25, 1.0);
        self.try_move_items(index);
        true
    }
    /// The offer buttons a controller can focus (GUI origin relative).
    pub(super) fn merchant_targets(&self) -> Vec<[f32; 4]> {
        let Some(m) = self.station.as_ref().and_then(|s| s.merchant.as_ref()) else {
            return Vec::new();
        };
        (0..7)
            .filter(|i| i + m.scroll < m.session.offers.len())
            .map(|i| [5.0 + SHIFT, 18.0 + 20.0 * i as f32, 88.0, 20.0])
            .collect()
    }
    /// `MerchantScreen.mouseDragged`: the held scroller follows the cursor.
    pub(super) fn merchant_drag(&mut self) {
        let Some(size) = self
            .renderer
            .as_ref()
            .map(|r| [r.config.width, r.config.height])
        else {
            return;
        };
        let (_, oy) = self.inventory_origin(&HudBatch::new(size, self.settings.gui_scale_inputs()));
        let y = self.cursor.input().1 - oy;
        if let Some(m) = self.station.as_mut().and_then(|s| s.merchant.as_mut())
            && m.dragging
        {
            m.scroll = drag_scroll(y, m.session.offers.len());
        }
    }
    pub(super) fn merchant_scroll(&mut self, d: f32) {
        let Some(m) = self.station.as_mut().and_then(|s| s.merchant.as_mut()) else {
            return;
        };
        if m.session.offers.len() > 7 {
            let max = m.session.offers.len() - 7;
            m.scroll = scrolled(m.scroll, max, d);
        }
    }
    /// `MerchantScreen` rendering.
    pub(super) fn draw_merchant(&mut self, batch: &mut HudBatch) -> bool {
        let cursor = self.cursor.pixel();
        let (ox, oy) = self.inventory_origin(batch);
        let local = (cursor.0 - ox, cursor.1 - oy);
        let Some(m) = self.station.as_ref().and_then(|s| s.merchant.as_ref()) else {
            return false;
        };
        let (progress, custom) = (m.progress(), m.name.clone());
        let (profession, level, xp, scroll, shop, future, focused, dragging) = (
            m.session
                .profession
                .trim_start_matches("minecraft:")
                .to_owned(),
            m.session.level,
            m.session.xp,
            m.scroll,
            m.session.selection_hint,
            m.session.future_xp,
            m.focused,
            m.dragging,
        );
        let offers = m.session.offers.clone();
        let costs: Vec<ItemStack> = offers.iter().map(|o| o.cost_a(self.items())).collect();
        self.render_transparent_background("merchant", batch);
        let atlas = &self.gui.atlas;
        // `MerchantScreen.extractBackground` uses a 512x256 source texture.
        batch.texture_blit_baked(
            atlas,
            "gui/container/villager",
            [ox + SHIFT, oy, 276.0, 166.0],
            [0.0; 2],
            [512.0, 256.0],
        );
        self.draw_screen_phase(batch, horizon_client::screen_draw::RenderPhase::Background);
        let tr = |k: &str, f: &str| horizon_client::lang::get_or(k, f);
        let name = merchant_display_name(progress, &profession, custom);
        // The screen's title is the merchant's name; its label adds the level.
        super::screen_info::name_container(|| name.plain());
        // `StringDecomposer.iterateFormatted`: `§` codes a name holds apply at draw time.
        let title = merchant_title(progress, level, name).resolve_legacy();
        let tw = atlas.font.width_text(&title);
        batch.text_styled(
            atlas,
            &title,
            ox + SHIFT + (49.0 + 138.0 - (tw / 2.0).floor()),
            oy + 6.0,
            GREY,
            false,
        );
        let trades = tr("merchant.trades", "Trades");
        let tw = HudBatch::text_width(atlas, &trades);
        batch.text(
            atlas,
            &trades,
            ox + SHIFT + 5.0 - (tw / 2.0).floor() + 48.0,
            oy + 6.0,
            GREY,
            false,
        );
        batch.text(
            atlas,
            &tr("container.inventory", "Inventory"),
            ox + SHIFT + 107.0,
            oy + 72.0,
            GREY,
            false,
        );
        if offers.get(shop).is_some_and(MerchantOffer::out_of_stock) {
            batch.sprite(
                atlas,
                "gui/sprites/container/villager/out_of_stock",
                ox + SHIFT + 182.0,
                oy + 35.0,
            );
        }
        // Experience bar (levels 1-4).
        if progress && level < 5 {
            batch.sprite(
                atlas,
                "gui/sprites/container/villager/experience_bar_background",
                ox + SHIFT + 136.0,
                oy + 16.0,
            );
            let min = merchant::min_xp(level);
            if xp >= min && merchant::can_level_up(level) {
                let mult = 102.0 / (merchant::max_xp(level) - min) as f32;
                let w = ((mult * (xp - min) as f32).floor()).min(102.0);
                batch.sprite_part(
                    atlas,
                    "gui/sprites/container/villager/experience_bar_current",
                    ox + SHIFT + 136.0,
                    oy + 16.0,
                    w / 102.0,
                );
                if future > 0 {
                    let fw = (future as f32 * mult).floor().min(102.0 - w);
                    if let Some(mut r) = atlas
                        .sprites
                        .get("gui/sprites/container/villager/experience_bar_result")
                        .copied()
                    {
                        let du = (r.u1 - r.u0) / r.w as f32;
                        r.u0 += w * du;
                        r.u1 = r.u0 + fw * du;
                        batch.rect_uv(ox + SHIFT + 136.0 + w, oy + 16.0, fw, 5.0, r, u32::MAX);
                    }
                }
            }
        }
        // Scroller (`extractScroller`): its thumb, or the disabled sprite.
        if let Some([x, y, w, h]) = scroller_rect(offers.len(), scroll) {
            batch.sprite(
                atlas,
                "gui/sprites/container/villager/scroller",
                ox + x,
                oy + y,
            );
            if let Some(cursor) = scroller_cursor(local, [x, y, w, h], dragging) {
                request_cursor(cursor);
            }
        } else {
            batch.sprite(
                atlas,
                "gui/sprites/container/villager/scroller_disabled",
                ox + SHIFT + 94.0,
                oy + 18.0,
            );
        }
        // Offer buttons.
        let mut tooltip: Option<ItemStack> = None;
        // `createScrollableLayout`'s `GroupNarration.list`, tab group 3: the offer
        // under the mouse and its place among them all.
        let list = horizon_client::widgets::key_of(&"trade offers");
        horizon_client::widgets::narratable(|| {
            let (x, y) = (ox + SHIFT + 5.0, oy + 18.0);
            let hovered = (0..7)
                .find(|&row| {
                    horizon_client::ui::hovered(cursor, x, y + 20.0 * row as f32, 88.0, 20.0)
                })
                .map(|row| scroll + row)
                .filter(|&index| index < offers.len());
            Narratable::container_list(offers.len(), hovered, [x, y, 88.0, 140.0])
                .key(list)
                .order(3)
        });
        for (row, (index, offer)) in offers.iter().enumerate().skip(scroll).take(7).enumerate() {
            let (bx, by) = (ox + SHIFT + 5.0, oy + 18.0 + 20.0 * row as f32);
            let hover = local.0 >= 5.0 + SHIFT
                && local.0 < 93.0 + SHIFT
                && local.1 >= 18.0 + 20.0 * row as f32
                && local.1 < 38.0 + 20.0 * row as f32;
            horizon_client::widgets::narratable(|| {
                let rect = [bx, by, 88.0, 20.0];
                // The tooltips, and the mods' part in them, are for the offer it can speak of.
                let title = if hover || horizon_client::widgets::narration_focused(rect) {
                    let lines = |stack: &ItemStack| self.tooltip_from_item(stack);
                    trade_offer_narration(
                        (costs[index].count, lines(&costs[index])),
                        offer.cost_b().map(|b| (b.count, lines(&b))),
                        (offer.result.count, lines(&offer.result)),
                        offer.out_of_stock(),
                        &super::screen_info::tr,
                    )
                } else {
                    String::new()
                };
                Narratable::named(title, rect, true)
                    .without_tooltip()
                    .child_of(list, index)
            });
            let sprite = if hover || focused == Some(row + scroll) {
                "gui/sprites/widget/button_highlighted"
            } else {
                "gui/sprites/widget/button"
            };
            batch.sprite_scaled(&self.gui.atlas, sprite, bx, by, 88.0, 20.0, u32::MAX);
            let y = oy + 16.0 + 1.0 + 20.0 * row as f32 + 2.0;
            let base = offer.base_cost_a.stack.clone();
            let cost_a = costs[index].clone();
            let x = ox + SHIFT + 10.0;
            if base.count == cost_a.count {
                self.draw_item(batch, &cost_a, x, y);
            } else {
                // Discounted: the base price struck through, then the new price.
                self.draw_item(
                    batch,
                    &ItemStack {
                        count: 1,
                        ..cost_a.clone()
                    },
                    x,
                    y,
                );
                let atlas = &self.gui.atlas;
                let t = base.count.to_string();
                batch.text(
                    atlas,
                    &t,
                    x + 17.0 - HudBatch::text_width(atlas, &t),
                    y + 9.0,
                    u32::MAX,
                    true,
                );
                let t = cost_a.count.to_string();
                batch.text(
                    atlas,
                    &t,
                    x + 14.0 + 17.0 - HudBatch::text_width(atlas, &t),
                    y + 9.0,
                    u32::MAX,
                    true,
                );
                batch.sprite(
                    atlas,
                    "gui/sprites/container/villager/discount_strikethrough",
                    x + 7.0,
                    y + 12.0,
                );
            }
            if let Some(b) = offer.cost_b() {
                self.draw_item(batch, &b, ox + SHIFT + 40.0, y);
            }
            let arrow = if offer.out_of_stock() {
                "trade_arrow_out_of_stock"
            } else {
                "trade_arrow"
            };
            batch.sprite(
                &self.gui.atlas,
                &format!("gui/sprites/container/villager/{arrow}"),
                ox + SHIFT + 60.0,
                y + 3.0,
            );
            self.draw_item(batch, &offer.result, ox + SHIFT + 73.0, y);
            if hover && self.carried.is_none() {
                let rel = local.0 - (5.0 + SHIFT);
                tooltip = if rel < 20.0 {
                    Some(cost_a)
                } else if rel > 30.0 && rel < 50.0 {
                    offer.cost_b()
                } else if rel > 65.0 {
                    Some(offer.result.clone())
                } else {
                    None
                };
            }
        }
        let offer_tooltip = tooltip.is_some();
        // Slots, hover highlight, carried stack, tooltip.
        let slots: Vec<usize> = (0..36)
            .chain([INPUT, INPUT + 1, RESULT])
            .filter(|&i| !self.screen_slot_hidden(i))
            .collect();
        let drag = self.drag_view();
        self.draw_hovered_slot_highlight(batch, false, ox, oy);
        for i in slots {
            let (sx, sy) = self.slot_position(i);
            horizon_client::widgets::target_as(
                [ox + sx, oy + sy, 16.0, 16.0],
                horizon_client::widgets::Kind::Slot,
            );
            let stack = self.slot_mut(i).clone();
            self.draw_slot_item(batch, drag.as_ref(), i, &stack, ox + sx, oy + sy);
        }
        self.draw_hovered_slot_highlight(batch, true, ox, oy);
        if let Some(slot) = self.slot_at(batch, cursor.0, cursor.1)
            && tooltip.is_none()
        {
            tooltip = self.slot_mut(slot).clone();
        }
        // An out-of-stock trade: "the villager needs to restock" over the
        // result (isHovering(186, 35, 22, 21), canRestock).
        let deprecated = progress
            && offers.get(shop).is_some_and(MerchantOffer::out_of_stock)
            && local.0 >= 186.0 + SHIFT - 1.0
            && local.0 < 186.0 + SHIFT + 22.0 + 1.0
            && local.1 >= 35.0 - 1.0
            && local.1 < 35.0 + 21.0 + 1.0;
        let browser_tip = self.draw_mod_browser(batch);
        self.draw_screen_phase(batch, horizon_client::screen_draw::RenderPhase::Foreground);
        if self.carried.is_some() {
            self.draw_carried(batch);
            if let Some(stack) = tooltip.filter(|s| self.tooltip_with_carried(s)) {
                self.draw_stack_tooltip(batch, &stack, cursor.0, cursor.1);
            }
        } else if deprecated {
            let text = horizon_client::lang::get_or(
                "merchant.deprecated",
                "Villagers restock up to two times per day.",
            );
            let lines: Vec<(String, u32)> =
                text.split('\n').map(|l| (l.to_owned(), u32::MAX)).collect();
            self.draw_tooltip_lines(batch, &lines, cursor.0, cursor.1);
        } else if let Some(stack) = tooltip {
            if offer_tooltip {
                self.draw_unsplit_stack_tooltip(batch, &stack, cursor.0, cursor.1);
            } else {
                self.draw_stack_tooltip(batch, &stack, cursor.0, cursor.1);
            }
        }
        if let Some(tooltip) = browser_tip {
            self.draw_mod_browser_tooltip(batch, tooltip);
        }
        true
    }
}

/// `TradeOfferButton.createNarrationMessage`: the count and tooltip lines of
/// each cost and of the result.
fn trade_offer_narration(
    cost_a: (u32, Vec<String>),
    cost_b: Option<(u32, Vec<String>)>,
    result: (u32, Vec<String>),
    out_of_stock: bool,
    tr: super::screen_info::Tr<'_>,
) -> String {
    let count_and_item = |(count, lines): (u32, Vec<String>)| {
        tr(
            "narration.count_and_item",
            &[&count.to_string(), &lines.join(" ")],
        )
    };
    let (cost_a, result) = (count_and_item(cost_a), count_and_item(result));
    let offer = match cost_b.map(count_and_item) {
        None => tr("narration.trade_offer.one_cost", &[&cost_a, &result]),
        Some(cost_b) => tr(
            "narration.trade_offer.two_costs",
            &[&cost_a, &cost_b, &result],
        ),
    };
    if out_of_stock {
        tr("narration.trade_offer.out_of_stock", &[&offer])
    } else {
        offer
    }
}

/// Whether a press at `local` (GUI origin relative) lands on the offer list's
/// scroller, which only takes it when there are more than 7 offers.
fn on_scroller(local: (f32, f32), offers: usize) -> bool {
    let x = SHIFT + 94.0;
    offers > 7
        && local.0 > x
        && local.0 < x + 6.0
        && local.1 > 18.0
        && local.1 <= 18.0 + 139.0 + 1.0
}
/// `MerchantScreen.extractScroller`: the thumb's rectangle (GUI origin
/// relative) while the offers overflow; the track's 139 px, the thumb's 27.
fn scroller_rect(offers: usize, scroll: usize) -> Option<[f32; 4]> {
    let steps = offers as i32 + 1 - 7;
    if steps <= 1 {
        return None;
    }
    let left = 139 - (27 + (steps - 1) * 139 / steps);
    let step = 1 + left / steps + 139 / steps;
    let mut y = (scroll as i32 * step).min(113);
    if scroll as i32 == steps - 1 {
        y = 113;
    }
    Some([SHIFT + 94.0, 18.0 + y as f32, 6.0, 27.0])
}
/// `MerchantScreen.extractScroller`'s cursor: only the thumb asks, a hand
/// until it is dragged and the vertical resize while it is held.
fn scroller_cursor(local: (f32, f32), rect: [f32; 4], dragging: bool) -> Option<Cursor> {
    let [x, y, w, h] = rect;
    (local.0 >= x && local.0 < x + w && local.1 >= y && local.1 <= y + h).then_some(if dragging {
        Cursor::ResizeNs
    } else {
        Cursor::PointingHand
    })
}
/// The first shown offer for the scroller dragged to `y` (GUI origin
/// relative): the 139-px track starts at 18 and the scroller is 27 px tall.
fn drag_scroll(y: f32, offers: usize) -> usize {
    let max = offers.saturating_sub(7) as i32;
    let offs = (y - 18.0 - 13.5) / (139.0 - 27.0);
    ((offs * max as f32 + 0.5) as i32).clamp(0, max) as usize
}

/// `MerchantScreen.mouseScrolled`: `Mth.clamp((int)(scrollOff - scrollY), 0, max)`,
/// so a fractional wheel step that truncates to zero does not move the list.
fn scrolled(scroll: usize, max: usize, d: f32) -> usize {
    ((scroll as f64 - f64::from(d)) as i32).clamp(0, max as i32) as usize
}

#[cfg(test)]
#[path = "tests/random_sequences_save_tests.rs"]
mod random_sequences_save_tests;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_trade_offer_says_its_costs_result_and_stock() {
        let tr = |key: &str, args: &[&str]| format!("{key}({})", args.join(", "));
        let item = |count, lines: &[&str]| (count, lines.iter().map(|l| (*l).into()).collect());
        assert_eq!(
            trade_offer_narration(
                item(20, &["Wheat"]),
                None,
                item(1, &["Emerald"]),
                false,
                &tr
            ),
            "narration.trade_offer.one_cost(narration.count_and_item(20, Wheat), \
             narration.count_and_item(1, Emerald))"
        );
        assert_eq!(
            trade_offer_narration(
                item(5, &["Emerald"]),
                Some(item(1, &["Book"])),
                item(1, &["Enchanted Book", "Mending"]),
                true,
                &tr
            ),
            "narration.trade_offer.out_of_stock(narration.trade_offer.two_costs(\
             narration.count_and_item(5, Emerald), narration.count_and_item(1, Book), \
             narration.count_and_item(1, Enchanted Book Mending)))"
        );
    }

    /// `MerchantScreen.mouseScrolled`: the offset is `(int)(scrollOff - scrollY)`
    /// clamped, so the list moves by as many rows as the event's delta and a
    /// fractional delta still moves one row (the truncation is after the
    /// subtraction). Horizon moved exactly one row per event.
    #[test]
    fn the_offers_scroll_by_the_wheel_delta() {
        assert_eq!(scrolled(3, 5, 1.0), 2, "one notch down");
        assert_eq!(scrolled(3, 5, -1.0), 4, "one notch up");
        assert_eq!(scrolled(3, 5, 0.25), 2, "a fraction still moves a row");
        assert_eq!(scrolled(3, 5, 2.5), 0, "a two-and-a-half notch event");
        assert_eq!(scrolled(0, 5, 1.0), 0, "clamped at the top");
        assert_eq!(scrolled(5, 5, -1.0), 5, "clamped at the bottom");
    }

    #[test]
    fn scroller_takes_presses_only_with_more_than_seven_offers() {
        let x = SHIFT + 97.0;
        assert!(on_scroller((x, 20.0), 8));
        assert!(!on_scroller((x, 20.0), 7));
        // The track's edges: x is exclusive both ways, y includes 158.
        assert!(!on_scroller((SHIFT + 94.0, 20.0), 8));
        assert!(!on_scroller((SHIFT + 100.0, 20.0), 8));
        assert!(!on_scroller((x, 18.0), 8));
        assert!(on_scroller((x, 158.0), 8));
        assert!(!on_scroller((x, 158.5), 8));
    }
    #[test]
    fn dragged_scroller_picks_the_nearest_offer() {
        // 10 offers: the list scrolls 3 steps over the track's 112 px.
        assert_eq!(drag_scroll(0.0, 10), 0);
        assert_eq!(drag_scroll(31.5, 10), 0);
        assert_eq!(drag_scroll(31.5 + 112.0 / 2.0, 10), 2);
        assert_eq!(drag_scroll(31.5 + 112.0, 10), 3);
        assert_eq!(drag_scroll(500.0, 10), 3);
    }

    /// `MerchantScreen.extractScroller`: the thumb, not the whole track, takes
    /// the cursor; the vertical resize while it is dragged.
    #[test]
    fn the_scroller_thumb_asks_for_its_cursor() {
        // 8 offers: steps 2, the thumb at the track's top, 139 px tall.
        let rect = scroller_rect(8, 0).unwrap();
        assert_eq!(rect, [44.0, 18.0, 6.0, 27.0]);
        let at = |x: f32, y: f32, dragging: bool| scroller_cursor((x, y), rect, dragging);
        assert_eq!(at(45.0, 19.0, false), Some(Cursor::PointingHand));
        assert_eq!(at(45.0, 19.0, true), Some(Cursor::ResizeNs));
        assert_eq!(at(43.0, 19.0, false), None);
        assert_eq!(at(45.0, 46.0, false), None);
        assert_eq!(at(45.0, 45.0, false), Some(Cursor::PointingHand));
        // 7 offers: the disabled scroller takes no cursor.
        assert!(scroller_rect(7, 0).is_none());
    }
}
