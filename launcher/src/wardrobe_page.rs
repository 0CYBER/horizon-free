//! The Wardrobe page (top bar, between Servers and Versions), in the glass look, shown when the
//! cosmetics service has a founder set to show (`horizon_launcher::shop`, `watch_shop`), or with
//! `HORIZON_COSMETICS=1`: the signed-in Microsoft account's skin wearing its items in 3D
//! (`viewer`: drag to turn, scroll to zoom, a hovered card tries its item on), a
//! row per slot, what the account owns for the chosen slot, the purchase history, one plain button
//! to the Shop tab ("Get more cosmetics"; `shop.rs`: browsing, prices, the
//! basket and the founder claim, paid on the website; "Claim for free" where Paddle doesn't sell:
//! `Claim::here`, decided by the service), and three switches:
//! Show my cosmetics (the account's, on the service), Hide
//! other players' cosmetics and Hide other players' trails and auras (the game's
//! `horizon-extras.txt`, `horizon_cosmetics::prefs`, also in its settings).
//!
//! It opens on the outfit kept on disk (`wardrobe::Saved`), so it shows offline and when the
//! service fails; a change shows at once and waits on disk until the service takes it. The talking
//! is `horizon_launcher::wardrobe`'s, on a background thread.
use super::*;
use crate::glass_ui as ui;
use gpui::RenderImage;
use horizon_cosmetics::prefs::{self, Others, Prefs};
use horizon_cosmetics::{Item, Slot, Texture};
use horizon_launcher::wardrobe::{Catalogue, Change, ClaimState, Error, Saved, Service, Session};
use horizon_theme::glass::{fill, ink, radius};
use servers_page::Field;
use std::collections::HashMap;
use std::sync::Arc;

mod marks;
mod purchases;
mod shop;
mod viewer;
pub(super) use marks::Marks;
pub(super) use shop::Shop;
use viewer::{Outfit, Viewer};
/// How long a line like "Equipped Founder Visor." stays.
const TOAST: Duration = Duration::from_secs(4);

/// The slots a row each, with their names. Name tags have no model; launcher themes are free in
/// Settings, not worn.
const SLOTS: [(&str, &str); 8] = [
    ("head", "Head"),
    ("back", "Back"),
    ("torso", "Shirt"),
    ("shoulder", "Shoulder pet"),
    ("companion", "Companion"),
    ("trail", "Trail"),
    ("aura", "Aura"),
    ("name_tag", "Name tag"),
];

/// Where the service stands, as the page tells it.
#[derive(Clone, PartialEq)]
enum Status {
    Loading,
    Ready,
    /// Not reached: changes wait on disk.
    Offline,
    /// It answered with a failure; the details line to copy.
    Failed(String),
    /// Mojang didn't confirm the account, in words.
    Account(String),
}

pub(super) struct Wardrobe {
    /// The Microsoft account it is for.
    uuid: String,
    saved: Saved,
    items: HashMap<String, Arc<Item>>,
    session: Option<Arc<Session>>,
    /// The skin and whether its arms are slim.
    skin: Option<(Arc<Texture>, bool)>,
    status: Status,
    busy: bool,
    /// The changes made since the trip on its way started, which its sync doesn't know of.
    meanwhile: Vec<Change>,
    slot: &'static str,
    /// The card under the pointer: its slot and item (None: "Nothing"), tried on in the view.
    hover: Option<(&'static str, Option<String>)>,
    /// The player in 3D, made on the first draw of the page.
    viewer: Option<gpui::Entity<Viewer>>,
    /// The outfit last handed to the viewer.
    shown: Option<Outfit>,
    /// The pointer turns the view (pressed in it, not let go yet).
    dragging: bool,
    toast: Option<(String, Instant)>,
}

/// What a background trip to the service brings back.
struct Trip {
    /// The account it was started for.
    uuid: String,
    saved: Saved,
    items: HashMap<String, Arc<Item>>,
    session: Option<Arc<Session>>,
    result: Result<(), Error>,
}

fn kept_claim(uuid: &str) -> Option<(String, horizon_launcher::wardrobe::Claim)> {
    Saved::load(&dir(), uuid)
        .me
        .filter(|m| m.uuid == uuid)
        .map(|m| (m.uuid, m.claim))
}

/// The launcher's data folder for the Wardrobe: per-account outfits, item files by hash.
fn dir() -> std::path::PathBuf {
    backend::data_dir().join("wardrobe")
}

/// The game language whose item names the launcher's language reads.
fn game_language() -> &'static str {
    match horizon_launcher::i18n::current().code() {
        "fr" => "fr_fr",
        "de" => "de_de",
        _ => "en_us",
    }
}

/// The account's skin as the preview takes it, 64×64 only: its own from the profile heads'
/// cache, else the default skin (Steve, Alex…) its UUID wears in the game, from the player's
/// prepared game files in `resources`. None (a stand-in figure) when neither reads.
fn skin(account: &account::Account, resources: &std::path::Path) -> Option<(Arc<Texture>, bool)> {
    let own = account.skin.as_ref().and_then(|(url, model)| {
        let cache = backend::data_dir().join("profile-heads");
        let png = horizon_launcher::heads::cached_skin(url, &cache)?;
        Some((skin_texture(&png)?, model == "slim"))
    });
    own.or_else(|| {
        let (file, slim) = horizon_launcher::heads::default_skin_file(resources, &account.uuid)?;
        Some((skin_texture(&std::fs::read(file).ok()?)?, slim))
    })
}

/// Whether two skins are the same picture and arms.
fn same_skin(a: &Option<(Arc<Texture>, bool)>, b: &Option<(Arc<Texture>, bool)>) -> bool {
    match (a, b) {
        (Some((a, x)), Some((b, y))) => x == y && a.rgba == b.rgba,
        (None, None) => true,
        _ => false,
    }
}

/// A plain figure's texture, for an account without a skin the preview can read: head and arms,
/// shirt and trousers in three greys, the outer layers empty.
fn plain() -> Texture {
    let mut rgba = vec![0u8; 64 * 64 * 4];
    for y in 0..64 {
        for x in 0..64 {
            let c: [u8; 4] = match (x, y) {
                (0..32, 0..16) | (40..56, 16..32) | (32..48, 48..64) => [196, 196, 204, 255],
                (16..40, 16..32) => [128, 132, 148, 255],
                (0..16, 16..32) | (16..32, 48..64) => [92, 94, 108, 255],
                _ => [0, 0, 0, 0],
            };
            rgba[(y * 64 + x) * 4..][..4].copy_from_slice(&c);
        }
    }
    Texture {
        width: 64,
        height: 64,
        rgba,
    }
}

/// Horizon's stand-in player, the website shop's own (`standInSkin` in horizon-site's
/// `components/shop/model.ts`): original art painted from rows, not Mojang's. The Shop dresses it
/// when the account has no skin the preview can read, so its pictures match the website's.
fn stand_in() -> Texture {
    const PALETTE: [(char, u32); 12] = [
        ('H', 0x3a2a4f),
        ('S', 0xe0a98a),
        ('W', 0xffffff),
        ('E', 0x4b3bb8),
        ('N', 0xc98f72),
        ('M', 0x9a5a4a),
        ('T', 0x5b3fd6),
        ('t', 0x4a32b8),
        ('L', 0xa08cff),
        ('P', 0x23305a),
        ('p', 0x1c2648),
        ('B', 0x1a1a22),
    ];
    // One letter per row of a face (each spread across it), or the face's rows; a lone letter
    // fills the face.
    let rows = |spec: &str, w: usize| -> Vec<String> {
        spec.chars().map(|c| c.to_string().repeat(w)).collect()
    };
    let lit = |r: &[&str]| -> Vec<String> { r.iter().map(|s| s.to_string()).collect() };
    let mirror =
        |r: &[String]| -> Vec<String> { r.iter().map(|s| s.chars().rev().collect()).collect() };
    let one = |c: &str| vec![c.to_owned()];
    let head_side = lit(&[
        "HHHHHHHH", "HHHHHHHH", "HHHHHHSS", "HHHHSSSS", "HHHSSSSS", "HHSSSSSS", "HSSSSSSS",
        "SSSSSSSS",
    ]);
    // top, bottom, right, front, left, back.
    let limb = |spec: &str| -> [Vec<String>; 6] {
        let first = &spec[..1];
        let last = &spec[spec.len() - 1..];
        [
            one(first),
            one(last),
            rows(spec, 4),
            rows(spec, 4),
            rows(spec, 4),
            rows(spec, 4),
        ]
    };
    let leg = || {
        let mut l = limb("PPPPPPPPPPBB");
        l[3] = [rows("PPPPPPP", 4), lit(&["pPPp"]), rows("PPBB", 4)].concat();
        l
    };
    let body_front = [
        lit(&["TTTSSTTT", "TTTTTTTT", "TTLTTTTT", "TTLTTTTT"]),
        rows("TTTTTtPP", 8),
    ]
    .concat();
    // Each box: where its faces start on the skin, its size (w, h, d), its six faces.
    let boxes = [
        (
            (0, 0),
            (8, 8, 8),
            [
                one("H"),
                one("S"),
                head_side.clone(),
                lit(&[
                    "HHHHHHHH", "HHHHHHHH", "HSSSSSSH", "SSSSSSSS", "SWESSEWS", "SSSNNSSS",
                    "SSMMMMSS", "SSSSSSSS",
                ]),
                mirror(&head_side),
                one("H"),
            ],
        ),
        (
            (16, 16),
            (8, 12, 4),
            [
                one("T"),
                one("P"),
                rows("TTTTTTTTTtPP", 4),
                body_front,
                rows("TTTTTTTTTtPP", 4),
                rows("TTTTTTTTTtPP", 8),
            ],
        ),
        ((40, 16), (4, 12, 4), limb("TTTtSSSSSSSS")),
        ((32, 48), (4, 12, 4), limb("TTTtSSSSSSSS")),
        ((0, 16), (4, 12, 4), leg()),
        ((16, 48), (4, 12, 4), leg()),
    ];
    let mut rgba = vec![0u8; 64 * 64 * 4];
    let mut fill = |x: usize, y: usize, w: usize, h: usize, face: &[String]| {
        let widest = face[0].chars().count();
        for j in 0..h {
            let row = &face[j.min(face.len() - 1)];
            for i in 0..w {
                let Some(c) = row.chars().nth(i.min(widest - 1)) else {
                    continue;
                };
                let Some((_, colour)) = PALETTE.iter().find(|(k, _)| *k == c) else {
                    continue;
                };
                let [_, r, g, b] = colour.to_be_bytes();
                rgba[((y + j) * 64 + x + i) * 4..][..4].copy_from_slice(&[r, g, b, 255]);
            }
        }
    };
    for ((u, v), (w, h, d), [top, bottom, right, front, left, back]) in boxes {
        fill(u + d, v, w, d, &top);
        fill(u + d + w, v, w, d, &bottom);
        fill(u, v + d, d, h, &right);
        fill(u + d, v + d, w, h, &front);
        fill(u + d + w, v + d, d, h, &left);
        fill(u + 2 * d + w, v + d, w, h, &back);
    }
    Texture {
        width: 64,
        height: 64,
        rgba,
    }
}

/// `stand_in()`, made once.
fn stand_in_skin() -> Arc<Texture> {
    static STAND_IN: std::sync::LazyLock<Arc<Texture>> =
        std::sync::LazyLock::new(|| Arc::new(stand_in()));
    STAND_IN.clone()
}

/// `plain()`, made once: the views compare skins by their file.
fn plain_skin() -> Arc<Texture> {
    static PLAIN: std::sync::LazyLock<Arc<Texture>> =
        std::sync::LazyLock::new(|| Arc::new(plain()));
    PLAIN.clone()
}

/// A 64×64 skin's PNG as the preview takes it.
fn skin_texture(png: &[u8]) -> Option<Arc<Texture>> {
    let image = image::load_from_memory(png).ok()?.to_rgba8();
    (image.dimensions() == (64, 64)).then(|| {
        Arc::new(Texture {
            width: 64,
            height: 64,
            rgba: image.into_raw(),
        })
    })
}

/// What the view shows: each slot's item, the hovered card's choice in its own slot.
fn worn_ids(
    equipped: &std::collections::BTreeMap<String, String>,
    hover: Option<&(&'static str, Option<String>)>,
) -> Vec<String> {
    let mut worn = equipped.clone();
    if let Some((slot, item)) = hover {
        match item {
            Some(id) => worn.insert((*slot).to_owned(), id.clone()),
            None => worn.remove(*slot),
        };
    }
    worn.into_values().collect()
}

/// The item files the catalogue names, kept or fetched (a missing one is left out).
fn fetch_items(service: &Service, catalogue: &Catalogue) -> HashMap<String, Arc<Item>> {
    let cache = dir().join("items");
    catalogue
        .items
        .iter()
        .filter(|e| e.theme.is_none())
        .filter_map(|e| Some((e.id.clone(), Arc::new(service.item_cached(e, &cache).ok()?))))
        .collect()
}

/// The catalogue (the kept one's items if the service isn't reached), a session proved with
/// Mojang, what waits sent, then the account's own answer with anything still waiting on top.
fn refresh(service: &Service, account: &account::Account, trip: &mut Trip) -> Result<(), Error> {
    let catalogue = match service.catalogue() {
        Ok(c) => c,
        Err(e) => {
            if let Some(c) = &trip.saved.catalogue {
                trip.items = fetch_items(service, c);
            }
            return Err(e);
        }
    };
    trip.items = fetch_items(service, &catalogue);
    trip.saved.catalogue = Some(catalogue);
    service.sync_with_session(
        &account.name,
        &account.uuid,
        &mut trip.session,
        &mut trip.saved,
        |id| account::session::join_server(&account.uuid, id),
    )
}

/// `founder_visor` → "Founder Visor", for the preview's made-up names.
fn title_case(id: &str) -> String {
    id.split('_')
        .map(|w| {
            let mut c = w.chars();
            c.next()
                .map_or(String::new(), |f| f.to_uppercase().chain(c).collect())
        })
        .collect::<Vec<_>>()
        .join(" ")
}

/// The service answered: the game knows what it keeps for Show my cosmetics, unless a wish it was
/// to be sent still waits. `saved` is the trip's own, without what was changed meanwhile: that is
/// no answer, and with an older one the game could take a later switch for done already.
fn confirm_to_the_game(uuid: &str, saved: &Saved) {
    let Some(me) = &saved.me else {
        return;
    };
    let waits = |c: &Change| matches!(c, Change::Visible(_));
    if saved.pending.iter().any(waits) {
        return;
    }
    if let Err(e) = prefs::set_confirmed(&backend::game_home(), uuid, me.visible) {
        eprintln!("Horizon: the cosmetics confirmation is not saved: {e}");
    }
}

/// The service answered: the game learns whether the account owns a cosmetic, and what it keeps
/// for Show my cosmetics is what the game's switch shows, unless a newer wish still waits to be
/// sent.
fn tell_the_game(uuid: &str, saved: &Saved, selected: bool) {
    let Some(me) = &saved.me else {
        return;
    };
    let home = backend::game_home();
    // Whether it owns a cosmetic: the game shows others' to an owner who chose nothing.
    if let Err(e) = prefs::set_owned(&home, uuid, !me.owned.is_empty()) {
        eprintln!("Horizon: the cosmetics ownership is not saved: {e}");
    }
    if saved
        .pending
        .iter()
        .any(|c| matches!(c, Change::Visible(_)))
    {
        return;
    }
    // The players share one switch: it shows the selected one's.
    let wish = Prefs::load(&home);
    if selected && wish.mine != me.visible {
        let switches = Prefs {
            mine: me.visible,
            ..wish
        };
        if let Err(e) = switches.save(&home) {
            eprintln!("Horizon: the cosmetics switches are not saved: {e}");
        }
    }
}

/// The visibility wish still waiting to be sent in `saved`, if any.
fn waiting_visible(saved: &Saved) -> Option<bool> {
    saved.pending.iter().rev().find_map(|c| match c {
        Change::Visible(on) => Some(*on),
        Change::Equip { .. } => None,
    })
}

/// Reconciles `saved`'s waiting visibility wish with the shared switch its owner last
/// held (`switch`), against what the service confirmed for them: an unconfirmed switch
/// value waits to be sent, and a switch back at the confirmed value makes an older
/// waiting wish obsolete instead of letting it be restored on reselection. Whether
/// `saved` changed.
fn reconcile_visible(saved: &mut Saved, switch: bool, confirmed: bool) -> bool {
    if switch != confirmed {
        if waiting_visible(saved) == Some(switch) {
            return false;
        }
        saved.change(Change::Visible(switch));
        true
    } else if waiting_visible(saved).is_some() {
        saved.pending.retain(|c| !matches!(c, Change::Visible(_)));
        if let Some(me) = &mut saved.me {
            me.visible = switch;
        }
        true
    } else {
        false
    }
}

/// Puts `mine` on the shared switch, keeping its other settings.
fn show_mine(mine: bool) {
    let home = backend::game_home();
    let switches = Prefs::load(&home);
    if switches.mine != mine {
        let switches = Prefs { mine, ..switches };
        if let Err(e) = switches.save(&home) {
            eprintln!("Horizon: the cosmetics switches are not saved: {e}");
        }
    }
}

/// What Show my cosmetics shows for `uuid`: the wish still waiting to be sent, else what the
/// service last confirmed for them, else their kept answer, else shown (the service's default
/// for an account it never heard about, as `prefs::unsent` reads it).
fn mine_shows(uuid: &str) -> bool {
    let saved = Saved::load(&dir(), uuid);
    waiting_visible(&saved)
        .or_else(|| prefs::confirmed(&backend::game_home(), uuid))
        .or_else(|| saved.me.as_ref().map(|m| m.visible))
        .unwrap_or(true)
}

/// Points the shared switch at `uuid`'s own visibility (`mine_shows`), so it never carries
/// another player's wish into their game, where it would be sent for them.
fn point_mine_at(uuid: &str) {
    show_mine(mine_shows(uuid));
}

/// A day, in the player's time zone (Unix seconds).
fn day(secs: i64) -> String {
    chrono::DateTime::from_timestamp(secs, 0)
        .map(|d| {
            d.with_timezone(&chrono::Local)
                .format("%Y-%m-%d")
                .to_string()
        })
        .unwrap_or_default()
}

impl Launcher {
    /// On every visit to the page: the selected Microsoft account's kept outfit at once, then the
    /// service's answer, sending what waits.
    pub(super) fn open_wardrobe(&mut self, cx: &mut Context<Self>) {
        let Some(account) = self.wardrobe_account() else {
            self.wardrobe = None;
            return;
        };
        if self
            .wardrobe
            .as_ref()
            .is_some_and(|w| w.uuid == account.uuid && w.busy)
        {
            return;
        }
        let resources = self.game_resources();
        let keep = self.wardrobe.take().filter(|w| w.uuid == account.uuid);
        let saved = Saved::load(&dir(), &account.uuid);
        let slot = keep.as_ref().map_or("head", |w| w.slot);
        // A session still live from the last visit is reused by the refresh.
        let session = keep.as_ref().and_then(|w| w.session.clone());
        // The view keeps its camera from the last visit.
        let viewer = keep.as_ref().and_then(|w| w.viewer.clone());
        self.wardrobe = Some(Wardrobe {
            uuid: account.uuid.clone(),
            saved: saved.clone(),
            items: keep.map(|w| w.items).unwrap_or_default(),
            session: session.clone(),
            skin: skin(&account, &resources),
            status: Status::Loading,
            busy: true,
            meanwhile: Vec::new(),
            slot,
            hover: None,
            viewer,
            shown: None,
            dragging: false,
            toast: None,
        });
        let task = cx.background_executor().spawn(async move {
            let service = Service::live();
            let mut trip = Trip {
                uuid: account.uuid.clone(),
                saved,
                items: HashMap::new(),
                session,
                result: Ok(()),
            };
            trip.result = refresh(&service, &account, &mut trip);
            if let Err(e) = trip.saved.save(&dir(), &account.uuid) {
                eprintln!("Horizon: the outfit is not saved: {e}");
            }
            // The account's own skin may have reached the profile heads' cache meanwhile (its
            // first download runs at start, beside this).
            (trip, skin(&account, &resources))
        });
        cx.spawn(async move |this, cx| {
            let (trip, skin) = task.await;
            let _ = this.update(cx, |this, cx| {
                if let Some(w) = this.wardrobe_of(&trip.uuid) {
                    if !same_skin(&w.skin, &skin) {
                        w.skin = skin;
                    }
                }
                this.wardrobe_back(trip, None, cx);
                cx.notify();
            });
        })
        .detach();
    }

    /// Keep offline shop access when switching players between public checks.
    pub(super) fn replace_accounts(&mut self, accounts: Accounts) {
        if self.accounts.selected != accounts.selected {
            self.shop_kept = accounts.selected().and_then(|a| kept_claim(&a.uuid));
        }
        self.accounts = accounts;
    }

    /// Whether the top bar has this page: the cosmetics switch is on, or the cosmetics service
    /// has a founder set to show, whatever the switch says (`shop::in_top_bar`): its public
    /// answer, or the selected account's own (a preview for it, a claim), from this visit or kept
    /// on disk.
    pub(super) fn wardrobe_shown(&self) -> bool {
        // Horizon-free: cosmetics belong to a Microsoft account on Horizon's service, and this build
        // has no Microsoft sign-in (`backend::OFFLINE_PLAY`), so without one the page could only
        // offer a sign-in that goes nowhere. Out of the top bar, the Shop with it; a signed-in
        // account keeps upstream's rule below.
        if backend::OFFLINE_PLAY && self.wardrobe_account().is_none() {
            return false;
        }
        let own = self.accounts.selected().and_then(|account| {
            self.wardrobe
                .as_ref()
                .filter(|w| w.uuid == account.uuid)
                .and_then(|w| w.saved.me.as_ref())
                .filter(|m| m.uuid == account.uuid)
                .map(|m| &m.claim)
                .or_else(|| {
                    let (owner, claim) = self.shop_kept.as_ref()?;
                    (*owner == account.uuid).then_some(claim)
                })
        });
        horizon_launcher::shop::in_top_bar(
            horizon_cosmetics::forced(),
            self.shop_status.as_ref(),
            own,
        )
    }

    /// Ask the cosmetics service whether there is something to show, at start and every half hour
    /// (`GET /v1/shop`, no session, nothing about the player), and read the selected account's
    /// own last answer from disk. Offline, the last answer stands.
    pub(super) fn watch_shop(
        &self,
        mut visible: tokio::sync::watch::Receiver<bool>,
        cx: &mut Context<Self>,
    ) {
        cx.spawn(async move |this, cx| loop {
            let Ok(uuid) = this.update(cx, |this, _| this.wardrobe_account().map(|a| a.uuid))
            else {
                return;
            };
            let (public, uuid, kept) = cx
                .background_executor()
                .spawn(async move {
                    let kept = uuid.as_deref().and_then(kept_claim);
                    (Service::live().shop().ok(), uuid, kept)
                })
                .await;
            let gone = this.update(cx, |this, cx| {
                if public.is_some() {
                    this.shop_status = public;
                }
                if this.accounts.selected == uuid {
                    this.shop_kept = kept;
                }
                // Taken away while shown (the window unset again): back Home.
                if matches!(this.page, Page::Wardrobe | Page::Shop) && !this.wardrobe_shown() {
                    this.go(Page::Play);
                }
                cx.notify();
            });
            if gone.is_err() {
                return;
            }
            cx.background_executor()
                .timer(Duration::from_secs(30 * 60))
                .await;
            if visible.wait_for(|v| *v).await.is_err() {
                return;
            }
        })
        .detach();
    }

    /// The account the page is for: the selected one, if it signed in with Microsoft.
    fn wardrobe_account(&self) -> Option<account::Account> {
        match self.accounts.player() {
            account::Player::Microsoft(_) => self.accounts.selected().cloned(),
            _ => None,
        }
    }

    /// The page can stay open while another player is selected (the account menu, a sign-in or
    /// sign-out, another window): show that player's outfit before anything is clicked. The
    /// last player's is set aside with whatever is still on its way, so that a player has one
    /// Wardrobe and one trip at a time.
    fn follow_selected_player(&mut self) {
        let selected = self.accounts.selected().map(|a| a.uuid.clone());
        if self.wardrobe.as_ref().map(|w| &w.uuid) == selected.as_ref() {
            return;
        }
        let had = self.wardrobe.is_some();
        let outgoing = self.wardrobe.as_ref().map(|w| w.uuid.clone());
        let kept = (self.wardrobes_aside.iter()).position(|w| Some(&w.uuid) == selected.as_ref());
        let kept = kept.map(|i| self.wardrobes_aside.swap_remove(i));
        if let Some(mut last) = std::mem::replace(&mut self.wardrobe, kept) {
            last.hover = None;
            last.dragging = false;
            self.wardrobes_aside.push(last);
        }
        self.wardrobe_reload = true;
        // Selected elsewhere (another window, a sign-in): park the wish the shared switch
        // holds with its owner, then the switch is the new player's, before any trip for
        // them can succeed or fail. Chosen here, `play_as` already parked and pointed it
        // (`mine_owner` is the new player), so the outgoing Wardrobe's wish is not parked
        // again from a switch that no longer holds it.
        if had || self.mine_owner.is_some() {
            let owner = self.mine_owner.clone().or(outgoing);
            if let Some(owner) = owner.filter(|o| Some(o.as_str()) != selected.as_deref()) {
                self.park_mine(&owner);
            }
            match &selected {
                Some(now) => self.point_mine(now),
                None => self.mine_owner = None,
            }
        }
    }

    /// The selection moved from `was` to `now` in this window: `was`'s unsent wish (asked in
    /// the game, say) stays waiting with them instead of riding the shared switch to `now`,
    /// whose own visibility the switch shows from here on.
    pub(super) fn mine_follows_selection(&mut self, was: Option<&str>, now: &str) {
        // The switch holds its tracked owner's wish, or `was`'s until this window first
        // points it; park that player's wish, whoever the selection moved from.
        let owner = self.mine_owner.clone().or_else(|| was.map(str::to_owned));
        if let Some(owner) = owner.filter(|o| o != now) {
            self.park_mine(&owner);
        }
        self.point_mine(now);
    }

    /// Parks the wish the shared switch holds with `was`, its owner, reconciled against
    /// what the service confirmed for them (`reconcile_visible`).
    fn park_mine(&mut self, was: &str) {
        let wish = Prefs::load(&backend::game_home()).mine;
        self.park_mine_wish(was, wish);
    }

    /// `park_mine` for a known `wish`: on disk and in `was`'s Wardrobe. A save that
    /// fails keeps the wish in `mine_unparked` instead of dropping the only copy when
    /// the switch is pointed at the next player.
    fn park_mine_wish(&mut self, was: &str, wish: bool) {
        let confirmed = prefs::confirmed(&backend::game_home(), was).unwrap_or(true);
        let mut saved = Saved::load(&dir(), was);
        if reconcile_visible(&mut saved, wish, confirmed) {
            match saved.save(&dir(), was) {
                Ok(()) => {
                    if self.mine_unparked.as_ref().is_some_and(|(u, _)| u == was) {
                        self.mine_unparked = None;
                    }
                }
                Err(e) => {
                    eprintln!("Horizon: the outfit is not saved: {e}");
                    self.mine_unparked = Some((was.to_owned(), wish));
                }
            }
            if let Some(w) = self.wardrobe_of(was) {
                reconcile_visible(&mut w.saved, wish, confirmed);
            }
        } else if self.mine_unparked.as_ref().is_some_and(|(u, _)| u == was) {
            // Already parked as reconciled; nothing is retained any more.
            self.mine_unparked = None;
        }
    }

    /// Points the shared switch at `now`'s own visibility and notes them its owner. A
    /// wish of theirs that could not be parked is retried first, and shown on the
    /// switch even if it still cannot be saved.
    fn point_mine(&mut self, now: &str) {
        if let Some((uuid, wish)) = self.mine_unparked.clone() {
            if uuid == now {
                self.park_mine_wish(now, wish);
                if self.mine_unparked.is_some() {
                    show_mine(wish);
                    self.mine_owner = Some(now.to_owned());
                    return;
                }
            }
        }
        point_mine_at(now);
        self.mine_owner = Some(now.to_owned());
    }

    /// The open Wardrobe, if it is still the selected player's.
    fn selected_wardrobe(&mut self) -> Option<&mut Wardrobe> {
        let selected = &self.accounts.selected()?.uuid;
        self.wardrobe.as_mut().filter(|w| &w.uuid == selected)
    }

    /// `uuid`'s Wardrobe, open or set aside.
    fn wardrobe_of(&mut self, uuid: &str) -> Option<&mut Wardrobe> {
        (self.wardrobe.iter_mut())
            .chain(&mut self.wardrobes_aside)
            .find(|w| w.uuid == uuid)
    }

    /// A trip came back: keep what it learnt, say how it went, send what was changed meanwhile.
    fn wardrobe_back(&mut self, trip: Trip, done: Option<String>, cx: &mut Context<Self>) {
        // Selected on another page, its Wardrobe may still be set aside.
        let selected = (self.accounts.selected()).is_some_and(|a| a.uuid == trip.uuid);
        let Some(w) = self.wardrobe_of(&trip.uuid) else {
            return;
        };
        w.busy = false;
        if !trip.items.is_empty() {
            w.items = trip.items;
        }
        w.session = trip.session;
        // A change made while the service was answering is not in the trip's
        // clone; it is sent below instead of being reverted.
        let mut saved = trip.saved;
        if trip.result.is_ok() {
            confirm_to_the_game(&w.uuid, &saved);
        }
        saved.absorb(&std::mem::take(&mut w.meanwhile));
        if let Err(e) = saved.save(&dir(), &w.uuid) {
            eprintln!("Horizon: the outfit is not saved: {e}");
        }
        // A failed trip can restore a waiting wish the shared switch no longer shows
        // (its background save overwrote the parked wish before the player was
        // reselected): the switch is pointed back at it below, once it is saved.
        let restored = trip
            .result
            .is_err()
            .then(|| waiting_visible(&saved))
            .flatten();
        w.saved = saved;
        if trip.result.is_ok() {
            tell_the_game(&w.uuid, &w.saved, selected);
        }
        w.status = match trip.result {
            Ok(()) => Status::Ready,
            Err(Error::Offline) => Status::Offline,
            Err(Error::Account(e)) => Status::Account(tr(&e).into()),
            Err(e) => {
                let host = Service::live().host().to_owned();
                let code = match e {
                    Error::Service(c) => c.to_string(),
                    other => format!("{other:?}"),
                };
                let at = chrono::Local::now().format("%Y-%m-%d %H:%M");
                Status::Failed(format!("{host} · {code} · {at}"))
            }
        };
        let said = match (&w.status, done) {
            (Status::Ready, Some(done)) => Some(done),
            (Status::Ready, None) => None,
            (_, Some(_)) => {
                Some(tr("Couldn't sync your outfit. It'll try again when you're online.").into())
            }
            (_, None) => None,
        };
        w.toast = said.map(|s| (s, Instant::now()));
        let reached = w.status == Status::Ready;
        if selected {
            match restored {
                Some(wish) => {
                    show_mine(wish);
                    self.mine_owner = Some(trip.uuid.clone());
                }
                None if reached => self.mine_owner = Some(trip.uuid.clone()),
                None => {}
            }
        }
        self.restyle = true;
        if reached && self.accounts.accounts.iter().any(|a| a.uuid == trip.uuid) {
            self.wardrobe_send(&trip.uuid, cx);
        }
    }

    /// Wear `item` in `slot` (None: nothing there), or turn Show my cosmetics on or off: at once
    /// here and on disk, then on the service.
    fn wardrobe_change(&mut self, change: Change, cx: &mut Context<Self>) {
        let Some(w) = self.selected_wardrobe() else {
            return;
        };
        let owner = matches!(change, Change::Visible(_)).then(|| w.uuid.clone());
        if let Change::Visible(on) = change {
            // The game's switch shows the wish at once; its confirmation follows the service.
            let home = backend::game_home();
            let switches = Prefs {
                mine: on,
                ..Prefs::load(&home)
            };
            if let Err(e) = switches.save(&home) {
                eprintln!("Horizon: the cosmetics switches are not saved: {e}");
            }
        }
        if w.busy {
            change.clone().wait_in(&mut w.meanwhile);
        }
        w.saved.change(change);
        if let Err(e) = w.saved.save(&dir(), &w.uuid) {
            eprintln!("Horizon: the outfit is not saved: {e}");
        }
        if let Some(owner) = owner {
            self.mine_owner = Some(owner);
        }
        self.restyle = true;
        let Some(w) = self.wardrobe.as_mut() else {
            return;
        };
        if !w.session.as_ref().is_some_and(|s| s.live()) {
            // Offline, or the session ended: it waits, and the next visit sends it.
            w.toast = Some((
                tr("Saved on this computer. It syncs when you're back online.").into(),
                Instant::now(),
            ));
            return;
        }
        let uuid = w.uuid.clone();
        self.wardrobe_send(&uuid, cx);
    }

    /// Sends what waits in `uuid`'s Wardrobe; a trip already on its way does so when it is back.
    fn wardrobe_send(&mut self, uuid: &str, cx: &mut Context<Self>) {
        let lang = game_language();
        let Some(w) = self.wardrobe_of(uuid).filter(|w| !w.busy) else {
            return;
        };
        let Some(session) = w.session.clone().filter(|s| s.live()) else {
            return;
        };
        let Some(newest) = w.saved.pending.last() else {
            return;
        };
        let done: String = match newest {
            Change::Equip { item: Some(id), .. } => {
                let name = (w.saved.catalogue.iter())
                    .flat_map(|c| &c.items)
                    .find(|e| &e.id == id)
                    .map_or(id.as_str(), |e| e.name(lang));
                trf(
                    "Equipped {name}. Others see it the next time they meet you.",
                    &[("name", name)],
                )
            }
            Change::Equip { item: None, .. } => {
                tr("Taken off. Others see it the next time they meet you.").into()
            }
            Change::Visible(true) => tr("Other players see your cosmetics again.").into(),
            Change::Visible(false) => tr("Other players see you without your cosmetics.").into(),
        };
        w.busy = true;
        let (uuid, mut saved) = (w.uuid.clone(), w.saved.clone());
        let task = cx.background_executor().spawn(async move {
            let result = Service::live().sync(&session, &mut saved);
            if let Err(e) = saved.save(&dir(), &uuid) {
                eprintln!("Horizon: the outfit is not saved: {e}");
            }
            Trip {
                uuid,
                saved,
                items: HashMap::new(),
                session: (result != Err(Error::SignedOut)).then_some(session),
                result,
            }
        });
        self.wardrobe_wait(task, done, cx);
    }

    /// "Claim for free" (only where `Claim::here`: the service says Paddle doesn't sell where the
    /// player is): the founder set at once, through the session proved with Mojang.
    fn wardrobe_claim(&mut self, cx: &mut Context<Self>) {
        let Some(w) = self.selected_wardrobe() else {
            return;
        };
        if w.busy {
            return;
        }
        let Some(session) = w.session.clone().filter(|s| s.live()) else {
            w.toast = Some((Error::SignedOut.message(), Instant::now()));
            return;
        };
        w.busy = true;
        let (uuid, mut saved) = (w.uuid.clone(), w.saved.clone());
        let task = cx.background_executor().spawn(async move {
            let result = Service::live().claim(&session).map(|mut me| {
                for change in &saved.pending {
                    me.apply(change);
                }
                saved.me = Some(me);
            });
            // Paddle sells where the player is now: the Shop offers its free checkout instead.
            if result.as_ref().is_err_and(Error::use_checkout) {
                if let Some(me) = saved.me.as_mut() {
                    me.claim.one_click = false;
                }
            }
            if let Err(e) = saved.save(&dir(), &uuid) {
                eprintln!("Horizon: the outfit is not saved: {e}");
            }
            let said = match &result {
                Ok(()) => tr("The Founder Set is yours.").to_string(),
                Err(e) => e.message(),
            };
            let trip = Trip {
                uuid,
                saved,
                items: HashMap::new(),
                session: (result != Err(Error::SignedOut)).then_some(session),
                // The page itself still stands when the service refuses: say why instead.
                result: result.or_else(|e| if e.retry_later() { Err(e) } else { Ok(()) }),
            };
            (trip, said)
        });
        cx.spawn(async move |this, cx| {
            let (trip, said) = task.await;
            let _ = this.update(cx, |this, cx| {
                this.wardrobe_back(trip, Some(said), cx);
                cx.notify();
            });
            cx.background_executor().timer(TOAST).await;
            let _ = this.update(cx, |_, cx| cx.notify());
        })
        .detach();
    }

    fn wardrobe_wait(&mut self, task: gpui::Task<Trip>, done: String, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            let trip = task.await;
            let _ = this.update(cx, |this, cx| {
                this.wardrobe_back(trip, Some(done), cx);
                cx.notify();
            });
            // Let the line go.
            cx.background_executor().timer(TOAST).await;
            let _ = this.update(cx, |_, cx| cx.notify());
        })
        .detach();
    }

    /// `HORIZON_LAUNCHER_PAGE=wardrobe` (or `shop`) in a development build: the page for a made-up account
    /// that owns the items of `HORIZON_COSMETICS_LOCAL` and wears the first of each slot, for
    /// screenshots. Nothing is asked of Mojang or the service, and nothing is saved.
    /// `HORIZON_WARDROBE_STATE=offline|failed|empty|no_paddle` shows that state instead, and
    /// `HORIZON_COSMETICS_CATALOGUE=<file>` the shop of a saved `GET /v1/catalogue`.
    pub(super) fn wardrobe_preview(&mut self) {
        use horizon_launcher::wardrobe::{Claim, Entry, Me, Purchase};
        let Some(dir) = std::env::var_os("HORIZON_COSMETICS_LOCAL") else {
            return;
        };
        let mut items: Vec<Item> = std::fs::read_dir(dir)
            .into_iter()
            .flatten()
            .flatten()
            .filter_map(|e| Item::parse(&std::fs::read(e.path()).ok()?).ok())
            .collect();
        // The founder set's order: head, shirt, back, name tag.
        let order = |i: &Item| {
            use horizon_cosmetics::Slot::*;
            [Head, Torso, Back, Shoulder, Companion, Trail, Aura, NameTag]
                .iter()
                .position(|s| *s == i.slot)
        };
        items.sort_by(|a, b| order(a).cmp(&order(b)).then(a.id.cmp(&b.id)));
        let slot = |i: &Item| match i.slot {
            horizon_cosmetics::Slot::Head => "head",
            horizon_cosmetics::Slot::Back => "back",
            horizon_cosmetics::Slot::Torso => "torso",
            horizon_cosmetics::Slot::Shoulder => "shoulder",
            horizon_cosmetics::Slot::NameTag => "name_tag",
            horizon_cosmetics::Slot::Emote => "emote",
            horizon_cosmetics::Slot::Companion => "companion",
            horizon_cosmetics::Slot::Trail => "trail",
            horizon_cosmetics::Slot::Aura => "aura",
        };
        let state = std::env::var("HORIZON_WARDROBE_STATE").unwrap_or_default();
        let mut equipped = std::collections::BTreeMap::new();
        for i in &items {
            equipped
                .entry(slot(i).to_owned())
                .or_insert_with(|| i.id.clone());
        }
        // `HORIZON_COSMETICS_CATALOGUE=<file>`: a catalogue as the service answers it (prices,
        // sets, collections), the account owning only its founder set.
        let sold: Option<Catalogue> = std::env::var_os("HORIZON_COSMETICS_CATALOGUE")
            .and_then(|f| serde_json::from_slice(&std::fs::read(f).ok()?).ok());
        let mut ids: Vec<String> = items.iter().map(|i| i.id.clone()).collect();
        if let Some(c) = &sold {
            ids.retain(|id| c.claim.items.contains(id));
            equipped.retain(|_, id| ids.contains(id));
        }
        let claim = Claim {
            state: ClaimState::Open,
            items: ids.clone(),
            starts_at: Some(1_793_000_000),
            ends_at: Some(1_795_000_000),
            claimed: Some(state != "empty" && state != "no_paddle"),
            open: true,
            preview: false,
            one_click: state == "no_paddle",
        };
        let empty = state == "empty" || state == "no_paddle";
        // Orders as the service keeps them, newest first.
        let orders = vec![
            Purchase {
                transaction_id: "txn_01k9preview2".into(),
                item: ids.first().cloned().unwrap_or_default(),
                amount: 299,
                currency: "CHF".into(),
                status: "paid".into(),
                at: 1_793_100_000,
            },
            Purchase {
                transaction_id: "txn_01k9preview1".into(),
                item: "founder_set".into(),
                amount: 0,
                currency: "CHF".into(),
                status: "paid".into(),
                at: 1_792_900_000,
            },
        ];
        let catalogue = Catalogue {
            items: items
                .iter()
                .map(|i| Entry {
                    id: i.id.clone(),
                    slot: slot(i).to_owned(),
                    names: [("en_us".to_owned(), title_case(&i.id))].into(),
                    ..Default::default()
                })
                .collect(),
            claim: claim.clone(),
            currencies: Vec::new(),
            sets: Vec::new(),
            collections: Vec::new(),
            supporter: None,
        };
        let catalogue = match sold {
            Some(c) => Catalogue {
                claim: claim.clone(),
                ..c
            },
            None => catalogue,
        };
        let account = account::Account {
            uuid: "00000000000000000000000000000001".into(),
            name: "Preview".into(),
            skin: None,
            cape: None,
        };
        let mut saved = Saved {
            me: Some(Me {
                uuid: account.uuid.clone(),
                name: account.name.clone(),
                owned: if empty { Vec::new() } else { ids },
                equipped: if empty { Default::default() } else { equipped },
                visible: true,
                claim,
                purchases: if empty { Vec::new() } else { orders },
            }),
            catalogue: Some(catalogue),
            pending: Vec::new(),
        };
        if state == "offline" {
            saved.change(Change::Equip {
                slot: "head".into(),
                item: None,
            });
        }
        // A page switch reads accounts.json again, which doesn't hold this one: switch first.
        // `HORIZON_LAUNCHER_PAGE=shop`: the Shop, the founder set tried on.
        let shop = std::env::var("HORIZON_LAUNCHER_PAGE").as_deref() == Ok("shop");
        self.go(if shop { Page::Shop } else { Page::Wardrobe });
        if shop {
            self.shop.preview();
        }
        self.accounts.accounts.push(account.clone());
        self.accounts.selected = Some(account.uuid.clone());
        self.owner = Some(true);
        self.wardrobe = Some(Wardrobe {
            uuid: account.uuid.clone(),
            saved,
            items: items
                .into_iter()
                .map(|i| (i.id.clone(), Arc::new(i)))
                .collect(),
            session: (state != "empty")
                .then(|| Arc::new(Session::preview(&account.uuid, &account.name))),
            // `HORIZON_COSMETICS_SKIN=<png>`: a skin to wear.
            skin: std::env::var_os("HORIZON_COSMETICS_SKIN")
                .and_then(|f| skin_texture(&std::fs::read(f).ok()?))
                .map(|s| (s, false)),
            status: match state.as_str() {
                "offline" => Status::Offline,
                "failed" => {
                    Status::Failed("cosmetics.playhorizon.dev · 503 · 2026-11-02 21:40".into())
                }
                _ => Status::Ready,
            },
            busy: false,
            meanwhile: Vec::new(),
            slot: "head",
            hover: None,
            viewer: None,
            shown: None,
            dragging: false,
            toast: None,
        });
        self.wardrobe_reload = false;
        self.restyle = true;
    }

    /// The player in 3D, handed what it wears now (with the hovered card's item tried on) when
    /// that changed: after this frame, so that the page never reads the view while it renders.
    fn wardrobe_dress(&mut self, cx: &mut Context<Self>) -> Option<gpui::Entity<Viewer>> {
        let w = self.wardrobe.as_mut()?;
        let me = w.saved.me.as_ref()?;
        let viewer = w
            .viewer
            .get_or_insert_with(|| cx.new(|_| Viewer::new()))
            .clone();
        let (skin, slim) = w.skin.clone().unwrap_or_else(|| (plain_skin(), false));
        let outfit = Outfit {
            skin,
            slim,
            items: worn_ids(&me.equipped, w.hover.as_ref())
                .iter()
                .filter_map(|id| w.items.get(id))
                .filter(|i| i.slot != Slot::NameTag)
                .cloned()
                .collect(),
        };
        if w.shown.as_ref() != Some(&outfit) {
            w.shown = Some(outfit.clone());
            let motion = crate::sky::motion() != crate::sky::Motion::Still;
            let to = viewer.clone();
            cx.defer(move |cx| to.update(cx, |v, cx| v.dress(outfit, motion, cx)));
        }
        Some(viewer)
    }

    /// A name tag style's mark (`Marks` keeps it).
    fn wardrobe_mark(item: &Item, scale: f32) -> Arc<RenderImage> {
        let t = &item.texture;
        let texels: Vec<[u8; 4]> = t.rgba.as_chunks::<4>().0.to_vec();
        art::bake(&texels, t.width as usize, t.height as usize, 2., scale)
    }

    pub(super) fn wardrobe_page(&mut self, cx: &mut Context<Self>) -> Div {
        let t = self.theme;
        self.follow_selected_player();
        let signed_out = self.wardrobe.is_none() && self.wardrobe_account().is_none();
        let reload = std::mem::take(&mut self.wardrobe_reload);
        if !signed_out && (reload || self.wardrobe.is_none()) {
            self.open_wardrobe(cx);
        }
        // An account that owns nothing finds the link in the empty state instead of the header.
        let owns_nothing = self
            .wardrobe
            .as_ref()
            .filter(|w| matches!(w.status, Status::Loading | Status::Ready))
            .and_then(|w| w.saved.me.as_ref())
            .is_some_and(|me| me.owned.is_empty());
        let header = page_header(
            "Wardrobe",
            "What you wear in every Horizon world and server. Changes reach other players the next \
             time they see you.",
            &t,
        );
        // The button sits beside the title, level with it.
        let header = div()
            .flex()
            .items_start()
            .justify_between()
            .gap(px(24.))
            .child(header.flex_1().min_w_0())
            .when(!owns_nothing, |d| {
                d.child(
                    div()
                        .flex_none()
                        .pt(px(if t.glass {
                            40. - glass::CONTENT_INSET + 5.
                        } else {
                            4.
                        }))
                        .child(self.shop_link("wardrobe-shop", cx)),
                )
            });
        let page = div().flex().flex_col().gap(px(24.)).child(header);
        if signed_out {
            return page.child(self.wardrobe_sign_in(cx));
        }
        let viewer = self.wardrobe_dress(cx);
        let search = self
            .field(Field::WardrobeSearch, tr("Search your cosmetics"), 280., cx)
            .w_full();
        let query = self
            .servers
            .value(Field::WardrobeSearch)
            .trim()
            .to_lowercase();
        let searching = !query.is_empty();
        let Some(w) = self.wardrobe.as_ref() else {
            return page;
        };
        let page = page.children(self.wardrobe_banner(w, cx));
        let Some(me) = w.saved.me.clone() else {
            // Nothing kept yet: the first answer is on its way.
            let skeleton = |h: f32| {
                div()
                    .h(px(h))
                    .w_full()
                    .rounded(px(radius::ROW))
                    .bg(ui::white(0.06))
            };
            return page.child(
                div()
                    .flex()
                    .gap(px(16.))
                    .child(
                        div()
                            .w(px(260.))
                            .flex()
                            .flex_col()
                            .gap(px(8.))
                            .children((0..SLOTS.len()).map(|_| skeleton(52.))),
                    )
                    .child(div().flex_1().child(skeleton(viewer::H + 80.))),
            );
        };
        let lang = game_language();
        let entries = w
            .saved
            .catalogue
            .as_ref()
            .map(|c| c.items.clone())
            .unwrap_or_default();
        let name_of = |id: &str| {
            entries
                .iter()
                .find(|e| e.id == id)
                .map_or(id.to_owned(), |e| e.name(lang).to_owned())
        };
        // The slots, one row each.
        let mut slots = glass::plate(radius::PANEL)
            .flex()
            .flex_col()
            .gap(px(4.))
            .p(px(8.))
            .w(px(240.))
            .flex_none();
        for (i, (slot, label)) in SLOTS.into_iter().enumerate() {
            let owns = entries
                .iter()
                .any(|e| e.slot == slot && me.owned.contains(&e.id));
            let under = match me.equipped.get(slot) {
                Some(id) => name_of(id),
                None if owns => tr("Nothing equipped").into(),
                None => tr("None owned yet").into(),
            };
            let chosen = w.slot == slot;
            slots = slots.child(
                keyboard(div().id(("wardrobe-slot", i)), &t)
                    .flex()
                    .flex_col()
                    .px(px(12.))
                    .py(px(8.))
                    .rounded(px(radius::ROW))
                    .cursor_pointer()
                    .when(chosen, |d| d.bg(ui::white(fill::ACTIVE)))
                    .when(!chosen, |d| d.hover(|s| s.bg(ui::white(0.05))))
                    .child(ui::text(14., FontWeight::MEDIUM, ink::FULL).child(tr(label)))
                    .child(ui::text(12., FontWeight::NORMAL, ink::NOTE).child(under))
                    .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                        if let Some(w) = &mut this.wardrobe {
                            w.slot = slot;
                            w.hover = None;
                        }
                        cx.notify();
                    })),
            );
        }
        // The player, with the name tag style over the head.
        let tag_id = me.equipped.get("name_tag");
        let tag = tag_id
            .and_then(|id| w.items.get(id))
            .filter(|i| i.tag.is_some());
        // The tag's own line under the name: part of what the player wears, not an outline.
        let line = tag
            .and_then(|i| i.tag)
            .map(|g| gpui::rgb(u32::from_be_bytes([0, g.line[0], g.line[1], g.line[2]])));
        let mark = tag.zip(tag_id).map(|(i, id)| {
            let scale = self.scale;
            // The catalogue's hash names the item's file: a new file under the id is a new mark.
            let hash = entries
                .iter()
                .find(|e| &e.id == id)
                .map_or("", |e| e.hash.as_str());
            self.wardrobe_marks
                .get_or_bake(id, hash, scale, || Self::wardrobe_mark(i, scale))
                .clone()
        });
        // As the game draws it: Horizon's mark before the name (unless the game's "Show me as a
        // Horizon player" is off), the style's badge after it.
        let horizon = prefs::listed(&backend::game_home()).then(|| {
            let scale = self.scale;
            self.wardrobe_marks
                .get_or_bake("horizon", "mark", scale, || {
                    art::bake(&horizon_cosmetics::mark::texels(), 8, 8, 2., scale)
                })
                .clone()
        });
        let name_tag = div()
            .flex()
            .items_center()
            .gap(px(6.))
            .px(px(8.))
            .py(px(3.))
            .bg(gpui::rgba(0x0000_0066))
            .children(horizon.map(|m| gpui::img(m).size(px(16.))))
            .child(
                div()
                    .font_family(theme::MONO)
                    .text_size(px(13.))
                    .text_color(gpui::white())
                    .child(me.name.clone()),
            )
            .children(mark.map(|m| gpui::img(m).size(px(16.))))
            .when_some(line, |d, c| d.border_b_2().border_color(c));
        let reset = button("wardrobe-reset", "Reset view", Kind::Ghost, &t).on_click(cx.listener(
            |this, _: &ClickEvent, _, cx| {
                if let Some(v) = this.wardrobe.as_ref().and_then(|w| w.viewer.clone()) {
                    v.update(cx, |v, cx| v.reset(cx));
                }
            },
        ));
        let turn = |id: &'static str, dx: f32, label: &'static str, cx: &mut Context<Self>| {
            let arrow = ui::icon("arrow-right-01", 17., ui::white(ink::SOFT)).when(dx < 0., |i| {
                i.with_transformation(gpui::Transformation::rotate(gpui::radians(
                    std::f32::consts::PI,
                )))
            });
            crate::a11y::control(
                id,
                keyboard(
                    div()
                        .id(id)
                        .flex()
                        .flex_none()
                        .items_center()
                        .justify_center()
                        .size(px(34.))
                        .rounded(px(radius::CONTROL))
                        .cursor_pointer()
                        .hover(|s| s.bg(ui::white(fill::HOVER)))
                        .child(arrow),
                    &t,
                )
                .tooltip(ui::tip(tr(label)))
                .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                    if let Some(v) = this.wardrobe.as_ref().and_then(|w| w.viewer.clone()) {
                        v.update(cx, |v, cx| v.turn(dx, cx));
                    }
                })),
                gpui::Role::Button,
                tr(label),
            )
        };
        let controls = div()
            .flex()
            .items_center()
            .gap(px(8.))
            .child(turn("wardrobe-turn-left", -90., "Turn left", cx))
            .child(
                ui::text(12., FontWeight::NORMAL, ink::NOTE)
                    .child(tr("Drag to turn, scroll to zoom.")),
            )
            .child(turn("wardrobe-turn-right", 90., "Turn right", cx))
            .child(reset);
        let player = glass::plate(radius::PANEL)
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .gap(px(10.))
            .flex_1()
            .min_w(px(240.))
            .p(px(20.))
            .child(name_tag)
            .child(
                div()
                    .w(px(viewer::W))
                    .h(px(viewer::H))
                    .children(viewer.map(|v| {
                        viewer::frame(
                            v,
                            (viewer::W, viewer::H),
                            w.dragging,
                            Self::wardrobe_drag(cx),
                        )
                    })),
            )
            .child(controls);
        // What the account owns for the chosen slot, "Nothing" first.
        let slot = w.slot;
        let label = SLOTS.iter().find(|(s, _)| *s == slot).map_or("", |s| s.1);
        let founder = &me.claim.items;
        let wearing = me.equipped.get(slot).cloned();
        let mut cards = div().flex().flex_wrap().gap(px(8.));
        let card = |id: SharedString, title: String, under: String, on: bool| {
            let look = ui::look();
            keyboard(div().id(id), &t)
                .flex()
                .flex_col()
                .gap(px(2.))
                .w(px(136.))
                .p(px(12.))
                .rounded(px(radius::LARGE))
                .cursor_pointer()
                .bg(if on {
                    ui::color(if ui::light() {
                        look.accent
                    } else {
                        look.accent_soft
                    })
                    .opacity(0.16)
                } else {
                    ui::white(0.045)
                })
                .when(!on, |d| d.hover(|s| s.bg(ui::white(0.08))))
                .child(ui::text(14., FontWeight::MEDIUM, ink::FULL).child(title))
                .child(if on {
                    purchases::chip(true, under).mt(px(2.)).self_start()
                } else {
                    ui::text(12., FontWeight::NORMAL, ink::NOTE).child(under)
                })
        };
        let nothing = (!searching).then(|| {
            card(
                format!("wardrobe-none-{slot}").into(),
                tr("Nothing").into(),
                tr("Take it off").into(),
                wearing.is_none(),
            )
            .on_hover(Self::wardrobe_try_on(slot, None, cx))
            .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                this.wardrobe_change(
                    Change::Equip {
                        slot: slot.into(),
                        item: None,
                    },
                    cx,
                );
                cx.notify();
            }))
        });
        cards = cards.children(nothing);
        let slot_label = |s: &str| SLOTS.iter().find(|(id, _)| *id == s).map(|x| (x.0, x.1));
        let mut found = 0;
        for e in entries.iter().filter(|e| me.owned.contains(&e.id)) {
            let Some((slot, slot_name)) = slot_label(&e.slot) else {
                continue;
            };
            let hit = if searching {
                let name = e.name(lang).to_lowercase();
                name.contains(&query) || tr(slot_name).to_lowercase().contains(&query)
            } else {
                slot == w.slot
            };
            if !hit {
                continue;
            }
            found += 1;
            let wearing = me.equipped.get(slot).cloned();
            let on = wearing.as_deref() == Some(e.id.as_str());
            let under = match (on, founder.contains(&e.id)) {
                (true, _) => tr("Equipped").to_string(),
                // While searching, each card says which slot it goes in.
                (false, _) if searching => tr(slot_name).to_string(),
                (false, true) => tr("Founder set").to_string(),
                (false, false) => tr("Yours").to_string(),
            };
            let id = e.id.clone();
            cards = cards.child(
                card(
                    format!("wardrobe-item-{}", e.id).into(),
                    e.name(lang).to_owned(),
                    under,
                    on,
                )
                .on_hover(Self::wardrobe_try_on(slot, Some(e.id.clone()), cx))
                .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                    this.wardrobe_change(
                        Change::Equip {
                            slot: slot.into(),
                            item: Some(id.clone()),
                        },
                        cx,
                    );
                    cx.notify();
                })),
            );
        }
        let owned = glass::plate(radius::PANEL)
            .flex()
            .flex_col()
            .gap(px(12.))
            .p(px(16.))
            .w(px(312.))
            .flex_none()
            .child(search)
            .child(
                ui::text(16., FontWeight::SEMIBOLD, ink::FULL).child(if searching {
                    tr("Found").to_string()
                } else {
                    tr(label).to_string()
                }),
            )
            .when(searching && found == 0, |d| {
                d.child(ui::text(13., FontWeight::NORMAL, ink::NOTE).child(tr(
                    "Nothing you own matches. Try another word, or look in the shop.",
                )))
            })
            .child(cards);
        let page = page
            .child(
                div()
                    .flex()
                    .gap(px(16.))
                    .child(slots)
                    .child(player)
                    .child(owned),
            )
            .child(self.wardrobe_switches(me.visible, !me.owned.is_empty(), cx))
            .children(self.purchase_history(w.saved.catalogue.as_ref(), &me));
        let toast = w
            .toast
            .as_ref()
            .filter(|(_, at)| at.elapsed() < TOAST)
            .map(|(s, _)| s.clone());
        page.children(toast.map(|s| {
            div().flex().justify_center().child(
                glass::float(radius::POPOVER).px(px(16.)).py(px(12.)).child(
                    ui::text(13., FontWeight::NORMAL, ink::FULL)
                        .relative()
                        .child(s),
                ),
            )
        }))
    }

    /// The Wardrobe's one way to the Shop tab, a plain secondary button (the Shop has the
    /// cosmetics to try on and buy; paying happens on playhorizon.dev).
    fn shop_link(&self, id: &'static str, cx: &mut Context<Self>) -> Stateful<Div> {
        let label = "Get more cosmetics";
        button(id, label, Kind::Secondary, &self.theme).on_click(cx.listener(
            |this, _: &ClickEvent, _, cx| {
                this.go(Page::Shop);
                cx.notify();
            },
        ))
    }

    /// No Microsoft account selected: the way to sign in (the Wardrobe's and the Shop's).
    fn wardrobe_sign_in(&self, cx: &mut Context<Self>) -> Div {
        let t = self.theme;
        let sign_in = button(
            "wardrobe-sign-in",
            "Sign in with Microsoft",
            Kind::Primary,
            &t,
        )
        .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
            this.go(Page::Settings);
            this.start_sign_in();
            cx.notify();
        }));
        glass::plate(radius::PANEL)
            .flex()
            .items_center()
            .justify_between()
            .gap(px(16.))
            .p(px(24.))
            .child(
                ui::text(15., FontWeight::MEDIUM, ink::FULL).child(tr("Sign in to use cosmetics.")),
            )
            .child(sign_in)
    }

    /// Sets whether the pointer turns the view, for its hand.
    fn wardrobe_drag(cx: &mut Context<Self>) -> impl Fn(bool, &mut App) + Clone + 'static {
        let page = cx.entity().downgrade();
        move |on, cx: &mut App| {
            let _ = page.update(cx, |this, cx| {
                if let Some(w) = this.wardrobe.as_mut().filter(|w| w.dragging != on) {
                    w.dragging = on;
                    cx.notify();
                }
            });
        }
    }

    /// Hovering a card tries its item on in the view (None: takes the slot's off); leaving it
    /// takes it back off.
    fn wardrobe_try_on(
        slot: &'static str,
        item: Option<String>,
        cx: &mut Context<Self>,
    ) -> impl Fn(&bool, &mut Window, &mut App) + 'static {
        let page = cx.entity().downgrade();
        move |over: &bool, _: &mut Window, cx: &mut App| {
            let _ = page.update(cx, |this, cx| {
                let Some(w) = &mut this.wardrobe else {
                    return;
                };
                let card = (slot, item.clone());
                if *over {
                    w.hover = Some(card);
                } else if w.hover.as_ref() == Some(&card) {
                    w.hover = None;
                }
                cx.notify();
            });
        }
    }

    /// Over the page: offline, a failure, or an account that owns nothing yet.
    fn wardrobe_banner(&self, w: &Wardrobe, cx: &mut Context<Self>) -> Option<Div> {
        let t = self.theme;
        let row = |said: String| {
            glass::plate(radius::PANEL)
                .flex()
                .items_center()
                .gap(px(16.))
                .p(px(16.))
                .child(
                    ui::text(14., FontWeight::NORMAL, ink::BODY)
                        .relative()
                        .flex_1()
                        .min_w_0()
                        .child(said),
                )
        };
        match &w.status {
            Status::Offline => {
                let waiting = w.saved.pending.len();
                let mut said = tr(
                    "You're offline. You can still change what you wear: it saves on this \
                     computer and syncs when you're back online.",
                )
                .to_string();
                if waiting > 0 {
                    said = format!(
                        "{said} {}",
                        trf(
                            "Changes waiting to sync: {n}.",
                            &[("n", &waiting.to_string())]
                        )
                    );
                }
                return Some(row(said).child(self.wardrobe_retry(cx)));
            }
            Status::Failed(details) => {
                let copy = details.clone();
                return Some(
                    row(tr(
                        "The Wardrobe didn't load. What you wear still shows in the game: the \
                         launcher kept your last outfit.",
                    )
                    .into())
                    .child(self.wardrobe_retry(cx))
                    .child(
                        button("wardrobe-details", "Copy details", Kind::Ghost, &t).on_click(
                            move |_: &ClickEvent, _, cx| {
                                copy_to_clipboard(cx, gpui::ClipboardItem::new_string(copy.clone()))
                            },
                        ),
                    ),
                );
            }
            Status::Account(e) => return Some(row(e.clone()).child(self.wardrobe_retry(cx))),
            Status::Loading | Status::Ready => {}
        }
        let me = w.saved.me.as_ref()?;
        // Paddle doesn't sell where the player is: the founder set is claimed here.
        if me.claim.here() {
            let claim = button("wardrobe-claim", "Claim for free", Kind::Primary, &t);
            let claim = if w.busy {
                disabled(claim)
            } else {
                claim.on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                    this.wardrobe_claim(cx);
                    cx.notify();
                }))
            };
            return Some(
                row(tr(
                    "The shop's payment provider doesn't serve your country, so you can claim \
                     the Founder Set here for free.",
                )
                .into())
                .child(claim),
            );
        }
        // Nothing owned yet: the shop is on the website.
        me.owned.is_empty().then(|| {
            row(tr("You don't own any cosmetics yet.").into())
                .child(self.shop_link("wardrobe-shop-empty", cx))
        })
    }

    fn wardrobe_retry(&self, cx: &mut Context<Self>) -> Stateful<Div> {
        let b = button("wardrobe-retry", "Try again", Kind::Secondary, &self.theme);
        if self.wardrobe.as_ref().is_some_and(|w| w.busy) {
            return disabled(b);
        }
        b.on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
            // The next draw asks again, for the player selected by then.
            this.wardrobe_reload = true;
            cx.notify();
        }))
    }

    /// Show my cosmetics (the account's, on the service), and the game's two switches about
    /// other players. Others' cosmetics not chosen yet show as the game shows them: hidden unless
    /// the account `owns` a cosmetic.
    fn wardrobe_switches(&self, visible: bool, owns: bool, cx: &mut Context<Self>) -> Div {
        let t = self.theme;
        let home = backend::game_home();
        let prefs = Prefs::load(&home);
        let item = |id: &'static str, on: bool, title: &'static str, under: &'static str| {
            div()
                .id(id)
                .flex()
                .flex_1()
                .items_center()
                .gap(px(12.))
                .cursor_pointer()
                .child(switch(format!("{id}-switch"), on, &t))
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .child(ui::text(14., FontWeight::MEDIUM, ink::FULL).child(tr(title)))
                        .child(ui::text(12., FontWeight::NORMAL, ink::NOTE).child(tr(under))),
                )
        };
        let save = |prefs: Prefs| {
            let home = home.clone();
            move |_: &ClickEvent, _: &mut Window, cx: &mut App| {
                if let Err(e) = prefs.save(&home) {
                    eprintln!("Horizon: the cosmetics switches are not saved: {e}");
                }
                cx.refresh_windows();
            }
        };
        let hidden = Others::effective(prefs.others, owns) == Others::Hidden;
        glass::plate(radius::PANEL)
            .flex()
            .flex_wrap()
            .gap(px(24.))
            .p(px(16.))
            .child(
                item(
                    "wardrobe-mine",
                    visible,
                    "Show my cosmetics",
                    "Off: everyone sees you without them.",
                )
                .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                    this.wardrobe_change(Change::Visible(!visible), cx);
                    cx.notify();
                })),
            )
            .child(
                item(
                    "wardrobe-others",
                    hidden,
                    "Hide other players' cosmetics",
                    "Others look like plain players to you. Also in the game's Horizon settings.",
                )
                .on_click(save(Prefs {
                    others: Some(if hidden {
                        Others::Shown
                    } else {
                        Others::Hidden
                    }),
                    ..prefs
                })),
            )
            .child(
                item(
                    "wardrobe-hide-fx",
                    prefs.hide_fx,
                    "Hide other players' trails and auras",
                    "Off by default. Also in the game's Horizon settings.",
                )
                .on_click(save(Prefs {
                    hide_fx: !prefs.hide_fx,
                    ..prefs
                })),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::account::Player;

    #[test]
    fn the_stand_in_wears_the_websites_face_and_no_outer_layers() {
        let t = stand_in();
        let at = |x: usize, y: usize| &t.rgba[(y * 64 + x) * 4..][..4];
        // The face's fifth row, "SWESSEWS": skin, then the left eye's white and iris.
        assert_eq!(at(8, 12), &[0xe0, 0xa9, 0x8a, 255]);
        assert_eq!(at(9, 12), &[0xff, 0xff, 0xff, 255]);
        assert_eq!(at(10, 12), &[0x4b, 0x3b, 0xb8, 255]);
        // Hair on top, the shirt's front, a leg's shoe at its foot.
        assert_eq!(at(10, 2), &[0x3a, 0x2a, 0x4f, 255]);
        assert_eq!(at(22, 26), &[0x5b, 0x3f, 0xd6, 255]);
        assert_eq!(at(5, 31), &[0x1a, 0x1a, 0x22, 255]);
        // The hat and jacket layers stay see-through.
        assert_eq!(at(40, 10)[3], 0);
        assert_eq!(at(20, 36)[3], 0);
    }

    #[test]
    fn a_hovered_card_tries_its_item_on_in_its_slot_only() {
        let equipped: std::collections::BTreeMap<String, String> = [
            ("head".to_owned(), "visor".to_owned()),
            ("back".to_owned(), "pack".to_owned()),
        ]
        .into();
        let mut worn = worn_ids(&equipped, None);
        worn.sort();
        assert_eq!(worn, ["pack", "visor"]);
        // Another hat over the head: the visor gives way, the backpack stays.
        let mut tried = worn_ids(&equipped, Some(&("head", Some("crown".to_owned()))));
        tried.sort();
        assert_eq!(tried, ["crown", "pack"]);
        // "Nothing" for the back takes the backpack off.
        assert_eq!(worn_ids(&equipped, Some(&("back", None))), ["visor"]);
        // An empty slot gets the hovered item.
        let mut pet = worn_ids(&equipped, Some(&("shoulder", Some("moth".to_owned()))));
        pet.sort();
        assert_eq!(pet, ["moth", "pack", "visor"]);
    }

    const A: &str = "0123456789abcdef0123456789abcdef";
    const B: &str = "fedcba9876543210fedcba9876543210";

    /// A cosmetics service that is down for refreshes and for the first item put on or taken
    /// off, but takes the next ones, the visibility switch and a claim; it keeps the bodies it
    /// was sent.
    fn cosmetics_service() -> Arc<std::sync::Mutex<Vec<String>>> {
        use std::io::{BufRead, BufReader, Read, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        std::env::set_var(
            "HORIZON_COSMETICS_API",
            format!("http://{}", listener.local_addr().unwrap()),
        );
        let sent = Arc::new(std::sync::Mutex::new(Vec::new()));
        let log = sent.clone();
        std::thread::spawn(move || {
            let mut equips = 0;
            for stream in listener.incoming() {
                let mut stream = stream.unwrap();
                let mut reader = BufReader::new(stream.try_clone().unwrap());
                let (mut head, mut length) = (String::new(), 0);
                while reader.read_line(&mut head).unwrap() > 2 {}
                for line in head.to_ascii_lowercase().lines() {
                    if let Some(n) = line.strip_prefix("content-length:") {
                        length = n.trim().parse().unwrap();
                    }
                }
                let mut body = vec![0; length];
                reader.read_exact(&mut body).unwrap();
                let claimed = head.starts_with("POST /v1/claim ");
                equips += usize::from(head.starts_with("PUT /v1/equipped "));
                let equipped = head.starts_with("PUT /v1/equipped ") && equips > 1;
                let (status, answer) = if claimed
                    || equipped
                    || head.starts_with("PUT /v1/visible ")
                {
                    let asked: serde_json::Value = serde_json::from_slice(&body).unwrap();
                    log.lock().unwrap().push(String::from_utf8(body).unwrap());
                    let me = serde_json::json!({
                        "uuid": A, "name": "A", "owned": [], "equipped": {}, "visible": asked["visible"].as_bool().unwrap_or(true),
                        "claim": {"state": "open", "items": [], "starts_at": null, "ends_at": null,
                                  "claimed": claimed},
                    });
                    (200, me.to_string())
                } else {
                    (503, r#"{"error":"down"}"#.to_owned())
                };
                let length = answer.len();
                let _ = write!(
                    stream,
                    "HTTP/1.1 {status} X\r\nContent-Type: application/json\r\n\
                     Content-Length: {length}\r\nConnection: close\r\n\r\n{answer}"
                );
            }
        });
        sent
    }

    /// Runs `test` in a child process with two players signed in (the launcher's homes are
    /// process-global). None in the parent.
    fn two_players(test: &str) -> Option<Arc<std::sync::Mutex<Vec<String>>>> {
        const CHILD: &str = "HORIZON_WARDROBE_TEST";
        if std::env::var_os(CHILD).is_none() {
            let test = format!("wardrobe_page::tests::{test}");
            crate::launcher_messages::tests::run_status_test(&test, CHILD, "A");
            return None;
        }
        let player = |uuid, name| serde_json::json!({"uuid": uuid, "name": name, "skin": null, "cape": null});
        let accounts =
            serde_json::json!({"accounts": [player(A, "A"), player(B, "B")], "selected": A});
        std::fs::write(
            backend::data_dir().join("accounts.json"),
            accounts.to_string(),
        )
        .unwrap();
        Some(cosmetics_service())
    }

    fn bare(slot: &str) -> Change {
        Change::Equip {
            slot: slot.into(),
            item: None,
        }
    }

    fn waiting(uuid: &str) -> Vec<Change> {
        Saved::load(&dir(), uuid).pending
    }

    #[gpui::test]
    fn each_players_changes_stay_theirs_while_replies_are_late(cx: &mut gpui::TestAppContext) {
        if two_players("each_players_changes_stay_theirs_while_replies_are_late").is_none() {
            return;
        }
        let (launcher, cx) = cx.add_window_view(Launcher::new);
        // Nothing the pages ask for is answered until the end.
        launcher.update(cx, |this, cx| {
            let _ = this.wardrobe_page(cx);
            this.wardrobe_change(bare("head"), cx);
            this.play_as(Player::Microsoft(B.into()));
            let _ = this.wardrobe_page(cx);
            this.wardrobe_change(bare("back"), cx);
            // Another window, or a sign-in, selects A again; the Shop is open.
            let mut accounts = Accounts::load();
            accounts
                .play_as(
                    &account::MemoryStore::default(),
                    Player::Microsoft(A.into()),
                )
                .unwrap();
            accounts.save().unwrap();
            this.accounts = accounts;
            let _ = this.shop_page(cx);
            this.wardrobe_change(bare("torso"), cx);
        });
        cx.run_until_parked();
        assert_eq!(waiting(A), [bare("head"), bare("torso")]);
        assert_eq!(waiting(B), [bare("back")]);
        launcher.update(cx, |this, _| {
            let w = this.wardrobe.as_ref().unwrap();
            assert_eq!(w.uuid, A);
            assert_eq!(w.saved.pending, [bare("head"), bare("torso")]);
            assert!(!w.busy);
        });
    }

    #[gpui::test]
    fn changes_after_the_first_are_sent_too(cx: &mut gpui::TestAppContext) {
        let Some(sent) = two_players("changes_after_the_first_are_sent_too") else {
            return;
        };
        let (launcher, cx) = cx.add_window_view(Launcher::new);
        launcher.update(cx, |this, cx| drop(this.wardrobe_page(cx)));
        cx.run_until_parked();
        launcher.update(cx, |this, _| {
            let w = this.wardrobe.as_mut().unwrap();
            w.session = Some(Arc::new(Session::preview(A, "A")));
        });
        for on in [false, true] {
            launcher.update(cx, |this, cx| this.wardrobe_change(Change::Visible(on), cx));
            cx.run_until_parked();
            assert_eq!(waiting(A), []);
        }
        // A switch while the third is on its way: it was sent, so it doesn't wait again.
        launcher.update(cx, |this, cx| {
            this.wardrobe_change(Change::Visible(false), cx);
            this.play_as(Player::Microsoft(B.into()));
            let _ = this.wardrobe_page(cx);
        });
        assert_eq!(prefs::confirmed(&backend::game_home(), A), Some(true));
        cx.run_until_parked();
        assert_eq!(prefs::confirmed(&backend::game_home(), A), Some(false));
        assert_eq!(waiting(A), []);
        assert_eq!(waiting(B), []);
        // A is selected again on another page before its fourth answer: the shared switch, which
        // B's own answer turned off meanwhile, is A's again.
        launcher.update(cx, |this, cx| {
            this.play_as(Player::Microsoft(A.into()));
            let _ = this.wardrobe_page(cx);
        });
        cx.run_until_parked();
        let home = backend::game_home();
        launcher.update(cx, |this, cx| {
            this.wardrobe_change(Change::Visible(true), cx);
            this.play_as(Player::Microsoft(B.into()));
            let _ = this.wardrobe_page(cx);
            let switches = Prefs {
                mine: false,
                ..Prefs::load(&home)
            };
            switches.save(&home).unwrap();
            this.play_as(Player::Microsoft(A.into()));
        });
        cx.run_until_parked();
        assert_eq!(prefs::confirmed(&home, A), Some(true));
        assert!(Prefs::load(&home).mine);
        let sent = sent.lock().unwrap();
        let visible: Vec<serde_json::Value> = sent
            .iter()
            .map(|b| serde_json::from_str(b).unwrap())
            .collect();
        let visible: Vec<_> = visible.iter().map(|v| v["visible"].as_bool()).collect();
        assert_eq!(visible, [Some(false), Some(true), Some(false), Some(true)]);
    }

    fn sign_in(launcher: &mut Launcher) {
        let w = launcher.wardrobe.as_mut().unwrap();
        w.session = Some(Arc::new(Session::preview(&w.uuid, "A")));
    }

    #[gpui::test]
    fn a_late_reply_counts_after_switching_away_and_back(cx: &mut gpui::TestAppContext) {
        let Some(sent) = two_players("a_late_reply_counts_after_switching_away_and_back") else {
            return;
        };
        let (launcher, cx) = cx.add_window_view(Launcher::new);
        launcher.update(cx, |this, cx| drop(this.wardrobe_page(cx)));
        cx.run_until_parked();
        let away_and_back = |this: &mut Launcher, cx: &mut Context<Launcher>| {
            for uuid in [B, A] {
                this.play_as(Player::Microsoft(uuid.into()));
                let _ = this.wardrobe_page(cx);
            }
            // The same Wardrobe is back, with its request still running: no second one starts.
            let w = this.wardrobe.as_ref().unwrap();
            assert!(w.busy && w.session.is_some());
        };
        launcher.update(cx, |this, cx| {
            sign_in(this);
            this.wardrobe_change(Change::Visible(false), cx);
            away_and_back(this, cx);
        });
        cx.run_until_parked();
        assert_eq!(waiting(A), []);
        assert_eq!(sent.lock().unwrap().len(), 1);
        launcher.update(cx, |this, cx| {
            assert!(this.wardrobe.as_ref().unwrap().session.is_some());
            this.wardrobe_claim(cx);
            away_and_back(this, cx);
        });
        cx.run_until_parked();
        assert_eq!(sent.lock().unwrap().len(), 2);
        let claimed = |saved: &Saved| saved.me.as_ref().unwrap().claim.claimed;
        assert_eq!(claimed(&Saved::load(&dir(), A)), Some(true));
        launcher.update(cx, |this, _| {
            assert_eq!(claimed(&this.wardrobe.as_ref().unwrap().saved), Some(true));
        });
    }

    #[gpui::test]
    fn a_change_made_while_one_is_on_its_way_is_sent_after_it(cx: &mut gpui::TestAppContext) {
        let Some(sent) = two_players("a_change_made_while_one_is_on_its_way_is_sent_after_it")
        else {
            return;
        };
        let (launcher, cx) = cx.add_window_view(Launcher::new);
        launcher.update(cx, |this, cx| drop(this.wardrobe_page(cx)));
        cx.run_until_parked();
        let off_and_on = |this: &mut Launcher, cx: &mut Context<Launcher>| {
            this.wardrobe_change(Change::Visible(false), cx);
            this.wardrobe_change(Change::Visible(true), cx);
        };
        launcher.update(cx, |this, cx| {
            sign_in(this);
            off_and_on(this, cx);
        });
        cx.run_until_parked();
        assert_eq!(waiting(A), []);
        assert_eq!(sent.lock().unwrap().len(), 2);
        // The first one made again after another: it is sent again, as its first answer, still
        // on its way, may refuse it.
        launcher.update(cx, |this, cx| {
            off_and_on(this, cx);
            this.wardrobe_change(Change::Visible(false), cx);
        });
        cx.run_until_parked();
        assert_eq!(waiting(A), []);
        assert_eq!(sent.lock().unwrap().len(), 4);
        launcher.update(cx, |this, cx| {
            this.wardrobe_change(Change::Visible(true), cx);
        });
        cx.run_until_parked();
        let confirmed = || prefs::confirmed(&backend::game_home(), A);
        assert_eq!(confirmed(), Some(true));
        // Signed out before the first answer: the second stays here.
        launcher.update(cx, |this, cx| {
            off_and_on(this, cx);
            this.accounts = Accounts::default();
        });
        cx.run_until_parked();
        assert_eq!(waiting(A), [Change::Visible(true)]);
        // The game knows what the service answered, not what still waits.
        assert_eq!(confirmed(), Some(false));
        assert_eq!(sent.lock().unwrap().len(), 6);
    }

    #[gpui::test]
    fn a_change_the_service_could_not_take_goes_with_the_next_one(cx: &mut gpui::TestAppContext) {
        let Some(sent) = two_players("a_change_the_service_could_not_take_goes_with_the_next_one")
        else {
            return;
        };
        let (launcher, cx) = cx.add_window_view(Launcher::new);
        launcher.update(cx, |this, cx| drop(this.wardrobe_page(cx)));
        cx.run_until_parked();
        launcher.update(cx, |this, cx| {
            sign_in(this);
            this.wardrobe_change(bare("head"), cx);
        });
        cx.run_until_parked();
        assert_eq!(waiting(A), [bare("head")]);
        launcher.update(cx, |this, cx| {
            this.wardrobe_change(Change::Visible(false), cx)
        });
        cx.run_until_parked();
        assert_eq!(waiting(A), []);
        assert_eq!(sent.lock().unwrap().len(), 2);
    }

    #[gpui::test]
    fn nothing_is_sent_for_a_player_who_signed_out(cx: &mut gpui::TestAppContext) {
        let Some(sent) = two_players("nothing_is_sent_for_a_player_who_signed_out") else {
            return;
        };
        let (launcher, cx) = cx.add_window_view(Launcher::new);
        launcher.update(cx, |this, cx| drop(this.wardrobe_page(cx)));
        cx.run_until_parked();
        launcher.update(cx, |this, cx| {
            sign_in(this);
            this.wardrobe_change(Change::Visible(false), cx);
            this.accounts = Accounts::default();
        });
        cx.run_until_parked();
        // The page may not have been drawn since.
        launcher.update(cx, |this, cx| {
            this.wardrobe_change(Change::Visible(true), cx);
            this.wardrobe_claim(cx);
            let _ = this.wardrobe_page(cx);
            assert!(this.wardrobe.is_none());
            this.wardrobe_change(Change::Visible(true), cx);
        });
        cx.run_until_parked();
        assert_eq!(sent.lock().unwrap().len(), 1);
        assert_eq!(waiting(A), []);
    }

    #[gpui::test]
    fn offline_shop_access_follows_the_selected_player(cx: &mut gpui::TestAppContext) {
        if two_players("offline_shop_access_follows_the_selected_player").is_none() {
            return;
        }
        std::env::remove_var("HORIZON_COSMETICS");
        let saved: Saved = serde_json::from_value(serde_json::json!({
            "pending": [], "me": {"uuid": B, "name": "B", "owned": [], "equipped": {},
                "claim": {"state":"closed", "items":[], "claimed":true}}
        }))
        .unwrap();
        saved.save(&dir(), B).unwrap();
        let (launcher, cx) = cx.add_window_view(Launcher::new);
        launcher.update(cx, |this, cx| {
            assert!(!this.wardrobe_shown());
            this.play_as(Player::Microsoft(B.into()));
            assert!(this.wardrobe_shown());
            this.open_wardrobe(cx);
            this.play_as(Player::Microsoft(A.into()));
            assert!(!this.wardrobe_shown());
        });
    }

    #[gpui::test]
    fn selecting_a_player_points_the_shared_switch_at_them(cx: &mut gpui::TestAppContext) {
        if two_players("selecting_a_player_points_the_shared_switch_at_them").is_none() {
            return;
        }
        // A asked in the game for cosmetics hidden; the service still has A shown, and B shown.
        // No Wardrobe visit: selecting B and pressing Play must not send A's wish for B.
        let home = backend::game_home();
        prefs::set_confirmed(&home, A, true).unwrap();
        prefs::set_confirmed(&home, B, true).unwrap();
        Prefs {
            mine: false,
            ..Prefs::load(&home)
        }
        .save(&home)
        .unwrap();
        let (launcher, cx) = cx.add_window_view(Launcher::new);
        launcher.update(cx, |this, _| this.play_as(Player::Microsoft(B.into())));
        assert!(Prefs::load(&home).mine, "the switch is B's now");
        assert_eq!(
            waiting(A),
            [Change::Visible(false)],
            "A's wish waits with A"
        );
        assert_eq!(waiting(B), []);
        launcher.update(cx, |this, _| this.play_as(Player::Microsoft(A.into())));
        assert!(
            !Prefs::load(&home).mine,
            "A's waiting wish is the switch again"
        );
        assert_eq!(waiting(B), []);
    }

    #[test]
    fn reconciling_a_parked_wish_keeps_only_what_the_service_has_not_confirmed() {
        let mut saved = Saved::default();
        // Asked in the game, never confirmed: it waits with its player.
        assert!(reconcile_visible(&mut saved, false, true));
        assert_eq!(waiting_visible(&saved), Some(false));
        // Parked already: nothing changes.
        assert!(!reconcile_visible(&mut saved, false, true));
        // Turned back on in the game, at the confirmed value: the older wish is
        // obsolete and must not be restored on reselection.
        assert!(reconcile_visible(&mut saved, true, true));
        assert_eq!(waiting_visible(&saved), None);
        assert!(!reconcile_visible(&mut saved, true, true));
        // A wish the service has since confirmed is not kept waiting either.
        saved.pending.push(Change::Visible(false));
        assert!(reconcile_visible(&mut saved, false, false));
        assert_eq!(waiting_visible(&saved), None);
    }

    #[gpui::test]
    fn an_external_selection_parks_the_outgoing_wish(cx: &mut gpui::TestAppContext) {
        if two_players("an_external_selection_parks_the_outgoing_wish").is_none() {
            return;
        }
        let (launcher, cx) = cx.add_window_view(Launcher::new);
        launcher.update(cx, |this, cx| drop(this.wardrobe_page(cx)));
        cx.run_until_parked();
        // A asked in the game for cosmetics hidden; the service still has both shown.
        let home = backend::game_home();
        prefs::set_confirmed(&home, A, true).unwrap();
        prefs::set_confirmed(&home, B, true).unwrap();
        Prefs {
            mine: false,
            ..Prefs::load(&home)
        }
        .save(&home)
        .unwrap();
        // Another window selects B; the open page follows.
        launcher.update(cx, |this, cx| {
            let mut accounts = Accounts::load();
            accounts
                .play_as(
                    &account::MemoryStore::default(),
                    Player::Microsoft(B.into()),
                )
                .unwrap();
            accounts.save().unwrap();
            this.accounts = accounts;
            let _ = this.wardrobe_page(cx);
        });
        assert_eq!(
            waiting(A),
            [Change::Visible(false)],
            "A's wish waits with A"
        );
        assert!(Prefs::load(&home).mine, "the switch is B's now");
        assert_eq!(waiting(B), []);
        cx.run_until_parked();
        assert_eq!(waiting(A), [Change::Visible(false)]);
    }

    #[gpui::test]
    fn a_wish_turned_back_in_the_game_is_not_restored(cx: &mut gpui::TestAppContext) {
        if two_players("a_wish_turned_back_in_the_game_is_not_restored").is_none() {
            return;
        }
        // A hid cosmetics offline, then turned them back on in the game while the
        // service still confirmed them shown: selecting away and back keeps them shown.
        let home = backend::game_home();
        prefs::set_confirmed(&home, A, true).unwrap();
        prefs::set_confirmed(&home, B, true).unwrap();
        let mut saved = Saved::default();
        saved.change(Change::Visible(false));
        saved.save(&dir(), A).unwrap();
        Prefs {
            mine: true,
            ..Prefs::load(&home)
        }
        .save(&home)
        .unwrap();
        let (launcher, _cx) = cx.add_window_view(Launcher::new);
        launcher.update(cx, |this, _| {
            this.play_as(Player::Microsoft(B.into()));
            this.play_as(Player::Microsoft(A.into()));
        });
        assert_eq!(waiting(A), [], "the obsolete wish is gone");
        assert!(
            Prefs::load(&home).mine,
            "the switch stays as the game left it"
        );
    }
}
